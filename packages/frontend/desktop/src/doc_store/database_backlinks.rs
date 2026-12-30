//! Rows of `affine:database` blocks in other documents that link to a document, and edits of
//! their cells.
//!
//! [`DatabaseBacklinks`] keeps the sorted rows of one document between frames and builds
//! them again only when the link graph, the document metadata, a document that links to the
//! target, or the template flags change. It reads the cells of a row only when a caller asks
//! for them, once per revision of the row's document.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    rc::Rc,
    sync::{TryLockError, Weak},
};

use affine_client::doc_backlinks::{
    DatabaseBacklinkRow as ClientBacklinkRow, DatabaseCellEdit as ClientCellEdit,
    MAX_DATABASE_BACKLINK_CANDIDATES, NameKey,
    edit_database_backlink_cell_with_snapshot as edit_client_cell_with_snapshot, row_key,
    shown_cells, snapshot_candidate_metas,
};
use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName};
use blocksuite_editor::database::TAG_COLOR_PALETTE;
use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseCellValue, DatabaseColumn, DatabaseData},
    schema::DatabaseCellSpec,
    try_random_client_id,
};

use super::{DesktopDocStore, navigation::resolve_tag_color};

/// One row of an `affine:database` block in another document that links to a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseBacklink {
    pub doc_id: String,
    pub doc_title: String,
    pub database_id: String,
    pub database_name: String,
    pub row_id: String,
    /// `<doc_id>/<database_id>/<row_id>`, unique among the rows of one document.
    pub key: String,
}

/// A column that the panel shows and the value of one row in it.
pub type DatabaseBacklinkCell = (DatabaseColumn, DatabaseCellValue);

/// A linked row together with its cells, sorted by column name.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseBacklinkRow {
    pub row: DatabaseBacklink,
    pub cells: Rc<[DatabaseBacklinkCell]>,
}

impl Deref for DatabaseBacklinkRow {
    type Target = DatabaseBacklink;

    fn deref(&self) -> &DatabaseBacklink {
        &self.row
    }
}

/// A value written to one database backlink cell.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DatabaseCellEdit {
    /// Replace the plain text of a `rich-text` cell. Only the changed range is spliced, so
    /// marks and references outside it stay.
    RichText(String),
    /// Add or remove one option of a `multi-select` cell.
    ToggleOption(String),
    /// Replace the cell value.
    Value(DatabaseCellSpec),
    /// Add an option named `value` to the column and select it in the cell, as `0.27.5`
    /// `TagsInlineEditor` does when its query matches no option.
    CreateOption(String),
    /// Rename or recolor an option of the column.
    UpdateOption {
        id: String,
        value: String,
        color: String,
    },
    /// Remove an option from the column and from every cell that holds it.
    DeleteOption(String),
}

/// Builds of the linked rows and reads of row cells on the current thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DatabaseBacklinkWork {
    pub row_builds: u64,
    pub cell_reads: u64,
}

thread_local! {
    static WORK: Cell<DatabaseBacklinkWork> = const {
        Cell::new(DatabaseBacklinkWork { row_builds: 0, cell_reads: 0 })
    };
}

fn count(update: impl FnOnce(&mut DatabaseBacklinkWork)) {
    WORK.with(|work| {
        let mut value = work.get();
        update(&mut value);
        work.set(value);
    });
}

/// The linked rows of one document, kept between frames, and the cells read so far.
#[derive(Default)]
pub struct DatabaseBacklinks {
    built: Option<Built>,
    /// Cells by row key, with the revision of the row's document that they were read at.
    cells: BTreeMap<String, (u64, Rc<[DatabaseBacklinkCell]>)>,
}

struct Built {
    target: String,
    workspace: String,
    connected: bool,
    meta_rev: u64,
    link_updates: u64,
    /// The revision of the document properties table that the template flags come from, or
    /// `None` when another thread held the table and the flags came from the store's copy.
    templates: Option<Option<u64>>,
    /// The documents that link to the target, at the revisions that the rows came from.
    sources: Vec<(String, u64)>,
    rows: Rc<[DatabaseBacklink]>,
}

fn template_revision(db: &WorkspaceDb) -> Option<u64> {
    db.db_table(WorkspaceDbTableName::DocProperties)
        .map(|table| table.revision())
}

/// The RGB color of a `select` option color (`var(--affine-tag-*)` or `#rrggbb`).
pub(crate) fn select_option_rgb(color: &str, theme: ui_tokens::ThemeMode) -> u32 {
    resolve_tag_color(color, crate::theme_tokens_for(theme))
}

