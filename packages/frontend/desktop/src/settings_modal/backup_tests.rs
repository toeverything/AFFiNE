//! UI tests for `General -> Backup`: native/web visibility gating, archive list & empty
//! states, workspace restore syncing, permanent delete confirmation modal, close lock during
//! deletion, inline errors, and pagination.

#![cfg(not(target_arch = "wasm32"))]

use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    task::{Poll, Waker},
};

use ui::FrameSnapshot;
use ui_tokens::ThemeMode;

use super::{Page, tests::Session};
use crate::{
    DesktopWorkspace, WorkspaceKind,
    doc_store::{
        ArchiveFuture, ArchivedWorkspace, RestoredWorkspace, WorkspaceArchivePort,
        WorkspaceArchiveSnapshot,
    },
    workbench::LocalDocStore,
};

const DAY_MS: i64 = 86_400_000;
const BASE_MS: i64 = 1_796_688_000_000;

struct MemoryLocalStore;

impl LocalDocStore for MemoryLocalStore {
    fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
    fn delete_doc(&self, _: &str, _: &str) {}
    fn set_route(&self, _: &str, _: Option<&str>) {}
}

#[derive(Default)]
struct MockArchiveState {
    items: Vec<ArchivedWorkspace>,
    revision: u64,
    list_error: Option<String>,
    restore_error: Option<String>,
    delete_error: Option<String>,
    archive_error: Option<String>,
    last_archive_error: Option<String>,
    restored: Vec<String>,
    deleted: Vec<String>,
    list_calls: usize,
    hold_restore: bool,
    restore_waker: Option<Waker>,
    hold_delete: bool,
    delete_waker: Option<Waker>,
    hold_archive: bool,
    archive_waker: Option<Waker>,
}

#[derive(Clone, Default)]
struct MockArchivePort(Rc<RefCell<MockArchiveState>>);

impl MockArchivePort {
    fn with_items(items: Vec<ArchivedWorkspace>) -> Self {
        Self(Rc::new(RefCell::new(MockArchiveState {
            items,
            ..MockArchiveState::default()
        })))
    }

