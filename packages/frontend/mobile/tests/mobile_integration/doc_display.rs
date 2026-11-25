use std::{cell::Cell, rc::Rc};

use affine_mobile::{
    Locale, MobileAppState, MobileShellView, register_mobile_fonts, seed_showcase_state,
    state::DocMode,
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::{
    block_flow::{FlowTextLayout, block_drawn_link_snapshot},
    clipboard::SliceBlock,
    directory::{DocLinkIcon, JournalDay},
};
use serde_json::json;
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const HOST: &str = "doc-arch";
const TODAY: &str = "2026-12-01";
const TARGETS: [(&str, &str, DocMode, Option<&str>); 5] = [
    ("doc-sync", "Project notes", DocMode::Page, None),
    ("board", "Design board", DocMode::Edgeless, None),
    ("prev", "November 30", DocMode::Page, Some("2026-11-30")),
    ("day", "December 1", DocMode::Page, Some(TODAY)),
    ("next", "December 2", DocMode::Page, Some("2026-12-02")),
];

fn fixture(theme: ThemeMode) -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, theme, TODAY);
    let ws = state.active_workspace_mut();
    let template = ws.doc("doc-sync").unwrap().clone();
    for (id, title, primary_mode, date) in TARGETS {
        let mut doc = template.clone();
        doc.id = id.into();
        doc.title = title.into();
        doc.primary_mode = primary_mode;
        doc.journal_date = date.map(str::to_owned);
        doc.body_preview.clear();
        doc.updated_at_ms = 0;
        if let Some(existing) = ws.doc_mut(id) {
            *existing = doc;
        } else {
            ws.docs_mut().push(doc);
        }
    }
    ws.doc_mut(HOST).unwrap().title = "Document links".into();

    let mut page = PageDocSession::new(HOST, 42).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Document links".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();

    page.add_block(
        "intro",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Project notes, boards, and journals".into(),
        },
        Some("note"),
        None,
        3,
    )
    .unwrap();

    for (index, (target, alias, block_id)) in [
        ("doc-sync", None, None),
        ("board", None, None),
        ("prev", None, None),
        ("day", None, None),
        ("next", None, None),
        ("doc-sync", None, Some("b-sync-1")),
        ("board", Some("Design reference"), None),
    ]
    .into_iter()
    .enumerate()
    {
        let inline_id = format!("inline-{index}");
        page.add_block(
            &inline_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        let mut reference = json!({ "type": "LinkedPage", "pageId": target });
        let mut card = SliceBlock::plain_block("", index);
        card.flavour = "affine:embed-linked-doc".into();
        card.props.clear();
        if let Some(alias) = alias {
            reference["title"] = json!(alias);
            card.props.insert("title".into(), json!(alias));
        }
        if let Some(block_id) = block_id {
            let params = json!({ "mode": "page", "blockIds": [block_id] });
            reference["params"] = params.clone();
            card.props.insert("params".into(), params);
        }
        let mut block = SliceBlock::plain_block("", index);
        block.props.insert(
            "text".into(),
            json!({
                "delta": [{"insert": " ", "attributes": {"reference": reference}}]
            }),
        );
        page.apply_text_delta(&inline_id, "prop:text", &block.delta(), 4)
            .unwrap();
        page.add_block(
            &format!("card-{index}"),
            BlockSpec::EmbedLinkedDoc {
                page_id: target.into(),
                style: "horizontalThin".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            5,
        )
        .unwrap();
        for (key, value) in card.properties().unwrap() {
            page.set_block_prop(&format!("card-{index}"), key, value, 6)
                .unwrap();
        }
    }
    ws.set_doc_crdt_update(HOST, page.encode_update_v1().unwrap());
    state.open_document(HOST, 1.0);
    state
}

#[test]
fn mounted_editor_refreshes_reference_icons_and_titles() {
    use DocLinkIcon::{Alias, BlockLink, Journal, LinkedEdgeless, LinkedPage};

    let evidence = std::env::var_os("MOBILE_DOC_DISPLAY_EVIDENCE").map(std::path::PathBuf::from);
    for (theme, theme_name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let handle = Rc::new(Cell::new(None));
        let app = Application::with_platform(platform.clone()).run_embedded({
            let handle = handle.clone();
            move |cx| {
                register_mobile_fonts(cx).unwrap();
                handle.set(Some(
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(390.0), px(844.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| cx.new(|cx| MobileShellView::new(fixture(theme), cx)),
                    )
                    .unwrap(),
                ));
            }
        });
        let handle = handle.take().unwrap();
        let window = &platform.windows()[0];
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
        };
        frame();
        frame();
        let read = |index: usize| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let editor = shell.page_editor().unwrap().read(cx);
                        let layout = editor.flow_layout().unwrap();
                        let body = |prefix| {
                            let id = format!("{prefix}-{index}");
                            &layout.block(&id).unwrap().body
                        };
                        let (inline_icons, _) = block_drawn_link_snapshot(body("inline"));
                        let FlowTextLayout::Rich(inline) =
                            &body("inline").text.as_ref().unwrap().layout
                        else {
                            panic!("reference must use a rich paragraph");
                        };
                        let inline_width = inline
                            .lines()
                            .iter()
                            .map(|line| f32::from(line.width))
                            .sum::<f32>();
                        let (card_icons, card_text) = block_drawn_link_snapshot(body("card"));
                        (inline_icons, inline_width, card_icons, card_text)
                    })
                    .unwrap()
            })
        };
        let check = |index, expected, title: &str| {
            let (inline_icons, _, card_icons, card_text) = read(index);
            assert_eq!(inline_icons, [expected], "{theme_name}: inline {index}");
            assert_eq!(card_icons, [expected], "{theme_name}: card {index}");
            assert!(
                card_text.iter().any(|text| text.contains(title)),
                "{card_text:?}"
            );
        };
        for (index, (icon, title)) in [
            (LinkedPage, "Project notes"),
            (LinkedEdgeless, "Design board"),
            (Journal(JournalDay::Past), "November 30"),
            (Journal(JournalDay::Today), "December 1"),
            (Journal(JournalDay::Future), "December 2"),
            (BlockLink, "Project notes"),
            (Alias, "Design reference"),
        ]
        .into_iter()
        .enumerate()
        {
            check(index, icon, title);
        }
        if let Some(dir) = &evidence {
            std::fs::create_dir_all(dir).unwrap();
            let capture = |suffix: &str| {
                let image = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| window.render_to_image().unwrap())
                        .unwrap()
                });
                assert_eq!((image.width(), image.height()), (780, 1688));
                image
                    .save(dir.join(format!("after-{theme_name}{suffix}.png")))
                    .unwrap();
            };
            capture("");
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let editor = shell.page_editor().unwrap().clone();
                        assert!(editor.update(cx, |view, cx| view.scroll_to_block("inline-3", cx)));
                    })
                    .unwrap();
            });
            frame();
            capture("-lower");
        }
        let cached_intro = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let view = shell.page_editor().unwrap().read(cx);
                        view.flow_layout()
                            .unwrap()
                            .block("intro")
                            .unwrap()
                            .body
                            .clone()
                    })
                    .unwrap()
            })
        };
        let intro_before = cached_intro();
        let (_, original_inline_width, _, _) = read(0);
        let (_, alias_inline_width, _, _) = read(6);
        for (title, mode, date, today, icon) in [
            (
                "Project notes for the design team",
                DocMode::Page,
                None,
                TODAY,
                LinkedPage,
            ),
            (
                "Project notes for the design team",
                DocMode::Edgeless,
                None,
                TODAY,
                LinkedEdgeless,
            ),
            (
                "Project notes for the design team",
                DocMode::Edgeless,
                Some("2026-12-02"),
                TODAY,
                Journal(JournalDay::Future),
            ),
            (
                "Project notes for the design team",
                DocMode::Edgeless,
                Some("2026-12-02"),
                "2026-12-02",
                Journal(JournalDay::Today),
            ),
            (
                "Project notes for the design team",
                DocMode::Edgeless,
                Some("2026-12-02"),
                "2026-12-03",
                Journal(JournalDay::Past),
            ),
            (
                "Project notes for the design team",
                DocMode::Edgeless,
                None,
                "2026-12-03",
                LinkedEdgeless,
            ),
        ] {
            app.update(|cx| {
                handle.update(cx, |shell, _, cx| {
                    let state = shell.state_mut();
                    if state.today_date != today {
                        state.today_date = today.into();
                    } else {
                        let doc = state.active_workspace_mut().doc_mut("doc-sync").unwrap();
                        doc.title = title.into();
                        doc.primary_mode = mode;
                        doc.journal_date = date.map(str::to_owned);
                    }
                    cx.notify();
                })
            })
            .unwrap();
            frame();
            check(0, icon, title);
            check(6, Alias, "Design reference");
            let (_, width, _, _) = read(0);
            assert!(width > original_inline_width);
            let (_, width, _, _) = read(6);
            assert_eq!(width, alias_inline_width);
            assert!(Rc::ptr_eq(&intro_before, &cached_intro()));
        }
    }
}

