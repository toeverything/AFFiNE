//! Sidebar order changes, drops of documents, collections, and tags onto folders and tags, and
//! the collection and tag links of folders.

use std::collections::{BTreeSet, HashMap};

use affine_client::organize::{
    DropSource, FolderDrop, FolderLinkDrop, LinkKind, plan_create_link, plan_folder_drop,
    plan_link_drop,
};
use affine_store::workspace_db::FolderRow;

use super::DesktopDocStore;

/// The writes of a valid drop.
enum DropPlan {
    /// Move a row of the organization tree.
    Move(Vec<FolderRow>),
    /// Add or move the link of a document, collection, or tag from outside the organization
    /// tree.
    Link(LinkKind, String, FolderLinkDrop),
    /// Add a tag to a document.
    Tag { doc: String, tag: String },
}

impl DesktopDocStore {
    pub(crate) fn can_drop_folder_row<'a>(
        &self,
        source: impl Into<DropSource<'a>>,
        drop: FolderDrop<'_>,
    ) -> bool {
        !self.is_readonly_sqlite() && self.plan_drop(source.into(), "", drop).is_some()
    }

    pub(crate) fn drop_folder_row<'a>(
        &mut self,
        source: impl Into<DropSource<'a>>,
        drop: FolderDrop<'_>,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let source = source.into();
        let link = match source {
            DropSource::Doc(_) | DropSource::Group(..) => {
                let Ok(id) = blocksuite_playground_doc::try_random_client_id() else {
                    return false;
                };
                format!("link-{id:x}")
            }
            DropSource::Row(_) => String::new(),
        };
        let Some(plan) = self.plan_drop(source, &link, drop) else {
            return false;
        };
        let now = self.writer_now();
        let changed = match plan {
            DropPlan::Move(rows) => {
                let DropSource::Row(id) = source else {
                    return false;
                };
                match self.with_session(now, |session| session.move_folder_row(id, drop, now)) {
                    Some(Ok(Some(rows))) => rows,
                    Some(_) => return false,
                    None => rows,
                }
            }
            DropPlan::Link(kind, entity, expected) => {
                match self.with_session(now, |session| {
                    session.drop_folder_link(kind, &entity, &link, &expected, drop, now)
                }) {
                    Some(Ok(Some(rows))) => rows,
                    Some(_) => return false,
                    None => expected.rows,
                }
            }
            DropPlan::Tag { doc, tag } => {
                return self.add_doc_tag(&doc, &tag, now);
            }
        };
        if !changed.is_empty() {
            let mut by_id: HashMap<_, _> = changed
                .into_iter()
                .map(|row| (row.id.clone(), row))
                .collect();
            for row in &mut self.folder_rows {
                if let Some(patch) = by_id.remove(&row.id) {
                    *row = patch;
                }
            }
            self.folder_rows.extend(by_id.into_values());
            self.folders_changed();
        }
        true
    }

    /// Plan a drop of `source` at `drop`. A document from outside the organization tree gets
    /// the new link row `link`.
    fn plan_drop(
        &self,
        source: DropSource<'_>,
        link: &str,
        drop: FolderDrop<'_>,
    ) -> Option<DropPlan> {
        let FolderDrop::Tag(tag) = drop else {
            return match source {
                DropSource::Row(id) => {
                    plan_folder_drop(&self.folder_rows, id, drop).map(DropPlan::Move)
                }
                DropSource::Doc(doc) => {
                    self.get_doc(doc).filter(|entry| !entry.meta.trashed)?;
                    plan_link_drop(&self.folder_rows, LinkKind::Doc, doc, link, drop)
                        .map(|plan| DropPlan::Link(LinkKind::Doc, doc.to_owned(), plan))
                }
                DropSource::Group(kind, target) => {
                    self.has_link_target(kind, target).then_some(())?;
                    plan_link_drop(&self.folder_rows, kind, target, link, drop)
                        .map(|plan| DropPlan::Link(kind, target.to_owned(), plan))
                }
            };
        };
        let doc = match source {
            DropSource::Doc(doc) => doc,
            DropSource::Group(..) => return None,
            DropSource::Row(id) => {
                let row = self.folder_rows.iter().find(|row| row.id == id)?;
                (row.folder_type == "doc").then_some(row.data.as_str())?
            }
        };
        self.get_doc(doc).filter(|entry| !entry.meta.trashed)?;
        self.views().tag(tag)?;
        Some(DropPlan::Tag {
            doc: doc.to_owned(),
            tag: tag.to_owned(),
        })
    }

    /// Whether the document, collection, or tag `target` exists and can be linked.
    fn has_link_target(&self, kind: LinkKind, target: &str) -> bool {
        match kind {
            LinkKind::Collection => self.collections.iter().any(|c| c.id == target),
            LinkKind::Tag => self.views().tag(target).is_some(),
            LinkKind::Doc => self.docs.get(target).is_some_and(|doc| !doc.meta.trashed),
        }
    }

    /// The documents, collections, or tags that `folder_id` links.
    pub(crate) fn folder_link_targets(&self, folder_id: &str, kind: LinkKind) -> BTreeSet<String> {
        self.folder_rows
            .iter()
            .filter(|row| {
                row.parent_id.as_deref() == Some(folder_id) && row.folder_type == kind.as_str()
            })
            .map(|row| row.data.clone())
            .collect()
    }

    /// Reconcile the `kind` links of `folder_id` with `selected`: remove links whose targets
    /// are no longer selected and append links for newly selected targets (`indexAt('after')`),
    /// leaving links in other folders untouched. Returns whether any folder row changed.
    pub(crate) fn sync_folder_links(
        &mut self,
        folder_id: &str,
        kind: LinkKind,
        selected: &BTreeSet<String>,
    ) -> bool {
        if self.is_readonly_sqlite()
            || !self
                .folder_rows
                .iter()
                .any(|row| row.folder_type == "folder" && row.id == folder_id)
        {
            return false;
        }
        let existing = self.folder_link_targets(folder_id, kind);
        let mut changed = false;
        let to_remove: BTreeSet<&str> = existing
            .iter()
            .filter(|id| !selected.contains(*id))
            .map(String::as_str)
            .collect();
        if !to_remove.is_empty() {
            let removed = self.change_folder_rows(
                |row| {
                    row.parent_id.as_deref() == Some(folder_id)
                        && row.folder_type == kind.as_str()
                        && to_remove.contains(row.data.as_str())
                },
                None,
            );
            changed |= !removed.is_empty();
        }
        for target in selected {
            if existing.contains(target) || !self.has_link_target(kind, target) {
                continue;
            }
            let id = self.next_folder_row_id("link");
            let Some(row) = plan_create_link(&self.folder_rows, folder_id, kind, target, &id)
            else {
                continue;
            };
            self.change_folder_rows(|_| false, Some(row));
            changed |= self.folder_rows.iter().any(|row| row.id == id);
        }
        changed
    }

    /// Remove the collection or tag link `link_id` from its folder (`Remove from folder`).
    pub(crate) fn remove_folder_link(&mut self, link_id: &str) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let link = |row: &FolderRow| {
            row.id == link_id
                && LinkKind::parse(&row.folder_type).is_some_and(|kind| kind != LinkKind::Doc)
        };
        !self.change_folder_rows(link, None).is_empty()
    }

    /// Mutate the tags of `doc` in the workspace root and return the resulting tag list.
    ///
    /// When connected to a workspace session, reads the authoritative root's current tags for
    /// `doc`, applies `mutate`, commits via `set_document_tags` when the list changed, and
    /// mirrors the authoritative root update into `self.directory`. Offline, mutates
    /// `fallback_tags` and writes the local root when initialized.
    pub(crate) fn mutate_doc_tags(
        &mut self,
        doc: &str,
        now: i64,
        fallback_tags: &[String],
        mutate: impl FnOnce(&mut Vec<String>),
    ) -> Option<Vec<String>> {
        if self.is_readonly_sqlite() {
            return None;
        }
        let mut mutate = Some(mutate);
        let connected = self.with_session_mirroring(now, |session| {
            let mut tags = session
                .directory()
                .lock_directory()
                .db()
                .root()
                .get_page(doc)
                .ok()
                .flatten()
                .map(|page| page.tags)
                .unwrap_or_else(|| fallback_tags.to_vec());
            let before = tags.clone();
            if let Some(apply) = mutate.take() {
                apply(&mut tags);
            }
            if tags != before {
                session.set_document_tags(doc, &tags, now)?;
            }
            Ok(tags)
        });
        match connected {
            Some(Ok((tags, mirrors))) => {
                self.apply_directory_mirrors_with_full_fallback(mirrors, now);
                Some(tags)
            }
            Some(Err(_)) => None,
            None => {
                let mut tags = fallback_tags.to_vec();
                let before = tags.clone();
                if let Some(apply) = mutate.take() {
                    apply(&mut tags);
                }
                if tags != before
                    && self.directory.db().root().is_meta_initialized()
                    && self.directory.db_mut().set_page_tags(doc, &tags).is_err()
                {
                    return None;
                }
                Some(tags)
            }
        }
    }

    /// Add `tag` to `doc` in the workspace root without overwriting concurrent tag edits.
    fn add_doc_tag(&mut self, doc: &str, tag: &str, now: i64) -> bool {
        let Some(fallback) = self.docs.get(doc).map(|entry| entry.meta.tags.clone()) else {
            return false;
        };
        let Some(final_tags) = self.mutate_doc_tags(doc, now, &fallback, |current| {
            if !current.iter().any(|existing| existing == tag) {
                current.push(tag.to_owned());
            }
        }) else {
            return false;
        };
        let Some(entry) = self.docs.get_mut(doc) else {
            return false;
        };
        if entry.meta.tags != final_tags {
            entry.meta.tags = final_tags;
            self.touch_meta();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, SqliteWorkspaceStore};

    use super::*;
    use crate::doc_store::SessionWriter;

    #[test]
    fn drop_parity_organize_folder_creation_and_drops_prepend() {
        for nested in [false, true] {
            let mut store = DesktopDocStore::seed_showcase("2026-12-02");
            let parent = nested.then(|| store.create_folder("Parent", None));
            let existing = store.create_folder("Existing", parent.clone());
            let folder = store.create_folder("Destination", parent.clone());
            let index = |store: &DesktopDocStore, id: &str| {
                store
                    .folder_rows
                    .iter()
                    .find(|row| row.id == id)
                    .unwrap()
                    .index
                    .clone()
            };
            assert!(index(&store, &folder) < index(&store, &existing));

            let tail = store.create_folder("Existing child", Some(folder.clone()));
            let moved = store.create_folder("Moved folder", None);
            assert!(store.drop_folder_row(DropSource::Row(&moved), FolderDrop::Inside(&folder)));
            assert!(index(&store, &moved) < index(&store, &tail));
            assert!(
                store.drop_folder_row(DropSource::Doc("doc-sync"), FolderDrop::Inside(&folder))
            );
            let doc = store
                .folder_rows
                .iter()
                .find(|row| {
                    row.parent_id.as_deref() == Some(folder.as_str()) && row.data == "doc-sync"
                })
                .unwrap();
            assert!(doc.index < index(&store, &moved));
        }
    }

    #[test]
    fn folder_link_drop_uses_the_live_link_without_reviving_or_moving_stale_rows() {
        use affine_store::workspace_db::WorkspaceDbTableName;

        #[derive(Debug)]
        enum Case {
            New,
            Existing,
            Deleted,
            Moved,
        }
        let table = WorkspaceDbTableName::Folders;
        for case in [Case::New, Case::Existing, Case::Deleted, Case::Moved] {
            let (mut state, sessions) = crate::DesktopAppState::open_local(
                &Default::default(),
                ui_tokens::ThemeMode::Light,
                "2026-12-02",
                1_000,
            )
            .unwrap();
            let store = &mut state.store;
            let workspace = store.active_workspace().id.clone();
            let (_, session) = sessions
                .into_iter()
                .find(|(id, _)| id == &workspace)
                .unwrap();
            let session = Arc::new(Mutex::new(session));
            store.bind_writer(SessionWriter::new(
                workspace,
                session.clone(),
                Default::default(),
                1_010,
            ));
            let folder = FolderDrop::Inside("f-desktop");
            let (doc, existing) = match case {
                Case::New => ("doc-board", None),
                _ => ("doc-sync", Some("link-sync-1")),
            };
            let rows = |session: &affine_client::WorkspaceSession| {
                session
                    .directory()
                    .lock_directory()
                    .db()
                    .db_table(table)
                    .unwrap()
                    .list_rows::<FolderRow>()
                    .unwrap()
            };
            let (before, pending) = {
                let mut session = session.lock().unwrap();
                match case {
                    Case::Deleted => {
                        assert!(
                            session
                                .soft_delete_folder_row(existing.unwrap(), 1_011)
                                .unwrap()
                        );
                    }
                    Case::Moved => {
                        assert!(
                            session
                                .move_folder_row(
                                    existing.unwrap(),
                                    FolderDrop::Inside("f-specs"),
                                    1_011,
                                )
                                .unwrap()
                                .is_some()
                        );
                    }
                    _ => {}
                }
                session.drain_persist_updates();
                (rows(&session), session.pending_persist_count())
            };
            if let Some(id) = existing {
                assert!(
                    store
                        .folder_rows
                        .iter()
                        .any(|row| row.id == id && row.parent_id.as_deref() == Some("f-desktop"))
                );
            }

            let changed = store.drop_folder_row(DropSource::Doc(doc), folder);
            let session = session.lock().unwrap();
            let after = rows(&session);
            if matches!(case, Case::Deleted | Case::Moved) {
                assert!(!changed, "{case:?}");
                assert_eq!(after, before, "{case:?}");
                assert_eq!(session.pending_persist_count(), pending);
            } else {
                assert!(changed, "{case:?}");
                let mut children: Vec<_> = after
                    .iter()
                    .filter(|row| row.parent_id.as_deref() == Some("f-desktop"))
                    .collect();
                children.sort_unstable_by(|a, b| a.index.cmp(&b.index));
                assert_eq!(children[0].data, doc);
                assert_eq!(children.iter().filter(|row| row.data == doc).count(), 1);
                if let Some(id) = existing {
                    let mut previous = before.iter().find(|row| row.id == id).unwrap().clone();
                    previous.index = children[0].index.clone();
                    assert_eq!(*children[0], previous);
                }
                assert_eq!(session.pending_persist_count(), pending + 1);
            }
        }
    }

    #[tokio::test]
    async fn organize_reopens_sqlite_with_new_parent_and_order_and_rejects_readonly_drops() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.folder_rows.clear();
        let workspace = store.active_workspace().id.clone();
        let dir = std::env::temp_dir().join(format!("affine-organize-{}", std::process::id()));
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &workspace)
            .await
            .unwrap();
        let session = Arc::new(Mutex::new(
            sqlite
                .load_workspace_session("user", 42, HostKind::Native, "", "", 1_000)
                .await
                .unwrap(),
        ));
        store.bind_writer(SessionWriter::new(
            workspace,
            session.clone(),
            Default::default(),
            1_010,
        ));
        let alpha = store.create_folder("Alpha", None);
        let beta = store.create_folder("Beta", None);
        let child = store.create_folder("Child", Some(alpha.clone()));
        let existing = store.create_folder("Existing", Some(beta.clone()));
        assert!(store.drop_folder_row(&child, FolderDrop::Inside(&beta)));
        assert!(store.drop_folder_row(&child, FolderDrop::Before(&existing)));

        store.unbind_writer();
        let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
        assert!(
            sqlite
                .flush_session_mutations(&mut session, None, 1_020)
                .await
                .unwrap()
                > 0
        );
        let file = sqlite.storage().path().to_owned();
        sqlite.close().await;

        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(file).unwrap();
        let moved = reopened
            .folder_rows
            .iter()
            .find(|row| row.id == child)
            .unwrap();
        let anchor = reopened
            .folder_rows
            .iter()
            .find(|row| row.id == existing)
            .unwrap();
        assert_eq!(moved.parent_id.as_deref(), Some(beta.as_str()));
        assert!(moved.index < anchor.index);
        let before = reopened.folder_rows.clone();
        assert!(!reopened.can_drop_folder_row(&child, FolderDrop::Before(&alpha)));
        assert!(!reopened.drop_folder_row(&child, FolderDrop::Before(&alpha)));
        assert_eq!(reopened.folder_rows, before);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn document_drops_link_folders_once_and_tag_documents_across_sqlite_reopen() {
        use affine_store::directory::DocMode;

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.folder_rows.clear();
        let workspace = store.active_workspace().id.clone();
        let dir = std::env::temp_dir().join(format!("affine-doc-drops-{}", std::process::id()));
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &workspace)
            .await
            .unwrap();
        let session = Arc::new(Mutex::new(
            sqlite
                .load_workspace_session("user", 42, HostKind::Native, "", "", 1_000)
                .await
                .unwrap(),
        ));
        store.bind_writer(SessionWriter::new(
            workspace,
            session.clone(),
            Default::default(),
            1_010,
        ));
        let folder = store.create_folder("Folder", None);
        let other = store.create_folder("Other", None);
        let [doc, linked] =
            ["Dropped", "Linked"].map(|title| store.create_doc(title, DocMode::Page, None, 1_011));
        assert!(store.create_tag("Review"));
        assert!(store.create_tag("Later"));
        let tag = |store: &DesktopDocStore, name: &str| {
            store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == name)
                .unwrap()
                .definition
                .id
                .clone()
        };
        let (review, later) = (tag(&store, "Review"), tag(&store, "Later"));
        store.move_doc_to_folder(&linked, Some(&other));
        let link = store
            .folder_rows
            .iter()
            .find(|row| row.data == linked)
            .unwrap()
            .id
            .clone();

        // A second drop of the same document keeps one link and one tag.
        for _ in 0..2 {
            assert!(store.drop_folder_row(DropSource::Doc(&doc), FolderDrop::Inside(&folder)));
            assert!(store.drop_folder_row(DropSource::Doc(&doc), FolderDrop::Tag(&review)));
        }
        // A link of the organization tree tags the document that it links.
        assert!(store.drop_folder_row(&link, FolderDrop::Tag(&later)));
        for (source, drop) in [
            (DropSource::Doc(&doc), FolderDrop::Tag("missing")),
            (DropSource::Doc(&doc), FolderDrop::Before(&other)),
            (DropSource::Doc("missing"), FolderDrop::Inside(&folder)),
            (DropSource::Row(&folder), FolderDrop::Tag(&review)),
        ] {
            assert!(
                !store.can_drop_folder_row(source, drop),
                "{source:?} {drop:?}"
            );
        }

        store.unbind_writer();
        let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
        assert!(
            sqlite
                .flush_session_mutations(&mut session, None, 1_020)
                .await
                .unwrap()
                > 0
        );
        let file = sqlite.storage().path().to_owned();
        sqlite.close().await;

        let (mut reopened, _) = crate::sqlite_loader::open_sqlite_workspace(file).unwrap();
        let links: Vec<_> = reopened
            .folder_rows
            .iter()
            .filter(|row| row.folder_type == "doc" && row.data == doc)
            .collect();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].parent_id.as_deref(), Some(folder.as_str()));
        assert_eq!(
            reopened.get_doc(&doc).unwrap().meta.tags,
            std::slice::from_ref(&review)
        );
        assert_eq!(reopened.get_doc(&linked).unwrap().meta.tags, [later]);
        let before = reopened.folder_rows.clone();
        assert!(
            !reopened.can_drop_folder_row(DropSource::Doc(&linked), FolderDrop::Inside(&folder))
        );
        assert!(!reopened.drop_folder_row(DropSource::Doc(&linked), FolderDrop::Inside(&folder)));
        assert!(!reopened.drop_folder_row(DropSource::Doc(&linked), FolderDrop::Tag(&review)));
        assert_eq!(reopened.folder_rows, before);
        assert!(
            reopened
                .get_doc(&linked)
                .unwrap()
                .meta
                .tags
                .iter()
                .all(|t| t != &review)
        );
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A showcase store without folder rows whose writer is a session of a new SQLite
    /// workspace in a temporary directory.
    async fn sqlite_store(
        name: &str,
    ) -> (
        DesktopDocStore,
        SqliteWorkspaceStore,
        Arc<Mutex<affine_client::WorkspaceSession>>,
        std::path::PathBuf,
    ) {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.folder_rows.clear();
        let workspace = store.active_workspace().id.clone();
        let dir = std::env::temp_dir().join(format!("affine-{name}-{}", std::process::id()));
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", &workspace)
            .await
            .unwrap();
        let session = Arc::new(Mutex::new(
            sqlite
                .load_workspace_session("user", 42, HostKind::Native, "", "", 1_000)
                .await
                .unwrap(),
        ));
        store.bind_writer(SessionWriter::new(
            workspace,
            session.clone(),
            Default::default(),
            1_010,
        ));
        (store, sqlite, session, dir)
    }

    /// Flush the session of `store` to `sqlite` and open the database again, read-only.
    async fn reopen(
        mut store: DesktopDocStore,
        sqlite: SqliteWorkspaceStore,
        session: Arc<Mutex<affine_client::WorkspaceSession>>,
    ) -> DesktopDocStore {
        store.unbind_writer();
        let mut session = Arc::into_inner(session).unwrap().into_inner().unwrap();
        sqlite
            .flush_session_mutations(&mut session, None, 1_100)
            .await
            .unwrap();
        let file = sqlite.storage().path().to_owned();
        sqlite.close().await;
        crate::sqlite_loader::open_sqlite_workspace(file).unwrap().0
    }

    #[tokio::test]
    async fn folder_delete_keeps_rows_of_unknown_types_across_sqlite_reopen() {
        let (mut store, sqlite, session, dir) = sqlite_store("organize-unknown").await;
        assert!(store.create_collection("Collection"));
        let collection = store.collections[0].id.clone();
        let folder = store.create_folder("Folder", None);
        let child = store.create_folder("Child", Some(folder.clone()));
        assert!(store.sync_folder_links(
            &child,
            LinkKind::Collection,
            &BTreeSet::from([collection.clone()]),
        ));
        let unknown = FolderRow {
            id: "unknown".into(),
            parent_id: Some(folder.clone()),
            data: "doc-arch".into(),
            folder_type: "link".into(),
            index: "a5".into(),
        };
        let now = store.writer_now();
        store
            .with_session(now, |session| session.upsert_folder_row(&unknown, now))
            .unwrap()
            .unwrap();
        store.folder_rows.push(unknown.clone());
        store.folders_changed();

        let mut removed = store.delete_folder_subtree(&folder);
        removed.sort();
        let mut known: Vec<String> = store
            .folder_rows
            .iter()
            .filter(|row| row.id != "unknown")
            .map(|row| row.id.clone())
            .collect();
        known.sort();
        assert!(known.is_empty(), "{known:?}");
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert_eq!(store.folder_rows, std::slice::from_ref(&unknown));

        let reopened = reopen(store, sqlite, session).await;
        assert_eq!(reopened.folder_rows, [unknown]);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn saved_filters_create_one_pinned_collection_after_a_failed_write() {
        use affine_store::{directory::DocMode, workspace_db::CollectionFilter};

        let (mut store, sqlite, session, dir) = sqlite_store("organize-save-filters").await;
        let board = store.create_doc("Board", DocMode::Edgeless, None, 1_011);
        store.create_doc("Page", DocMode::Page, None, 1_012);
        let filters = vec![CollectionFilter {
            kind: "system".into(),
            key: "docPrimaryMode".into(),
            method: "is".into(),
            value: Some("edgeless".into()),
        }];
        let before = store.collections.len();
        // A read-only workspace and a blank name write nothing.
        let workspace = store.active_workspace().id.clone();
        store.set_workspace_frozen(Some(workspace));
        assert_eq!(
            store.save_filters_as_collection("Boards", filters.clone()),
            None
        );
        store.set_workspace_frozen(None);
        assert_eq!(
            store.save_filters_as_collection("  ", filters.clone()),
            None
        );
        assert_eq!(store.collections.len(), before);
        assert!(store.pinned_collection_ids_from_db().is_empty());

        let id = store
            .save_filters_as_collection(" Boards ", filters.clone())
            .unwrap();
        assert!(store.collection_doc_ids(&id).contains(&board));

        let reopened = reopen(store, sqlite, session).await;
        assert_eq!(reopened.collections.len(), before + 1);
        let record = reopened.collection_record(&id).unwrap();
        assert_eq!(
            (record.name.as_str(), record.filters.as_slice()),
            ("Boards", filters.as_slice())
        );
        assert_eq!(
            reopened.pinned_collection_ids_from_db(),
            std::slice::from_ref(&id)
        );
        assert_eq!(*reopened.collection_doc_ids(&id), [board]);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
