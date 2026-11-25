//! Isolated per-workspace data slice with revision-stamped documents and CRDT caches.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use affine_client::{
    BlobUploadState, FolderForestCache, LinkGraph, NavHistory, Scope, WorkspaceSyncStatus,
    domain::{CollectionRule, CompiledCollection, DocFacts, PropertyKind, is_empty_journal},
};
use affine_i18n::Key;
use affine_store::{
    directory::DocMode,
    workspace_db::{FavoriteKind, FavoriteRecord, FavoriteRef, FolderRow},
};
use blocksuite_playground_doc::refs::DocRefEdge;

use super::{
    derived::DerivedCache,
    doc_previews::{DocPreviews, StoredRead},
};
use ui_i18n::Locale;

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// Return a revision stamp that is unique in the process, so caches keyed by a stamp never
/// match a different workspace slice or a replaced state.
pub(crate) fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

/// Read the Unix seconds that early workspaces stored in millisecond fields.
pub(crate) fn stored_doc_time(ms: i64) -> Option<i64> {
    match ms {
        1_000_000_000..=9_999_999_999 => Some(ms * 1_000),
        1.. => Some(ms),
        _ => None,
    }
}

/// Single-document changes kept for incremental consumers before they fall back to a full pass.
const DOC_CHANGE_LOG_CAPACITY: usize = 32;

/// Workspace item shown in `WorkspaceSelector`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSummary {
    pub id: String,
    pub name: String,
    pub doc_count: usize,
    pub is_cloud: bool,
}

/// The active account's role on a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocRole {
    Unknown,
    Reader,
    Editor,
    Manager,
    Owner,
}

impl DocRole {
    pub(crate) fn can_write(self) -> bool {
        matches!(self, Self::Editor | Self::Manager | Self::Owner)
    }
}

/// Named collection with explicit member document IDs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MobileCollection {
    pub id: String,
    pub name: String,
    pub doc_ids: Vec<String>,
}

fn collection_facts<'a>(d: &'a MobileDocRecord, ws: &'a WorkspaceData) -> DocFacts<'a> {
    DocFacts {
        id: &d.id,
        title: &d.title,
        tags: &d.tags,
        mode: match d.primary_mode {
            DocMode::Page => "page",
            DocMode::Edgeless => "edgeless",
        },
        page_width: ws.doc_page_widths.get(&d.id).map(String::as_str),
        favorite: d.is_favorite,
        journal: d.has_journal_date(),
        trashed: d.trashed,
        created: ws
            .doc_created_ms
            .get(&d.id)
            .copied()
            .and_then(stored_doc_time),
        updated: d.updated_date_ms.and_then(stored_doc_time),
    }
}

/// A workspace property of a type that the shell shows (`text`, `number`, `checkbox`, or
/// `date`), with the value of each document that has one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MobileDocProperty {
    pub id: String,
    /// The stored name, empty when the property has none.
    pub name: String,
    pub kind: PropertyKind,
    /// `always-show`, `always-hide`, or `hide-when-empty`.
    pub show: String,
    pub values: BTreeMap<String, String>,
}

/// The tags, collections, page widths, and properties that a store projects into a workspace.
pub(crate) struct NavigationTargets {
    pub(crate) tags: Vec<(String, String)>,
    pub(crate) tag_colors: BTreeMap<String, String>,
    pub(crate) collections: Vec<MobileCollection>,
    pub(crate) collection_rules: BTreeMap<String, Vec<CollectionRule>>,
    pub(crate) page_widths: BTreeMap<String, String>,
    pub(crate) doc_properties: Vec<MobileDocProperty>,
    pub(crate) templates: BTreeSet<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct JournalSlots {
    first: usize,
    extra: Vec<usize>,
}

/// Revision bookkeeping of the documents and CRDT caches of one [`WorkspaceData`].
#[derive(Clone, Debug)]
pub(crate) struct DocRevisions {
    /// Advances on every document change.
    docs: u64,
    /// Advances on changes that the change log does not describe (insertions, removals,
    /// reordering, or a log overflow).
    bulk: u64,
    changes: Vec<(u64, String)>,
    crdt: HashMap<String, u64>,
    crdt_generation: u64,
    outbound_refs_ready: BTreeSet<String>,
    index: OnceLock<HashMap<String, usize>>,
    journal_dates: OnceLock<HashMap<String, JournalSlots>>,
}

impl Default for DocRevisions {
    fn default() -> Self {
        let rev = next_revision();
        Self {
            docs: rev,
            bulk: rev,
            changes: Vec::new(),
            crdt: HashMap::new(),
            crdt_generation: rev,
            outbound_refs_ready: BTreeSet::new(),
            index: OnceLock::new(),
            journal_dates: OnceLock::new(),
        }
    }
}

/// Bytes and MIME type shared by the workspace and editor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalMediaBlob {
    pub mime: String,
    pub bytes: Arc<Vec<u8>>,
}

