use std::{cell::Cell, rc::Rc, time::Duration};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    Application, ApplicationHandle, Bounds, Context, Entity, EntityInputHandler, FrameSnapshot,
    HeadlessPlatform, HeadlessWindow, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, Pixels, PlatformInput, Point, TouchEvent, TouchId, TouchPhase, Window,
    WindowBounds, WindowHandle, WindowOptions, div, point, prelude::*, px, size,
};
use y_octo::{Any, TextAttributes};

use crate::{
    PlaygroundMode, PlaygroundOptions, PlaygroundView,
    block_flow::FlowRect,
    directory::{EditorDocId, EditorDocMode, EditorDocPreview, InMemoryDocDirectory},
    editor_session::{DocPoint, DocumentSelection},
    overlays::{LINK_HOVER_DELAY_MS, OVERLAY_MOTION_MS, OpenDocRequest, ReferenceOpenMode},
    rich_text::DecorationKind,
    room_client::DocState,
    theme::register_bundled_fonts,
};

use super::{LinkPopupTarget, reference_at};

mod cleanup_tests;
mod composition;
mod drift;

const POPUP: &str = "overlay.link_popup";
const OPEN: &str = "overlay.link_popup.open";
const TITLE: &str = "Offline Sync Protocol v1";
const ARCH: &str = "doc-arch";
const SYNC: &str = "doc-sync";

struct Host {
    editor: Entity<PlaygroundView>,
    panel: Option<Bounds<Pixels>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .left(px(240.0))
                    .top_0()
                    .w(px(1040.0))
                    .h(px(800.0))
                    .child(self.editor.clone()),
            )
            .children(self.panel.map(|bounds| {
                div()
                    .absolute()
                    .left(bounds.origin.x)
                    .top(bounds.origin.y)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .occlude()
            }))
    }
}

struct Desktop {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<Host>,
    window: HeadlessWindow,
}

fn directory(title: &str) -> InMemoryDocDirectory {
    let mut directory = InMemoryDocDirectory::new();
    directory.upsert_preview(
        EditorDocId::from(SYNC),
        EditorDocPreview {
            title: title.into(),
            ..Default::default()
        },
    );
    directory
}

impl Desktop {
    fn open() -> Self {
        Self::open_with_references("See  here", &[(4, None)])
    }

    fn open_with_references(text: &str, references: &[(u64, Option<&str>)]) -> Self {
        Self::open_with_reference_kind("LinkedPage", text, references)
    }

    fn open_with_reference_kind(
        kind: &str,
        text: &str,
        references: &[(u64, Option<&str>)],
    ) -> Self {
        let options = PlaygroundOptions {
            hide_chrome: true,
            ..Default::default()
        };
        Self::open_with(options, kind, text, references, &[])
    }

