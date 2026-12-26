#![cfg(not(target_family = "wasm"))]
//! End-to-end tests for opening document references from desktop editors: `CenterPeek`
//! target selections, the paired middle-button press on `@reference` chips, and the
//! `affine:surface-ref` toolbar open paths.

use std::{collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};
use playground::{PlaygroundView, overlays::OverlayEvent};
use ui::{
    Entity, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Point, WindowHandle, point, px,
};
use ui_tokens::ThemeMode;
use y_octo::{Any, SessionValue};

use super::tests::open_test_shell;
use crate::{DesktopAppState, DesktopShellView, DocViewMode, split_view::DesktopRoute};

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: ui::HeadlessWindow,
}

impl Shell {
    fn new(theme: ThemeMode) -> Self {
        Self::new_sized(theme, 1440, 900)
    }

    fn new_sized(theme: ThemeMode, width: u32, height: u32) -> Self {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-04");
        state.sidebar.open = false;
        state.open_doc_in_active_pane("doc-arch");
        let (platform, app, handle, window) = open_test_shell(state, width, height);
        let shell = Self {
            platform,
            app,
            handle,
            window,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| self.handle.update(cx, f).unwrap())
    }

    fn pane_editor(&self) -> Entity<PlaygroundView> {
        self.update(|shell, _, _| {
            shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap()
        })
    }

    /// Edit `doc-arch` through the editor of the active pane.
    fn edit_arch(&self, f: impl FnOnce(&mut blocksuite_playground_doc::session::PageDocSession)) {
        let editor = self.pane_editor();
        self.update(|_, _, cx| {
            editor.update(cx, |view, cx| {
                view.edit_document(cx, |doc| f(doc.workspace.page_mut("doc-arch").unwrap()));
            });
        });
        self.frame();
    }

    fn overlay(&self, event: OverlayEvent) {
        let editor = self.pane_editor();
        self.update(|_, window, cx| {
            editor.update(cx, |view, cx| view.dispatch_overlay(event, window, cx));
        });
        self.frame();
    }