impl DesktopDocStore {
    /// Builds and cell reads of database backlinks on the current thread so far.
    pub fn database_backlink_work() -> DatabaseBacklinkWork {
        WORK.with(Cell::get)
    }

    /// Rows of `affine:database` blocks in other documents that link to `doc_id`, with their
    /// cells. See [`Self::database_backlink_rows`] for the rows that it finds.
    pub fn database_backlinks(&self, doc_id: &str) -> Vec<DatabaseBacklinkRow> {
        let mut cache = DatabaseBacklinks::default();
        let (rows, _) = self.database_backlink_rows(doc_id, &mut cache);
        rows.iter()
            .map(|row| DatabaseBacklinkRow {
                cells: self.database_backlink_cells(&mut cache, row),
                row: row.clone(),
            })
            .collect()
    }

    /// Rows of `affine:database` blocks in other documents that link to `doc_id`, as `0.27.5` `DocDatabaseBacklinksService` finds them: a row block whose own
    /// text or embed references the document, with or without a `?` or `#` part after the
    /// document ID. The search keeps up to 100 candidates before it removes self-references
    /// and templates and sorts by database name.
    ///
    /// The flag is `false` while another thread holds the document properties of the
    /// connected session. The rows are then the previous rows of `doc_id` in `cache`, or,
    /// without them, rows filtered by the store's copy of the template flags. A later call
    /// builds them again when the properties are free.
    pub fn database_backlink_rows(
        &self,
        doc_id: &str,
        cache: &mut DatabaseBacklinks,
    ) -> (Rc<[DatabaseBacklink]>, bool) {
        let workspace = &self.active_workspace().id;
        let connected = self.saves_active_workspace();
        let meta_rev = self.derived.meta_rev;
        let link_updates = self.derived_work().link_index_updates;
        let templates = self.with_doc_properties(template_revision);
        if let Some(built) = cache.built.as_ref().filter(|built| {
            built.target == doc_id && &built.workspace == workspace && built.connected == connected
        }) {
            if templates.is_none() {
                return (Rc::clone(&built.rows), false);
            }
            if built.meta_rev == meta_rev
                && built.link_updates == link_updates
                && built.templates == templates
                && built.sources.iter().all(|(doc, revision)| {
                    self.docs
                        .get(doc)
                        .is_some_and(|entry| entry.revision == *revision)
                })
            {
                return (Rc::clone(&built.rows), true);
            }
        }
        count(|work| work.row_builds += 1);
        let (rows, sources) = self.collect_database_backlinks(doc_id);
        let mut parents: Vec<&str> = rows.iter().map(|row| row.doc_id.as_str()).collect();
        affine_client::sort_slice(&mut parents);
        parents.dedup();
        let read = |db: &WorkspaceDb| {
            let mut templates = BTreeSet::new();
            if !parents.is_empty()
                && let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties)
            {
                table.for_each_selected_row_bool(&parents, "isTemplate", |doc, is_tpl| {
                    if is_tpl {
                        templates.insert(doc.to_owned());
                    }
                });
            }
            (template_revision(db), templates)
        };
        let (templates, flags) = match self.with_doc_properties(read) {
            Some((revision, flags)) => (Some(revision), flags),
            None => (None, read(self.directory.db()).1),
        };
        let mut rows: Vec<(NameKey, DatabaseBacklink)> = rows
            .into_iter()
            .filter(|row| !flags.contains(&row.doc_id))
            .map(|row| (NameKey::new(&row.database_name), row))
            .collect();
        affine_client::sort_slice_by(&mut rows, |(a_key, _), (b_key, _)| a_key.cmp(b_key));
        let rows: Rc<[DatabaseBacklink]> = rows.into_iter().map(|(_, row)| row).collect();
        let keys: BTreeSet<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        cache.cells.retain(|key, _| keys.contains(key.as_str()));
        let settled = templates.is_some();
        cache.built = Some(Built {
            target: doc_id.to_owned(),
            workspace: workspace.clone(),
            connected,
            meta_rev,
            link_updates,
            templates,
            sources,
            rows: Rc::clone(&rows),
        });
        (rows, settled)
    }

    /// The shown cells of `row`, sorted by column name, read once per revision of its
    /// document.
    pub fn database_backlink_cells(
        &self,
        cache: &mut DatabaseBacklinks,
        row: &DatabaseBacklink,
    ) -> Rc<[DatabaseBacklinkCell]> {
        let Some(entry) = self.docs.get(&row.doc_id) else {
            return Rc::from([]);
        };
        if let Some((revision, cells)) = cache.cells.get(&row.key)
            && *revision == entry.revision
        {
            return Rc::clone(cells);
        }
        count(|work| work.cell_reads += 1);
        let cells: Rc<[DatabaseBacklinkCell]> = match entry
            .snapshot()
            .block(&row.database_id)
            .map(|node| &node.content)
        {
            Some(BlockContent::Database(data)) => shown_cells(data, &row.row_id).into(),
            _ => Rc::from([]),
        };
        cache
            .cells
            .insert(row.key.clone(), (entry.revision, Rc::clone(&cells)));
        cells
    }

    /// Collect candidates in document ID and block tree order. Keep source revisions for the
    /// cache even when a candidate has no shown columns.
    fn collect_database_backlinks(
        &self,
        target: &str,
    ) -> (Vec<DatabaseBacklink>, Vec<(String, u64)>) {
        let (source_ids, fallback) =
            match self.link_graph.inbound_source_ids_for_base_target(target) {
                Some(mut ids) => {
                    // The link graph omits self-links, but they count toward the limit.
                    if self.docs.contains_key(target) {
                        ids.insert(target);
                    }
                    (ids, None)
                }
                None => (BTreeSet::new(), Some(self.docs.values())),
            };
        let entries = source_ids
            .into_iter()
            .filter_map(|id| self.docs.get(id))
            .chain(fallback.into_iter().flatten().filter(|entry| {
                entry.meta.id == target
                    || self
                        .link_graph
                        .outbound_edges(&entry.meta.id)
                        .iter()
                        .any(|edge| edge.target_doc_id.split(['?', '#']).next() == Some(target))
            }));
        let mut found = Vec::new();
        let mut sources = Vec::new();
        let mut candidates = 0;
        for entry in entries {
            if entry.meta.trashed {
                continue;
            }
            sources.push((entry.meta.id.clone(), entry.revision));
            let remaining = MAX_DATABASE_BACKLINK_CANDIDATES - candidates;
            for candidate in
                snapshot_candidate_metas(target, &entry.meta.id, entry.snapshot(), remaining)
            {
                candidates += 1;
                if let Some(meta) = candidate {
                    let key = row_key(&entry.meta.id, &meta.database_id, &meta.row_id);
                    found.push(DatabaseBacklink {
                        doc_id: meta.doc_id,
                        doc_title: entry.meta.title.clone(),
                        database_id: meta.database_id,
                        database_name: meta.database_name,
                        row_id: meta.row_id,
                        key,
                    });
                }
                if candidates == MAX_DATABASE_BACKLINK_CANDIDATES {
                    return (found, sources);
                }
            }
        }
        (found, sources)
    }

    /// Run `read` on the workspace tables that hold the document properties: the directory
    /// of the connected session, or the store's own directory. `None` when another thread
    /// holds the session directory, so a frame never waits for it.
    fn with_doc_properties<T>(&self, read: impl FnOnce(&WorkspaceDb) -> T) -> Option<T> {
        let session = self
            .derived
            .session_directory
            .as_ref()
            .filter(|_| self.saves_active_workspace())
            .and_then(Weak::upgrade);
        let Some(session) = session else {
            return Some(read(self.directory.db()));
        };
        let guard = match session.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(read(guard.db()))
    }

    /// Write one cell of a database backlink row in its document as one undo step.
    pub(crate) fn edit_database_backlink_cell(
        &mut self,
        row: &DatabaseBacklink,
        column_id: &str,
        edit: DatabaseCellEdit,
        now_ms: i64,
    ) -> bool {
        if self.is_readonly_sqlite()
            || !self
                .docs
                .get(&row.doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || self.ensure_doc_hydrated(&row.doc_id) != Ok(true)
        {
            return false;
        }
        self.ensure_local_session_doc_loaded(&row.doc_id);
        let Some(entry) = self
            .docs
            .get_mut(&row.doc_id)
            .filter(|entry| !entry.meta.trashed)
        else {
            return false;
        };
        let Ok(before) = entry
            .ensure_session()
            .and_then(|session| Ok(session.encode_state_vector_v1()?))
        else {
            return false;
        };
        let (database, row_id, now) =
            (row.database_id.as_str(), row.row_id.as_str(), now_ms as u64);
        let Some((session, snapshot)) = entry.try_session_and_snapshot_mut() else {
            return false;
        };
        let apply_client = |session: &mut _, client_edit| {
            let client_row = client_row(row);
            matches!(
                edit_client_cell_with_snapshot(
                    session,
                    Some(snapshot),
                    &client_row,
                    column_id,
                    client_edit,
                    now,
                ),
                Ok(true)
            )
        };
        let changed = match edit {
            DatabaseCellEdit::RichText(text) => {
                apply_client(session, ClientCellEdit::RichText(text))
            }
            DatabaseCellEdit::ToggleOption(option) => {
                apply_client(session, ClientCellEdit::ToggleOption(option))
            }
            DatabaseCellEdit::Value(value) => apply_client(session, ClientCellEdit::Value(value)),
            DatabaseCellEdit::CreateOption(value) => {
                let column = match snapshot.block(database).map(|node| &node.content) {
                    Some(BlockContent::Database(data)) => column_of(data, column_id),
                    _ => None,
                };
                let (Some(column), Ok(seed)) = (column, try_random_client_id()) else {
                    return false;
                };
                let id = format!("opt-{seed:x}");
                let color =
                    TAG_COLOR_PALETTE[column.select_options().len() % TAG_COLOR_PALETTE.len()];
                let written = if column.column_type == "multi-select" {
                    session.upsert_database_select_option_and_add_multi(
                        database, column_id, &id, &value, color, row_id, now,
                    )
                } else {
                    session.upsert_database_select_option_and_set_cell(
                        database,
                        column_id,
                        &id,
                        &value,
                        color,
                        row_id,
                        DatabaseCellSpec::Text(id.clone()),
                        now,
                    )
                };
                matches!(written, Ok(Some(_)))
            }
            DatabaseCellEdit::UpdateOption { id, value, color } => matches!(
                session
                    .upsert_database_select_option(database, column_id, &id, &value, &color, now),
                Ok(Some(_))
            ),
            DatabaseCellEdit::DeleteOption(id) => matches!(
                session.delete_database_select_option(database, column_id, &id, now),
                Ok(Some(_))
            ),
        };
        if !changed {
            return false;
        }
        let Ok(snapshot) = session.read_page_snapshot() else {
            return false;
        };
        let revision = session.revision();
        let delta = session.encode_diff_v1(&before).ok();
        entry.set_snapshot(snapshot.into());
        entry.revision = revision;
        entry.meta.updated_date_ms = Some(now_ms);
        entry.meta.updated_at_ms = now_ms;
        let doc_id = row.doc_id.clone();
        if !self.saves_active_workspace() && self.directory.db().root().is_meta_initialized() {
            let _ = self
                .directory
                .db_mut()
                .edit_page_meta(&doc_id, None, Some(now_ms));
        }
        self.index_doc_links(&doc_id);
        if let Some(delta) = delta {
            self.enqueue_doc_update(&doc_id, delta);
        }
        self.touch_meta();
        true
    }
}