    /// A view with `options`. At each offset, paragraph `p` refers to `doc-sync` with a `kind`
    /// reference. Each reference also gets the `extra` fields, such as `params`.
    fn open_with(
        options: PlaygroundOptions,
        kind: &str,
        text: &str,
        references: &[(u64, Option<&str>)],
        extra: &[(&str, Any)],
    ) -> Self {
        let mut document = DocState::new(ARCH, 94).unwrap();
        document
            .workspace
            .create_page(ARCH, "Architecture", 1)
            .unwrap();
        let page = document.workspace.page_mut(ARCH).unwrap();
        for (id, spec, parent) in [
            (
                "page",
                BlockSpec::Page {
                    title: "Architecture".into(),
                },
                None,
            ),
            ("surface", BlockSpec::Surface, Some("page")),
            (
                "note",
                BlockSpec::Note {
                    xywh: Some("[40,60,520,420]".into()),
                },
                Some("page"),
            ),
            (
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some("note"),
            ),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        for &(offset, title) in references {
            let mut reference = y_octo::AHashMap::from_iter([
                ("type".into(), Any::String(kind.into())),
                ("pageId".into(), Any::String(SYNC.into())),
            ]);
            if let Some(title) = title {
                reference.insert("title".into(), Any::String(title.into()));
            }
            reference.extend(
                extra
                    .iter()
                    .map(|(key, value)| ((*key).into(), value.clone())),
            );
            page.format_text(
                "p",
                "prop:text",
                offset,
                1,
                TextAttributes::from([("reference".into(), Any::Object(Box::new(reference)))]),
                3,
            )
            .unwrap();
        }

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let handle = Rc::new(Cell::new(None));
        let output = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_bundled_fonts(cx).unwrap();
            let editor = cx.new(|cx| {
                let mut view = PlaygroundView::with_options(options, cx);
                view.set_embedded_bounds(1040.0, 800.0);
                view.set_doc_directory(Box::new(directory(TITLE)));
                view.set_document(document, cx);
                view.set_active_page_id(ARCH, cx);
                view
            });
            output.set(Some(
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| Host {
                            editor,
                            panel: None,
                        })
                    },
                )
                .unwrap(),
            ));
        });
        let handle = handle.take().unwrap();
        let window = platform.windows().into_iter().next().unwrap();
        let desktop = Self {
            platform,
            app,
            handle,
            window,
        };
        desktop.frame();
        desktop
    }

    fn editor<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> R {
        self.app.update(|app| {
            self.handle
                .update(app, |host, window, cx| {
                    host.editor.update(cx, |editor, cx| f(editor, window, cx))
                })
                .unwrap()
        })
    }

    fn frame(&self) -> FrameSnapshot {
        self.window.request_frame();
        self.platform.run_until_parked();
        self.app.update(|app| {
            self.handle
                .update(app, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    }

    fn advance(&self, ms: f64) -> FrameSnapshot {
        self.platform
            .advance_clock(Duration::from_millis(ms as u64));
        self.platform.run_until_parked();
        self.frame()
    }

    fn input(&self, input: PlatformInput) {
        self.window.dispatch_input(input);
        self.platform.run_until_parked();
    }

    fn move_to(&self, position: Point<Pixels>) {
        self.input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            ..Default::default()
        }));
    }

    fn panel(&self, panel: Option<Bounds<Pixels>>) {
        self.app.update(|app| {
            self.handle
                .update(app, |host, _, cx| {
                    host.panel = panel;
                    cx.notify();
                })
                .unwrap()
        });
        self.frame();
    }

    fn reference_point(&self) -> Point<Pixels> {
        self.target_point_at(4)
    }

    fn target_point_at(&self, offset: u64) -> Point<Pixels> {
        self.editor(|v, window, _| {
            let (_, layout, transform) = v.active_overlay_target().unwrap();
            let block = layout.block("p").unwrap();
            let text = block.body.text.as_ref().unwrap();
            let deco = text
                .layout
                .decorations()
                .iter()
                .find(|d| {
                    d.source_utf16.start == offset
                        && matches!(
                            d.kind,
                            DecorationKind::ReferenceChip(_) | DecorationKind::Link(_)
                        )
                })
                .unwrap();
            let x =
                block.x + text.x + f32::from(deco.bounds.origin.x + deco.bounds.size.width / 2.0);
            let y =
                block.y + text.y + f32::from(deco.bounds.origin.y + deco.bounds.size.height / 2.0);
            if let Some(transform) = transform {
                let screen = transform.rect_to_screen(&FlowRect::new(x, y, 0.0, 0.0));
                return point(px(screen.x), px(screen.y));
            }
            let (origin, size) = v.canvas_rect(window);
            let geom = v.current_page_geometry(size.width.into());
            origin + point(px(geom.column_x + x), px(y - v.scroll_offset()))
        })
    }

    fn open_hover(&self, chip: Point<Pixels>) -> FrameSnapshot {
        self.move_to(chip);
        self.frame();
        self.advance(LINK_HOVER_DELAY_MS);
        self.advance(OVERLAY_MOTION_MS + 1.0)
    }
}

