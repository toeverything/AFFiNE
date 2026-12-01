//! Live workspace multi-document store backed by `affine-store` (`WorkspaceDirectory`)
//! and `blocksuite-playground-doc` (`PageDocSession`) CRDT document instances.
//!
//! Multiple panes (e.g. Left Page + Right Edgeless in Split View, or PeekView)
//! synchronize incrementally via Yjs V1 state-vector diffs (`encode_diff_v1`) through
//! `DesktopEditorHost::sync_all`.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use affine_client::{
    FolderForestCache, LinkGraph, WeightedSearchEngine,
    domain::{CollectionRule, DocFacts, collection_holds},
};

use affine_store::{
    directory::{DocMode, WorkspaceDirectory},
    workspace_db::{
        FavoriteKind, FolderRow, USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES, WorkspaceDb,
    },
};
use serde::{Deserialize, Serialize};

pub(crate) use backup::BlobCheckBlocked;
pub use backup::WorkspaceBackup;
pub use backup_archive::{
    ArchiveFuture, ArchivedWorkspace, RestoredWorkspace, WorkspaceArchivePort,
    WorkspaceArchiveSnapshot,
};
use blocksuite_playground_doc::{
    read::PageSnapshot, session::PageDocSession, try_random_client_id,
};
pub use database_backlinks::DatabaseBacklinks;
pub(crate) use database_backlinks::{DatabaseBacklink, DatabaseCellEdit, select_option_rgb};
pub use explorer_icon::{
    EXPLORER_EMOJI_CATALOG, ExplorerIconData, ExplorerIconKind, matching_explorer_emoji,
};
pub(crate) use explorer_prefs::{
    DisplayPreference, ExplorerGroupBy, ExplorerOrder, ExplorerPrefsStore,
    ExplorerPropertySnapshot, ExplorerRouteScope, ExplorerViewMode, RouteExplorerState,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use load::LoadedWorkspace;
pub(crate) use load::load_workspace;
pub(crate) use load::{LoadedWorkspaceMetadata, load_workspace_metadata, unhydrated_doc_entry};
pub(crate) use properties::SYSTEM_PROPERTIES;
pub use properties::TemplateDocSettings;
pub(crate) use properties::{CustomPropertyRowsCache, CustomRows};
pub(crate) use skeleton::{build_basic_doc_session, populate_note_and_surface_ids};
#[cfg(test)]
pub(crate) use template::read_root_workspace_name;
pub(crate) use template::read_root_workspace_profile;
pub use views::DerivedWork;
pub(crate) use views::{
    DerivedCache, DocViews, FolderChild, QUICK_SEARCH_DOC_LIMIT, SidebarFolderTree,
};
pub use writer::{PendingUpdates, SessionWriter, flush_pending_updates, merge_pending_updates};

/// User table ID used by older desktop backups.
#[cfg(not(target_family = "wasm"))]
pub(crate) const LOCAL_DESKTOP_USER: &str = "local-user";

/// Local vs Cloud workspace sync flavour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceKind {
    Local,
    Cloud,
}

impl WorkspaceKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Cloud => "Cloud",
        }
    }
}

/// Workspace selector entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopWorkspace {
    pub id: String,
    pub name: String,
    pub kind: WorkspaceKind,
}

/// Smart collection definition in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopCollection {
    pub id: String,
    pub name: String,
    pub rules: Vec<CollectionRule>,
}

impl DesktopCollection {
    pub fn matches(&self, doc: &DesktopDocMeta) -> bool {
        collection_holds(
            &self.rules,
            &DocFacts {
                id: &doc.id,
                title: &doc.title,
                tags: &doc.tags,
                mode: doc.default_mode.as_str(),
                page_width: doc.page_width.map(PageWidth::as_wire),
                favorite: doc.is_favorite,
                journal: doc.journal_date.is_some(),
                trashed: doc.trashed,
                created: None,
                updated: stored_ms(doc.updated_at_ms),
            },
        )
    }
}

/// A stored time in Unix milliseconds. Early desktop workspaces stored ten-digit Unix timestamps
/// in millisecond fields.
pub(crate) fn stored_ms(ms: i64) -> Option<i64> {
    match ms {
        1_000_000_000..=9_999_999_999 => Some(ms * 1_000),
        1.. => Some(ms),
        _ => None,
    }
}

