//! Workspace document directory handle for contributed views.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::WorkspaceSession;

use affine_store::{AccountScope, directory::DocMode};
use blocksuite_editor::directory::{
    DocQueryRequest, EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory,
    WorkspaceDocDirectory,
};
use ui::{App, Context, WeakEntity};

use super::{DocScope, LivePanes};
use crate::{
    DesktopShellView,
    doc_store::{DesktopDocStore, DocViews},
    split_view::DocViewMode,
};

/// Read-only document summary exposed to contributed views (such as document pickers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDirectoryEntry {
    pub doc_id: String,
    pub title: String,
    pub primary_mode: DocViewMode,
}

/// A workspace tag and the IDs shown in its document list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagDirectoryEntry {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub doc_ids: Vec<String>,
}

/// A workspace collection and the IDs shown in its document list.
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
    pub(super) account: Option<AccountScope>,
    pub(super) workspace_id: String,
    pub(super) meta_rev: Option<u64>,
    pub(super) accessible: bool,
    pub(super) docs: Vec<DocDirectoryEntry>,
    group_views: Option<Arc<DocViews>>,
    tags: Vec<TagDirectoryEntry>,
    collections: Vec<CollectionDirectoryEntry>,
    cloud_session: Option<Arc<Mutex<WorkspaceSession>>>,
}

/// Scoped handle to the documents of the active workspace.
///
/// Queries are scoped to [`DocScope`] and return an empty list when the scope names another
/// workspace or account, or when the account or workspace is sealed or signed out. Document
/// creation through [`Self::create_doc_with_markdown`], archive import through
/// [`Self::import_zip_bytes`], and default-mode updates through [`Self::set_doc_default_mode`]
/// enforce the same scope, render, and workspace writability guards.
#[derive(Clone)]
pub struct ShellDocDirectory {
    shell: WeakEntity<DesktopShellView>,
    live: Rc<RefCell<LivePanes>>,
    directory: Rc<RefCell<LiveDirectory>>,
}

impl ShellDocDirectory {
    pub(super) fn new(
        shell: WeakEntity<DesktopShellView>,
        live: Rc<RefCell<LivePanes>>,
        directory: Rc<RefCell<LiveDirectory>>,
    ) -> Self {
        Self {
            shell,
            live,
            directory,
        }
    }

    /// Return the selectable documents of `scope`'s workspace, most recently updated first.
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

    /// Return the tags and their listed members in the active workspace.
    pub fn list_tags(&self, scope: &DocScope, cx: &App) -> Vec<TagDirectoryEntry> {
        self.read_groups(
            scope,
            cx,
            |shell| collect_tags(&shell.state.store.views()),
            |cached| &cached.tags,
        )
    }

    /// Return the collections and their listed members in the active workspace.
    pub fn list_collections(&self, scope: &DocScope, cx: &App) -> Vec<CollectionDirectoryEntry> {
        self.read_groups(
            scope,
            cx,
            |shell| {
                let store = &shell.state.store;
                collect_collections(store, &store.views())
            },
            |cached| &cached.collections,
        )
    }

    fn read_groups<T: Clone>(
        &self,
        scope: &DocScope,
        cx: &App,
        read: impl FnOnce(&DesktopShellView) -> Vec<T>,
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

    /// Query selectable documents of `scope`'s workspace matching `query` via
    /// [`WorkspaceDocDirectory::query_linked_docs`], returning at most `limit` matches.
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
        if docs.is_empty() || query.trim().is_empty() {
            return docs.into_iter().take(limit).collect();
        }
        let mut dir = InMemoryDocDirectory::new();
        let total = docs.len() as i64;
        for (idx, doc) in docs.into_iter().enumerate() {
            let mode = match doc.primary_mode {
                DocViewMode::Page => EditorDocMode::Page,
                DocViewMode::Edgeless => EditorDocMode::Edgeless,
            };
            dir.upsert(EditorDocSummary {
                id: EditorDocId::new(doc.doc_id),
                title: doc.title,
                mode,
                // Keep the document picker's order for matches of equal rank.
                updated_at_ms: total - idx as i64,
            });
        }
        let req = DocQueryRequest::new(query, limit);
        let Ok(page) = dir.query_linked_docs(&req) else {
            return Vec::new();
        };
        page.items
            .into_iter()
            .map(|matched| DocDirectoryEntry {
                doc_id: matched.doc.id.0,
                title: matched.doc.title,
                primary_mode: match matched.doc.mode {
                    EditorDocMode::Page => DocViewMode::Page,
                    EditorDocMode::Edgeless => DocViewMode::Edgeless,
                },
            })
            .collect()
    }

    /// Return the read-only sync readiness status of `doc_id` in `scope`'s workspace.
    ///
    /// Local offline workspace documents are always [`DocSyncStatus::Synced`] while the workspace
    /// is active and accessible. Cloud workspace documents reflect
    /// [`WorkspaceSession::is_doc_settled_on_server`] on the bound session: unopened remote
    /// documents report [`DocSyncStatus::Synced`] once the workspace root and `db$docProperties`
    /// finish initial sync with no pending local changes for `doc_id`, while offline sessions,
    /// unpushed or in-flight documents, and mutex contention (`try_lock` failure) report
    /// [`DocSyncStatus::Syncing`] without blocking the UI thread.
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
            .cloud_session
            .as_ref()
            .map_or(DocSyncStatus::Unavailable, |session| {
                eval_cloud_doc_sync_status(session, doc_id)
            })
    }

    /// Convenience predicate returning `true` when [`Self::doc_sync_status`] is
    /// [`DocSyncStatus::Synced`].
    pub fn is_doc_synced(&self, scope: &DocScope, doc_id: &str, cx: &App) -> bool {
        self.doc_sync_status(scope, doc_id, cx) == DocSyncStatus::Synced
    }

    /// Atomically create a new Page document in `scope`'s active workspace with `title` and
    /// Markdown `markdown` body, returning the new `doc_id` without changing the active route.
    ///
    /// Rejects calls during render, calls targeting an inactive or inaccessible workspace scope,
    /// read-only or write-fenced workspaces, and invalid Markdown payloads without leaving a
    /// partial document in the store.
    pub fn create_doc_with_markdown(
        &self,
        scope: &DocScope,
        title: &str,
        markdown: &str,
        cx: &mut App,
    ) -> Result<String, String> {
        if self.live.borrow().rendering.get() || ui::draw_in_progress() {
            return Err("Cannot create a document while rendering.".into());
        }
        let Some(entity) = self.shell.upgrade() else {
            return Err("The shell is no longer available.".into());
        };
        entity.update(cx, |shell, cx| {
            shell.create_doc_with_markdown(scope, title, markdown, cx)
        })
    }

    /// Atomically import documents (and any referenced attachments) from a `.zip` archive into
    /// `scope`'s active workspace, returning the newly created `doc_id`s in import order without
    /// changing the active route.
    ///
    /// Rejects calls during render, calls targeting an inactive or inaccessible workspace scope,
    /// read-only or write-fenced workspaces, and malformed or unsupported ZIP payloads without
    /// leaving partial documents in the store or bound session.
    pub fn import_zip_bytes(
        &self,
        scope: &DocScope,
        zip_bytes: &[u8],
        cx: &mut App,
    ) -> Result<Vec<String>, String> {
        if self.live.borrow().rendering.get() || ui::draw_in_progress() {
            return Err("Cannot import a document while rendering.".into());
        }
        let Some(entity) = self.shell.upgrade() else {
            return Err("The shell is no longer available.".into());
        };
        entity.update(cx, |shell, cx| shell.import_zip_bytes(scope, zip_bytes, cx))
    }

    /// Update the persisted default view mode (`primaryMode`) of `doc_id` in `scope`'s active
    /// workspace without changing the active route.
    ///
    /// Returns `Ok(())` idempotently when `doc_id` already has `mode` as its default mode.
    /// Rejects calls during render, calls targeting an inactive or inaccessible workspace scope,
    /// read-only or write-fenced workspaces, trashed documents, and unknown `doc_id`s.
    pub fn set_doc_default_mode(
        &self,
        scope: &DocScope,
        doc_id: &str,
        mode: DocViewMode,
        cx: &mut App,
    ) -> Result<(), String> {
        if self.live.borrow().rendering.get() || ui::draw_in_progress() {
            return Err("Cannot update a document default mode while rendering.".into());
        }
        let Some(entity) = self.shell.upgrade() else {
            return Err("The shell is no longer available.".into());
        };
        entity.update(cx, |shell, cx| {
            shell.set_doc_default_mode(scope, doc_id, mode, cx)
        })
    }
}

fn eval_cloud_doc_sync_status(session: &Mutex<WorkspaceSession>, doc_id: &str) -> DocSyncStatus {
    let Ok(session) = session.try_lock() else {
        return DocSyncStatus::Syncing;
    };
    if session.is_doc_settled_on_server(doc_id) {
        DocSyncStatus::Synced
    } else {
        DocSyncStatus::Syncing
    }
}

