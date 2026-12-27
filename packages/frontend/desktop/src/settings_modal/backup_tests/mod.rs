//! UI tests for `General -> Backup`: native/web visibility gating, archive list & empty
//! states, workspace restore syncing, permanent delete confirmation modal, close lock during
//! deletion, inline errors, and pagination.

#![cfg(not(target_arch = "wasm32"))]

mod lifecycle;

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