/// Isolated per-workspace data slice swapped on `select_workspace`.
#[derive(Clone, Debug)]
pub struct WorkspaceData {
    pub summary: WorkspaceSummary,
    pub scope: Scope,
    pub folders_resolved: bool,
    pub folder_rows: Vec<FolderRow>,
    pub folder_revision: u64,
    pub folder_cache: FolderForestCache,
    pub(crate) docs: Vec<MobileDocRecord>,
    pub collections: Vec<MobileCollection>,
    pub(crate) doc_page_widths: BTreeMap<String, String>,
    pub(crate) collection_rules: BTreeMap<String, Vec<CollectionRule>>,
    pub tags: Vec<(String, String)>,
    pub tag_colors: BTreeMap<String, String>,
    /// Properties in the order of their `index`, shown in `Doc Info`.
    pub doc_properties: Vec<MobileDocProperty>,
    /// Documents that `isTemplate` marks as templates.
    pub(crate) template_docs: BTreeSet<String>,
    pub(crate) favorite_records: Option<Vec<FavoriteRecord>>,
    pub(crate) navigation_revision: u64,
    pub link_graph: LinkGraph,
    pub workspace_index_seeded: bool,
    pub history: NavHistory,
    pub(crate) recent_doc_ids: Vec<String>,
    pub(crate) catalog_read_only: bool,
    pub(crate) doc_roles: BTreeMap<String, DocRole>,
    pub sync_status: WorkspaceSyncStatus,
    /// Authoritative Yjs V1 CRDT state bytes per document id (single persistence/reload source of truth).
    pub(crate) doc_crdt_updates: BTreeMap<String, Vec<u8>>,
    /// The source and freshness of the summary of each document card (`body_preview`).
    pub(crate) previews: DocPreviews,
    /// Bytes of media that the shell imported, by blob key, until a store keeps them.
    pub(crate) local_blobs: BTreeMap<String, LocalMediaBlob>,
    /// The shell connected the workspace to a SQLite store, which then holds its pages.
    pub store_backed: bool,
    /// Creation time in Unix milliseconds per document id, where the workspace records one.
    pub doc_created_ms: BTreeMap<String, i64>,
    pub(crate) revisions: DocRevisions,
    pub(crate) derived: DerivedCache,
}

impl WorkspaceData {
    /// Keep Home available without an editable document while the host checks its stores.
    pub fn pending_local(locale: Locale) -> Self {
        let mut workspace = Self::empty(
            Scope::new(affine_store::LOCAL_USER_ID, "", ""),
            WorkspaceSummary {
                id: String::new(),
                name: Key::CollabSurfacesLoading.t(locale).to_string(),
                doc_count: 0,
                is_cloud: false,
            },
            locale,
        );
        workspace.catalog_read_only = true;
        workspace
    }

    /// Empty local/cloud workspace container ready for navigation and document population.
    pub fn empty(scope: Scope, summary: WorkspaceSummary, locale: Locale) -> Self {
        let mut history = NavHistory::new();
        history.push(
            scope.clone(),
            affine_client::NavTarget::Home,
            affine_client::Origin::Direct(affine_client::DirectKind::Home),
            None,
        );
        let _ = locale;
        Self {
            summary,
            scope,
            folders_resolved: true,
            folder_rows: Vec::new(),
            folder_revision: 1,
            folder_cache: FolderForestCache::new(),
            docs: Vec::new(),
            collections: Vec::new(),
            collection_rules: BTreeMap::new(),
            doc_page_widths: BTreeMap::new(),
            tags: Vec::new(),
            tag_colors: BTreeMap::new(),
            doc_properties: Vec::new(),
            template_docs: BTreeSet::new(),
            favorite_records: None,
            navigation_revision: 0,
            link_graph: LinkGraph::default(),
            workspace_index_seeded: true,
            history,
            recent_doc_ids: Vec::new(),
            catalog_read_only: false,
            doc_roles: BTreeMap::new(),
            sync_status: WorkspaceSyncStatus::Offline,
            doc_crdt_updates: BTreeMap::new(),
            previews: DocPreviews::default(),
            local_blobs: BTreeMap::new(),
            store_backed: false,
            doc_created_ms: BTreeMap::new(),
            revisions: Default::default(),
            derived: Default::default(),
        }
    }

