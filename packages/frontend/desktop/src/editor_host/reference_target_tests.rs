#![cfg(not(target_family = "wasm"))]
//! Reference targets that are not ready to edit. The sync can still fetch a cloud document.
//! A document can be in the trash, or the workspace can hold no such document. Every open
//! path routes to them, as `0.27.5` `DetailPageWrapper` and `DocPeekPreview` do.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_store::directory::DocMode;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::overlays::{OpenDocRequest, ReferenceOpenMode};
use ui::{HeadlessPlatform, Modifiers, WindowHandle};
use ui_tokens::ThemeMode;

use super::tests::open_test_shell;
use crate::{
    DesktopAppState, DesktopShellView, StoredWorkspaces, WorkspaceKind,
    doc_store::{LiveDocEntry, PendingUpdates, SessionWriter},
};

const TODAY: &str = "2026-12-04";
const NOW: i64 = 1_764_800_000_000;
const BLOCK: &str = "p-remote";

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: ui::HeadlessWindow,
}

impl Shell {
    fn open(state: DesktopAppState) -> Self {
        let (platform, app, handle, window) = open_test_shell(state, 1440, 900);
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
        let result = self.app.update(|cx| self.handle.update(cx, f).unwrap());
        self.frame();
        result
    }

    fn has(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn click(&self, id: &str) {
        let position = self.update(|_, window, _| {
            let bounds = window.frame_snapshot().elements[id].bounds;
            ui::point(
                ui::px(bounds.x + bounds.width / 2.0),
                ui::px(bounds.y + bounds.height / 2.0),
            )
        });
        self.window.simulate_click(position);
        self.frame();
    }
}

/// A cloud workspace whose root lists `count` documents that its replica holds no data of yet.
/// Returns the shell state and the ID and the update that the sync delivers later of each.
fn cloud_workspace_with_unfetched_docs(count: usize) -> (DesktopAppState, Vec<(String, Vec<u8>)>) {
    let (mut state, mut sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, NOW)
            .unwrap();
    let workspace = state.store.active_workspace().id.clone();
    let mut docs = Vec::new();
    for index in 0..count {
        let id = state
            .store
            .create_doc(&format!("Remote {index}"), DocMode::Page, None, NOW);
        let entry = state.store.docs.get_mut(&id).unwrap();
        let note = entry.note_id.clone();
        let session = entry.try_session_mut().unwrap();
        let body = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Remote body".into(),
        };
        session
            .add_block(BLOCK, body, Some(&note), None, NOW.unsigned_abs())
            .unwrap();
        let update = session.encode_update_v1().unwrap();
        let meta = entry.meta.clone();
        state
            .store
            .docs
            .insert(id.clone(), LiveDocEntry::unloaded(meta, 1));
        docs.push((id, update));
    }
    state.store.touch_meta();
    let index = sessions
        .iter()
        .position(|(ws, _)| ws == &workspace)
        .unwrap();
    let (_, mut session) = sessions.swap_remove(index);
    let _ = session.drain_persist_updates();
    state.store.bind_writer(SessionWriter::new(
        &workspace,
        Arc::new(Mutex::new(session)),
        PendingUpdates::default(),
        NOW,
    ));
    state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
    state.sidebar.open = false;
    (state, docs)
}

fn cloud_workspace_with_unfetched_doc() -> (DesktopAppState, String, Vec<u8>) {
    let (state, mut docs) = cloud_workspace_with_unfetched_docs(1);
    let (id, update) = docs.remove(0);
    (state, id, update)
}

fn request(doc_id: &str, open_mode: ReferenceOpenMode) -> OpenDocRequest {
    OpenDocRequest {
        doc_id: doc_id.to_owned(),
        mode: None,
        block_ids: vec![BLOCK.to_owned()],
        element_ids: Vec::new(),
        open_mode,
    }
}

