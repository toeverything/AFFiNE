//! Outline projection, backlinks, and link graph indexing for [`DesktopDocStore`].

use std::rc::Rc;

use affine_client::LinkGraph;
use affine_store::directory::{CreateDocId, CreateDocRequest, DocId};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    refs::{DocRefEdge, OutboundRefKind, extract_outbound_doc_refs},
    schema::ParagraphType,
    session::PageDocSession,
    try_random_client_id,
};

use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, LiveDocEntry, OutlineHeading,
    adopt_client_if_required, populate_note_and_surface_ids,
};

pub(crate) fn sync_entry_links(entry: &mut LiveDocEntry) -> (bool, Vec<DocRefEdge>) {
    let edges = extract_outbound_doc_refs(entry.snapshot());
    let mut next_refs = Vec::with_capacity(edges.len());
    for edge in &edges {
        if !next_refs
            .iter()
            .any(|existing| existing == &edge.target_doc_id)
        {
            next_refs.push(edge.target_doc_id.clone());
        }
    }
    let changed = entry.meta.outgoing_refs != next_refs;
    entry.meta.outgoing_refs = next_refs;
    (changed, edges)
}

fn doc_edges(entry: &LiveDocEntry) -> Vec<DocRefEdge> {
    let extracted = extract_outbound_doc_refs(entry.snapshot());
    if !extracted.is_empty() {
        return extracted;
    }
    entry
        .meta
        .outgoing_refs
        .iter()
        .map(|target| DocRefEdge {
            source_doc_id: entry.meta.id.clone(),
            target_doc_id: target.clone(),
            source_block_id: entry.note_id.clone(),
            kind: OutboundRefKind::InlineMention,
        })
        .collect()
}

impl DesktopDocStore {
    /// Add a `LinkedPage` reference to `child` in a new paragraph at the end of the note of
    /// `parent`, like `0.27.5` `DocsService.addLinkedDoc`. Returns whether `parent` changed.
    pub(crate) fn link_child_doc(&mut self, parent: &str, child: &str, now_ms: i64) -> bool {
        if parent == child
            || self.is_readonly_sqlite()
            || !self.get_doc(child).is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(parent).unwrap_or(false)
        {
            return false;
        }
        let Some(entry) = self.get_doc(parent).filter(|entry| !entry.meta.trashed) else {
            return false;
        };
        let note = entry.note_id.clone();
        if note.is_empty() || entry.meta.outgoing_refs.iter().any(|id| id == child) {
            return false;
        }
        let Ok(rand_id) = try_random_client_id() else {
            return false;
        };
        self.ensure_local_session_doc_loaded(parent);
        let Some(entry) = self.docs.get_mut(parent) else {
            return false;
        };
        let Ok(session) = entry.ensure_session() else {
            return false;
        };
        adopt_client_if_required(session);
        let now = now_ms.max(0) as u64;
        let block = format!("p-{rand_id:x}");
        let Ok(Some(update)) =
            affine_client::links::append_linked_doc(session, &note, child, &block, now)
        else {
            return false;
        };
        let revision = session.revision();
        let links = if let Ok(snapshot) = session.read_page_snapshot_arc() {
            populate_note_and_surface_ids(entry, &snapshot);
            entry.set_snapshot(snapshot);
            Some(sync_entry_links(entry))
        } else {
            None
        };
        entry.revision = revision;
        let trashed = entry.meta.trashed;
        if let Some((changed, edges)) = links {
            self.update_link_graph(parent, edges, trashed, revision, changed);
        }
        self.touch_meta();
        self.enqueue_doc_update(parent, update);
        true
    }

    /// Extract H1-H6 outline headings from a live document snapshot.
    pub fn outline_headings(&self, doc_id: &str) -> Vec<OutlineHeading> {
        let Some(root) = self
            .docs
            .get(doc_id)
            .and_then(|e| e.snapshot().root.as_ref())
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for node in root.walk() {
            if let Some((block_id, level, text)) = heading_from_node(node) {
                out.push(OutlineHeading {
                    block_id: block_id.to_owned(),
                    level,
                    text: text.to_owned(),
                });
            }
        }
        out
    }

