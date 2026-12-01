//! Favorites of the active workspace: documents, folders, collections, and tags in the
//! `userdata$<uid>$favorite` table, ordered by fractional index.
//!
//! With a connected session, each command writes to the session first, and the store loads
//! the favorite table of the session into its own directory.

use std::collections::HashSet;

use affine_client::{ClientResult, WorkspaceSession};
use affine_store::{
    StoreResult,
    workspace_db::{
        FavoriteKind, FavoritePosition, FavoriteRef, TableDocId, UserdataTableName, WorkspaceDb,
        WorkspaceDbTableName, YjsTableDoc,
    },
};

use super::{DesktopDocStore, views::DocViews};

const TABLE: TableDocId = TableDocId::Userdata(UserdataTableName::Favorite);
const LEGACY: TableDocId = TableDocId::Db(WorkspaceDbTableName::DocProperties);

pub(super) type FavoriteRevision = (TableDocId, u64);

struct FavoriteWrite {
    changed: bool,
    favorite: bool,
}

impl DesktopDocStore {
    /// Whether `target` is a favorite of the active workspace.
    pub fn is_favorite(&self, target: &FavoriteRef) -> bool {
        match target.kind {
            FavoriteKind::Doc => self
                .docs
                .get(&target.id)
                .is_some_and(|entry| entry.meta.is_favorite),
            _ => self.directory.db().has_favorite(target).unwrap_or(false),
        }
    }

    /// Add `target` to the top of the favorites or remove it, like `0.27.5`
    /// `FavoriteList.toggle`. Returns whether it is a favorite afterwards.
    pub fn toggle_favorite_target(&mut self, target: &FavoriteRef) -> bool {
        let favorite = self.is_favorite(target);
        let result = if favorite {
            self.write_favorites(
                target,
                |db| db.remove_favorite(target),
                |session, now| session.remove_favorite(target, now),
            )
        } else {
            self.write_favorites(
                target,
                |db| db.place_favorite(target, FavoritePosition::First),
                |session, now| session.place_favorite(target, FavoritePosition::First, now),
            )
        };
        result.favorite
    }

    /// Toggle the favorite of a document. Returns whether it is a favorite afterwards.
    pub fn toggle_favorite(&mut self, doc_id: &str) -> bool {
        if !self.docs.contains_key(doc_id) {
            return false;
        }
        self.toggle_favorite_target(&FavoriteRef::new(FavoriteKind::Doc, doc_id))
    }

    /// Add `source` to the favorites at `position`, or move it there
    /// when it is a favorite already. The order of the Organize tree stays as it is.
    pub fn place_favorite(&mut self, source: &FavoriteRef, position: FavoritePosition<'_>) -> bool {
        self.can_place_favorite(source, position)
            && self
                .write_favorites(
                    source,
                    |db| db.place_favorite(source, position),
                    |session, now| session.place_favorite(source, position, now),
                )
                .changed
    }

    /// Whether [`Self::place_favorite`] can drop `source` at `position`.
    pub(crate) fn can_place_favorite(
        &self,
        source: &FavoriteRef,
        position: FavoritePosition<'_>,
    ) -> bool {
        !self.is_readonly_sqlite()
            && match position {
                FavoritePosition::First => true,
                FavoritePosition::Before(anchor) | FavoritePosition::After(anchor) => {
                    anchor != source && self.is_favorite(anchor)
                }
                FavoritePosition::Last => false,
            }
    }