    pub(crate) fn set_favorite_records(&mut self, records: Vec<FavoriteRecord>) {
        if self.favorite_records.as_ref() != Some(&records) {
            self.favorite_records = Some(records);
            self.navigation_revision = next_revision();
        }
    }

    /// Whether `target` is currently favorited in this workspace.
    pub(crate) fn is_favorite_target(&self, target: &FavoriteRef) -> bool {
        if let Some(records) = &self.favorite_records {
            return records.iter().any(|record| &record.target == target);
        }
        target.kind == FavoriteKind::Doc
            && self
                .doc(&target.id)
                .is_some_and(|doc| doc.is_favorite && !doc.trashed)
    }

    /// Materialize the ordered favorite list when this workspace has not yet projected one.
    pub(crate) fn materialize_favorites(&mut self) -> Vec<FavoriteRecord> {
        if let Some(records) = self.favorite_records.take() {
            return records;
        }
        let doc_ids: Vec<String> = self
            .docs
            .iter()
            .filter(|doc| doc.is_favorite && !doc.trashed)
            .map(|doc| doc.id.clone())
            .collect();
        let keys = blocksuite_playground_doc::fractional_index::generate_n_keys_between(
            None,
            None,
            doc_ids.len(),
        )
        .unwrap_or_default();
        doc_ids
            .into_iter()
            .zip(keys)
            .map(|(id, index)| FavoriteRecord {
                target: FavoriteRef::new(FavoriteKind::Doc, id),
                index,
            })
            .collect()
    }

    pub(crate) fn set_navigation_targets(&mut self, targets: NavigationTargets) {
        if self.tags != targets.tags
            || self.tag_colors != targets.tag_colors
            || self.collections != targets.collections
            || self.collection_rules != targets.collection_rules
            || self.doc_page_widths != targets.page_widths
            || self.doc_properties != targets.doc_properties
            || self.template_docs != targets.templates
        {
            self.tags = targets.tags;
            self.tag_colors = targets.tag_colors;
            self.collections = targets.collections;
            self.collection_rules = targets.collection_rules;
            self.doc_page_widths = targets.page_widths;
            self.doc_properties = targets.doc_properties;
            self.template_docs = targets.templates;
            self.navigation_revision = next_revision();
        }
    }

