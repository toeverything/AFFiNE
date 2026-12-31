use blocksuite_playground_doc::schema::BlockSpec;
use ui::{AppContext as _, Modifiers, point, px};
use y_octo::{Any, SessionValue};

use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState,
    theme::PlaygroundTheme,
};

use super::{
    EdgelessElementAction,
    edgeless_canvas_media_tests::{click, frame, keystroke},
    edgeless_toolbar_tests::maybe_save_png,
};

const TOOLBAR: &str = "chrome.edgeless_element_toolbar";

#[test]
fn edgeless_card_style_thumbnails_update_style_and_frame_in_one_undo_step() {
    type StyleFrame = (&'static str, f32, f32);
    let fixtures: [(&str, BlockSpec, &[StyleFrame]); 3] = [
        (
            "bookmark",
            BlockSpec::Bookmark {
                url: "https://example.com".into(),
                title: Some("Project notes".into()),
                description: Some("Roadmap and meeting notes".into()),
            },
            &[
                ("horizontal", 752.0, 116.0),
                ("list", 752.0, 46.0),
                ("vertical", 364.0, 390.0),
                ("cube", 170.0, 114.0),
            ],
        ),
        (
            "linked-doc",
            BlockSpec::EmbedLinkedDoc {
                page_id: "linked-page".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            &[
                ("horizontal", 752.0, 116.0),
                ("list", 752.0, 46.0),
                ("vertical", 364.0, 390.0),
                ("cube", 170.0, 114.0),
            ],
        ),
        (
            "attachment",
            BlockSpec::Attachment {
                name: "Project Notes.txt".into(),
                size: 24_576,
                mime_type: "text/plain".into(),
                source_id: String::new(),
                caption: String::new(),
                embed: false,
            },
            &[("horizontalThin", 752.0, 80.0), ("cubeThick", 170.0, 132.0)],
        ),
    ];
    for (id, spec, choices) in fixtures {
        let (platform, app, win, hw) = open_card(id, spec, 1.0, [240.0, 220.0, 360.0, 120.0]);
        let tick = || {
            hw.request_frame();
            platform.run_until_parked();
        };
        let snap = || {
            app.update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap()
        };
        let click = |id: &str| {
            let b = snap().elements[id].bounds;
            hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
            tick();
        };
        let trigger = format!("{TOOLBAR}.media_style");
        let capture_themes = |scene: &str| {
            if std::env::var_os("EDGELESS_EVIDENCE_DIR").is_none() {
                return;
            }
            maybe_save_png(&app, win, &format!("{scene}-light.png"));
            app.update(|cx| win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Dark, cx)))
                .unwrap();
            tick();
            maybe_save_png(&app, win, &format!("{scene}-dark.png"));
            app.update(|cx| win.update(cx, |v, _, cx| v.set_theme(PlaygroundTheme::Light, cx)))
                .unwrap();
            tick();
        };
        let card_props = || {
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let card = view.page_snapshot().unwrap().block(id).unwrap();
                (
                    card.props["prop:style"].clone(),
                    card.props["prop:xywh"].clone(),
                )
            })
        };
        let original = card_props();
        for (idx, &(style, width, height)) in choices.iter().enumerate() {
            click(&trigger);
            let frame = snap();
            for &(key, _, _) in choices {
                let b = frame.elements[&format!("{TOOLBAR}.sub.style_{key}")].bounds;
                assert_eq!((b.width, b.height), (76.0, 76.0));
            }
            assert!(frame.elements[&format!("{TOOLBAR}.sub.style_{}", choices[0].0)].focused);
            if idx == 0 {
                capture_themes(&format!("edgeless-{id}"));
            }
            click(&format!("{TOOLBAR}.sub.style_{style}"));
            let (applied_style, frame) = card_props();
            assert_eq!(applied_style.as_str(), Some(style));
            let rect = super::parse_xywh(frame.as_str().unwrap()).unwrap();
            assert_eq!((rect.x, rect.y), (240.0, 220.0));
            assert_eq!((rect.w, rect.h), (width, height));
            app.update(|cx| {
                let view = win.read(cx).unwrap();
                let layout = view.edgeless.cached_surface_block_layout(id).unwrap();
                assert_eq!(layout.block(id).unwrap().body.content_height(), height);
            });
            if matches!(
                (id, style),
                ("linked-doc", "vertical") | ("attachment", "cubeThick")
            ) {
                capture_themes(&format!("edgeless-{id}-{style}"));
            }
            app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
                .unwrap();
            tick();
            assert_eq!(card_props(), original);
        }
    }
}

