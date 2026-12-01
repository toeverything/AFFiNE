//! Custom property rows and backlinks of the open document, kept until a revision they
//! depend on changes.
//!
//! Rows depend on the workspace, on whether a connected session holds the tables, on the
//! metadata revision, and on the revisions of the definition and value tables. A remote
//! update changes a table revision without a metadata change. Backlinks depend on the
//! workspace, on the metadata revision, and on the link index updates.

use std::rc::Rc;

use affine_client::WorkspaceSession;
use affine_store::workspace_db::{
    DocCustomPropertyInfoRow, WorkspaceDb, WorkspaceDbTableName, YjsTableDoc,
};

use crate::doc_store::DesktopDocStore;

pub(super) type CustomRows = Rc<[(DocCustomPropertyInfoRow, String)]>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowsKey {
    workspace: usize,
    connected: bool,
    meta_rev: u64,
    definitions: Option<u64>,
    values: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LinksKey {
    workspace: usize,
    meta_rev: u64,
    link_updates: u64,
}

/// Rebuild counts of the cached reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CacheBuilds {
    pub(super) rows: u64,
    pub(super) backlinks: u64,
}

#[derive(Default)]
pub(super) struct PanelCache {
    doc: String,
    rows: Option<(RowsKey, CustomRows)>,
    backlinks: Option<(LinksKey, Rc<[String]>)>,
    builds: CacheBuilds,
}

impl PanelCache {
    /// The rows, ordered backlink document ids, and whether the rows are current.
    pub(super) fn resolve(
        &mut self,
        store: &mut DesktopDocStore,
        doc: &str,
    ) -> (CustomRows, Rc<[String]>, bool) {
        if self.doc != doc {
            *self = Self {
                doc: doc.to_owned(),
                builds: self.builds,
                ..Self::default()
            };
        }
        let (rows, settled) = self.rows(store, doc);
        (rows, self.backlinks(store, doc), settled)
    }

    fn rows(&mut self, store: &mut DesktopDocStore, doc: &str) -> (CustomRows, bool) {
        let workspace = store.active_workspace_idx;
        let connected = store.saves_active_workspace();
        let meta_rev = store.derived.meta_rev;
        let key = |db: &WorkspaceDb| RowsKey {
            workspace,
            connected,
            meta_rev,
            definitions: table_revision(db, WorkspaceDbTableName::DocCustomPropertyInfo),
            values: table_revision(db, WorkspaceDbTableName::DocProperties),
        };
        if !connected {
            let rows = self.resolve_rows(key(store.directory.db()), || {
                store.custom_property_rows(doc)
            });
            return (rows, true);
        }
        // Read the key and rows under the same lock. A writer can change both tables.
        if let Some(rows) = store.try_read_connected_property_db(|db| {
            self.resolve_rows(key(db), || WorkspaceSession::custom_property_rows(db, doc))
        }) {
            return (rows, true);
        }
        // The caller clears the cache when the document changes.
        let rows = self
            .rows
            .as_ref()
            .filter(|(cached, _)| cached.workspace == workspace && cached.connected)
            .map_or_else(|| Rc::from([]), |(_, rows)| Rc::clone(rows));
        (rows, false)
    }

    fn resolve_rows(
        &mut self,
        key: RowsKey,
        read: impl FnOnce() -> Vec<(DocCustomPropertyInfoRow, String)>,
    ) -> CustomRows {
        if let Some((cached, rows)) = &self.rows
            && key == *cached
        {
            return Rc::clone(rows);
        }
        let rows: CustomRows = read().into();
        self.builds.rows += 1;
        self.rows = Some((key, Rc::clone(&rows)));
        rows
    }

    fn backlinks(&mut self, store: &DesktopDocStore, doc: &str) -> Rc<[String]> {
        let key = LinksKey {
            workspace: store.active_workspace_idx,
            meta_rev: store.derived.meta_rev,
            link_updates: store.derived_work().link_index_updates,
        };
        if let Some((cached, ids)) = &self.backlinks
            && key == *cached
        {
            return Rc::clone(ids);
        }
        let ids: Rc<[String]> = store
            .backlinks_for(doc)
            .into_iter()
            .map(|meta| meta.id.clone())
            .collect();
        self.builds.backlinks += 1;
        self.backlinks = Some((key, Rc::clone(&ids)));
        ids
    }
}

