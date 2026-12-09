//! Read-only workspace document directory handle for contributed mobile views.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_store::{AccountScope, directory::DocMode};
use ui::{App, WeakEntity};

use super::{DocScope, LiveEditorState};
#[cfg(all(test, not(target_family = "wasm")))]
use super::{WindowContributions, tests::MobileTestHost};
use crate::{MobileShellView, workspace_bridge::MobileWorkspaceBridge};

/// Read-only document summary exposed to contributed views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDirectoryEntry {
    pub doc_id: String,
    pub title: String,
    pub primary_mode: DocMode,
}

/// Read-only synchronization status of a single document in a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocSyncStatus {
    /// Local offline workspace document, or cloud document settled on the server with no
    /// pending local push, reconciliation push, or in-flight reload.
    Synced,
    /// Cloud document whose workspace or document sync is not ready, or that still has
    /// pending local changes or in-flight sync work.
    Syncing,
    /// The requested scope does not match the active accessible workspace, or the cloud workspace
    /// has no live sync binding.
    Unavailable,
}

#[derive(Default)]
pub(super) struct LiveDirectory {
    account: Option<AccountScope>,
    workspace_id: String,
    docs_rev: Option<u64>,
    accessible: bool,
    docs: Vec<DocDirectoryEntry>,
    workspace_bridge: Option<Arc<Mutex<MobileWorkspaceBridge>>>,
}

/// Read-only handle to the active workspace's non-trashed documents.
///
/// Queries are scoped to [`DocScope`] and return empty results when the scope names another
/// workspace or account, or when the account or workspace is sealed or signed out. No write
/// operations are exposed.
#[derive(Clone)]
pub struct ShellDocDirectory {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
    directory: Rc<RefCell<LiveDirectory>>,
}

impl ShellDocDirectory {
    pub(super) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
        directory: Rc<RefCell<LiveDirectory>>,
    ) -> Self {
        Self {
            shell,
            live,
            directory,
        }
    }

    /// Return all non-trashed documents of `scope`'s workspace in recency order.
    pub fn list_docs(&self, scope: &DocScope, cx: &App) -> Vec<DocDirectoryEntry> {
        if !self.live.borrow().rendering.get()
            && let Some(shell) = self.shell.upgrade()
        {
            return shell.read(cx).read_workspace_docs(scope);
        }
        let cached = self.directory.borrow();
        if cached.accessible
            && cached.account == scope.account
            && cached.workspace_id == scope.workspace_id
        {
            cached.docs.clone()
        } else {
            Vec::new()
        }
    }

    /// Look up one non-trashed document by ID in `scope`'s workspace.
    pub fn get_doc(&self, scope: &DocScope, doc_id: &str, cx: &App) -> Option<DocDirectoryEntry> {
        if doc_id.is_empty() {
            return None;
        }
        self.list_docs(scope, cx)
            .into_iter()
            .find(|entry| entry.doc_id == doc_id)
    }

    /// Query non-trashed documents of `scope`'s workspace matching `query` (case-insensitive
    /// substring match on title), returning at most `limit` matches in recency order.
    pub fn query_docs(
        &self,
        scope: &DocScope,
        query: &str,
        limit: usize,
        cx: &App,
    ) -> Vec<DocDirectoryEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let docs = self.list_docs(scope, cx);
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return docs.into_iter().take(limit).collect();
        }
        docs.into_iter()
            .filter(|doc| doc.title.to_lowercase().contains(&needle))
            .take(limit)
            .collect()
    }

    /// Return the read-only sync readiness status of `doc_id` in `scope`'s workspace.
    ///
    /// Local offline workspace documents are always [`DocSyncStatus::Synced`] while the workspace
    /// is active and accessible. Cloud workspace documents reflect
    /// [`affine_client::WorkspaceSession::is_doc_settled_on_server`] on the mounted bridge:
    /// offline peers, unpushed or in-flight documents, and mutex contention (`try_lock` failure)
    /// report [`DocSyncStatus::Syncing`] without blocking the UI thread.
    pub fn doc_sync_status(&self, scope: &DocScope, doc_id: &str, cx: &App) -> DocSyncStatus {
        if doc_id.is_empty() {
            return DocSyncStatus::Unavailable;
        }
        if !self.live.borrow().rendering.get()
            && let Some(shell) = self.shell.upgrade()
        {
            return shell.read(cx).read_doc_sync_status(scope, doc_id);
        }
        let cached = self.directory.borrow();
        if !cached.accessible
            || cached.account != scope.account
            || cached.workspace_id != scope.workspace_id
        {
            return DocSyncStatus::Unavailable;
        }
        if scope.account.is_none() {
            return DocSyncStatus::Synced;
        }
        cached
            .workspace_bridge
            .as_ref()
            .map_or(DocSyncStatus::Unavailable, |bridge| {
                eval_cloud_doc_sync_status(bridge, &scope.workspace_id, doc_id)
            })
    }

    /// Convenience predicate returning `true` when [`Self::doc_sync_status`] is
    /// [`DocSyncStatus::Synced`].
    pub fn is_doc_synced(&self, scope: &DocScope, doc_id: &str, cx: &App) -> bool {
        self.doc_sync_status(scope, doc_id, cx) == DocSyncStatus::Synced
    }
}

