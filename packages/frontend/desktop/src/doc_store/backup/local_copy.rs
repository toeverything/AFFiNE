//! Local-copy workspace snapshotting and blob reference key scanning for [`DesktopDocStore`].

use std::collections::{BTreeMap, BTreeSet};

use affine_store::workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES};
use anyhow::Context as _;
use blocksuite_playground_doc::{
    crdt_v1::TRUSTED_INTEGRATION_MAX_STEPS,
    crdt_v1::{merge_crdt_updates_v1, validate_crdt_snapshot_v1},
    read::{BlockContent, PageSnapshot},
};

use super::{
    DesktopDocStore, DesktopWorkspace, DocHydrationState, WorkspaceBucket, WorkspaceKind,
    export::{read_page, read_page_content},
    load_workspace, populate_note_and_surface_ids, try_random_client_id,
};

const MAX_VALUE_DEPTH: usize = 64;

/// The stored documents and files that a local copy takes.
#[derive(Default)]
pub(crate) struct StoredCopy {
    pub(crate) docs: BTreeMap<String, Vec<u8>>,
    pub(crate) blobs: BTreeMap<String, (String, Vec<u8>)>,
}

/// A read of the live replica database for a local copy. The read runs on any thread and needs no
/// session lock. The copy then merges it with the pages that the session holds.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct StoredCopyRead {
    lease: affine_client::LiveDocLease,
    /// The content of the open pages at the start, which can refer to more files.
    open: BTreeMap<String, Vec<u8>>,
    writes: Vec<(String, u64)>,
}

#[cfg(not(target_family = "wasm"))]
impl StoredCopyRead {
    /// Return `None` for a session without a live database.
    pub(crate) fn new(session: &affine_client::WorkspaceSession) -> Option<Self> {
        let lease = session.stored_copy_lease()?;
        let open = session
            .open_doc_revisions()
            .filter_map(|(id, _)| Some((id.to_owned(), session.doc_update_v1(id)?)))
            .collect();
        Some(Self {
            lease,
            open,
            writes: writes_of(session),
        })
    }

    pub(crate) fn read(&self) -> anyhow::Result<StoredCopy> {
        let docs = self
            .lease
            .read_all_docs()
            .context("Cannot read stored documents")?;
        let mut keys = BTreeSet::new();
        for (id, bytes) in docs.iter().chain(&self.open) {
            // The copy itself refuses a page that does not decode after its merge.
            if let Ok(snapshot) = read_page_content(id, bytes) {
                collect_blob_keys(&snapshot, &mut keys);
            }
        }
        let keys: Vec<String> = keys.into_iter().collect();
        let blobs = self
            .lease
            .read_blobs(&keys)
            .context("Cannot read stored files")?;
        Ok(StoredCopy { docs, blobs })
    }

    /// Whether the read and the pages that `session` holds still make up the whole workspace: no
    /// local change came since, and no page that was open went back to the store.
    pub(crate) fn is_current(&self, session: &affine_client::WorkspaceSession) -> bool {
        self.writes == writes_of(session) && self.open.keys().all(|id| session.is_doc_loaded(id))
    }
}

#[cfg(not(target_family = "wasm"))]
fn writes_of(session: &affine_client::WorkspaceSession) -> Vec<(String, u64)> {
    session
        .local_write_seqs()
        .map(|(id, seq)| (id.to_owned(), seq))
        .collect()
}

/// The documents, the blobs (`key`, `mime`, `bytes`), and the shell bucket of a local copy.
pub(crate) struct LocalCopySnapshot {
    pub(crate) docs: Vec<(String, Vec<u8>)>,
    pub(crate) blobs: Vec<(String, String, Vec<u8>)>,
    pub(crate) bucket: WorkspaceBucket,
}

fn merge_copy_updates(doc_id: &str, updates: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
    let segments: Vec<_> = updates.iter().map(Vec::as_slice).collect();
    merge_crdt_updates_v1(&segments).with_context(|| format!("Cannot merge document {doc_id}"))
}

fn copy_table_update(
    doc_id: &str,
    memory: Option<&affine_store::workspace_db::YjsTableDoc>,
    disk: Option<Vec<u8>>,
) -> anyhow::Result<Option<Vec<u8>>> {
    let memory = memory.map(|table| table.encode_update_v1()).transpose()?;
    let updates: Vec<_> = [memory, disk].into_iter().flatten().collect();
    if updates.is_empty() {
        return Ok(None);
    }
    let bytes = merge_copy_updates(doc_id, &updates)?;
    validate_crdt_snapshot_v1(&bytes)
        .with_context(|| format!("Cannot decode document {doc_id}"))?;
    Ok(Some(bytes))
}