    /// Return visible documents that are explicit members or match a saved filter.
    pub(crate) fn collection_members<'a>(
        &'a self,
        collection: &'a MobileCollection,
    ) -> impl Iterator<Item = &'a MobileDocRecord> {
        let rules = self
            .collection_rules
            .get(&collection.id)
            .map_or(&[][..], Vec::as_slice);
        let explicit_ids: HashSet<_> = collection.doc_ids.iter().map(String::as_str).collect();
        let docs = if explicit_ids.is_empty() && rules.is_empty() {
            &[][..]
        } else {
            self.docs()
        };
        let compiled = (!rules.is_empty()).then(|| CompiledCollection::new(rules));
        let mut scratch = String::new();
        docs.iter().filter(move |doc| {
            doc.appears_in_doc_lists()
                && (explicit_ids.contains(doc.id.as_str())
                    || compiled.as_ref().is_some_and(|rules| {
                        rules.matches(&collection_facts(doc, self), &mut scratch)
                    }))
        })
    }

    /// Set the saved filter rules of a workspace collection.
    pub fn set_collection_rules(&mut self, id: &str, rules: Vec<CollectionRule>) {
        self.collection_rules.insert(id.to_string(), rules);
        self.navigation_revision = next_revision();
    }

    /// A card of `doc_id` shows in this frame. Only a store-backed workspace has stored pages to
    /// read.
    pub(crate) fn want_preview(&self, doc_id: &str) {
        if self.store_backed {
            self.derived.want_preview(doc_id);
        }
    }

    /// Start a new preview epoch for a new session and invalidate stored outbound-ref readiness.
    pub(crate) fn restart_previews(&mut self) {
        self.previews.restart();
        self.revisions.outbound_refs_ready.clear();
    }

    /// Forget every card summary and its text, as a revoked workspace must not show them again.
    pub(crate) fn clear_previews(&mut self) {
        self.previews.clear();
        self.revisions.outbound_refs_ready.clear();
        if self.docs().iter().any(|doc| !doc.body_preview.is_empty()) {
            for doc in self.docs_mut() {
                doc.body_preview.clear();
            }
        }
    }

    /// Apply the answers of a read of `epoch` that started at the `recheck` count of its tick
    /// checks, and show their summaries. A read of an older
    /// epoch, or for a document that left the workspace, changes nothing. Returns the number of
    /// cards whose text changed.
    #[cfg(test)]
    pub(crate) fn apply_stored_reads(
        &mut self,
        epoch: u64,
        recheck: u64,
        reads: Vec<(String, StoredRead)>,
        now_ms: f64,
    ) -> usize {
        self.apply_stored_reads_with_edges(
            epoch,
            recheck,
            reads
                .into_iter()
                .map(|(id, read)| (id, read, None))
                .collect(),
            now_ms,
        )
    }

    /// Apply stored preview reads and any decoded outgoing document links from the same snapshot.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) fn apply_stored_reads_with_edges(
        &mut self,
        epoch: u64,
        recheck: u64,
        reads: Vec<(
            String,
            StoredRead,
            Option<Vec<blocksuite_playground_doc::refs::DocRefEdge>>,
        )>,
        now_ms: f64,
    ) -> usize {
        if epoch != self.previews.epoch() {
            return 0;
        }
        let mut changed = 0;
        for (doc_id, read, outgoing_edges) in reads {
            if self.doc(&doc_id).is_none() {
                self.previews.forget(&doc_id);
                continue;
            }
            let is_unchanged = matches!(read, StoredRead::Unchanged);
            let text = self.previews.apply(&doc_id, read, recheck, now_ms);
            if is_unchanged
                && self.previews.is_stored_confirmed(&doc_id)
                && !self.revisions.outbound_refs_ready.contains(&doc_id)
            {
                self.mark_outbound_refs_ready(&doc_id);
                changed += 1;
            }
            let Some(text) = text else {
                continue;
            };
            let has_edges = outgoing_edges.is_some();
            let mut doc_changed = false;
            let mut new_clock = None;
            let mut updated_edges = None;
            if let Some(doc) = self.doc_mut(&doc_id) {
                if doc.body_preview != text {
                    doc.body_preview = text;
                    doc_changed = true;
                }
                if let Some(edges) = outgoing_edges
                    && doc.outgoing_edges != edges
                {
                    doc.outgoing_edges.clone_from(&edges);
                    doc.clock = doc.clock.saturating_add(1);
                    if !doc.trashed {
                        new_clock = Some(doc.clock);
                        updated_edges = Some(edges);
                    }
                    doc_changed = true;
                }
            }
            if let (Some(clock), Some(edges)) = (new_clock, updated_edges) {
                self.link_graph.replace_edges(&doc_id, edges, clock);
            }
            if has_edges && !self.revisions.outbound_refs_ready.contains(&doc_id) {
                self.mark_outbound_refs_ready(&doc_id);
                doc_changed = true;
            }
            if doc_changed {
                changed += 1;
            }
        }
        changed
    }

    /// Set the role for a document in this workspace. Use `Unknown` while a role is pending.
    pub fn set_doc_role(&mut self, doc_id: &str, role: DocRole) {
        if self.doc_roles.insert(doc_id.to_string(), role) != Some(role) {
            self.navigation_revision = next_revision();
        }
    }

    /// Count of documents in this workspace's Docs list.
    pub fn active_doc_count(&self) -> usize {
        self.docs
            .iter()
            .filter(|d| d.appears_in_doc_lists())
            .count()
    }

    /// Documents in display order.
    pub fn docs(&self) -> &[MobileDocRecord] {
        &self.docs
    }

    /// Mutable access to the whole document list. Every call counts as a bulk change.
    pub fn docs_mut(&mut self) -> &mut Vec<MobileDocRecord> {
        let rev = next_revision();
        self.revisions.docs = rev;
        self.revisions.bulk = rev;
        self.revisions.changes.clear();
        self.revisions.index = OnceLock::new();
        self.revisions.journal_dates = OnceLock::new();
        &mut self.docs
    }

    /// Look up a document by id in O(1).
    pub fn doc(&self, id: &str) -> Option<&MobileDocRecord> {
        let idx = *self.doc_index().get(id)?;
        self.docs.get(idx)
    }

    /// Mutable access to one document. Every call counts as a change of that document.
    pub fn doc_mut(&mut self, id: &str) -> Option<&mut MobileDocRecord> {
        let idx = *self.doc_index().get(id)?;
        let rev = next_revision();
        self.revisions.docs = rev;
        if self.revisions.changes.len() == DOC_CHANGE_LOG_CAPACITY {
            self.revisions.bulk = rev;
            self.revisions.changes.clear();
        } else {
            self.revisions.changes.push((rev, id.to_string()));
        }
        self.revisions.journal_dates = OnceLock::new();
        self.docs.get_mut(idx)
    }

    /// Revision of the document list; it advances on every document change.
    pub fn docs_revision(&self) -> u64 {
        self.revisions.docs
    }

    /// Revision of the last bulk change of the document list.
    pub(crate) fn doc_bulk_revision(&self) -> u64 {
        self.revisions.bulk
    }

    /// IDs of the documents changed after the docs revision `since_docs` that this workspace
    /// had under the bulk revision `since_bulk`. Revisions are process-wide, so a pair taken
    /// from another workspace or from before a bulk change gives `None`, and the caller must
    /// take a full pass.
    pub(crate) fn doc_changes_since(
        &self,
        since_docs: u64,
        since_bulk: u64,
    ) -> Option<impl Iterator<Item = &str>> {
        let revs = &self.revisions;
        (since_bulk == revs.bulk && (revs.bulk..=revs.docs).contains(&since_docs)).then(|| {
            revs.changes
                .iter()
                .filter(move |(rev, _)| *rev > since_docs)
                .map(|(_, id)| id.as_str())
        })
    }

    pub(crate) fn doc_index(&self) -> &HashMap<String, usize> {
        self.revisions.index.get_or_init(|| {
            self.derived.count_index_build();
            self.docs
                .iter()
                .enumerate()
                .map(|(i, d)| (d.id.clone(), i))
                .collect()
        })
    }

    pub(crate) fn journal_date_index(&self) -> &HashMap<String, JournalSlots> {
        self.revisions.journal_dates.get_or_init(|| {
            let mut map: HashMap<String, JournalSlots> = HashMap::new();
            for (idx, doc) in self.docs.iter().enumerate() {
                if let (false, Some(date)) = (doc.trashed, doc.journal_date.as_deref()) {
                    map.entry(date.to_string())
                        .and_modify(|s| s.extra.push(idx))
                        .or_insert_with(|| JournalSlots {
                            first: idx,
                            extra: Vec::new(),
                        });
                }
            }
            map
        })
    }

    /// Untrashed journals of this workspace for `date`, in document slice order.
    pub(crate) fn journals_on(&self, date: &str) -> impl Iterator<Item = &MobileDocRecord> {
        self.journal_date_index()
            .get(date)
            .into_iter()
            .flat_map(|s| std::iter::once(s.first).chain(s.extra.iter().copied()))
            .filter_map(|idx| self.docs.get(idx))
    }

    /// Whether an untrashed journal of this workspace has `date`.
    pub(crate) fn has_journal_on(&self, date: &str) -> bool {
        self.journal_date_index().contains_key(date)
    }

    /// Whether at least two untrashed journals of this workspace share `date`.
    pub(crate) fn has_journal_conflicts_on(&self, date: &str) -> bool {
        self.journal_date_index()
            .get(date)
            .is_some_and(|s| !s.extra.is_empty())
    }

    /// Untrashed journals of this workspace for `date`, when there is more than one.
    pub(crate) fn journal_conflicts_on(&self, date: &str) -> Vec<&MobileDocRecord> {
        if self.has_journal_conflicts_on(date) {
            self.journals_on(date).collect()
        } else {
            Vec::new()
        }
    }

    /// Whether the shell has read the outgoing references of a document's snapshot.
    pub(crate) fn outbound_refs_are_ready(&self, doc_id: &str) -> bool {
        (!self.store_backed && !self.summary.is_cloud)
            || self.revisions.outbound_refs_ready.contains(doc_id)
    }

    pub(crate) fn mark_outbound_refs_ready(&mut self, doc_id: &str) {
        if !self.revisions.outbound_refs_ready.contains(doc_id) {
            self.revisions.outbound_refs_ready.insert(doc_id.to_owned());
            self.navigation_revision = next_revision();
        }
    }

    pub(crate) fn forget_outbound_refs(&mut self, doc_id: &str) {
        self.revisions.outbound_refs_ready.remove(doc_id);
    }

    /// Cached Yjs V1 CRDT state bytes per document id.
    pub fn doc_crdt_updates(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.doc_crdt_updates
    }

    /// Store the CRDT state bytes of `doc_id` and return their revision. Bytes equal to the
    /// cached ones keep the current revision.
    pub fn set_doc_crdt_update(&mut self, doc_id: &str, update_v1: Vec<u8>) -> u64 {
        if let (Some(cached), Some(rev)) = (
            self.doc_crdt_updates.get(doc_id),
            self.revisions.crdt.get(doc_id),
        ) && *cached == update_v1
        {
            return *rev;
        }
        let rev = next_revision();
        self.doc_crdt_updates.insert(doc_id.to_string(), update_v1);
        self.revisions.crdt.insert(doc_id.to_string(), rev);
        self.revisions.crdt_generation = rev;
        rev
    }

    /// Bytes of the media that the shell imported, by blob key.
    pub fn local_blobs(&self) -> &BTreeMap<String, LocalMediaBlob> {
        &self.local_blobs
    }

    /// Keep the bytes of imported media under `key`.
    pub fn put_local_blob(&mut self, key: &str, mime: &str, bytes: impl Into<Arc<Vec<u8>>>) {
        let blob = LocalMediaBlob {
            mime: mime.to_string(),
            bytes: bytes.into(),
        };
        self.local_blobs.insert(key.to_string(), blob);
    }

    /// Drop the cached CRDT state bytes of `doc_id`.
    pub fn remove_doc_crdt_update(&mut self, doc_id: &str) {
        if self.doc_crdt_updates.remove(doc_id).is_some() {
            self.revisions.crdt.remove(doc_id);
            self.revisions.crdt_generation = next_revision();
        }
    }

    /// Revision of the cached CRDT state bytes of `doc_id`.
    pub fn doc_crdt_revision(&self, doc_id: &str) -> Option<u64> {
        self.revisions.crdt.get(doc_id).copied()
    }

    /// Revision of the whole CRDT cache; it advances on every stored or dropped entry.
    pub(crate) fn crdt_generation(&self) -> u64 {
        self.revisions.crdt_generation
    }

    /// Cached CRDT entries stored after generation `since`, with their revisions.
    pub(crate) fn crdt_updates_since(
        &self,
        since: u64,
    ) -> impl Iterator<Item = (&str, u64, &[u8])> {
        self.doc_crdt_updates.iter().filter_map(move |(id, bytes)| {
            let rev = self.revisions.crdt.get(id).copied().unwrap_or(u64::MAX);
            (rev > since).then_some((id.as_str(), rev, bytes.as_slice()))
        })
    }
}