/// The width override stored in a document's workspace properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageWidth {
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "fullWidth")]
    Full,
}

impl PageWidth {
    pub fn from_wire(value: Option<&str>) -> Option<Self> {
        match value {
            Some("standard") => Some(Self::Standard),
            Some("fullWidth") => Some(Self::Full),
            _ => None,
        }
    }

    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Full => "fullWidth",
        }
    }
}

/// Projected desktop metadata for a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopDocMeta {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub default_mode: DocMode,
    pub page_width: Option<PageWidth>,
    pub tags: Vec<String>,
    pub is_favorite: bool,
    pub trashed: bool,
    pub journal_date: Option<String>,
    /// The update time stored in the workspace root.
    pub updated_date_ms: Option<i64>,
    /// The time used to order documents, with the creation time as a fallback.
    pub updated_at_ms: i64,
    pub outgoing_refs: Vec<String>,
}

impl DesktopDocMeta {
    pub(crate) fn is_empty_journal(&self) -> bool {
        affine_client::domain::is_empty_journal(self.journal_date.is_some(), self.updated_date_ms)
    }
}

/// Heading item extracted for the DocInfo/Outline panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineHeading {
    pub block_id: String,
    pub level: u8,
    pub text: String,
}

/// Hydration status of a [`LiveDocEntry`], distinguishing confirmed local documents from
/// entries awaiting remote sync (`DocumentLoading`) so unhydrated docs are never rendered as
/// editable blank pages that overwrite remote content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocHydrationState {
    Unchecked,
    Hydrated,
    DocumentLoading,
}

/// Live document entry pairing metadata with the shared CRDT `PageDocSession`.
pub struct LiveDocEntry {
    pub meta: DesktopDocMeta,
    pub session: PageDocSession,
    pub note_id: String,
    pub surface_id: String,
    pub snapshot: PageSnapshot,
    pub revision: u64,
    pub hydration: DocHydrationState,
}

impl LiveDocEntry {
    pub fn is_hydrated(&self) -> bool {
        self.hydration == DocHydrationState::Hydrated
    }

    pub fn is_loading(&self) -> bool {
        self.hydration == DocHydrationState::DocumentLoading
    }
}

/// Per-workspace physically isolated document and directory state.
pub struct WorkspaceBucket {
    pub directory: WorkspaceDirectory,
    pub docs: DocMap,
    pub folder_rows: Vec<FolderRow>,
    pub folder_cache: FolderForestCache,
    pub collections: Vec<DesktopCollection>,
    pub tag_colors: BTreeMap<String, u32>,
    pub link_graph: LinkGraph,
}

impl WorkspaceBucket {
    pub fn empty_for_workspace(workspace_id: &str) -> Option<Self> {
        let client_id = try_random_client_id().ok()?;
        let mut db = WorkspaceDb::new(workspace_id, affine_store::LOCAL_USER_ID, client_id);
        let _ = db.initialize_meta();
        let _ = db.drain_pending_updates();
        Some(Self {
            directory: WorkspaceDirectory::new(db),
            docs: DocMap::new(),
            folder_rows: Vec::new(),
            folder_cache: FolderForestCache::default(),
            collections: Vec::new(),
            tag_colors: BTreeMap::new(),
            link_graph: LinkGraph::default(),
        })
    }
}

/// Shared workspace document store owned by `DesktopAppState`.
pub struct DesktopDocStore {
    pub workspaces: Vec<DesktopWorkspace>,
    pub active_workspace_idx: usize,
    pub(crate) default_full_width: bool,
    pub directory: WorkspaceDirectory,
    pub docs: DocMap,
    pub folder_rows: Vec<FolderRow>,
    pub folder_cache: RefCell<FolderForestCache>,
    pub collections: Vec<DesktopCollection>,
    pub tag_colors: BTreeMap<String, u32>,
    pub link_graph: LinkGraph,
    pub search_engine: WeightedSearchEngine,
    pub next_seq: u64,
    pub(crate) workspace_buckets: BTreeMap<usize, WorkspaceBucket>,
    pub(crate) derived: DerivedCache,
    pub(crate) wall_clock: Option<Rc<dyn Fn() -> i64>>,
    pub(crate) writer: Option<SessionWriter>,
    /// The wake of the cloud replica clock, which each writer of a synced session takes.
    pub(crate) replica_wake: Option<affine_client::doc_sync::SyncWake>,
    pub(crate) frozen_workspace_id: Option<String>,
    pub(crate) archive_port: Option<Rc<dyn WorkspaceArchivePort>>,
    #[cfg(not(target_family = "wasm"))]
    pub sqlite_backing: Option<crate::sqlite_loader::SqliteLazyBacking>,
}

