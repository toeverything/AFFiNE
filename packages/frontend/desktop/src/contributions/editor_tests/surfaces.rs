//! Tests for the `EdgelessSelection`, `CodeBlockToolbar`, and `ImageBlockToolbar` host action
//! surfaces on a mounted desktop shell.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType, SurfaceElementSpec};
use ui::{Modifiers, MouseMoveEvent, PlatformInput};
use ui_tokens::icons;

use super::*;
use crate::split_view::DocViewMode;

const CANVAS_ACTION: &str = "contrib.canvas_act";
const CODE_ACTION: &str = "contrib.code_act";
const IMAGE_ACTION: &str = "contrib.image_act";

#[test]
fn edgeless_code_and_image_toolbar_host_actions_trigger_anchored_panel_and_leave_default_unchanged()
{
    let ui = Ui::new();
    let fired: Rc<RefCell<Vec<(HostActionSurface, Option<String>, EditorSelection)>>> =
        Rc::default();
    let fired_cb = fired.clone();
    let last_panel: Rc<RefCell<Option<PanelHandle>>> = Rc::default();
    let last_panel_cb = last_panel.clone();

    // Seed a compact Edgeless note, a surface shape, a code block, and an image block.
    ui.view(|view, _, cx| {
        view.edit_page(cx, |page| {
            let snap = page.read_page_snapshot()?;
            let root = snap.root.as_ref().expect("page root");
            let root_id = root.id.clone();
            let surface_id = root
                .children
                .iter()
                .find(|child| child.flavour == "affine:surface")
                .map(|child| child.id.clone());
            let surface_id = match surface_id {
                Some(id) => id,
                None => {
                    page.add_block(
                        "surf-host-test",
                        BlockSpec::Surface,
                        Some(&root_id),
                        None,
                        85,
                    )?;
                    "surf-host-test".to_owned()
                }
            };
            page.add_block(
                "note-host-test",
                BlockSpec::Note {
                    xywh: Some("[800,120,260,120]".into()),
                },
                Some(&root_id),
                None,
                90,
            )?;
            page.add_block(
                "note-host-test-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Canvas note".into(),
                },
                Some("note-host-test"),
                Some(0),
                95,
            )?;
            page.add_surface_element(
                &surface_id,
                "shape-host-test",
                "z9",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[1120,120,160,100]".into(),
                    seed: 42,
                    filled: true,
                    text: None,
                },
                96,
            )?;
            page.add_block(
                "code-host-test",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "fn demo() {}".into(),
                    caption: String::new(),
                },
                Some("note-arch"),
                Some(0),
                100,
            )?;
            page.add_block(
                "img-host-test",
                BlockSpec::Image {
                    source_id: "img-host-blob".into(),
                    width: 240.0,
                    height: 140.0,
                    caption: String::new(),
                    xywh: None,
                },
                Some("note-arch"),
                Some(1),
                110,
            )?;
            Ok(())
        })
        .unwrap();
    });
    ui.frame();

    let hover_code = |ui: &Ui| {
        let code_center = ui.shell(|_, window, _| {
            let b = window.frame_snapshot().elements["page.block.code-host-test"].bounds;
            (b.x + b.width * 0.5, b.y + b.height * 0.5)
        });
        ui.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(code_center.0), px(code_center.1)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        ui.platform.run_until_parked();
        ui.platform.advance_clock(Duration::from_millis(120));
        ui.frame();
    };

    // 1. With zero registered actions, none of the three surfaces render contributed buttons.
    hover_code(&ui);
    assert!(ui.has("page.block.code-host-test.toolbar"));
    assert!(!ui.has("page.block.code-host-test.toolbar.contrib.code_act"));

    ui.view(|view, window, cx| {
        view.dispatch_overlay(
            OverlayEvent::SelectBlock("img-host-test".into()),
            window,
            cx,
        );
    });
    ui.frame();
    assert!(ui.has("overlay.image_toolbar"));
    assert!(!ui.has("overlay.image_toolbar.contrib.image_act"));

    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(vec!["note-host-test".into()], Vec::new(), cx);
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar"));
    assert!(!ui.has("chrome.edgeless_element_toolbar.contrib.canvas_act"));

    // 2. Register neutral host actions for all three new surfaces.
    let make_action = |id: &'static str,
                       label: &'static str,
                       edgeless_selection: bool,
                       code_block_toolbar: bool,
                       image_block_toolbar: bool| {
        let fired_inner = fired_cb.clone();
        let panel_inner = last_panel_cb.clone();
        EditorAction {
            action: HostAction {
                id,
                label,
                description: label,
                group: "Tools",
                icon: icons::INFORMATION.name,
                keywords: &[],
                ..HostAction::default()
            },
            format_toolbar: false,
            slash_menu: false,
            empty_paragraph: false,
            edgeless_selection,
            code_block_toolbar,
            image_block_toolbar,
            visible: None,
            run: Rc::new(move |event, cx| {
                assert!(
                    f32::from(event.anchor.size.width) > 0.0
                        && f32::from(event.anchor.size.height) > 0.0,
                    "expected non-zero selection/block anchor for {:?}",
                    event.surface
                );
                let sel = event.editor.selection_snapshot(cx).unwrap();
                fired_inner
                    .borrow_mut()
                    .push((event.surface, event.block_id.clone(), sel));
                *panel_inner.borrow_mut() = Some(event.panel.clone());
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: false,
                    })
                    .into(),
                )
            }),
        }
    };
    ui.shell(|shell, _, cx| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(make_action(CANVAS_ACTION, "Canvas", true, false, false));
        slots.add_editor_action(make_action(CODE_ACTION, "Code", false, true, false));
        slots.add_editor_action(make_action(IMAGE_ACTION, "Image", false, false, true));
        cx.notify();
    });
    ui.frame();

    // 3a. EdgelessSelection (single note): button sits at the start of
    // `chrome.edgeless_element_toolbar`, opens `AnchoredPanel`, and reports `edgeless: true`
    // with the selected canvas ID.
    assert!(ui.has("chrome.edgeless_element_toolbar.contrib.canvas_act"));
    let (host_x, lock_x) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["chrome.edgeless_element_toolbar.contrib.canvas_act"]
                .bounds
                .x,
            els["chrome.edgeless_element_toolbar.lock"].bounds.x,
        )
    });
    assert!(host_x < lock_x);
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_act");
    assert!(ui.panel_shown());
    {
        let log = fired.borrow();
        let (surface, block_id, sel) = log.last().unwrap();
        assert_eq!(*surface, HostActionSurface::EdgelessSelection);
        assert_eq!(block_id.as_deref(), Some("note-host-test"));
        assert!(sel.edgeless);
        assert_eq!(sel.edgeless_selection, vec!["note-host-test".to_owned()]);
    }

    // Switching Edgeless -> Page on the same document automatically dismisses `AnchoredPanel`.
    ui.shell(|shell, _, cx| {
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    ui.frame();
    assert!(!ui.panel_shown());

    // 3b. EdgelessSelection (pure Shape surface element + Note+Shape multi-selection):
    // `selection_snapshot` exposes `edgeless == true` and complete paint-ordered canvas IDs.
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-host-test".into()], cx);
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar.contrib.canvas_act"));
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_act");
    assert!(ui.panel_shown());
    {
        let log = fired.borrow();
        let (surface, block_id, sel) = log.last().unwrap();
        assert_eq!(*surface, HostActionSurface::EdgelessSelection);
        assert_eq!(*block_id, None);
        assert!(sel.edgeless);
        assert_eq!(sel.edgeless_selection, vec!["shape-host-test".to_owned()]);
    }
    ui.key("escape");
    assert!(!ui.panel_shown());

    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(
            vec!["note-host-test".into()],
            vec!["shape-host-test".into()],
            cx,
        );
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar.contrib.canvas_act"));
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_act");
    assert!(ui.panel_shown());
    {
        let log = fired.borrow();
        let (surface, _, sel) = log.last().unwrap();
        assert_eq!(*surface, HostActionSurface::EdgelessSelection);
        assert!(sel.edgeless);
        assert_eq!(
            sel.edgeless_selection,
            vec!["note-host-test".to_owned(), "shape-host-test".to_owned()]
        );
    }
    ui.key("escape");
    assert!(!ui.panel_shown());

    // 4. Switch back to Page mode and test CodeBlockToolbar on desktop `affine:code` hover.
    ui.shell(|shell, _, cx| {
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    ui.frame();
    hover_code(&ui);
    let code_btn_id = "page.block.code-host-test.toolbar.contrib.code_act";
    assert!(ui.has(code_btn_id));
    let (code_host_x, code_copy_x) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els[code_btn_id].bounds.x,
            els["page.block.code-host-test.copy"].bounds.x,
        )
    });
    assert!(code_host_x < code_copy_x);
    ui.click(code_btn_id);
    assert!(ui.panel_shown());
    {
        let log = fired.borrow();
        let (surface, block_id, sel) = log.last().unwrap();
        assert_eq!(*surface, HostActionSurface::CodeBlockToolbar);
        assert_eq!(block_id.as_deref(), Some("code-host-test"));
        assert!(!sel.edgeless);
        assert!(sel.edgeless_selection.is_empty());
    }
    let panel = last_panel.borrow().clone().expect("code panel handle");
    ui.app(|cx| panel.close(cx));
    ui.frame();
    assert!(!ui.panel_shown());

    // 5. ImageBlockToolbar: select the image block so `overlay.image_toolbar` mounts, verify
    // the leading host action button sits before `caption`, click it, and verify Page -> Edgeless
    // mode switch also closes `AnchoredPanel`.
    ui.view(|view, window, cx| {
        view.dispatch_overlay(
            OverlayEvent::SelectBlock("img-host-test".into()),
            window,
            cx,
        );
    });
    ui.frame();
    let img_btn_id = "overlay.image_toolbar.contrib.image_act";
    assert!(ui.has(img_btn_id));
    let (img_host_x, img_caption_x) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els[img_btn_id].bounds.x,
            els["overlay.image_toolbar.caption"].bounds.x,
        )
    });
    assert!(img_host_x < img_caption_x);
    ui.click(img_btn_id);
    assert!(ui.panel_shown());
    {
        let log = fired.borrow();
        let (surface, block_id, sel) = log.last().unwrap();
        assert_eq!(*surface, HostActionSurface::ImageBlockToolbar);
        assert_eq!(block_id.as_deref(), Some("img-host-test"));
        assert!(!sel.edgeless);
        assert!(sel.edgeless_selection.is_empty());
    }
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    assert!(!ui.panel_shown());
}