type CardWindow = (
    std::rc::Rc<ui::HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
);

fn open_card(id: &str, spec: BlockSpec, scale: f64, frame: [f64; 4]) -> CardWindow {
    let mut doc = DocState::new("card-styles", 101).unwrap();
    doc.workspace
        .create_page(HOME_PAGE_ID, "Card styles", 1)
        .unwrap();
    let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Card styles".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    page.add_block(id, spec, Some("surface"), None, 3).unwrap();
    page.set_block_prop(id, "prop:xywh", wire_frame(frame), 3)
        .unwrap();
    if scale != 1.0 {
        page.set_block_prop(
            id,
            "prop:scale",
            SessionValue::Any(Any::Float64(scale.into())),
            3,
        )
        .unwrap();
    }
    page.stop_capturing().unwrap();

    open_card_state(doc, id)
}

fn open_card_state(doc: DocState, id: &str) -> CardWindow {
    let platform = ui::HeadlessPlatform::new(1280, 800, 2.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(
                    PlaygroundOptions { mode: PlaygroundMode::Edgeless, ..Default::default() },
                    cx,
                );
                v.set_document(doc, cx);
                let mut directory = crate::directory::InMemoryDocDirectory::with_namespace("card-styles");
                directory.upsert_preview(
                    crate::directory::EditorDocId::from("linked-page"),
                    crate::directory::EditorDocPreview {
                        title: "Project plan".into(),
                        snippet: "The project starts with a short discovery phase. The team will map the current workflow, identify the main constraints, and review the findings with the design and engineering leads.

The next milestone is a working prototype. The team will test the core flow on desktop and mobile, then use the results to plan the release.".into(),
                        updated_at_ms: 1_796_720_400_000,
                        revision: 1,
                    },
                );
                v.set_doc_directory(Box::new(directory));
                v.set_edgeless_camera(40.0, 20.0, 1.0, cx);
                v.edgeless_set_selection([id.into()], cx);
                v
            })
        })
    }).unwrap();
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    platform.run_until_parked();
    (platform, app, win, hw)
}

fn wire_frame([x, y, w, h]: [f64; 4]) -> SessionValue {
    SessionValue::Any(Any::String(format!("[{x},{y},{w},{h}]")))
}

#[cfg(test)]
mod synced_doc_scale_tests {
    use blocksuite_editor::edgeless::{DragItemInitial, EdgelessGesture, HandleKind};
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::{Modifiers, point, px};
    use y_octo::{Any, SessionValue};

    use crate::PlaygroundView;

    use super::{EdgelessElementAction, frame, maybe_save_png, open_card};

    fn synced_doc_wire(view: &PlaygroundView, id: &str) -> ([f64; 4], Option<f64>, Option<f64>) {
        let card = view.page_snapshot().unwrap().block(id).unwrap();
        let xywh = serde_json::from_str(card.props["prop:xywh"].as_str().unwrap()).unwrap();
        let number = |key| card.props.get(key).and_then(serde_json::Value::as_f64);
        (xywh, number("prop:scale"), number("prop:preFoldHeight"))
    }

    fn synced_doc_drag_item(view: &PlaygroundView) -> DragItemInitial {
        let item = view.edgeless.authoring.single_selected().unwrap();
        DragItemInitial {
            id: item.id.clone(),
            kind: item.kind,
            surface_id: item.surface_id.clone(),
            rect: item.rect,
            rotate_deg: item.rotate_deg,
            scale: 1.0,
            flavour: None,
            connector_source: None,
            connector_target: None,
            connector_label_xywh: None,
        }
    }