    /// Refresh a cached heading projection when `(workspace, doc_id, revision)` changes,
    /// keeping the shared slice intact when an edit left all headings identical.
    pub(crate) fn sync_outline_headings(
        &self,
        doc_id: &str,
        cached_workspace: &mut String,
        cached_doc: &mut String,
        cached_rev: &mut Option<(u64, u64)>,
        headings: &mut Rc<[OutlineHeading]>,
    ) -> bool {
        let workspace = &self.active_workspace().id;
        let Some(entry) = self.docs.get(doc_id) else {
            let changed = !headings.is_empty();
            cached_workspace.clear();
            cached_doc.clear();
            *cached_rev = None;
            if changed {
                *headings = Rc::from([]);
            }
            return changed;
        };
        let key = self.docs.projection_key(doc_id, entry);
        if cached_workspace == workspace && cached_doc == doc_id && *cached_rev == Some(key) {
            return false;
        }
        if cached_workspace != workspace {
            *cached_workspace = workspace.clone();
        }
        if cached_doc != doc_id {
            *cached_doc = doc_id.to_owned();
        }
        *cached_rev = Some(key);

        let Some(root) = &entry.snapshot().root else {
            if headings.is_empty() {
                return false;
            }
            *headings = Rc::from([]);
            return true;
        };

        let mut matched = 0usize;
        let mut rebuilt: Option<Vec<OutlineHeading>> = None;
        for node in root.walk() {
            let Some((block_id, level, text)) = heading_from_node(node) else {
                continue;
            };
            if let Some(out) = &mut rebuilt {
                out.push(OutlineHeading {
                    block_id: block_id.to_owned(),
                    level,
                    text: text.to_owned(),
                });
                continue;
            }
            if let Some(existing) = headings.get(matched)
                && existing.block_id == block_id
                && existing.level == level
                && existing.text == text
            {
                matched += 1;
                continue;
            }
            let mut out = headings[..matched].to_vec();
            out.push(OutlineHeading {
                block_id: block_id.to_owned(),
                level,
                text: text.to_owned(),
            });
            rebuilt = Some(out);
        }

        if let Some(out) = rebuilt {
            *headings = out.into();
            return true;
        }
        if matched != headings.len() {
            *headings = Rc::from(&headings[..matched]);
            return true;
        }
        false
    }

    /// Return backlinks pointing to `doc_id` sorted by ascending source document ID.
    pub fn backlinks_for(&self, doc_id: &str) -> Vec<&DesktopDocMeta> {
        let edges = self.link_graph.inbound_edges(doc_id);
        if edges.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<&DesktopDocMeta> = Vec::with_capacity(edges.len());
        for edge in edges {
            if edge.source_doc_id == doc_id {
                continue;
            }
            if let Some(entry) = self.docs.get(&edge.source_doc_id)
                && !entry.meta.trashed
            {
                out.push(&entry.meta);
            }
        }
        if out.len() > 1 {
            affine_client::sort_slice_by(&mut out, |a, b| a.id.cmp(&b.id));
            out.dedup_by(|a, b| a.id == b.id);
        }
        out
    }

    pub(crate) fn update_link_graph(
        &mut self,
        doc_id: &str,
        edges: Vec<DocRefEdge>,
        trashed: bool,
        rev: u64,
        count_update: bool,
    ) {
        if trashed {
            self.link_graph.mark_trashed(doc_id);
        } else {
            self.link_graph.replace_edges(doc_id, edges, rev);
        }
        if count_update {
            self.derived.count_link_update();
        }
    }

    /// Replace the outbound link edges of one document.
    pub(crate) fn index_doc_links(&mut self, doc_id: &str) {
        match self.docs.get(doc_id) {
            Some(entry) if entry.meta.trashed => self.link_graph.mark_trashed(doc_id),
            Some(entry) => self
                .link_graph
                .replace_edges(doc_id, doc_edges(entry), entry.revision),
            None => self.link_graph.remove_doc(doc_id),
        }
        self.derived.count_link_update();
    }