#[test]
fn reference_to_an_unfetched_cloud_doc_routes_shows_loading_and_reveals_its_block_after_sync() {
    for open_mode in [
        ReferenceOpenMode::ActiveView,
        ReferenceOpenMode::NewTab,
        ReferenceOpenMode::SplitView,
        ReferenceOpenMode::CenterPeek,
    ] {
        let (state, remote, update) = cloud_workspace_with_unfetched_doc();
        let ui = Shell::open(state);
        let peek = open_mode == ReferenceOpenMode::CenterPeek;
        ui.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            shell.open_editor_reference_request(Some(pane), request(&remote, open_mode), true, cx);
        });
        ui.update(|shell, _, _| {
            let shown = if peek {
                shell.state.peek_view.doc_id.as_deref()
            } else {
                shell.state.split.active().active_route().doc_id()
            };
            assert_eq!(shown, Some(remote.as_str()), "{open_mode:?}");
            assert!(
                shell.state.visible_doc_ids().contains(&remote),
                "{open_mode:?}"
            );
            let entry = shell.state.store.get_doc(&remote).unwrap();
            assert!(entry.is_loading(), "{open_mode:?}");
            let host = shell.editor_host();
            let editor = if peek {
                host.peek_entity()
            } else {
                host.rendered_pane_entity(shell.state.split.active().id)
            };
            assert!(editor.is_none(), "{open_mode:?}");
        });
        // The loading state stays for frames until the sync delivers the document.
        ui.frame();
        ui.update(|shell, _, cx| {
            assert_eq!(
                shell.state.store.hydrate_doc(&remote, Some(update)),
                Ok(true)
            );
            cx.notify();
        });
        ui.update(|shell, _, cx| {
            let host = shell.editor_host();
            let editor = if peek {
                host.peek_entity()
            } else {
                host.rendered_pane_entity(shell.state.split.active().id)
            }
            .expect("editor after the sync");
            assert_eq!(editor.read(cx).block_selection(), [BLOCK], "{open_mode:?}");
        });
    }
}

#[test]
fn doc_links_cell_links_and_block_links_open_an_unfetched_cloud_doc_in_the_app() {
    type Open = fn(&mut DesktopShellView, &str, &mut ui::Context<DesktopShellView>);
    let cases: [(&str, Open); 3] = [
        ("doc block", |shell, id, cx| {
            shell.open_doc_block(id, BLOCK, Modifiers::default(), cx);
        }),
        ("cell link", |shell, id, cx| {
            let workspace = shell.state.store.active_workspace().id.clone();
            let origin = playground::default_block_link_origin();
            shell.open_cell_link(&format!("{origin}/workspace/{workspace}/{id}"), cx);
        }),
        ("block link", |shell, id, cx| {
            let workspace = shell.state.store.active_workspace().id.clone();
            let origin = playground::default_block_link_origin();
            let url = format!("{origin}/workspace/{workspace}/{id}?mode=page&blockIds={BLOCK}");
            shell.open_cell_link(&url, cx);
        }),
    ];
    for (name, open) in cases {
        let (state, remote, update) = cloud_workspace_with_unfetched_doc();
        let ui = Shell::open(state);
        ui.update(|shell, _, cx| open(shell, &remote, cx));
        ui.update(|shell, _, cx| {
            let route = shell.state.split.active().active_route().doc_id();
            assert_eq!(route, Some(remote.as_str()), "{name}");
            assert!(
                shell.state.store.get_doc(&remote).unwrap().is_loading(),
                "{name}"
            );
            assert_eq!(
                shell.state.store.hydrate_doc(&remote, Some(update)),
                Ok(true)
            );
            cx.notify();
        });
        ui.update(|shell, _, _| {
            let pane = shell.state.split.active().id;
            assert!(
                shell.editor_host().rendered_pane_entity(pane).is_some(),
                "{name}"
            );
        });
    }
}

#[test]
fn reference_to_a_trashed_doc_opens_its_read_only_preview_in_a_pane_and_the_peek() {
    const TARGET: &str = "doc-sync";
    for open_mode in [ReferenceOpenMode::ActiveView, ReferenceOpenMode::CenterPeek] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.sidebar.open = false;
        assert!(state.trash_doc(TARGET));
        let ui = Shell::open(state);
        let peek = open_mode == ReferenceOpenMode::CenterPeek;
        ui.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            shell.open_editor_reference_request(Some(pane), request(TARGET, open_mode), true, cx);
        });
        ui.update(|shell, _, cx| {
            let host = shell.editor_host();
            let editor = if peek {
                assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(TARGET));
                host.peek_entity()
            } else {
                let pane = shell.state.split.active();
                assert_eq!(pane.active_route().doc_id(), Some(TARGET));
                host.rendered_pane_entity(pane.id)
            }
            .expect("read-only preview");
            assert!(editor.read(cx).page_readonly(), "{open_mode:?}");
        });
        assert_eq!(ui.has("desktop.trash.footer"), !peek, "{open_mode:?}");
        if peek {
            // The peek promotes the trashed document into the active pane.
            ui.update(|shell, _, cx| {
                shell
                    .state
                    .apply_peek_action(crate::peek_view::PeekAction::OpenInCurrentPane);
                cx.notify();
            });
            ui.update(|shell, _, _| {
                let route = shell.state.split.active().active_route().doc_id();
                assert_eq!(route, Some(TARGET));
            });
            assert!(ui.has("desktop.trash.footer"));
        }
    }
}