impl DesktopDocStore {
    pub fn active_workspace(&self) -> &DesktopWorkspace {
        &self.workspaces[self.active_workspace_idx]
    }

    pub fn switch_workspace(&mut self, index: usize) {
        if index >= self.workspaces.len() || index == self.active_workspace_idx {
            return;
        }
        let old_idx = self.active_workspace_idx;
        let next_ws_id = self.workspaces[index].id.clone();
        let Some(mut incoming) = self
            .workspace_buckets
            .remove(&index)
            .or_else(|| WorkspaceBucket::empty_for_workspace(&next_ws_id))
        else {
            return;
        };
        std::mem::swap(&mut self.directory, &mut incoming.directory);
        std::mem::swap(&mut self.docs, &mut incoming.docs);
        std::mem::swap(&mut self.folder_rows, &mut incoming.folder_rows);
        std::mem::swap(self.folder_cache.get_mut(), &mut incoming.folder_cache);
        std::mem::swap(&mut self.collections, &mut incoming.collections);
        std::mem::swap(&mut self.tag_colors, &mut incoming.tag_colors);
        std::mem::swap(&mut self.link_graph, &mut incoming.link_graph);
        self.workspace_buckets.insert(old_idx, incoming);
        self.active_workspace_idx = index;
        self.derived.workspace_avatar_generation =
            self.derived.workspace_avatar_generation.wrapping_add(1);
        self.derived.member_labels.clear();
        self.derived.shared_docs = None;
        self.clear_last_archive_error();
        self.folders_changed();
        self.sync_active_workspace_name_from_root();
    }

    pub(crate) fn append_local_workspace(&mut self, name: String) -> usize {
        let index = self.workspaces.len();
        let mut suffix = self.next_seq;
        let id = loop {
            let candidate = format!("local-{suffix}");
            if self
                .workspaces
                .iter()
                .all(|workspace| workspace.id != candidate)
            {
                break candidate;
            }
            suffix += 1;
        };
        self.workspaces.push(DesktopWorkspace {
            id,
            name,
            kind: WorkspaceKind::Local,
        });
        index
    }

    pub(crate) fn remove_cloud_workspaces(&mut self, ids: &std::collections::BTreeSet<String>) {
        let active = self.active_workspace().id.clone();
        if ids.contains(&active) {
            self.derived.member_labels.clear();
        }
        if (self.derived.shared_docs.as_ref()).is_some_and(|(id, _)| ids.contains(id)) {
            self.derived.shared_docs = None;
        }
        let mut buckets = std::mem::take(&mut self.workspace_buckets);
        let mut prior_index = 0;
        let mut next_index = 0;
        self.workspaces.retain(|workspace| {
            let keep = workspace.kind == WorkspaceKind::Local || !ids.contains(&workspace.id);
            if keep {
                if let Some(bucket) = buckets.remove(&prior_index) {
                    self.workspace_buckets.insert(next_index, bucket);
                }
                if workspace.id == active {
                    self.active_workspace_idx = next_index;
                }
                next_index += 1;
            }
            prior_index += 1;
            keep
        });
    }

    pub(crate) fn workspace_doc_ids_for(&self, workspace_id: &str) -> Vec<String> {
        let Some(idx) = self
            .workspaces
            .iter()
            .position(|workspace| workspace.id == workspace_id)
        else {
            return Vec::new();
        };
        let (user_id, doc_keys): (&str, Vec<String>) = if idx == self.active_workspace_idx {
            (
                self.directory.db().user_id(),
                self.docs.keys().cloned().collect(),
            )
        } else if let Some(bucket) = self.workspace_buckets.get(&idx) {
            (
                bucket.directory.db().user_id(),
                bucket.docs.keys().cloned().collect(),
            )
        } else {
            (affine_store::LOCAL_USER_ID, Vec::new())
        };
        let mut ids = Vec::with_capacity(
            1 + WORKSPACE_DB_TABLE_NAMES.len() + USERDATA_TABLE_NAMES.len() + doc_keys.len(),
        );
        ids.push(workspace_id.to_owned());
        ids.extend(WORKSPACE_DB_TABLE_NAMES.iter().map(|t| t.local_doc_id()));
        ids.extend(USERDATA_TABLE_NAMES.iter().map(|t| t.local_doc_id(user_id)));
        ids.extend(doc_keys);
        ids
    }