/// Typed document block rendered inside the mobile Page canvas and exported to accessibility.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MobileDocBlock {
    Paragraph {
        id: String,
        text: String,
    },
    Image {
        id: String,
        blob_key: String,
        caption: String,
        width: u32,
        height: u32,
        byte_size: usize,
        mime_type: String,
        upload_state: BlobUploadState,
    },
    Attachment {
        id: String,
        blob_key: String,
        name: String,
        mime_type: String,
        byte_size: usize,
        upload_state: BlobUploadState,
    },
}

impl MobileDocBlock {
    pub fn id(&self) -> &str {
        match self {
            Self::Paragraph { id, .. } | Self::Image { id, .. } | Self::Attachment { id, .. } => id,
        }
    }
}

/// Document record stored in the mobile shell view model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MobileDocRecord {
    pub id: String,
    pub title: String,
    pub body_preview: String,
    pub tags: Vec<String>,
    /// Time from the document metadata. `None` means the update time is absent.
    pub updated_date_ms: Option<i64>,
    /// Time for display and sorting, with the creation time as a fallback.
    pub updated_at_ms: i64,
    pub is_favorite: bool,
    pub trashed: bool,
    pub journal_date: Option<String>,
    pub primary_mode: DocMode,
    pub clock: u64,
    pub outgoing_edges: Vec<DocRefEdge>,
    pub blocks: Vec<MobileDocBlock>,
}

impl MobileDocRecord {
    fn has_journal_date(&self) -> bool {
        self.journal_date
            .as_ref()
            .is_some_and(|date| !date.is_empty())
    }

    pub(crate) fn appears_in_doc_lists(&self) -> bool {
        !self.trashed && !is_empty_journal(self.has_journal_date(), self.updated_date_ms)
    }

    /// Localized display title, falling back to the locale's untitled placeholder when empty.
    pub fn display_title(&self, locale: Locale) -> String {
        if self.title.trim().is_empty() {
            Key::MobileShellUntitledDoc.t(locale).to_string()
        } else {
            self.title.clone()
        }
    }
}