/// Add the blob keys that the images and attachments of `snapshot` refer to.
fn collect_blob_keys(snapshot: &PageSnapshot, keys: &mut BTreeSet<String>) {
    for node in snapshot.root.iter().chain(&snapshot.detached) {
        for block in node.walk() {
            if let BlockContent::Image { source_id, .. }
            | BlockContent::Attachment { source_id, .. } = &block.content
                && !source_id.is_empty()
            {
                keys.insert(source_id.clone());
            }
        }
    }
}

fn collect_candidate_strings(
    value: &y_octo::Value,
    candidates: &BTreeSet<String>,
    found: &mut BTreeSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        depth <= MAX_VALUE_DEPTH,
        "A document nests values deeper than {MAX_VALUE_DEPTH} levels"
    );
    match value {
        y_octo::Value::Any(any) => collect_candidate_any(any, candidates, found, depth),
        y_octo::Value::Map(map) => map
            .values()
            .try_for_each(|v| collect_candidate_strings(&v, candidates, found, depth + 1)),
        y_octo::Value::Array(array) => array
            .iter()
            .try_for_each(|v| collect_candidate_strings(&v, candidates, found, depth + 1)),
        _ => Ok(()),
    }
}

fn collect_candidate_any(
    any: &y_octo::Any,
    candidates: &BTreeSet<String>,
    found: &mut BTreeSet<String>,
    depth: usize,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        depth <= MAX_VALUE_DEPTH,
        "A document nests values deeper than {MAX_VALUE_DEPTH} levels"
    );
    match any {
        y_octo::Any::String(text) if candidates.contains(text) => {
            found.insert(text.clone());
            Ok(())
        }
        y_octo::Any::Object(object) => object
            .values()
            .try_for_each(|v| collect_candidate_any(v, candidates, found, depth + 1)),
        y_octo::Any::Array(values) => values
            .iter()
            .try_for_each(|v| collect_candidate_any(v, candidates, found, depth + 1)),
        _ => Ok(()),
    }
}

impl DesktopDocStore {
    /// Record keys of `candidates` found in any top-level map or sequence of `doc_id`.
    ///
    /// Fails closed if `bytes` does not decode in full or a top-level root reads as neither.
    pub fn collect_doc_blob_keys(
        doc_id: &str,
        bytes: &[u8],
        candidates: &BTreeSet<String>,
        found: &mut BTreeSet<String>,
    ) -> anyhow::Result<()> {
        use y_octo::{DocOptions, Update};

        if bytes.is_empty() || bytes == [0, 0] {
            return Ok(());
        }
        let mut doc = DocOptions::from_identity(0, String::new())
            .auto_gc(false)
            .build()
            .with_max_remote_integration_steps(TRUSTED_INTEGRATION_MAX_STEPS);
        Update::decode_v1(bytes)
            .and_then(|update| doc.apply_update(update))
            .with_context(|| format!("Cannot decode document {doc_id}"))?;
        anyhow::ensure!(
            !doc.has_pending_updates(),
            "Document {doc_id} is not complete"
        );
        for root in doc.keys() {
            // A root keeps keyed values or a sequence. A root that reads as neither fails
            // the check, so no reference stays hidden.
            let values = if doc.root_has_sequence_content(&root) {
                doc.get_or_create_array(&root).map(|array| array.iter())
            } else {
                doc.get_map(&root).map(|map| map.values())
            };
            let values =
                values.with_context(|| format!("Cannot read {root} of document {doc_id}"))?;
            for value in values {
                collect_candidate_strings(&value, candidates, found, 0)
                    .with_context(|| format!("Cannot read document {doc_id}"))?;
            }
        }
        Ok(())
    }

