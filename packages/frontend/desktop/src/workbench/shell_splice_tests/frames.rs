//! Retained shell frames against frames that render the whole shell again.

use ui::PlatformWindow as _;

use super::{Harness, RENDERS, edit, seed_multi_heading_state, select, type_key};
use crate::DocViewMode;

fn render_script(retain: bool) -> Vec<(&'static str, String, Vec<u8>)> {
    use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDbTableName};

    let (mut state, doc, _, heading) = seed_multi_heading_state();
    let property = "splice-label";
    state
        .store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &DocCustomPropertyInfoRow {
                id: property.into(),
                name: Some("Splice label".into()),
                property_type: "text".into(),
                show: None,
                index: Some("a9".into()),
                icon: None,
                additional_data: None,
                is_deleted: Some(false),
            },
        )
        .unwrap();
    let h = Harness::new(retain, state);
    h.shell(|_, window, _| window.set_view_retention(retain));
    h.settle();
    let mut frames = Vec::new();
    let mut frame = |name| {
        let start = RENDERS.get();
        if !retain {
            h.shell(|_, _, cx| cx.notify());
        }
        h.frame();
        if !retain {
            assert!(RENDERS.get() > start, "unretained shell at {name}");
        }
        let (snapshot, rgba) = h.capture();
        frames.push((name, snapshot, rgba));
    };
    frame("initial");

    let center = h.editor_center();
    h.hover(center);
    h.wheel(center, 0.0, -48.0, false);
    frame("page scroll");

    select(&h, "ret-body-0-1");
    type_key(&h, "a");
    frame("body edit");

    select(&h, &heading);
    let before = h.block_text(&doc, &heading);
    let start = RENDERS.get();
    type_key(&h, "b");
    assert_ne!(h.block_text(&doc, &heading), before);
    assert!(RENDERS.get() > start, "heading edit updates the shell");
    frame("heading edit");

    let (root_id, title) = h.shell(|shell, _, _| {
        let entry = shell.state.store.get_doc(&doc).unwrap();
        (
            entry.snapshot().root.as_ref().unwrap().id.clone(),
            entry.meta.title.clone(),
        )
    });
    select(&h, &root_id);
    let start = RENDERS.get();
    type_key(&h, "a");
    h.shell(|shell, _, _| {
        assert_ne!(shell.state.store.get_doc(&doc).unwrap().meta.title, title);
    });
    assert!(RENDERS.get() > start, "title edit updates the shell");
    frame("title edit");

    h.shell(|shell, _, cx| {
        assert!(
            shell
                .state
                .store
                .set_custom_property_value(&doc, property, "Updated value")
        );
        cx.notify();
    });
    frame("custom property");

    h.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, &doc));
        shell.state.set_full_width_layout(true);
        cx.notify();
    });
    frame("lock and full width");
    h.shell(|shell, _, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        assert!(editor.read(cx).page_readonly());
        assert!(editor.read(cx).is_current_page_full_width());
    });

    h.shell(|shell, _, cx| {
        shell.state.sidebar.set_width(300.0);
        cx.notify();
    });
    h.window
        .clone()
        .resize(ui::size(ui::px(1400.0), ui::px(850.0)));
    frame("window and sidebar resize");
    let pane = h.bounds("desktop.pane.0");
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        let (origin, size) = editor.read(cx).canvas_rect(window);
        assert_eq!(origin.x, pane.origin.x);
        assert_eq!(size.width, pane.size.width);
        assert_eq!(origin.y + size.height, pane.bottom());
    });

    h.shell(|shell, window, cx| {
        shell.open_settings(window, cx);
    });
    frame("settings modal shades editor");
    h.shell(|shell, _, cx| {
        shell.state.modal = None;
        cx.notify();
    });
    frame("settings closed");

    h.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(!shell.toggle_pane_lock(pane.id, pane.active_tab().id, &doc));
        shell
            .state
            .open_doc_in_split_with_mode(doc.clone(), DocViewMode::Page);
        cx.notify();
    });
    frame("split open");
    select(&h, "ret-body-0-1");
    type_key(&h, "c");
    h.shell(|shell, _, cx| {
        let editors = shell
            .state
            .split
            .panes
            .iter()
            .map(|pane| shell.editor_host().pane_entity(pane.id).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(editors.len(), 2);
        assert_eq!(
            editors[0].read(cx).page_snapshot(),
            editors[1].read(cx).page_snapshot()
        );
    });
    frame("same document sync");

    h.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane("doc-board");
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    frame("switch to Edgeless");
    edit(&h, |editor, _, cx| {
        crate::editor_host::tests::add_presentation_frames(editor, cx)
    });
    h.settle();
    let center = h.editor_center();
    h.wheel(center, 12.0, 16.0, false);
    frame("Edgeless pan");
    h.wheel(center, 0.0, 8.0, true);
    frame("Edgeless zoom");

    // Match the viewport so this presentation draws glyphs at unit scale.
    edit(&h, |editor, _, cx| {
        editor.edit_document(cx, |doc| {
            doc.workspace
                .page_mut("doc-board")
                .unwrap()
                .set_block_xywh("frame-intro", [0.0, 0.0, 1400.0, 850.0], 5_001)
                .unwrap();
        });
    });
    h.settle();
    let has_frame = h.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .contains_key("chrome.edgeless_toolbar.frame")
    });
    if has_frame {
        h.window
            .simulate_click(h.bounds("chrome.edgeless_toolbar.frame").center());
        h.settle();
        h.window.simulate_click(
            h.bounds("chrome.edgeless_toolbar.frame_menu.present")
                .center(),
        );
    } else {
        h.window
            .simulate_click(h.bounds("chrome.edgeless_toolbar.quick_more").center());
        h.settle();
        h.window.simulate_click(
            h.bounds("chrome.edgeless_toolbar.quick_more_menu.present")
                .center(),
        );
    }
    h.settle();
    frame("presentation stage");
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        assert_eq!(editor.read(cx).edgeless_camera().zoom, 1.0);
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
    });
    type_key(&h, "escape");
    frame("leave presentation");
    h.shell(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("desktop.sidebar")
        );
    });

    use blocksuite_editor::edgeless::{EdgelessElementAction, ElementSubMenu};
    edit(&h, |editor, _, cx| {
        editor.edgeless_set_selection(["shape-overview".into()], cx);
        editor.apply_edgeless_element_action(
            EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
            cx,
        );
    });
    h.settle();
    h.window.simulate_click(
        h.bounds("chrome.edgeless_element_toolbar.more.copy_as_image")
            .center(),
    );
    h.settle();
    frame("return from capture");
    let clipboard = h.shell(|_, _, cx| cx.read_from_clipboard().expect("capture clipboard"));
    let [ui::ClipboardEntry::Image(img)] = clipboard.entries.as_slice() else {
        panic!("expected an image");
    };
    let rgba = image::load_from_memory(&img.bytes).unwrap().into_rgba8();

    h.shell(|shell, _, cx| {
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    frame("return to Page");
    h.shell(|shell, _, cx| {
        shell.show_split_folder_warning(cx);
    });
    frame("notification card");
    frames.push((
        "clipboard image",
        format!("{:?}", rgba.dimensions()),
        rgba.into_raw(),
    ));
    frames
}

#[test]
fn shell_splice_snapshot_pixels_and_clipboard_match_unretained_frames() {
    let retained = render_script(true);
    let unretained = render_script(false);
    assert_eq!(retained.len(), unretained.len());
    for ((step, actual, rgba), (expected_step, expected, rgba_expected)) in
        retained.into_iter().zip(unretained)
    {
        assert_eq!(step, expected_step);
        assert!(actual == expected, "different frame snapshot at {step}");
        if rgba != rgba_expected {
            let first_byte = rgba.iter().zip(&rgba_expected).position(|(a, b)| a != b);
            let changed_pixels = rgba
                .chunks_exact(4)
                .zip(rgba_expected.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            panic!(
                "different RGBA pixels at {step}: {changed_pixels} pixels, first changed byte {first_byte:?}"
            );
        }
    }
}