    #[test]
    fn synced_doc_scale_drag_preserves_painted_and_stored_height() {
        const ID: &str = "synced";
        const MARKER: &str = "edgeless.block.synced";
        let mut height_changes = Vec::new();
        for (scale, zoom) in [(0.01, 6.0), (1.0, 0.5)] {
            for height in [48.0_f64, 390.0, 792.0] {
                let (_, app, win, hw) = open_card(
                    ID,
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "linked-page".into(),
                        caption: String::new(),
                    },
                    1.0,
                    [240.0, 100.0, 400.0, height],
                );
                app.update(|cx| {
                    win.update(cx, |v, _, cx| {
                        v.apply_edgeless_element_action(
                            EdgelessElementAction::MediaSetScale(scale),
                            cx,
                        );
                        if height == 48.0 {
                            v.edit_page(cx, |page| {
                                page.set_block_prop(
                                    ID,
                                    "prop:preFoldHeight",
                                    SessionValue::Any(Any::Float64((390.0 * scale).into())),
                                    4,
                                )?;
                                Ok(())
                            })
                            .unwrap();
                        }
                        v.set_edgeless_camera(40.0, 20.0, zoom, cx);
                    })
                })
                .unwrap();
                let paint = || frame(&app, win, &hw).elements[MARKER].bounds;
                let document = || {
                    app.update(|cx| {
                        let view = win.read(cx).unwrap();
                        (synced_doc_wire(view, ID), view.local_commits())
                    })
                };
                let before = paint();
                let (original, commits) = document();
                assert_eq!(original.2, (height == 48.0).then_some(390.0 * scale));
                app.update(|cx| {
                    win.update(cx, |v, _, cx| {
                        v.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                            start_world: (240.0, 100.0),
                            current_world: (248.0, 102.0),
                            initial: vec![synced_doc_drag_item(v)],
                            shift: false,
                            alt_clone: false,
                            pending_dblclick: None,
                        });
                        cx.notify();
                    })
                })
                .unwrap();
                let during = paint();
                assert_eq!(document(), (original, commits));
                if scale == 0.01 && height <= 390.0 {
                    maybe_save_png(&app, win, &format!("synced-drag-{height:.0}.png"));
                }
                app.update(|cx| {
                    win.update(cx, |v, window, cx| {
                        v.on_edgeless_left_up(
                            &ui::MouseUpEvent {
                                button: ui::MouseButton::Left,
                                position: point(px(during.x), px(during.y)),
                                modifiers: Modifiers::default(),
                                click_count: 1,
                            },
                            window,
                            cx,
                        );
                    })
                })
                .unwrap();
                let released = paint();
                let (released_wire, released_commits) = document();
                assert_eq!(released_commits, commits + 1);
                let [_, _, w, h] = original.0;
                assert_eq!(
                    released_wire,
                    ([248.0, 102.0, w, h], original.1, original.2)
                );
                app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
                    .unwrap();
                let undone = paint();
                let (undone_wire, _) = document();
                assert_eq!(undone_wire, original);
                assert_eq!(released.height, before.height);
                assert_eq!(undone.height, before.height);
                eprintln!(
                    "synced drag scale={scale} initial_height={height} paint={before:?} -> {during:?} -> {released:?} -> {undone:?} wire={original:?} -> {released_wire:?} -> {undone_wire:?}"
                );
                if during.height != before.height {
                    height_changes.push((scale, height, before.height, during.height));
                }
            }
        }
        assert!(
            height_changes.is_empty(),
            "dragged height changed: {height_changes:?}"
        );
    }

    #[test]
    fn synced_doc_scale_fold_uses_actual_scale_and_restores_document_on_undo() {
        const ID: &str = "synced";
        let (_, app, win, _) = open_card(
            ID,
            BlockSpec::EmbedSyncedDoc {
                page_id: "linked-page".into(),
                caption: String::new(),
            },
            1.0,
            [240.0, 100.0, 400.0, 390.0],
        );
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(0.01), cx);
                let initial = synced_doc_wire(v, ID);
                assert_eq!(initial, ([240.0, 100.0, 4.0, 3.9], Some(0.01), None));
                let commits = v.local_commits();
                assert!(v.toggle_embed_synced_doc_fold(ID, cx));
                let folded = synced_doc_wire(v, ID);
                assert!(v.toggle_embed_synced_doc_fold(ID, cx));
                let unfolded = synced_doc_wire(v, ID);
                assert_eq!(unfolded, (initial.0, initial.1, Some(0.0)));
                assert_eq!(v.local_commits(), commits + 2);
                v.history(false, w, cx).unwrap();
                assert_eq!(synced_doc_wire(v, ID), folded);
                v.history(false, w, cx).unwrap();
                let undone = synced_doc_wire(v, ID);
                assert_eq!(undone, initial);
                eprintln!(
                    "synced fold wire={initial:?} -> {folded:?} -> {unfolded:?} -> {undone:?}"
                );
                assert_eq!(
                    folded,
                    ([240.0, 100.0, 4.0, 0.48], Some(0.01), Some(3.9)),
                    "folded header height"
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn synced_doc_scale_resize_uses_stored_scale_above_the_fallback_range() {
        const ID: &str = "synced";
        let (_, app, win, _) = open_card(
            ID,
            BlockSpec::EmbedSyncedDoc {
                page_id: "linked-page".into(),
                caption: String::new(),
            },
            20.0,
            [240.0, 100.0, 500.0, 1200.0],
        );
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let initial = synced_doc_wire(v, ID);
                let item = synced_doc_drag_item(v);
                let commits = v.local_commits();
                v.edgeless.authoring.gesture = Some(EdgelessGesture::ResizeSelection {
                    handle: HandleKind::S,
                    start_world: (490.0, 1300.0),
                    current_world: (490.0, 101.0),
                    initial_box: item.rect,
                    initial: vec![item],
                    shift: false,
                    rotate_deg: 0.0,
                });
                v.on_edgeless_left_up(
                    &ui::MouseUpEvent {
                        button: ui::MouseButton::Left,
                        position: point(px(0.0), px(0.0)),
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    },
                    window,
                    cx,
                );
                let resized = synced_doc_wire(v, ID);
                assert_eq!(v.local_commits(), commits + 1);
                v.history(false, window, cx).unwrap();
                assert_eq!(synced_doc_wire(v, ID), initial);
                eprintln!("synced resize wire={initial:?} -> {resized:?} -> {initial:?}");
                assert_eq!(
                    resized,
                    ([478.0, 100.0, 24.0, 960.0], Some(20.0), Some(1200.0)),
                    "resized header height"
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn synced_doc_scale_overflow_keeps_the_legacy_frame_and_can_unfold() {
        const ID: &str = "synced";
        let (_, app, win, hw) = open_card(
            ID,
            BlockSpec::EmbedSyncedDoc {
                page_id: "linked-page".into(),
                caption: String::new(),
            },
            1e38,
            [240.0, 100.0, 400.0, 390.0],
        );
        let rendered = frame(&app, win, &hw);
        assert!(rendered.elements.contains_key("edgeless.block.synced"));
        assert!(
            !rendered
                .elements
                .contains_key("chrome.edgeless_element_toolbar.media_scale")
        );
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let initial = synced_doc_wire(v, ID);
                assert_eq!(initial, ([240.0, 100.0, 400.0, 390.0], Some(1e38), None));
                let commits = v.local_commits();
                assert!(!v.toggle_embed_synced_doc_fold(ID, cx));
                assert_eq!(v.local_commits(), commits);
                assert_eq!(synced_doc_wire(v, ID), initial);

                v.edit_page(cx, |page| {
                    page.set_block_prop(
                        ID,
                        "prop:preFoldHeight",
                        SessionValue::Any(Any::Float64(520.0.into())),
                        4,
                    )?;
                    Ok(())
                })
                .unwrap();
                let folded = synced_doc_wire(v, ID);
                assert!(v.toggle_embed_synced_doc_fold(ID, cx));
                assert_eq!(
                    synced_doc_wire(v, ID),
                    ([240.0, 100.0, 400.0, 520.0], Some(1e38), Some(0.0))
                );
                v.history(false, window, cx).unwrap();
                assert_eq!(synced_doc_wire(v, ID), folded);
            })
        })
        .unwrap();
    }
}