fn client_row(row: &DatabaseBacklink) -> ClientBacklinkRow {
    ClientBacklinkRow {
        doc_id: row.doc_id.clone(),
        database_id: row.database_id.clone(),
        database_name: row.database_name.clone(),
        row_id: row.row_id.clone(),
        cells: Vec::new(),
    }
}

fn column_of<'a>(data: &'a DatabaseData, column_id: &str) -> Option<&'a DatabaseColumn> {
    data.columns.iter().find(|column| column.id == column_id)
}

#[cfg(test)]
mod tests {
    use super::NameKey;

    #[test]
    fn canonically_equivalent_names_have_equal_keys() {
        assert_eq!(NameKey::new("Å"), NameKey::new("A\u{030a}"));
    }

    #[test]
    fn database_backlink_cell_edits_hydrate_unhydrated_and_deferred_docs_and_persist() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::workspace_db::{LOCAL_USER_ID, PageIdSource, WorkspaceDb};
        use blocksuite_playground_doc::{
            client_id_from_seed,
            read::{BlockContent, DatabaseCellValue},
            schema::{
                BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
                ParagraphType,
            },
            session::PageDocSession,
        };
        use serde_json::json;

        use super::{DatabaseBacklink, DatabaseCellEdit};
        use crate::{
            StoredDocs,
            doc_store::{
                DesktopDocStore, PendingUpdates, SessionWriter, load_workspace,
                merge_pending_updates,
            },
        };