#[test]
fn host_action_style_fields_expand_labeled_toolbar_buttons_across_surfaces() {
    const INLINE_SVG: &str = ui_tokens::icons::PEN.svg;
    const PLAIN_ID: &str = "contrib.plain_btn";
    const STYLED_ID: &str = "contrib.styled_btn";

    let ui = Ui::new();
    ui.view(|view, _, cx| {
        view.edit_page(cx, |page| {
            let snap = page.read_page_snapshot()?;
            let root_id = snap.root.as_ref().expect("page root").id.clone();
            page.add_block(
                "note-style",
                BlockSpec::Note {
                    xywh: Some("[800,120,260,120]".into()),
                },
                Some(&root_id),
                None,
                90,
            )?;
            page.add_block(
                "code-style",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "let x = 1;".into(),
                    caption: String::new(),
                },
                Some("note-arch"),
                Some(0),
                100,
            )?;
            page.add_block(
                "img-style",
                BlockSpec::Image {
                    source_id: "img-style-blob".into(),
                    width: 240.0,
                    height: 140.0,
                    caption: String::new(),
                    xywh: None,
                },
                Some("note-arch"),
                Some(1),
                110,
            )?;
            Ok(())
        })
        .unwrap();
    });
    ui.frame();

    let plain = HostAction {
        id: PLAIN_ID,
        label: "Plain",
        description: "Plain icon action.",
        group: "Tools",
        icon: icons::INFORMATION.name,
        keywords: &[],
        ..HostAction::default()
    };
    let styled = HostAction {
        id: STYLED_ID,
        label: "Inspect Selection",
        description: "Styled accent label action.",
        group: "Tools",
        icon: icons::INFORMATION.name,
        keywords: &[],
        show_label: true,
        accent: true,
        icon_svg: Some(INLINE_SVG),
    };
    let make = |action: HostAction| EditorAction {
        action,
        format_toolbar: true,
        slash_menu: false,
        empty_paragraph: false,
        edgeless_selection: true,
        code_block_toolbar: true,
        image_block_toolbar: true,
        visible: None,
        run: Rc::new(|_, _| None),
    };
    ui.shell(|shell, _, cx| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(make(plain));
        slots.add_editor_action(make(styled));
        cx.notify();
    });
    ui.frame();

    // 1. FormatToolbar: styled labeled button is wider than the 24 px icon-only button.
    ui.select("p-1", 0, 5);
    let (fmt_plain_w, fmt_styled_w) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["overlay.format_toolbar.contrib.plain_btn"].bounds.width,
            els["overlay.format_toolbar.contrib.styled_btn"]
                .bounds
                .width,
        )
    });
    assert_eq!(fmt_plain_w, 24.0);
    assert!(fmt_styled_w > fmt_plain_w);

    // 2. CodeBlockToolbar: hover the code block and verify styled button is wider.
    ui.select("p-1", 0, 0);
    let code_center = ui.shell(|_, window, _| {
        let b = window.frame_snapshot().elements["page.block.code-style"].bounds;
        (b.x + b.width * 0.5, b.y + b.height * 0.5)
    });
    ui.window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(code_center.0), px(code_center.1)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
    ui.platform.run_until_parked();
    ui.platform.advance_clock(Duration::from_millis(120));
    ui.frame();
    let (code_plain_w, code_styled_w) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["page.block.code-style.toolbar.contrib.plain_btn"]
                .bounds
                .width,
            els["page.block.code-style.toolbar.contrib.styled_btn"]
                .bounds
                .width,
        )
    });
    assert!(code_styled_w > code_plain_w);

    // 3. ImageBlockToolbar: select the image block and verify widths.
    ui.view(|view, window, cx| {
        view.dispatch_overlay(OverlayEvent::SelectBlock("img-style".into()), window, cx);
    });
    ui.frame();
    let (img_plain_w, img_styled_w) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["overlay.image_toolbar.contrib.plain_btn"].bounds.width,
            els["overlay.image_toolbar.contrib.styled_btn"].bounds.width,
        )
    });
    assert_eq!(img_plain_w, 24.0);
    assert!(img_styled_w > img_plain_w);

    // 4. EdgelessSelection: switch to Edgeless, select the note, and verify widths.
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(vec!["note-style".into()], Vec::new(), cx);
    });
    ui.frame();
    let (edge_plain_w, edge_styled_w) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["chrome.edgeless_element_toolbar.contrib.plain_btn"]
                .bounds
                .width,
            els["chrome.edgeless_element_toolbar.contrib.styled_btn"]
                .bounds
                .width,
        )
    });
    assert_eq!(edge_plain_w, 24.0);
    assert!(edge_styled_w > edge_plain_w);
}