#[test]
fn edgeless_stored_card_scale_writes_preset_and_custom_geometry() {
    use blocksuite_playground_doc::read::ExternalEmbedKind;

    const ID: &str = "iframe";
    const SCALE: &str = "chrome.edgeless_element_toolbar.media_scale";
    const INPUT: &str = "chrome.edgeless_element_toolbar.sub.scale_input";
    let (platform, app, win, hw) = open_card(
        ID,
        BlockSpec::ExternalEmbed {
            kind: ExternalEmbedKind::Iframe,
            url: "https://example.com".into(),
            title: Some("Example".into()),
            description: None,
            html: None,
            caption: String::new(),
        },
        1.0,
        [240.125, 220.625, 100.0, 100.0],
    );
    let before = frame(&app, win, &hw);
    assert_eq!(before.elements[SCALE].text.as_deref(), Some("100%"));
    app.update(|cx| {
        let view = win.read(cx).unwrap();
        let card = view.page_snapshot().unwrap().block(ID).unwrap();
        assert!(!card.props.contains_key("prop:scale"));
    });
    for (percent, custom) in [
        (1, true),
        (50, false),
        (100, false),
        (200, false),
        (400, true),
    ] {
        click(&app, win, &hw, &platform, SCALE);
        if custom {
            click(&app, win, &hw, &platform, INPUT);
            for key in percent.to_string().chars().map(|digit| digit.to_string()) {
                keystroke(&app, win, &hw, &platform, &key, Modifiers::default());
            }
            keystroke(&app, win, &hw, &platform, "enter", Modifiers::default());
        } else {
            click(
                &app,
                win,
                &hw,
                &platform,
                &format!("{TOOLBAR}.sub.scale_{percent}"),
            );
        }
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let card = view.page_snapshot().unwrap().block(ID).unwrap();
            let [x, y, w, h] =
                serde_json::from_str::<[f64; 4]>(card.props["prop:xywh"].as_str().unwrap())
                    .unwrap();
            assert_eq!([x, y], [240.125, 220.625]);
            assert!(
                (w - f64::from(percent)).abs() < 1e-9,
                "{percent}% width {w}"
            );
            assert!(
                (h - f64::from(percent)).abs() < 1e-9,
                "{percent}% height {h}"
            );
            assert_eq!(
                card.props["prop:scale"].as_f64(),
                Some(f64::from(percent) / 100.0)
            );
        });
    }
}