fn table_revision(db: &WorkspaceDb, table: WorkspaceDbTableName) -> Option<u64> {
    db.db_table(table).map(YjsTableDoc::revision)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui_tokens::ThemeMode;

    use super::{CacheBuilds, PanelCache};
    use crate::{
        DesktopAppState,
        doc_store::{DesktopDocStore, LocalUpdates},
        editor_host::tests::open_test_shell,
    };

    const NOW: i64 = 1_764_301_000;
    const DOC: &str = "doc-sync";

    type Edit = fn(&mut DesktopDocStore) -> bool;

    fn first_property(store: &mut DesktopDocStore) -> String {
        store.custom_property_rows(DOC)[0].0.id.clone()
    }

    /// Each edit, whether it rebuilds the rows, and whether it rebuilds the backlinks.
    const EDITS: [(&str, Edit, bool, bool); 6] = [
        (
            "edit value",
            |store| {
                let id = first_property(store);
                store.set_custom_property_value(DOC, &id, "7")
            },
            true,
            true,
        ),
        (
            "add property",
            |store| {
                store
                    .create_custom_property(DOC, "Status", "text")
                    .is_some()
            },
            true,
            true,
        ),
        (
            "rename property",
            |store| {
                let id = first_property(store);
                store.edit_custom_property(DOC, &id, Some("Points"), None, false)
            },
            true,
            true,
        ),
        (
            "delete property",
            |store| {
                let id = first_property(store);
                store.edit_custom_property(DOC, &id, None, None, true)
            },
            true,
            true,
        ),
        (
            "trash backlink",
            |store| store.trash_doc("doc-arch", NOW),
            true,
            true,
        ),
        (
            "add link without a metadata change",
            |store| {
                let source = "doc-board";
                let refs = &mut store.docs.get_mut(source).unwrap().meta.outgoing_refs;
                refs.push(DOC.into());
                store.index_doc_links(source);
                true
            },
            false,
            true,
        ),
    ];

    /// Resolve twice, check both reads against the store, and return the rebuilds.
    fn resolve(cache: &mut PanelCache, store: &mut DesktopDocStore, doc: &str) -> CacheBuilds {
        let before = cache.builds;
        let (rows, links, settled) = cache.resolve(store, doc);
        let built = cache.builds;
        let (warm_rows, warm_links, warm_settled) = cache.resolve(store, doc);
        assert!(settled && warm_settled);
        assert_eq!(cache.builds, built, "{doc}: a warm read rebuilt");
        assert!(Rc::ptr_eq(&rows, &warm_rows) && Rc::ptr_eq(&links, &warm_links));
        assert_eq!(&*rows, store.custom_property_rows(doc).as_slice());
        let expected: Vec<_> = store
            .backlinks_for(doc)
            .into_iter()
            .map(|meta| meta.id.clone())
            .collect();
        assert_eq!(&*links, expected.as_slice());
        CacheBuilds {
            rows: built.rows - before.rows,
            backlinks: built.backlinks - before.backlinks,
        }
    }

    fn check_edits(store: &mut DesktopDocStore, label: &str) -> PanelCache {
        assert!(
            store
                .create_custom_property(DOC, "Estimate", "number")
                .is_some()
        );
        let mut cache = PanelCache::default();
        let cold = resolve(&mut cache, store, DOC);
        assert_eq!((cold.rows, cold.backlinks), (1, 1), "{label}: cold read");
        assert!(
            !cache.resolve(store, DOC).1.is_empty(),
            "{label}: backlinks"
        );
        for (edit, apply, rows, links) in EDITS {
            assert!(apply(store), "{label}: {edit} applies");
            let built = resolve(&mut cache, store, DOC);
            assert_eq!(
                (built.rows, built.backlinks),
                (u64::from(rows), u64::from(links)),
                "{label}: {edit}"
            );
        }
        let other = resolve(&mut cache, store, "doc-board");
        assert_eq!((other.rows, other.backlinks), (1, 1), "{label}: switch doc");
        store.switch_workspace(1);
        let away = resolve(&mut cache, store, "doc-board");
        assert_eq!(
            (away.rows, away.backlinks),
            (1, 1),
            "{label}: switch workspace"
        );
        cache
    }

    #[test]
    fn panel_cache_reuses_warm_reads_and_rebuilds_after_each_offline_edit() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-04");
        check_edits(&mut store, "offline");
    }

    #[test]
    fn panel_cache_reuses_only_the_same_document_while_the_directory_is_locked() {
        use std::{
            sync::{Arc, Mutex, mpsc},
            thread,
            time::Duration,
        };

        use affine_client::WorkspaceSession;

        use crate::doc_store::SessionWriter;

        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-04", NOW)
                .expect("workspace");
        let store = &mut state.store;
        let workspace = store.active_workspace().id.clone();
        let (_, session) = sessions
            .into_iter()
            .find(|(id, _)| id == &workspace)
            .expect("active session");
        let directory = session.directory().shared_directory();
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::new(Mutex::new(session)),
            Default::default(),
            NOW,
        ));
        let id = store
            .create_custom_property(DOC, "Estimate", "number")
            .expect("property");
        assert!(store.set_custom_property_value(DOC, &id, "7"));

        let mut cache = PanelCache::default();
        let rows = cache.resolve(store, DOC).0;
        let mut other = PanelCache::default();
        other.resolve(store, DOC);
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let update = thread::spawn(move || {
            let mut guard = directory.lock().expect("directory");
            locked_tx.send(()).expect("lock signal");
            let _ = release_rx.recv_timeout(Duration::from_millis(80));
            WorkspaceSession::set_custom_property_value_in(guard.db_mut(), DOC, &id, "42")
                .expect("table update")
                .expect("changed value");
        });

        locked_rx.recv().expect("directory held");
        let start = ui::clock_now();
        let (warm, _, settled) = cache.resolve(store, DOC);
        let elapsed = start.elapsed();
        let (different_doc, _, different_settled) = other.resolve(store, "doc-board");
        let _ = release_tx.send(());
        update.join().expect("writer");

        assert!(elapsed < Duration::from_millis(5), "{elapsed:?}");
        assert!(!settled && !different_settled);
        assert!(Rc::ptr_eq(&rows, &warm));
        assert_eq!(warm[0].1, "7");
        assert!(different_doc.is_empty());
        let (rows, _, settled) = cache.resolve(store, DOC);
        assert!(settled);
        assert_eq!(rows[0].1, "42");
        assert_eq!(cache.builds.rows, 2);
    }

    #[test]
    fn panel_cache_rebuilds_after_connected_edits_and_table_writes_without_metadata() {
        let storage = Rc::new(LocalUpdates::default());
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-04", NOW)
                .expect("workspace");
        let (_platform, app, handle, _) = open_test_shell(state, 1280, 800);
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.bind_local_workspaces(sessions, storage.clone(), NOW, cx);
                    let store = &mut shell.state.store;
                    let mut cache = PanelCache::default();
                    assert!(
                        store
                            .create_custom_property(DOC, "Estimate", "number")
                            .is_some()
                    );
                    resolve(&mut cache, store, DOC);
                    let id = first_property(store);
                    let written = store
                        .with_session(NOW, |session| {
                            session.set_custom_property_value(DOC, &id, "42", NOW)
                        })
                        .unwrap()
                        .unwrap();
                    assert!(written);
                    let built = resolve(&mut cache, store, DOC);
                    assert_eq!((built.rows, built.backlinks), (1, 0), "session write");
                    assert_eq!(cache.resolve(store, DOC).0[0].1, "42");
                    check_edits(store, "connected");
                })
                .unwrap();
        });
    }
}
