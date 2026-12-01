//! Workspace loading from stored CRDT state for [`DesktopDocStore`].

use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use affine_store::{
    directory::{DocMode, WorkspaceDirectory},
    workspace_db::{FavoriteKind, FolderRow, UserdataTableName, WorkspaceDb, WorkspaceDbTableName},
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{read::PageSnapshot, session::PageDocSession};

use super::{
    DesktopDocMeta, DocHydrationState, DocMap, LiveDocEntry, PageWidth,
    hydration::snapshot_summary,
    mutations::{adopt_client_if_required, sync_entry_links},
    populate_note_and_surface_ids,
};

/// Directory, document entries, and folder rows of a stored workspace.
pub(crate) struct LoadedWorkspace {
    pub directory: WorkspaceDirectory,
    pub docs: DocMap,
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
            lookup: Default::default(),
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

#[derive(Default)]
struct DocPropertyFlags {
    primary_mode: Option<String>,
    page_width: Option<String>,
    journal: Option<String>,
}

#[derive(Default)]
struct RawDocPropsSlot {
    row_id: Option<String>,
    primary_mode: Option<String>,
    page_width: Option<String>,
    journal: Option<String>,
    corrupt: bool,
}

fn flush_doc_props_slot(
    by_id: &mut BTreeMap<String, (String, DocPropertyFlags)>,
    cur_pk: &str,
    slot: &mut RawDocPropsSlot,
) {
    let corrupt = slot.corrupt;
    let row_id = slot.row_id.take();
    let primary_mode = slot.primary_mode.take();
    let page_width = slot.page_width.take();
    let journal = slot.journal.take();
    slot.corrupt = false;
    if corrupt {
        return;
    }
    let Some(id) = row_id else {
        return;
    };
    let flags = DocPropertyFlags {
        primary_mode,
        page_width,
        journal,
    };
    match by_id.entry(id) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert((cur_pk.to_owned(), flags));
        }
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            if cur_pk >= entry.get().0.as_str() {
                entry.insert((cur_pk.to_owned(), flags));
            }
        }
    }
}

fn scan_doc_property_flags(db: &WorkspaceDb) -> BTreeMap<String, (String, DocPropertyFlags)> {
    let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties) else {
        return BTreeMap::new();
    };
    let mut by_id: BTreeMap<String, (String, DocPropertyFlags)> = BTreeMap::new();
    let mut cur_pk_buf = String::new();
    let mut has_cur = false;
    let mut slot = RawDocPropsSlot::default();
    table.for_each_row_field(|row_pk, field, read_text| {
        if !has_cur || row_pk != cur_pk_buf.as_str() {
            if has_cur {
                flush_doc_props_slot(&mut by_id, &cur_pk_buf, &mut slot);
            }
            cur_pk_buf.clear();
            cur_pk_buf.push_str(row_pk);
            has_cur = true;
        }
        match field {
            "id" => match read_text() {
                Some(id) => slot.row_id = Some(id),
                None => slot.corrupt = true,
            },
            "primaryMode" => {
                if let Some(value) = read_text() {
                    slot.primary_mode = Some(value);
                }
            }
            "pageWidth" => {
                if let Some(value) = read_text() {
                    slot.page_width = Some(value);
                }
            }
            "journal" => {
                if let Some(value) = read_text() {
                    slot.journal = Some(value);
                }
            }
            _ => {}
        }
    });
    if has_cur {
        flush_doc_props_slot(&mut by_id, &cur_pk_buf, &mut slot);
    }
    by_id
}