#[test]
fn invalid_legacy_card_scales_stay_untouched_and_embed_view_writes_a_default_scale() {
    use blocksuite_playground_doc::read::{BlockContent, ExternalEmbedKind};

    const ID: &str = "card";
    const SCALE: &str = "chrome.edgeless_element_toolbar.media_scale";
    let iframe = BlockSpec::ExternalEmbed {
        kind: ExternalEmbedKind::Iframe,
        url: "https://example.com".into(),
        title: Some("Example".into()),
        description: None,
        html: None,
        caption: String::new(),
    };
    let linked = BlockSpec::EmbedLinkedDoc {
        page_id: "linked-page".into(),
        style: "vertical".into(),
        caption: String::new(),
    };
    // A card that stays keeps its invalid scale and offers no Scale. `Embed view` of a linked
    // card writes a new synced card at 800 × 455 with the default scale, as BlockSuite
    // `convertToEmbed` does.
    for (spec, old_scale, convert) in [
        (iframe.clone(), 0.0, false),
        (iframe.clone(), -0.05, false),
        (iframe, 1e300, false),
        (linked, 1e300, true),
    ] {
        let scale = if convert { 1.0 } else { old_scale };
        let (platform, app, win, hw) =
            open_card(ID, spec, old_scale, [240.125, 220.625, 364.0, 390.0]);
        if convert {
            app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_camera(40.0, 20.0, 0.65, cx)))
                .unwrap();
            frame(&app, win, &hw);
            click(&app, win, &hw, &platform, &format!("{TOOLBAR}.media_view"));
            click(
                &app,
                win,
                &hw,
                &platform,
                &format!("{TOOLBAR}.sub.view_embed"),
            );
        }
        let rendered = frame(&app, win, &hw);
        assert_eq!(
            rendered.elements.contains_key(SCALE),
            convert,
            "{old_scale:e}"
        );
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let selected = v.edgeless.authoring.single_selected().unwrap();
                let id = selected.id.clone();
                assert!(selected.rect.w > 0.0 && selected.rect.h > 0.0);
                assert!(
                    rendered
                        .elements
                        .contains_key(&format!("edgeless.block.{id}"))
                );
                let block = v.page_snapshot().unwrap().block(&id).unwrap();
                if convert {
                    assert_ne!(id, ID);
                    assert!(matches!(block.content, BlockContent::EmbedSyncedDoc { .. }));
                    let frame = block.props["prop:xywh"].as_str().unwrap();
                    assert_eq!(
                        serde_json::from_str::<[f64; 4]>(frame).unwrap(),
                        // `format_xywh` keeps two decimals.
                        [240.13, 220.63, 800.0, 455.0]
                    );
                }
                let props = block.props.clone();
                assert_eq!(props["prop:scale"].as_f64(), Some(scale));
                let commits = v.local_commits();
                v.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(1.0), cx);
                assert_eq!(v.local_commits(), commits);
                assert_eq!(v.page_snapshot().unwrap().block(&id).unwrap().props, props);
            })
        })
        .unwrap();
    }
}

#[test]
fn edgeless_stored_card_scale_rejects_unrenderable_frame_writes() {
    const ID: &str = "synced";
    let spec = BlockSpec::EmbedSyncedDoc {
        page_id: "linked-page".into(),
        caption: String::new(),
    };
    for (dimensions, old_scale, new_scale) in [
        ([-0.0, 390.0], 1.0, 0.5),
        ([364.0, 390.0], 1e-38, 0.01),
        ([1e-6, 1e-6], 1e38, 0.01),
    ] {
        let (_, app, win, _) = open_card(ID, spec.clone(), 1.0, [240.125, 220.625, 364.0, 390.0]);
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.edit_page(cx, |page| {
                    page.set_block_prop(
                        ID,
                        "prop:xywh",
                        wire_frame([240.125, 220.625, dimensions[0], dimensions[1]]),
                        4,
                    )?;
                    page.set_block_prop(
                        ID,
                        "prop:scale",
                        SessionValue::Any(Any::Float64(old_scale.into())),
                        4,
                    )?;
                    Ok(())
                })
                .unwrap();
                assert_eq!(v.edgeless.authoring.single_selected().unwrap().id, ID);
                let props = v.page_snapshot().unwrap().block(ID).unwrap().props.clone();
                let commits = v.local_commits();
                v.apply_edgeless_element_action(
                    EdgelessElementAction::MediaSetScale(new_scale),
                    cx,
                );
                assert_eq!(v.local_commits(), commits);
                assert_eq!(v.page_snapshot().unwrap().block(ID).unwrap().props, props);
            })
        })
        .unwrap();
    }
}