fn doc_mode_to_view_mode(mode: DocMode) -> DocViewMode {
    match mode {
        DocMode::Page => DocViewMode::Page,
        DocMode::Edgeless => DocViewMode::Edgeless,
    }
}

fn view_mode_to_doc_mode(mode: DocViewMode) -> DocMode {
    match mode {
        DocViewMode::Page => DocMode::Page,
        DocViewMode::Edgeless => DocMode::Edgeless,
    }
}

impl DesktopShellView {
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
        let views = self.state.store.views();
        selectable_docs(&self.state.store, &views).collect()
    }

    pub(super) fn create_doc_with_markdown(
        &mut self,
        scope: &DocScope,
        title: &str,
        markdown: &str,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        if !self.directory_scope_is_accessible(scope) {
            return Err("The target workspace is not active or accessible.".into());
        }
        if self.is_workspace_readonly() {
            return Err("This workspace is read-only.".into());
        }
        self.check_import_workspace()
            .map_err(|error| format!("{error:#}"))?;
        let doc = crate::import_export::ImportedDoc::from_markdown(title, markdown)
            .map_err(|error| format!("{error:#}"))?;
        self.sync_editors(cx);
        let now_ms = self.state.logical_clock_ms.saturating_add(10);
        let id = doc
            .install(&mut self.state.store, now_ms)
            .map_err(|error| format!("{error:#}"))?;
        self.state.logical_clock_ms = now_ms;
        self.flush_persistence();
        self.sync_editors(cx);
        self.sync_live_directory();
        cx.notify();
        Ok(id)
    }

    pub(super) fn import_zip_bytes(
        &mut self,
        scope: &DocScope,
        zip_bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<Vec<String>, String> {
        if !self.directory_scope_is_accessible(scope) {
            return Err("The target workspace is not active or accessible.".into());
        }
        if self.is_workspace_readonly() {
            return Err("This workspace is read-only.".into());
        }
        self.check_import_workspace()
            .map_err(|error| format!("{error:#}"))?;
        self.sync_editors(cx);
        let now_ms = self.state.logical_clock_ms.saturating_add(10);
        let local = self.bound_local_workspaces();
        let ids = self
            .import_document_snapshot_all(zip_bytes, now_ms, local.as_deref())
            .map_err(|error| format!("{error:#}"))?;
        self.state.logical_clock_ms = now_ms;
        self.flush_persistence();
        self.sync_editors(cx);
        self.sync_live_directory();
        cx.notify();
        Ok(ids)
    }

    pub(super) fn set_doc_default_mode(
        &mut self,
        scope: &DocScope,
        doc_id: &str,
        mode: DocViewMode,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.directory_scope_is_accessible(scope) {
            return Err("The target workspace is not active or accessible.".into());
        }
        if self.is_workspace_readonly() {
            return Err("This workspace is read-only.".into());
        }
        let Some(entry) = self.state.store.get_doc(doc_id) else {
            return Err("The target document does not exist.".into());
        };
        if !self.can_edit_doc(doc_id) {
            return Err("This document cannot be modified.".into());
        }
        let target_mode = view_mode_to_doc_mode(mode);
        if entry.meta.default_mode == target_mode {
            return Ok(());
        }
        if !self.state.store.set_doc_default_mode(doc_id, target_mode) {
            return Err("Failed to persist the document default mode.".into());
        }
        self.flush_persistence();
        self.sync_editors(cx);
        self.sync_live_directory();
        cx.notify();
        Ok(())
    }

    pub(super) fn read_doc_sync_status(&self, scope: &DocScope, doc_id: &str) -> DocSyncStatus {
        if !self.directory_scope_is_accessible(scope) {
            return DocSyncStatus::Unavailable;
        }
        let Some(account) = scope.account.as_ref() else {
            return DocSyncStatus::Synced;
        };
        let active_shell_id = &self.state.store.active_workspace().id;
        let Some(binding) = self.cloud.binding.as_ref().filter(|binding| {
            binding.shell_id == *active_shell_id
                && binding.scope == *account
                && binding.remote_id == scope.workspace_id
        }) else {
            return DocSyncStatus::Unavailable;
        };
        eval_cloud_doc_sync_status(&binding.session, doc_id)
    }

    pub(super) fn sync_live_directory(&self) {
        if !self.contributions.directory_used.get() {
            return;
        }
        let (account, workspace_id) = self.active_workspace_scope_parts();
        let accessible = self.workspace_is_accessible_parts(account, workspace_id);
        let meta_rev = self.state.store.derived.meta_rev;
        let active_session = if accessible && let Some(account) = account {
            let active_shell_id = &self.state.store.active_workspace().id;
            self.cloud
                .binding
                .as_ref()
                .filter(|binding| {
                    binding.shell_id == *active_shell_id
                        && binding.scope == *account
                        && binding.remote_id == workspace_id
                })
                .map(|binding| &binding.session)
        } else {
            None
        };
        let mut live = self.contributions.live_directory.borrow_mut();
        let same_session = match (live.cloud_session.as_ref(), active_session) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_session {
            live.cloud_session = active_session.cloned();
        }
        if accessible {
            let store = &self.state.store;
            let views = store.views();
            if !live
                .group_views
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, &views))
            {
                live.tags = collect_tags(&views);
                live.collections = collect_collections(store, &views);
                live.group_views = Some(views);
            }
        } else {
            live.tags.clear();
            live.collections.clear();
            live.group_views = None;
        }
        if live.meta_rev == Some(meta_rev)
            && live.account.as_ref() == account
            && live.workspace_id == workspace_id
            && live.accessible == accessible
        {
            return;
        }
        live.account = account.cloned();
        live.workspace_id.clear();
        live.workspace_id.push_str(workspace_id);
        live.meta_rev = Some(meta_rev);
        live.accessible = accessible;
        live.docs.clear();
        if accessible {
            let store = &self.state.store;
            live.docs.extend(selectable_docs(store, &store.views()));
        }
    }
}

fn selectable_docs<'a>(
    store: &'a DesktopDocStore,
    views: &'a DocViews,
) -> impl Iterator<Item = DocDirectoryEntry> + 'a {
    views
        .explorer
        .iter()
        .filter_map(|id| store.get_doc(id))
        .map(|doc| DocDirectoryEntry {
            doc_id: doc.meta.id.clone(),
            title: doc.meta.title.clone(),
            primary_mode: doc_mode_to_view_mode(doc.meta.default_mode),
        })
}

fn collect_tags(views: &DocViews) -> Vec<TagDirectoryEntry> {
    views
        .tags
        .iter()
        .map(|tag| TagDirectoryEntry {
            id: tag.definition.id.clone(),
            name: tag.definition.name.clone(),
            color: (!tag.definition.color.is_empty()).then(|| tag.definition.color.clone()),
            doc_ids: tag.explorer_docs().cloned().collect(),
        })
        .collect()
}

