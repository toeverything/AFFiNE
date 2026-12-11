//! Read-only workspace document directory handle for contributed mobile views.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_store::{AccountScope, directory::DocMode};
use ui::{App, WeakEntity};

use super::{DocScope, LiveEditorState};
#[cfg(all(test, not(target_family = "wasm")))]
use super::{WindowContributions, tests::MobileTestHost};
use crate::{MobileShellView, state::MobileCollection, workspace_bridge::MobileWorkspaceBridge};

/// Read-only document summary exposed to contributed views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDirectoryEntry {
    pub doc_id: String,
    pub title: String,
    pub primary_mode: DocMode,
}

/// A workspace tag and the IDs of its non-trashed documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagDirectoryEntry {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub doc_ids: Vec<String>,
}

/// A workspace collection and the IDs of its non-trashed documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionDirectoryEntry {
    pub id: String,
    pub name: String,
    pub doc_ids: Vec<String>,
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
    navigation_rev: u64,
    tag_definitions: Vec<(String, String)>,
    tag_colors: BTreeMap<String, String>,
    collection_definitions: Vec<MobileCollection>,
    accessible: bool,
    docs: Vec<DocDirectoryEntry>,
    tags: Vec<TagDirectoryEntry>,
    collections: Vec<CollectionDirectoryEntry>,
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

    /// Return the tags and their non-trashed members in the active workspace.
    pub fn list_tags(&self, scope: &DocScope, cx: &App) -> Vec<TagDirectoryEntry> {
        self.read_groups(scope, cx, collect_tags, |cached| &cached.tags)
    }

    /// Return the collections and their non-trashed members in the active workspace.
    pub fn list_collections(&self, scope: &DocScope, cx: &App) -> Vec<CollectionDirectoryEntry> {
        self.read_groups(scope, cx, collect_collections, |cached| &cached.collections)
    }

    fn read_groups<T: Clone>(
        &self,
        scope: &DocScope,
        cx: &App,
        read: impl FnOnce(&MobileShellView) -> Vec<T>,
        cached_entries: impl FnOnce(&LiveDirectory) -> &[T],
    ) -> Vec<T> {
        let Some(shell) = self.shell.upgrade() else {
            return Vec::new();
        };
        if !self.live.borrow().rendering.get() {
            let shell = shell.read(cx);
            return if shell.directory_scope_is_accessible(scope) {
                read(shell)
            } else {
                Vec::new()
            };
        }
        let cached = self.directory.borrow();
        if cached.accessible
            && cached.account == scope.account
            && cached.workspace_id == scope.workspace_id
        {
            cached_entries(&cached).to_vec()
        } else {
            Vec::new()
        }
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
    fn directory_scope_is_accessible(&self, scope: &DocScope) -> bool {
        let active = self.doc_scope("");
        scope.account == active.account
            && scope.workspace_id == active.workspace_id
            && self.workspace_is_accessible(scope)
    }

    pub(super) fn read_workspace_docs(&self, scope: &DocScope) -> Vec<DocDirectoryEntry> {
        if !self.directory_scope_is_accessible(scope) {
            return Vec::new();
        }
        collect_active_workspace_docs(self)
    }

    pub(super) fn read_doc_sync_status(&self, scope: &DocScope, doc_id: &str) -> DocSyncStatus {
        if !self.directory_scope_is_accessible(scope) {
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

    pub(super) fn sync_live_directory(&self) {
        if !self.contributions.directory_used.get() {
            return;
        }
        let active = self.doc_scope("");
        let accessible = self.workspace_is_accessible(&active);
        let workspace = self.state.active_workspace();
        let docs_rev = workspace.docs_revision();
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
        let docs_current = live.docs_rev == Some(docs_rev)
            && live.account == active.account
            && live.workspace_id == active.workspace_id
            && live.accessible == accessible;
        if !docs_current {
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
        if !accessible {
            live.tags.clear();
            live.collections.clear();
            live.tag_definitions.clear();
            live.tag_colors.clear();
            live.collection_definitions.clear();
        } else if !docs_current
            || live.navigation_rev != workspace.navigation_revision
            || live.tag_definitions != workspace.tags
            || live.tag_colors != workspace.tag_colors
            || live.collection_definitions != workspace.collections
        {
            live.navigation_rev = workspace.navigation_revision;
            live.tag_definitions.clone_from(&workspace.tags);
            live.tag_colors.clone_from(&workspace.tag_colors);
            live.collection_definitions
                .clone_from(&workspace.collections);
            live.tags = collect_tags(self);
            live.collections = collect_collections(self);
        }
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

fn collect_tags(shell: &MobileShellView) -> Vec<TagDirectoryEntry> {
    let workspace = shell.state.active_workspace();
    let mut members: HashMap<&str, Vec<&String>> = HashMap::new();
    for doc in workspace.docs().iter().filter(|doc| !doc.trashed) {
        for tag in &doc.tags {
            let docs = members.entry(tag).or_default();
            if docs.last() != Some(&&doc.id) {
                docs.push(&doc.id);
            }
        }
    }
    workspace
        .tags
        .iter()
        .map(|(id, name)| TagDirectoryEntry {
            id: id.clone(),
            name: name.clone(),
            color: workspace
                .tag_colors
                .get(id)
                .filter(|color| !color.is_empty())
                .cloned(),
            doc_ids: members
                .get(id.as_str())
                .into_iter()
                .flatten()
                .map(|id| (*id).clone())
                .collect(),
        })
        .collect()
}

fn collect_collections(shell: &MobileShellView) -> Vec<CollectionDirectoryEntry> {
    let workspace = shell.state.active_workspace();
    workspace
        .collections
        .iter()
        .map(|collection| CollectionDirectoryEntry {
            id: collection.id.clone(),
            name: collection.name.clone(),
            doc_ids: workspace
                .collection_members(collection)
                .map(|doc| doc.id.clone())
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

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

    #[test]
    fn doc_directory_lists_scoped_tag_and_collection_members() {
        use affine_client::domain::CollectionRule;

        let host = MobileTestHost::open(None, None);
        let (directory, scope) = host.update(|shell, _, cx| {
            let workspace = shell.state.active_workspace_mut();
            workspace
                .tags
                .push(("tag-directory".into(), "Custom Tag".into()));
            workspace
                .tag_colors
                .insert("tag-directory".into(), "#2574a9".into());
            workspace.collections.push(MobileCollection {
                id: "collection-directory".into(),
                name: "Custom Collection".into(),
                doc_ids: vec!["doc-arch".into(), "doc-journal".into(), "missing".into()],
            });
            workspace.set_collection_rules(
                "collection-directory",
                vec![CollectionRule::TitleContains("directory match".into())],
            );
            workspace.doc_mut("doc-arch").unwrap().tags =
                vec!["tag-directory".into(), "tag-directory".into()];
            workspace.doc_mut("doc-sync").unwrap().title = "Directory match".into();
            let trashed = workspace.doc_mut("doc-journal").unwrap();
            trashed.title = "Directory match in trash".into();
            trashed.tags.push("tag-directory".into());
            trashed.trashed = true;

            let scope = shell.doc_scope("");
            let directory = WindowContributions { shell }.doc_directory();
            cx.notify();
            (directory, scope)
        });
        host.pump();

        let read = |scope| {
            host.app.update(|cx| {
                (
                    directory.list_tags(scope, cx),
                    directory.list_collections(scope, cx),
                )
            })
        };
        let mut foreign_scope = scope.clone();
        foreign_scope.workspace_id = "other-workspace".into();
        for rendering in [false, true] {
            directory.live.borrow().rendering.set(rendering);
            let (tags, collections) = read(&scope);
            assert!(tags.contains(&TagDirectoryEntry {
                id: "tag-directory".into(),
                name: "Custom Tag".into(),
                color: Some("#2574a9".into()),
                doc_ids: vec!["doc-arch".into()],
            }));
            let collection = collections
                .iter()
                .find(|entry| entry.id == "collection-directory")
                .unwrap();
            assert_eq!(collection.name, "Custom Collection");
            let mut doc_ids = collection.doc_ids.clone();
            doc_ids.sort();
            assert_eq!(doc_ids, ["doc-arch", "doc-sync"]);
            assert_eq!(read(&foreign_scope), (Vec::new(), Vec::new()));
        }
        directory.live.borrow().rendering.set(false);

        host.update(|shell, _, cx| {
            let workspace = shell.state.active_workspace_mut();
            workspace.tag_colors.remove("tag-directory");
            workspace.set_collection_rules("collection-directory", Vec::new());
            cx.notify();
        });
        host.pump();
        directory.live.borrow().rendering.set(true);
        let (tags, collections) = read(&scope);
        assert_eq!(
            tags.iter()
                .find(|entry| entry.id == "tag-directory")
                .unwrap()
                .color,
            None
        );
        assert_eq!(
            collections
                .iter()
                .find(|entry| entry.id == "collection-directory")
                .unwrap()
                .doc_ids,
            ["doc-arch"]
        );
        directory.live.borrow().rendering.set(false);
    }

    #[test]
    fn doc_directory_reads_current_members_in_header_visibility_and_activation() {
        use std::cell::Cell;

        use crate::{HeaderAction, HeaderActionSurface, MobileA11yAction};

        const ACTION_ID: &str = "contrib.directory_header";
        const GROUP_ID: &str = "directory-test";
        let host = MobileTestHost::open(None, None);
        let expected_doc = Rc::new(Cell::new("doc-arch"));
        let visible_calls = Rc::new(Cell::new(0));
        let activated = Rc::new(Cell::new(false));
        host.update(|shell, _, cx| {
            let workspace = shell.state.active_workspace_mut();
            workspace.tags.push((GROUP_ID.into(), "Project".into()));
            workspace
                .doc_mut("doc-arch")
                .unwrap()
                .tags
                .push(GROUP_ID.into());
            workspace.collections.push(MobileCollection {
                id: GROUP_ID.into(),
                name: "Project".into(),
                doc_ids: vec!["doc-arch".into()],
            });
            let mut slots = WindowContributions { shell };
            let directory = slots.doc_directory();
            let expected_doc = Rc::clone(&expected_doc);
            let visible_calls = Rc::clone(&visible_calls);
            let activated = Rc::clone(&activated);
            slots.add_header_action(HeaderAction {
                id: ACTION_ID,
                label: "Project Documents",
                label_in: None,
                icon: ui_tokens::icons::INFORMATION,
                surface: HeaderActionSurface::Home,
                visible: Some(Rc::new(move |scope, cx| {
                    let tag = directory
                        .list_tags(scope, cx)
                        .into_iter()
                        .find(|tag| tag.id == GROUP_ID)
                        .unwrap();
                    let collection = directory
                        .list_collections(scope, cx)
                        .into_iter()
                        .find(|entry| entry.id == GROUP_ID)
                        .unwrap();
                    assert_eq!(tag.doc_ids, [expected_doc.get()]);
                    assert_eq!(collection.doc_ids, [expected_doc.get()]);
                    visible_calls.set(visible_calls.get() + 1);
                    true
                })),
                run: Rc::new(move |_, _| activated.set(true)),
            });
            cx.notify();
        });
        host.pump();
        assert!(host.frame_snapshot().elements.contains_key(ACTION_ID));

        let calls_before_activation = visible_calls.get();
        assert!(calls_before_activation > 0);
        host.update(|shell, _, cx| {
            let workspace = shell.state.active_workspace_mut();
            workspace
                .doc_mut("doc-arch")
                .unwrap()
                .tags
                .retain(|tag| tag != GROUP_ID);
            workspace
                .doc_mut("doc-sync")
                .unwrap()
                .tags
                .push(GROUP_ID.into());
            workspace
                .collections
                .iter_mut()
                .find(|entry| entry.id == GROUP_ID)
                .unwrap()
                .doc_ids = vec!["doc-sync".into()];
            expected_doc.set("doc-sync");
            assert!(shell.perform_a11y_action(ACTION_ID, MobileA11yAction::Activate, cx));
            assert!(visible_calls.get() > calls_before_activation);
        });
        host.pump();
        assert!(activated.get());
    }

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
