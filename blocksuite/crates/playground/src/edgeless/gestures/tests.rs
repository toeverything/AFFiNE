use std::path::PathBuf;

use blocksuite_playground_doc::{
    read::NoteDisplayMode,
    schema::{BlockSpec, ParagraphType},
};
use ui::{
    AppContext, FrameSnapshot, HeadlessPlatform, HeadlessWindow, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, PlatformInput, Point, WindowHandle, audit_frame_snapshot,
    point, px,
};
use y_octo::{Any, SessionValue};

use super::{EdgelessTool, note_collapse, note_collapsed_height};
use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState,
};
use blocksuite_editor::edgeless::parse_xywh;

#[cfg(test)]
mod cases {
    use super::*;

    fn build_scene1_doc() -> DocState {
        let mut state = DocState::new("w", 901).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Architecture Design Spec", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Architecture Design Spec".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "note-page",
            BlockSpec::Note {
                xywh: Some("[60,90,460,300]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "np-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H3,
                text: "Page-Synced Overview".into(),
            },
            Some("note-page"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "np-2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Changes here stay synchronized with Page mode.".into(),
            },
            Some("note-page"),
            None,
            5,
        )
        .unwrap();
        page.add_block(
            "np-3",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Header toggles fold state or jumps to Page view.".into(),
            },
            Some("note-page"),
            None,
            6,
        )
        .unwrap();
        page.add_block(
            "note-active",
            BlockSpec::Note {
                xywh: Some("[580,90,460,300]".into()),
            },
            Some("root"),
            None,
            7,
        )
        .unwrap();
        page.set_block_prop(
            "note-active",
            "prop:displayMode",
            SessionValue::Any(Any::String(NoteDisplayMode::EdgelessOnly.as_str().into())),
            8,
        )
        .unwrap();
        page.add_block(
            "na-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H3,
                text: "Active Note Editor".into(),
            },
            Some("note-active"),
            None,
            9,
        )
        .unwrap();
        page.add_block(
            "na-2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Editing reveals the 20px frame shadow and ring.".into(),
            },
            Some("note-active"),
            None,
            10,
        )
        .unwrap();
        state
    }

    fn build_scene2_doc() -> DocState {
        let mut state = DocState::new("w", 902).unwrap();
        state
            .workspace
            .create_page("doc:design-system", "Design Tokens & Spec", 1)
            .unwrap();
        {
            let target = state.workspace.ensure_page("doc:design-system").unwrap();
            target
                .add_block(
                    "ds-root",
                    BlockSpec::Page {
                        title: "Design Tokens & Spec".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
            target
                .add_block(
                    "ds-note",
                    BlockSpec::Note { xywh: None },
                    Some("ds-root"),
                    None,
                    2,
                )
                .unwrap();
            target
                .add_block(
                    "ds-p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H3,
                        text: "Color & Elevation Tokens".into(),
                    },
                    Some("ds-note"),
                    None,
                    3,
                )
                .unwrap();
            target
                .add_block(
                    "ds-p2",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Active halo ring uses affine-active-shadow.".into(),
                    },
                    Some("ds-note"),
                    None,
                    4,
                )
                .unwrap();
        }
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Workspace Canvas", 5)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Workspace Canvas".into(),
            },
            None,
            None,
            5,
        )
        .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 6)
            .unwrap();
        page.add_block(
            "note-collapsed",
            BlockSpec::Note {
                xywh: Some("[60,90,460,180]".into()),
            },
            Some("root"),
            None,
            7,
        )
        .unwrap();
        page.set_block_prop(
            "note-collapsed",
            "prop:displayMode",
            SessionValue::Any(Any::String(NoteDisplayMode::EdgelessOnly.as_str().into())),
            8,
        )
        .unwrap();
        page.set_note_edgeless_prop(
            "note-collapsed",
            &["collapse"],
            SessionValue::Any(Any::True),
            8,
        )
        .unwrap();
        page.set_note_edgeless_prop(
            "note-collapsed",
            &["collapsedHeight"],
            SessionValue::Any(Any::Float64(180.0.into())),
            8,
        )
        .unwrap();
        for idx in 1..=7 {
            page.add_block(
            &format!("nc-p{idx}"),
            BlockSpec::Paragraph {
                paragraph_type: if idx == 1 {
                    ParagraphType::H3
                } else {
                    ParagraphType::Text
                },
                text: if idx == 1 {
                    "Overflowing Research Notes".into()
                } else {
                    format!(
                        "Line {idx}: Detailed architectural findings clipped past collapsed height."
                    )
                },
            },
            Some("note-collapsed"),
            None,
            8 + idx as u64,
        )
        .unwrap();
        }
        page.add_block(
            "embed-synced-1",
            BlockSpec::EmbedSyncedDoc {
                page_id: "doc:design-system".into(),
                caption: String::new(),
            },
            Some("surf"),
            None,
            20,
        )
        .unwrap();
        page.set_block_xywh("embed-synced-1", [580.0, 90.0, 460.0, 260.0], 21)
            .unwrap();
        state
    }

    fn open_edgeless_headless(
        state: DocState,
        theme: PlaygroundTheme,
    ) -> (
        std::rc::Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<PlaygroundView>,
        HeadlessWindow,
    ) {
        open_edgeless_headless_with_camera(state, theme, Some((-20.0, 0.0, 1.0)))
    }

    fn open_edgeless_headless_with_camera(
        state: DocState,
        theme: PlaygroundTheme,
        camera: Option<(f32, f32, f32)>,
    ) -> (
        std::rc::Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<PlaygroundView>,
        HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_w, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme,
                                mode: PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(state, cx);
                        if let Some((x, y, zoom)) = camera {
                            view.set_edgeless_camera(x, y, zoom, cx);
                        }
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        (platform, app, win, hw)
    }

    fn snap_center(snap: &FrameSnapshot, id: &str) -> Point<Pixels> {
        let b = snap.elements[id].bounds;
        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
    }

    fn click_screen_pt(hw: &HeadlessWindow, platform: &HeadlessPlatform, pt: Point<Pixels>) {
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: pt,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: pt,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
    }

    #[test]
    fn showcase_note_header_paints_and_toggles_at_each_zoom() {
        const HEADER: &str = "edgeless.note.showcase-note.header";
        const TOGGLE: &str = "edgeless.note.showcase-note.header.toggle";
        for (zoom, use_default) in [
            (0.48365527, true),
            (1.0, false),
            (0.64, false),
            (0.4096, false),
            (0.25, false),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(PlaygroundView::new)
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();

            let switch = app
                .update(|cx| {
                    win.update(cx, |view, window, _| {
                        assert_eq!(view.mode, PlaygroundMode::Page);
                        snap_center(window.frame_snapshot(), "chrome.mode_switcher.edgeless")
                    })
                })
                .unwrap();
            hw.simulate_click(switch);
            platform.run_until_parked();
            platform.advance_clock(std::time::Duration::from_millis(250));
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert_eq!(view.mode, PlaygroundMode::Edgeless);
                    if !use_default {
                        view.set_edgeless_camera(-200.0 / zoom, -144.0 / zoom, zoom, cx);
                    }
                })
            })
            .unwrap();
            hw.request_frame();

            let fold = app
                .update(|cx| {
                    win.update(cx, |view, window, _| {
                        assert!((view.edgeless_camera().zoom - zoom).abs() < 0.00001);
                        snap_center(window.frame_snapshot(), TOGGLE)
                    })
                })
                .unwrap();
            click_screen_pt(&hw, &platform, fold);

            let expand = app
                .update(|cx| {
                    win.update(cx, |view, window, _| {
                        let frame = window.frame_snapshot();
                        let note = view
                            .page_snapshot()
                            .unwrap()
                            .block("showcase-note")
                            .unwrap();
                        assert!(note_collapse(note), "zoom {zoom}");
                        assert_eq!(note_collapsed_height(note), Some(48.0));

                        let item = view
                            .edgeless
                            .authoring
                            .painted_items
                            .iter()
                            .find(|item| item.id == "showcase-note")
                            .unwrap();
                        let (origin, _) = view.canvas_rect(window);
                        let top = view
                            .edgeless_camera()
                            .world_to_screen(point(px(item.rect.x), px(item.rect.y)), origin);
                        let height = item.rect.h * zoom;
                        let (_, _, _, hh) = PlaygroundView::compute_page_note_header_bounds(
                            (
                                f32::from(top.x),
                                f32::from(top.y),
                                item.rect.w * zoom,
                                height,
                            ),
                            item.scale,
                            zoom,
                        )
                        .expect("folded note must keep its header at the current zoom");
                        assert!((hh - 48.0 * zoom).abs() < 0.00001);

                        let header = &frame.elements[HEADER];
                        assert_eq!(header.text.as_deref(), Some("Native BlockSuite Playground"));
                        assert!((header.bounds.y - f32::from(top.y)).abs() <= 1.0);
                        assert!((header.bounds.height - height).abs() <= 1.0);
                        for id in [
                            TOGGLE,
                            "edgeless.note.showcase-note.header.info",
                            "edgeless.note.showcase-note.header.view_in_page",
                            "edgeless.note.showcase-note.header.link",
                        ] {
                            let target = &frame.elements[id];
                            assert!(target.interactive, "{id}, zoom {zoom}");
                            assert!((target.bounds.height - 32.0 * zoom).abs() <= 1.0);
                            assert!(target.bounds.y >= header.bounds.y);
                            assert!(target.bounds.bottom() <= header.bounds.bottom());
                        }

                        let scene = window.rendered_scene();
                        let toggle = frame.elements[TOGGLE].bounds;
                        assert!(
                            scene.monochrome_sprites.iter().any(|sprite| {
                                let center = sprite.bounds.center();
                                (toggle.x..toggle.right()).contains(&center.x.as_f32())
                                    && (toggle.y..toggle.bottom()).contains(&center.y.as_f32())
                            }),
                            "folded arrow must paint at zoom {zoom}"
                        );
                        let title_left = toggle.right();
                        let title_right = title_left + 220.0 * zoom;
                        let in_title = |p: ui::Point<ui::ScaledPixels>| {
                            (title_left..title_right).contains(&p.x.as_f32())
                                && p.y.as_f32() >= header.bounds.y
                                && p.y.as_f32() < header.bounds.bottom()
                        };
                        let title_glyphs = scene
                            .monochrome_sprites
                            .iter()
                            .filter(|sprite| in_title(sprite.bounds.center()))
                            .count()
                            + scene
                                .subpixel_sprites
                                .iter()
                                .filter(|sprite| in_title(sprite.bounds.center()))
                                .count();
                        assert!(title_glyphs > 10, "folded title must paint at zoom {zoom}");
                        snap_center(frame, TOGGLE)
                    })
                })
                .unwrap();
            click_screen_pt(&hw, &platform, expand);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let note = view
                        .page_snapshot()
                        .unwrap()
                        .block("showcase-note")
                        .unwrap();
                    assert!(!note_collapse(note), "zoom {zoom}");
                    assert_eq!(note_collapsed_height(note), Some(48.0));
                    assert!((view.edgeless_camera().zoom - zoom).abs() < 0.00001);
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn folded_note_header_fits_narrow_or_short_geometry() {
        const NOTE: &str = "note-page";
        const HEADER: &str = "edgeless.note.note-page.header";
        const TOGGLE: &str = "edgeless.note.note-page.header.toggle";
        for (width, height, header_size, show_actions) in
            [(40.0, 48.0, 40.0, false), (460.0, 10.0, 10.0, true)]
        {
            let mut state = build_scene1_doc();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_note_edgeless_prop(NOTE, &["collapse"], SessionValue::Any(Any::True), 100)
                .unwrap();
            page.set_note_edgeless_prop(
                NOTE,
                &["collapsedHeight"],
                SessionValue::Any(Any::Float64(48.0.into())),
                101,
            )
            .unwrap();
            page.set_block_xywh(NOTE, [60.0, 90.0, width, height], 102)
                .unwrap();
            let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
            let expand = app
                .update(|cx| {
                    win.update(cx, |_, w, _| {
                        let frame = w.frame_snapshot();
                        let header = frame.elements[HEADER].bounds;
                        let toggle = &frame.elements[TOGGLE];
                        assert_eq!(header.width, width as f32);
                        assert_eq!(header.height, header_size);
                        assert!(toggle.interactive);
                        assert!(
                            toggle.bounds.x >= header.x && toggle.bounds.right() <= header.right()
                        );
                        assert!(
                            toggle.bounds.y >= header.y
                                && toggle.bounds.bottom() <= header.bottom()
                        );
                        assert_eq!(
                            frame
                                .elements
                                .contains_key("edgeless.note.note-page.header.info"),
                            show_actions
                        );
                        assert_eq!(
                            frame
                                .elements
                                .contains_key("edgeless.note.note-page.header.view_in_page"),
                            show_actions
                        );
                        snap_center(frame, TOGGLE)
                    })
                })
                .unwrap();
            click_screen_pt(&hw, &platform, expand);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let note = view.page_snapshot().unwrap().block(NOTE).unwrap();
                    assert!(!note_collapse(note));
                    assert_eq!(note_collapsed_height(note), Some(48.0));
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn cold_folded_note_header_paints_and_expands_at_quarter_zoom() {
        const NOTE: &str = "note-page";
        const HEADER: &str = "edgeless.note.note-page.header";
        const TOGGLE: &str = "edgeless.note.note-page.header.toggle";
        for (width, height) in [(460.0, 10.0), (0.0, 10.0), (460.0, 0.0)] {
            let mut state = build_scene1_doc();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_note_edgeless_prop(NOTE, &["collapse"], SessionValue::Any(Any::True), 100)
                .unwrap();
            page.set_note_edgeless_prop(
                NOTE,
                &["collapsedHeight"],
                SessionValue::Any(Any::Float64(48.0.into())),
                101,
            )
            .unwrap();
            page.set_block_xywh(NOTE, [0.0, 0.0, width, height], 102)
                .unwrap();
            let bytes = page.encode_update_v1().unwrap();
            let (platform, app, win, hw) = open_edgeless_headless_with_camera(
                reopen_canvas(&bytes, 997),
                PlaygroundTheme::Light,
                Some((-800.0, -576.0, 0.25)),
            );
            let sw = width as f32 * 0.25;
            let sh = height as f32 * 0.25;
            let bounds =
                PlaygroundView::compute_page_note_header_bounds((200.0, 144.0, sw, sh), 1.0, 0.25);
            let expand = app
                .update(|cx| {
                    win.update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        if width == 0.0 || height == 0.0 {
                            assert_eq!(bounds, None);
                            assert!(!frame.elements.contains_key(HEADER));
                            assert!(!frame.elements.contains_key(TOGGLE));
                            return None;
                        }
                        assert_eq!(bounds, Some((200.0, 144.0, 115.0, 2.5)));
                        let header = frame.elements[HEADER].bounds;
                        let toggle = &frame.elements[TOGGLE];
                        assert_eq!(header.width, 115.0);
                        assert!((2.0..=3.0).contains(&header.height));
                        assert!(toggle.interactive);
                        assert!(toggle.bounds.width > 0.0 && toggle.bounds.height > 0.0);
                        let violations = audit_frame_snapshot(frame);
                        assert!(violations.is_empty(), "{violations:?}");
                        Some(snap_center(frame, TOGGLE))
                    })
                })
                .unwrap();
            if let Some(expand) = expand {
                click_screen_pt(&hw, &platform, expand);
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        let note = view.page_snapshot().unwrap().block(NOTE).unwrap();
                        assert!(!note_collapse(note));
                        assert_eq!(note_collapsed_height(note), Some(48.0));
                    })
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn collapsed_note_uses_v1_xywh_height_after_cold_open() {
        const NOTE_ID: &str = "note-collapsed";
        let mut state = build_scene2_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.set_note_edgeless_prop(
            NOTE_ID,
            &["scale"],
            SessionValue::Any(Any::Float64(1.0.into())),
            82,
        )
        .unwrap();
        page.set_block_xywh(NOTE_ID, [0.0, 0.0, 460.0, 260.0], 83)
            .unwrap();
        let bytes = page.encode_update_v1().unwrap();
        let (_, app, win, _) =
            open_edgeless_headless(reopen_canvas(&bytes, 997), PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                let note = view.page_snapshot().unwrap().block(NOTE_ID).unwrap();
                assert!(note_collapse(note));
                assert_eq!(note_collapsed_height(note), Some(180.0));
                let item = view
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == NOTE_ID)
                    .unwrap();
                assert_eq!(item.scale, 1.0);
                assert_eq!(item.rect.h, 260.0);
            })
        })
        .unwrap();
    }

    #[test]
    fn shift_resize_fits_the_full_collapsed_note_after_v1_reopen() {
        const NOTE: &str = "note";
        let mut state = DocState::new("w", 901).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Zoom to fit", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Zoom to fit".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            NOTE,
            BlockSpec::Note {
                xywh: Some("[70,100,260,360]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        page.set_note_edgeless_prop(NOTE, &["collapse"], SessionValue::Any(Any::True), 4)
            .unwrap();
        page.set_note_edgeless_prop(
            NOTE,
            &["collapsedHeight"],
            SessionValue::Any(Any::Float64(360.0.into())),
            5,
        )
        .unwrap();
        for i in 0..36 {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Workshop note — Line {}", i + 1),
                },
                Some(NOTE),
                None,
                6 + i,
            )
            .unwrap();
        }
        let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
        let to_screen = |x, y| {
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    view.edgeless_camera()
                        .world_to_screen(point(px(x), px(y)), view.canvas_rect_cached().0)
                })
            })
            .unwrap()
        };
        click_screen_pt(&hw, &platform, to_screen(120.0, 150.0));
        let start = to_screen(330.0, 280.0);
        let end = point(start.x + px(520.0), start.y);
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            modifiers: shift,
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers: shift,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            modifiers: shift,
            click_count: 1,
        }));
        platform.run_until_parked();
        let bytes = app
            .update(|cx| win.update(cx, |view, _, _| view.page().unwrap().encode_update_v1()))
            .unwrap()
            .unwrap();

        let (platform, app, win, hw) = open_edgeless_headless_with_camera(
            reopen_canvas(&bytes, 992),
            PlaygroundTheme::Light,
            None,
        );
        let assert_fit = |step| {
            app.update(|cx| {
                win.update(cx, |view, window, _| {
                    if step == "first frame"
                        && let Some(out_dir) = std::env::var_os("NOTE_HEADER_EVIDENCE_DIR")
                    {
                        let out_dir = PathBuf::from(out_dir);
                        std::fs::create_dir_all(&out_dir).unwrap();
                        window
                            .render_to_image()
                            .unwrap()
                            .save(out_dir.join("shift-drag-cold-fit.png"))
                            .unwrap();
                    }
                    let snapshot = view.page_snapshot().unwrap();
                    let note = snapshot.block(NOTE).unwrap();
                    let stored = parse_xywh(note.props["prop:xywh"].as_str().unwrap()).unwrap();
                    assert_eq!(
                        (stored.x, stored.y, stored.w, stored.h),
                        (70.0, -260.0, 780.0, 1080.0)
                    );
                    assert!(note_collapse(note));
                    assert_eq!(note_collapsed_height(note), Some(360.0));
                    let item = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == NOTE)
                        .unwrap();
                    let bounds = view.edgeless.scene_world_bounds(snapshot);
                    let (_, viewport_h) = view.edgeless_viewport_size();
                    let camera = view.edgeless_camera();
                    let top = (item.rect.y - camera.pan_y) * camera.zoom;
                    let bottom = top + item.rect.h * camera.zoom;
                    assert_eq!(item.rect, stored, "{step}");
                    assert_eq!(bounds, stored, "{step}, projected span {top}..{bottom}");
                    assert!(
                        top >= 0.0 && bottom <= viewport_h,
                        "{step}, note spans {top}..{bottom}, viewport height {viewport_h}"
                    );
                })
            })
            .unwrap();
        };
        assert_fit("first frame");

        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(0.0, 0.0, 1.0, cx)
            })
        })
        .unwrap();
        hw.dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
            keystroke: ui::Keystroke {
                modifiers: Modifiers {
                    alt: true,
                    ..Default::default()
                },
                key: "1".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }));
        platform.run_until_parked();
        platform.advance_clock(std::time::Duration::from_millis(170));
        hw.request_frame();
        assert_fit("Alt+1");
    }

    #[test]
    fn expanded_page_note_header_buttons_open_info_copy_link_and_switch_modes() {
        const HEADER: &str = "edgeless.note.note-page.header";
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        let button = |suffix: &str| {
            app.update(|cx| {
                win.update(cx, |view, window, _| {
                    let snapshot = window.frame_snapshot();
                    let header = &snapshot.elements[HEADER];
                    assert!(header.text.as_deref().is_none_or(str::is_empty));
                    let note = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "note-page")
                        .unwrap();
                    let (origin, _) = view.canvas_rect(window);
                    let top = view
                        .edgeless
                        .camera
                        .world_to_screen(point(px(note.rect.x), px(note.rect.y)), origin);
                    assert!((header.bounds.y - f32::from(top.y)).abs() <= 1.0);
                    let id = format!("{HEADER}.{suffix}");
                    let button = &snapshot.elements[&id];
                    assert!(button.interactive);
                    assert!(header.bounds.x <= button.bounds.x);
                    assert!(header.bounds.right() >= button.bounds.right());
                    snap_center(snapshot, &id)
                })
            })
            .unwrap()
        };
        let page = button("view_in_page");
        let info = button("info");
        let link = button("link");
        assert!(page.x < info.x && info.x < link.x);
        click_screen_pt(&hw, &platform, info);
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert_eq!(view.doc_panel_tab(), Some(crate::DocPanelTab::Info));
                view.set_doc_panel_tab(None, cx);
                view.set_edgeless_inside_peek(true);
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key(&format!("{HEADER}.info"))
                );
            })
        })
        .unwrap();
        click_screen_pt(&hw, &platform, button("link"));
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let link = cx.read_from_clipboard().unwrap().text().unwrap();
                assert_eq!(
                    link,
                    view.workspace_link_url(
                        HOME_PAGE_ID,
                        Some("edgeless"),
                        &["note-page"],
                        &[] as &[&str]
                    ),
                );
            })
        })
        .unwrap();
        click_screen_pt(&hw, &platform, button("view_in_page"));
        app.update(|cx| win.update(cx, |view, _, _| assert_eq!(view.mode, PlaygroundMode::Page)))
            .unwrap();
    }

    #[test]
    fn page_note_selection_and_title_editing_support_ime_history_and_body_navigation() {
        use blocksuite_playground_doc::read::BlockContent;
        use ui::EntityInputHandler;

        const DOCUMENT_TITLE: &str = "edgeless.note.note-page.document_title";
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        let title = app
            .update(|cx| {
                win.update(cx, |view, window, _| {
                    let frame = window.frame_snapshot();
                    let title = &frame.elements[DOCUMENT_TITLE];
                    let card = &frame.elements["edgeless.note.note-page.header"];
                    assert_eq!(title.bounds.y, card.bounds.y + 50.0);
                    assert_eq!(title.text.as_deref(), Some("Architecture Design Spec"));
                    assert!(
                        !frame
                            .elements
                            .contains_key("edgeless.note.note-active.document_title")
                    );
                    let layout = view.edgeless_note_layout("note-page").unwrap();
                    assert!(
                        layout.block("np-1").unwrap().y
                            > layout.block("root").unwrap().rect().bottom()
                    );
                    snap_center(frame, DOCUMENT_TITLE)
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, title);
        app.update(|cx| {
            assert!(
                win.update(cx, |view, window, _| {
                    assert!(view.edgeless.authoring.selection.contains("note-page"));
                    assert!(view.edgeless.authoring.inline_edit.is_none());
                    assert!(
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("edgeless.selection_box")
                    );
                })
                .is_ok()
            );
        });
        click_screen_pt(&hw, &platform, title);
        app.update(|cx| {
            assert!(
                win.update(cx, |_, window, _| {
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key("edgeless.selection_box")
                    );
                })
                .is_ok()
            );
        });
        let key = |key: &str| {
            hw.dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    key: key.into(),
                    key_char: None,
                    modifiers: Modifiers::default(),
                },
                is_held: false,
                prefer_character_input: false,
            }));
            platform.run_until_parked();
            hw.request_frame();
        };
        let assert_selection = |id: &str, offset: u64| {
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    let focus = &view.editor.selection.as_ref().unwrap().focus;
                    assert_eq!(focus.block_id, id);
                    assert_eq!(focus.offset(), offset);
                })
            })
            .unwrap();
        };
        key("end");
        assert_selection("root", 24);
        key("down");
        assert_selection("np-1", 0);
        key("up");
        assert_selection("root", 24);
        key("enter");
        app.update(|cx| {
            assert!(win.update(cx, |view, _, _| {
                let snapshot = view.page_snapshot();
                let note = snapshot.and_then(|snapshot| snapshot.block("note-page"));
                let paragraph = note.and_then(|note| note.children.first());
                assert!(paragraph.is_some_and(|block| {
                    block.id != "np-1"
                        && matches!(&block.content, BlockContent::Paragraph {text, ..} if text.plain.is_empty())
                        && view.editor.selection.as_ref().is_some_and(|selection| {
                            selection.focus.block_id == block.id && selection.focus.offset() == 0
                        })
                }));
            }).is_ok());
        });
        key("up");
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.replace_and_mark_text_in_range(None, "nihon", None, window, cx);
                assert_eq!(
                    view.page_snapshot().unwrap().title(),
                    "Architecture Design Spec"
                );
                assert!(
                    view.edgeless_spatial_block_caret_bounds("root", 24)
                        .is_some()
                );
                view.replace_text_in_range(None, " 日本", window, cx);
                assert_eq!(
                    view.page_snapshot().unwrap().title(),
                    "Architecture Design Spec 日本"
                );
                view.history(false, window, cx).unwrap();
                assert_eq!(
                    view.page_snapshot().unwrap().title(),
                    "Architecture Design Spec"
                );
            })
        })
        .unwrap();
        assert_selection("root", 24);
    }

    #[test]
    fn edgeless_note_header_view_in_page_and_fold_undo_v1() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements.contains_key("edgeless.note.note-page.header"),
            "page-visible note must render EdgelessNoteHeader"
        );
        assert!(
            !snap
                .elements
                .contains_key("edgeless.note.note-active.header"),
            "edgeless-only note must not render Page EdgelessNoteHeader"
        );
        assert!(
            audit_frame_snapshot(&snap).is_empty(),
            "frame audit must pass with EdgelessNoteHeader"
        );

        let toggle_center = snap_center(&snap, "edgeless.note.note-page.header.toggle");
        click_screen_pt(&hw, &platform, toggle_center);
        let snap_folded = app
            .update(|cx| {
                win.update(cx, |v, w, cx| {
                    let snap_doc = v.page_snapshot().unwrap();
                    let note = snap_doc.block("note-page").unwrap();
                    assert!(
                        super::note_collapse(note),
                        "header toggle must set prop:edgeless.collapse = true"
                    );
                    assert_eq!(super::note_collapsed_height(note), Some(48.0));
                    assert!(
                        note.props
                            .get("prop:edgeless")
                            .and_then(|v| v.get("expandedHeight"))
                            .is_none(),
                        "prop:edgeless must never contain non-standard expandedHeight"
                    );
                    let rect = super::parse_xywh(
                        note.props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(
                        (rect.h - 48.0).abs() < 0.5,
                        "fold must write prop:xywh.h = 48.0, got {}",
                        rect.h
                    );
                    let folded_item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-page")
                        .unwrap();
                    assert!(
                        (folded_item.rect.h - 48.0).abs() < 0.5,
                        "top-bar fold must render Note at 48px world height, got {}",
                        folded_item.rect.h
                    );
                    let frame = w.frame_snapshot().clone();
                    assert!(
                        !frame
                            .elements
                            .contains_key("edgeless.note.note-page.more_indicator"),
                        "48px title-only note must not mount MoreIndicator"
                    );
                    let undo_commit = v.page_mut().unwrap().undo().unwrap().unwrap();
                    v.did_edgeless_doc_commit(undo_commit, cx);
                    let after_undo = v.page_snapshot().unwrap();
                    let undone_note = after_undo.block("note-page").unwrap();
                    assert!(
                        !super::note_collapse(undone_note),
                        "1-step undo must restore Note collapse state"
                    );
                    let undone_rect = super::parse_xywh(
                        undone_note
                            .props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!((undone_rect.h - 300.0).abs() < 0.5);
                    frame
                })
            })
            .unwrap();
        assert!(audit_frame_snapshot(&snap_folded).is_empty());
        hw.request_frame();

        // Fold again, then expand and reopen the document from a V1 update.
        let toggle_expanded = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(w.frame_snapshot(), "edgeless.note.note-page.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, toggle_expanded);
        let toggle_title_only = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    let item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-page")
                        .unwrap();
                    assert!(
                        (item.rect.h - 48.0).abs() < 0.5,
                        "rendered folded Note must be 48px, got {}",
                        item.rect.h
                    );
                    snap_center(w.frame_snapshot(), "edgeless.note.note-page.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, toggle_title_only);
        let v1_bytes = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    let note = v.page_snapshot().unwrap().block("note-page").unwrap();
                    assert!(!super::note_collapse(note));
                    assert_eq!(super::note_collapsed_height(note), Some(48.0));
                    let rect = super::parse_xywh(
                        note.props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(
                        (rect.h - 48.0).abs() < 0.5,
                        "expand must retain the stored 48px height, got {}",
                        rect.h
                    );
                    v.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();

        let mut reopened = DocState::new("w", 909).unwrap();
        reopened
            .workspace
            .create_page(HOME_PAGE_ID, "Architecture Design Spec", 1)
            .unwrap();
        reopened
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&v1_bytes)
            .unwrap();
        let (_p2, a2, w2, _hw2) = open_edgeless_headless(reopened, PlaygroundTheme::Light);
        a2.update(|cx| {
            w2.update(cx, |v, _, _| {
                let note = v.page_snapshot().unwrap().block("note-page").unwrap();
                assert!(!super::note_collapse(note));
                let rect = super::parse_xywh(
                    note.props
                        .get("prop:xywh")
                        .and_then(|val| val.as_str())
                        .unwrap(),
                )
                .unwrap();
                assert!((rect.h - 48.0).abs() < 0.5);
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "note-page")
                    .unwrap();
                assert!(item.rect.h > 48.0);
            })
        })
        .unwrap();

        let view_page_center = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(
                        w.frame_snapshot(),
                        "edgeless.note.note-page.header.view_in_page",
                    )
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, view_page_center);
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(v.mode, PlaygroundMode::Page);
            })
        })
        .unwrap();
    }

    #[test]
    fn active_note_press_yields_to_front_shape_and_keeps_transparent_corners() {
        use blocksuite_playground_doc::schema::SurfaceElementSpec;

        for (shape, world, click_count, yields) in [
            ("rect", (690.0, 130.0), 1, false),
            ("rect", (780.0, 138.0), 1, true),
            ("ellipse", (780.0, 138.0), 2, true),
            ("ellipse", (845.0, 134.0), 2, false),
        ] {
            let mut scene = build_scene1_doc();
            let page = scene.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_surface_element(
                "surf",
                "front-shape",
                "aZ",
                SurfaceElementSpec::Shape {
                    shape_type: shape.into(),
                    xywh: "[720,98,120,80]".into(),
                    seed: 42,
                    filled: true,
                    text: None,
                },
                11,
            )
            .unwrap();
            page.set_surface_element_field(
                "surf",
                "front-shape",
                "rotate",
                SessionValue::Any(Any::Integer(30)),
                12,
            )
            .unwrap();

            let (_, app, win, hw) = open_edgeless_headless_with_camera(
                scene,
                PlaygroundTheme::Dark,
                Some((0.0, 0.0, 1.0)),
            );
            let position = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        assert!(v.edgeless_begin_inline_edit_at(
                            "note-active",
                            Some((690.0, 130.0)),
                            w,
                            cx,
                        ));
                        let (origin, _) = v.canvas_rect(w);
                        v.edgeless
                            .camera
                            .world_to_screen(point(px(world.0), px(world.1)), origin)
                    })
                })
                .unwrap();
            hw.request_frame();
            hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count,
                first_mouse: false,
            }));
            app.update(|cx| {
                let v = win.read(cx).unwrap();
                let authoring = &v.edgeless.authoring;
                assert!(
                    authoring
                        .painted_items
                        .iter()
                        .any(|item| { item.id == "front-shape" && item.rotate_deg == 30.0 })
                );
                assert_eq!(
                    authoring.editing_spatial_block(),
                    (!yields).then_some(("note-active", true)),
                    "{shape} at {world:?}, click count {click_count}",
                );
                assert_eq!(authoring.selection.contains("front-shape"), yields);
            });
        }
    }

    #[test]
    fn active_note_twenty_px_halo_and_frame_click_keeps_editing() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Dark);
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.edgeless_begin_inline_edit_at(
                    "note-active",
                    Some((680.0, 160.0)),
                    w,
                    cx
                ));
            })
        })
        .unwrap();
        hw.request_frame();
        let (inside_halo_screen, outside_screen, snap) = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    assert_eq!(
                        v.edgeless.authoring.editing_spatial_block(),
                        Some(("note-active", true))
                    );
                    let item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-active")
                        .unwrap()
                        .clone();
                    let (vp_origin, _) = v.canvas_rect(w);
                    let halo_pt = v.edgeless.camera.world_to_screen(
                        point(px(item.rect.x - 10.0), px(item.rect.y + 40.0)),
                        vp_origin,
                    );
                    let out_pt = v.edgeless.camera.world_to_screen(
                        point(px(item.rect.x - 45.0), px(item.rect.y + 40.0)),
                        vp_origin,
                    );
                    (halo_pt, out_pt, w.frame_snapshot().clone())
                })
            })
            .unwrap();
        assert!(audit_frame_snapshot(&snap).is_empty());

        click_screen_pt(&hw, &platform, inside_halo_screen);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(
                    v.edgeless.authoring.editing_spatial_block(),
                    Some(("note-active", true)),
                    "clicking 20px Active Note border must preserve Active Note state"
                );
            })
        })
        .unwrap();

        click_screen_pt(&hw, &platform, outside_screen);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(v.edgeless.authoring.editing_spatial_block(), None);
            })
        })
        .unwrap();
    }

    #[test]
    fn selected_note_records_one_selection_box_and_drag_handle_per_frame() {
        let (_, app, win, hw) = open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.edgeless_set_selection(["note-page".into()], cx);
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let frame = window.frame_snapshot();
                for id in ["edgeless.selection_box", "edgeless.drag_handle"] {
                    assert_eq!(frame.record_count(id), 1, "{id}");
                }
            })
        })
        .unwrap();
    }

    fn reopen_canvas(bytes: &[u8], client_id: u64) -> DocState {
        let mut state = DocState::new("w", client_id).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Workspace Canvas", 1)
            .unwrap();
        state
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(bytes)
            .unwrap();
        state
    }

    #[test]
    fn note_header_fold_and_expand_match_after_v1_reopen_and_undo() {
        const NOTE_ID: &str = "note-collapsed";
        const TOGGLE: &str = "edgeless.note.note-collapsed.header.toggle";
        const MORE: &str = "edgeless.note.note-collapsed.more_indicator";
        let assert_note = |view: &PlaygroundView, expected: (bool, f64, f32), step: &str| {
            let note = view.page_snapshot().unwrap().block(NOTE_ID).unwrap();
            let rect = super::parse_xywh(note.props["prop:xywh"].as_str().unwrap()).unwrap();
            assert_eq!(
                (
                    super::note_collapse(note),
                    super::note_collapsed_height(note),
                    rect.h
                ),
                (expected.0, Some(expected.1), expected.2),
                "{step}",
            );
        };
        let mut state = build_scene2_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.set_block_prop(
            NOTE_ID,
            "prop:displayMode",
            SessionValue::Any(Any::String(NoteDisplayMode::Both.as_str().into())),
            81,
        )
        .unwrap();
        page.set_note_edgeless_prop(
            NOTE_ID,
            &["scale"],
            SessionValue::Any(Any::Float64(1.5.into())),
            82,
        )
        .unwrap();
        page.set_block_xywh(NOTE_ID, [60.0, 90.0, 460.0, 270.0], 83)
            .unwrap();
        let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(!window.frame_snapshot().elements.contains_key(MORE));
                view.edgeless_set_selection(["embed-synced-1".into()], cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let center = app
            .update(|cx| {
                win.update(cx, |_, window, _| {
                    snap_center(window.frame_snapshot(), TOGGLE)
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, center);
        let bytes = app
            .update(|cx| {
                win.update(cx, |view, window, _| {
                    assert_note(view, (true, 48.0, 72.0), "fold");
                    assert!(view.edgeless.authoring.selection.is_empty());
                    assert!(!window.frame_snapshot().elements.contains_key(MORE));
                    view.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();

        let (cold_platform, cold_app, cold_win, cold_hw) =
            open_edgeless_headless(reopen_canvas(&bytes, 992), PlaygroundTheme::Light);
        for (platform, app, win, hw) in [
            (&platform, &app, win, &hw),
            (&cold_platform, &cold_app, cold_win, &cold_hw),
        ] {
            let center = app
                .update(|cx| {
                    win.update(cx, |view, window, _| {
                        assert_note(view, (true, 48.0, 72.0), "before expand");
                        snap_center(window.frame_snapshot(), TOGGLE)
                    })
                })
                .unwrap();
            click_screen_pt(hw, platform, center);
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    assert_note(view, (false, 48.0, 72.0), "expand");
                    assert!(!window.frame_snapshot().elements.contains_key(MORE));
                    let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
                    view.did_edgeless_doc_commit(undo, cx);
                    assert_note(view, (true, 48.0, 72.0), "undo expand");
                })
            })
            .unwrap();
        }
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
                view.did_edgeless_doc_commit(undo, cx);
                assert_note(view, (true, 180.0, 270.0), "undo fold");
            })
        })
        .unwrap();
        cold_app
            .update(|cx| {
                cold_win.update(cx, |view, window, cx| {
                    assert!(view.edgeless_begin_inline_edit_at(NOTE_ID, None, window, cx));
                    assert_note(view, (false, 48.0, 72.0), "enter edit");
                })
            })
            .unwrap();
    }

    #[test]
    fn more_indicator_toggle_persists_v1_cold_reopen_and_single_undo() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene2_doc(), PlaygroundTheme::Light);
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements
                .contains_key("edgeless.note.note-collapsed.more_indicator"),
            "overflowing collapsed note must show MoreIndicator button"
        );
        assert!(audit_frame_snapshot(&snap).is_empty());

        let more_center = snap_center(&snap, "edgeless.note.note-collapsed.more_indicator");
        click_screen_pt(&hw, &platform, more_center);

        let v1_bytes = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    let doc_snap = v.page_snapshot().unwrap();
                    let note = doc_snap.block("note-collapsed").unwrap();
                    assert!(
                        !super::note_collapse(note),
                        "MoreIndicator click must expand collapsed Note"
                    );
                    assert_eq!(super::note_collapsed_height(note), Some(180.0));
                    let rect = super::parse_xywh(
                        note.props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(
                        (rect.h - 180.0).abs() < 0.5,
                        "MoreIndicator expand must preserve prop:xywh.h = 180, got {}",
                        rect.h
                    );
                    v.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();

        let mut reopened = reopen_canvas(&v1_bytes, 990);
        reopened
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .set_block_xywh("note-collapsed", [60.0, 90.0, 460.0, 360.0], 90)
            .unwrap();
        let (p2, a2, w2, hw2) = open_edgeless_headless(reopened, PlaygroundTheme::Dark);
        let snap2 = a2
            .update(|cx| {
                w2.update(cx, |v, w, _| {
                    let note = v.page_snapshot().unwrap();
                    assert!(!super::note_collapse(note.block("note-collapsed").unwrap()));
                    w.frame_snapshot().clone()
                })
            })
            .unwrap();
        assert!(
            snap2
                .elements
                .contains_key("edgeless.note.note-collapsed.more_indicator"),
            "expanded Note with saved collapsedHeight must offer upward collapse MoreIndicator"
        );

        let recollapse_center = snap_center(&snap2, "edgeless.note.note-collapsed.more_indicator");
        click_screen_pt(&hw2, &p2, recollapse_center);
        a2.update(|cx| {
            w2.update(cx, |v, _, cx| {
                let collapsed_snap = v.page_snapshot().unwrap();
                let note = collapsed_snap.block("note-collapsed").unwrap();
                assert!(super::note_collapse(note));
                assert_eq!(super::note_collapsed_height(note), Some(180.0));
                let rect = super::parse_xywh(
                    note.props
                        .get("prop:xywh")
                        .and_then(|val| val.as_str())
                        .unwrap(),
                )
                .unwrap();
                assert!(
                    (rect.h - 180.0).abs() < 0.5,
                    "MoreIndicator recollapse must return to 180px, got {}",
                    rect.h
                );
                let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
                v.did_edgeless_doc_commit(undo, cx);
                let undone = v.page_snapshot().unwrap().block("note-collapsed").unwrap();
                assert!(!super::note_collapse(undone));
                assert_eq!(super::note_collapsed_height(undone), Some(180.0));
                assert_eq!(undone.props["prop:xywh"], "[60,90,460,360]");
            })
        })
        .unwrap();
    }

    #[test]
    fn note_header_hover_and_click_follow_shape_contours_and_rotation() {
        use blocksuite_playground_doc::schema::SurfaceElementSpec;
        // The long rectangle starts 100 px beyond the right edge. It covers Open at 90 degrees.
        for (kind, bounds, angle, covered, fillers) in [
            ("ellipse", "[414,104,200,200]", 0., false, 0),
            ("ellipse", "[324,14,200,200]", 0., true, 0),
            ("triangle", "[414,104,200,200]", 0., false, 0),
            ("diamond", "[414,104,200,200]", 0., false, 0),
            ("rect", "[1360,-986,60,2200]", 0., false, 0),
            ("rect", "[1360,-986,60,2200]", 90., true, 0),
            ("rect", "[1360,-986,60,2200]", 0., false, 997),
            ("rect", "[1360,-986,60,2200]", 90., true, 997),
        ] {
            let mut state = build_scene1_doc();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            for n in 0..fillers {
                page.add_surface_element(
                    "surf",
                    format!("filler-{n}"),
                    "a3",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},{},6,6]", 30 + (n % 50) * 20, 460 + (n / 50) * 10),
                        seed: 1,
                        filled: true,
                        text: None,
                    },
                    20,
                )
                .unwrap();
            }
            page.add_surface_element(
                "surf",
                "front",
                "a2",
                SurfaceElementSpec::Shape {
                    shape_type: kind.into(),
                    xywh: bounds.into(),
                    seed: 1,
                    filled: true,
                    text: None,
                },
                20,
            )
            .unwrap();
            page.set_surface_element_field(
                "surf",
                "front",
                "rotate",
                SessionValue::Any(Any::Float64(angle.into())),
                21,
            )
            .unwrap();
            let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
            let button = app
                .update(|cx| {
                    win.update(cx, |view, window, _| {
                        let authoring = &view.edgeless.authoring;
                        assert_eq!(authoring.painted_items.len(), fillers + 3);
                        assert_eq!(
                            authoring.hit_test_world(424., 114., 1.).unwrap().id,
                            if covered { "front" } else { "note-page" }
                        );
                        snap_center(
                            window.frame_snapshot(),
                            "edgeless.note.note-page.header.view_in_page",
                        )
                    })
                })
                .unwrap();
            if kind == "rect" {
                let below = point(button.x, button.y + px(24.));
                assert!(!hover_hand(&hw, &platform, &app, below));
                hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: button,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }));
                let hand = || {
                    app.update(|cx| {
                        cx.debug_state()["windows"][0]["cursor_style"] == "PointingHand"
                    })
                };
                assert!(
                    !hand(),
                    "cursor before repaint at {fillers} fillers, {angle}°"
                );
                platform.run_until_parked();
                hw.request_frame();
                assert_eq!(hand(), !covered);
                let image = || {
                    app.update(|cx| {
                        win.update(cx, |_, window, _| window.render_to_image().unwrap())
                    })
                    .unwrap()
                };
                let before = image();
                platform.advance_clock(std::time::Duration::from_millis(900));
                platform.run_until_parked();
                hw.request_frame();
                assert_eq!(
                    image() == before,
                    covered,
                    "tooltip at {fillers} fillers, {angle}°"
                );
            } else {
                assert_eq!(hover_hand(&hw, &platform, &app, button), !covered);
            }
            click_screen_pt(&hw, &platform, button);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    if covered {
                        assert_eq!(view.mode, PlaygroundMode::Edgeless);
                        assert!(view.edgeless.authoring.selection.contains("front"));
                    } else {
                        assert_eq!(view.mode, PlaygroundMode::Page, "{kind}");
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn note_header_hover_tracks_stationary_stroke_and_recovers_on_drag_release() {
        use blocksuite_editor::edgeless::{DragItemInitial, EdgelessGesture};
        use blocksuite_playground_doc::schema::SurfaceElementSpec;

        let mut state = build_scene1_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_surface_element(
            "surf",
            "stroke",
            "a3",
            SurfaceElementSpec::Brush {
                seed: 11,
                points: vec![
                    vec![0., 0., 0.5],
                    vec![0., 140., 0.5],
                    vec![240., 140., 0.5],
                ],
                xywh: "[300,40,240,140]".into(),
            },
            20,
        )
        .unwrap();
        let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
        let button = app
            .update(|cx| {
                win.update(cx, |view, window, _| {
                    let stroke = view
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.id == "stroke")
                        .unwrap();
                    assert_eq!(stroke.polyline, [(300., 40.), (300., 180.), (540., 180.)]);
                    snap_center(
                        window.frame_snapshot(),
                        "edgeless.note.note-page.header.view_in_page",
                    )
                })
            })
            .unwrap();
        assert!(hover_hand(&hw, &platform, &app, button));
        let hand =
            || app.update(|cx| cx.debug_state()["windows"][0]["cursor_style"] == "PointingHand");

        for (index, exposed) in [("a4", true), ("a1", false), ("a4", true)] {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let points = Any::Array(
                        [
                            [0., 0., 0.5],
                            [0., 74., 0.5],
                            [240., 74., 0.5],
                            [240., 140., 0.5],
                        ]
                        .into_iter()
                        .map(|point| {
                            Any::Array(point.into_iter().map(|n| Any::Float64(n.into())).collect())
                        })
                        .collect(),
                    );
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .structural_edit(21, |page| {
                            page.set_surface_element_field(
                                "surf",
                                "stroke",
                                "points",
                                SessionValue::Any(points),
                                21,
                            )?;
                            page.set_block_index("note-page", index, 21)?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            assert_eq!(
                hand(),
                exposed,
                "stationary pointer after moving note to {index}"
            );
        }
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let stroke = view
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == "stroke")
                    .unwrap();
                view.edgeless.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (0., 0.),
                    current_world: (30., 0.),
                    initial: vec![DragItemInitial {
                        id: stroke.id.clone(),
                        kind: stroke.kind,
                        surface_id: stroke.surface_id.clone(),
                        rect: stroke.rect,
                        rotate_deg: stroke.rotate_deg,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();
        assert!(!hand());
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: button,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        hw.request_frame();
        assert!(app.update(|cx| win.read(cx).unwrap().edgeless.authoring.gesture.is_none()));
        assert!(hand());
    }

    #[test]
    fn note_header_active_padding_blocks_only_the_covered_half_of_open() {
        let mut state = build_scene2_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        // The card button spans y=98..130. The active note expands upward to y=114.
        page.add_block(
            "page",
            BlockSpec::Note {
                xywh: Some("[740,134,460,300]".into()),
            },
            Some("root"),
            None,
            22,
        )
        .unwrap();
        page.set_block_index("page", "a2", 23).unwrap();
        let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert!(view.edgeless_begin_inline_edit_at("page", None, window, cx));
            })
        })
        .unwrap();
        hw.request_frame();
        let center = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(
                        w.frame_snapshot(),
                        "edgeless.block.embed-synced-1.header.open",
                    )
                })
            })
            .unwrap();
        for (dy, open) in [(8., false), (-8., true)] {
            let pt = point(center.x, center.y + px(dy));
            assert_eq!(hover_hand(&hw, &platform, &app, pt), open);
            click_screen_pt(&hw, &platform, pt);
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    if open {
                        assert_eq!(
                            view.last_opened_embed_doc.as_deref(),
                            Some("doc:design-system")
                        );
                    } else {
                        assert!(view.last_opened_embed_doc.is_none());
                        assert_eq!(
                            view.edgeless.authoring.editing_spatial_block(),
                            Some(("page", true))
                        );
                    }
                })
            })
            .unwrap();
        }
    }

    fn hover_hand(
        hw: &HeadlessWindow,
        platform: &HeadlessPlatform,
        app: &ui::ApplicationHandle,
        position: Point<Pixels>,
    ) -> bool {
        hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
        platform.run_until_parked();
        hw.request_frame();
        app.update(|cx| cx.debug_state()["windows"][0]["cursor_style"] == "PointingHand")
    }

    #[test]
    fn note_header_padding_and_body_yield_to_a_front_card_during_editing() {
        let mut state = build_scene1_doc();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "front",
            BlockSpec::EmbedSyncedDoc {
                page_id: "other".into(),
                caption: String::new(),
            },
            Some("surf"),
            None,
            20,
        )
        .unwrap();
        page.set_block_xywh("front", [100., 76., 360., 250.], 21)
            .unwrap();
        page.set_block_index("front", "a2", 22).unwrap();
        let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
        let points = app
            .update(|cx| {
                win.update(cx, |view, window, _| {
                    let layout = view.edgeless_note_layout("note-page").unwrap();
                    let body = layout.block("np-1").unwrap().rect();
                    let (x, y) = (body.x + 60., body.y + body.h * 0.5);
                    assert_eq!(
                        view.hit_edgeless_text(&layout, x, y).unwrap().block_id,
                        "np-1"
                    );
                    let pad = blocksuite_editor::edgeless::NOTE_CARD_PADDING;
                    let (origin, _) = view.canvas_rect(window);
                    let screen = |x, y| {
                        view.edgeless
                            .camera
                            .world_to_screen(point(px(x), px(y)), origin)
                    };
                    [
                        snap_center(window.frame_snapshot(), "edgeless.block.front.header"),
                        screen(280., 80.),
                        screen(60. + pad + x, 90. + pad + y),
                    ]
                })
            })
            .unwrap();
        for pt in points {
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    assert!(view.edgeless_begin_inline_edit_at(
                        "note-page",
                        Some((80., 320.)),
                        window,
                        cx
                    ));
                    assert_eq!(
                        view.edgeless.authoring.editing_spatial_block(),
                        Some(("note-page", true))
                    );
                })
            })
            .unwrap();
            hw.request_frame();
            click_screen_pt(&hw, &platform, pt);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert!(
                        view.edgeless.authoring.selection.contains("front"),
                        "{pt:?}"
                    );
                    assert!(view.edgeless.authoring.editing_spatial_block().is_none());
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn note_header_paints_and_accepts_clicks_only_where_the_card_leaves_it_visible() {
        const CARD: &str = "embed-synced-1";
        const OPEN: &str = "edgeless.note.page.header.view_in_page";
        for (zoom, readonly, partial) in
            [(1.0, false, false), (1.5, false, true), (0.75, true, true)]
        {
            let mut state = build_scene2_doc();
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.set_block_xywh("note-collapsed", [60., 600., 460., 180.], 22)
                .unwrap();
            // The partial cover starts at the center of the Open in Page button.
            let left = if partial { 424. } else { 20. };
            page.set_block_xywh(CARD, [left, 20., 540., 260.], 23)
                .unwrap();
            page.set_block_index(CARD, "a2", 24).unwrap();
            let (platform, app, win, hw) = open_edgeless_headless_with_camera(
                state,
                PlaygroundTheme::Light,
                Some((-20., 0., zoom)),
            );
            let before = app
                .update(|cx| win.update(cx, |_, w, _| w.render_to_image().unwrap()))
                .unwrap();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .structural_edit(25, |page| {
                            page.add_block(
                                "page",
                                BlockSpec::Note {
                                    xywh: Some("[60,90,460,300]".into()),
                                },
                                Some("root"),
                                None,
                                25,
                            )?;
                            page.set_block_index("page", "a1", 26)?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    if readonly {
                        view.set_edgeless_readonly(true, window, cx);
                    }
                })
            })
            .unwrap();
            hw.request_frame();
            let center = app
                .update(|cx| {
                    win.update(cx, |_, window, _| {
                        let button = snap_center(window.frame_snapshot(), OPEN);
                        let image = window.render_to_image().unwrap();
                        let x = f32::from(button.x) as u32;
                        let y = f32::from(button.y) as u32;
                        let radius = (zoom * 12.) as u32;
                        let changed = |col| {
                            (y - radius..y + radius)
                                .any(|row| before.get_pixel(col, row) != image.get_pixel(col, row))
                        };
                        if partial {
                            assert!((x - radius..x - 2).any(changed));
                            assert!(!(x + 3..x + radius).any(changed));
                        } else {
                            assert!(!(x - radius..x + radius).any(changed));
                        }
                        button
                    })
                })
                .unwrap();
            // Move between halves without leaving the button hitbox.
            for (offset, hand) in [
                (-8., partial),
                (-7., partial),
                (8., false),
                (7., false),
                (-8., partial),
                (-7., partial),
            ] {
                let pt = point(center.x + px(offset * zoom), center.y);
                assert_eq!(
                    hover_hand(&hw, &platform, &app, pt),
                    hand,
                    "zoom={zoom}, offset={offset}"
                );
            }
            click_screen_pt(&hw, &platform, point(center.x + px(8. * zoom), center.y));
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert_eq!(view.mode, PlaygroundMode::Edgeless);
                    if !readonly {
                        assert!(view.edgeless.authoring.selection.contains(CARD));
                    }
                    if !partial {
                        let commit = view
                            .page_mut()
                            .unwrap()
                            .set_block_index("page", "a3", 27)
                            .unwrap()
                            .expect("the note moves above the card");
                        view.did_edgeless_doc_commit(commit, cx);
                    }
                })
            })
            .unwrap();
            hw.request_frame();
            click_screen_pt(&hw, &platform, point(center.x - px(8. * zoom), center.y));
            app.update(|cx| {
                win.update(cx, |view, _, _| assert_eq!(view.mode, PlaygroundMode::Page))
            })
            .unwrap();
        }
    }

    #[test]
    fn canvas_embed_synced_doc_header_click_opens_target_doc() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene2_doc(), PlaygroundTheme::Light);
        let snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            snap.elements
                .contains_key("edgeless.block.embed-synced-1.header"),
            "canvas EmbedSyncedDoc must render header bar"
        );
        assert!(
            snap.elements
                .contains_key("edgeless.block.embed-synced-1.header.open"),
            "canvas EmbedSyncedDoc header bar must expose Open button"
        );
        assert!(audit_frame_snapshot(&snap).is_empty());

        let open_center = snap_center(&snap, "edgeless.block.embed-synced-1.header.open");
        click_screen_pt(&hw, &platform, open_center);
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(
                    v.last_opened_embed_doc.as_deref(),
                    Some("doc:design-system")
                );
                assert_eq!(v.page_id.as_deref(), Some("doc:design-system"));
            })
        })
        .unwrap();
    }

    #[test]
    fn note_header_parity_evidence_scenes() {
        let evidence_dir = std::env::var("NOTE_HEADER_EVIDENCE_DIR")
            .ok()
            .map(PathBuf::from);
        if let Some(ref out_dir) = evidence_dir {
            std::fs::create_dir_all(out_dir).unwrap();
        }

        for (suffix, theme) in [
            ("light", PlaygroundTheme::Light),
            ("dark", PlaygroundTheme::Dark),
        ] {
            let (_p1, a1, w1, hw1) = open_edgeless_headless(build_scene1_doc(), theme);
            a1.update(|cx| {
                w1.update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit_at(
                        "note-active",
                        Some((680.0, 160.0)),
                        w,
                        cx
                    ));
                })
            })
            .unwrap();
            hw1.request_frame();
            let snap1 = a1
                .update(|cx| w1.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap();
            assert!(
                snap1.elements.contains_key("edgeless.drag_handle"),
                "Active Note must expose visible edgeless.drag_handle in {suffix} theme"
            );
            assert!(audit_frame_snapshot(&snap1).is_empty());
            if let Some(ref out_dir) = evidence_dir {
                let img = a1
                    .update(|cx| w1.update(cx, |_, w, _| w.render_to_image()))
                    .unwrap()
                    .unwrap();
                img.save(out_dir.join(format!("after-scene1-note-header-active-{suffix}.png")))
                    .unwrap();
            }

            let (_p2, a2, w2, _hw2) = open_edgeless_headless(build_scene2_doc(), theme);
            let snap2 = a2
                .update(|cx| w2.update(cx, |_, w, _| w.frame_snapshot().clone()))
                .unwrap();
            assert!(audit_frame_snapshot(&snap2).is_empty());
            if let Some(ref out_dir) = evidence_dir {
                let img = a2
                    .update(|cx| w2.update(cx, |_, w, _| w.render_to_image()))
                    .unwrap()
                    .unwrap();
                img.save(out_dir.join(format!("after-scene2-collapse-synced-{suffix}.png")))
                    .unwrap();
            }
        }
    }

    #[test]
    fn note_header_title_fold_exits_edit_and_expands_to_content_height_v1() {
        // Fold a short Note while it is in edit mode.
        let mut manual_state = DocState::new("w", 920).unwrap();
        manual_state
            .workspace
            .create_page(HOME_PAGE_ID, "Manual Height Spec", 1)
            .unwrap();
        {
            let page = manual_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Manual Height Spec".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
            page.add_block(
                "note-600",
                BlockSpec::Note {
                    xywh: Some("[60,90,460,600]".into()),
                },
                Some("root"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "n6-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Short paragraph inside 600px manual card.".into(),
                },
                Some("note-600"),
                None,
                4,
            )
            .unwrap();
        }
        let (platform, app, win, hw) = open_edgeless_headless(manual_state, PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                assert!(v.edgeless_begin_inline_edit_at("note-600", Some((120.0, 120.0)), w, cx));
            })
        })
        .unwrap();
        hw.request_frame();
        let toggle_pt = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(w.frame_snapshot(), "edgeless.note.note-600.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, toggle_pt);
        let expand_pt = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    assert_eq!(v.edgeless.authoring.editing_spatial_block(), None);
                    let note = v.page_snapshot().unwrap().block("note-600").unwrap();
                    assert!(super::note_collapse(note));
                    assert_eq!(super::note_collapsed_height(note), Some(48.0));
                    assert!(
                        note.props
                            .get("prop:edgeless")
                            .and_then(|val| val.get("expandedHeight"))
                            .is_none(),
                        "prop:edgeless must not contain non-standard expandedHeight"
                    );
                    let r = super::parse_xywh(
                        note.props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(
                        (r.h - 48.0).abs() < 0.5,
                        "fold must write 48px to prop:xywh.h, got {}",
                        r.h
                    );
                    let item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-600")
                        .unwrap();
                    assert!(
                        (item.rect.h - 48.0).abs() < 0.5,
                        "folded painted_items rect.h must be 48.0, got {}",
                        item.rect.h
                    );
                    snap_center(w.frame_snapshot(), "edgeless.note.note-600.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, expand_pt);
        let v1_bytes = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    let note = v.page_snapshot().unwrap().block("note-600").unwrap();
                    assert!(!super::note_collapse(note));
                    assert_eq!(super::note_collapsed_height(note), Some(48.0));
                    let r = super::parse_xywh(
                        note.props
                            .get("prop:xywh")
                            .and_then(|val| val.as_str())
                            .unwrap(),
                    )
                    .unwrap();
                    assert!(
                        (r.h - 48.0).abs() < 0.5,
                        "expand must retain 48px in prop:xywh.h, got {}",
                        r.h
                    );
                    let item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-600")
                        .unwrap();
                    assert!(
                        item.rect.h > 48.0 && item.rect.h < 600.0,
                        "expanded note must fit the short content, got {}",
                        item.rect.h
                    );
                    v.page().unwrap().encode_update_v1().unwrap()
                })
            })
            .unwrap();

        // Fold note-600 again and simulate a Web 0.27.5 collaborator expanding by writing ONLY
        // `prop:edgeless.collapse = false` (never touching `prop:xywh` or any private key).
        let fold_again_pt = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(w.frame_snapshot(), "edgeless.note.note-600.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, fold_again_pt);
        let folded_v1 = app
            .update(|cx| win.update(cx, |v, _, _| v.page().unwrap().encode_update_v1().unwrap()))
            .unwrap();
        let mut peer_doc = reopen_canvas(&folded_v1, 923);
        let peer_page = peer_doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        peer_page
            .structural_edit(200, |p| {
                p.set_note_edgeless_prop(
                    "note-600",
                    &["collapse"],
                    SessionValue::Any(Any::False),
                    200,
                )
            })
            .unwrap();
        let peer_update = peer_page.encode_update_v1().unwrap();
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.page_mut()
                    .unwrap()
                    .apply_remote_update_v1(&peer_update)
                    .unwrap();
                v.refresh_document();
                cx.notify();
            })
        })
        .unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let note = v.page_snapshot().unwrap().block("note-600").unwrap();
                assert!(!super::note_collapse(note));
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "note-600")
                    .unwrap();
                assert!(
                    item.rect.h > 48.0 && item.rect.h < 600.0,
                    "peer expand must fit the short content, got {}",
                    item.rect.h
                );
                assert!(
                    !w.frame_snapshot()
                        .elements
                        .contains_key("edgeless.note.note-600.more_indicator"),
                    "48px collapsedHeight must not show MoreIndicator after peer expand"
                );
            })
        })
        .unwrap();

        let mut reopened = DocState::new("w", 921).unwrap();
        reopened
            .workspace
            .create_page(HOME_PAGE_ID, "Manual Height Spec", 1)
            .unwrap();
        reopened
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .unwrap()
            .apply_remote_update_v1(&v1_bytes)
            .unwrap();
        let (_p2, a2, w2, _hw2) = open_edgeless_headless(reopened, PlaygroundTheme::Light);
        a2.update(|cx| {
            w2.update(cx, |v, _, _| {
                let note = v.page_snapshot().unwrap().block("note-600").unwrap();
                let r = super::parse_xywh(
                    note.props
                        .get("prop:xywh")
                        .and_then(|val| val.as_str())
                        .unwrap(),
                )
                .unwrap();
                assert!((r.h - 48.0).abs() < 0.5);
                let item = v
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == "note-600")
                    .unwrap();
                assert!(item.rect.h > 48.0 && item.rect.h < 600.0);
            })
        })
        .unwrap();

        // The expanded Note shrinks when its content is deleted.
        let mut auto_state = DocState::new("w", 922).unwrap();
        auto_state
            .workspace
            .create_page(HOME_PAGE_ID, "Auto Height Spec", 1)
            .unwrap();
        {
            let page = auto_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Auto Height Spec".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
            page.add_block(
                "note-auto",
                BlockSpec::Note {
                    xywh: Some("[60,90,460,95]".into()),
                },
                Some("root"),
                None,
                3,
            )
            .unwrap();
            for idx in 1..=8 {
                page.add_block(
                    &format!("na-p{idx}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Auto height line {idx} with enough text."),
                    },
                    Some("note-auto"),
                    None,
                    3 + idx as u64,
                )
                .unwrap();
            }
        }
        let (pa, aa, wa, hwa) = open_edgeless_headless(auto_state, PlaygroundTheme::Light);
        let (fold_auto, initial_rendered_h) = aa
            .update(|cx| {
                wa.update(cx, |v, w, _| {
                    let h = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-auto")
                        .unwrap()
                        .rect
                        .h;
                    assert!(h > 250.0);
                    (
                        snap_center(w.frame_snapshot(), "edgeless.note.note-auto.header.toggle"),
                        h,
                    )
                })
            })
            .unwrap();
        click_screen_pt(&hwa, &pa, fold_auto);
        let unfold_auto = aa
            .update(|cx| {
                wa.update(cx, |_, w, _| {
                    snap_center(w.frame_snapshot(), "edgeless.note.note-auto.header.toggle")
                })
            })
            .unwrap();
        click_screen_pt(&hwa, &pa, unfold_auto);
        aa.update(|cx| {
            wa.update(cx, |v, _, cx| {
                let note = v.page_snapshot().unwrap().block("note-auto").unwrap();
                let r = super::parse_xywh(
                    note.props
                        .get("prop:xywh")
                        .and_then(|val| val.as_str())
                        .unwrap(),
                )
                .unwrap();
                assert!(
                    (r.h - 48.0).abs() < 0.5,
                    "auto-height note expand must not pin prop:xywh.h to natural_h, got {}",
                    r.h
                );
                let commit = v
                    .page_mut()
                    .unwrap()
                    .structural_edit(99, |p| {
                        for idx in 2..=8 {
                            p.delete_block_subtree("note-auto", &format!("na-p{idx}"), 99)?;
                        }
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                v.did_edgeless_doc_commit(commit, cx);
            })
        })
        .unwrap();
        hwa.request_frame();
        aa.update(|cx| {
        wa.update(cx, |v, _, _| {
            let shrunk_h = v
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == "note-auto")
                .unwrap()
                .rect
                .h;
            assert!(
                shrunk_h + 60.0 < initial_rendered_h,
                "after deleting lines, auto-height note must shrink naturally ({shrunk_h} vs {initial_rendered_h})"
            );
        })
    })
    .unwrap();
    }

    #[test]
    fn locked_and_readonly_note_headers_guard_fold_and_preserve_nav() {
        #[derive(Clone, Copy)]
        enum GuardCase {
            SelfLocked,
            GroupLocked,
            Readonly,
        }
        for case in [
            GuardCase::SelfLocked,
            GuardCase::GroupLocked,
            GuardCase::Readonly,
        ] {
            let mut state = build_scene2_doc();
            {
                let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "note-plain",
                    BlockSpec::Note {
                        xywh: Some("[580,410,460,260]".into()),
                    },
                    Some("root"),
                    None,
                    30,
                )
                .unwrap();
                page.add_block(
                    "npl-1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Guard check note.".into(),
                    },
                    Some("note-plain"),
                    None,
                    31,
                )
                .unwrap();
            }
            let (platform, app, win, hw) = open_edgeless_headless(state, PlaygroundTheme::Light);
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.set_edgeless_camera(-20.0, 20.0, 0.85, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            let (toggle_pt, more_pt) = app
                .update(|cx| {
                    win.update(cx, |_, w, _| {
                        let s = w.frame_snapshot();
                        (
                            snap_center(s, "edgeless.note.note-plain.header.toggle"),
                            snap_center(s, "edgeless.note.note-collapsed.more_indicator"),
                        )
                    })
                })
                .unwrap();

            let (before_rev, before_plain_xywh, before_col_xywh) = app
                .update(|cx| {
                    win.update(cx, |v, w, cx| {
                        match case {
                            GuardCase::SelfLocked => {
                                let commit = v
                                    .page_mut()
                                    .unwrap()
                                    .structural_edit(50, |p| {
                                        p.set_block_prop(
                                            "note-plain",
                                            "prop:lockedBySelf",
                                            SessionValue::Any(Any::True),
                                            50,
                                        )?;
                                        p.set_block_prop(
                                            "note-collapsed",
                                            "prop:lockedBySelf",
                                            SessionValue::Any(Any::True),
                                            50,
                                        )?;
                                        Ok(())
                                    })
                                    .unwrap()
                                    .unwrap();
                                v.did_edgeless_doc_commit(commit, cx);
                            }
                            GuardCase::GroupLocked => {
                                v.edgeless_set_selection(
                                    ["note-plain".to_string(), "note-collapsed".to_string()],
                                    cx,
                                );
                                v.edgeless_toggle_lock_selection(cx);
                            }
                            GuardCase::Readonly => {
                                v.set_edgeless_readonly(true, w, cx);
                            }
                        }
                        let snap = v.page_snapshot().unwrap();
                        (
                            v.doc_rev(),
                            snap.block("note-plain").unwrap().props["prop:xywh"].clone(),
                            snap.block("note-collapsed").unwrap().props["prop:xywh"].clone(),
                        )
                    })
                })
                .unwrap();
            hw.request_frame();

            app.update(|cx| {
                win.update(cx, |_, w, _| {
                    let s = w.frame_snapshot();
                    assert!(
                        !s.elements
                            .contains_key("edgeless.note.note-plain.header.toggle")
                    );
                    assert!(
                        !s.elements
                            .contains_key("edgeless.note.note-collapsed.more_indicator")
                    );
                    assert!(
                        s.elements
                            .contains_key("edgeless.note.note-plain.header.view_in_page")
                    );
                    assert!(
                        s.elements
                            .contains_key("edgeless.block.embed-synced-1.header.open")
                    );
                })
            })
            .unwrap();

            click_screen_pt(&hw, &platform, toggle_pt);
            click_screen_pt(&hw, &platform, more_pt);
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    assert_eq!(v.doc_rev(), before_rev);
                    let snap = v.page_snapshot().unwrap();
                    let np = snap.block("note-plain").unwrap();
                    let nc = snap.block("note-collapsed").unwrap();
                    assert!(!super::note_collapse(np));
                    assert!(super::note_collapse(nc));
                    assert_eq!(np.props["prop:xywh"], before_plain_xywh);
                    assert_eq!(nc.props["prop:xywh"], before_col_xywh);
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn note_header_non_button_click_selects_keeps_active_and_blocks_marquee() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene2_doc(), PlaygroundTheme::Light);
        {
            app.update(|cx| {
                win.update(cx, |v, _, cx| {
                    let commit = v
                        .page_mut()
                        .unwrap()
                        .structural_edit(40, |p| {
                            p.add_block(
                                "note-active-hdr",
                                BlockSpec::Note {
                                    xywh: Some("[580,410,460,260]".into()),
                                },
                                Some("root"),
                                None,
                                40,
                            )?;
                            p.add_block(
                                "nah-1",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Top line".into(),
                                },
                                Some("note-active-hdr"),
                                None,
                                41,
                            )?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    v.did_edgeless_doc_commit(commit, cx);
                    v.set_edgeless_camera(-20.0, 20.0, 0.85, cx);
                })
            })
            .unwrap();
            hw.request_frame();
        }

        let (note_hdr_mid, embed_hdr_mid) = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    let s = w.frame_snapshot();
                    (
                        snap_center(s, "edgeless.note.note-active-hdr.header"),
                        snap_center(s, "edgeless.block.embed-synced-1.header"),
                    )
                })
            })
            .unwrap();
        // Clicking non-button header area must select card without starting Marquee.
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: embed_hdr_mid,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert!(matches!(
                    v.edgeless.authoring.gesture,
                    Some(crate::edgeless::EdgelessGesture::DragSelection { .. })
                ));
                assert!(v.edgeless.authoring.selection.contains("embed-synced-1"));
            })
        })
        .unwrap();
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: embed_hdr_mid,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();

        click_screen_pt(&hw, &platform, note_hdr_mid);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert!(v.edgeless.authoring.selection.contains("note-active-hdr"));
            })
        })
        .unwrap();

        // While Active Note editing is active, clicking header non-button area OR inner blank space
        // must keep Active Note editing active.
        let (active_hdr_mid, inner_blank_pt) = app
            .update(|cx| {
                win.update(cx, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit_at(
                        "note-active-hdr",
                        Some((620.0, 440.0)),
                        w,
                        cx
                    ));
                    let item = v
                        .edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|i| i.id == "note-active-hdr")
                        .unwrap()
                        .clone();
                    let (vp_origin, _) = v.canvas_rect(w);
                    let blank_screen = v.edgeless.camera.world_to_screen(
                        point(px(item.rect.x + 20.0), px(item.rect.bottom() - 20.0)),
                        vp_origin,
                    );
                    (
                        snap_center(w.frame_snapshot(), "edgeless.note.note-active-hdr.header"),
                        blank_screen,
                    )
                })
            })
            .unwrap();
        hw.request_frame();
        click_screen_pt(&hw, &platform, active_hdr_mid);
        click_screen_pt(&hw, &platform, inner_blank_pt);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(
                    v.edgeless.authoring.editing_spatial_block(),
                    Some(("note-active-hdr", true)),
                    "header and inner card blank clicks must keep Active Note active"
                );
            })
        })
        .unwrap();

        // Readonly mode must allow 1-finger pan even when pressing on header non-button area.
        let pan_before = app
            .update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.set_edgeless_readonly(true, w, cx);
                    v.edgeless_camera().pan_x
                })
            })
            .unwrap();
        hw.request_frame();
        let ro_hdr = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    snap_center(w.frame_snapshot(), "edgeless.note.note-active-hdr.header")
                })
            })
            .unwrap();
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: ro_hdr,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
            position: point(px(f32::from(ro_hdr.x) + 60.0), ro_hdr.y),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(f32::from(ro_hdr.x) + 60.0), ro_hdr.y),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        let pan_after = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera().pan_x))
            .unwrap();
        assert!((pan_after - pan_before).abs() > 20.0);
    }

    #[test]
    fn panned_note_header_stays_under_toolbar_zoom_and_clipped_at_topbar() {
        let (platform, app, win, hw) =
            open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        let (hand_pt, toggle_before, zoom_before) = app
            .update(|cx| {
                win.update(cx, |v, w, _| {
                    let s = w.frame_snapshot();
                    (
                        snap_center(s, "chrome.edgeless_toolbar.hand"),
                        snap_center(s, "edgeless.note.note-page.header.toggle"),
                        v.edgeless_camera().zoom,
                    )
                })
            })
            .unwrap();
        // Pan note-page header toggle directly beneath chrome.edgeless_toolbar.hand.
        let dx = f32::from(hand_pt.x) - f32::from(toggle_before.x);
        let dy = f32::from(hand_pt.y) - f32::from(toggle_before.y);
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let cam = v.edgeless_camera();
                v.set_edgeless_camera(cam.pan_x - dx, cam.pan_y - dy, zoom_before, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        click_screen_pt(&hw, &platform, hand_pt);
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                assert_eq!(
                    v.edgeless.authoring.tool,
                    super::EdgelessTool::Hand,
                    "toolbar above panned note header must receive click"
                );
                assert!(
                    !super::note_collapse(v.page_snapshot().unwrap().block("note-page").unwrap()),
                    "note header under toolbar must not trigger fold"
                );
                // Pan note-page upward above topbar; viewport overflow_hidden must clip cleanly.
                v.set_edgeless_camera(-20.0, 120.0, 1.0, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        let page_btn = app
            .update(|cx| {
                win.update(cx, |_, w, _| {
                    let s = w.frame_snapshot();
                    assert!(audit_frame_snapshot(s).is_empty());
                    snap_center(s, "chrome.mode_switcher.page")
                })
            })
            .unwrap();
        click_screen_pt(&hw, &platform, page_btn);
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                assert_eq!(v.mode, PlaygroundMode::Page);
            })
        })
        .unwrap();
    }

    #[test]
    fn edgeless_place_mindmap_children_use_16px_padding_and_fit_text() {
        use crate::theme::FONT_SANS;
        use blocksuite_editor::default_font_fallbacks;
        use blocksuite_playground_doc::read::{
            BlockContent, MindmapStyle, SurfaceElementKind, SurfaceShape,
        };
        use ui::{FontWeight, TextRun};

        let (_, app, win, hw) = open_edgeless_headless(build_scene1_doc(), PlaygroundTheme::Light);
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.edgeless_place_mindmap(MindmapStyle::One, (200.0, 200.0), w, cx);
            })
            .unwrap();
        });
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let snap = v.page_snapshot().unwrap();
                let shapes: Vec<&SurfaceShape> = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .walk()
                    .filter_map(|n| match &n.content {
                        BlockContent::Surface { elements, .. } => Some(elements),
                        _ => None,
                    })
                    .flatten()
                    .filter_map(|el| match &el.kind {
                        SurfaceElementKind::Shape(s) if s.text.plain == "Text" => Some(s),
                        _ => None,
                    })
                    .collect();
                assert_eq!(shapes.len(), 3);
                let ts = w.text_system();
                for shape in shapes {
                    assert_eq!(shape.font_size, 16.0);
                    assert_eq!(shape.font_weight, "500");
                    assert_eq!(shape.padding, [6.0, 22.0]);
                    assert!(shape.xywh[2] >= 96.0);
                    let inner_w = (shape.xywh[2] - 2.0 * shape.padding[1]) as f32;
                    let mut font = ui::font(FONT_SANS);
                    font.weight = FontWeight::MEDIUM;
                    font.fallbacks = Some(default_font_fallbacks());
                    let text_w = f32::from(
                        ts.layout_line(
                            &shape.text.plain,
                            px(shape.font_size as f32),
                            &[TextRun {
                                len: shape.text.plain.len(),
                                font,
                                color: ui::black(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }],
                            None,
                        )
                        .width,
                    );
                    assert!(
                        text_w <= inner_w,
                        "child {:?} ({text_w}px) must fit inside inner_w ({inner_w}px)",
                        shape.text.plain
                    );
                }
            })
            .unwrap();
        });
    }
}