#[test]
fn changing_a_scaled_bookmark_style_resets_scale_and_undo_restores_its_frame() {
    let id = "bookmark";
    let (platform, app, win, hw) = open_card(
        id,
        BlockSpec::Bookmark {
            url: "https://example.com".into(),
            title: Some("Project notes".into()),
            description: None,
        },
        2.0,
        [240.0, 220.0, 720.0, 240.0],
    );
    let read_style_frame_scale = || {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let card = view.page_snapshot().unwrap().block(id).unwrap();
            let bounds = super::parse_xywh(card.props["prop:xywh"].as_str().unwrap()).unwrap();
            (
                card.props["prop:style"].as_str().unwrap().to_owned(),
                (bounds.w, bounds.h),
                card.props["prop:scale"].as_f64().unwrap(),
            )
        })
    };
    let apply = |action| {
        app.update(|cx| win.update(cx, |v, _, cx| v.apply_edgeless_element_action(action, cx)))
            .unwrap();
        hw.request_frame();
        platform.run_until_parked();
    };
    let original = read_style_frame_scale();
    assert_eq!(original, ("horizontal".into(), (720.0, 240.0), 2.0));
    apply(EdgelessElementAction::MediaSetCardStyle("list".into()));
    let list = ("list".into(), (752.0, 46.0), 1.0);
    assert_eq!(read_style_frame_scale(), list);
    apply(EdgelessElementAction::MediaSetScale(1.0));
    assert_eq!(read_style_frame_scale(), list);
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    assert_eq!(read_style_frame_scale(), original);
}

#[test]
fn edgeless_linked_doc_scale_uses_stored_geometry_and_supports_custom_input_undo_and_reopen() {
    const ID: &str = "linked-card";
    const NEIGHBOR: &str = "neighbor";
    const SCALE: &str = "chrome.edgeless_element_toolbar.media_scale";
    const INPUT: &str = "chrome.edgeless_element_toolbar.sub.scale_input";
    const BEFORE: [f64; 4] = [240.125, 220.625, 364.0, 390.0];
    const HALF: [f64; 4] = [240.125, 220.625, 182.0, 195.0];
    const CUSTOM: [f64; 4] = [240.125, 220.625, 273.0, 292.5];
    const PEER: [f64; 4] = [680.0, 220.625, 364.0, 390.0];

    let spec = BlockSpec::EmbedLinkedDoc {
        page_id: "linked-page".into(),
        style: "vertical".into(),
        caption: String::new(),
    };
    let (platform, app, win, hw) = open_card(ID, spec.clone(), 1.0, BEFORE);
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edit_page(cx, move |p| {
                p.add_block(NEIGHBOR, spec, Some("surface"), None, 4)?;
                p.set_block_prop(NEIGHBOR, "prop:xywh", wire_frame(PEER), 4)?;
                Ok(())
            })
            .unwrap();
            v.edgeless_set_selection([ID.into(), NEIGHBOR.into()], cx);
        })
        .unwrap();
    });
    let press = |id| click(&app, win, &hw, &platform, id);
    let key = |key| keystroke(&app, win, &hw, &platform, key, Modifiers::default());
    let snap = || frame(&app, win, &hw);
    let check_doc = |expected: [f64; 4]| {
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            let snap = view.page_snapshot().unwrap();
            for (id, expected) in [(ID, expected), (NEIGHBOR, PEER)] {
                let card = snap.block(id).unwrap();
                let raw = card.props["prop:xywh"].as_str().unwrap();
                assert_eq!(serde_json::from_str::<[f64; 4]>(raw).unwrap(), expected);
                assert!(!card.props.contains_key("prop:scale"));
            }
        });
    };
    assert!(!snap().elements.contains_key(SCALE));
    app.update(|cx| win.update(cx, |v, _, cx| v.edgeless_set_selection([], cx)))
        .unwrap();
    press("edgeless.block.linked-card");
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("100%"));
    maybe_save_png(&app, win, "card-scale-before-action.png");
    press(SCALE);
    let menu = snap();
    for percent in [50, 100, 200] {
        let row = &menu.elements[&format!("{TOOLBAR}.sub.scale_{percent}")];
        assert_eq!(row.text.as_deref(), Some(format!("{percent}%").as_str()));
    }
    assert!(
        !menu
            .elements
            .contains_key(&format!("{TOOLBAR}.sub.scale_75"))
    );
    maybe_save_png(&app, win, "card-scale-menu.png");
    press("chrome.edgeless_element_toolbar.sub.scale_50");
    check_doc(HALF);
    let after = snap();
    assert_eq!(after.elements[SCALE].text.as_deref(), Some("50%"));
    let card = &after.elements["edgeless.block.linked-card"].bounds;
    assert_eq!((card.width, card.height), (182.0, 195.0));
    let peer = &after.elements["edgeless.block.neighbor"].bounds;
    assert_eq!((peer.width, peer.height), (364.0, 390.0));
    maybe_save_png(&app, win, "card-scale-half.png");
    press(SCALE);
    press(INPUT);
    key("2");
    key("escape");
    check_doc(HALF);
    assert!(!snap().elements.contains_key(INPUT));
    press(SCALE);
    press(INPUT);
    for value in ["7", "5", "enter"] {
        key(value);
    }
    check_doc(CUSTOM);
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("75%"));
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    check_doc(HALF);
    app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
        .unwrap();
    check_doc(BEFORE);
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.history(true, w, cx).unwrap();
            let update = v.page_mut().unwrap().encode_update_v1().unwrap();
            let mut reopened = DocState::new("reopened", 102).unwrap();
            reopened
                .workspace
                .create_page(HOME_PAGE_ID, "Card styles", 1)
                .unwrap();
            reopened
                .workspace
                .ensure_page(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&update)
                .unwrap();
            v.set_document(reopened, cx);
            v.set_edgeless_camera(40.0, 20.0, 1.0, cx);
            v.edgeless_set_selection([ID.into()], cx);
        })
        .unwrap();
    });
    check_doc(HALF);
    assert_eq!(snap().elements[SCALE].text.as_deref(), Some("50%"));
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.set_edgeless_readonly(true, w, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(2.0), cx);
        })
        .unwrap();
    });
    assert!(!snap().elements.contains_key(SCALE));
    check_doc(HALF);
}