    /// Index every document link and resolve the folder forest after a bulk load.
    pub(crate) fn reindex_all(&mut self) {
        self.load_navigation();
        self.sync_active_workspace_name_from_root();
        self.link_graph = LinkGraph::default();
        for entry in self.docs.values() {
            if entry.meta.trashed || (!entry.is_loaded() && entry.meta.outgoing_refs.is_empty()) {
                continue;
            }
            self.link_graph
                .replace_edges(&entry.meta.id, doc_edges(entry), entry.revision);
            self.derived.count_link_update();
        }
        self.folders_changed();
    }

    pub(crate) fn register_seeded(
        &mut self,
        mut meta: DesktopDocMeta,
        session: PageDocSession,
        note_id: String,
        surface_id: String,
    ) {
        let Ok(doc_id) = DocId::new(meta.id.clone()) else {
            return;
        };
        let Ok(snapshot) = session.read_page_snapshot_arc() else {
            return;
        };
        let already_mirrored = self
            .directory
            .db()
            .root()
            .get_page(&meta.id)
            .ok()
            .flatten()
            .is_some();
        if !already_mirrored {
            let _ = self.directory.create_live_doc(CreateDocRequest {
                id: CreateDocId::explicit(doc_id.clone()),
                title: meta.title.clone(),
                mode: meta.default_mode,
                now_ms: meta.updated_at_ms,
            });
            if let Some(updated_ms) = meta.updated_date_ms
                && self
                    .directory
                    .db()
                    .root()
                    .get_page(&meta.id)
                    .ok()
                    .flatten()
                    .is_some_and(|page| page.updated_date_ms.is_none())
            {
                let _ = self
                    .directory
                    .db_mut()
                    .edit_page_meta(&meta.id, None, Some(updated_ms));
            }
            if meta.trashed {
                let _ = self.directory.trash_doc(&doc_id, meta.updated_at_ms);
            }
        }
        meta.updated_date_ms = self
            .directory
            .db()
            .root()
            .get_page(&meta.id)
            .ok()
            .flatten()
            .and_then(|page| page.updated_date_ms);
        let revision = session.revision();
        let doc_id_str = meta.id.clone();
        let mut entry = LiveDocEntry::loaded(meta, session, snapshot, DocHydrationState::Hydrated);
        entry.note_id = note_id;
        entry.surface_id = surface_id;
        entry.revision = revision;
        if entry.meta.outgoing_refs.is_empty() {
            let _ = sync_entry_links(&mut entry);
        }
        self.docs.insert(doc_id_str.clone(), entry);
        self.index_doc_links(&doc_id_str);
        self.touch_meta();
    }
}