    fn center_of(&self, id: &str) -> Point<Pixels> {
        self.update(|_, window, _| {
            let bounds = window.frame_snapshot().elements[id].bounds;
            point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            )
        })
    }

    fn has(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn scroll_to_block(&self, block_id: &str) {
        let editor = self.pane_editor();
        self.update(|_, _, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.scroll_to_block(block_id, cx), "missing {block_id}");
            });
        });
        self.frame();
    }

    fn click(&self, id: &str) {
        let center = self.center_of(id);
        self.window.simulate_click(center);
        self.frame();
    }

    fn mouse(&self, button: MouseButton, position: Point<Pixels>, down: bool) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }));
        let modifiers = Modifiers::default();
        self.window.dispatch_input(if down {
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            })
        } else {
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            })
        });
        self.frame();
    }

    fn scroll(&self, id: &str, dy: f32) {
        let position = self.center_of(id);
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::Scroll(ui::ScrollEvent {
                position,
                delta: ui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        self.frame();
    }

    fn tab_count(&self) -> usize {
        self.update(|shell, _, _| shell.state.split.panes[0].tabs.len())
    }

    fn evidence(&self, file: &str) {
        let Some(dir) = std::env::var_os("DESKTOP_REFERENCE_EVIDENCE") else {
            return;
        };
        // Let popovers finish their fade before the capture.
        self.platform
            .advance_clock(std::time::Duration::from_millis(250));
        self.frame();
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = self.update(|_, window, _| window.render_to_image().unwrap());
        image.save(dir.join(file)).unwrap();
    }
}

fn params(entries: &[(&str, Any)]) -> SessionValue {
    SessionValue::Any(Any::Object(Box::new(
        entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect(),
    )))
}

fn ids(values: &[&str]) -> Any {
    Any::Array(values.iter().map(|v| Any::String((*v).into())).collect())
}

#[test]
fn center_peek_from_open_menu_selects_link_blocks_and_canvas_elements() {
    let ui = Shell::new(ThemeMode::Light);
    // Two linked-doc cards: one with two Page block targets, one with a canvas element target.
    ui.edit_arch(|page| {
        for (index, (id, page_id, link)) in [
            (
                "card-blocks",
                "doc-sync",
                params(&[("blockIds", ids(&["p-sync", "code-sync"]))]),
            ),
            (
                "card-element",
                "doc-board",
                params(&[
                    ("mode", Any::String("edgeless".into())),
                    ("elementIds", ids(&["shape-sidebar"])),
                ]),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                id,
                BlockSpec::EmbedLinkedDoc {
                    page_id: page_id.into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("note-arch"),
                Some(index as u64),
                9_000,
            )
            .unwrap();
            page.set_block_prop(id, "prop:params", link, 9_001).unwrap();
        }
    });

    type Check = fn(&PlaygroundView);
    let cases: [(&str, &str, DocViewMode, Check); 2] = [
        ("card-blocks", "doc-sync", DocViewMode::Page, |view| {
            assert_eq!(view.block_selection(), ["p-sync", "code-sync"]);
        }),
        ("card-element", "doc-board", DocViewMode::Edgeless, |view| {
            assert_eq!(
                view.edgeless_selection(),
                &BTreeSet::from(["shape-sidebar".to_string()])
            );
        }),
    ];
    for (card, doc, mode, check) in cases {
        ui.overlay(OverlayEvent::SelectBlock(card.into()));
        ui.click("overlay.embed_toolbar.open_menu_trigger");
        ui.click("overlay.embed_toolbar.open_menu.center_peek");
        ui.frame();
        ui.update(|shell, _, cx| {
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(doc), "{card}");
            assert_eq!(shell.state.peek_view.mode, Some(mode), "{card}");
            let peek = shell.editor_host().peek_entity().unwrap();
            check(peek.read(cx));
        });
        ui.evidence(&format!("center-peek-{card}.png"));
        ui.update(|shell, _, cx| {
            shell.state.peek_view.close();
            cx.notify();
        });
        ui.frame();
    }
}

#[cfg(test)]
mod media_card_tests {
    use super::*;

    #[test]
    fn edgeless_media_card_opens_center_peek_and_active_view_at_the_target() {
        let ui = Shell::new(ThemeMode::Light);
        ui.edit_arch(|page| {
            page.add_block(
                "canvas-card",
                BlockSpec::EmbedLinkedDoc {
                    page_id: "doc-board".into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("surface-arch"),
                None,
                9_050,
            )
            .unwrap();
            page.set_block_xywh("canvas-card", [100.0, 310.0, 320.0, 114.0], 9_051)
                .unwrap();
            page.set_block_index("canvas-card", "b0", 9_052).unwrap();
            page.set_block_prop(
                "canvas-card",
                "prop:params",
                params(&[
                    ("mode", Any::String("edgeless".into())),
                    ("elementIds", ids(&["shape-sidebar"])),
                ]),
                9_053,
            )
            .unwrap();
        });
        ui.update(|shell, _, cx| {
            shell
                .state
                .split
                .active_mut()
                .set_mode(DocViewMode::Edgeless);
            cx.notify();
        });
        ui.frame();
        let editor = ui.pane_editor();
        ui.update(|_, _, cx| {
            editor.update(cx, |view, cx| {
                view.set_edgeless_camera(-20.0, 0.0, 1.0, cx);
                view.edgeless_set_selection(["canvas-card".into()], cx);
            });
        });
        ui.frame();
        ui.click("chrome.edgeless_element_toolbar.more");
        ui.click("chrome.edgeless_element_toolbar.more.open_center_peek");
        let expected = BTreeSet::from(["shape-sidebar".to_owned()]);
        ui.update(|shell, _, cx| {
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-board"));
            assert_eq!(shell.state.peek_view.mode, Some(DocViewMode::Edgeless));
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some("doc-arch")
            );
            let peek = shell.editor_host().peek_entity().unwrap();
            assert_eq!(peek.read(cx).edgeless_selection(), &expected);
        });
        ui.evidence("canvas-card-center-peek.png");
        ui.update(|shell, _, cx| {
            shell.state.peek_view.close();
            cx.notify();
        });
        ui.frame();
        ui.click("chrome.edgeless_element_toolbar.media_open");
        let editor = ui.pane_editor();
        ui.update(|shell, _, cx| {
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some("doc-board")
            );
            assert_eq!(editor.read(cx).mode(), playground::PlaygroundMode::Edgeless);
            assert_eq!(editor.read(cx).edgeless_selection(), &expected);
        });
        ui.evidence("canvas-card-active-view.png");
    }
}

