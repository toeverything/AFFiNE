//! Sidebar order changes and drops of documents onto folders and tags.

use std::collections::HashMap;

use affine_client::organize::{DropSource, FolderDrop, plan_doc_link_drop, plan_folder_drop};
use affine_store::workspace_db::FolderRow;

use super::DesktopDocStore;

/// The writes of a valid drop.
enum DropPlan {
    /// Move a row of the organization tree.
    Move(Vec<FolderRow>),
    /// Add or move the link of a document from outside the organization tree.
    Link(Vec<FolderRow>),
    /// Add a tag to a document. `None` keeps a document that already has the tag.
    Tag {
        doc: String,
        tags: Option<Vec<String>>,
    },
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
            DropSource::Doc(_) => self.next_folder_row_id("link"),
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
            DropPlan::Link(rows) => {
                if let Some(Err(_)) = self.with_session(now, |session| {
                    rows.iter()
                        .try_for_each(|row| session.upsert_folder_row(row, now))
                }) {
                    return false;
                }
                rows
            }
            DropPlan::Tag { doc, tags } => {
                return tags.is_none_or(|tags| self.write_doc_tags(&doc, tags, now));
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
                    plan_doc_link_drop(&self.folder_rows, doc, link, drop).map(DropPlan::Link)
                }
            };
        };
        let doc = match source {
            DropSource::Doc(doc) => doc,
            DropSource::Row(id) => {
                let row = self.folder_rows.iter().find(|row| row.id == id)?;
                (row.folder_type == "doc").then_some(row.data.as_str())?
            }
        };
        let meta = &self.get_doc(doc).filter(|entry| !entry.meta.trashed)?.meta;
        self.views().tag(tag)?;
        let tags = (!meta.tags.iter().any(|id| id == tag)).then(|| {
            let mut tags = meta.tags.clone();
            tags.push(tag.to_owned());
            tags
        });
        Some(DropPlan::Tag {
            doc: doc.to_owned(),
            tags,
        })
    }

    /// Save the tags of `doc` in the workspace root and project them.
    fn write_doc_tags(&mut self, doc: &str, tags: Vec<String>, now: i64) -> bool {
        let saved =
            match self.with_session(now, |session| session.set_document_tags(doc, &tags, now)) {
                Some(result) => result.is_ok(),
                None if self.directory.db().root().is_meta_initialized() => {
                    self.directory.db_mut().set_page_tags(doc, &tags).is_ok()
                }
                None => true,
            };
        let Some(entry) = saved.then(|| self.docs.get_mut(doc)).flatten() else {
            return false;
        };
        entry.meta.tags = tags;
        self.touch_meta();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, SqliteWorkspaceStore};

    use super::*;
    use crate::doc_store::SessionWriter;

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
        assert!(!reopened.can_drop_folder_row(&child, FolderDrop::Root));
        assert!(!reopened.drop_folder_row(&child, FolderDrop::Root));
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
            (DropSource::Doc(&doc), FolderDrop::Root),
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
}