#[test]
fn edgeless_card_scale_rejects_invalid_values_and_persists_valid_edits() {
    use blocksuite_playground_doc::read::ExternalEmbedKind;

    const ID: &str = "card";
    const TRIGGER: &str = "chrome.edgeless_element_toolbar.media_scale";
    const INPUT: &str = "chrome.edgeless_element_toolbar.sub.scale_input";
    const HALF_PRESET: &str = "chrome.edgeless_element_toolbar.sub.scale_50";
    const START: [f64; 4] = [240.125, 220.625, 273.0, 292.5];
    const FULL: [f64; 4] = [240.125, 220.625, 364.0, 390.0];
    const HALF: [f64; 4] = [240.125, 220.625, 182.0, 195.0];

    let linked = BlockSpec::EmbedLinkedDoc {
        page_id: "linked-page".into(),
        style: "vertical".into(),
        caption: String::new(),
    };
    let synced = BlockSpec::EmbedSyncedDoc {
        page_id: "linked-page".into(),
        caption: String::new(),
    };
    let iframe = BlockSpec::ExternalEmbed {
        kind: ExternalEmbedKind::Iframe,
        url: "https://example.com".into(),
        title: Some("Example".into()),
        description: None,
        html: None,
        caption: String::new(),
    };
    for (spec, stored) in [(linked, false), (synced, true), (iframe, true)] {
        let (platform, app, win, hw) = open_card(ID, spec, if stored { 0.75 } else { 1.0 }, START);
        let check =
            |app: &ui::ApplicationHandle, win: ui::WindowHandle<PlaygroundView>, bounds, scale| {
                app.update(|cx| {
                    let node = win
                        .read(cx)
                        .unwrap()
                        .page_snapshot()
                        .unwrap()
                        .block(ID)
                        .unwrap();
                    assert_eq!(
                        serde_json::from_str::<[f64; 4]>(node.props["prop:xywh"].as_str().unwrap())
                            .unwrap(),
                        bounds
                    );
                    assert_eq!(
                        node.props.get("prop:scale").and_then(|v| v.as_f64()),
                        stored.then_some(scale)
                    );
                });
            };
        let commits = app.update(|cx| win.read(cx).unwrap().local_commits());
        for scale in [0.0, -0.05, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.apply_edgeless_element_action(EdgelessElementAction::MediaSetScale(scale), cx)
                })
            })
            .unwrap();
        }
        click(&app, win, &hw, &platform, TRIGGER);
        click(&app, win, &hw, &platform, INPUT);
        let key = |k| keystroke(&app, win, &hw, &platform, k, Modifiers::default());
        for invalid in [&["0"][..], &["-", "5"][..]] {
            for &value in invalid {
                key(value);
            }
            key("enter");
            check(&app, win, START, 0.75);
            let snap = frame(&app, win, &hw);
            assert!(snap.elements[INPUT].focused);
            assert_eq!(snap.elements[TRIGGER].text.as_deref(), Some("75%"));
            assert_eq!(
                app.update(|cx| win.read(cx).unwrap().local_commits()),
                commits
            );
        }
        for digit in ["1", "0", "0", "enter"] {
            key(digit);
        }
        check(&app, win, FULL, 1.0);
        app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
            .unwrap();
        check(&app, win, START, 0.75);
        let update = app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.history(true, w, cx).unwrap();
                v.page_mut().unwrap().encode_update_v1().unwrap()
            })
            .unwrap()
        });
        let mut reopened = DocState::new("card-styles", 102).unwrap();
        reopened
            .workspace
            .create_page(HOME_PAGE_ID, "Card styles", 1)
            .unwrap();
        reopened
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&update)
            .unwrap();
        let (platform, app, win, hw) = open_card_state(reopened, ID);
        check(&app, win, FULL, 1.0);
        assert_eq!(
            frame(&app, win, &hw).elements[TRIGGER].text.as_deref(),
            Some("100%")
        );
        click(&app, win, &hw, &platform, TRIGGER);
        click(&app, win, &hw, &platform, HALF_PRESET);
        check(&app, win, HALF, 0.5);
        app.update(|cx| win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap()))
            .unwrap();
        check(&app, win, FULL, 1.0);
    }
}

