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
        let previous = self.focused_pane.replace(focused);
        if previous == Some(focused) {
            return;
        }
        if let Some(previous) = previous
            && let Some(editor) = self.pane_entity(previous)
        {
            editor.update(cx, |view, cx| {
                view.set_embedded_awareness_active(false, cx);
                view.release_selection_on_blur(window, cx);
                view.abort_edgeless_region_tool(None, Some(window), cx);
            });
        }
        if let Some(editor) = self.pane_entity(focused) {
            editor.update(cx, |view, cx| view.set_embedded_awareness_active(true, cx));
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

    mod memory_peer {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../client/tests/support/document_peer.rs"
        ));
    }

    #[test]
    fn split_pane_focus_clears_remote_caret_and_renews_only_the_active_caret() {
        use std::{
            sync::{Arc, Mutex},
            time::Duration,
        };

        use affine_client::{HostKind, MemoryHostBridge, WorkspaceSession};
        use affine_store::{PeerSyncEvent, PeerSyncState};
        use blocksuite_playground_doc::{
            awareness::{AWARENESS_RENEW_INTERVAL_MS, RoomAwareness},
            read::BlockContent,
        };
        use playground::editor_session::{DocPoint, DocumentSelection};

        use crate::doc_store::SessionWriter;

        const ORIGIN: &str = "https://example.com";
        const DOC: &str = "doc-arch";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        state.open_doc_in_active_pane(DOC);
        state.open_doc_in_split_with_mode(DOC.into(), DocViewMode::Page);
        state.split.focus_pane(0);
        let space = state.store.active_workspace().id.clone();
        let mut session = WorkspaceSession::new(
            &space,
            "test",
            41,
            HostKind::Native,
            "awareness-server",
            ORIGIN,
            1000,
        )
        .unwrap();
        let peer = memory_peer::MemoryDocumentPeer::default();
        session.bind_document_peer(Box::new(peer.clone())).unwrap();
        let address = session.doc_address(DOC).unwrap();
        let session = Arc::new(Mutex::new(session));
        state.store.set_replica_wake(Default::default());
        state.store.bind_writer(
            SessionWriter::new(space, session.clone(), Default::default(), 1000)
                .with_awareness_name("Lin".into()),
        );
        let desktop = Desktop::new_sized(state, 1440, 900);
        let set_caret = |pane: usize, offset| {
            desktop.inspect(|shell, window, cx| {
                let id = shell.state.split.panes[pane].id;
                let editor = shell.editor_host().pane_entity(id).unwrap();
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
                    let point = DocPoint::new(&block, offset);
                    view.select_document_range(
                        DocumentSelection {
                            anchor: point.clone(),
                            focus: point,
                        },
                        window,
                        cx,
                    );
                });
            });
            desktop.platform.advance_clock(Duration::from_millis(60));
            desktop.frame();
        };
        let mut transport = MemoryHostBridge::new(HostKind::Native, "awareness");
        let mut observer = RoomAwareness::new(92).unwrap();
        let mut sync = |now: u64| {
            session
                .lock()
                .unwrap()
                .on_tick(&mut transport, ORIGIN, now as i64)
                .unwrap();
            let updates = peer.take_awareness();
            for update in &updates {
                observer.apply_update(update, now).unwrap();
            }
            let carets = observer
                .remote_payloads()
                .flat_map(|(_, payload)| payload.page_selections(DOC))
                .map(|selection| selection["from"]["index"].as_u64().unwrap())
                .collect::<Vec<_>>();
            (updates.len(), carets)
        };

        peer.set_state(PeerSyncState::Ready);
        peer.set_event(PeerSyncEvent::Subscribed {
            addresses: vec![address],
        });
        set_caret(0, 1);
        assert_eq!(sync(1000).1, [1]);
        desktop.change(|state| {
            state.split.focus_pane(1);
        });
        assert!(sync(1001).1.is_empty());
        desktop.inspect(|shell, _, cx| {
            let id = shell.state.split.panes[0].id;
            let editor = shell.editor_host().pane_entity(id).unwrap();
            assert_eq!(
                editor.read(cx).document_selection().unwrap().focus.offset(),
                1
            );
        });
        set_caret(1, 3);
        assert_eq!(sync(1061).1, [3]);
        let (updates, carets) = sync(1061 + AWARENESS_RENEW_INTERVAL_MS);
        assert!(updates > 0, "the peer received a renewal");
        assert_eq!(carets, [3]);
    }

    #[test]
    fn split_panes_of_one_document_key_their_snapshots_apart_and_a_bare_local_id_is_ambiguous() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        state.open_doc_in_active_pane("doc-arch");
        state.open_doc_in_split_with_mode("doc-arch".into(), DocViewMode::Page);
        let desktop = Desktop::new_sized(state, 1440, 900);
        desktop.inspect(|_, window, _| {
            let frame = window.frame_snapshot();
            assert!(
                frame.repeated_ids().is_empty(),
                "{:?}",
                frame.repeated_ids()
            );
            let [left, right] = ["pane.0/page.title_block", "pane.1/page.title_block"]
                .map(|key| frame.resolve(key).unwrap_or_else(|error| panic!("{error}")));
            assert_eq!(
                (left.local_id(), right.local_id()),
                ("page.title_block", "page.title_block")
            );
            assert!(left.bounds.right() <= right.bounds.x, "{left:?} {right:?}");
            assert_eq!(
                frame.resolve("page.title_block").map(|el| el.id.clone()),
                Err(ui::harness::ResolveError::AmbiguousTarget {
                    target: "page.title_block".into(),
                    candidates: vec![left.id.clone(), right.id.clone()],
                })
            );
        });
    }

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