    fn release_restore(&self) {
        let waker = {
            let mut state = self.0.borrow_mut();
            state.hold_restore = false;
            state.restore_waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn release_delete(&self) {
        let waker = {
            let mut state = self.0.borrow_mut();
            state.hold_delete = false;
            state.delete_waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn release_archive(&self) {
        let waker = {
            let mut state = self.0.borrow_mut();
            state.hold_archive = false;
            state.archive_waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl WorkspaceArchivePort for MockArchivePort {
    fn archive_revision(&self) -> u64 {
        self.0.borrow().revision
    }

    fn set_last_archive_error(&self, error: Option<String>) {
        self.0.borrow_mut().last_archive_error = error;
    }

    fn last_archive_error(&self) -> Option<String> {
        self.0.borrow().last_archive_error.clone()
    }

    fn archive_local_workspace(&self, snapshot: WorkspaceArchiveSnapshot) -> ArchiveFuture<'_, ()> {
        let state = Rc::clone(&self.0);
        let mut snapshot = Some(snapshot);
        Box::pin(std::future::poll_fn(move |cx| {
            let mut s = state.borrow_mut();
            if s.hold_archive {
                s.archive_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            if let Some(err) = &s.archive_error {
                return Poll::Ready(Err(anyhow::anyhow!("{err}")));
            }
            if let Some(snapshot) = snapshot.take() {
                s.revision += 1;
                let rev = s.revision;
                s.items.push(ArchivedWorkspace {
                    archive_id: format!("arch-{}-{rev}", snapshot.workspace_id),
                    original_workspace_id: Some(snapshot.workspace_id),
                    name: snapshot.name,
                    archived_at_ms: snapshot.archived_at_ms,
                    doc_count: snapshot.docs.len(),
                    file_size_bytes: 4096,
                });
            }
            Poll::Ready(Ok(()))
        }))
    }

    fn list_archived_workspaces(&self) -> ArchiveFuture<'_, Vec<ArchivedWorkspace>> {
        let state = Rc::clone(&self.0);
        Box::pin(async move {
            let mut s = state.borrow_mut();
            s.list_calls += 1;
            if let Some(err) = &s.list_error {
                anyhow::bail!("{err}");
            }
            let mut items = s.items.clone();
            items.sort_by_key(|a| std::cmp::Reverse(a.archived_at_ms));
            Ok(items)
        })
    }

    fn restore_archived_workspace<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, RestoredWorkspace> {
        let state = Rc::clone(&self.0);
        let target = archive_id.to_owned();
        Box::pin(std::future::poll_fn(move |cx| {
            let mut s = state.borrow_mut();
            if s.hold_restore {
                s.restore_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            if let Some(err) = &s.restore_error {
                return Poll::Ready(Err(anyhow::anyhow!("{err}")));
            }
            let Some(pos) = s.items.iter().position(|item| item.archive_id == target) else {
                return Poll::Ready(Err(anyhow::anyhow!("archive not found")));
            };
            let item = s.items.remove(pos);
            let ws_id = item.original_workspace_id.unwrap_or_else(|| target.clone());
            s.revision += 1;
            s.restored.push(target.clone());
            Poll::Ready(Ok(RestoredWorkspace {
                workspace: DesktopWorkspace {
                    id: ws_id,
                    name: item.name,
                    kind: WorkspaceKind::Local,
                },
                docs: BTreeMap::new(),
                blobs: BTreeMap::new(),
                restored_at_ms: BASE_MS + DAY_MS,
            }))
        }))
    }

    fn delete_archived_workspace_permanently<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, ()> {
        let state = Rc::clone(&self.0);
        let target = archive_id.to_owned();
        Box::pin(std::future::poll_fn(move |cx| {
            let mut s = state.borrow_mut();
            if s.hold_delete {
                s.delete_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            if let Some(err) = &s.delete_error {
                return Poll::Ready(Err(anyhow::anyhow!("{err}")));
            }
            s.items.retain(|item| item.archive_id != target);
            s.revision += 1;
            s.deleted.push(target.clone());
            Poll::Ready(Ok(()))
        }))
    }
}

fn archived(id: &str, name: &str, day_offset: i64, docs: usize, bytes: u64) -> ArchivedWorkspace {
    ArchivedWorkspace {
        archive_id: format!("arch-{id}"),
        original_workspace_id: Some(format!("ws-{id}")),
        name: name.to_owned(),
        archived_at_ms: BASE_MS - day_offset * DAY_MS,
        doc_count: docs,
        file_size_bytes: bytes,
    }
}

fn frame(app: &Session) -> FrameSnapshot {
    app.shell(|_, window, _| window.frame_snapshot().clone())
}

pub(super) fn choose_row_action(app: &Session, action: &str) {
    app.click("desktop.settings.backup.item.0.more");
    app.run_until_parked();
    app.click(&format!("desktop.settings.backup.item.0.{action}"));
}

fn text_of(snap: &FrameSnapshot, id: &str) -> String {
    snap.elements[id].text.clone().unwrap_or_default()
}

pub(super) fn session_with_archived_workspace() -> Session {
    let port = MockArchivePort::with_items(vec![archived("alpha", "Alpha Archive", 1, 4, 8192)]);
    session_with_port(&port, false)
}

fn session_with_port(port: &MockArchivePort, web_chrome: bool) -> Session {
    session_with_theme(port, web_chrome, ThemeMode::Light)
}

fn session_with_theme(port: &MockArchivePort, web_chrome: bool, theme: ThemeMode) -> Session {
    let app = Session::new(1280, 800, theme);
    let port_rc: Rc<dyn WorkspaceArchivePort> = Rc::new(port.clone());
    app.shell(|shell, _, cx| {
        shell.state.web_chrome = web_chrome;
        let _ = shell.bind_local_workspaces(Vec::new(), Rc::new(MemoryLocalStore), BASE_MS, cx);
        shell.state.store.set_archive_port(port_rc.clone());
        cx.notify();
    });
    app.run_until_parked();
    app
}

#[test]
fn web_chrome_hides_backup_navigation_even_with_archive_port() {
    let port = MockArchivePort::with_items(vec![archived("1", "Archived", 0, 3, 2048)]);
    let app = session_with_port(&port, true);
    assert!(!frame(&app).elements.contains_key(Page::Backup.id()));
}

#[test]
fn native_mode_shows_empty_state_when_no_archives_exist() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.empty")
    );
}

#[test]
fn list_order_restore_sync_and_error_recovery() {
    let port = MockArchivePort::with_items(vec![
        archived("old", "Old Notes", 5, 2, 1024),
        archived("new", "New Project", 0, 12, 3 * 1024 * 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    let snap = frame(&app);
    let row0 = text_of(&snap, "desktop.settings.backup.item.0");
    assert!(row0.contains("New Project"), "{row0}");
    assert!(row0.contains("3.0 MB"), "{row0}");

    // Restore failure keeps list intact and renders inline error.
    port.0.borrow_mut().restore_error = Some("disk full".into());
    choose_row_action(&app, "restore");
    app.run_until_parked();
    let snap = frame(&app);
    assert!(text_of(&snap, "desktop.settings.backup.error").contains("disk full"));
    assert!(snap.elements.contains_key("desktop.settings.backup.item.0"));

    // Real restore adds workspace to shell store and removes archive item.
    port.0.borrow_mut().restore_error = None;
    choose_row_action(&app, "restore");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert!(
            shell
                .state
                .store
                .workspaces
                .iter()
                .any(|ws| ws.id == "ws-new" && ws.name == "New Project")
        );
    });
    assert_eq!(port.0.borrow().restored, vec!["arch-new"]);
    let snap = frame(&app);
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Old Notes"));
}

#[test]
fn permanent_delete_modal_escape_lock_and_delete_errors() {
    let port = MockArchivePort::with_items(vec![archived("alpha", "Alpha Archive", 1, 4, 8192)]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    // Open modal and cancel via Escape without deleting.
    choose_row_action(&app, "delete");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    app.press_key("escape");
    app.run_until_parked();
    assert!(
        !frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    assert!(port.0.borrow().deleted.is_empty());

    // Open modal, start in-flight delete, verify Escape/Cancel cannot close while locked.
    port.0.borrow_mut().hold_delete = true;
    choose_row_action(&app, "delete");
    app.run_until_parked();
    app.click("desktop.settings.backup.delete_confirm.confirm");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    app.press_key("escape");
    app.click("desktop.settings.backup.delete_confirm.cancel");
    app.click("desktop.settings.backup.delete_confirm.close");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );

    // Release pending future -> closes modal and deletes archive.
    port.release_delete();
    app.run_until_parked();
    assert!(
        !frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    assert_eq!(port.0.borrow().deleted, vec!["arch-alpha"]);
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.empty")
    );
}

#[test]
fn pagination_steps_through_more_than_six_archives() {
    let items = (0..8)
        .map(|i| archived(&format!("{i}"), &format!("Workspace {i}"), i, 1, 512))
        .collect();
    let port = MockArchivePort::with_items(items);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    let snap = frame(&app);
    assert!(
        snap.elements
            .contains_key("desktop.settings.backup.pagination")
    );
    assert_eq!(text_of(&snap, "desktop.settings.backup.range"), "1–6 of 8");

    app.click("desktop.settings.backup.next");
    app.run_until_parked();
    let snap = frame(&app);
    assert_eq!(text_of(&snap, "desktop.settings.backup.range"), "7–8 of 8");
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Workspace 6"));
}

#[test]
fn failed_archive_aborts_local_workspace_deletion_and_preserves_state_until_retry() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    let (ws_id, doc_id) = app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .create_new_doc(affine_store::directory::DocMode::Page);
        let t = shell.state.logical_clock_ms;
        assert!(
            shell
                .state
                .store
                .rename_doc(&doc_id, "Important Local Doc", t)
        );
        shell.sync_editors(cx);
        (shell.state.store.active_workspace().id.clone(), doc_id)
    });
    app.run_until_parked();

    port.0.borrow_mut().archive_error =
        Some("stat /Users/alice/deleted-workspaces/ws.affine: disk full (os error 28)".into());
    app.click(Page::Preference.id());
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.preference.delete_workspace"),
        "missing delete_workspace: {:?}",
        frame(&app)
            .elements
            .keys()
            .filter(|k| k.contains("preference") || k.contains("delete"))
            .collect::<Vec<_>>()
    );
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm.confirm"),
        "missing confirm button: {:?}",
        frame(&app)
            .elements
            .keys()
            .filter(|k| k.contains("delete"))
            .collect::<Vec<_>>()
    );
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();

    // Workspace, active ID, doc, and workspace list must remain intact after failed archive.
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.store.active_workspace().id, ws_id);
        assert!(shell.state.store.workspaces.iter().any(|w| w.id == ws_id));
        assert_eq!(
            shell
                .state
                .store
                .get_doc(&doc_id)
                .map(|d| d.meta.title.as_str()),
            Some("Important Local Doc")
        );
        assert!(shell.state.modal.is_some());
    });
    let snap = frame(&app);
    let archive_msg = text_of(&snap, "desktop.settings.preference.archive_error");
    assert!(archive_msg.contains("disk full"), "{archive_msg}");
    assert!(!archive_msg.contains("/Users/") && !archive_msg.contains("deleted-workspaces/"));
    assert!(port.0.borrow().items.is_empty());