fn collect_collections(store: &DesktopDocStore, views: &DocViews) -> Vec<CollectionDirectoryEntry> {
    store
        .collections
        .iter()
        .enumerate()
        .map(|(index, collection)| CollectionDirectoryEntry {
            id: collection.id.clone(),
            name: collection.name.clone(),
            doc_ids: views.collection_ids(store, index).to_vec(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use std::sync::{Arc, Mutex};

    use affine_client::{
        AccountAccess, EditorDocMode, HostKind, MemoryHostBridge, WorkspaceSession,
        remote::{
            DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult, RemoteWorkspace,
        },
    };
    use affine_store::{
        AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocDiff, PeerSyncEvent,
        PeerSyncState,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, WindowContributions, WorkspaceKind,
        cloud::{CloudBinding, DesktopCloudAccount},
        doc_store::PendingUpdates,
        editor_host::tests::open_test_shell,
    };

    #[test]
    fn journal_visibility_in_scoped_document_tag_and_collection_pickers() {
        use affine_client::organize::{DropSource, FolderDrop};
        use affine_store::workspace_db::CollectionFilter;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let (directory, scope, tag_id, collection_id, docs) = app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let store = &mut shell.state.store;
                    let tag_id = store
                        .create_tag_with_color("Custom Tag", "#2574a9")
                        .unwrap();
                    let collection_id = store
                        .create_collection_returning_id("Custom Collection")
                        .unwrap();
                    let manual_id = store.create_doc("Manual entry", DocMode::Page, None, 10);
                    let matched_id = store.create_doc("Directory match", DocMode::Page, None, 11);
                    let trashed_id =
                        store.create_doc("Directory match in trash", DocMode::Page, None, 12);
                    let journal_id =
                        store.create_doc("Directory match in journal", DocMode::Page, None, 14);
                    let journal = &mut store.docs.get_mut(&journal_id).unwrap().meta;
                    journal.journal_date = Some("2026-12-01".into());
                    journal.updated_date_ms = None;
                    for id in [&manual_id, &trashed_id, &journal_id] {
                        assert!(
                            store.drop_folder_row(DropSource::Doc(id), FolderDrop::Tag(&tag_id))
                        );
                    }
                    let mut collection = store.collection_record(&collection_id).unwrap();
                    collection.allow_list =
                        vec![manual_id.clone(), trashed_id.clone(), journal_id.clone()];
                    collection.filters.push(CollectionFilter {
                        kind: "system".into(),
                        key: "title".into(),
                        method: "match".into(),
                        value: Some("Directory match".into()),
                    });
                    assert!(store.update_collection(collection));
                    assert!(store.trash_doc(&trashed_id, 13));

                    let scope = shell.doc_scope("");
                    let directory = WindowContributions { shell }.doc_directory();
                    cx.notify();
                    (
                        directory,
                        scope,
                        tag_id,
                        collection_id,
                        [manual_id, matched_id, journal_id],
                    )
                })
                .unwrap()
        });
        let [manual_id, matched_id, journal_id] = docs;
        window.request_frame();
        platform.run_until_parked();

        let read = |scope| {
            app.update(|cx| {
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
            app.update(|cx| {
                let docs = directory.list_docs(&scope, cx);
                assert!(docs.iter().any(|doc| doc.doc_id == manual_id));
                assert!(!docs.iter().any(|doc| doc.doc_id == journal_id));
                assert!(
                    directory
                        .query_docs(&scope, "Directory match in journal", 10, cx)
                        .iter()
                        .all(|doc| doc.doc_id != journal_id)
                );
            });
            assert!(tags.contains(&TagDirectoryEntry {
                id: tag_id.clone(),
                name: "Custom Tag".into(),
                color: Some("#2574a9".into()),
                doc_ids: vec![manual_id.clone()],
            }));
            let collection = collections
                .iter()
                .find(|entry| entry.id == collection_id)
                .unwrap();
            assert_eq!(collection.name, "Custom Collection");
            let mut doc_ids = collection.doc_ids.clone();
            doc_ids.sort();
            let mut expected = [manual_id.clone(), matched_id.clone()];
            expected.sort();
            assert_eq!(doc_ids, expected);
            assert_eq!(read(&foreign_scope), (Vec::new(), Vec::new()));
        }
        directory.live.borrow().rendering.set(false);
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
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let dir_slot: Rc<RefCell<Option<ShellDocDirectory>>> = Rc::default();
        let dir_cb = dir_slot.clone();

        let (local_scope, local_doc_id) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let slots = WindowContributions { shell };
                    *dir_cb.borrow_mut() = Some(slots.doc_directory());
                    let scope = shell.doc_scope("");
                    let doc_id = shell.state.store.visible_docs().first().unwrap().id.clone();
                    (scope, doc_id)
                })
                .unwrap()
        });
        let dir = dir_slot.borrow().clone().unwrap();

        // Local offline workspace documents are always synced; invalid/other scopes are unavailable.
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&local_scope, &local_doc_id, cx)),
            DocSyncStatus::Synced
        );
        assert!(app.update(|cx| dir.is_doc_synced(&local_scope, &local_doc_id, cx)));
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&local_scope, "", cx)),
            DocSyncStatus::Unavailable
        );
        let wrong_scope = DocScope {
            account: None,
            workspace_id: "ws-other".into(),
            doc_id: String::new(),
        };
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&wrong_scope, &local_doc_id, cx)),
            DocSyncStatus::Unavailable
        );

        // Mount a cloud workspace with a bound `WorkspaceSession` and drive one doc from Syncing -> Synced.
        let account = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user-sync".into(),
        };
        let net = Arc::new(Mutex::new(MockNet::default()));
        let (cloud_scope, session, cloud_doc_id) = app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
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
                    let session = Arc::new(Mutex::new(sess));
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-sync".into(),
                                name: "Cloud".into(),
                                read_only: false,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-sync".into(),
                        shell_id: ws_id,
                        session: session.clone(),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    cx.notify();
                    (shell.doc_scope(""), session, doc_id)
                })
                .unwrap()
        });
        window.request_frame();
        platform.run_until_parked();

        // Unpushed cloud document reports `Syncing`.
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Syncing
        );
        assert!(!app.update(|cx| dir.is_doc_synced(&cloud_scope, &cloud_doc_id, cx)));

        // Bring peer Ready and acknowledge the queued pushes -> transitions to `Synced`.
        {
            let mut guard = net.lock().unwrap();
            guard.ready = true;
            guard.events.push(PeerSyncEvent::Ready);
        }
        let mut host = MemoryHostBridge::new(HostKind::Native, "sync-test");
        {
            let mut sess = session.lock().unwrap();
            sess.on_tick(&mut host, ORIGIN, 3).unwrap();
            sess.on_tick(&mut host, ORIGIN, 4).unwrap();
            let sent = std::mem::take(&mut net.lock().unwrap().sent);
            assert!(!sent.is_empty());
            net.lock()
                .unwrap()
                .events
                .extend(sent.into_iter().map(|receipt| PeerSyncEvent::Committed {
                    receipt,
                    timestamp_ms: 12,
                }));
            sess.on_tick(&mut host, ORIGIN, 5).unwrap();
        }
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Synced
        );
        assert!(app.update(|cx| dir.is_doc_synced(&cloud_scope, &cloud_doc_id, cx)));

        // Removing the cloud binding transitions status to `Unavailable`.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.cloud.binding = None;
                    cx.notify();
                })
                .unwrap()
        });
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, &cloud_doc_id, cx)),
            DocSyncStatus::Unavailable
        );
    }

    #[test]
    fn doc_directory_cloud_sync_status_handles_unopened_dirty_and_render_contention() {
        const ORIGIN: &str = "https://sync.example";
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let dir_slot: Rc<RefCell<Option<ShellDocDirectory>>> = Rc::default();
        let dir_cb = dir_slot.clone();

        let account = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: "user-sync".into(),
        };
        let net = Arc::new(Mutex::new(MockNet::default()));
        let (cloud_scope, session) = app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let slots = WindowContributions { shell };
                    *dir_cb.borrow_mut() = Some(slots.doc_directory());
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let mut sess = WorkspaceSession::new(
                        "remote-unopened",
                        "user-sync",
                        2,
                        HostKind::Native,
                        "sync-test",
                        ORIGIN,
                        1,
                    )
                    .unwrap();
                    sess.bind_document_peer(Box::new(MockPeer(net.clone())))
                        .unwrap();
                    let session = Arc::new(Mutex::new(sess));
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-unopened".into(),
                                name: "Cloud".into(),
                                read_only: false,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-unopened".into(),
                        shell_id: ws_id,
                        session: session.clone(),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    cx.notify();
                    (shell.doc_scope(""), session)
                })
                .unwrap()
        });
        let dir = dir_slot.borrow().clone().unwrap();
        window.request_frame();
        platform.run_until_parked();

        let unopened_doc = "remote-existing-doc";

        // Offline peer -> Syncing.
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, unopened_doc, cx)),
            DocSyncStatus::Syncing
        );

        // Bring peer Ready and complete root + db$docProperties initial sync -> unopened doc is Synced.
        {
            let mut guard = net.lock().unwrap();
            guard.ready = true;
            guard.events.push(PeerSyncEvent::Ready);
        }
        let mut host = MemoryHostBridge::new(HostKind::Native, "sync-test");
        {
            let mut sess = session.lock().unwrap();
            sess.on_tick(&mut host, ORIGIN, 3).unwrap();
            sess.on_tick(&mut host, ORIGIN, 4).unwrap();
        }
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, unopened_doc, cx)),
            DocSyncStatus::Synced
        );
        assert!(app.update(|cx| dir.is_doc_synced(&cloud_scope, unopened_doc, cx)));

        // Unhydrated local delta on an unopened doc -> Syncing.
        let dirty_unopened = "dirty-unopened-doc";
        {
            let mut sess = session.lock().unwrap();
            sess.merge_local_doc_update(dirty_unopened, &[1, 2, 3], 5)
                .unwrap();
        }
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, dirty_unopened, cx)),
            DocSyncStatus::Syncing
        );

        // Unacked restored push on an unopened doc -> Syncing.
        let unacked_unopened = "unacked-unopened-doc";
        {
            let mut sess = session.lock().unwrap();
            sess.restore_doc_pushes(unacked_unopened, None, &[1], &[]);
        }
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, unacked_unopened, cx)),
            DocSyncStatus::Syncing
        );

        // Render-path check: reads cached cloud_session in O(1) and returns Syncing on try_lock contention.
        dir.live.borrow().rendering.set(true);
        assert_eq!(
            app.update(|cx| dir.doc_sync_status(&cloud_scope, unopened_doc, cx)),
            DocSyncStatus::Synced
        );
        {
            let _held = session.lock().unwrap();
            assert_eq!(
                app.update(|cx| dir.doc_sync_status(&cloud_scope, unopened_doc, cx)),
                DocSyncStatus::Syncing
            );
        }
        dir.live.borrow().rendering.set(false);
    }

    #[test]
    fn create_doc_with_markdown_writes_title_and_blocks_without_navigating() {
        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{ListType, ParagraphType},
        };

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, nav, scope, initial_route) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let slots = WindowContributions { shell };
                    let dir = slots.doc_directory();
                    let nav = slots.navigation();
                    let scope = shell.doc_scope("");
                    let route = shell.state.split.active().active_route().clone();
                    (dir, nav, scope, route)
                })
                .unwrap()
        });

        let cases = [
            (
                "normal",
                "Meeting Notes",
                "First paragraph\n\nSecond paragraph",
                "Meeting Notes",
                vec!["First paragraph", "Second paragraph"],
            ),
            ("empty title and empty markdown", "", "", "", vec![""]),
            (
                "explicit title preserves leading h1",
                "Explicit Title",
                "# Section One\n\nBody text",
                "Explicit Title",
                vec!["Section One", "Body text"],
            ),
            (
                "rich markdown blocks",
                "Technical Spec",
                "## Heading Two\n\n- Bullet item\n- [x] Done item\n\n```rust\nfn answer() -> u32 { 42 }\n```\n\nSee [AFFiNE](https://affine.pro).",
                "Technical Spec",
                vec![
                    "Heading Two",
                    "Bullet item",
                    "Done item",
                    "fn answer() -> u32 { 42 }",
                    "See AFFiNE.",
                ],
            ),
        ];

        let mut last_doc_id = String::new();
        for (label, title, markdown, expected_title, expected_texts) in cases {
            let doc_id = app
                .update(|cx| dir.create_doc_with_markdown(&scope, title, markdown, cx))
                .unwrap_or_else(|err| panic!("{label}: expected Ok, got Err({err})"));
            assert!(!doc_id.is_empty(), "{label}");
            last_doc_id = doc_id.clone();

            app.update(|cx| {
                // Directory lists the newly created doc immediately without waiting for a frame.
                let listed = dir.list_docs(&scope, cx);
                let listed_entry = listed
                    .iter()
                    .find(|entry| entry.doc_id == doc_id)
                    .unwrap_or_else(|| panic!("{label}: doc missing from directory"));
                assert_eq!(listed_entry.title, expected_title, "{label}");
                assert_eq!(listed_entry.primary_mode, DocViewMode::Page, "{label}");

                handle
                    .update(cx, |shell, _, _| {
                        // Creating does not force navigation away from the current route.
                        assert_eq!(
                            shell.state.split.active().active_route(),
                            &initial_route,
                            "{label}"
                        );
                        let entry = shell.state.store.get_doc(&doc_id).expect("stored doc");
                        assert_eq!(entry.meta.title, expected_title, "{label}");
                        let snapshot = entry.snapshot();
                        assert_eq!(snapshot.title(), expected_title, "{label}");
                        let root = snapshot.root.as_ref().expect("page root");
                        let note = root
                            .children
                            .iter()
                            .find(|node| node.id == entry.note_id)
                            .expect("note block");
                        let actual_texts: Vec<String> = note
                            .children
                            .iter()
                            .map(|node| match &node.content {
                                BlockContent::Paragraph { text, .. }
                                | BlockContent::List { text, .. } => text.plain.clone(),
                                BlockContent::Code { text, .. } => text.clone(),
                                other => format!("{other:?}"),
                            })
                            .collect();
                        assert_eq!(actual_texts, expected_texts, "{label}");

                        if label == "rich markdown blocks" {
                            assert!(matches!(
                                &note.children[0].content,
                                BlockContent::Paragraph {
                                    kind: ParagraphType::H2,
                                    ..
                                }
                            ));
                            assert!(matches!(
                                &note.children[1].content,
                                BlockContent::List {
                                    kind: ListType::Bulleted,
                                    ..
                                }
                            ));
                            assert!(matches!(
                                &note.children[2].content,
                                BlockContent::List {
                                    kind: ListType::Todo,
                                    checked: true,
                                    ..
                                }
                            ));
                            assert!(matches!(
                                &note.children[3].content,
                                BlockContent::Code { language, .. } if language == "rust"
                            ));
                            if let BlockContent::Paragraph { text, .. } = &note.children[4].content
                            {
                                assert!(
                                    text.delta.iter().any(|op| matches!(
                                        op,
                                        y_octo::TextDeltaOp::Insert {
                                            format: Some(attrs),
                                            ..
                                        } if attrs.get("link")
                                            == Some(&y_octo::Any::String(
                                                "https://affine.pro".into()
                                            ))
                                    )),
                                    "expected link attribute on AFFiNE delta op"
                                );
                            } else {
                                panic!("expected paragraph with link");
                            }
                        }
                    })
                    .unwrap();
            });
        }

        // Caller can open the created document explicitly through ShellNavigation.
        assert!(app.update(|cx| nav.open_doc(&last_doc_id, cx)));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(
                        shell.state.split.active().active_route(),
                        &crate::DesktopRoute::Doc(last_doc_id.clone())
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn create_doc_with_markdown_rejects_readonly_bad_scope_render_and_invalid_markdown_atomically()
    {
        use affine_store::{
            sqlite::SqliteDocStorage,
            workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb},
        };
        use blocksuite_playground_doc::client_id_from_seed;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, active_scope) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                    )
                })
                .unwrap()
        });

        let doc_count = |app: &ui::ApplicationHandle| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| shell.state.store.docs.len())
                    .unwrap()
            })
        };
        let before_count = doc_count(&app);

        // 1. Foreign workspace scope rejected.
        let mut wrong_scope = active_scope.clone();
        wrong_scope.workspace_id = "other-workspace".into();
        assert!(
            app.update(|cx| dir.create_doc_with_markdown(&wrong_scope, "Title", "Body", cx))
                .is_err()
        );
        assert_eq!(doc_count(&app), before_count);

        // 2. Render re-entrancy rejected.
        dir.live.borrow().rendering.set(true);
        assert!(
            app.update(|cx| dir.create_doc_with_markdown(&active_scope, "Title", "Body", cx))
                .is_err()
        );
        dir.live.borrow().rendering.set(false);
        assert_eq!(doc_count(&app), before_count);

        // 3. Invalid Markdown (nesting depth exceeds MAX_BLOCK_DEPTH) rejected atomically.
        let deep_markdown = (0..=blocksuite_playground_doc::read::MAX_BLOCK_DEPTH)
            .map(|depth| format!("{}- level {depth}", "  ".repeat(depth)))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            app.update(|cx| dir.create_doc_with_markdown(
                &active_scope,
                "Deep",
                &deep_markdown,
                cx
            ))
            .is_err()
        );
        assert_eq!(doc_count(&app), before_count);

        // 4. Read-only cloud workspace rejected atomically.
        let account = AccountScope {
            origin: CanonicalOrigin::parse("https://ro.example").unwrap(),
            user_id: "reader".into(),
        };
        let cloud_scope = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let sess = WorkspaceSession::new(
                        "remote-ro",
                        "reader",
                        1,
                        HostKind::Native,
                        "ro-test",
                        "https://ro.example",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-ro".into(),
                                name: "ReadOnly Cloud".into(),
                                read_only: true,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell
                        .cloud
                        .mounted_keys
                        .insert((account.clone(), "remote-ro".into()), ws_id.clone());
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-ro".into(),
                        shell_id: ws_id,
                        session: Arc::new(Mutex::new(sess)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    shell.doc_scope("")
                })
                .unwrap()
        });
        assert!(
            app.update(|cx| dir.create_doc_with_markdown(&cloud_scope, "Blocked", "Body", cx))
                .is_err()
        );
        assert_eq!(doc_count(&app), before_count);

        // 5. Read-only SQLite workspace rejected atomically.
        let temp_dir =
            std::env::temp_dir().join(format!("affine-doc-dir-ro-sqlite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("ro.affine");
        let mut ws_db = WorkspaceDb::new("ws-ro-sqlite", LOCAL_USER_ID, client_id_from_seed(77));
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-existing"), "Existing", 1_000)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-ro-sqlite").await.unwrap();
            storage
                .push_update(
                    "ws-ro-sqlite",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_000,
                )
                .await
                .unwrap();
            storage.checkpoint().await.unwrap();
            storage.close().await;
        });
        let (ro_store, _) = DesktopDocStore::open_sqlite_file(&db_path).unwrap();
        assert!(ro_store.is_readonly_sqlite());
        let ro_state =
            DesktopAppState::from_doc_store_in_memory(ro_store, ThemeMode::Light, "2026-12-02");
        let (_, ro_app, ro_handle, _) = open_test_shell(ro_state, 1280, 800);
        let (ro_dir, ro_scope, ro_before) = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                        shell.state.store.docs.len(),
                    )
                })
                .unwrap()
        });
        assert!(
            ro_app
                .update(|cx| ro_dir.create_doc_with_markdown(&ro_scope, "Blocked", "Body", cx))
                .is_err()
        );
        let ro_after = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| shell.state.store.docs.len())
                .unwrap()
        });
        assert_eq!(ro_after, ro_before);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn create_doc_with_markdown_rolls_back_bound_session_on_push_failure_and_preserves_existing_docs()
     {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use affine_client::{SqliteWorkspaceStore, remote::RemoteError};
        use affine_store::address::{DocRoute, WorkspaceResource};

        struct FaultPeer {
            fail_on_page_push: Arc<AtomicBool>,
            push_count: Arc<AtomicUsize>,
        }

        impl DocumentPeer for FaultPeer {
            fn state(&self) -> PeerSyncState {
                PeerSyncState::Ready
            }
            fn pending_pushes(&self) -> usize {
                0
            }
            fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
                self.push_count.fetch_add(1, Ordering::Relaxed);
                // Reject page pushes while fault is armed, so root metadata write succeeds first
                // and `merge_local_doc_update` fails afterwards.
                if self.fail_on_page_push.load(Ordering::Relaxed)
                    && matches!(
                        update.address.route,
                        DocRoute::Workspace {
                            resource: WorkspaceResource::Page(_),
                            ..
                        }
                    )
                {
                    return Err(RemoteError::TransientNetwork);
                }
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
                Vec::new()
            }
            fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                None
            }
        }

        let temp_dir = std::env::temp_dir().join(format!(
            "affine-doc-dir-bound-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let ws_id = state.store.active_workspace().id.clone();
        let fail_on_page_push = Arc::new(AtomicBool::new(true));
        let push_count = Arc::new(AtomicUsize::new(0));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, existing_id) = rt.block_on(async {
            let sqlite = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let mut session = sqlite
                .load_workspace_session(
                    "tester",
                    101,
                    HostKind::Native,
                    "rollback-test",
                    "https://app.affine.pro",
                    1_000,
                )
                .await
                .unwrap();
            let (existing_summary, existing_updates) = session
                .create_document("Existing Doc", EditorDocMode::Page, None, 1_000)
                .unwrap();
            session.enqueue_pending_persist_updates(existing_updates);
            sqlite
                .flush_session_mutations(&mut session, None, 1_000)
                .await
                .unwrap();
            sqlite.close().await;
            (session, existing_summary.id.as_str().to_owned())
        });
        let loaded_before = session.loaded_doc_count();
        session
            .bind_document_peer(Box::new(FaultPeer {
                fail_on_page_push: Arc::clone(&fail_on_page_push),
                push_count: Arc::clone(&push_count),
            }))
            .unwrap();
        let shared_session = Arc::new(Mutex::new(session));
        state
            .store
            .bind_writer(crate::doc_store::SessionWriter::new(
                ws_id.clone(),
                Arc::clone(&shared_session),
                PendingUpdates::default(),
                1_000,
            ));

        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, scope) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                    )
                })
                .unwrap()
        });

        // 1. First attempt fails during page push: rollback must leave 0 orphan docs in root,
        //    loaded docs, and SQLite after flush + cold reopen, while keeping `existing_id`.
        let err = app
            .update(|cx| dir.create_doc_with_markdown(&scope, "Should Roll Back", "Body", cx))
            .expect_err("fault-injected page push must fail");
        assert!(!err.is_empty());

        {
            let mut guard = shared_session.lock().unwrap();
            let root_pages = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(root_pages.len(), 1, "no orphan page in session root");
            assert_eq!(root_pages[0].id, existing_id);
            assert_eq!(
                guard.loaded_doc_count(),
                loaded_before,
                "no orphan loaded page in session"
            );
            rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                    .await
                    .unwrap();
                store
                    .flush_session_mutations(&mut guard, None, 2_000)
                    .await
                    .unwrap();
                store.close().await;
            });
        }

        // Cold reopen from SQLite confirms 0 orphan pages survived persistence.
        rt.block_on(async {
            let reopened = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let loaded = reopened
                .load_workspace_session(
                    "tester",
                    102,
                    HostKind::Native,
                    "reopen",
                    "https://app.affine.pro",
                    2_000,
                )
                .await
                .unwrap();
            let pages = loaded
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(pages.len(), 1, "cold reopen must see 0 orphan pages");
            assert_eq!(pages[0].id, existing_id);
            reopened.close().await;
        });

        // 2. Disarm fault and retry: creates exactly 1 new document beside `existing_id`.
        fail_on_page_push.store(false, Ordering::Relaxed);
        let created_id = app
            .update(|cx| dir.create_doc_with_markdown(&scope, "Recovered Doc", "Hello world", cx))
            .expect("retry after peer recovery must succeed");
        assert_ne!(created_id, existing_id);

        {
            let guard = shared_session.lock().unwrap();
            let pages = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(pages.len(), 2, "retry must create exactly one new document");
            assert!(pages.iter().any(|p| p.id == existing_id));
            assert!(
                pages
                    .iter()
                    .any(|p| p.id == created_id && p.title == "Recovered Doc")
            );
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn create_doc_with_markdown_dual_failure_rollback_cold_reopen_leaves_zero_orphans() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use affine_client::{SqliteWorkspaceStore, remote::RemoteError};
        use affine_store::address::{DocRoute, WorkspaceResource};

        struct DualFaultPeer {
            fail_on_page_push: Arc<AtomicBool>,
            fail_next_root_push: Arc<AtomicBool>,
            page_push_failures: Arc<AtomicUsize>,
            rollback_root_push_failures: Arc<AtomicUsize>,
        }

        impl DocumentPeer for DualFaultPeer {
            fn state(&self) -> PeerSyncState {
                if self.fail_next_root_push.load(Ordering::Relaxed) {
                    PeerSyncState::Offline
                } else {
                    PeerSyncState::Ready
                }
            }
            fn pending_pushes(&self) -> usize {
                0
            }
            fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
                match update.address.route {
                    DocRoute::Workspace {
                        resource: WorkspaceResource::Page(_),
                        ..
                    } if self.fail_on_page_push.load(Ordering::Relaxed) => {
                        self.page_push_failures.fetch_add(1, Ordering::Relaxed);
                        self.fail_next_root_push.store(true, Ordering::Relaxed);
                        return Err(RemoteError::TransientNetwork);
                    }
                    DocRoute::Workspace {
                        resource: WorkspaceResource::Root,
                        ..
                    } if self.fail_next_root_push.swap(false, Ordering::Relaxed) => {
                        self.rollback_root_push_failures
                            .fetch_add(1, Ordering::Relaxed);
                        return Err(RemoteError::TransientNetwork);
                    }
                    _ => {}
                }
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
                Vec::new()
            }
            fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                None
            }
        }

        let temp_dir = std::env::temp_dir().join(format!(
            "affine-doc-dir-dual-fault-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let ws_id = state.store.active_workspace().id.clone();
        let page_push_failures = Arc::new(AtomicUsize::new(0));
        let rollback_root_push_failures = Arc::new(AtomicUsize::new(0));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, existing_id) = rt.block_on(async {
            let sqlite = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let mut session = sqlite
                .load_workspace_session(
                    "tester",
                    201,
                    HostKind::Native,
                    "dual-fault-test",
                    "https://app.affine.pro",
                    1_000,
                )
                .await
                .unwrap();
            let (existing_summary, existing_updates) = session
                .create_document("Existing Doc", EditorDocMode::Page, None, 1_000)
                .unwrap();
            session.enqueue_pending_persist_updates(existing_updates);
            sqlite
                .flush_session_mutations(&mut session, None, 1_000)
                .await
                .unwrap();
            sqlite.close().await;
            (session, existing_summary.id.as_str().to_owned())
        });
        let loaded_before = session.loaded_doc_count();
        session
            .bind_document_peer(Box::new(DualFaultPeer {
                fail_on_page_push: Arc::new(AtomicBool::new(true)),
                fail_next_root_push: Arc::new(AtomicBool::new(false)),
                page_push_failures: Arc::clone(&page_push_failures),
                rollback_root_push_failures: Arc::clone(&rollback_root_push_failures),
            }))
            .unwrap();
        let shared_session = Arc::new(Mutex::new(session));
        state
            .store
            .bind_writer(crate::doc_store::SessionWriter::new(
                ws_id.clone(),
                Arc::clone(&shared_session),
                PendingUpdates::default(),
                1_000,
            ));

        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, scope) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                    )
                })
                .unwrap()
        });

        let err = app
            .update(|cx| dir.create_doc_with_markdown(&scope, "Dual Fault Doc", "Body", cx))
            .expect_err("dual fault must fail");
        assert!(
            err.contains("Cannot roll back"),
            "expected rollback error context, got: {err}"
        );
        assert_eq!(
            page_push_failures.load(Ordering::Relaxed),
            1,
            "page push fault must trigger once"
        );
        assert_eq!(
            rollback_root_push_failures.load(Ordering::Relaxed),
            1,
            "rollback root push fault must trigger once"
        );

        {
            let mut guard = shared_session.lock().unwrap();
            let root_pages = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(root_pages.len(), 1, "no orphan page in session root");
            assert_eq!(root_pages[0].id, existing_id);
            assert_eq!(
                guard.loaded_doc_count(),
                loaded_before,
                "no orphan loaded page in session"
            );
            rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                    .await
                    .unwrap();
                store
                    .flush_session_mutations(&mut guard, None, 2_000)
                    .await
                    .unwrap();
                store.close().await;
            });
        }

        // Cold reopen from SQLite confirms the compensating root delete persisted despite the
        // rollback root push failure.
        rt.block_on(async {
            let reopened = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let loaded = reopened
                .load_workspace_session(
                    "tester",
                    202,
                    HostKind::Native,
                    "dual-fault-reopen",
                    "https://app.affine.pro",
                    2_000,
                )
                .await
                .unwrap();
            let pages = loaded
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(pages.len(), 1, "cold reopen must see 0 orphan pages");
            assert_eq!(pages[0].id, existing_id);
            reopened.close().await;
        });

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    fn snapshot_json_bytes(
        id: &str,
        title: &str,
        body: &str,
        asset: Option<(&str, usize)>,
    ) -> Vec<u8> {
        let mut children = vec![serde_json::json!({
            "type": "block",
            "id": format!("{id}-p1"),
            "flavour": "affine:paragraph",
            "props": {
                "type": "text",
                "text": {
                    "$blocksuite:internal:text$": true,
                    "delta": [{"insert": body}]
                }
            },
            "children": []
        })];
        if let Some((asset_id, size)) = asset {
            children.push(serde_json::json!({
                "type": "block",
                "id": format!("{id}-att1"),
                "flavour": "affine:attachment",
                "props": {
                    "name": "payload.bin",
                    "size": size,
                    "type": "application/octet-stream",
                    "sourceId": asset_id
                },
                "children": []
            }));
        }
        let snapshot = serde_json::json!({
            "type": "page",
            "meta": {
                "id": id,
                "title": title,
                "createDate": 1_765_000_000_000_i64,
                "tags": []
            },
            "blocks": {
                "type": "block",
                "id": id,
                "flavour": "affine:page",
                "props": {
                    "title": {
                        "$blocksuite:internal:text$": true,
                        "delta": [{"insert": title}]
                    }
                },
                "children": [{
                    "type": "block",
                    "id": format!("{id}-note"),
                    "flavour": "affine:note",
                    "props": {},
                    "children": children
                }]
            }
        });
        serde_json::to_vec(&snapshot).unwrap()
    }

    #[test]
    fn import_zip_bytes_imports_single_blob_and_multi_doc_archives_in_order_without_navigating() {
        use affine_store::blob::compute_blob_key;
        use blocksuite_playground_doc::read::BlockContent;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, nav, scope, initial_route, ws_id) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let slots = WindowContributions { shell };
                    (
                        slots.doc_directory(),
                        slots.navigation(),
                        shell.doc_scope(""),
                        shell.state.split.active().active_route().clone(),
                        shell.state.store.active_workspace().id.clone(),
                    )
                })
                .unwrap()
        });

        // 1. Single-doc ZIP without blobs.
        let single_zip = crate::import_export::write_test_zip(vec![(
            "single.snapshot.json".into(),
            snapshot_json_bytes("single-src", "Single Template", "Single body", None),
        )])
        .unwrap();
        let single_ids = app
            .update(|cx| dir.import_zip_bytes(&scope, &single_zip, cx))
            .expect("single-doc zip import");
        assert_eq!(single_ids.len(), 1);

        // 2. Single-doc ZIP with an attachment blob.
        let payload = b"template attachment payload".to_vec();
        let expected_blob_key = compute_blob_key(&payload);
        let blob_zip = crate::import_export::write_test_zip(vec![
            (
                "with-blob.snapshot.json".into(),
                snapshot_json_bytes(
                    "blob-src",
                    "Template With Blob",
                    "Has attachment",
                    Some(("asset-1", payload.len())),
                ),
            ),
            ("assets/asset-1.bin".into(), payload.clone()),
        ])
        .unwrap();
        let blob_ids = app
            .update(|cx| dir.import_zip_bytes(&scope, &blob_zip, cx))
            .expect("single-doc zip with blob import");
        assert_eq!(blob_ids.len(), 1);

        // 3. Multi-doc ZIP preserving import order.
        let multi_zip = crate::import_export::write_test_zip(vec![
            (
                "01-first.snapshot.json".into(),
                snapshot_json_bytes("multi-1", "First Doc", "Body one", None),
            ),
            (
                "02-second.snapshot.json".into(),
                snapshot_json_bytes("multi-2", "Second Doc", "Body two", None),
            ),
        ])
        .unwrap();
        let multi_ids = app
            .update(|cx| dir.import_zip_bytes(&scope, &multi_zip, cx))
            .expect("multi-doc zip import");
        assert_eq!(multi_ids.len(), 2);
        assert_ne!(multi_ids[0], multi_ids[1]);

        app.update(|cx| {
            let listed = dir.list_docs(&scope, cx);
            for (id, expected_title) in [
                (&single_ids[0], "Single Template"),
                (&blob_ids[0], "Template With Blob"),
                (&multi_ids[0], "First Doc"),
                (&multi_ids[1], "Second Doc"),
            ] {
                let entry = listed
                    .iter()
                    .find(|item| item.doc_id == *id)
                    .unwrap_or_else(|| panic!("imported doc {id} missing from directory"));
                assert_eq!(entry.title, expected_title);
            }
            handle
                .update(cx, |shell, _, _| {
                    // Importing does not change the active route.
                    assert_eq!(shell.state.split.active().active_route(), &initial_route);
                    let blobs = shell.editor_host.workspace_blobs_snapshot(&ws_id);
                    assert_eq!(blobs.get(&expected_blob_key), Some(&payload));

                    let first_doc = shell.state.store.get_doc(&multi_ids[0]).unwrap();
                    let second_doc = shell.state.store.get_doc(&multi_ids[1]).unwrap();
                    assert_eq!(first_doc.meta.title, "First Doc");
                    assert_eq!(second_doc.meta.title, "Second Doc");
                    let first_snap = first_doc.snapshot();
                    let first_note = first_snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|n| n.id == first_doc.note_id)
                        .unwrap();
                    assert!(matches!(
                        &first_note.children[0].content,
                        BlockContent::Paragraph { text, .. } if text.plain == "Body one"
                    ));
                })
                .unwrap();
        });

        // Caller can open the first imported doc via ShellNavigation.
        assert!(app.update(|cx| nav.open_doc(&multi_ids[0], cx)));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(
                        shell.state.split.active().active_route(),
                        &crate::DesktopRoute::Doc(multi_ids[0].clone())
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn import_zip_bytes_rejects_corrupt_readonly_bad_scope_and_render_atomically() {
        use affine_store::{
            sqlite::SqliteDocStorage,
            workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb},
        };
        use blocksuite_playground_doc::client_id_from_seed;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, active_scope) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                    )
                })
                .unwrap()
        });

        let valid_zip = crate::import_export::write_test_zip(vec![(
            "valid.snapshot.json".into(),
            snapshot_json_bytes("valid-src", "Valid", "Body", None),
        )])
        .unwrap();
        let empty_zip = crate::import_export::write_test_zip(Vec::new()).unwrap();

        let doc_count = |app: &ui::ApplicationHandle| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| shell.state.store.docs.len())
                    .unwrap()
            })
        };
        let before_count = doc_count(&app);

        // 1. Foreign workspace scope rejected.
        let mut wrong_scope = active_scope.clone();
        wrong_scope.workspace_id = "other-workspace".into();
        assert!(
            app.update(|cx| dir.import_zip_bytes(&wrong_scope, &valid_zip, cx))
                .is_err()
        );
        assert_eq!(doc_count(&app), before_count);

        // 2. Render re-entrancy rejected.
        dir.live.borrow().rendering.set(true);
        assert!(
            app.update(|cx| dir.import_zip_bytes(&active_scope, &valid_zip, cx))
                .is_err()
        );
        dir.live.borrow().rendering.set(false);
        assert_eq!(doc_count(&app), before_count);

        // 3. Corrupted / non-ZIP / empty ZIP payloads rejected atomically.
        for bad_bytes in [
            b"not a zip at all".as_slice(),
            b"PK\x03\x04truncated-zip".as_slice(),
            empty_zip.as_slice(),
        ] {
            assert!(
                app.update(|cx| dir.import_zip_bytes(&active_scope, bad_bytes, cx))
                    .is_err()
            );
            assert_eq!(doc_count(&app), before_count);
        }

        // 4. Read-only cloud workspace rejected atomically.
        let account = AccountScope {
            origin: CanonicalOrigin::parse("https://ro-zip.example").unwrap(),
            user_id: "reader".into(),
        };
        let cloud_scope = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let sess = WorkspaceSession::new(
                        "remote-ro-zip",
                        "reader",
                        1,
                        HostKind::Native,
                        "ro-zip-test",
                        "https://ro-zip.example",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-ro-zip".into(),
                                name: "ReadOnly Cloud".into(),
                                read_only: true,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell
                        .cloud
                        .mounted_keys
                        .insert((account.clone(), "remote-ro-zip".into()), ws_id.clone());
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-ro-zip".into(),
                        shell_id: ws_id,
                        session: Arc::new(Mutex::new(sess)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    shell.doc_scope("")
                })
                .unwrap()
        });
        assert!(
            app.update(|cx| dir.import_zip_bytes(&cloud_scope, &valid_zip, cx))
                .is_err()
        );
        assert_eq!(doc_count(&app), before_count);

        // 5. Read-only SQLite workspace rejected atomically.
        let temp_dir = std::env::temp_dir().join(format!(
            "affine-doc-dir-zip-ro-sqlite-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("ro.affine");
        let mut ws_db =
            WorkspaceDb::new("ws-ro-zip-sqlite", LOCAL_USER_ID, client_id_from_seed(78));
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-existing"), "Existing", 1_000)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-ro-zip-sqlite").await.unwrap();
            storage
                .push_update(
                    "ws-ro-zip-sqlite",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_000,
                )
                .await
                .unwrap();
            storage.checkpoint().await.unwrap();
            storage.close().await;
        });
        let (ro_store, _) = DesktopDocStore::open_sqlite_file(&db_path).unwrap();
        assert!(ro_store.is_readonly_sqlite());
        let ro_state =
            DesktopAppState::from_doc_store_in_memory(ro_store, ThemeMode::Light, "2026-12-02");
        let (_, ro_app, ro_handle, _) = open_test_shell(ro_state, 1280, 800);
        let (ro_dir, ro_scope, ro_before) = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                        shell.state.store.docs.len(),
                    )
                })
                .unwrap()
        });
        assert!(
            ro_app
                .update(|cx| ro_dir.import_zip_bytes(&ro_scope, &valid_zip, cx))
                .is_err()
        );
        let ro_after = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| shell.state.store.docs.len())
                .unwrap()
        });
        assert_eq!(ro_after, ro_before);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn import_zip_bytes_rolls_back_multi_doc_bound_session_on_push_failure_with_zero_orphans() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use affine_client::{SqliteWorkspaceStore, remote::RemoteError};
        use affine_store::address::{DocRoute, WorkspaceResource};

        struct SecondPageFaultPeer {
            armed: Arc<AtomicBool>,
            page_pushes: Arc<AtomicUsize>,
        }

        impl DocumentPeer for SecondPageFaultPeer {
            fn state(&self) -> PeerSyncState {
                PeerSyncState::Ready
            }
            fn pending_pushes(&self) -> usize {
                0
            }
            fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
                if self.armed.load(Ordering::Relaxed)
                    && matches!(
                        update.address.route,
                        DocRoute::Workspace {
                            resource: WorkspaceResource::Page(_),
                            ..
                        }
                    )
                {
                    // Let the first imported document succeed and fail on the second document's
                    // page push so reverse-order batch rollback is exercised.
                    let n = self.page_pushes.fetch_add(1, Ordering::Relaxed) + 1;
                    if n == 2 {
                        return Err(RemoteError::TransientNetwork);
                    }
                }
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
                Vec::new()
            }
            fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
                Ok(())
            }
            fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
                None
            }
        }

        let temp_dir = std::env::temp_dir().join(format!(
            "affine-doc-dir-zip-bound-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let ws_id = state.store.active_workspace().id.clone();
        let armed = Arc::new(AtomicBool::new(true));
        let page_pushes = Arc::new(AtomicUsize::new(0));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, existing_id) = rt.block_on(async {
            let sqlite = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let mut session = sqlite
                .load_workspace_session(
                    "tester",
                    301,
                    HostKind::Native,
                    "zip-rollback-test",
                    "https://app.affine.pro",
                    1_000,
                )
                .await
                .unwrap();
            let (existing_summary, existing_updates) = session
                .create_document("Existing Doc", EditorDocMode::Page, None, 1_000)
                .unwrap();
            session.enqueue_pending_persist_updates(existing_updates);
            sqlite
                .flush_session_mutations(&mut session, None, 1_000)
                .await
                .unwrap();
            sqlite.close().await;
            (session, existing_summary.id.as_str().to_owned())
        });
        let loaded_before = session.loaded_doc_count();
        session
            .bind_document_peer(Box::new(SecondPageFaultPeer {
                armed: Arc::clone(&armed),
                page_pushes: Arc::clone(&page_pushes),
            }))
            .unwrap();
        let shared_session = Arc::new(Mutex::new(session));
        state
            .store
            .bind_writer(crate::doc_store::SessionWriter::new(
                ws_id.clone(),
                Arc::clone(&shared_session),
                PendingUpdates::default(),
                1_000,
            ));

        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, scope, store_docs_before) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                        shell.state.store.docs.len(),
                    )
                })
                .unwrap()
        });

        let multi_zip = crate::import_export::write_test_zip(vec![
            (
                "01-first.snapshot.json".into(),
                snapshot_json_bytes("rb-1", "Rollback One", "Body 1", None),
            ),
            (
                "02-second.snapshot.json".into(),
                snapshot_json_bytes("rb-2", "Rollback Two", "Body 2", None),
            ),
        ])
        .unwrap();

        let err = app
            .update(|cx| dir.import_zip_bytes(&scope, &multi_zip, cx))
            .expect_err("second doc page push fault must fail batch");
        assert!(!err.is_empty());
        assert_eq!(page_pushes.load(Ordering::Relaxed), 2);

        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.state.store.docs.len(), store_docs_before);
                })
                .unwrap();
        });

        {
            let mut guard = shared_session.lock().unwrap();
            let root_pages = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(root_pages.len(), 1, "no orphan page in session root");
            assert_eq!(root_pages[0].id, existing_id);
            assert_eq!(
                guard.loaded_doc_count(),
                loaded_before,
                "no orphan loaded page in session"
            );
            rt.block_on(async {
                let store = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                    .await
                    .unwrap();
                store
                    .flush_session_mutations(&mut guard, None, 2_000)
                    .await
                    .unwrap();
                store.close().await;
            });
        }

        // Cold reopen confirms 0 orphan pages survived persistence.
        rt.block_on(async {
            let reopened = SqliteWorkspaceStore::open(&temp_dir, "workspace", "local", &ws_id)
                .await
                .unwrap();
            let loaded = reopened
                .load_workspace_session(
                    "tester",
                    302,
                    HostKind::Native,
                    "zip-rollback-reopen",
                    "https://app.affine.pro",
                    2_000,
                )
                .await
                .unwrap();
            let pages = loaded
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(pages.len(), 1, "cold reopen must see 0 orphan pages");
            assert_eq!(pages[0].id, existing_id);
            reopened.close().await;
        });

        // Disarm fault and retry: both docs import cleanly alongside `existing_id`.
        armed.store(false, Ordering::Relaxed);
        let imported = app
            .update(|cx| dir.import_zip_bytes(&scope, &multi_zip, cx))
            .expect("retry after peer recovery must succeed");
        assert_eq!(imported.len(), 2);

        {
            let guard = shared_session.lock().unwrap();
            let pages = guard
                .directory()
                .lock_directory()
                .db()
                .root()
                .list_pages()
                .unwrap();
            assert_eq!(pages.len(), 3);
            assert!(pages.iter().any(|p| p.id == existing_id));
            assert!(
                pages
                    .iter()
                    .any(|p| p.id == imported[0] && p.title == "Rollback One")
            );
            assert!(
                pages
                    .iter()
                    .any(|p| p.id == imported[1] && p.title == "Rollback Two")
            );
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn set_doc_default_mode_updates_imported_doc_directory_entry_and_open_mode_idempotently() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, nav, scope, initial_route) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let slots = WindowContributions { shell };
                    (
                        slots.doc_directory(),
                        slots.navigation(),
                        shell.doc_scope(""),
                        shell.state.split.active().active_route().clone(),
                    )
                })
                .unwrap()
        });

        let zip = crate::import_export::write_test_zip(vec![(
            "board-template.snapshot.json".into(),
            snapshot_json_bytes("tmpl-edgeless", "Canvas Template", "Starter note", None),
        )])
        .unwrap();
        let ids = app
            .update(|cx| dir.import_zip_bytes(&scope, &zip, cx))
            .expect("zip import must succeed");
        assert_eq!(ids.len(), 1);
        let doc_id = ids[0].clone();

        // Newly imported snapshot starts in Page mode.
        app.update(|cx| {
            let entry = dir
                .list_docs(&scope, cx)
                .into_iter()
                .find(|entry| entry.doc_id == doc_id)
                .expect("imported doc must be listed");
            assert_eq!(entry.primary_mode, DocViewMode::Page);
        });

        // Switch default mode to Edgeless without navigating away from the current route.
        app.update(|cx| dir.set_doc_default_mode(&scope, &doc_id, DocViewMode::Edgeless, cx))
            .expect("setting Edgeless default mode must succeed");
        // Calling again with the same mode is idempotent.
        app.update(|cx| dir.set_doc_default_mode(&scope, &doc_id, DocViewMode::Edgeless, cx))
            .expect("idempotent repeat must return Ok(())");

        app.update(|cx| {
            let entry = dir
                .list_docs(&scope, cx)
                .into_iter()
                .find(|entry| entry.doc_id == doc_id)
                .expect("imported doc must remain listed");
            assert_eq!(entry.primary_mode, DocViewMode::Edgeless);
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.state.split.active().active_route(), &initial_route);
                    assert_eq!(
                        shell
                            .state
                            .store
                            .get_doc(&doc_id)
                            .unwrap()
                            .meta
                            .default_mode,
                        DocMode::Edgeless
                    );
                })
                .unwrap();
        });

        // Opening via ShellNavigation honors the persisted Edgeless default mode.
        assert!(app.update(|cx| nav.open_doc(&doc_id, cx)));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert_eq!(
                        shell.state.split.active().active_route(),
                        &crate::DesktopRoute::Doc(doc_id.clone())
                    );
                    assert_eq!(
                        shell.state.split.active().active_mode(),
                        DocViewMode::Edgeless
                    );
                })
                .unwrap();
        });

        // Switching back to Page updates both store and directory listing, and stays idempotent.
        app.update(|cx| dir.set_doc_default_mode(&scope, &doc_id, DocViewMode::Page, cx))
            .expect("switching back to Page must succeed");
        app.update(|cx| dir.set_doc_default_mode(&scope, &doc_id, DocViewMode::Page, cx))
            .expect("idempotent Page repeat must return Ok(())");
        app.update(|cx| {
            let entry = dir
                .list_docs(&scope, cx)
                .into_iter()
                .find(|entry| entry.doc_id == doc_id)
                .expect("doc must remain listed");
            assert_eq!(entry.primary_mode, DocViewMode::Page);
        });
    }

    #[test]
    fn set_doc_default_mode_rejects_render_bad_scope_readonly_fenced_trashed_and_unknown() {
        use affine_store::{
            sqlite::SqliteDocStorage,
            workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb},
        };
        use blocksuite_playground_doc::client_id_from_seed;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let (dir, active_scope, doc_id, trashed_id) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let doc_id =
                        shell
                            .state
                            .store
                            .create_doc("Editable Doc", DocMode::Page, None, 100);
                    let trashed_id =
                        shell
                            .state
                            .store
                            .create_doc("Trashed Doc", DocMode::Page, None, 101);
                    assert!(shell.state.store.trash_doc(&trashed_id, 102));
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                        doc_id,
                        trashed_id,
                    )
                })
                .unwrap()
        });

        let doc_mode = |app: &ui::ApplicationHandle, id: &str| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        shell.state.store.get_doc(id).unwrap().meta.default_mode
                    })
                    .unwrap()
            })
        };

        // 1. Render re-entrancy rejected.
        dir.live.borrow().rendering.set(true);
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &active_scope,
                &doc_id,
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        dir.live.borrow().rendering.set(false);
        assert_eq!(doc_mode(&app, &doc_id), DocMode::Page);

        // 2. Wrong workspace scope rejected.
        let mut wrong_scope = active_scope.clone();
        wrong_scope.workspace_id = "other-workspace".into();
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &wrong_scope,
                &doc_id,
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        assert_eq!(doc_mode(&app, &doc_id), DocMode::Page);

        // 3. Unknown doc_id and empty doc_id rejected.
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &active_scope,
                "no-such-doc",
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        assert!(
            app.update(|cx| dir.set_doc_default_mode(&active_scope, "", DocViewMode::Edgeless, cx))
                .is_err()
        );

        // 4. Trashed document rejected.
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &active_scope,
                &trashed_id,
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        assert_eq!(doc_mode(&app, &trashed_id), DocMode::Page);

        // 5. Cloud viewer (read_only) workspace rejected.
        let account = AccountScope {
            origin: CanonicalOrigin::parse("https://ro-mode.example").unwrap(),
            user_id: "viewer".into(),
        };
        let cloud_scope = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    shell.state.store.workspaces[shell.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let sess = WorkspaceSession::new(
                        "remote-ro-mode",
                        "viewer",
                        1,
                        HostKind::Native,
                        "ro-mode-test",
                        "https://ro-mode.example",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-ro-mode".into(),
                                name: "ReadOnly Cloud".into(),
                                read_only: true,
                            }],
                        },
                    );
                    shell.cloud.session_epochs.insert(account.clone(), 1);
                    shell
                        .cloud
                        .mounted_keys
                        .insert((account.clone(), "remote-ro-mode".into()), ws_id.clone());
                    shell.cloud.binding = Some(CloudBinding {
                        scope: account.clone(),
                        remote_id: "remote-ro-mode".into(),
                        shell_id: ws_id,
                        session: Arc::new(Mutex::new(sess)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    shell.doc_scope("")
                })
                .unwrap()
        });
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &cloud_scope,
                &doc_id,
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        assert_eq!(doc_mode(&app, &doc_id), DocMode::Page);

        // 6. Write-fenced writable cloud workspace rejected.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.cloud.accounts.get_mut(&account).unwrap().workspaces[0].read_only = false;
                    shell.cloud.set_workspace_write_fenced(
                        account.clone(),
                        "remote-ro-mode".into(),
                        true,
                    );
                })
                .unwrap()
        });
        assert!(
            app.update(|cx| dir.set_doc_default_mode(
                &cloud_scope,
                &doc_id,
                DocViewMode::Edgeless,
                cx
            ))
            .is_err()
        );
        assert_eq!(doc_mode(&app, &doc_id), DocMode::Page);

        // 7. Read-only SQLite workspace rejected.
        let temp_dir = std::env::temp_dir().join(format!(
            "affine-doc-dir-mode-ro-sqlite-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("ro-mode.affine");
        let mut ws_db =
            WorkspaceDb::new("ws-ro-mode-sqlite", LOCAL_USER_ID, client_id_from_seed(88));
        ws_db.initialize_meta().unwrap();
        ws_db
            .create_page(PageIdSource::Explicit("doc-ro-mode"), "Existing", 1_000)
            .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.unwrap();
            storage.set_space_id("ws-ro-mode-sqlite").await.unwrap();
            storage
                .push_update(
                    "ws-ro-mode-sqlite",
                    ws_db.root().encode_update_v1().unwrap(),
                    1_000,
                )
                .await
                .unwrap();
            storage.checkpoint().await.unwrap();
            storage.close().await;
        });
        let (ro_store, _) = DesktopDocStore::open_sqlite_file(&db_path).unwrap();
        assert!(ro_store.is_readonly_sqlite());
        let ro_state =
            DesktopAppState::from_doc_store_in_memory(ro_store, ThemeMode::Light, "2026-12-02");
        let (_, ro_app, ro_handle, _) = open_test_shell(ro_state, 1280, 800);
        let (ro_dir, ro_scope) = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| {
                    (
                        WindowContributions { shell }.doc_directory(),
                        shell.doc_scope(""),
                    )
                })
                .unwrap()
        });
        assert!(
            ro_app
                .update(|cx| ro_dir.set_doc_default_mode(
                    &ro_scope,
                    "doc-ro-mode",
                    DocViewMode::Edgeless,
                    cx
                ))
                .is_err()
        );
        let ro_mode = ro_app.update(|cx| {
            ro_handle
                .update(cx, |shell, _, _| {
                    shell
                        .state
                        .store
                        .get_doc("doc-ro-mode")
                        .unwrap()
                        .meta
                        .default_mode
                })
                .unwrap()
        });
        assert_eq!(ro_mode, DocMode::Page);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