fn center(frame: &FrameSnapshot, id: &str) -> Point<Pixels> {
    let bounds = frame.elements[id].bounds;
    point(
        px(bounds.x + bounds.width / 2.0),
        px(bounds.y + bounds.height / 2.0),
    )
}

#[test]
fn desktop_cross_document_title_updates_for_page_hover_caret_and_active_note() {
    let desktop = Desktop::open();
    desktop.editor(|v, _, _| assert!(v.state.workspace.page(SYNC).is_none()));
    let chip = desktop.reference_point();
    assert_eq!(
        desktop.open_hover(chip).elements[OPEN].text.as_deref(),
        Some(TITLE)
    );
    for from_hover in [true, false] {
        if !from_hover {
            desktop.editor(|v, window, cx| {
                v.change_selection(DocumentSelection::caret(DocPoint::new("p", 4)), window, cx);
            });
        }
        for title in [TITLE, "Offline Sync Protocol v2", ""] {
            desktop.editor(|v, _, cx| {
                v.set_doc_directory(Box::new(directory(title)));
                v.env_rev += 1;
                cx.notify();
            });
            let frame = desktop.advance(OVERLAY_MOTION_MS + 1.0);
            let expected = if title.is_empty() { "Untitled" } else { title };
            assert_eq!(frame.elements[OPEN].text.as_deref(), Some(expected));
            desktop.editor(|v, _, _| {
                assert_eq!(v.overlays.link_popup().unwrap().from_hover, from_hover);
            });
        }
    }
    desktop.editor(|v, _, cx| {
        v.set_doc_directory(Box::new(directory(TITLE)));
        v.env_rev += 1;
        v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        v.set_edgeless_camera(-200.0, -140.0, 1.0, cx);
    });
    desktop.frame();
    desktop.editor(|v, window, cx| assert!(v.edgeless_begin_inline_edit("note", window, cx)));
    desktop.frame();
    let chip = desktop.reference_point();
    assert_eq!(
        desktop.open_hover(chip).elements[OPEN].text.as_deref(),
        Some(TITLE)
    );
    desktop.window.simulate_click(chip);
    assert_eq!(
        desktop.advance(OVERLAY_MOTION_MS + 1.0).elements[OPEN]
            .text
            .as_deref(),
        Some(TITLE)
    );
    desktop.editor(|v, _, _| assert!(!v.overlays.link_popup().unwrap().from_hover));
}

#[test]
fn linked_page_and_legacy_subpage_chips_show_their_popup_and_open_their_target() {
    for kind in ["LinkedPage", "Subpage"] {
        let desktop = Desktop::open_with_reference_kind(kind, "See  here", &[(4, None)]);
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = opened.clone();
        desktop.editor(|v, _, _| {
            v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request.doc_id));
        });
        let chip = desktop.reference_point();
        let frame = desktop.open_hover(chip);
        assert_eq!(frame.elements[OPEN].text.as_deref(), Some(TITLE), "{kind}");
        desktop.window.simulate_click(center(&frame, OPEN));
        desktop.frame();
        assert_eq!(*opened.borrow(), [SYNC], "{kind}");
    }
}