        const SPACE: &str = "ws-db-backlink-lazy";
        const DOC: &str = "doc-db-src";
        const NOW_MS: i64 = 1_764_820_000_000;

        let build_db_page = |seed: u64| {
            let mut page = PageDocSession::new(DOC, client_id_from_seed(seed)).expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Tracker".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
            page.add_block(
                "db-1",
                BlockSpec::Database(DatabaseSpec {
                    title: "Roadmap".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "col-title".into(),
                            column_type: "title".into(),
                            name: "Title".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "col-notes".into(),
                            column_type: "rich-text".into(),
                            name: "Notes".into(),
                            data: json!({}),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "view-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({"columns": []}),
                    }],
                    cells: std::collections::BTreeMap::from([(
                        "row-1".into(),
                        std::collections::BTreeMap::from([(
                            "col-notes".into(),
                            DatabaseCellSpec::RichText("initial".into()),
                        )]),
                    )]),
                }),
                Some("note"),
                None,
                3,
            )
            .expect("database");
            page.add_block(
                "row-1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Row".into(),
                },
                Some("db-1"),
                None,
                4,
            )
            .expect("row");
            page
        };

        let row = DatabaseBacklink {
            doc_id: DOC.into(),
            doc_title: "Tracker".into(),
            database_id: "db-1".into(),
            database_name: "Roadmap".into(),
            row_id: "row-1".into(),
            key: format!("{DOC}/db-1/row-1"),
        };

        let assert_note = |updates: &[Vec<u8>], expected: &str| {
            let mut replayed = PageDocSession::new(DOC, client_id_from_seed(998)).expect("replay");
            for upd in updates {
                replayed.apply_remote_update_v1(upd).expect("apply");
            }
            let snap = replayed.read_page_snapshot().expect("snapshot");
            let Some(BlockContent::Database(data)) = snap.block("db-1").map(|n| &n.content) else {
                panic!("expected database block");
            };
            assert_eq!(
                data.cells
                    .get(&("row-1".into(), "col-notes".into()))
                    .and_then(DatabaseCellValue::as_str),
                Some(expected)
            );
        };

        // 1. Unhydrated doc in a connected workspace hydrates from session and persists edit.
        let mut db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(930));
        db.initialize_meta().expect("init");
        db.create_page(PageIdSource::Explicit(DOC), "Tracker", NOW_MS)
            .expect("page");
        let root_bytes = db.root().encode_update_v1().expect("root");
        let session_db = WorkspaceDb::from_root_update_v1(
            SPACE,
            LOCAL_USER_ID,
            client_id_from_seed(931),
            &root_bytes,
            &[],
        )
        .expect("session db");
        let mut session = WorkspaceSession::from_local_workspace_db(
            session_db,
            client_id_from_seed(931),
            HostKind::Web,
            NOW_MS,
        )
        .expect("session");
        let base_page = build_db_page(932);
        let base_bytes = base_page.encode_update_v1().expect("base");
        session.register_loaded_doc(DOC.to_owned(), base_page);
        let shared = Arc::new(Mutex::new(session));
        let pending = PendingUpdates::default();

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let loaded = load_workspace(db, client_id_from_seed(933)).expect("load");
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();
        store.bind_writer(SessionWriter::new(
            SPACE,
            shared.clone(),
            pending.clone(),
            NOW_MS,
        ));
        assert!(!store.get_doc(DOC).unwrap().is_hydrated());
        assert!(store.edit_database_backlink_cell(
            &row,
            "col-notes",
            DatabaseCellEdit::RichText("hydrated edit".into()),
            NOW_MS + 10,
        ));
        assert!(store.get_doc(DOC).unwrap().is_hydrated());

        let persisted: Vec<Vec<u8>> = {
            let mut guard = shared.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 20).expect("merge");
            guard
                .drain_persist_updates()
                .into_iter()
                .filter(|u| u.doc_id == DOC)
                .map(|u| u.update)
                .collect()
        };
        assert!(!persisted.is_empty());
        let mut replay_frames = vec![base_bytes];
        replay_frames.extend(persisted);
        assert_note(&replay_frames, "hydrated edit");

        // 2. Deferred local session doc (open_local_session) loads into session before edit.
        let base_bytes = build_db_page(934).encode_update_v1().expect("base");
        let stored = StoredDocs::from([
            (SPACE.to_owned(), vec![root_bytes]),
            (DOC.to_owned(), vec![base_bytes.clone()]),
        ]);
        let mut deferred_store = DesktopDocStore::seed_showcase("2026-12-09");
        deferred_store.workspaces[0].id = SPACE.to_owned();
        let deferred_session = deferred_store
            .open_local_session(Some(&stored), NOW_MS, |frames| Ok(frames[0].clone()))
            .expect("open local");
        assert_eq!(deferred_session.loaded_doc_count(), 0);
        let shared = Arc::new(Mutex::new(deferred_session));
        let pending = PendingUpdates::default();
        deferred_store.bind_writer(SessionWriter::new(
            SPACE,
            shared.clone(),
            pending.clone(),
            NOW_MS,
        ));

        assert!(deferred_store.edit_database_backlink_cell(
            &row,
            "col-notes",
            DatabaseCellEdit::RichText("deferred edit".into()),
            NOW_MS + 10,
        ));
        assert!(shared.lock().unwrap().is_doc_loaded(DOC));
        let mut replay_frames = vec![base_bytes];
        {
            let mut guard = shared.lock().unwrap();
            merge_pending_updates(&pending, &mut guard, NOW_MS + 20).expect("merge");
            replay_frames.extend(
                guard
                    .drain_persist_updates()
                    .into_iter()
                    .filter(|u| u.doc_id == DOC)
                    .map(|u| u.update),
            );
        }
        assert_note(&replay_frames, "deferred edit");
    }

    #[test]
    fn database_backlinks_batch_filters_templates_short_circuits_empty_and_reads_cells() {
        use std::collections::BTreeMap;

        use affine_store::workspace_db::{
            LOCAL_USER_ID, PageIdSource, WorkspaceDb, WorkspaceDbTableName,
        };
        use blocksuite_playground_doc::{
            client_id_from_seed,
            read::DatabaseCellValue,
            schema::{
                BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            },
            session::PageDocSession,
        };
        use serde_json::json;

        use super::DatabaseBacklinks;
        use crate::doc_store::{DesktopDocStore, load::hydrated_doc_entry, load_workspace};

        const SPACE: &str = "ws-db-bl-batch";
        const TARGET: &str = "doc-target";
        const NOW_MS: i64 = 1_764_820_000_000;

        let make_parent_bytes = |doc_id: &str, db_title: &str, seed: u64, row_count: usize| {
            let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).expect("page");
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: doc_id.into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            let mut cells = BTreeMap::new();
            for r in 0..row_count {
                cells.insert(
                    format!("row-{r}"),
                    BTreeMap::from([(
                        "col-note".into(),
                        DatabaseCellSpec::RichText(format!("val-{doc_id}-{r}")),
                    )]),
                );
            }
            page.add_block(
                "db-1",
                BlockSpec::Database(DatabaseSpec {
                    title: db_title.into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "col-note".into(),
                            column_type: "rich-text".into(),
                            name: "Alpha".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "col-empty".into(),
                            column_type: "number".into(),
                            name: "Beta".into(),
                            data: json!({}),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "view-1".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({"columns": []}),
                    }],
                    cells,
                }),
                Some("note"),
                None,
                3,
            )
            .unwrap();
            for r in 0..row_count {
                page.add_block(
                    &format!("row-{r}"),
                    BlockSpec::EmbedLinkedDoc {
                        page_id: TARGET.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("db-1"),
                    None,
                    4 + r as u64,
                )
                .unwrap();
            }
            page.encode_update_v1().unwrap()
        };

        let mut db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(940));
        db.initialize_meta().unwrap();
        let parents = [
            ("doc-tpl", "A-Tpl", 1_usize),
            ("doc-keep-multi", "B-KeepMulti", 2),
            ("doc-keep-false", "C-KeepFalse", 1),
            ("doc-keep-str", "D-KeepStr", 1),
            ("doc-keep-deleted", "E-KeepDeleted", 1),
            ("doc-keep-missing", "F-KeepMissing", 1),
        ];
        db.create_page(PageIdSource::Explicit(TARGET), "Target", NOW_MS)
            .unwrap();
        db.create_page(PageIdSource::Explicit("doc-no-links"), "Lonely", NOW_MS)
            .unwrap();
        for (id, _, _) in parents {
            db.create_page(PageIdSource::Explicit(id), id, NOW_MS)
                .unwrap();
        }
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-tpl", "isTemplate": true}),
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-keep-false", "isTemplate": false}),
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-keep-str", "isTemplate": "true"}),
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-keep-deleted", "isTemplate": true}),
        )
        .unwrap();
        db.soft_delete_db_row(WorkspaceDbTableName::DocProperties, "doc-keep-deleted")
            .unwrap();

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.workspaces[0].id = SPACE.to_owned();
        let mut loaded = load_workspace(db, client_id_from_seed(941)).unwrap();
        for (idx, (id, db_title, row_count)) in parents.iter().enumerate() {
            let meta = loaded.docs.get(*id).unwrap().meta.clone();
            let bytes = make_parent_bytes(id, db_title, 950 + idx as u64, *row_count);
            let entry =
                hydrated_doc_entry(meta, client_id_from_seed(960 + idx as u64), &bytes).unwrap();
            loaded.docs.insert((*id).to_owned(), entry);
        }
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();

        // Empty parents short-circuits cleanly and settles, with zero shown_cells projections.
        let before_empty = affine_client::doc_backlinks::shown_cells_calls();
        let mut empty_cache = DatabaseBacklinks::default();
        let (empty_rows, empty_settled) =
            store.database_backlink_rows("doc-no-links", &mut empty_cache);
        assert!(empty_rows.is_empty());
        assert!(empty_settled);
        assert_eq!(
            affine_client::doc_backlinks::shown_cells_calls(),
            before_empty
        );

        // Batch isTemplate check filters only live boolean true rows, handles duplicate parent rows,
        // and listing rows projects zero shown_cells.
        let before_list = affine_client::doc_backlinks::shown_cells_calls();
        let mut cache = DatabaseBacklinks::default();
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled);
        assert_eq!(
            affine_client::doc_backlinks::shown_cells_calls(),
            before_list
        );
        let row_docs: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.doc_id.as_str(), r.row_id.as_str()))
            .collect();
        assert_eq!(
            row_docs,
            vec![
                ("doc-keep-multi", "row-0"),
                ("doc-keep-multi", "row-1"),
                ("doc-keep-false", "row-0"),
                ("doc-keep-str", "row-0"),
                ("doc-keep-deleted", "row-0"),
                ("doc-keep-missing", "row-0"),
            ]
        );

        // First expand projects shown_cells once; reopening at the same revision reuses cache (still 1).
        let cells = store.database_backlink_cells(&mut cache, &rows[0]);
        assert_eq!(
            affine_client::doc_backlinks::shown_cells_calls(),
            before_list + 1
        );
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].0.name, "Alpha");
        assert_eq!(cells[0].1.as_str(), Some("val-doc-keep-multi-0"));
        assert_eq!(cells[1].0.name, "Beta");
        assert_eq!(cells[1].1, DatabaseCellValue::Null);
        let cells_reopen = store.database_backlink_cells(&mut cache, &rows[0]);
        assert_eq!(cells_reopen, cells);
        assert_eq!(
            affine_client::doc_backlinks::shown_cells_calls(),
            before_list + 1
        );
    }

    #[test]
    fn desktop_and_client_produce_identical_rows_across_nested_dbs_and_hundred_cap() {
        use std::collections::{BTreeMap, BTreeSet};

        use affine_client::doc_backlinks::DatabaseBacklinkScan;
        use affine_store::workspace_db::{
            LOCAL_USER_ID, PageIdSource, WorkspaceDb, WorkspaceDbTableName,
        };
        use blocksuite_playground_doc::{
            client_id_from_seed,
            schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
            session::PageDocSession,
        };
        use serde_json::json;

        use super::DatabaseBacklinks;
        use crate::doc_store::{DesktopDocStore, load::hydrated_doc_entry, load_workspace};

        const SPACE: &str = "ws-db-bl-parity";
        const TARGET: &str = "doc-target";
        const NOW_MS: i64 = 1_764_820_000_000;

        let make_db_spec = |title: &str| {
            BlockSpec::Database(DatabaseSpec {
                title: title.into(),
                columns: vec![DatabaseColumnSpec {
                    id: "col-note".into(),
                    column_type: "rich-text".into(),
                    name: "Notes".into(),
                    data: json!({}),
                }],
                views: vec![DatabaseViewSpec {
                    id: "view-1".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({"columns": []}),
                }],
                cells: BTreeMap::new(),
            })
        };

        // `doc-a-nested` has an outer database (`Z-Outer`) whose first row hosts a nested
        // database (`A-Inner`), plus 55 outer rows, and `doc-b-tail` has 50 rows (> 100 total).
        let mut doc_a = PageDocSession::new("doc-a-nested", client_id_from_seed(101)).unwrap();
        doc_a
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Nested".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        doc_a
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        doc_a
            .add_block("db-outer", make_db_spec("Z-Outer"), Some("note"), None, 3)
            .unwrap();
        let mut clock = 4_u64;
        for idx in 0..55 {
            let row_id = format!("outer-row-{idx:02}");
            doc_a
                .add_block(
                    &row_id,
                    BlockSpec::EmbedLinkedDoc {
                        page_id: TARGET.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("db-outer"),
                    None,
                    clock,
                )
                .unwrap();
            clock += 1;
            if idx == 0 {
                doc_a
                    .add_block(
                        "db-inner",
                        make_db_spec("A-Inner"),
                        Some(&row_id),
                        None,
                        clock,
                    )
                    .unwrap();
                clock += 1;
                for inner in 0..5 {
                    doc_a
                        .add_block(
                            &format!("inner-row-{inner}"),
                            BlockSpec::EmbedLinkedDoc {
                                page_id: TARGET.into(),
                                style: "horizontal".into(),
                                caption: String::new(),
                            },
                            Some("db-inner"),
                            None,
                            clock,
                        )
                        .unwrap();
                    clock += 1;
                }
            }
        }
        let doc_a_bytes = doc_a.encode_update_v1().unwrap();

        let make_flat = |doc_id: &str, db_title: &str, count: usize, seed: u64| {
            let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: doc_id.into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block("db-1", make_db_spec(db_title), Some("note"), None, 3)
                .unwrap();
            for idx in 0..count {
                page.add_block(
                    &format!("flat-row-{idx:02}"),
                    BlockSpec::EmbedLinkedDoc {
                        page_id: TARGET.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("db-1"),
                    None,
                    4 + idx as u64,
                )
                .unwrap();
            }
            page.encode_update_v1().unwrap()
        };

        let doc_b_bytes = make_flat("doc-b-tail", "M-Tail", 50, 102);
        let doc_tpl_bytes = make_flat("doc-c-tpl", "B-Tpl", 5, 103);

        let mut db = WorkspaceDb::new(SPACE, LOCAL_USER_ID, client_id_from_seed(104));
        db.initialize_meta().unwrap();
        for id in [TARGET, "doc-a-nested", "doc-b-tail", "doc-c-tpl"] {
            db.create_page(PageIdSource::Explicit(id), id, NOW_MS)
                .unwrap();
        }
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": "doc-c-tpl", "isTemplate": true}),
        )
        .unwrap();

        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        store.workspaces[0].id = SPACE.to_owned();
        let mut loaded = load_workspace(db, client_id_from_seed(105)).unwrap();
        let doc_bytes = BTreeMap::from([
            ("doc-a-nested", doc_a_bytes),
            ("doc-b-tail", doc_b_bytes),
            ("doc-c-tpl", doc_tpl_bytes),
        ]);
        for (idx, (id, bytes)) in doc_bytes.iter().enumerate() {
            let meta = loaded.docs.get(*id).unwrap().meta.clone();
            let entry =
                hydrated_doc_entry(meta, client_id_from_seed(110 + idx as u64), bytes).unwrap();
            loaded.docs.insert((*id).to_owned(), entry);
        }
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();

        let mut cache = DatabaseBacklinks::default();
        let (desktop_rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled);

        let mut client_scan = DatabaseBacklinkScan::new(TARGET);
        for (id, bytes) in &doc_bytes {
            client_scan.scan_update(id, bytes);
        }
        let templates = BTreeSet::from(["doc-c-tpl"]);
        let client_rows = client_scan.into_rows(|id| templates.contains(id));

        assert_eq!(desktop_rows.len(), 100);
        let desktop_seq: Vec<(&str, &str, &str, &str)> = desktop_rows
            .iter()
            .map(|r| {
                (
                    r.doc_id.as_str(),
                    r.database_id.as_str(),
                    r.database_name.as_str(),
                    r.row_id.as_str(),
                )
            })
            .collect();
        let client_seq: Vec<(&str, &str, &str, &str)> = client_rows
            .iter()
            .map(|r| {
                (
                    r.doc_id.as_str(),
                    r.database_id.as_str(),
                    r.database_name.as_str(),
                    r.row_id.as_str(),
                )
            })
            .collect();
        assert_eq!(desktop_seq, client_seq);
    }
}