fn heading_from_node(node: &BlockNode) -> Option<(&str, u8, &str)> {
    let BlockContent::Paragraph { kind, text, .. } = &node.content else {
        return None;
    };
    let level = match kind {
        ParagraphType::H1 => 1,
        ParagraphType::H2 => 2,
        ParagraphType::H3 => 3,
        ParagraphType::H4 => 4,
        ParagraphType::H5 => 5,
        ParagraphType::H6 => 6,
        _ => return None,
    };
    Some((node.id.as_str(), level, text.plain.as_str()))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::{client_id_from_seed, schema::BlockSpec};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::doc_store::{
        load::record_deferred_session_docs, merge_pending_updates,
        mutations::tests::bind_test_writer,
    };

    #[test]
    fn only_a_new_showcase_journal_takes_the_seed_time() {
        use affine_store::{directory::WorkspaceDirectory, workspace_db::WorkspaceDb};

        let id = "doc-journal-today";
        let now = 1_800_000_000_000;
        for existing in [false, true] {
            let mut db = WorkspaceDb::new("space", "user", 1);
            db.initialize_meta().unwrap();
            let mut store = DesktopDocStore::showcase_shell(WorkspaceDirectory::new(db));
            if existing {
                store
                    .directory
                    .create_doc(CreateDocRequest {
                        id: CreateDocId::explicit(DocId::new(id).unwrap()),
                        title: String::new(),
                        mode: DocMode::Page,
                        now_ms: 10,
                    })
                    .unwrap();
            }
            for time in [now, now + 1] {
                store.seed_doc_journal("2026-12-09", time).unwrap();
                let page = store.directory.db().root().get_page(id).unwrap().unwrap();
                assert_eq!(page.updated_date_ms, (!existing).then_some(now));
                assert_eq!(page.create_date_ms, if existing { 10 } else { now });
            }
        }
    }

    fn reference_full_scan_backlinks<'a>(
        store: &'a DesktopDocStore,
        doc_id: &str,
    ) -> Vec<&'a DesktopDocMeta> {
        store
            .docs
            .values()
            .filter(|e| {
                !e.meta.trashed
                    && e.meta.id != doc_id
                    && e.meta.outgoing_refs.iter().any(|r| r == doc_id)
            })
            .map(|e| &e.meta)
            .collect()
    }

    fn add_mention_update(
        store: &mut DesktopDocStore,
        source_id: &str,
        block_id: &str,
        targets: &[&str],
        seed: u64,
        now_ms: u64,
    ) {
        let (note_id, init) = {
            let entry = store.get_doc(source_id).expect("source doc");
            (
                entry.note_id.clone(),
                entry
                    .try_session()
                    .unwrap()
                    .encode_update_v1()
                    .expect("encode"),
            )
        };
        let mut peer = PageDocSession::new(source_id, client_id_from_seed(seed)).expect("peer");
        peer.apply_remote_update_v1(&init).expect("apply init");
        let sv = peer.encode_state_vector_v1().expect("sv");
        peer.add_block(
            block_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(&note_id),
            None,
            now_ms,
        )
        .expect("add mention block");
        let ops: Vec<TextDeltaOp> = targets
            .iter()
            .map(|target| {
                let reference = Any::Object(Box::new(
                    [
                        ("type".into(), Any::String("LinkedPage".into())),
                        ("pageId".into(), Any::String((*target).to_owned())),
                    ]
                    .into_iter()
                    .collect(),
                ));
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([("reference".into(), reference)])),
                }
            })
            .collect();
        peer.apply_text_delta(block_id, "prop:text", &ops, now_ms + 1)
            .expect("apply mention delta");
        let diff = peer.encode_diff_v1(&sv).expect("diff");
        assert!(store.apply_remote_doc_update(source_id, &diff));
    }

    #[test]
    fn backlinks_for_matches_full_scan_across_self_loop_dedup_trash_restore_delete_and_edits() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let target = store.create_doc("Target", DocMode::Page, None, 1_000);
        let other = store.create_doc("Other", DocMode::Page, None, 1_001);
        let src_a = store.create_doc("Src A", DocMode::Page, None, 1_002);
        let src_b = store.create_doc("Src B", DocMode::Page, None, 1_003);

        let assert_equiv = |store: &DesktopDocStore| {
            for id in [&target, &other, &src_a, &src_b] {
                let actual: Vec<&str> = store
                    .backlinks_for(id)
                    .into_iter()
                    .map(|m| m.id.as_str())
                    .collect();
                let expected: Vec<&str> = reference_full_scan_backlinks(store, id)
                    .into_iter()
                    .map(|m| m.id.as_str())
                    .collect();
                assert_eq!(actual, expected, "backlinks mismatch for {id}");
            }
        };

        // Self-loop on target must never appear in backlinks_for(target).
        add_mention_update(&mut store, &target, "p-self", &[&target], 11, 1_100);
        assert!(store.backlinks_for(&target).is_empty());
        assert_equiv(&store);

        // Multiple references from same source (src_b) and another source (src_a) deduplicate and sort.
        add_mention_update(
            &mut store,
            &src_b,
            "p-b1",
            &[&target, &target, &other],
            12,
            1_200,
        );
        add_mention_update(&mut store, &src_b, "p-b2", &[&target], 13, 1_210);
        add_mention_update(&mut store, &src_a, "p-a1", &[&target], 14, 1_220);
        assert_eq!(store.backlinks_for(&target).len(), 2);
        assert_equiv(&store);

        // Trash src_a -> immediately excluded; restore src_a at same revision -> re-indexed!
        let rev_before_trash = store.get_doc(&src_a).expect("src_a").revision;
        assert!(store.trash_doc(&src_a, 1_300));
        assert_eq!(store.backlinks_for(&target).len(), 1);
        assert_equiv(&store);

        assert!(store.restore_doc(&src_a, 1_310));
        assert_eq!(
            store.get_doc(&src_a).expect("src_a").revision,
            rev_before_trash
        );
        assert_eq!(store.backlinks_for(&target).len(), 2);
        assert_equiv(&store);

        // Permanently delete src_a -> removed from backlinks.
        assert!(store.trash_doc(&src_a, 1_320));
        assert!(store.permanently_delete_doc(&src_a));
        assert_eq!(store.backlinks_for(&target).len(), 1);
        assert_equiv(&store);

        // Clear outbound refs on src_b by deleting its mention blocks via remote update.
        let (note_id_b, init_b, blocks_to_delete) = {
            let entry = store.get_doc(&src_b).expect("src_b");
            (
                entry.note_id.clone(),
                entry
                    .try_session()
                    .unwrap()
                    .encode_update_v1()
                    .expect("encode b"),
                vec!["p-b1".to_owned(), "p-b2".to_owned()],
            )
        };
        let mut peer_b = PageDocSession::new(&src_b, client_id_from_seed(15)).expect("peer b");
        peer_b.apply_remote_update_v1(&init_b).expect("apply b");
        let sv_b = peer_b.encode_state_vector_v1().expect("sv b");
        for block_id in blocks_to_delete {
            peer_b
                .delete_block_subtree(&note_id_b, &block_id, 1_400)
                .expect("delete block");
        }
        let diff_b = peer_b.encode_diff_v1(&sv_b).expect("diff b");
        assert!(store.apply_remote_doc_update(&src_b, &diff_b));
        assert!(store.backlinks_for(&target).is_empty());
        assert!(store.backlinks_for(&other).is_empty());
        assert_equiv(&store);
    }

    #[test]
    fn sync_outline_headings_hits_on_unchanged_rev_and_preserves_slice_on_body_edits() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let doc_id = store.create_doc("Outline Doc", DocMode::Page, None, 1_000);
        let note_id = store.get_doc(&doc_id).expect("doc").note_id.clone();

        let mut peer = PageDocSession::new(&doc_id, client_id_from_seed(55)).expect("peer");
        let init = store
            .get_doc(&doc_id)
            .expect("doc")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("encode");
        peer.apply_remote_update_v1(&init).expect("apply");
        let mut sv = peer.encode_state_vector_v1().expect("sv");

        peer.add_block(
            "h-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "First Section".into(),
            },
            Some(&note_id),
            None,
            1_010,
        )
        .expect("h1");
        peer.add_block(
            "body-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Initial paragraph".into(),
            },
            Some(&note_id),
            None,
            1_020,
        )
        .expect("body");
        let diff = peer.encode_diff_v1(&sv).expect("diff");
        sv = peer.encode_state_vector_v1().expect("sv");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));

        let mut cached_ws = String::new();
        let mut cached_doc = String::new();
        let mut cached_rev = None;
        let mut headings: Rc<[OutlineHeading]> = Rc::from([]);

        // Cold fill.
        assert!(store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0].text, "First Section");
        let ptr_cold = Rc::clone(&headings);

        // Same revision (scroll/hover): cache hit, zero recompute.
        assert!(!store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(Rc::ptr_eq(&headings, &ptr_cold));

        // Pure body edit (revision bumps, headings unchanged): projection stays identical with zero reallocation.
        peer.apply_text_delta(
            "body-1",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 17,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(" edited".into()),
                    format: None,
                },
            ],
            1_030,
        )
        .expect("edit body");
        let diff = peer.encode_diff_v1(&sv).expect("diff body");
        sv = peer.encode_state_vector_v1().expect("sv body");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));
        assert!(!store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(Rc::ptr_eq(&headings, &ptr_cold));

        // Heading edit: immediately invalidates and updates projection.
        peer.add_block(
            "h-2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Second Section".into(),
            },
            Some(&note_id),
            None,
            1_040,
        )
        .expect("h2");
        let diff = peer.encode_diff_v1(&sv).expect("diff h2");
        assert!(store.apply_remote_doc_update(&doc_id, &diff));
        assert!(store.sync_outline_headings(
            &doc_id,
            &mut cached_ws,
            &mut cached_doc,
            &mut cached_rev,
            &mut headings,
        ));
        assert!(!Rc::ptr_eq(&headings, &ptr_cold));
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[1].block_id, "h-2");
        assert_eq!(headings[1].level, 2);
        assert_eq!(headings[1].text, "Second Section");
    }

    #[test]
    fn link_registers_deferred_parent_and_preserves_undo_and_metadata() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let parent = store.create_doc("Parent", DocMode::Page, None, 20);
        let child = store.create_doc("Child", DocMode::Page, None, 21);
        let original = store
            .append_paragraph(&parent, "Parent baseline", 22)
            .unwrap();

        // A hydrated local replica has the baseline but no local undo entries.
        let entry = store.docs.get_mut(&parent).unwrap();
        let state = entry.try_session_mut().unwrap().encode_update_v1().unwrap();
        let mut replica = PageDocSession::new(&parent, client_id_from_seed(79)).unwrap();
        replica.apply_remote_update_v1(&state).unwrap();
        entry.replace_session(replica);
        entry.revision = entry.try_session_mut().unwrap().revision();
        let revision = entry.revision;
        let summary = entry.meta.summary.clone();
        let updated_at = entry.meta.updated_at_ms;
        store.link_graph.remove_doc(&parent);
        store.index_doc_links(&parent);

        let (session, pending) = bind_test_writer(&mut store);
        {
            let guard = session.lock().unwrap();
            assert!(!guard.is_doc_loaded(&parent));
            record_deferred_session_docs(
                guard.client_id(),
                &guard.directory().shared_directory(),
                [(parent.clone(), revision)].into(),
            );
        }

        assert!(store.link_child_doc(&parent, &child, 23));
        assert!(!store.link_child_doc(&parent, &child, 24));
        let entry = store.get_doc(&parent).unwrap();
        assert!(!entry.try_session().unwrap().can_undo());
        assert_eq!(entry.meta.updated_at_ms, updated_at);
        assert_eq!(entry.meta.summary, summary);
        assert_eq!(entry.meta.outgoing_refs, std::slice::from_ref(&child));
        assert!(
            store
                .backlinks_for(&child)
                .iter()
                .any(|entry| entry.id == parent)
        );
        let mut guard = session.lock().unwrap();
        assert!(guard.is_doc_loaded(&parent));
        assert_eq!(guard.doc_update_v1(&parent).unwrap(), state);
        assert_eq!(pending.lock().unwrap().len(), 1);
        merge_pending_updates(&pending, &mut guard, 25).unwrap();
        let mut saved = PageDocSession::new(&parent, client_id_from_seed(80)).unwrap();
        saved
            .apply_remote_update_v1(&guard.doc_update_v1(&parent).unwrap())
            .unwrap();
        let snapshot = saved.read_page_snapshot().unwrap();
        assert!(snapshot.block(&original).is_some());
        assert_eq!(&snapshot, entry.snapshot().as_ref());
    }

    #[test]
    fn reindex_all_clears_stale_edges_skips_unhydrated_empty_and_keeps_hydrated_text_fast_path() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let hydrated = store.create_doc("Hydrated Empty", DocMode::Page, None, 100);
        let _excerpt = store.append_paragraph(&hydrated, "Excerpt", 101).unwrap();
        let body = store.append_paragraph(&hydrated, "Body", 102).unwrap();
        let trashed = store.create_doc("Trashed Doc", DocMode::Page, None, 103);
        assert!(store.trash_doc(&trashed, 104));

        let unhydrated_empty_id = "unhydrated-empty".to_owned();
        let unhydrated_refs_id = "unhydrated-refs".to_owned();
        let empty_meta = DesktopDocMeta {
            id: unhydrated_empty_id.clone(),
            title: "Empty".to_owned(),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms: 100,
            outgoing_refs: Vec::new(),
        };
        store.docs.insert(
            unhydrated_empty_id.clone(),
            LiveDocEntry::unloaded(empty_meta, client_id_from_seed(91)),
        );
        let refs_meta = DesktopDocMeta {
            id: unhydrated_refs_id.clone(),
            title: "With Ref".to_owned(),
            summary: String::new(),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_date_ms: None,
            updated_at_ms: 100,
            outgoing_refs: vec![hydrated.clone()],
        };
        store.docs.insert(
            unhydrated_refs_id.clone(),
            LiveDocEntry::unloaded(refs_meta, client_id_from_seed(92)),
        );

        let stale_edge = |source: &str| {
            vec![DocRefEdge {
                source_doc_id: source.to_owned(),
                target_doc_id: hydrated.clone(),
                source_block_id: "b-stale".to_owned(),
                kind: OutboundRefKind::InlineMention,
            }]
        };
        store
            .link_graph
            .replace_edges("ghost-doc", stale_edge("ghost-doc"), 77);
        store
            .link_graph
            .replace_edges(&trashed, stale_edge(&trashed), 88);
        store
            .link_graph
            .replace_edges(&unhydrated_empty_id, stale_edge(&unhydrated_empty_id), 99);

        let expected_indexed = store
            .docs
            .values()
            .filter(|entry| {
                !entry.meta.trashed && (entry.is_loaded() || !entry.meta.outgoing_refs.is_empty())
            })
            .count() as u64;
        let updates_before = store.derived_work().link_index_updates;
        store.reindex_all();
        assert_eq!(
            store.derived_work().link_index_updates - updates_before,
            expected_indexed,
            "reindex_all must count one link_update per indexed document"
        );

        assert!(store.link_graph.outbound_edges("ghost-doc").is_empty());
        assert_eq!(store.link_graph.indexed_clock("ghost-doc"), None);
        assert!(store.link_graph.outbound_edges(&trashed).is_empty());
        assert_eq!(store.link_graph.indexed_clock(&trashed), None);
        assert!(
            store
                .link_graph
                .outbound_edges(&unhydrated_empty_id)
                .is_empty()
        );
        assert_eq!(store.link_graph.indexed_clock(&unhydrated_empty_id), None);
        assert_eq!(
            store.link_graph.outbound_edges(&unhydrated_refs_id).len(),
            1
        );
        assert_eq!(store.link_graph.indexed_clock(&unhydrated_refs_id), Some(0));

        let hydrated_rev = store.get_doc(&hydrated).unwrap().revision;
        assert_eq!(
            store.link_graph.indexed_clock(&hydrated),
            Some(hydrated_rev),
            "hydrated doc with empty edges must keep indexed_clock for merge.rs fast path"
        );

        let seed = store
            .get_doc(&hydrated)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let mut peer = PageDocSession::new(&hydrated, client_id_from_seed(93)).unwrap();
        peer.apply_remote_update_v1(&seed).unwrap();
        let sv = peer.encode_state_vector_v1().unwrap();
        peer.apply_text_delta(
            &body,
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: 4,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("!".into()),
                    format: None,
                },
            ],
            105,
        )
        .unwrap();
        let diff = peer.encode_diff_v1(&sv).unwrap();
        let impact = store.apply_mounted_doc_update(&hydrated, &diff, &|_, _| {});
        assert_eq!(impact, Some(crate::doc_store::DocEditImpact::Editor));
        assert_eq!(
            store.link_graph.indexed_clock(&hydrated),
            Some(store.get_doc(&hydrated).unwrap().revision)
        );

        // When every remaining document is unloaded with empty refs, reindex_all skips all of them
        // and records zero link updates.
        let to_remove: Vec<String> = store
            .docs
            .keys()
            .filter(|id| *id != &unhydrated_empty_id)
            .cloned()
            .collect();
        for id in to_remove {
            store.docs.remove(&id);
        }
        let skip_before = store.derived_work().link_index_updates;
        store.reindex_all();
        assert_eq!(
            store.derived_work().link_index_updates,
            skip_before,
            "all-skipped reindex_all must emit zero link updates"
        );
    }
}