    // Retry after fixing archive port deletes and archives cleanly.
    port.0.borrow_mut().archive_error = None;
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.preference.delete_workspace")
    );
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm.confirm"),
        "retry confirm dialog did not open"
    );
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();
    app.shell(|shell, _, _| {
        assert_ne!(shell.state.store.active_workspace().id, ws_id);
        assert!(!shell.state.store.workspaces.iter().any(|w| w.id == ws_id));
    });
    assert_eq!(port.0.borrow().items.len(), 1);
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(ws_id.as_str())
    );
}

#[test]
fn same_modal_backup_empty_then_delete_workspace_then_switch_back_shows_archive() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.empty")
    );

    // Stay in the same settings modal: switch to Appearance, archive & delete local workspace, switch back.
    app.click(Page::Appearance.id());
    app.run_until_parked();
    let (deleted_id, snapshot) = app.shell(|shell, _, cx| {
        assert!(shell.state.store.rename_workspace("Freshly Archived"));
        shell.sync_editors(cx);
        let (id, snapshot) = shell
            .state
            .store
            .prepare_local_workspace_archive()
            .unwrap()
            .unwrap();
        (id, snapshot)
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(port.archive_local_workspace(snapshot))
        .unwrap();
    app.shell(|shell, _, cx| {
        assert!(shell.finish_delete_workspace_by_id(&deleted_id, cx));
        cx.notify();
    });
    app.run_until_parked();

    app.click(Page::Backup.id());
    app.run_until_parked();
    let snap = frame(&app);
    assert!(!snap.elements.contains_key("desktop.settings.backup.empty"));
    let row0 = text_of(&snap, "desktop.settings.backup.item.0");
    assert!(row0.contains("Freshly Archived"), "{row0}");
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(deleted_id.as_str())
    );
}

