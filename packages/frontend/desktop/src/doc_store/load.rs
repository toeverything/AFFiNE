//! Workspace loading from stored CRDT state for [`DesktopDocStore`].

use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use affine_store::{
    directory::{DocMode, WorkspaceDirectory},
    workspace_db::{
        DocPropertiesRow, FavoriteKind, FavoriteRef, FolderRow, WorkspaceDb, WorkspaceDbTableName,
    },
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{read::PageSnapshot, session::PageDocSession};

use super::{
    DesktopDocMeta, DocHydrationState, LiveDocEntry, PageWidth,
    hydration::snapshot_summary,
    mutations::{adopt_client_if_required, sync_entry_links},
    populate_note_and_surface_ids,
};

/// Directory, document entries, and folder rows of a stored workspace.
pub(crate) struct LoadedWorkspace {
    pub directory: WorkspaceDirectory,
    pub docs: BTreeMap<String, LiveDocEntry>,
    pub folder_rows: Vec<FolderRow>,
}

/// Document metadata and folder rows read from a workspace database without page replicas.
pub(crate) struct WorkspaceMetadataProjection {
    pub docs: BTreeMap<String, DesktopDocMeta>,
    pub folder_rows: Vec<FolderRow>,
}

/// Directory, document metadata, and folder rows of a stored workspace without page replicas.
pub(crate) struct LoadedWorkspaceMetadata {
    pub directory: WorkspaceDirectory,
    pub docs: BTreeMap<String, DesktopDocMeta>,
    pub folder_rows: Vec<FolderRow>,
}

fn table_rows<T: serde::de::DeserializeOwned>(
    db: &WorkspaceDb,
    table: WorkspaceDbTableName,
) -> Result<Vec<T>> {
    match db.db_table(table) {
        Some(rows) => rows.list_rows::<T>().with_context(|| {
            format!(
                "failed to read rows from workspace table `{}`",
                table.local_doc_id()
            )
        }),
        None => Ok(Vec::new()),
    }
}

/// Build an unhydrated document entry with an empty replica under `client_id`.
pub(crate) fn unhydrated_doc_entry(meta: DesktopDocMeta, client_id: u64) -> Result<LiveDocEntry> {
    let session = PageDocSession::new(&meta.id, client_id)?;
    let snapshot = session.read_page_snapshot()?;
    Ok(LiveDocEntry {
        meta,
        session,
        note_id: String::new(),
        surface_id: String::new(),
        snapshot,
        revision: 0,
        hydration: DocHydrationState::Unchecked,
    })
}

/// Build a hydrated document entry from stored CRDT update bytes under `client_id`.
pub(crate) fn hydrated_doc_entry(
    mut meta: DesktopDocMeta,
    client_id: u64,
    bytes: &[u8],
) -> Result<LiveDocEntry> {
    let mut session = PageDocSession::new(&meta.id, client_id)?;
    if !bytes.is_empty() && bytes != [0, 0] {
        session
            .apply_remote_update_v1(bytes)
            .with_context(|| format!("failed to apply CRDT update for `{}`", meta.id))?;
        adopt_client_if_required(&mut session);
    }
    let snapshot = session
        .read_page_snapshot()
        .with_context(|| format!("failed to read page snapshot for `{}`", meta.id))?;
    if meta.summary.is_empty() {
        meta.summary = snapshot_summary(&snapshot);
    }
    let revision = session.revision();
    let mut entry = LiveDocEntry {
        meta,
        session,
        note_id: String::new(),
        surface_id: String::new(),
        snapshot: PageSnapshot {
            doc_id: String::new(),
            root: None,
            detached: Vec::new(),
            surface_ref_registration: Default::default(),
        },
        revision,
        hydration: DocHydrationState::Hydrated,
    };
    populate_note_and_surface_ids(&mut entry, &snapshot);
    entry.snapshot = snapshot;
    let _ = sync_entry_links(&mut entry);
    Ok(entry)
}

/// Read folder rows stored in `db$folders`.
pub(crate) fn read_folder_rows(db: &WorkspaceDb) -> Result<Vec<FolderRow>> {
    table_rows::<FolderRow>(db, WorkspaceDbTableName::Folders)
}

/// Update document property metadata fields in place from `db$docProperties`.
pub(crate) fn project_doc_properties_into(
    db: &WorkspaceDb,
    docs: &mut BTreeMap<String, LiveDocEntry>,
) -> Result<()> {
    let props_by_id: BTreeMap<String, DocPropertiesRow> =
        table_rows::<DocPropertiesRow>(db, WorkspaceDbTableName::DocProperties)?
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
    for (id, entry) in docs.iter_mut() {
        let props = props_by_id.get(id);
        entry.meta.default_mode = DocMode::from_wire(props.and_then(|p| p.primary_mode.as_deref()));
        entry.meta.page_width = PageWidth::from_wire(props.and_then(|p| p.page_width.as_deref()));
        entry.meta.journal_date = props
            .and_then(|p| p.journal.clone())
            .filter(|s| !s.is_empty());
    }
    Ok(())
}

/// Update document favorite flags in place from `db.favorites()`.
pub(crate) fn project_favorites_into(db: &WorkspaceDb, docs: &mut BTreeMap<String, LiveDocEntry>) {
    let favorites: HashSet<FavoriteRef> = db.favorites().into_iter().map(|r| r.target).collect();
    for (id, entry) in docs.iter_mut() {
        entry.meta.is_favorite = favorites.contains(&FavoriteRef::new(FavoriteKind::Doc, id));
    }
}

/// Read page metadata, folder rows, and document properties from `db` without creating page
/// replicas.
pub(crate) fn read_workspace_metadata(db: &WorkspaceDb) -> Result<WorkspaceMetadataProjection> {
    let folder_rows = read_folder_rows(db)?;
    let props_by_id: BTreeMap<String, DocPropertiesRow> =
        table_rows::<DocPropertiesRow>(db, WorkspaceDbTableName::DocProperties)?
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
    let favorites: HashSet<FavoriteRef> = db.favorites().into_iter().map(|r| r.target).collect();
    let root_pages = db.root().list_pages().with_context(|| {
        format!(
            "failed to list pages from workspace root `{}`",
            db.space_id()
        )
    })?;

    let mut docs = BTreeMap::new();
    for page in root_pages {
        let props = props_by_id.get(&page.id);
        let meta = DesktopDocMeta {
            id: page.id.clone(),
            title: if page.title.trim().is_empty() {
                "Untitled".to_string()
            } else {
                page.title.clone()
            },
            summary: String::new(),
            default_mode: DocMode::from_wire(props.and_then(|p| p.primary_mode.as_deref())),
            page_width: PageWidth::from_wire(props.and_then(|p| p.page_width.as_deref())),
            tags: page.tags.clone(),
            is_favorite: favorites.contains(&FavoriteRef::new(FavoriteKind::Doc, &page.id)),
            trashed: page.trashed,
            journal_date: props
                .and_then(|p| p.journal.clone())
                .filter(|s| !s.is_empty()),
            updated_at_ms: page.updated_date_ms.unwrap_or(page.create_date_ms),
            outgoing_refs: Vec::new(),
        };
        docs.insert(page.id, meta);
    }
    Ok(WorkspaceMetadataProjection { docs, folder_rows })
}

/// List the page metadata, folder rows, and document properties stored in `db` without creating
/// page replicas.
pub(crate) fn load_workspace_metadata(db: WorkspaceDb) -> Result<LoadedWorkspaceMetadata> {
    let WorkspaceMetadataProjection { docs, folder_rows } = read_workspace_metadata(&db)?;
    Ok(LoadedWorkspaceMetadata {
        directory: WorkspaceDirectory::new(db),
        docs,
        folder_rows,
    })
}

/// List the pages of `db` as unhydrated entries with the folder rows and document properties
/// that `db` stores. Each page gets an empty replica under `client_id`.
pub(crate) fn load_workspace(db: WorkspaceDb, client_id: u64) -> Result<LoadedWorkspace> {
    let LoadedWorkspaceMetadata {
        directory,
        docs: metas,
        folder_rows,
    } = load_workspace_metadata(db)?;
    let mut docs = BTreeMap::new();
    for (id, meta) in metas {
        docs.insert(id, unhydrated_doc_entry(meta, client_id)?);
    }
    Ok(LoadedWorkspace {
        directory,
        docs,
        folder_rows,
    })
}

struct DeferredSessionEntry {
    directory: Weak<Mutex<WorkspaceDirectory>>,
    docs: BTreeMap<String, u64>,
}

fn deferred_session_registry() -> &'static Mutex<BTreeMap<u64, DeferredSessionEntry>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<u64, DeferredSessionEntry>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn lock_deferred_registry() -> std::sync::MutexGuard<'static, BTreeMap<u64, DeferredSessionEntry>> {
    let mut guard = deferred_session_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, entry| entry.directory.strong_count() > 0);
    guard
}