    /// Write to the active session or local directory and refresh the favorite projection.
    fn write_favorites(
        &mut self,
        target: &FavoriteRef,
        local: impl FnOnce(&mut WorkspaceDb) -> StoreResult<Option<Vec<u8>>>,
        connected: impl FnOnce(&mut WorkspaceSession, i64) -> ClientResult<bool>,
    ) -> FavoriteWrite {
        if self.is_readonly_sqlite() {
            return FavoriteWrite {
                changed: false,
                favorite: self.is_favorite(target),
            };
        }
        let local_version = favorite_revision(self.directory.db());
        let local_current =
            self.derived
                .favorite_local_revision
                .as_ref()
                .is_some_and(|(workspace, version)| {
                    workspace == &self.active_workspace().id && *version == local_version
                });
        let now = self.writer_now();
        let mirrored = self.derived.favorite_session_revision;
        let (result, reconcile, refresh) = match self.with_session(now, |session| {
            let before = favorite_revision(session.directory().lock_directory().db());
            let changed = connected(session, now).unwrap_or(false);
            let directory = session.directory().lock_directory();
            let db = directory.db();
            let favorite = db.has_favorite(target).unwrap_or(false);
            let snapshot = favorite_snapshot(db, mirrored);
            Ok((FavoriteWrite { changed, favorite }, before, snapshot))
        }) {
            Some(Ok((result, before, snapshot))) => {
                let mut reconcile = !local_current || before != mirrored;
                let mut refresh = false;
                if let Some((version, bytes)) = snapshot
                    && self
                        .directory
                        .db_mut()
                        .load_table_doc(version.0, &bytes)
                        .is_ok()
                {
                    reconcile |= mirrored.map(|version| version.0) != Some(version.0);
                    self.derived.favorite_session_revision = Some(version);
                    refresh = true;
                }
                (result, reconcile, refresh)
            }
            Some(Err(_)) => {
                return FavoriteWrite {
                    changed: false,
                    favorite: self.is_favorite(target),
                };
            }
            None => {
                let db = self.directory.db_mut();
                let changed = matches!(local(db), Ok(Some(_)));
                let _ = db.drain_pending_updates();
                let favorite = db.has_favorite(target).unwrap_or(false);
                let table_changed = local_version.map(|version| version.0)
                    != favorite_revision(db).map(|version| version.0);
                (
                    FavoriteWrite { changed, favorite },
                    !local_current || table_changed,
                    changed,
                )
            }
        };
        if refresh || reconcile {
            let membership_changed = if reconcile {
                self.project_favorites()
            } else {
                target.kind == FavoriteKind::Doc
                    && self.set_favorite_flag(&target.id, result.favorite)
            };
            self.record_favorite_projection();
            self.favorites_changed(membership_changed, result.changed);
        }
        result
    }

    /// Load the favorite source of the connected session into the store directory.
    pub(super) fn load_connected_favorites(&mut self) {
        self.derived.favorite_session_revision = None;
        let now = self.writer_now();
        if let Some(Ok(Some((version, bytes)))) = self.with_session(now, |session| {
            let directory = session.directory().lock_directory();
            Ok(favorite_snapshot(directory.db(), None))
        }) && self
            .directory
            .db_mut()
            .load_table_doc(version.0, &bytes)
            .is_ok()
        {
            self.derived.favorite_session_revision = Some(version);
            let membership_changed = self.project_favorites();
            self.record_favorite_projection();
            self.favorites_changed(membership_changed, false);
        }
    }

    fn record_favorite_projection(&mut self) {
        let version = favorite_revision(self.directory.db());
        let workspace = &self.workspaces[self.active_workspace_idx].id;
        if let Some((active, previous)) = &mut self.derived.favorite_local_revision
            && active == workspace
        {
            *previous = version;
        } else {
            self.derived.favorite_local_revision = Some((workspace.clone(), version));
        }
    }

    fn set_favorite_flag(&mut self, doc_id: &str, favorite: bool) -> bool {
        if let Some(entry) = self.docs.get_mut(doc_id)
            && entry.meta.is_favorite != favorite
        {
            entry.meta.is_favorite = favorite;
            return true;
        }
        false
    }

    /// Set every document flag from the favorite source after a table change.
    fn project_favorites(&mut self) -> bool {
        let favorites: HashSet<_> = self
            .directory
            .db()
            .favorites()
            .into_iter()
            .filter(|record| record.target.kind == FavoriteKind::Doc)
            .map(|record| record.target.id)
            .collect();
        let mut changed = false;
        for entry in self.docs.values_mut() {
            let favorite = favorites.contains(&entry.meta.id);
            if entry.meta.is_favorite != favorite {
                entry.meta.is_favorite = favorite;
                changed = true;
            }
        }
        changed
    }
}

fn favorite_table(db: &WorkspaceDb) -> Option<(TableDocId, &YjsTableDoc)> {
    db.table_doc(TABLE)
        .map(|table| (TABLE, table))
        .or_else(|| db.table_doc(LEGACY).map(|table| (LEGACY, table)))
}

