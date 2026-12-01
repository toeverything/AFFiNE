//! Keeps the editor of an unfocused split pane free of a formatting selection.

use ui::{Context, Window};

use super::DesktopEditorHost;
use crate::{split_view::PaneId, workbench::DesktopShellView};

impl DesktopEditorHost {
    /// Releases the selection of the pane editor that lost focus to `focused`, as a browser
    /// moves its one text selection to the document that takes focus.
    pub(crate) fn sync_focused_pane(
        &mut self,
        focused: PaneId,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if let Some(previous) = self.focused_pane.replace(focused)
            && previous != focused
            && let Some(editor) = self.pane_entity(previous)
        {
            editor.update(cx, |view, cx| view.release_selection_on_blur(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use ui::{point, px};
    use ui_tokens::ThemeMode;

    use crate::editor_host::desktop_ui_tests::Desktop;
    use crate::{DesktopAppState, DocViewMode, ThemePreference};

    #[test]
    fn split_pane_focus_change_takes_the_format_toolbar_from_the_unfocused_pane() {
        use blocksuite_playground_doc::read::BlockContent;
        use playground::editor_session::{DocPoint, DocumentSelection};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        state.open_doc_in_active_pane("doc-arch");
        state.open_doc_in_split_with_mode("doc-arch".into(), DocViewMode::Page);
        let desktop = Desktop::new_sized(state, 1440, 900);
        // The first frame after a change starts a 150 ms toolbar fade. The second frame ends it.
        let settle = || {
            for _ in 0..2 {
                desktop
                    .platform
                    .advance_clock(std::time::Duration::from_millis(400));
                desktop.change(|_| {});
            }
        };
        let pane_editor = |index: usize| {
            desktop.inspect(|shell, _, _| {
                let id = shell.state.split.panes[index].id;
                shell.editor_host().pane_entity(id).unwrap()
            })
        };
        let toolbar_in_pane = |index: usize| {
            desktop.inspect(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let pane = elements[format!("desktop.pane.{index}").as_str()].bounds;
                elements
                    .get("overlay.format_toolbar")
                    .is_some_and(|toolbar| {
                        let toolbar = toolbar.bounds;
                        toolbar.x >= pane.x && toolbar.x + toolbar.width <= pane.x + pane.width
                    })
            })
        };
        for (whole_block, theme) in [false, true].into_iter().flat_map(|whole_block| {
            [ThemePreference::Light, ThemePreference::Dark].map(|theme| (whole_block, theme))
        }) {
            desktop.change(|state| {
                state.set_theme_preference(theme);
                state.split.focus_pane(0);
            });
            let editor = pane_editor(0);
            desktop.inspect(|_, window, cx| {
                editor.update(cx, |view, cx| {
                    let block = view
                        .page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .walk()
                        .find(|block| {
                            matches!(&block.content,
                            BlockContent::Paragraph { text, .. } if text.plain.len() >= 8)
                        })
                        .unwrap()
                        .id
                        .clone();
                    if whole_block {
                        view.reveal_linked_blocks(vec![block], cx);
                    } else {
                        view.select_document_range(
                            DocumentSelection {
                                anchor: DocPoint::new(&block, 2),
                                focus: DocPoint::new(&block, 8),
                            },
                            window,
                            cx,
                        );
                    }
                });
            });
            settle();
            let scroll = desktop.inspect(|_, _, cx| editor.read(cx).scroll_offset());
            assert!(
                toolbar_in_pane(0),
                "block {whole_block}: pane 0 shows the toolbar"
            );
            let mode = if whole_block { "block" } else { "text" };
            let theme_name = if theme == ThemePreference::Dark {
                "dark"
            } else {
                "light"
            };
            desktop.evidence(&format!("split-focus-{mode}-pane-a-{theme_name}.png"));

            let target = desktop.inspect(|_, window, _| {
                let pane = window.frame_snapshot().elements["desktop.pane.1"].bounds;
                point(
                    px(pane.x + pane.width / 2.0),
                    px(pane.y + pane.height * 0.6),
                )
            });
            desktop.window.simulate_click(target);
            settle();
            desktop.evidence(&format!("split-focus-{mode}-pane-b-{theme_name}.png"));
            desktop.inspect(|shell, _, cx| {
                assert_eq!(shell.state.split.active_pane, 1);
                let view = editor.read(cx);
                assert!(view.block_selection().is_empty(), "block {whole_block}");
                assert!(
                    view.document_selection().is_none_or(|s| s.empty()),
                    "block {whole_block}"
                );
                assert_eq!(view.scroll_offset(), scroll, "block {whole_block}");
            });
            assert!(
                !toolbar_in_pane(0),
                "block {whole_block}: pane 0 drops the toolbar"
            );
        }
    }
}