#[test]
fn edgeless_card_scale_owns_preedit_and_canvas_shortcuts_until_dismissed() {
    use ui::{KeyDownEvent, Keystroke, PlatformInput, PlatformWindow as _};

    const TRIGGER: &str = "chrome.edgeless_element_toolbar.media_scale";
    const INPUT: &str = "chrome.edgeless_element_toolbar.sub.scale_input";
    for prefer_character_input in [false, true] {
        let (platform, app, win, hw) = open_card(
            "card",
            BlockSpec::EmbedLinkedDoc {
                page_id: "linked-page".into(),
                style: "vertical".into(),
                caption: String::new(),
            },
            1.0,
            [240.125, 220.625, 364.0, 390.0],
        );
        click(&app, win, &hw, &platform, TRIGGER);
        click(&app, win, &hw, &platform, INPUT);
        keystroke(&app, win, &hw, &platform, "7", Modifiers::default());
        let mut platform_window = hw.clone();
        let mut input = platform_window.take_input_handler().expect("scale input");
        input.replace_and_mark_text_in_range(None, "に", None);
        assert_eq!(input.marked_text_range(), Some(1..2));
        platform_window.set_input_handler(input);
        let dispatch = |key: &str| {
            hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    key: key.into(),
                    key_char: (key.len() == 1).then(|| key.into()),
                    modifiers: Modifiers::default(),
                },
                is_held: false,
                prefer_character_input,
            }));
            platform.run_until_parked();
            frame(&app, win, &hw)
        };
        let commits = app.update(|cx| win.read(cx).unwrap().local_commits());
        let composing = dispatch("h");
        assert!(composing.elements[INPUT].focused);
        assert_eq!(composing.elements[INPUT].text.as_deref(), Some("7に"));
        let cancelled = dispatch("escape");
        assert!(cancelled.elements[INPUT].focused);
        assert_eq!(cancelled.elements[INPUT].text.as_deref(), Some("7"));
        let mut input = platform_window
            .take_input_handler()
            .expect("scale input after cancel");
        assert_eq!(input.marked_text_range(), None);
        platform_window.set_input_handler(input);
        let typed = dispatch("f");
        assert_eq!(typed.elements[INPUT].text.as_deref(), Some("7f"));
        let dismissed = dispatch("escape");
        assert!(!dismissed.elements.contains_key(INPUT));
        assert!(dismissed.elements.contains_key(TRIGGER));
        app.update(|cx| {
            let view = win.read(cx).unwrap();
            assert_eq!(view.edgeless.authoring.tool, super::EdgelessTool::Select);
            assert_eq!(view.local_commits(), commits);
        });
    }
}