    /// Attach a [`WorkspaceArchivePort`] for archiving local workspaces before deletion.
    pub fn set_archive_port(&mut self, port: Rc<dyn WorkspaceArchivePort>) {
        self.archive_port = Some(port);
    }

    /// Detach any [`WorkspaceArchivePort`] bound to this store.
    pub fn clear_archive_port(&mut self) {
        self.archive_port = None;
    }

    /// Return the [`WorkspaceArchivePort`] bound to this store, if any.
    pub fn archive_port(&self) -> Option<Rc<dyn WorkspaceArchivePort>> {
        self.archive_port.clone()
    }

    /// Return the most recent workspace archive error recorded on the port, if any.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn last_archive_error(&self) -> Option<String> {
        self.archive_port
            .as_ref()
            .and_then(|port| port.last_archive_error())
    }

    /// Clear any recorded workspace archive error on the port.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn clear_last_archive_error(&self) {
        if let Some(port) = &self.archive_port {
            port.set_last_archive_error(None);
        }
    }

    /// Remove the workspace identified by `workspace_id` cleanly. When it is active and the only
    /// remaining workspace, rebuild a clean default local workspace instead.
    pub fn commit_delete_workspace_by_id(&mut self, workspace_id: &str) -> Option<String> {
        let deleted_idx = self
            .workspaces
            .iter()
            .position(|ws| ws.id == workspace_id)?;
        let is_active = deleted_idx == self.active_workspace_idx;
        if is_active && self.is_readonly_sqlite() {
            return None;
        }
        let deleted_id = self.workspaces[deleted_idx].id.clone();
        if self.workspaces.len() > 1 {
            if is_active {
                let next_idx = if deleted_idx == 0 { 1 } else { 0 };
                self.switch_workspace(next_idx);
            }
            self.workspace_buckets.remove(&deleted_idx);
            let old_buckets = std::mem::take(&mut self.workspace_buckets);
            for (idx, bucket) in old_buckets {
                let new_idx = if idx > deleted_idx { idx - 1 } else { idx };
                self.workspace_buckets.insert(new_idx, bucket);
            }
            self.workspaces.remove(deleted_idx);
            if self.active_workspace_idx > deleted_idx {
                self.active_workspace_idx -= 1;
            }
            self.touch_meta();
        } else {
            let new_id = loop {
                let candidate = if let Ok(nonce) = blocksuite_playground_doc::try_random_client_id()
                {
                    format!("ws-local-{nonce:x}")
                } else {
                    self.next_seq += 1;
                    format!("ws-local-default-{}", self.next_seq)
                };
                if candidate != deleted_id {
                    break candidate;
                }
            };
            let mut bucket = WorkspaceBucket::empty_for_workspace(&new_id)?;
            if let Some(diff) = mutations::write_root_workspace_name(
                bucket.directory.db().root(),
                "Local Workspace",
            ) {
                let _ = bucket.directory.db_mut().apply_remote_root_update(&diff);
            }
            let _ = bucket.directory.db_mut().drain_pending_updates();
            self.unbind_writer();
            #[cfg(not(target_family = "wasm"))]
            {
                self.sqlite_backing = None;
            }
            self.workspace_buckets.clear();
            self.workspaces = vec![DesktopWorkspace {
                id: new_id,
                name: "Local Workspace".into(),
                kind: WorkspaceKind::Local,
            }];
            self.active_workspace_idx = 0;
            self.directory = bucket.directory;
            self.docs = bucket.docs;
            self.folder_rows = bucket.folder_rows;
            *self.folder_cache.get_mut() = bucket.folder_cache;
            self.collections = bucket.collections;
            self.tag_colors = bucket.tag_colors;
            self.link_graph = bucket.link_graph;
            self.reindex_all();
            self.sync_active_workspace_name_from_root();
            self.touch_meta();
        }
        Some(deleted_id)
    }

    /// Remove the active non-readonly workspace and switch to a remaining one, or rebuild a clean
    /// default local workspace when removing the last workspace.
    pub fn delete_active_workspace(&mut self) -> Option<String> {
        if self.is_readonly_sqlite() || self.workspaces.is_empty() {
            return None;
        }
        let deleted_id = self.workspaces[self.active_workspace_idx].id.clone();
        self.commit_delete_workspace_by_id(&deleted_id)
    }

    pub fn page_titles(&self) -> BTreeMap<String, String> {
        self.docs
            .iter()
            .map(|(id, entry)| (id.clone(), entry.meta.title.clone()))
            .collect()
    }

    pub fn get_doc(&self, doc_id: &str) -> Option<&LiveDocEntry> {
        self.docs.get(doc_id)
    }

    /// Non-trashed documents, most recently updated first.
    pub fn visible_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().visible)
    }

    /// Favorite documents that the sidebar shows, in favorite order.
    pub fn favorite_docs(&self) -> Vec<&DesktopDocMeta> {
        self.views()
            .favorites
            .iter()
            .filter(|target| target.kind == FavoriteKind::Doc)
            .filter_map(|target| self.docs.get(&target.id))
            .map(|entry| &entry.meta)
            .collect()
    }

    pub fn trashed_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().trashed)
    }

    pub fn journal_docs(&self) -> Vec<&DesktopDocMeta> {
        self.metas(&self.views().journals)
    }

    pub fn docs_for_collection(&self, col_id: &str) -> Vec<&DesktopDocMeta> {
        self.metas(&self.collection_doc_ids(col_id))
    }

    pub fn docs_for_tag(&self, tag: &str) -> Vec<&DesktopDocMeta> {
        self.views()
            .tag(tag)
            .map_or_else(Vec::new, |tag| self.metas(&tag.explorer_ids()))
    }

    /// Non-trashed documents placed directly in `folder_id`, in sidebar tree order.
    pub fn docs_in_folder(&self, folder_id: &str) -> Vec<&DesktopDocMeta> {
        self.metas(self.views().folders.docs(folder_id))
    }

    pub fn all_tags_with_counts(&self) -> Vec<(String, u32, usize)> {
        self.views()
            .tags
            .iter()
            .map(|tag| {
                (
                    tag.definition.id.clone(),
                    tag.color(&ui_tokens::LIGHT_THEME),
                    tag.explorer_count(),
                )
            })
            .collect()
    }

    fn metas(&self, ids: &[String]) -> Vec<&DesktopDocMeta> {
        ids.iter()
            .filter_map(|id| self.docs.get(id))
            .map(|e| &e.meta)
            .collect()
    }

    /// Compute the next fractional-index key after all existing sibling rows under `parent_id`.
    fn next_folder_index(&self, parent_id: Option<&str>, excluded_doc: Option<&str>) -> String {
        let max_idx = self
            .folder_rows
            .iter()
            .filter(|r| {
                r.parent_id.as_deref() == parent_id
                    && !(r.folder_type == "doc" && excluded_doc == Some(r.data.as_str()))
            })
            .map(|r| r.index.as_str())
            .max();
        blocksuite_playground_doc::fractional_index::generate_key_between(max_idx, None)
            .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")))
    }

    fn next_folder_row_id(&mut self, prefix: &str) -> String {
        loop {
            self.next_seq += 1;
            let id = format!("{prefix}-{}", self.next_seq);
            if !self.folder_rows.iter().any(|row| row.id == id) {
                return id;
            }
        }
    }

    fn change_folder_rows(
        &mut self,
        remove: impl Fn(&FolderRow) -> bool,
        insert: Option<FolderRow>,
    ) -> Vec<String> {
        let removed: Vec<_> = self
            .folder_rows
            .iter()
            .filter(|row| remove(row))
            .map(|row| row.id.clone())
            .collect();
        if removed.is_empty() && insert.is_none() {
            return removed;
        }

        let now = self.writer_now();
        if let Some(Err(_)) = self.with_session(now, |session| {
            for id in &removed {
                session.soft_delete_folder_row(id, now)?;
            }
            if let Some(row) = &insert {
                session.upsert_folder_row(row, now)?;
            }
            Ok(())
        }) {
            return Vec::new();
        }

        self.folder_rows.retain(|row| !remove(row));
        self.folder_rows.extend(insert);
        self.folders_changed();
        removed
    }

    /// Create a new folder node in the sidebar tree with a valid fractional index.
    pub fn create_folder(&mut self, name: impl Into<String>, parent_id: Option<String>) -> String {
        if self.is_readonly_sqlite() {
            return String::new();
        }
        let first = self
            .folder_rows
            .iter()
            .filter(|row| {
                row.parent_id == parent_id
                    && affine_client::organize::is_organize_type(&row.folder_type)
            })
            .map(|row| row.index.as_str())
            .min();
        let Ok(index) =
            blocksuite_playground_doc::fractional_index::generate_key_between(None, first)
        else {
            return String::new();
        };
        let row = FolderRow {
            id: self.next_folder_row_id("f"),
            index,
            parent_id,
            data: name.into(),
            folder_type: "folder".into(),
        };
        let now = self.writer_now();
        if let Some(Err(_)) = self.with_session(now, |session| session.upsert_folder_row(&row, now))
        {
            return String::new();
        }
        let id = row.id.clone();
        self.folder_rows.push(row);
        self.folders_changed();
        id
    }

    pub(crate) fn rename_folder(&mut self, id: &str, name: &str) {
        if self.is_readonly_sqlite() {
            return;
        }
        let Some(index) = self
            .folder_rows
            .iter()
            .position(|row| row.id == id && row.folder_type == "folder")
        else {
            return;
        };
        let current = &self.folder_rows[index];
        if current.data == name {
            return;
        }
        let mut renamed = current.clone();
        renamed.data = name.to_owned();
        let now = self.writer_now();
        if let Some(Err(_)) =
            self.with_session(now, |session| session.upsert_folder_row(&renamed, now))
        {
            return;
        }
        self.folder_rows[index] = renamed;
        self.folders_changed();
    }

    /// Move (or add) a document placement into a folder with a valid fractional index.
    pub fn move_doc_to_folder(&mut self, doc_id: &str, target_folder_id: Option<&str>) {
        let row = target_folder_id.map(|folder_id| FolderRow {
            id: self.next_folder_row_id("link"),
            index: self.next_folder_index(Some(folder_id), Some(doc_id)),
            parent_id: Some(folder_id.to_string()),
            data: doc_id.to_string(),
            folder_type: "doc".into(),
        });
        self.change_folder_rows(|row| row.folder_type == "doc" && row.data == doc_id, row);
    }

    /// Recursively delete a folder and every descendant folder, document, collection, and tag
    /// link under it. Rows of a type that `0.27.5` does not read stay.
    pub fn delete_folder_subtree(&mut self, folder_id: &str) -> Vec<String> {
        let mut folders = std::collections::BTreeSet::new();
        folders.insert(folder_id.to_string());
        loop {
            let mut added = false;
            for row in &self.folder_rows {
                if row.folder_type == "folder"
                    && row
                        .parent_id
                        .as_deref()
                        .is_some_and(|pid| folders.contains(pid))
                    && folders.insert(row.id.clone())
                {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        self.change_folder_rows(
            |row| {
                affine_client::organize::is_organize_type(&row.folder_type)
                    && (folders.contains(&row.id)
                        || row
                            .parent_id
                            .as_deref()
                            .is_some_and(|pid| folders.contains(pid)))
            },
            None,
        )
    }

    /// Remove a document from a specific folder without trashing the document.
    pub fn remove_doc_from_folder(&mut self, doc_id: &str, folder_id: &str) -> bool {
        !self
            .change_folder_rows(
                |row| {
                    row.folder_type == "doc"
                        && row.data == doc_id
                        && row.parent_id.as_deref() == Some(folder_id)
                },
                None,
            )
            .is_empty()
    }
}

mod backup;
mod backup_archive;
mod comments;
mod database_backlinks;
mod doc_map;
pub use doc_map::DocMap;
mod explorer_icon;
mod explorer_prefs;
mod favorites;
mod hydration;
mod load;
mod mutations;
mod navigation;
mod properties;
mod reorder;
#[cfg(test)]
pub(crate) use navigation::tests::LocalUpdates;
mod skeleton;
mod template;
mod views;
mod writer;