fn doc_favorite_ids(db: &WorkspaceDb) -> HashSet<String> {
    let Some(table) = db.userdata_table(UserdataTableName::Favorite) else {
        return db
            .favorites()
            .into_iter()
            .filter_map(|r| (r.target.kind == FavoriteKind::Doc).then_some(r.target.id))
            .collect();
    };
    let mut fav_ids = HashSet::new();
    let mut cur_pk_buf = String::new();
    let mut has_cur = false;
    let mut cur_doc_id: Option<String> = None;
    let mut cur_has_index = false;
    table.for_each_row_field(|row_pk, field, read_text| {
        if !has_cur || row_pk != cur_pk_buf.as_str() {
            if has_cur {
                if cur_has_index && let Some(id) = cur_doc_id.take() {
                    fav_ids.insert(id);
                }
                cur_doc_id = None;
                cur_has_index = false;
            }
            cur_pk_buf.clear();
            cur_pk_buf.push_str(row_pk);
            has_cur = true;
        }
        match field {
            "key" => {
                if let Some(id) = read_text()
                    .and_then(|key| key.strip_prefix("doc:").map(str::to_owned))
                    .filter(|id| !id.is_empty())
                {
                    cur_doc_id = Some(id);
                }
            }
            "index" => {
                if read_text().is_some() {
                    cur_has_index = true;
                }
            }
            _ => {}
        }
    });
    if has_cur
        && cur_has_index
        && let Some(id) = cur_doc_id
    {
        fav_ids.insert(id);
    }
    fav_ids
}

/// Update document property metadata fields in place from `db$docProperties`.
pub(crate) fn project_doc_properties_into(db: &WorkspaceDb, docs: &mut DocMap) -> Result<()> {
    let props_by_id = scan_doc_property_flags(db);
    for (id, entry) in docs.iter_mut() {
        let props = props_by_id.get(id).map(|(_, flags)| flags);
        entry.meta.default_mode = DocMode::from_wire(props.and_then(|p| p.primary_mode.as_deref()));
        entry.meta.page_width = PageWidth::from_wire(props.and_then(|p| p.page_width.as_deref()));
        entry.meta.journal_date = props
            .and_then(|p| p.journal.clone())
            .filter(|s| !s.is_empty());
    }
    Ok(())
}

/// Update document favorite flags in place from `db.favorites()`.
pub(crate) fn project_favorites_into(db: &WorkspaceDb, docs: &mut DocMap) {
    let favorites = doc_favorite_ids(db);
    for (id, entry) in docs.iter_mut() {
        entry.meta.is_favorite = favorites.contains(id.as_str());
    }
}