#[test]
fn read_only_touch_tap_on_a_reference_sends_its_mode_blocks_and_elements() {
    let ids =
        |values: &[&str]| Any::Array(values.iter().map(|v| Any::String((*v).into())).collect());
    let params = |mode: &str, blocks: &[&str], elements: &[&str]| {
        let map = y_octo::AHashMap::from_iter([
            ("mode".to_owned(), Any::String(mode.into())),
            ("blockIds".to_owned(), ids(blocks)),
            ("elementIds".to_owned(), ids(elements)),
        ]);
        Any::Object(Box::new(map))
    };
    for (mode, blocks, elements, expected) in [
        ("page", &["b-1"][..], &[][..], EditorDocMode::Page),
        ("edgeless", &[], &["shape-1"], EditorDocMode::Edgeless),
    ] {
        let options = PlaygroundOptions {
            hide_chrome: true,
            page_readonly: true,
            form_factor: crate::FormFactor::Phone,
            ..Default::default()
        };
        let extra = [("params", params(mode, blocks, elements))];
        let view = Desktop::open_with(options, "LinkedPage", "See  here", &[(4, None)], &extra);
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = opened.clone();
        view.editor(|v, _, _| {
            v.set_open_doc_handler(move |request, _, _| sink.borrow_mut().push(request))
        });
        let chip = view.reference_point();
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            view.input(PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: chip,
                ..TouchEvent::default()
            }));
        }
        view.frame();
        let request = OpenDocRequest {
            doc_id: SYNC.into(),
            mode: Some(expected),
            block_ids: blocks.iter().map(|id| (*id).to_owned()).collect(),
            element_ids: elements.iter().map(|id| (*id).to_owned()).collect(),
            open_mode: ReferenceOpenMode::ActiveView,
        };
        assert_eq!(*opened.borrow(), [request], "{mode}");
    }
}

#[test]
fn desktop_reference_keeps_its_alias_when_clicked_before_the_preedit_frame() {
    check_clicked_reference_after_preedit(None, false);
}

#[test]
fn desktop_reference_keeps_its_alias_when_clicked_after_the_preedit_frame() {
    check_clicked_reference_after_preedit(None, true);
}

#[test]
fn desktop_reference_keeps_its_alias_when_clicked_between_preedit_updates() {
    check_clicked_reference_after_preedit(Some("𠮷abc"), false);
}

fn check_clicked_reference_after_preedit(earlier_preedit: Option<&str>, render_preedit: bool) {
    for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
        let desktop = Desktop::open_with_references(
            "See  xx here",
            &[(4, Some("Alias A")), (7, Some("Alias B"))],
        );
        if mode == PlaygroundMode::Edgeless {
            desktop.editor(|v, _, cx| {
                v.set_mode_immediate(mode, cx);
                v.set_edgeless_camera(-200.0, -140.0, 1.0, cx);
            });
            desktop.frame();
            desktop.editor(|v, w, cx| assert!(v.edgeless_begin_inline_edit("note", w, cx)));
            desktop.frame();
        }
        let preedit = "𠮷a";
        let moved = 10;
        if let Some(earlier) = earlier_preedit {
            desktop.editor(|v, w, cx| {
                v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 0)), w, cx);
                v.replace_and_mark_text_in_range(None, earlier, None, w, cx);
            });
            desktop.frame();
        }
        let old_offset = 7 + earlier_preedit.map_or(0, |text| text.encode_utf16().count() as u64);
        let old_chip = desktop.target_point_at(old_offset);
        let check_popup = |from_hover| {
            desktop.editor(|v, _, _| {
                let popup = v.overlays.link_popup().unwrap();
                assert_eq!(popup.from_hover, from_hover);
                assert!(
                    matches!(
                        &popup.target,
                        LinkPopupTarget::Reference { block_id, utf16_offset, page_id, .. }
                            if block_id == "p" && *utf16_offset == moved && page_id == SYNC
                    ),
                    "{mode:?}, preedit frame {render_preedit}, popup {:?}",
                    popup.target
                );
            });
        };
        desktop.editor(|v, w, cx| {
            if earlier_preedit.is_none() {
                v.select_document_range(DocumentSelection::caret(DocPoint::new("p", 0)), w, cx);
            }
            v.replace_and_mark_text_in_range(None, preedit, None, w, cx);
            assert!(v.editor.composing());
            let (text, _) = v.page().unwrap().read_editable_text("p").unwrap();
            assert_eq!(reference_at(&text, 4), Some((4, SYNC.into())));
            assert_eq!(reference_at(&text, 7), Some((7, SYNC.into())));
        });
        let chip = if render_preedit {
            desktop.frame();
            let chip = desktop.target_point_at(moved as u64);
            assert_ne!(chip, old_chip);
            assert_eq!(
                desktop.open_hover(chip).elements[OPEN].text.as_deref(),
                Some(TITLE)
            );
            check_popup(true);
            desktop.editor(|v, _, _| assert!(v.editor.composing()));
            chip
        } else {
            old_chip
        };
        desktop.window.simulate_click(chip);
        desktop.editor(|v, _, _| {
            assert!(!v.editor.composing());
            let (text, _) = v.page().unwrap().read_editable_text("p").unwrap();
            assert!(text.plain.starts_with(preedit));
            assert_eq!(reference_at(&text, 4), None);
            assert_eq!(reference_at(&text, 7), Some((7, SYNC.into())));
            assert_eq!(reference_at(&text, moved), Some((moved, SYNC.into())));
        });
        check_popup(false);
        assert_eq!(
            desktop.advance(OVERLAY_MOTION_MS + 1.0).elements[OPEN]
                .text
                .as_deref(),
            Some(TITLE),
        );
        check_popup(false);

        for (title, expected) in [
            ("Offline Sync Protocol v2", "Offline Sync Protocol v2"),
            ("", "Alias B"),
        ] {
            desktop.editor(|v, _, cx| {
                v.set_doc_directory(Box::new(directory(title)));
                cx.notify();
            });
            assert_eq!(
                desktop.frame().elements[OPEN].text.as_deref(),
                Some(expected)
            );
            check_popup(false);
        }
    }
}

