//! Typing in the pane editor of a mounted shell.

use super::*;

#[test]
fn shell_keystroke_replaces_the_block_body_in_the_previous_page_layout() {
    let ui = Ui::new();
    ui.platform.advance_clock(Duration::from_millis(600));
    ui.select("p-1", 0, 0);
    let layout = || ui.view(|view, _, _| view.flow_layout().unwrap());
    let doc_rev = || ui.view(|view, _, _| view.doc_revision());
    let first = layout();
    let (buffer, blocks) = (first.blocks.as_ptr(), first.blocks.len());
    drop(first);
    let initial_text = ui.text("p-1");
    let mut expected_rev = doc_rev();
    let mut typed = String::new();
    for key in ["x", "y", "z"] {
        ui.view(|view, window, cx| view.replace_text_in_range(None, key, window, cx));
        ui.frame();
        expected_rev += 1;
        typed.push_str(key);
        let expected_text = format!("{typed}{initial_text}");
        let layout = layout();
        // The shell keeps no other reference to the page layout and does not echo the edit
        // back through `edit_document`, so `doc_revision` rises by one and the edit replaces
        // only the typed block in place.
        assert_eq!(doc_rev(), expected_rev, "{typed}");
        assert_eq!(layout.blocks.as_ptr(), buffer, "{typed}");
        assert_eq!(
            (layout.stats.laid_out, layout.stats.reused),
            (1, blocks - 1),
            "{typed}"
        );
        let shown = &layout.block("p-1").unwrap().body.plain;
        assert_eq!(shown, &expected_text, "{typed}");
        assert_eq!(ui.text("p-1"), expected_text, "{typed}");
    }

    // Deleting introduces a Yjs DeleteSet. Neither the deletion nor subsequent typing may
    // echo back into the originating editor.
    ui.key("backspace");
    expected_rev += 1;
    typed.pop();
    let expected_text = format!("{typed}{initial_text}");
    let after_backspace = layout();
    assert_eq!(doc_rev(), expected_rev, "backspace");
    assert_eq!(after_backspace.blocks.as_ptr(), buffer, "backspace");
    assert_eq!(
        (after_backspace.stats.laid_out, after_backspace.stats.reused),
        (1, blocks - 1),
        "backspace"
    );
    assert_eq!(
        after_backspace.block("p-1").unwrap().body.plain,
        expected_text,
        "backspace"
    );
    assert_eq!(ui.text("p-1"), expected_text, "backspace");
    drop(after_backspace);

    ui.view(|view, window, cx| view.replace_text_in_range(None, "a", window, cx));
    ui.frame();
    expected_rev += 1;
    typed.push('a');
    let expected_text = format!("{typed}{initial_text}");
    let after_retype = layout();
    assert_eq!(doc_rev(), expected_rev, "{typed}");
    assert_eq!(after_retype.blocks.as_ptr(), buffer, "{typed}");
    assert_eq!(
        (after_retype.stats.laid_out, after_retype.stats.reused),
        (1, blocks - 1),
        "{typed}"
    );
    assert_eq!(
        after_retype.block("p-1").unwrap().body.plain,
        expected_text,
        "{typed}"
    );
    assert_eq!(ui.text("p-1"), expected_text, "{typed}");
}

#[test]
fn split_pane_keystroke_syncs_peer_without_echoing_source() {
    let ui = Ui::new();
    ui.platform.advance_clock(Duration::from_millis(600));
    ui.shell(|shell, _, cx| {
        shell
            .state
            .open_doc_in_split_with_mode(DOC.to_string(), crate::DocViewMode::Page);
        shell.state.split.focus_pane(0);
        cx.notify();
    });
    ui.frame();
    let (pane_a, pane_b) =
        ui.shell(|shell, _, _| (shell.state.split.panes[0].id, shell.state.split.panes[1].id));
    let editor_a = ui.shell(|shell, _, _| shell.editor_host().pane_entity(pane_a).unwrap());
    let editor_b = ui.shell(|shell, _, _| shell.editor_host().pane_entity(pane_b).unwrap());

    // Use a short single-line block so split-pane width never wraps its height on a keystroke.
    const SPLIT_BLOCK: &str = "h1-1";
    ui.shell(|_, window, cx| {
        editor_a.update(cx, |view, cx| {
            let selection = ActiveSelection {
                block_id: SPLIT_BLOCK.into(),
                start_utf16: 0,
                end_utf16: 0,
            };
            view.dispatch_overlay(OverlayEvent::SetSelection(Some(selection)), window, cx);
        });
    });
    ui.frame();

    let layout_a = || ui.app(|cx| editor_a.read(cx).flow_layout().unwrap());
    let rev_a = || ui.app(|cx| editor_a.read(cx).doc_revision());
    let text_b = || {
        ui.app(|cx| {
            editor_b
                .read(cx)
                .document()
                .workspace
                .page(DOC)
                .unwrap()
                .read_editable_text(SPLIT_BLOCK)
                .unwrap()
                .0
                .plain
        })
    };

    let first = layout_a();
    let (buffer, blocks) = (first.blocks.as_ptr(), first.blocks.len());
    drop(first);
    let initial_text = text_b();
    let mut expected_rev = rev_a();
    let mut typed = String::new();

    for step in [Some("x"), None, Some("y")] {
        match step {
            Some(ch) => {
                ui.shell(|_, window, cx| {
                    editor_a.update(cx, |view, cx| {
                        view.replace_text_in_range(None, ch, window, cx)
                    });
                });
                ui.frame();
                typed.push_str(ch);
            }
            None => {
                ui.shell(|_, window, cx| {
                    editor_a.update(cx, |view, cx| {
                        view.replace_text_in_range(Some(0..1), "", window, cx)
                    });
                });
                ui.frame();
                typed.pop();
            }
        }
        expected_rev += 1;
        let expected_text = format!("{typed}{initial_text}");
        let layout = layout_a();
        assert_eq!(rev_a(), expected_rev, "{typed}");
        assert_eq!(layout.blocks.as_ptr(), buffer, "{typed}");
        assert_eq!(
            (layout.stats.laid_out, layout.stats.reused),
            (1, blocks - 1),
            "{typed}"
        );
        assert_eq!(text_b(), expected_text, "peer sync {typed}");
    }
}