/// Read page metadata, folder rows, and document properties from `db` without creating page
/// replicas.
pub(crate) fn read_workspace_metadata(db: &WorkspaceDb) -> Result<WorkspaceMetadataProjection> {
    let folder_rows = read_folder_rows(db)?;
    let mut props_by_id = scan_doc_property_flags(db);
    let favorites = doc_favorite_ids(db);
    let root_pages = db.root().list_pages_shared().with_context(|| {
        format!(
            "failed to list pages from workspace root `{}`",
            db.space_id()
        )
    })?;

    let mut docs = BTreeMap::new();
    for page in root_pages.iter() {
        let props = props_by_id.get_mut(&page.id).map(|(_, flags)| flags);
        let default_mode =
            DocMode::from_wire(props.as_deref().and_then(|p| p.primary_mode.as_deref()));
        let page_width =
            PageWidth::from_wire(props.as_deref().and_then(|p| p.page_width.as_deref()));
        let journal_date = props
            .and_then(|p| p.journal.take())
            .filter(|s| !s.is_empty());
        let meta = DesktopDocMeta {
            id: page.id.clone(),
            title: if page.title.trim().is_empty() {
                "Untitled".to_string()
            } else {
                page.title.clone()
            },
            summary: String::new(),
            default_mode,
            page_width,
            tags: page.tags.clone(),
            is_favorite: favorites.contains(page.id.as_str()),
            trashed: page.trashed,
            journal_date,
            updated_date_ms: page.updated_date_ms,
            updated_at_ms: page.updated_date_ms.unwrap_or(page.create_date_ms),
            outgoing_refs: Vec::new(),
        };
        docs.insert(page.id.clone(), meta);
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
    let mut docs = DocMap::new();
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

type DeferredSessionRegistry = Vec<(u64, DeferredSessionEntry)>;

fn lock_deferred_registry() -> std::sync::MutexGuard<'static, DeferredSessionRegistry> {
    static REGISTRY: OnceLock<Mutex<DeferredSessionRegistry>> = OnceLock::new();
    let mut guard = REGISTRY
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.retain(|(_, entry)| entry.directory.strong_count() > 0);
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
    let entry = DeferredSessionEntry {
        directory: Arc::downgrade(dir),
        docs,
    };
    if let Some((_, current)) = guard.iter_mut().find(|(id, _)| *id == client_id) {
        *current = entry;
    } else {
        guard.push((client_id, entry));
    }
}

/// Update the stored revision of `doc_id` for a tracked local session after a cross-tab merge.
pub(crate) fn upsert_deferred_session_doc(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    doc_id: String,
    revision: u64,
) {
    let mut guard = lock_deferred_registry();
    if let Some((_, entry)) = guard.iter_mut().find(|(id, _)| *id == client_id)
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
    if let Some((_, entry)) = guard.iter_mut().find(|(id, _)| *id == client_id)
        && same_directory(&entry.directory, dir)
    {
        entry.docs.remove(doc_id);
    }
}

/// Fast check before locking a session: true only if any live local session defers `doc_id`.
pub(crate) fn has_deferred_session_doc(doc_id: &str) -> bool {
    lock_deferred_registry()
        .iter()
        .any(|(_, entry)| entry.docs.contains_key(doc_id))
}

/// Take the expected stored revision of `doc_id` if it is deferred for `(client_id, dir)`.
pub(crate) fn take_deferred_session_doc_revision(
    client_id: u64,
    dir: &Arc<Mutex<WorkspaceDirectory>>,
    doc_id: &str,
) -> Option<u64> {
    let mut guard = lock_deferred_registry();
    let (_, entry) = guard.iter_mut().find(|(id, _)| *id == client_id)?;
    if !same_directory(&entry.directory, dir) {
        return None;
    }
    entry.docs.remove(doc_id)
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::{
        DocPropertiesRow, FavoritePosition, FavoriteRef, PageIdSource,
    };
    use y_octo::{Any, DocOptions};

    use super::*;

    fn raw_table_update(rows: &[(&str, &[(&str, Any)])]) -> Vec<u8> {
        let doc = DocOptions::from_identity(99, "raw-table".into()).build();
        for (row_pk, fields) in rows {
            let mut map = doc.get_or_create_map(*row_pk).unwrap();
            for (field, val) in *fields {
                map.insert((*field).into(), val.clone()).unwrap();
            }
        }
        doc.encode_state_as_update_v1(&Default::default()).unwrap()
    }

    #[test]
    fn scan_doc_property_flags_skips_corrupt_id_and_preserves_row_id_key() {
        let mut db = WorkspaceDb::new("ws-props", "u-props", 1);
        let update = raw_table_update(&[
            // Corrupt: missing "id"
            (
                "missing-id",
                &[
                    ("primaryMode", Any::String("edgeless".into())),
                    ("journal", Any::String("2026-12-09".into())),
                ],
            ),
            // Corrupt: non-string "id"
            (
                "int-id",
                &[
                    ("id", Any::Integer(42)),
                    ("primaryMode", Any::String("edgeless".into())),
                ],
            ),
            // Valid row where row_pk != row.id
            (
                "pk-alpha",
                &[
                    ("id", Any::String("doc-actual".into())),
                    ("primaryMode", Any::String("edgeless".into())),
                    ("pageWidth", Any::String("fullWidth".into())),
                    ("journal", Any::String("2026-12-09".into())),
                ],
            ),
            // Duplicate row.id across two row_pks: lexicographically larger row_pk wins
            (
                "pk-dup-1",
                &[
                    ("id", Any::String("doc-dup".into())),
                    ("primaryMode", Any::String("page".into())),
                ],
            ),
            (
                "pk-dup-2",
                &[
                    ("id", Any::String("doc-dup".into())),
                    ("primaryMode", Any::String("edgeless".into())),
                ],
            ),
        ]);
        db.load_db_table(WorkspaceDbTableName::DocProperties, &update)
            .unwrap();

        let scanned = scan_doc_property_flags(&db);
        let reference: BTreeMap<String, DocPropertiesRow> =
            table_rows::<DocPropertiesRow>(&db, WorkspaceDbTableName::DocProperties)
                .unwrap()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect();

        assert_eq!(scanned.len(), reference.len());
        assert!(!scanned.contains_key("missing-id"));
        assert!(!scanned.contains_key("int-id"));
        assert!(!scanned.contains_key("pk-alpha"));
        for (id, ref_row) in &reference {
            let (_, flags) = scanned.get(id).expect("matching id");
            assert_eq!(flags.primary_mode, ref_row.primary_mode);
            assert_eq!(flags.page_width, ref_row.page_width);
            assert_eq!(flags.journal, ref_row.journal);
        }
    }

    #[test]
    fn doc_favorite_ids_handles_legacy_fallback_and_corrupt_favorite_rows() {
        // Case 1: no Favorite table -> legacy_favorites fallback from DocProperties.favorite == true
        let mut legacy_db = WorkspaceDb::new("ws-leg", "u-leg", 1);
        legacy_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({
                    "id": "doc-leg-fav",
                    "favorite": true,
                }),
            )
            .unwrap();
        legacy_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({
                    "id": "doc-leg-no",
                    "favorite": false,
                }),
            )
            .unwrap();
        assert!(!legacy_db.has_favorite_table());
        let leg_ids = doc_favorite_ids(&legacy_db);
        assert_eq!(leg_ids, HashSet::from(["doc-leg-fav".to_owned()]));

        // Case 2: Favorite table present -> requires both valid doc:<id> key and string index
        let mut fav_db = WorkspaceDb::new("ws-fav", "u-fav", 1);
        fav_db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Doc, "doc-ok"),
                FavoritePosition::Last,
            )
            .unwrap();
        let corrupt_update = raw_table_update(&[
            // Missing index
            (
                "doc:doc-no-idx",
                &[("key", Any::String("doc:doc-no-idx".into()))],
            ),
            // Non-string index
            (
                "doc:doc-int-idx",
                &[
                    ("key", Any::String("doc:doc-int-idx".into())),
                    ("index", Any::Integer(7)),
                ],
            ),
            // Empty doc id
            (
                "doc:",
                &[
                    ("key", Any::String("doc:".into())),
                    ("index", Any::String("a1".into())),
                ],
            ),
            // Non-doc favorite
            (
                "folder:f1",
                &[
                    ("key", Any::String("folder:f1".into())),
                    ("index", Any::String("a2".into())),
                ],
            ),
        ]);
        fav_db.merge_remote_favorites(&corrupt_update).unwrap();
        assert!(fav_db.has_favorite_table());

        let actual = doc_favorite_ids(&fav_db);
        let expected: HashSet<String> = fav_db
            .favorites()
            .into_iter()
            .filter_map(|r| (r.target.kind == FavoriteKind::Doc).then_some(r.target.id))
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(actual, HashSet::from(["doc-ok".to_owned()]));
    }

    #[test]
    fn read_workspace_metadata_1k_docs_10_custom_props_200_favorites_matches_reference() {
        let mut db = WorkspaceDb::new("ws-1k", "u-1k", 1);
        db.initialize_meta().unwrap();
        for i in 0..1000 {
            let doc_id = format!("doc-{i:04}");
            db.create_page(
                PageIdSource::Explicit(&doc_id),
                &format!("Title {i}"),
                1_700_000_000_000 + i as i64,
            )
            .unwrap();

            let mut row = serde_json::Map::new();
            row.insert("id".to_owned(), serde_json::Value::String(doc_id.clone()));
            if i % 2 == 0 {
                row.insert(
                    "primaryMode".to_owned(),
                    serde_json::Value::String("edgeless".to_owned()),
                );
            }
            if i % 3 == 0 {
                row.insert(
                    "pageWidth".to_owned(),
                    serde_json::Value::String("fullWidth".to_owned()),
                );
            }
            if i % 7 == 0 {
                row.insert(
                    "journal".to_owned(),
                    serde_json::Value::String("2026-12-09".to_owned()),
                );
            }
            for p in 0..10 {
                row.insert(
                    format!("custom:p{p}"),
                    serde_json::Value::String(format!("v-{i}-{p}")),
                );
            }
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::Value::Object(row),
            )
            .unwrap();

            if i < 200 {
                db.place_favorite(
                    &FavoriteRef::new(FavoriteKind::Doc, &doc_id),
                    FavoritePosition::Last,
                )
                .unwrap();
            }
        }

        let actual = read_workspace_metadata(&db).unwrap();
        let ref_props: BTreeMap<String, DocPropertiesRow> =
            table_rows::<DocPropertiesRow>(&db, WorkspaceDbTableName::DocProperties)
                .unwrap()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect();
        let ref_favs: HashSet<FavoriteRef> = db.favorites().into_iter().map(|r| r.target).collect();

        assert_eq!(actual.docs.len(), 1000);
        for (id, meta) in &actual.docs {
            let props = ref_props.get(id);
            assert_eq!(
                meta.default_mode,
                DocMode::from_wire(props.and_then(|p| p.primary_mode.as_deref()))
            );
            assert_eq!(
                meta.page_width,
                PageWidth::from_wire(props.and_then(|p| p.page_width.as_deref()))
            );
            assert_eq!(
                meta.journal_date,
                props
                    .and_then(|p| p.journal.clone())
                    .filter(|s| !s.is_empty())
            );
            assert_eq!(
                meta.is_favorite,
                ref_favs.contains(&FavoriteRef::new(FavoriteKind::Doc, id))
            );
        }
    }

    #[test]
    fn journal_visibility_projection_keeps_page_facts_and_normalizes_empty_journal() {
        let mut db = WorkspaceDb::new("ws-shared-meta", "u-shared", 1);
        db.initialize_meta().unwrap();
        db.create_page(
            PageIdSource::Explicit("doc-blank"),
            "   \t ",
            1_700_000_001_000,
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({"id": "doc-blank", "journal": ""}),
        )
        .unwrap();
        db.create_page(
            PageIdSource::Explicit("doc-tagged"),
            "Named",
            1_700_000_002_000,
        )
        .unwrap();
        db.set_page_tags("doc-tagged", &["t1".to_owned(), "t2".to_owned()])
            .unwrap();
        db.create_page(
            PageIdSource::Explicit("doc-trash"),
            "Gone",
            1_700_000_003_000,
        )
        .unwrap();
        db.trash_page("doc-trash", 1_700_000_050_000).unwrap();

        let actual = read_workspace_metadata(&db).unwrap();
        let ref_pages = db.root().list_pages().unwrap();
        assert_eq!(actual.docs.len(), ref_pages.len());
        for page in ref_pages {
            let meta = actual.docs.get(&page.id).expect("projected doc");
            let expected_title = if page.title.trim().is_empty() {
                "Untitled"
            } else {
                page.title.as_str()
            };
            assert_eq!(meta.id, page.id);
            assert_eq!(meta.title, expected_title);
            assert_eq!(meta.tags, page.tags);
            assert_eq!(meta.trashed, page.trashed);
            assert_eq!(meta.updated_date_ms, page.updated_date_ms);
            assert_eq!(
                meta.updated_at_ms,
                page.updated_date_ms.unwrap_or(page.create_date_ms)
            );
        }
        assert_eq!(actual.docs["doc-blank"].title, "Untitled");
        assert_eq!(actual.docs["doc-blank"].journal_date, None);
        assert!(!actual.docs["doc-blank"].is_empty_journal());
        assert_eq!(actual.docs["doc-tagged"].tags, vec!["t1", "t2"]);
        assert_eq!(actual.docs["doc-tagged"].updated_at_ms, 1_700_000_002_000);
        assert!(actual.docs["doc-trash"].trashed);
    }
}