#[test]
fn reference_to_a_missing_doc_opens_doc_not_found_in_every_mode() {
    const MISSING: &str = "doc-in-another-workspace";
    for open_mode in [
        ReferenceOpenMode::ActiveView,
        ReferenceOpenMode::NewTab,
        ReferenceOpenMode::SplitView,
        ReferenceOpenMode::CenterPeek,
    ] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.sidebar.open = false;
        let ui = Shell::open(state);
        let panes = ui.update(|shell, _, cx| {
            let (pane, panes) = (shell.state.split.active().id, shell.state.split.panes.len());
            shell.open_editor_reference_request(Some(pane), request(MISSING, open_mode), true, cx);
            panes
        });
        // The target stays on `DocNotFound` over later frames.
        ui.frame();
        ui.update(|shell, _, _| {
            let peek = open_mode == ReferenceOpenMode::CenterPeek;
            let shown = if peek {
                shell.state.peek_view.doc_id.as_deref()
            } else {
                shell.state.split.active().active_route().doc_id()
            };
            assert_eq!(shown, Some(MISSING), "{open_mode:?}");
            assert_eq!(
                shell.state.split.panes.len(),
                panes + usize::from(open_mode == ReferenceOpenMode::SplitView),
                "{open_mode:?}"
            );
            let host = shell.editor_host();
            let editor = if peek {
                host.peek_entity()
            } else {
                host.rendered_pane_entity(shell.state.split.active().id)
            };
            assert!(editor.is_none(), "{open_mode:?} shows DocNotFound");
            assert!(!shell.state.visible_doc_ids().contains(&MISSING.to_owned()));
            // A rename and a trash of other documents keep the route and the peek.
            assert!(shell.state.rename_header_doc("doc-sync", "Renamed"));
            assert!(shell.state.trash_doc("doc-board"));
        });
        ui.frame();
        ui.update(|shell, _, _| {
            let shown = if open_mode == ReferenceOpenMode::CenterPeek {
                shell.state.peek_view.doc_id.as_deref()
            } else {
                shell.state.split.active().active_route().doc_id()
            };
            assert_eq!(shown, Some(MISSING), "{open_mode:?} after other changes");
        });
    }
}

#[test]
fn split_links_to_unfetched_docs_reveal_their_blocks_in_their_own_pane_in_any_order() {
    for reversed in [false, true] {
        let (state, docs) = cloud_workspace_with_unfetched_docs(2);
        let ui = Shell::open(state);
        let [(left, left_update), (right, right_update)] = docs.try_into().unwrap();
        // The right split takes the first document, then the focus goes back to the left pane,
        // which takes the second.
        let panes = ui.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            let split = request(&right, ReferenceOpenMode::SplitView);
            shell.open_editor_reference_request(Some(pane), split, true, cx);
            shell.state.split.focus_pane(0);
            let left_pane = shell.state.split.active().id;
            let open = request(&left, ReferenceOpenMode::ActiveView);
            shell.open_editor_reference_request(Some(left_pane), open, true, cx);
            (shell.state.split.panes[0].id, shell.state.split.panes[1].id)
        });
        let mut order = vec![(left, left_update, panes.0), (right, right_update, panes.1)];
        if reversed {
            order.reverse();
        }
        for (doc, update, pane) in order {
            ui.update(|shell, _, cx| {
                assert_eq!(shell.state.store.hydrate_doc(&doc, Some(update)), Ok(true));
                cx.notify();
            });
            ui.update(|shell, _, cx| {
                let editor = shell.editor_host().rendered_pane_entity(pane).unwrap();
                assert_eq!(editor.read(cx).block_selection(), [BLOCK], "{doc}");
                assert_eq!(shell.state.split.active_pane, 0, "the focus stays left");
            });
        }
    }
}

#[test]
fn a_block_link_selects_its_block_only_in_the_pane_that_opened_it() {
    const DOC: &str = "doc-sync";
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
    state.sidebar.open = false;
    let ui = Shell::open(state);
    let panes = ui.update(|shell, _, cx| {
        let pane = shell.state.split.active().id;
        let open = OpenDocRequest {
            block_ids: Vec::new(),
            ..request(DOC, ReferenceOpenMode::ActiveView)
        };
        shell.open_editor_reference_request(Some(pane), open, true, cx);
        let split = OpenDocRequest {
            block_ids: vec!["p-sync".into()],
            ..request(DOC, ReferenceOpenMode::SplitView)
        };
        shell.open_editor_reference_request(Some(pane), split, true, cx);
        (shell.state.split.panes[0].id, shell.state.split.panes[1].id)
    });
    ui.frame();
    ui.update(|shell, _, cx| {
        let host = shell.editor_host();
        let selection = |pane| {
            host.pane_entity(pane)
                .unwrap()
                .read(cx)
                .block_selection()
                .to_vec()
        };
        assert!(selection(panes.0).is_empty());
        assert_eq!(selection(panes.1), ["p-sync"]);
    });
}