#[test]
fn middle_button_opens_a_reference_only_when_released_on_the_same_chip() {
    use blocksuite_editor::{
        block_flow::{FlowTextLayout, page_geometry_with_full_width},
        rich_text::DecorationKind,
    };

    let ui = Shell::new(ThemeMode::Light);
    let editor = ui.pane_editor();
    let chip = ui.update(|_, window, cx| {
        let view = editor.read(cx);
        let layout = view.flow_layout().unwrap();
        let quote = layout.block("q-1").unwrap();
        let text = quote.body.text.as_ref().unwrap();
        let FlowTextLayout::Rich(rich) = &text.layout else {
            panic!("expected rich text in the reference block");
        };
        let chip = rich
            .inline_decorations()
            .iter()
            .find(
                |d| matches!(&d.kind, DecorationKind::ReferenceChip(r) if r.page_id == "doc-sync"),
            )
            .expect("reference chip");
        let (origin, size) = view.canvas_rect(window);
        let column =
            page_geometry_with_full_width(size.width.into(), view.is_current_page_full_width())
                .column_x;
        point(
            origin.x + px(column + quote.x + text.x) + chip.bounds.center().x,
            origin.y + px(quote.y + text.y - view.scroll_offset()) + chip.bounds.center().y,
        )
    });
    let off_chip = point(chip.x, chip.y + px(160.0));

    ui.mouse(MouseButton::Middle, chip, true);
    assert_eq!(ui.tab_count(), 1, "the press alone opens nothing");
    ui.mouse(MouseButton::Middle, off_chip, false);
    assert_eq!(
        ui.tab_count(),
        1,
        "a release off the chip cancels the press"
    );

    ui.mouse(MouseButton::Middle, off_chip, true);
    ui.mouse(MouseButton::Middle, chip, false);
    assert_eq!(
        ui.tab_count(),
        1,
        "a release on the chip needs a press on it"
    );

    ui.mouse(MouseButton::Middle, chip, true);
    ui.mouse(MouseButton::Middle, chip, false);
    ui.update(|shell, _, _| {
        let pane = &shell.state.split.panes[0];
        assert_eq!(pane.tabs.len(), 2);
        assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
    });
}

