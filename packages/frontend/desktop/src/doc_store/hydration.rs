//! Lazy document hydration and editor update intake for [`DesktopDocStore`].

use super::{
    DesktopDocStore, DocHydrationState,
    mutations::{adopt_client_if_required, merge_into_replica, sync_entry_links},
    populate_note_and_surface_ids,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

/// The first non-empty paragraph or list text of `snapshot`, cut to 120 characters.
pub(crate) fn snapshot_summary(snapshot: &PageSnapshot) -> String {
    let Some(root) = &snapshot.root else {
        return String::new();
    };
    for node in root.walk() {
        match &node.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                let t = text.plain.trim();
                if !t.is_empty() {
                    return t.chars().take(120).collect();
                }
            }
            _ => {}
        }
    }
    String::new()
}

impl DesktopDocStore {
    /// Whether the active workspace is read-only.
    pub fn is_readonly_sqlite(&self) -> bool {
        self.has_readonly_sqlite_backing()
            || self.frozen_workspace_id.as_deref() == Some(self.active_workspace().id.as_str())
    }

    pub(crate) fn set_workspace_frozen(&mut self, workspace_id: Option<String>) {
        self.frozen_workspace_id = workspace_id;
    }

    pub(crate) fn has_readonly_sqlite_backing(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        {
            self.sqlite_backing.is_some()
        }
        #[cfg(target_family = "wasm")]
        {
            false
        }
    }