    /// Return the keys of `candidates` that a document of `sources` refers to.
    ///
    /// A key counts as referenced when any string in a top-level map of any document holds it:
    /// the workspace avatar and every other `meta` field, each block of any flavour (with
    /// `prop:sourceId` of images and attachments), and each row of the `db$*` and `userdata$*`
    /// tables. A document that does not decode in full fails the whole check.
    pub(crate) fn referenced_blob_keys(
        sources: &[(String, Vec<u8>)],
        candidates: &BTreeSet<String>,
    ) -> anyhow::Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for (doc_id, bytes) in sources {
            Self::collect_doc_blob_keys(doc_id, bytes, candidates, &mut found)?;
        }
        Ok(found)
    }

    pub(crate) fn allocate_unique_local_copy_id(&self, base_workspace_id: &str) -> String {
        std::iter::once(format!("{base_workspace_id}-local"))
            .chain((2u64..).map(|n| format!("{base_workspace_id}-local-{n}")))
            .find(|c| self.workspaces.iter().all(|ws| ws.id != *c))
            .unwrap_or_default()
    }

    /// Snapshot every document and blob of `shell_workspace_id` for a local copy.
    ///
    /// The copy merges the shell state, the documents that `source_session` holds, and the
    /// SQLite file of the active workspace. A document that no view opened thus keeps its stored
    /// content, and a document that only the SQLite file holds is copied too. A document or blob
    /// that does not read or decode stops the snapshot with an error.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn snapshot_workspace_for_local_copy(
        &self,
        shell_workspace_id: &str,
        local_copy_id: &str,
        source_session: &affine_client::WorkspaceSession,
        shell_blobs: BTreeMap<String, Vec<u8>>,
    ) -> anyhow::Result<LocalCopySnapshot> {
        if self.sqlite_backing.is_none()
            && let Some(read) = StoredCopyRead::new(source_session)
        {
            return self.snapshot_workspace_for_local_copy_with_stored(
                shell_workspace_id,
                local_copy_id,
                source_session,
                read.read()?,
                shell_blobs,
            );
        }
        self.snapshot_workspace_for_local_copy_with_cold_docs(
            shell_workspace_id,
            local_copy_id,
            source_session,
            BTreeMap::new(),
            shell_blobs,
        )
    }

    /// Snapshot a workspace whose cold pages the caller read before into `cold_docs`.
    pub(crate) fn snapshot_workspace_for_local_copy_with_cold_docs(
        &self,
        shell_workspace_id: &str,
        local_copy_id: &str,
        source_session: &affine_client::WorkspaceSession,
        cold_docs: BTreeMap<String, Vec<u8>>,
        shell_blobs: BTreeMap<String, Vec<u8>>,
    ) -> anyhow::Result<LocalCopySnapshot> {
        self.snapshot_workspace_for_local_copy_with_stored(
            shell_workspace_id,
            local_copy_id,
            source_session,
            StoredCopy {
                docs: cold_docs,
                blobs: BTreeMap::new(),
            },
            shell_blobs,
        )
    }

    /// Snapshot a workspace whose cold pages and files the caller read before into `stored`.
    ///
    /// Every page merges with the live edits of the shell and of `source_session`. A page without
    /// a page root after the merge stops the snapshot.
    pub(crate) fn snapshot_workspace_for_local_copy_with_stored(
        &self,
        shell_workspace_id: &str,
        local_copy_id: &str,
        source_session: &affine_client::WorkspaceSession,
        stored: StoredCopy,
        shell_blobs: BTreeMap<String, Vec<u8>>,
    ) -> anyhow::Result<LocalCopySnapshot> {
        anyhow::ensure!(
            self.active_workspace().id == shell_workspace_id,
            "The workspace is no longer open"
        );
        let mut bucket = WorkspaceBucket::empty_for_workspace(local_copy_id)
            .ok_or_else(|| anyhow::anyhow!("no random source for the local copy"))?;
        bucket.folder_rows = self.folder_rows.clone();
        bucket.collections = self.collections.clone();
        bucket.tag_colors = self.tag_colors.clone();
        bucket.link_graph = self.link_graph.clone();

        let StoredCopy {
            docs: mut stored_docs,
            mut blobs,
        } = stored;
        #[cfg(not(target_family = "wasm"))]
        if let Some(stored) = &self.sqlite_backing {
            anyhow::ensure!(
                stored.space_id == shell_workspace_id,
                "The stored workspace does not match this account and workspace"
            );
            for doc_id in stored
                .list_doc_ids()
                .context("Cannot list stored documents")?
            {
                if let Some(bytes) = stored
                    .load_doc_update(&doc_id)
                    .with_context(|| format!("Cannot read document {doc_id}"))?
                {
                    stored_docs.insert(doc_id, bytes);
                }
            }
            for (key, mime, data) in stored
                .load_all_blobs()
                .context("Cannot read stored files")?
            {
                blobs.insert(key, (mime, data));
            }
        }
        stored_docs.retain(|id, _| !source_session.is_permanently_deleted(id));
        for (key, data) in shell_blobs {
            blobs
                .entry(key)
                .or_insert_with(|| ("application/octet-stream".to_owned(), data));
        }

        let db = bucket.directory.db_mut();
        let mut docs = Vec::new();
        {
            let session_dir = source_session.directory().lock_directory();
            let (primary, fallback) = (session_dir.db(), self.directory.db());
            let mut roots = vec![primary.root().encode_update_v1()?];
            roots.extend(stored_docs.remove(shell_workspace_id));
            let root = merge_copy_updates(shell_workspace_id, &roots)?;
            validate_crdt_snapshot_v1(&root).context("Cannot decode the workspace root")?;
            *db = affine_store::workspace_db::WorkspaceDb::from_root_update_v1(
                local_copy_id,
                affine_store::LOCAL_USER_ID,
                try_random_client_id()?,
                &root,
                &[],
            )?;
            for &table in WORKSPACE_DB_TABLE_NAMES {
                let id = table.local_doc_id();
                let mem = primary.db_table(table).or_else(|| fallback.db_table(table));
                if let Some(bytes) = copy_table_update(&id, mem, stored_docs.remove(&id))? {
                    db.load_db_table(table, &bytes)?;
                    docs.push((id, bytes));
                }
            }
            let local_uid = db.user_id().to_owned();
            for &table in USERDATA_TABLE_NAMES {
                let (local_id, cloud_id) = (
                    table.local_doc_id(&local_uid),
                    table.local_doc_id(primary.user_id()),
                );
                let mem = primary
                    .userdata_table(table)
                    .or_else(|| fallback.userdata_table(table));
                let disk = stored_docs
                    .remove(&cloud_id)
                    .or_else(|| stored_docs.remove(&local_id));
                if let Some(bytes) = copy_table_update(&local_id, mem, disk)? {
                    db.load_userdata_table(table, &bytes)?;
                    docs.push((local_id, bytes));
                }
            }
        }
        for (id, entry) in &self.docs {
            if db.root().get_page(id)?.is_none() {
                db.create_page(
                    affine_store::workspace_db::PageIdSource::Explicit(id),
                    &entry.meta.title,
                    entry.meta.updated_at_ms.max(1),
                )?;
            }
        }
        let db = bucket.directory.into_db();
        let loaded = load_workspace(db, try_random_client_id()?)?;
        bucket.directory = loaded.directory;
        bucket.docs = loaded.docs;
        if self.has_readonly_sqlite_backing() {
            bucket.folder_rows = loaded.folder_rows;
        }

        let mut updates = BTreeMap::<String, Vec<Vec<u8>>>::new();
        for (doc_id, _) in source_session.open_doc_revisions() {
            let bytes = source_session
                .doc_update_v1(doc_id)
                .with_context(|| format!("Cannot encode document {doc_id}"))?;
            updates.entry(doc_id.to_owned()).or_default().push(bytes);
        }

        for (doc_id, bytes) in stored_docs {
            if doc_id.starts_with("db$") || doc_id.starts_with("userdata$") {
                validate_crdt_snapshot_v1(&bytes)
                    .with_context(|| format!("Cannot decode document {doc_id}"))?;
                docs.push((doc_id, bytes));
            } else {
                updates.entry(doc_id).or_default().push(bytes);
            }
        }

        let mut blob_keys = BTreeSet::new();
        for id in bucket.docs.keys() {
            updates.entry(id.clone()).or_default();
        }
        let local_ready = !self.has_readonly_sqlite_backing();
        for (doc_id, entry) in &self.docs {
            if entry.is_hydrated()
                || (entry.hydration == DocHydrationState::Unchecked && local_ready)
            {
                updates
                    .entry(doc_id.clone())
                    .or_default()
                    .push(entry.encode_update_v1()?);
            }
        }
        for (doc_id, updates) in updates {
            let bytes = merge_copy_updates(&doc_id, &updates)?;
            let snapshot = if bucket.docs.contains_key(&doc_id) {
                read_page(&doc_id, &bytes)?
            } else {
                read_page_content(&doc_id, &bytes)?
            };
            collect_blob_keys(&snapshot, &mut blob_keys);
            if let Some(entry) = bucket.docs.get_mut(&doc_id) {
                if let Some(source) = self.docs.get(&doc_id) {
                    entry.meta = source.meta.clone();
                }
                let session = entry.ensure_session()?;
                session.apply_remote_update_v1(&bytes)?;
                entry.revision = session.revision();
                populate_note_and_surface_ids(entry, &snapshot);
                entry.set_snapshot(snapshot.into());
                entry.hydration = DocHydrationState::Hydrated;
            }
            docs.push((doc_id, bytes));
        }
        for key in &blob_keys {
            if let (Some(r), Some(d)) = (
                source_session.blob_record(key),
                source_session.blob_bytes(key),
            ) {
                blobs.insert(key.clone(), (r.mime_type.clone(), d.to_vec()));
            }
            anyhow::ensure!(blobs.contains_key(key), "Cannot read file {key}");
        }
        // Encode the root last: it now also registers the pages that the copy created.
        let root_bin = bucket.directory.db().root().encode_update_v1()?;
        docs.insert(0, (local_copy_id.to_owned(), root_bin));
        let _ = bucket.directory.db_mut().drain_pending_updates();
        let blobs = blobs.into_iter().map(|(k, (m, d))| (k, m, d)).collect();
        Ok(LocalCopySnapshot {
            docs,
            blobs,
            bucket,
        })
    }

    pub(crate) fn append_local_workspace_with_bucket(
        &mut self,
        id: String,
        name: String,
        bucket: WorkspaceBucket,
    ) -> usize {
        let index = self.workspaces.len();
        let kind = WorkspaceKind::Local;
        self.workspaces.push(DesktopWorkspace { id, name, kind });
        self.workspace_buckets.insert(index, bucket);
        index
    }
}