#[test]
fn surface_ref_click_selects_block_and_every_open_path_selects_its_target() {
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let ui = Shell::new_sized(theme, 1440, 1500);
        ui.edit_arch(|page| {
            page.add_block(
                "frame-ref",
                BlockSpec::Frame {
                    title: "Review frame".into(),
                    xywh: Some("[600,60,260,320]".into()),
                    presentation_index: Some("a0".into()),
                },
                Some("surface-arch"),
                None,
                9_100,
            )
            .unwrap();
            page.add_surface_element(
                "surface-arch",
                "group-ref",
                "a9",
                SurfaceElementSpec::Group {
                    seed: 7,
                    title: "Shell group".into(),
                    children: vec!["shape-sidebar".into(), "shape-workbench".into()],
                },
                9_101,
            )
            .unwrap();
            for (index, (id, reference, flavour)) in [
                ("sr-frame", "frame-ref", "affine:frame"),
                ("sr-group", "group-ref", "group"),
            ]
            .into_iter()
            .enumerate()
            {
                page.add_block(
                    id,
                    BlockSpec::SurfaceRef {
                        reference: reference.into(),
                        ref_flavour: flavour.into(),
                        caption: String::new(),
                    },
                    Some("note-arch"),
                    Some(index as u64),
                    9_102,
                )
                .unwrap();
            }
        });

        let reset = |ui: &Shell| {
            ui.update(|shell, _, cx| {
                while shell.state.split.panes.len() > 1 {
                    shell.state.split.close_pane(1);
                }
                shell.state.peek_view.close();
                while shell.state.split.panes[0].tabs.len() > 1 {
                    let id = shell.state.split.panes[0].tabs[1].id;
                    shell.state.split.close_app_tab(id);
                }
                let scope = shell.state.current_scope();
                shell.state.split.active_mut().navigate(
                    scope,
                    DesktopRoute::Doc("doc-arch".into()),
                    Some(DocViewMode::Page),
                );
                cx.notify();
            });
            ui.frame();
        };

        for (block, target, title) in [
            ("sr-frame", "frame-ref", "Review frame"),
            ("sr-group", "group-ref", "Shell group"),
        ] {
            for path in ["active_view", "split_view", "new_tab", "center_peek"] {
                reset(&ui);
                ui.scroll_to_block(block);
                ui.click(&format!("page.block.{block}"));
                let editor = ui.pane_editor();
                ui.update(|shell, window, cx| {
                    assert_eq!(editor.read(cx).block_selection(), [block]);
                    assert_eq!(shell.state.split.active().active_mode(), DocViewMode::Page);
                    let frame = window.frame_snapshot();
                    assert_eq!(
                        frame.elements["overlay.embed_toolbar.title"]
                            .text
                            .as_deref(),
                        Some(title)
                    );
                    assert_eq!(
                        frame.elements["overlay.embed_toolbar.open_menu_trigger"]
                            .text
                            .as_deref(),
                        Some("Open in edgeless")
                    );
                });
                if path == "active_view" && (theme == ThemeMode::Light || block == "sr-frame") {
                    ui.evidence(&format!("surface-ref-toolbar-{block}-{theme:?}.png"));
                }
                ui.click("overlay.embed_toolbar.open_menu_trigger");
                assert!(ui.has("overlay.embed_toolbar.open_menu.active_view"));
                if block == "sr-frame" && path == "split_view" {
                    ui.evidence(&format!("surface-ref-open-menu-{theme:?}.png"));
                }
                ui.click(&format!("overlay.embed_toolbar.open_menu.{path}"));
                ui.frame();
                ui.update(|shell, _, cx| {
                    let (editor, mode) = match path {
                        "center_peek" => {
                            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-arch"));
                            (
                                shell.editor_host().peek_entity().unwrap(),
                                shell.state.peek_view.mode,
                            )
                        }
                        _ => {
                            let expected_panes = if path == "split_view" { 2 } else { 1 };
                            assert_eq!(shell.state.split.panes.len(), expected_panes, "{path}");
                            if path == "new_tab" {
                                assert_eq!(shell.state.split.panes[0].tabs.len(), 2, "{path}");
                            }
                            let pane = shell.state.split.active();
                            assert_eq!(pane.active_route().doc_id(), Some("doc-arch"), "{path}");
                            (
                                shell.editor_host().pane_entity(pane.id).unwrap(),
                                Some(pane.active_mode()),
                            )
                        }
                    };
                    assert_eq!(mode, Some(DocViewMode::Edgeless), "{block} {path}");
                    assert_eq!(
                        editor.read(cx).edgeless_selection(),
                        &BTreeSet::from([target.to_string()]),
                        "{block} {path}"
                    );
                });
            }
        }

        // `Copy original link` writes the Edgeless link with the target id.
        reset(&ui);
        ui.scroll_to_block("sr-group");
        ui.click("page.block.sr-group");
        ui.click("overlay.embed_toolbar.more");
        ui.click("overlay.embed_toolbar.more.copy_link");
        let url = ui
            .app
            .update(|cx| cx.read_from_clipboard().unwrap().text().unwrap());
        assert!(url.contains("/doc-arch?"), "{url}");
        assert!(url.contains("mode=edgeless"), "{url}");
        assert!(url.contains("elementIds=group-ref"), "{url}");
    }
}

#[test]
fn short_window_scrolls_the_reference_open_menu_to_center_peek() {
    use playground::overlays::ActiveSelection;

    let ui = Shell::new_sized(ThemeMode::Light, 640, 204);
    // The caret right after the `doc-sync` chip opens its capsule.
    ui.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        "q-1".to_string(),
        12,
    ))));
    ui.click("overlay.link_popup.open_menu");
    let (panel, window_h) = ui.update(|_, window, _| {
        (
            window.frame_snapshot().elements["overlay.link_popup.open_menu_panel"].bounds,
            f32::from(window.viewport_size().height),
        )
    });
    assert!(
        panel.y + panel.height <= window_h,
        "the menu stays inside the window: {panel:?}"
    );
    ui.scroll("overlay.link_popup.open_menu_panel", -200.0);
    let row = ui.update(|_, window, _| {
        window.frame_snapshot().elements["overlay.link_popup.open_menu.center_peek"].bounds
    });
    assert!(
        row.y >= panel.y && row.y + row.height <= panel.y + panel.height,
        "the last row scrolls into the menu: {row:?} in {panel:?}"
    );
    ui.evidence("short-window-open-menu.png");
    ui.click("overlay.link_popup.open_menu.center_peek");
    ui.update(|shell, _, _| {
        assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some("doc-sync"));
    });
}