fn eval_cloud_doc_sync_status(
    bridge: &Mutex<MobileWorkspaceBridge>,
    workspace_id: &str,
    doc_id: &str,
) -> DocSyncStatus {
    let Ok(bridge) = bridge.try_lock() else {
        return DocSyncStatus::Syncing;
    };
    let session = bridge.session();
    if session.space_id() != workspace_id {
        return DocSyncStatus::Unavailable;
    }
    if session.is_doc_settled_on_server(doc_id) {
        DocSyncStatus::Synced
    } else {
        DocSyncStatus::Syncing
    }
}

impl MobileShellView {
    pub(super) fn read_workspace_docs(&self, scope: &DocScope) -> Vec<DocDirectoryEntry> {
        let active = self.doc_scope("");
        if scope.account != active.account
            || scope.workspace_id != active.workspace_id
            || !self.workspace_is_accessible(scope)
        {
            return Vec::new();
        }
        collect_active_workspace_docs(self)
    }

    pub(super) fn read_doc_sync_status(&self, scope: &DocScope, doc_id: &str) -> DocSyncStatus {
        let active = self.doc_scope("");
        if scope.account != active.account
            || scope.workspace_id != active.workspace_id
            || !self.workspace_is_accessible(scope)
        {
            return DocSyncStatus::Unavailable;
        }
        if scope.account.is_none() {
            return DocSyncStatus::Synced;
        }
        let Some(bridge) = self.workspace_bridge.as_ref() else {
            return DocSyncStatus::Unavailable;
        };
        eval_cloud_doc_sync_status(bridge, &scope.workspace_id, doc_id)
    }

    pub(super) fn sync_live_directory(&mut self) {
        if !self.contributions.directory_used.get() {
            return;
        }
        let active = self.doc_scope("");
        let accessible = self.workspace_is_accessible(&active);
        let docs_rev = self.state.active_workspace().docs_revision();
        let active_bridge = if accessible && active.account.is_some() {
            self.workspace_bridge.as_ref()
        } else {
            None
        };
        let mut live = self.contributions.live_directory.borrow_mut();
        let same_bridge = match (live.workspace_bridge.as_ref(), active_bridge) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_bridge {
            live.workspace_bridge = active_bridge.cloned();
        }
        if live.docs_rev == Some(docs_rev)
            && live.account == active.account
            && live.workspace_id == active.workspace_id
            && live.accessible == accessible
        {
            return;
        }
        live.account = active.account;
        live.workspace_id = active.workspace_id;
        live.docs_rev = Some(docs_rev);
        live.accessible = accessible;
        live.docs = if accessible {
            collect_active_workspace_docs(self)
        } else {
            Vec::new()
        };
    }
}