#[test]
fn desktop_hover_survives_its_menu_and_closes_on_occlusion_or_exit() {
    let desktop = Desktop::open();
    let panel = Bounds::new(point(px(1040.0), px(200.0)), size(px(220.0), px(200.0)));
    desktop.panel(Some(panel));
    let chip = desktop.reference_point();
    let covered = point(px(1150.0), px(300.0));
    let sidebar = point(px(100.0), px(300.0));
    let frame = desktop.open_hover(chip);
    let view = center(&frame, "overlay.link_popup.view");
    desktop.move_to(view);
    assert!(desktop.frame().elements.contains_key(OPEN));
    desktop.window.simulate_click(view);
    let frame = desktop.frame();
    let submenu = center(&frame, "overlay.link_popup.view_menu");
    desktop.move_to(submenu);
    assert!(
        desktop
            .advance(LINK_HOVER_DELAY_MS)
            .elements
            .contains_key(OPEN)
    );
    desktop.move_to(covered);
    assert!(
        !desktop
            .advance(OVERLAY_MOTION_MS + 1.0)
            .elements
            .contains_key(POPUP)
    );

    for destination in [covered, sidebar] {
        desktop.move_to(chip);
        desktop.frame();
        desktop.move_to(destination);
        assert!(
            !desktop
                .advance(LINK_HOVER_DELAY_MS)
                .elements
                .contains_key(POPUP)
        );
    }

    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    desktop.input(PlatformInput::MouseExited(MouseExitEvent {
        position: point(px(1300.0), px(800.0)),
        ..Default::default()
    }));
    assert!(
        !desktop
            .advance(OVERLAY_MOTION_MS + 1.0)
            .elements
            .contains_key(POPUP)
    );
}

#[test]
fn desktop_hover_cancels_on_shift_click_and_stationary_modal_cover() {
    let desktop = Desktop::open();
    let chip = desktop.reference_point();
    assert!(desktop.open_hover(chip).elements.contains_key(OPEN));
    desktop.input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        click_count: 1,
        position: chip,
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        first_mouse: false,
    }));
    desktop.editor(|v, _, _| assert!(!v.overlays.link_popup().is_some_and(|p| p.from_hover)));

    let desktop = Desktop::open();
    let chip = desktop.reference_point();
    desktop.move_to(chip);
    desktop.frame();
    desktop.panel(Some(Bounds::new(
        point(px(240.0), px(0.0)),
        size(px(1040.0), px(800.0)),
    )));
    assert!(
        !desktop
            .advance(LINK_HOVER_DELAY_MS)
            .elements
            .contains_key(POPUP)
    );
}