fn favorite_revision(db: &WorkspaceDb) -> Option<FavoriteRevision> {
    favorite_table(db).map(|(id, table)| (id, table.revision()))
}

fn favorite_snapshot(
    db: &WorkspaceDb,
    mirrored: Option<FavoriteRevision>,
) -> Option<(FavoriteRevision, Vec<u8>)> {
    let (id, table) = favorite_table(db)?;
    let version = (id, table.revision());
    if Some(version) == mirrored {
        return None;
    }
    table.encode_update_v1().ok().map(|bytes| (version, bytes))
}

impl DocViews {
    /// The favorites that the sidebar shows, in order: documents outside the trash, and
    /// folders, collections, and tags that exist.
    pub(super) fn visible_favorites(
        store: &DesktopDocStore,
        folders: &super::SidebarFolderTree,
        tags: &[super::views::VisibleTag],
    ) -> Vec<FavoriteRef> {
        let favorites = store.directory.db().favorites();
        if favorites.is_empty() {
            return Vec::new();
        }
        let collections: HashSet<_> = store.collections.iter().map(|c| c.id.as_str()).collect();
        let tags: HashSet<_> = tags.iter().map(|tag| tag.definition.id.as_str()).collect();
        favorites
            .into_iter()
            .map(|record| record.target)
            .filter(|target| match target.kind {
                FavoriteKind::Doc => store
                    .docs
                    .get(&target.id)
                    .is_some_and(|entry| !entry.meta.trashed),
                FavoriteKind::Folder => folders.name(&target.id).is_some(),
                FavoriteKind::Collection => collections.contains(target.id.as_str()),
                FavoriteKind::Tag => tags.contains(target.id.as_str()),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::HostKind;
    use affine_store::workspace_db::{FavoriteRow, PageIdSource};
    use blocksuite_playground_doc::fractional_index::generate_n_keys_between;

    use super::*;
    use crate::{
        doc_store::{SessionWriter, load::load_workspace},
        sidebar::{SidebarSection, SidebarState},
        sidebar_tree::SidebarRowIndex,
    };

    #[test]
    fn desktop_favorite_drop_checks_live_anchors_and_allows_new_sources() {
        use FavoritePosition::{After, Before, First, Last};

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let doc = FavoriteRef::new(FavoriteKind::Doc, "doc-arch");
        let folder = FavoriteRef::new(FavoriteKind::Folder, "f-eng");
        let missing = FavoriteRef::new(FavoriteKind::Doc, "missing");
        let source = FavoriteRef::new(FavoriteKind::Doc, "doc-journal-today");
        assert!(store.toggle_favorite_target(&folder));
        for (target, position, expected) in [
            (&source, First, true),
            (&source, Last, false),
            (&source, Before(&doc), true),
            (&source, After(&folder), true),
            (&source, Before(&missing), false),
            (&doc, Before(&doc), false),
            (&folder, After(&folder), false),
            (&missing, After(&folder), true),
        ] {
            assert_eq!(store.can_place_favorite(target, position), expected);
        }
        assert!(!store.toggle_favorite_target(&folder));
        assert!(!store.can_place_favorite(&source, After(&folder)));
        assert!(!store.toggle_favorite_target(&doc));
        assert!(!store.can_place_favorite(&source, Before(&doc)));
        store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            std::path::PathBuf::from("readonly.affine"),
            "ws-ro",
            0,
        ));
        assert!(!store.can_place_favorite(&source, First));
    }

    #[test]
    fn large_favorite_reorder_refreshes_sidebar_and_preserves_flags_and_shared_ids() {
        const COUNT: usize = 1_024;
        let mut db = WorkspaceDb::new("workspace", "user", 7);
        db.initialize_meta().unwrap();
        for (n, index) in generate_n_keys_between(None, None, COUNT - 1)
            .unwrap()
            .into_iter()
            .chain([String::new()])
            .enumerate()
        {
            let id = format!("doc:{n:04}");
            db.create_page(PageIdSource::Explicit(&id), &id, 1_000)
                .unwrap();
            if !index.is_empty() {
                db.upsert_userdata_row(
                    UserdataTableName::Favorite,
                    &FavoriteRow {
                        key: format!("doc:{id}"),
                        index,
                    },
                )
                .unwrap();
            }
        }
        let loaded = load_workspace(db, 8).unwrap();
        let mut store = DesktopDocStore::showcase_shell(loaded.directory);
        store.docs = loaded.docs;
        let mut sidebar = SidebarState::default();
        sidebar.expanded_sections = [SidebarSection::Favorites].into();
        let mut rows = SidebarRowIndex::default();
        let original = store.views();
        rows.sync(&sidebar, &store, &original);
        let builds = rows.builds();
        let first = &original.favorites[0];
        let second = &original.favorites[1];
        let last = original.favorites.last().unwrap();
        let place = FavoritePosition::Before(first);

        assert!(!store.place_favorite(first, FavoritePosition::Before(second)));
        assert!(Arc::ptr_eq(&original, &store.views()));
        rows.sync(&sidebar, &store, &store.views());
        assert_eq!(rows.builds(), builds);

        assert!(store.place_favorite(last, place));
        let updated = store.views();
        rows.sync(&sidebar, &store, &updated);
        assert_eq!(rows.builds(), builds + 1);
        assert!(Arc::ptr_eq(&original.visible, &updated.visible));
        assert_eq!(updated.favorites.first(), Some(last));
        assert_eq!(&updated.favorites[1..], &original.favorites[..COUNT - 2]);
        let ordered = store.favorite_docs();
        assert!(
            ordered
                .iter()
                .map(|meta| &meta.id)
                .eq(updated.favorites.iter().map(|item| &item.id))
        );
        assert!(ordered.iter().all(|meta| meta.is_favorite));
        assert!(!store.get_doc("doc:1023").unwrap().meta.is_favorite);
        assert_eq!(store.derived_work().view_builds, 1);
    }

    #[test]
    fn legacy_remote_row_then_first_local_star_on_same_doc_a() {
        for connected in [false, true] {
            assert_first_star_after_table_update(connected, false, "doc:a");
        }
    }

    #[test]
    fn first_star_after_table_update_projects_order_and_membership() {
        for connected in [false, true] {
            for (modern, click) in [(false, "doc:b"), (true, "doc:b"), (true, "doc:a")] {
                assert_first_star_after_table_update(connected, modern, click);
            }
        }
    }

    fn assert_first_star_after_table_update(connected: bool, modern: bool, click: &str) {
        let workspace = DesktopDocStore::seed_showcase("2026-12-02")
            .active_workspace()
            .id
            .clone();
        let mut db = WorkspaceDb::new(&workspace, "user", 7);
        db.initialize_meta().unwrap();
        for id in ["doc:a", "doc:b"] {
            db.create_page(PageIdSource::Explicit(id), id, 1_000)
                .unwrap();
        }
        db.drain_pending_updates();
        let loaded = load_workspace(db, 8).unwrap();
        let mut store = DesktopDocStore::showcase_shell(loaded.directory);
        store.docs = loaded.docs;
        let session = connected.then(|| {
            let session = Arc::new(Mutex::new(
                WorkspaceSession::new(&workspace, "user", 17, HostKind::Native, "", "", 1_000)
                    .unwrap(),
            ));
            store.bind_writer(SessionWriter::new(
                workspace.clone(),
                Arc::clone(&session),
                Default::default(),
                1_001,
            ));
            session
        });
        let context = format!("connected={connected}, modern={modern}, click={click}");
        let ids = |store: &DesktopDocStore| {
            store
                .favorite_docs()
                .into_iter()
                .map(|doc| doc.id.clone())
                .collect::<Vec<_>>()
        };
        assert!(ids(&store).is_empty(), "{context}");

        let a = FavoriteRef::new(FavoriteKind::Doc, "doc:a");
        let mut peer = WorkspaceDb::new(&workspace, "user", 19);
        let (table, update) = if modern {
            (
                TABLE,
                peer.place_favorite(&a, FavoritePosition::First)
                    .unwrap()
                    .unwrap(),
            )
        } else {
            (
                LEGACY,
                peer.upsert_db_row(
                    WorkspaceDbTableName::DocProperties,
                    &serde_json::json!({"id": &a.id, "favorite": true}),
                )
                .unwrap(),
            )
        };
        let inject = |db: &mut WorkspaceDb| {
            db.load_table_doc(table, &update).unwrap();
            assert!(db.has_favorite(&a).unwrap(), "{context}");
            db.table_doc(table).unwrap().encode_update_v1().unwrap()
        };
        let before = if let Some(session) = &session {
            inject(
                session
                    .lock()
                    .unwrap()
                    .directory()
                    .lock_directory()
                    .db_mut(),
            )
        } else {
            inject(store.directory.db_mut())
        };

        assert!(!store.is_favorite(&a), "{context}");
        assert!(store.toggle_favorite(click), "{context}");
        let same_position = click == a.id;
        let expected = if same_position {
            &["doc:a"][..]
        } else {
            &["doc:b", "doc:a"][..]
        };
        assert_eq!(ids(&store), expected, "{context}");
        for id in ["doc:a", "doc:b"] {
            assert_eq!(
                store.get_doc(id).unwrap().meta.is_favorite,
                expected.contains(&id),
                "{context}"
            );
        }
        let assert_first_write = |db: &WorkspaceDb| {
            assert_eq!(
                db.has_favorite_table(),
                modern || !same_position,
                "{context}"
            );
            assert!(
                db.favorites()
                    .iter()
                    .map(|row| row.target.id.as_str())
                    .eq(expected.iter().copied()),
                "{context}"
            );
            if same_position {
                assert_eq!(
                    db.table_doc(table).unwrap().encode_update_v1().unwrap(),
                    before,
                    "{context}"
                );
            }
        };
        assert_first_write(store.directory.db());
        if let Some(session) = &session {
            let session = session.lock().unwrap();
            assert_first_write(session.directory().lock_directory().db());
            assert_eq!(
                session.pending_persist_count(),
                usize::from(!same_position),
                "{context}"
            );
        }

        assert!(!store.toggle_favorite("doc:a"), "{context}");
        assert!(!store.is_favorite(&a), "{context}");
        let remaining = if same_position {
            &[][..]
        } else {
            &["doc:b"][..]
        };
        assert_eq!(ids(&store), remaining, "{context}");
        let authority = match session {
            Some(session) => session.lock().unwrap().favorites(),
            None => store.directory.db().favorites(),
        };
        assert!(
            authority
                .iter()
                .map(|row| row.target.id.as_str())
                .eq(remaining.iter().copied()),
            "{context}"
        );
    }

    #[test]
    fn connected_drop_projects_remote_membership_even_when_local_placement_is_unchanged() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let a = FavoriteRef::new(FavoriteKind::Doc, "doc-arch");
        let b = FavoriteRef::new(FavoriteKind::Doc, "doc-sync");
        let c = FavoriteRef::new(FavoriteKind::Doc, "doc-board");
        let workspace = store.active_workspace().id.clone();
        let session = Arc::new(Mutex::new(
            WorkspaceSession::new(&workspace, "user", 17, HostKind::Native, "", "", 1_000).unwrap(),
        ));
        {
            let bytes = store
                .directory
                .db()
                .table_doc(TABLE)
                .unwrap()
                .encode_update_v1()
                .unwrap();
            let session = session.lock().unwrap();
            session
                .directory()
                .lock_directory()
                .db_mut()
                .load_table_doc(TABLE, &bytes)
                .unwrap();
        }
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::clone(&session),
            Default::default(),
            1_010,
        ));
        assert!(store.get_doc(&c.id).is_some());
        let old = store.views();
        {
            let session = session.lock().unwrap();
            let mut dir = session.directory().lock_directory();
            let base = dir
                .db()
                .table_doc(TABLE)
                .unwrap()
                .encode_update_v1()
                .unwrap();
            let mut peer = WorkspaceDb::new(dir.db().space_id(), "user", 19);
            peer.load_userdata_table(UserdataTableName::Favorite, &base)
                .unwrap();
            let update = peer
                .place_favorite(&c, FavoritePosition::First)
                .unwrap()
                .unwrap();
            dir.db_mut().merge_remote_favorites(&update).unwrap();
        }
        assert!(!store.place_favorite(&a, FavoritePosition::Before(&b)));
        assert!(store.is_favorite(&c));
        let refreshed = store.views();
        assert_eq!(refreshed.favorites.len(), old.favorites.len() + 1);
        assert!(!store.place_favorite(&a, FavoritePosition::Before(&b)));
        assert!(Arc::ptr_eq(&refreshed, &store.views()));
    }
}
