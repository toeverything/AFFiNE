use std::{cell::Cell, rc::Rc};

use affine_mobile::{
    MobileAppState, MobileLocale, MobileShellView, register_mobile_fonts, seed_showcase_state,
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
    let mut state = seed_showcase_state(MobileLocale::En, theme, TODAY);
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