#[test]
fn home_explorer_and_search_render_yesterday_today_tomorrow_journal_icons() {
    use affine_client::{DirectKind, NavTarget, Origin};
    use affine_mobile::MobileTab;
    use std::sync::Arc;
    use ui::{SvgRenderer, SvgSize, audit_frame_snapshot};
    use ui_tokens::{IconDef, icons};

    let make_state = || {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, TODAY);
        let ws = state.active_workspace_mut();
        let template = ws.doc("doc-sync").unwrap().clone();
        for doc in ws.docs_mut() {
            doc.is_favorite = false;
        }
        for (id, title, primary_mode, date) in TARGETS {
            let mut doc = template.clone();
            doc.id = id.into();
            doc.title = format!("JournalCheck {title}");
            doc.primary_mode = primary_mode;
            doc.journal_date = date.map(str::to_owned);
            doc.is_favorite = true;
            doc.body_preview.clear();
            doc.tags.clear();
            doc.updated_at_ms = 0;
            if let Some(existing) = ws.doc_mut(id) {
                *existing = doc;
            } else {
                ws.docs_mut().push(doc);
            }
        }
        ws.collections[0].doc_ids = TARGETS.iter().map(|(id, ..)| (*id).to_owned()).collect();
        state
    };

    let expected_icons: [(&str, IconDef); 5] = [
        ("doc-sync", icons::PAGE),
        ("board", icons::EDGELESS),
        ("prev", icons::YESTERDAY),
        ("day", icons::TODAY),
        ("next", icons::TOMORROW),
    ];

    let render = |state: MobileAppState, scale: f32| {
        let platform = HeadlessPlatform::new(390, 960, scale);
        let handle = Rc::new(Cell::new(None));
        let app = Application::with_platform(platform.clone()).run_embedded({
            let handle = handle.clone();
            move |cx| {
                register_mobile_fonts(cx).unwrap();
                handle.set(Some(
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(390.0), px(960.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                    )
                    .unwrap(),
                ));
            }
        });
        let handle = handle.take().unwrap();
        let window = &platform.windows()[0];
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
                .unwrap()
        })
    };

    let all_candidates: [IconDef; 5] = [
        icons::PAGE,
        icons::EDGELESS,
        icons::YESTERDAY,
        icons::TODAY,
        icons::TOMORROW,
    ];
    let svg = SvgRenderer::new(Arc::new(()));
    let expected_masks = |side: u32| -> Vec<(&'static str, Vec<bool>)> {
        all_candidates
            .into_iter()
            .map(|candidate| {
                let parsed = svg.parse_svg(candidate.svg.as_bytes()).unwrap();
                let rendered = svg
                    .render_parsed(&parsed, SvgSize::ExactSize(size(side.into(), side.into())))
                    .unwrap();
                let alpha = rendered.as_bytes(0).unwrap();
                let mask = (0..(side * side) as usize)
                    .map(|idx| alpha[idx * 4 + 3] > 75)
                    .collect::<Vec<_>>();
                (candidate.name, mask)
            })
            .collect()
    };
    let assert_row_icon = |route: &str,
                           snap: &ui::FrameSnapshot,
                           pixels: &ui::RgbaImage,
                           scale: f32,
                           row_id: &str,
                           x_inset: f32,
                           y_offset: f32,
                           side: i32,
                           icon: IconDef| {
        let rect = snap
            .elements
            .get(row_id)
            .unwrap_or_else(|| panic!("{route}: missing `{row_id}`"))
            .bounds;
        let x = ((rect.x + x_inset) * scale).round() as i32;
        let y = ((rect.y + y_offset) * scale).round() as i32;
        let side = side * scale as i32;
        let bg = pixels
            .get_pixel(
                ((rect.x + 4.0) * scale) as u32,
                ((rect.y + 4.0) * scale) as u32,
            )
            .0;
        let ink = |dx: i32, dy: i32| {
            let px = pixels.get_pixel((x + dx) as u32, (y + dy) as u32).0;
            px[..3].iter().zip(bg).any(|(a, b)| a.abs_diff(b) > 36)
        };
        // The IoU of a mask with the ink of the icon box, at the best shift of at most `1pt`.
        let max_shift = scale.round() as i32;
        let score_mask = |expected_mask: &[bool]| -> (usize, usize, i32, i32) {
            let mut best = (0usize, 1usize, 0, 0);
            for y_shift in -max_shift..=max_shift {
                for x_shift in -max_shift..=max_shift {
                    let mut shared = 0usize;
                    let mut union = 0usize;
                    for dy in 0..side {
                        for dx in 0..side {
                            let expected_ink = expected_mask[(dy * side + dx) as usize];
                            let actual_ink = ink(x_shift + dx, y_shift + dy);
                            shared += usize::from(expected_ink && actual_ink);
                            union += usize::from(expected_ink || actual_ink);
                        }
                    }
                    if union > 0 && shared * best.1 > best.0 * union {
                        best = (shared, union, x_shift, y_shift);
                    }
                }
            }
            best
        };
        let masks = expected_masks(side as u32);
        let mut scores: Vec<(&'static str, f32, usize, usize)> = masks
            .iter()
            .map(|(name, mask)| {
                let (s, u, _, _) = score_mask(mask);
                (*name, s as f32 / u as f32, s, u)
            })
            .collect();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        assert_eq!(
            scores[0].0, icon.name,
            "{route} `{row_id}` top icon mismatch (expected {}): {scores:?}",
            icon.name
        );
        assert!(
            scores[0].3 > 16 && scores[0].1 >= 0.72,
            "{route} `{row_id}` low IoU for {}: {scores:?}",
            icon.name
        );
        // Icons that share most of their strokes (`YesterdayIcon` and `TomorrowIcon` differ only
        // in the direction of their arrows) can have close whole-icon IoU; when the margin over
        // the runner-up is under `0.02`, most of the pixels where their masks differ must follow
        // the expected icon.
        if scores[0].1 < scores[1].1 + 0.02 {
            let expected = &masks.iter().find(|(name, _)| *name == icon.name).unwrap().1;
            let (_, _, x_shift, y_shift) = score_mask(expected);
            for (name, other) in masks.iter().filter(|(name, _)| *name != icon.name) {
                let (mut follows, mut differ) = (0usize, 0usize);
                for dy in 0..side {
                    for dx in 0..side {
                        let idx = (dy * side + dx) as usize;
                        if expected[idx] != other[idx] {
                            differ += 1;
                            follows +=
                                usize::from(ink(x_shift + dx, y_shift + dy) == expected[idx]);
                        }
                    }
                }
                assert!(
                    follows * 4 >= differ * 3,
                    "{route} `{row_id}` ambiguous icon match for {} against {name}: \
                     {follows}/{differ} differing pixels follow it; {scores:?}",
                    icon.name
                );
            }
        }
    };

    let save_evidence = |name: &str, img: &ui::RgbaImage| {
        if let Some(dir) = std::env::var_os("MOBILE_JOURNAL_ICONS_EVIDENCE") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            img.save(dir.join(name)).unwrap();
        }
    };

    // 1. Home favorites tree (2x scale so the `YesterdayIcon`/`TomorrowIcon` arrows cover enough pixels)
    let home_state = || {
        let mut s = make_state();
        s.switch_tab(MobileTab::Home, 0.0);
        s.home_scroll_y = 260.0;
        s
    };
    let (home_snap_1x, _) = render(home_state(), 1.0);
    let violations = audit_frame_snapshot(&home_snap_1x);
    assert!(
        violations.is_empty(),
        "home_snap violations: {violations:?}"
    );
    let (home_snap, home_img) = render(home_state(), 2.0);
    save_evidence("home-journals-light.png", &home_img);
    for (doc_id, icon) in expected_icons {
        let row_id = format!("mobile.home.fav.{doc_id}");
        // A `24px` icon in the `32px` `iconContainer`, after the `8px` list and row paddings.
        assert_row_icon(
            "home", &home_snap, &home_img, 2.0, &row_id, 20.0, 12.0, 24, icon,
        );
    }

    // 2. Explorer collection drilldown
    let mut exp_state = make_state();
    exp_state.switch_tab(MobileTab::Explorer, 0.0);
    exp_state.navigate_target(
        NavTarget::Collection("col-core".into()),
        Origin::Direct(DirectKind::AllDocs),
    );
    let (exp_snap, exp_img) = render(exp_state, 1.0);
    let violations = audit_frame_snapshot(&exp_snap);
    assert!(violations.is_empty(), "exp_snap violations: {violations:?}");
    save_evidence("explorer-journals-light.png", &exp_img);
    for (doc_id, icon) in expected_icons {
        let row_id = format!("mobile.explorer.doc.14:ws-mobile-rust{doc_id}");
        assert_row_icon(
            "explorer", &exp_snap, &exp_img, 1.0, &row_id, 14.0, 14.0, 16, icon,
        );
    }

    // 3. Search results
    let mut search_state = make_state();
    search_state.switch_tab(MobileTab::Search, 0.0);
    search_state.search_query = "JournalCheck".into();
    let (search_snap, search_img) = render(search_state, 1.0);
    let violations = audit_frame_snapshot(&search_snap);
    assert!(
        violations.is_empty(),
        "search_snap violations: {violations:?}"
    );
    save_evidence("search-journals-light.png", &search_img);
    for (doc_id, icon) in expected_icons {
        let row_id = format!("mobile.search.hit.{doc_id}");
        assert_row_icon(
            "search",
            &search_snap,
            &search_img,
            1.0,
            &row_id,
            12.0,
            13.5,
            16,
            icon,
        );
    }
}
