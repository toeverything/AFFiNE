use std::cell::Cell;

use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{KeyDownEvent, Keystroke, PlatformInput, PlatformWindow};

use super::sidebar_retention_tests::{Harness, assert_pixels_eq, seed_multi_heading_state};
use crate::DocViewMode;

mod frames;
mod sidebar;

thread_local! {
    static RENDERS: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn record_render() {
    RENDERS.set(RENDERS.get() + 1);
}

pub(crate) fn shell_render_count() -> usize {
    RENDERS.get()
}

fn type_key(harness: &Harness, character: &str) {
    let input = (character.chars().count() == 1).then_some(character);
    let dispatched = harness
        .window
        .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke {
                key: character.into(),
                key_char: input.map(str::to_owned),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }));
    if dispatched.propagate
        && let Some(input) = input
    {
        let mut window = harness.window.clone();
        let mut handler = window.take_input_handler().expect("editor text input");
        handler.replace_text_in_range(None, input);
        window.set_input_handler(handler);
    }
    harness.frame();
}

#[test]
fn shell_splice_rebuilds_the_editor_for_scroll_pan_zoom_hover_and_body_text() {
    let (state, doc_id, _, _) = seed_multi_heading_state();
    let body = "ret-body-0-1";
    let h = Harness::new(true, state);
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let start = RENDERS.get();
    let scroll = |h: &Harness| {
        h.shell(|shell, _, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            editor.read(cx).scroll_offset()
        })
    };
    let before = scroll(&h);
    h.wheel(center, 0.0, -48.0, false);
    assert_ne!(scroll(&h), before, "Page scroll offset");
    let scroll_renders = RENDERS.get() - start;

    h.hover(h.bounds("page.block.ret-body-0-1").center());
    h.settle();
    let first_handle = h.bounds("overlay.drag_handle");
    let start = RENDERS.get();
    h.hover(h.bounds("page.block.ret-body-0-2").center());
    let hover_renders = RENDERS.get() - start;
    assert_ne!(h.bounds("overlay.drag_handle"), first_handle, "hover grip");

    select(&h, body);
    type_key(&h, "z");
    let before = h.block_text(&doc_id, body);
    let start = RENDERS.get();
    type_key(&h, "a");
    assert_eq!(
        h.block_text(&doc_id, body),
        format!("za{}", before.strip_prefix('z').unwrap())
    );
    let typing_renders = RENDERS.get() - start;

    h.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    h.settle();
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let before = h.edgeless_viewport_bounds().unwrap();
    let start = RENDERS.get();
    h.wheel(center, 12.0, 16.0, false);
    let panned = h.edgeless_viewport_bounds().unwrap();
    assert_ne!(panned[..2], before[..2], "Edgeless pan");
    let pan_renders = RENDERS.get() - start;
    let start = RENDERS.get();
    h.wheel(center, 0.0, 8.0, true);
    let zoomed = h.edgeless_viewport_bounds().unwrap();
    assert_ne!(zoomed[2..], panned[2..], "Edgeless zoom");
    let zoom_renders = RENDERS.get() - start;
    assert_eq!(
        [
            scroll_renders,
            hover_renders,
            typing_renders,
            pan_renders,
            zoom_renders
        ],
        [0; 5],
        "shell renders for scroll, hover, body text, pan, and zoom",
    );
}

fn edit(
    h: &Harness,
    f: impl FnOnce(
        &mut playground::PlaygroundView,
        &mut ui::Window,
        &mut ui::Context<playground::PlaygroundView>,
    ),
) {
    h.shell(|shell, window, cx| {
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        editor.update(cx, |editor, cx| f(editor, window, cx));
    });
}

fn select(h: &Harness, block: &str) {
    edit(h, |editor, window, cx| {
        editor.select_document_range(
            DocumentSelection::caret(DocPoint::new(block, 0)),
            window,
            cx,
        );
    });
    h.settle();
}