#[test]
fn peek_controls_open_trashed_and_missing_targets_and_skip_what_they_lack() {
    for (doc, trash) in [("doc-sync", true), ("doc-in-another-workspace", false)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.sidebar.open = false;
        if trash {
            assert!(state.trash_doc(doc));
        }
        let ui = Shell::open(state);
        ui.update(|shell, _, cx| {
            let pane = shell.state.split.active().id;
            let peek = OpenDocRequest {
                block_ids: Vec::new(),
                ..request(doc, ReferenceOpenMode::CenterPeek)
            };
            shell.open_editor_reference_request(Some(pane), peek, true, cx);
        });
        // Neither target has information, and a missing target has no link to copy.
        ui.click("desktop.peek.open_info");
        if !trash {
            ui.click("desktop.peek.copy_link");
        }
        ui.update(|shell, _, _| {
            assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(doc), "{doc}");
            assert!(!shell.state.peek_view.info_open, "{doc}");
        });
        ui.click("desktop.peek.open_current");
        ui.update(|shell, _, _| {
            assert!(!shell.state.peek_view.is_open(), "{doc}");
            let route = shell.state.split.active().active_route().doc_id();
            assert_eq!(route, Some(doc), "{doc}");
        });
    }
}

#[test]
fn a_split_link_keeps_its_block_while_the_focus_moves_between_panes() {
    // The focus stays right, moves left, or moves left and back before the sync.
    for presses in [&[][..], &[0][..], &[0, 1][..]] {
        let (state, remote, update) = cloud_workspace_with_unfetched_doc();
        let ui = Shell::open(state);
        let right = ui.update(|shell, _, cx| {
            let source = shell.state.split.active().id;
            let split = request(&remote, ReferenceOpenMode::SplitView);
            shell.open_editor_reference_request(Some(source), split, true, cx);
            shell.state.split.active().id
        });
        for &pane in presses {
            ui.click(&format!("desktop.pane.{pane}"));
            ui.update(|shell, _, _| assert_eq!(shell.state.split.active_pane, pane));
        }
        ui.update(|shell, _, cx| {
            assert_eq!(
                shell.state.store.hydrate_doc(&remote, Some(update)),
                Ok(true)
            );
            cx.notify();
        });
        ui.update(|shell, _, cx| {
            let editor = shell.editor_host().rendered_pane_entity(right).unwrap();
            assert_eq!(editor.read(cx).block_selection(), [BLOCK], "{presses:?}");
        });
    }
}

#[test]
fn a_link_to_a_doc_that_the_catalog_lists_later_selects_its_block_after_the_sync() {
    for open_mode in [
        ReferenceOpenMode::ActiveView,
        ReferenceOpenMode::CenterPeek,
        ReferenceOpenMode::SplitView,
        ReferenceOpenMode::NewTab,
    ] {
        let (mut state, remote, update) = cloud_workspace_with_unfetched_doc();
        let entry = state.store.docs.remove(&remote).unwrap();
        state.store.touch_meta();
        let ui = Shell::open(state);
        ui.update(|shell, _, cx| {
            let source = shell.state.split.active().id;
            shell.open_editor_reference_request(
                Some(source),
                request(&remote, open_mode),
                true,
                cx,
            );
        });
        ui.update(|shell, _, cx| {
            assert!(!shell.state.visible_doc_ids().contains(&remote));
            shell.state.store.docs.insert(remote.clone(), entry);
            shell.state.store.touch_meta();
            cx.notify();
        });
        ui.update(|shell, _, cx| {
            assert!(shell.state.visible_doc_ids().contains(&remote));
            assert_eq!(
                shell.state.store.hydrate_doc(&remote, Some(update)),
                Ok(true)
            );
            cx.notify();
        });
        ui.update(|shell, _, cx| {
            let host = shell.editor_host();
            let editor = match open_mode {
                ReferenceOpenMode::CenterPeek => host.peek_entity(),
                _ => host.rendered_pane_entity(shell.state.split.active().id),
            };
            let selection = editor.unwrap().read(cx).block_selection().to_vec();
            assert_eq!(selection, [BLOCK], "{open_mode:?}");
        });
    }
}