fn collect_active_workspace_docs(shell: &MobileShellView) -> Vec<DocDirectoryEntry> {
    let mut docs: Vec<(&crate::MobileDocRecord, i64)> = shell
        .state
        .active_workspace()
        .docs
        .iter()
        .filter(|doc| !doc.trashed)
        .map(|doc| (doc, doc.updated_at_ms))
        .collect();
    docs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    docs.into_iter()
        .map(|(doc, _)| DocDirectoryEntry {
            doc_id: doc.id.clone(),
            title: doc.title.clone(),
            primary_mode: doc.primary_mode,
        })
        .collect()
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{
        EditorDocMode, HostKind, MemoryHostBridge, WorkspaceSession,
        remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{
        AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocDiff, PeerSyncEvent,
        PeerSyncState,
    };

    use super::*;

    #[derive(Default)]
    struct MockNet {
        ready: bool,
        events: Vec<PeerSyncEvent>,
        sent: Vec<CommitReceipt>,
    }

    struct MockPeer(Arc<Mutex<MockNet>>);

    impl DocumentPeer for MockPeer {
        fn state(&self) -> PeerSyncState {
            if self.0.lock().unwrap().ready {
                PeerSyncState::Ready
            } else {
                PeerSyncState::Offline
            }
        }
        fn pending_pushes(&self) -> usize {
            self.0.lock().unwrap().sent.len()
        }
        fn load(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
            self.0
                .lock()
                .unwrap()
                .events
                .push(PeerSyncEvent::Missing { address });
            Ok(())
        }
        fn diff(
            &mut self,
            address: DocAddress,
            state_vector_v1: Vec<u8>,
            _: i64,
        ) -> RemoteResult<()> {
            self.0.lock().unwrap().events.push(PeerSyncEvent::Loaded {
                address,
                diff: DocDiff {
                    state_vector_v1,
                    update_v1: vec![0, 0],
                },
                timestamp_ms: 10,
            });
            Ok(())
        }
        fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
            self.0.lock().unwrap().sent.push(CommitReceipt {
                address: update.address,
                seq: update.seq,
            });
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            std::mem::take(&mut self.0.lock().unwrap().events)
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    #[test]
    fn doc_directory_reports_local_and_cloud_doc_sync_status() {
        const ORIGIN: &str = "https://sync.example";
        let host = MobileTestHost::open(None, None);
        let (dir, local_scope, local_doc_id) = host.update(|shell, _, _| {
            let slots = WindowContributions { shell };
            let dir = slots.doc_directory();
            let scope = shell.doc_scope("");
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            (dir, scope, doc_id)
        });

        // Local offline workspace is always Synced; empty doc_id or wrong scope is Unavailable.
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&local_scope, &local_doc_id, cx)),
            DocSyncStatus::Synced
        );
        assert!(
            host.app
                .update(|cx| dir.is_doc_synced(&local_scope, &local_doc_id, cx))
        );
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&local_scope, "", cx)),
            DocSyncStatus::Unavailable
        );
        let wrong_scope = DocScope {
            account: None,
            workspace_id: "ws-other".into(),
            doc_id: String::new(),
        };
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&wrong_scope, &local_doc_id, cx)),
            DocSyncStatus::Unavailable
        );

        // Mount a cloud workspace without a bridge -> Unavailable.
        let account = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user-sync".into(),
        };
        let cloud_scope = host.update(|shell, _, cx| {
            let ws = shell.state.active_workspace_mut();
            ws.summary.id = "remote-sync".into();
            ws.summary.is_cloud = true;
            ws.scope.workspace_id = "remote-sync".into();
            ws.scope.server_endpoint = ORIGIN.into();
            ws.scope.account_id = "user-sync".into();
            shell.state.cloud.accounts.insert(
                account.clone(),
                crate::state::MobileAccountInfo {
                    scope: account.clone(),
                    display_name: "Sync User".into(),
                    email: "sync@example.com".into(),
                    server_id: "sync-server".into(),
                    plan_label: "Free".into(),
                    access: affine_client::AccountAccess::Active,
                },
            );
            cx.notify();
            shell.doc_scope("")
        });
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&cloud_scope, "cloud-doc-1", cx)),
            DocSyncStatus::Unavailable
        );

        // Attach a cloud WorkspaceSession bridge with an unpushed doc -> Syncing.
        let net = Arc::new(Mutex::new(MockNet::default()));
        let (bridge_arc, cloud_doc_id) = host.update(|shell, _, cx| {
            let mut sess = WorkspaceSession::new(
                "remote-sync",
                "user-sync",
                1,
                HostKind::Native,
                "sync-test",
                ORIGIN,
                1,
            )
            .unwrap();
            sess.bind_document_peer(Box::new(MockPeer(net.clone())))
                .unwrap();
            let (created, _) = sess
                .create_document("Cloud Note", EditorDocMode::Page, Some("cloud-doc-1"), 2)
                .unwrap();
            let doc_id = created.id.0;
            let bridge = crate::MobileWorkspaceBridge::new(sess);
            shell.attach_workspace_bridge(bridge, 2).unwrap();
            cx.notify();
            (shell.workspace_bridge.clone().unwrap(), doc_id)
        });
        host.pump();

        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Syncing
        );

        // Peer becomes Ready and acknowledges pushes -> Synced.
        {
            let mut guard = net.lock().unwrap();
            guard.ready = true;
            guard.events.push(PeerSyncEvent::Ready);
        }
        let mut mem_host = MemoryHostBridge::new(HostKind::Native, "sync-test");
        {
            let mut bridge = bridge_arc.lock().unwrap();
            let sess = bridge.session_mut();
            sess.on_tick(&mut mem_host, ORIGIN, 3).unwrap();
            sess.on_tick(&mut mem_host, ORIGIN, 4).unwrap();
            let sent = std::mem::take(&mut net.lock().unwrap().sent);
            assert!(!sent.is_empty());
            net.lock()
                .unwrap()
                .events
                .extend(sent.into_iter().map(|receipt| PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms: 12,
                }));
            sess.on_tick(&mut mem_host, ORIGIN, 5).unwrap();
        }
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Synced
        );
        assert!(
            host.app
                .update(|cx| dir.is_doc_synced(&cloud_scope, &cloud_doc_id, cx))
        );

        // Render-path check: cached bridge works in O(1) and try_lock contention yields Syncing.
        dir.live.borrow().rendering.set(true);
        assert_eq!(
            host.app
                .update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Synced
        );
        {
            let _held = bridge_arc.lock().unwrap();
            assert_eq!(
                host.app
                    .update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
                DocSyncStatus::Syncing
            );
        }
        dir.live.borrow().rendering.set(false);
    }
}