    /// Open a real `.affine` / `<spaceId>.db` SQLite workspace in place with lazy hydration.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_sqlite_file(
        path: impl AsRef<std::path::Path>,
    ) -> anyhow::Result<(Self, crate::sqlite_loader::SqliteLoadStats)> {
        crate::sqlite_loader::open_sqlite_workspace(path)
    }

    /// Lazily hydrate one document's CRDT state from its SQLite backing store if not yet loaded.
    ///
    /// Distinguishes confirmed local documents from uncached remote documents: when SQLite has no
    /// row for `doc_id`, marks the entry as [`DocHydrationState::DocumentLoading`] and returns
    /// `Err` so callers never render an unhydrated remote document as an editable blank page.
    pub fn ensure_doc_hydrated(&mut self, doc_id: &str) -> Result<bool, String> {
        let Some(entry) = self.docs.get(doc_id) else {
            return Ok(false);
        };
        if entry.is_hydrated() {
            return Ok(true);
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(backing) = self.sqlite_backing.clone() {
            let bytes = backing
                .load_doc_update(doc_id)
                .map_err(|e| format!("failed to read SQLite doc `{doc_id}`: {e}"))?;
            return self.hydrate_doc(doc_id, bytes);
        }
        if let Some(entry) = self.docs.get_mut(doc_id) {
            entry.hydration = DocHydrationState::Hydrated;
            let (refs_changed, edges) = sync_entry_links(entry);
            let trashed = entry.meta.trashed;
            let rev = entry.revision;
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
            if refs_changed {
                self.touch_meta();
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Merge the stored state of `doc_id` into its entry and mark the entry hydrated. With no
    /// stored state, marks it [`DocHydrationState::DocumentLoading`] and returns `Err`.
    pub(crate) fn hydrate_doc(
        &mut self,
        doc_id: &str,
        bytes: Option<Vec<u8>>,
    ) -> Result<bool, String> {
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return Ok(false);
        };
        let Some(bytes) = bytes else {
            entry.hydration = DocHydrationState::DocumentLoading;
            return Err(format!("DocumentLoading: `{doc_id}` has no local data"));
        };
        if !bytes.is_empty() && bytes.as_slice() != [0, 0] {
            entry
                .session
                .apply_remote_update_v1(&bytes)
                .map_err(|e| format!("failed to apply CRDT update for `{doc_id}`: {e}"))?;
            adopt_client_if_required(&mut entry.session);
        }
        let snap = entry
            .session
            .read_page_snapshot()
            .map_err(|e| format!("failed to read page snapshot for `{doc_id}`: {e}"))?;
        populate_note_and_surface_ids(entry, &snap);
        let summary_filled = entry.meta.summary.is_empty();
        if summary_filled {
            entry.meta.summary = snapshot_summary(&snap);
        }
        entry.snapshot = snap;
        entry.revision = entry.session.revision();
        entry.hydration = DocHydrationState::Hydrated;
        let (refs_changed, edges) = sync_entry_links(entry);
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        self.update_link_graph(doc_id, edges, trashed, rev, true);
        if summary_filled || refs_changed {
            self.touch_meta();
        }
        Ok(true)
    }

    /// Apply a Yjs V1 update originated by a mounted `Entity<PlaygroundView>` into the shared doc
    /// and queue it for the connected session.
    pub fn apply_remote_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        if !self.merge_doc_update(doc_id, update) {
            return false;
        }
        self.enqueue_doc_update(doc_id, update.to_vec());
        true
    }

    /// Merge a Yjs V1 update that another writer of the workspace already stored, such as
    /// another window of the app. The session of this store does not write the update. When
    /// the update adds to the document, the next write of the document carries its complete
    /// state, so the session never holds an edit without the update under it.
    pub fn apply_stored_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        let state = |store: &Self| {
            let entry = store.docs.get(doc_id)?;
            entry.session.encode_state_vector_v1().ok()
        };
        let before = state(self);
        if !self.merge_doc_update(doc_id, update) {
            return false;
        }
        if state(self) != before {
            self.forget_writer_started(doc_id);
        }
        true
    }

    fn merge_doc_update(&mut self, doc_id: &str, update: &[u8]) -> bool {
        if update.is_empty() {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        if !merge_into_replica(&mut entry.session, update) {
            return false;
        }
        let mut title_changed = false;
        let mut refs_changed = false;
        let snap_edges = if let Ok(snap) = entry.session.read_page_snapshot() {
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
                && entry.meta.title != title.plain
            {
                entry.meta.title = title.plain.clone();
                title_changed = true;
            }
            entry.snapshot = snap;
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            Some(edges)
        } else {
            None
        };
        entry.revision = entry.session.revision();
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        if title_changed || refs_changed {
            self.touch_meta();
        }
        true
    }

    /// Apply a full Yjs V1 snapshot produced by a committed history restore without
    /// re-enqueueing it to the local push queue. Reuses `merge_into_replica` so the
    /// replica adopts a writable client ID and refreshes snapshot, revision, title
    /// (including empty titles), summary, note/surface IDs, and backlinks.
    pub(crate) fn apply_restored_doc_state(&mut self, doc_id: &str, full_update_v1: &[u8]) -> bool {
        if full_update_v1.is_empty() {
            return false;
        }
        let Some(entry) = self.docs.get_mut(doc_id) else {
            return false;
        };
        if !merge_into_replica(&mut entry.session, full_update_v1) {
            return false;
        }
        let mut refs_changed = false;
        let snap_edges = if let Ok(snap) = entry.session.read_page_snapshot() {
            populate_note_and_surface_ids(entry, &snap);
            if let Some(root) = &snap.root
                && let BlockContent::Page { title } = &root.content
            {
                entry.meta.title = title.plain.clone();
            }
            entry.meta.summary = snapshot_summary(&snap);
            entry.snapshot = snap;
            let (changed, edges) = sync_entry_links(entry);
            refs_changed = changed;
            Some(edges)
        } else {
            None
        };
        entry.revision = entry.session.revision();
        entry.hydration = DocHydrationState::Hydrated;
        let trashed = entry.meta.trashed;
        let rev = entry.revision;
        if let Some(edges) = snap_edges {
            self.update_link_graph(doc_id, edges, trashed, rev, refs_changed);
        }
        self.touch_meta();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use affine_store::{
        directory::DocMode,
        workspace_db::{PageIdSource, WorkspaceDb},
    };
    use blocksuite_playground_doc::{
        client_id_from_seed,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::doc_store::load_workspace;

    fn ref_op(target: &str) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(TextAttributes::from([(
                "reference".into(),
                Any::Object(Box::new(
                    [
                        ("type".into(), Any::String("LinkedPage".into())),
                        ("pageId".into(), Any::String(target.into())),
                    ]
                    .into_iter()
                    .collect(),
                )),
            )])),
        }
    }

    #[test]
    fn forward_and_backlinks_sync_across_edits_undo_trash_and_hydration() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let src_id = store.create_doc("Source", DocMode::Page, None, 10_000);
        let target_a = store.create_doc("Target A", DocMode::Page, None, 10_010);
        let target_b = store.create_doc("Target B", DocMode::Page, None, 10_020);
        let block_id = store
            .append_paragraph(&src_id, "See ", 10_030)
            .expect("append paragraph");

        let mut editor = PageDocSession::new(&src_id, client_id_from_seed(91)).expect("peer");
        let init = store
            .get_doc(&src_id)
            .expect("source")
            .session
            .encode_update_v1()
            .expect("encode");
        editor.apply_remote_update_v1(&init).expect("sync peer");
        let mut sv = editor.encode_state_vector_v1().expect("sv");

        // 1. Add inline `@target_a` reference.
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    ref_op(&target_a),
                ],
                11_000,
            )
            .expect("insert ref a");
        let delta = editor.encode_diff_v1(&sv).expect("diff a");
        sv = editor.encode_state_vector_v1().expect("sv a");
        assert!(store.apply_remote_doc_update(&src_id, &delta));

        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(
            store.link_graph.outbound_edges(&src_id).len(),
            1,
            "link_graph must track newly inserted ref"
        );

        // 2. Replace `@target_a` with `@target_b` (with separate undo step).
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    TextDeltaOp::Delete { delete: 1 },
                    ref_op(&target_b),
                ],
                12_000,
            )
            .expect("replace ref b");
        let delta = editor.encode_diff_v1(&sv).expect("diff b");
        sv = editor.encode_state_vector_v1().expect("sv b");
        assert!(store.apply_remote_doc_update(&src_id, &delta));

        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_b.clone()]
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(
            store
                .backlinks_for(&target_b)
                .iter()
                .any(|m| m.id == src_id)
        );

        // 3. Undo back to `@target_a`, then undo again to remove all refs.
        editor.undo().expect("undo b->a");
        let delta = editor.encode_diff_v1(&sv).expect("undo diff 1");
        sv = editor.encode_state_vector_v1().expect("sv undo 1");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(
            !store
                .backlinks_for(&target_b)
                .iter()
                .any(|m| m.id == src_id)
        );

        editor.undo().expect("undo a->none");
        let delta = editor.encode_diff_v1(&sv).expect("undo diff 2");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert!(
            store
                .get_doc(&src_id)
                .expect("src")
                .meta
                .outgoing_refs
                .is_empty()
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(store.link_graph.outbound_edges(&src_id).is_empty());

        // 4. Re-add ref and test trash / restore edge detachment.
        let sv = editor.encode_state_vector_v1().expect("sv readd");
        editor
            .apply_text_delta(
                &block_id,
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    ref_op(&target_a),
                ],
                13_000,
            )
            .expect("readd ref");
        let delta = editor.encode_diff_v1(&sv).expect("diff readd");
        assert!(store.apply_remote_doc_update(&src_id, &delta));
        assert!(store.trash_doc(&src_id, 13_100));
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert!(store.link_graph.outbound_edges(&src_id).is_empty());
        assert!(store.restore_doc(&src_id, 13_200));
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);

        // 5. Cold load + lazy hydrate_doc immediately populates outgoing_refs and backlinks.
        let bytes = store
            .get_doc(&src_id)
            .expect("src")
            .session
            .encode_update_v1()
            .expect("encode src");
        let mut db = WorkspaceDb::new("ws-cold", "u", client_id_from_seed(92));
        db.initialize_meta().expect("init");
        db.create_page(PageIdSource::Explicit(&src_id), "Source", 100)
            .expect("p1");
        db.create_page(PageIdSource::Explicit(&target_a), "Target A", 101)
            .expect("p2");
        let loaded = load_workspace(db, client_id_from_seed(93)).expect("load");
        store.directory = loaded.directory;
        store.docs = loaded.docs;
        store.reindex_all();
        assert!(
            store
                .get_doc(&src_id)
                .expect("cold src")
                .meta
                .outgoing_refs
                .is_empty()
        );
        assert!(
            !store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.hydrate_doc(&src_id, Some(bytes)), Ok(true));
        assert_eq!(
            store
                .get_doc(&src_id)
                .expect("hydrated src")
                .meta
                .outgoing_refs,
            vec![target_a.clone()]
        );
        assert!(
            store
                .backlinks_for(&target_a)
                .iter()
                .any(|m| m.id == src_id)
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn ensure_doc_hydrated_hydrates_trashed_sqlite_doc_without_leaking_backlinks() {
        use affine_store::sqlite::SqliteDocStorage;

        let dir = std::env::temp_dir().join(format!(
            "affine-desktop-trashed-hydrate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("trashed.affine");

        let mut ws_db = WorkspaceDb::new("ws-trash-hyd", "u", client_id_from_seed(77));
        ws_db.initialize_meta().expect("init");
        ws_db
            .create_page(PageIdSource::Explicit("doc-live"), "Live Doc", 100)
            .expect("live page");
        ws_db
            .create_page(PageIdSource::Explicit("doc-trashed"), "Trashed Doc", 101)
            .expect("trashed page");
        ws_db.trash_page("doc-trashed", 102).expect("trash");

        let mut trashed_doc =
            PageDocSession::new("doc-trashed", client_id_from_seed(78)).expect("session");
        trashed_doc
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Trashed Doc".into(),
                },
                None,
                None,
                1,
            )
            .expect("root");
        trashed_doc
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .expect("note");
        trashed_doc
            .add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Archived trashed content".into(),
                },
                Some("note"),
                None,
                3,
            )
            .expect("p1");
        trashed_doc
            .apply_text_delta(
                "p1",
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: 24,
                        format: None,
                    },
                    ref_op("doc-live"),
                ],
                4,
            )
            .expect("ref");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let storage = SqliteDocStorage::new(db_path.to_string_lossy().into_owned());
            storage.connect().await.expect("connect");
            storage.set_space_id("ws-trash-hyd").await.expect("space");
            storage
                .push_update(
                    "ws-trash-hyd",
                    ws_db.root().encode_update_v1().expect("root"),
                    100,
                )
                .await
                .expect("push root");
            storage
                .push_update(
                    "doc-trashed",
                    trashed_doc.encode_update_v1().expect("doc"),
                    102,
                )
                .await
                .expect("push trashed");
            storage.checkpoint().await.expect("checkpoint");
            storage.close().await;
        });

        let (mut store, _) = DesktopDocStore::open_sqlite_file(&db_path).expect("open sqlite");
        let before = store.get_doc("doc-trashed").expect("trashed entry");
        assert!(before.meta.trashed);
        assert!(!before.is_hydrated());

        assert_eq!(store.ensure_doc_hydrated("doc-trashed"), Ok(true));
        let after = store.get_doc("doc-trashed").expect("hydrated trashed");
        assert!(after.is_hydrated());
        assert_eq!(after.meta.outgoing_refs, vec!["doc-live".to_string()]);
        let has_archived_text = after
            .snapshot
            .root
            .as_ref()
            .expect("root")
            .walk()
            .any(|node| matches!(&node.content, BlockContent::Paragraph { text, .. } if text.plain.contains("Archived trashed content")));
        assert!(has_archived_text);
        assert!(store.backlinks_for("doc-live").is_empty());
        let res = store
            .link_graph
            .backlinks("doc-live", &BTreeMap::new(), true, None);
        assert!(res.items.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_remote_doc_update_preserves_link_graph_when_snapshot_read_fails() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let src_id = store.create_doc("Source", DocMode::Page, None, 20_000);
        let target_id = store.create_doc("Target", DocMode::Page, None, 20_010);
        let block_id = store
            .append_paragraph(&src_id, "Ref ", 20_020)
            .expect("append");

        let mut peer = PageDocSession::new(&src_id, client_id_from_seed(95)).expect("peer");
        let init = store
            .get_doc(&src_id)
            .expect("src")
            .session
            .encode_update_v1()
            .expect("encode");
        peer.apply_remote_update_v1(&init).expect("sync");
        let sv = peer.encode_state_vector_v1().expect("sv");
        peer.apply_text_delta(
            &block_id,
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 4,
                    format: None,
                },
                ref_op(&target_id),
            ],
            20_030,
        )
        .expect("insert ref");
        let ref_delta = peer.encode_diff_v1(&sv).expect("diff");
        assert!(store.apply_remote_doc_update(&src_id, &ref_delta));
        let live_docs = BTreeMap::from([(src_id.clone(), 0)]);
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
        assert_eq!(
            store
                .link_graph
                .backlinks(&target_id, &live_docs, true, None)
                .items
                .len(),
            1
        );

        // Swap the inner DocSession so the `"blocks"` root has an incompatible CRDT kind
        // (`Text` instead of `Map`), causing `read_page_snapshot()` to return `Err` even
        // after `merge_into_replica` succeeds on a valid remote update.
        let mut extra_peer = y_octo::DocSession::<()>::with_config(
            y_octo::DocOptions::from_identity(client_id_from_seed(96), src_id.clone()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Custom,
            },
        );
        let peer_blocks = extra_peer
            .ensure_root("blocks", y_octo::YTypeKind::Text)
            .expect("peer text root");
        extra_peer
            .text_insert(&y_octo::TypeTarget::Identity(peer_blocks), 0, "corrupt")
            .expect("insert text");
        let extra_update = extra_peer.encode_update_v1().expect("extra update");

        let mut broken = y_octo::DocSession::with_config(
            y_octo::DocOptions::from_identity(client_id_from_seed(97), src_id.clone()),
            y_octo::SessionConfig {
                undo: y_octo::SessionUndoConfig::Custom,
            },
        );
        broken
            .ensure_root("blocks", y_octo::YTypeKind::Text)
            .expect("broken text root");
        *store
            .docs
            .get_mut(&src_id)
            .expect("src")
            .session
            .inner_mut() = broken;
        assert!(
            store
                .get_doc(&src_id)
                .expect("src")
                .session
                .read_page_snapshot()
                .is_err()
        );
        assert!(store.apply_remote_doc_update(&src_id, &extra_update));
        assert_eq!(
            store.get_doc(&src_id).expect("src").meta.outgoing_refs,
            vec![target_id.clone()]
        );
        assert_eq!(store.link_graph.outbound_edges(&src_id).len(), 1);
        assert_eq!(
            store
                .link_graph
                .backlinks(&target_id, &live_docs, true, None)
                .items
                .len(),
            1
        );
    }
}