#[test]
fn shell_splice_keeps_the_shell_when_the_outline_rail_changes_heading() {
    let (mut state, doc, body, _) = seed_multi_heading_state();
    state.inspector_tab = None;
    let pane = state.split.active().id;
    let h = Harness::new(true, state);
    let center = h.editor_center();
    h.hover(center);
    h.settle();
    let tick = format!("desktop.outline.rail.tick.{pane}");
    let first_tick = h.bounds(&tick);
    let heading = || {
        h.shell(|shell, _, cx| {
            shell
                .editor_host()
                .active_outline_heading(pane, &doc, cx)
                .map(str::to_owned)
        })
    };
    let initial_heading = heading();
    let start = RENDERS.get();
    let mut current_heading = initial_heading.clone();
    for _ in 0..30 {
        h.wheel(center, 0.0, -40.0, false);
        current_heading = heading();
        if current_heading != initial_heading {
            break;
        }
    }
    assert_ne!(current_heading, initial_heading, "editor crosses a heading");
    assert_ne!(
        h.bounds(&tick),
        first_tick,
        "Outline Rail follows {current_heading:?}"
    );
    assert_eq!(RENDERS.get(), start, "scroll crossed an outline heading");

    select(&h, &body);
    type_key(&h, "z");
    let before = h.block_text(&doc, &body);
    let start = RENDERS.get();
    type_key(&h, "a");
    assert_ne!(h.block_text(&doc, &body), before);
    assert_eq!(RENDERS.get(), start, "body edit with the Outline Rail");
}

#[test]
fn shell_splice_saves_body_and_same_turn_store_edits_through_the_local_scheduler() {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::read::BlockContent;
    use ui_tokens::ThemeMode;

    use super::{DesktopShellView, LocalDocStore, StoredWorkspaces};
    use crate::DesktopAppState;

    #[derive(Default)]
    struct Store(RefCell<StoredWorkspaces>);

    impl LocalDocStore for Store {
        fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
            self.0
                .borrow_mut()
                .entry(workspace.into())
                .or_default()
                .entry(doc.into())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, _: &str, _: &str) {}

        fn set_route(&self, _: &str, _: Option<&str>) {}
    }

    const NOW: i64 = 1_765_100_000_000;
    const TODAY: &str = "2025-12-07";
    let (mut state, sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::default(), ThemeMode::Light, TODAY, NOW)
            .unwrap();
    let doc = "doc-arch";
    state.open_doc_in_active_pane(doc);
    let block = "p-1";
    let workspace = state.store.active_workspace().id.clone();
    let h = Harness::new(true, state);
    let backend = Rc::new(Store::default());
    let _workspaces =
        h.shell(|shell, _, cx| shell.bind_local_workspaces(sessions, backend.clone(), NOW, cx));
    h.settle();
    select(&h, block);
    type_key(&h, "z");

    let before = h.block_text(doc, block);
    let start = RENDERS.get();
    for text in ["a", "b", "c"] {
        type_key(&h, text);
    }
    assert_eq!(RENDERS.get(), start, "shell renders for body edits");
    let expected = format!("zabc{}", before.strip_prefix('z').unwrap());
    assert_eq!(h.block_text(doc, block), expected);

    let external_block = h.shell(|shell, window, cx| {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

        let note = shell.state.store.get_doc(doc).unwrap().note_id.clone();
        let editor = shell
            .editor_host()
            .pane_entity(shell.state.split.active().id)
            .unwrap();
        editor.update(cx, |editor, cx| {
            editor.edit_document(cx, |document| {
                document
                    .workspace
                    .page_mut(doc)
                    .unwrap()
                    .add_block(
                        "same-turn-local",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Local text".into(),
                        },
                        Some(&note),
                        None,
                        NOW as u64 + 1,
                    )
                    .unwrap();
            });
        });
        let external = shell
            .state
            .store
            .append_paragraph(doc, "Store text", NOW + 2)
            .unwrap();
        let _ = ui::Render::render(shell, window, cx);
        assert!(
            shell
                .state
                .store
                .get_doc(doc)
                .unwrap()
                .snapshot()
                .block("same-turn-local")
                .is_some()
        );
        external
    });

    h.platform
        .advance_clock(DesktopShellView::LOCAL_SAVE_INTERVAL);
    h.frame();
    let (reopened, _) =
        DesktopAppState::open_local(&backend.0.borrow(), ThemeMode::Light, TODAY, NOW).unwrap();
    assert_eq!(reopened.store.active_workspace().id, workspace);
    let entry = reopened.store.get_doc(doc).unwrap();
    for (block_id, expected_text) in [
        (block, expected.as_str()),
        ("same-turn-local", "Local text"),
        (external_block.as_str(), "Store text"),
    ] {
        assert!(
            matches!(
                &entry.snapshot().block(block_id).unwrap().content,
                BlockContent::Paragraph { text, .. } if text.plain == expected_text
            ),
            "{block_id}"
        );
    }
}