#[test]
fn two_open_windows_on_backup_auto_sync_list_when_window_a_acts() {
    let port = MockArchivePort::with_items(vec![
        archived("old", "Old Window Item", 5, 2, 1024),
        archived("new", "New Window Item", 0, 4, 2048),
    ]);
    let win_a = session_with_port(&port, false);
    let win_b = session_with_port(&port, false);

    win_a.click(Page::Backup.id());
    win_b.click(Page::Backup.id());
    win_a.run_until_parked();
    win_b.run_until_parked();
    assert!(text_of(&frame(&win_b), "desktop.settings.backup.item.0").contains("New Window Item"));

    // Window A restores the first archive.
    choose_row_action(&win_a, "restore");
    win_a.run_until_parked();

    // Window B receives notification and auto-reloads because archive_revision incremented.
    win_b.shell(|_, _, cx| cx.notify());
    win_b.run_until_parked();
    win_b.run_until_parked();
    let snap_b = frame(&win_b);
    assert!(text_of(&snap_b, "desktop.settings.backup.item.0").contains("Old Window Item"));
    assert!(
        !snap_b
            .elements
            .contains_key("desktop.settings.backup.item.1")
    );
}

#[test]
fn async_workspace_delete_does_not_block_ui_locks_modal_and_deletes_original_id_on_switch() {
    let port = MockArchivePort::default();
    let app = session_with_port(&port, false);
    let (target_id, other_id) = app.shell(|shell, _, _| {
        assert!(shell.state.store.workspaces.len() >= 2);
        let target_id = shell.state.store.workspaces[0].id.clone();
        let other_id = shell.state.store.workspaces[1].id.clone();
        assert_eq!(shell.state.store.active_workspace().id, target_id);
        (target_id, other_id)
    });

    port.0.borrow_mut().hold_archive = true;
    app.click(Page::Preference.id());
    app.run_until_parked();
    app.click("desktop.settings.preference.delete_workspace");
    app.run_until_parked();
    app.click("desktop.settings.delete_workspace_confirm.confirm");
    app.run_until_parked();

    // Confirm modal stays locked open while async archival runs in the background.
    let snap = frame(&app);
    assert!(
        snap.elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    );
    app.press_key("escape");
    app.click("desktop.settings.delete_workspace_confirm.cancel");
    app.click("desktop.settings.delete_workspace_confirm.close");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.delete_workspace_confirm")
    );

    // Switching active workspace while background archive is in flight must never delete the wrong one.
    app.shell(|shell, _, cx| {
        shell.state.switch_workspace(1);
        assert_eq!(shell.state.store.active_workspace().id, other_id);
        cx.notify();
    });
    port.release_archive();
    app.run_until_parked();

    app.shell(|shell, _, _| {
        assert!(
            !shell
                .state
                .store
                .workspaces
                .iter()
                .any(|w| w.id == target_id)
        );
        assert!(
            shell
                .state
                .store
                .workspaces
                .iter()
                .any(|w| w.id == other_id)
        );
        assert_eq!(shell.state.store.active_workspace().id, other_id);
        assert!(shell.state.modal.is_none());
    });
    assert_eq!(port.0.borrow().items.len(), 1);
    assert_eq!(
        port.0.borrow().items[0].original_workspace_id.as_deref(),
        Some(target_id.as_str())
    );
}