fn same_directory(
    weak: &Weak<Mutex<WorkspaceDirectory>>,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
) -> bool {
    weak.upgrade()
        .is_some_and(|strong| Arc::ptr_eq(&strong, dir))
}

/// Record stored documents whose baselines are durably present for `session` but omitted from
/// `session.open_docs` until first edit, keyed by `(client_id, shared_directory)` and revision.
pub(crate) fn record_deferred_session_docs(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    docs: BTreeMap<String, u64>,
) {
    let mut guard = lock_deferred_registry();
    guard.insert(
        client_id,
        DeferredSessionEntry {
            directory: Arc::downgrade(dir),
            docs,
        },
    );
}

/// Update the stored revision of `doc_id` for a tracked local session after a cross-tab merge.
pub(crate) fn upsert_deferred_session_doc(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    doc_id: String,
    revision: u64,
) {
    let mut guard = lock_deferred_registry();
    if let Some(entry) = guard.get_mut(&client_id)
        && same_directory(&entry.directory, dir)
    {
        entry.docs.insert(doc_id, revision);
    }
}

/// Remove `doc_id` from a tracked local session's deferred set (for example on deletion).
pub(crate) fn remove_deferred_session_doc(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    doc_id: &str,
) {
    let mut guard = lock_deferred_registry();
    if let Some(entry) = guard.get_mut(&client_id)
        && same_directory(&entry.directory, dir)
    {
        entry.docs.remove(doc_id);
    }
}

/// Fast check before locking a session: true only if any live local session defers `doc_id`.
pub(crate) fn has_deferred_session_doc(doc_id: &str) -> bool {
    lock_deferred_registry()
        .values()
        .any(|entry| entry.docs.contains_key(doc_id))
}

/// Take the expected stored revision of `doc_id` if it is deferred for `(client_id, dir)`.
pub(crate) fn take_deferred_session_doc_revision(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    doc_id: &str,
) -> Option<u64> {
    let mut guard = lock_deferred_registry();
    let entry = guard.get_mut(&client_id)?;
    if !same_directory(&entry.directory, dir) {
        return None;
    }
    entry.docs.remove(doc_id)
}