#[test]
fn cross_doc_surface_ref_previews_its_owner_and_its_nested_groups_and_opens_the_owner_in_edgeless()
{
    // The red note backgrounds and shape fills paint the only red pixels of the page, and the
    // green note the only green pixels.
    let red = |[r, g, b, _]: [u8; 4]| r >= 160 && g <= 80 && b <= 90;
    let green = |[r, g, b, _]: [u8; 4]| g >= 150 && r <= 80 && b <= 90;
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
    state.sidebar.open = false;
    {
        let board = state.store.docs.get_mut("doc-board").unwrap();
        board
            .try_session_mut()
            .unwrap()
            .add_surface_element(
                "surface-board",
                "group-board",
                "a9",
                SurfaceElementSpec::Group {
                    seed: 9,
                    title: "Board group".into(),
                    children: vec!["shape-sidebar".into(), "shape-workbench".into()],
                },
                9_050,
            )
            .unwrap();
        // A group of two notes and no canvas shape, and a green note in a nested group.
        for (id, xywh, color) in [
            ("note-red-1", "[2000,0,200,200]", "#ff0000"),
            ("note-red-2", "[2400,0,200,200]", "#ff0000"),
            ("note-green", "[3000,300,600,150]", "#00c000"),
        ] {
            let note = BlockSpec::Note {
                xywh: Some(xywh.into()),
            };
            board
                .try_session_mut()
                .unwrap()
                .add_block(id, note, Some("root"), None, 9_060)
                .unwrap();
            let color = SessionValue::Any(Any::String(color.into()));
            board
                .try_session_mut()
                .unwrap()
                .set_block_prop(id, "prop:background", color, 9_060)
                .unwrap();
        }
        board
            .try_session_mut()
            .unwrap()
            .add_surface_element(
                "surface-board",
                "group-notes",
                "a10",
                SurfaceElementSpec::Group {
                    seed: 10,
                    title: "Note group".into(),
                    children: vec!["note-red-1".into(), "note-red-2".into()],
                },
                9_070,
            )
            .unwrap();
        // `Pair and note` holds the group `Red pair` of two red rectangles, and the green note.
        for (index, (id, xywh)) in [
            ("shape-red-1", "[3000,0,200,200]"),
            ("shape-red-2", "[3400,0,200,200]"),
        ]
        .into_iter()
        .enumerate()
        {
            let shape = SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: xywh.into(),
                seed: 11 + index as i32,
                filled: true,
                text: None,
            };
            let order = format!("a11{index}");
            board
                .try_session_mut()
                .unwrap()
                .add_surface_element("surface-board", id, &order, shape, 9_080)
                .unwrap();
            let red = SessionValue::Any(Any::String("#ff0000".into()));
            board
                .try_session_mut()
                .unwrap()
                .set_surface_element_field("surface-board", id, "fillColor", red, 9_080)
                .unwrap();
        }
        for (id, order, title, children) in [
            (
                "group-red-pair",
                "a12",
                "Red pair",
                ["shape-red-1", "shape-red-2"],
            ),
            (
                "group-nested",
                "a13",
                "Pair and note",
                ["group-red-pair", "note-green"],
            ),
        ] {
            let group = SurfaceElementSpec::Group {
                seed: 12,
                title: title.into(),
                children: children.map(String::from).to_vec(),
            };
            board
                .try_session_mut()
                .unwrap()
                .add_surface_element("surface-board", id, order, group, 9_090)
                .unwrap();
        }
        board.revision = board.try_session_mut().unwrap().revision();
        {
            let snap = board
                .try_session()
                .unwrap()
                .read_page_snapshot_arc()
                .unwrap();
            board.set_snapshot(snap);
        }
    }
    state.open_doc_in_active_pane("doc-arch");
    // Five cards fit in the window.
    let (platform, app, handle, window) = open_test_shell(state, 1440, 3200);
    let ui = Shell {
        platform,
        app,
        handle,
        window,
    };
    ui.frame();
    ui.edit_arch(|page| {
        for (index, (id, reference, flavour)) in [
            ("sr-board-frame", "frame-notes", "affine:frame"),
            ("sr-board-group", "group-board", "group"),
            ("sr-board-notes", "group-notes", "group"),
            ("sr-board-pair", "group-red-pair", "group"),
            ("sr-board-nested", "group-nested", "group"),
        ]
        .into_iter()
        .enumerate()
        {
            page.add_block(
                id,
                BlockSpec::SurfaceRef {
                    reference: reference.into(),
                    ref_flavour: flavour.into(),
                    caption: String::new(),
                },
                Some("note-arch"),
                Some(index as u64),
                9_100,
            )
            .unwrap();
        }
    });
    ui.frame();

    // (card, target, title, red runs, shows the green note)
    for (block, target, title, red_runs, shows_green) in [
        ("sr-board-frame", "frame-notes", "Spatial notes", 0, false),
        ("sr-board-group", "group-board", "Board group", 0, false),
        ("sr-board-notes", "group-notes", "Note group", 2, false),
        ("sr-board-pair", "group-red-pair", "Red pair", 2, false),
        ("sr-board-nested", "group-nested", "Pair and note", 2, true),
    ] {
        for path in ["active_view", "center_peek"] {
            ui.update(|shell, _, cx| {
                shell.state.peek_view.close();
                let scope = shell.state.current_scope();
                shell.state.split.active_mut().navigate(
                    scope,
                    DesktopRoute::Doc("doc-arch".into()),
                    Some(DocViewMode::Page),
                );
                cx.notify();
            });
            ui.frame();
            let editor = ui.pane_editor();
            ui.update(|_, _, cx| {
                let layout = editor.read(cx).flow_layout().unwrap();
                // A card without its element shows the caption or `Canvas Frame`.
                assert_eq!(layout.block(block).unwrap().body.plain, title, "{block}");
            });
            ui.click(&format!("page.block.{block}"));
            ui.update(|_, window, _| {
                let frame = window.frame_snapshot();
                assert_eq!(
                    frame.elements["overlay.embed_toolbar.title"]
                        .text
                        .as_deref(),
                    Some(title)
                );
            });
            if path == "active_view" {
                ui.evidence(&format!("cross-doc-surface-ref-{block}.png"));
                // The columns of the card with red pixels: one run for each red note thumbnail
                // or red rectangle.
                let card = ui.update(|_, window, _| {
                    window.frame_snapshot().elements[&format!("page.block.{block}")].bounds
                });
                let image = ui.update(|_, window, _| window.render_to_image().unwrap());
                let columns = |color: &dyn Fn([u8; 4]) -> bool| -> Vec<u32> {
                    (card.x as u32..(card.x + card.width) as u32)
                        .filter(|&x| {
                            (card.y as u32..(card.y + card.height) as u32)
                                .any(|y| color(image.get_pixel(x, y).0))
                        })
                        .collect()
                };
                let red_columns = columns(&red);
                let runs = red_columns
                    .windows(2)
                    .filter(|pair| pair[1] != pair[0] + 1)
                    .count()
                    + usize::from(!red_columns.is_empty());
                assert_eq!(runs, red_runs, "{block}: red columns {red_columns:?}");
                assert_eq!(
                    !columns(&green).is_empty(),
                    shows_green,
                    "{block}: green note"
                );
                ui.click("overlay.embed_toolbar.open_menu_trigger");
                ui.click("overlay.embed_toolbar.open_menu.active_view");
            } else {
                ui.click("overlay.embed_toolbar.open_menu_trigger");
                ui.click("overlay.embed_toolbar.open_menu.center_peek");
            }
            ui.frame();
            ui.update(|shell, _, cx| {
                let (doc, mode, editor) = if path == "center_peek" {
                    (
                        shell.state.peek_view.doc_id.clone(),
                        shell.state.peek_view.mode,
                        shell.editor_host().peek_entity().unwrap(),
                    )
                } else {
                    let pane = shell.state.split.active();
                    (
                        pane.active_route().doc_id().map(str::to_owned),
                        Some(pane.active_mode()),
                        shell.editor_host().pane_entity(pane.id).unwrap(),
                    )
                };
                assert_eq!(doc.as_deref(), Some("doc-board"), "{block} {path}");
                assert_eq!(mode, Some(DocViewMode::Edgeless), "{block} {path}");
                assert_eq!(
                    editor.read(cx).edgeless_selection(),
                    &BTreeSet::from([target.to_string()]),
                    "{block} {path}"
                );
            });
        }
    }
}