#[test]
fn restore_survives_external_archive_revision_bump_without_deadlocking() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    port.0.borrow_mut().hold_restore = true;
    choose_row_action(&app, "restore");
    app.run_until_parked();
    let snap = frame(&app);
    assert!(!snap.elements["desktop.settings.backup.item.0"].interactive);

    // External revision bump and redraw while restore is in flight must not corrupt mutation token.
    {
        let mut s = port.0.borrow_mut();
        s.items
            .push(archived("gamma", "Gamma Archive", -1, 5, 4096));
        s.revision += 1;
    }
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();

    port.release_restore();
    app.run_until_parked();

    let snap = frame(&app);
    assert!(text_of(&snap, "desktop.settings.backup.notice").contains("Alpha Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Gamma Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.1").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);

    // Buttons remain interactive after mutation completes.
    choose_row_action(&app, "restore");
    app.run_until_parked();
    assert_eq!(port.0.borrow().restored, vec!["arch-alpha", "arch-gamma"]);
}

#[test]
fn restore_across_settings_page_switch_resolves_cleanly_with_single_reload() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();
    let calls_before = port.0.borrow().list_calls;

    port.0.borrow_mut().hold_restore = true;
    choose_row_action(&app, "restore");
    app.run_until_parked();

    // Switch away and back to Backup while restore is pending; visit_token increments.
    app.click(Page::Appearance.id());
    app.run_until_parked();
    app.click(Page::Backup.id());
    app.run_until_parked();
    assert_eq!(port.0.borrow().list_calls, calls_before);

    port.release_restore();
    app.run_until_parked();

    assert_eq!(port.0.borrow().list_calls, calls_before + 1);
    let snap = frame(&app);
    assert!(text_of(&snap, "desktop.settings.backup.notice").contains("Alpha Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);
}

#[test]
fn open_delete_prompt_defers_archive_revision_reload_until_confirm_completes() {
    let port = MockArchivePort::with_items(vec![
        archived("alpha", "Alpha Archive", 0, 3, 2048),
        archived("beta", "Beta Archive", 2, 1, 1024),
    ]);
    let app = session_with_port(&port, false);
    app.click(Page::Backup.id());
    app.run_until_parked();

    choose_row_action(&app, "delete");
    app.run_until_parked();
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    let calls_before = port.0.borrow().list_calls;

    // External revision bump while delete prompt is open must not trigger reload or swallow confirm.
    {
        let mut s = port.0.borrow_mut();
        s.items
            .push(archived("gamma", "Gamma Archive", -1, 5, 4096));
        s.revision += 1;
    }
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    assert_eq!(port.0.borrow().list_calls, calls_before);
    assert!(
        frame(&app)
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );

    app.click("desktop.settings.backup.delete_confirm.confirm");
    app.run_until_parked();
    assert_eq!(port.0.borrow().deleted, vec!["arch-alpha"]);
    let snap = frame(&app);
    assert!(
        !snap
            .elements
            .contains_key("desktop.settings.backup.delete_confirm")
    );
    assert!(text_of(&snap, "desktop.settings.backup.item.0").contains("Gamma Archive"));
    assert!(text_of(&snap, "desktop.settings.backup.item.1").contains("Beta Archive"));
    assert!(snap.elements["desktop.settings.backup.item.0"].interactive);
}

#[cfg(test)]
mod menu {
    use super::*;

    #[test]
    fn backup_ui_sanitizes_host_paths_in_rendered_errors() {
        let port =
            MockArchivePort::with_items(vec![archived("alpha", "Alpha Archive", 0, 2, 2048)]);
        let leaked = ["/Users/", "/home/", "deleted-workspaces/", "os error"];
        port.0.borrow_mut().list_error =
            Some("stat /Users/a/deleted-workspaces/i: Permission denied (os error 13)".into());
        let app = session_with_port(&port, false);
        app.click(Page::Backup.id());
        app.run_until_parked();
        let list_msg = text_of(&frame(&app), "desktop.settings.backup.list_error");
        assert!(list_msg.contains("Permission denied"), "{list_msg}");
        assert!(leaked.iter().all(|s| !list_msg.contains(s)), "{list_msg}");

        port.0.borrow_mut().list_error = None;
        port.0.borrow_mut().restore_error =
            Some("read /home/b/deleted-workspaces/a: No such file (os error 2)".into());
        app.click("desktop.settings.backup.retry");
        app.run_until_parked();
        choose_row_action(&app, "restore");
        app.run_until_parked();
        let action_msg = text_of(&frame(&app), "desktop.settings.backup.error");
        assert!(action_msg.contains("No such file"), "{action_msg}");
        assert!(
            leaked.iter().all(|s| !action_msg.contains(s)),
            "{action_msg}"
        );
    }

    #[test]
    fn backup_menu_dismisses_with_escape_and_keeps_the_archive() {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let port = MockArchivePort::with_items(vec![
                archived("1", "Travel notes", 0, 4, 4096),
                archived("2", "Reading list", 1, 2, 2048),
            ]);
            let app = session_with_theme(&port, false, theme);
            app.click(Page::Backup.id());
            app.run_until_parked();
            app.click("desktop.settings.backup.item.0");
            app.run_until_parked();
            assert!(frame(&app).elements["desktop.settings.backup.item.0.restore"].interactive);
            if let Some(dir) = std::env::var_os("AFFINE_SHELL_EVIDENCE") {
                app.capture(&std::path::Path::new(&dir).join(format!("backup-{name}.png")));
            }
            assert!(app.press_key("escape"));
            app.run_until_parked();
            let snap = frame(&app);
            assert!(
                !snap
                    .elements
                    .contains_key("desktop.settings.backup.item.0.restore")
            );
            assert!(
                snap.elements
                    .contains_key("desktop.settings.backup.item.0.more")
            );
            assert_eq!(port.0.borrow().items.len(), 2);
        }
    }
}
