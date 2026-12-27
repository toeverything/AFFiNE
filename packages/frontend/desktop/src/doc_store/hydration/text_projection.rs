use std::sync::Arc;

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::ParagraphType,
    session::RemoteApplyResult,
};
use y_octo::{PathSegment::Key, TextDeltaOp, TextInsert};

use super::{EMPTY_SNAPSHOT, LiveDocEntry};

pub(super) fn text_edit_block(result: &RemoteApplyResult) -> Option<&str> {
    let [commit] = result.commits.as_slice() else {
        return None;
    };
    if !result.outbound_updates.is_empty()
        || !commit.subdocs_added.is_empty()
        || !commit.subdocs_removed.is_empty()
    {
        return None;
    }
    let [changed] = commit.changed.as_slice() else {
        return None;
    };
    let path = changed.path.as_ref().filter(|path| path.root == "blocks")?;
    match path.segments.as_slice() {
        [Key(id), Key(key)] if key == "prop:text" && changed.keys.is_empty() => Some(id),
        _ => None,
    }
}

pub(super) fn plain_text_block(block: &BlockNode) -> bool {
    let BlockContent::Paragraph {
        kind: ParagraphType::Text,
        text,
        ..
    } = &block.content
    else {
        return false;
    };
    block.flavour == "affine:paragraph"
        && block.children.is_empty()
        && text.delta.iter().all(|op| match op {
            TextDeltaOp::Insert {
                insert: TextInsert::Text(_),
                format,
            } => format.as_ref().is_none_or(|attrs| {
                !attrs.contains_key("reference") && !attrs.contains_key("link")
            }),
            _ => false,
        })
}

pub(super) fn note_excerpt_may_change(snapshot: &PageSnapshot, id: &str) -> bool {
    snapshot
        .root
        .iter()
        .flat_map(|root| &root.children)
        .any(|note| {
            if !matches!(note.content, BlockContent::Note { .. }) {
                return false;
            }
            for child in &note.children {
                if child.id == id {
                    return true;
                }
                if plain_text_block(child)
                    && let BlockContent::Paragraph { text, .. } = &child.content
                    && !text.plain.trim().is_empty()
                {
                    break;
                }
            }
            false
        })
}

pub(super) fn release_for_text_edit(entry: &mut LiveDocEntry, release: &dyn Fn(u64, u64)) -> bool {
    // Refresh the dirty leaf while the old snapshot is still available on a read error.
    // The next read assembles the validated leaves without any further CRDT reads.
    let Some(session) = entry.try_session() else {
        return false;
    };
    if session.read_page_title().is_err() {
        return false;
    }
    release(entry.session_instance_id(), entry.revision);
    entry.set_snapshot(Arc::clone(&EMPTY_SNAPSHOT));
    true
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::{
        client_id_from_seed, schema::BlockSpec, session::PageDocSession,
    };
    use y_octo::{Any, SessionValue, TextAttributes};

    use super::*;
    use crate::doc_store::{DesktopDocStore, load::hydrated_doc_entry};

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    fn mention(target: &str) -> TextDeltaOp {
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

    fn assert_projection(actual: &DesktopDocStore, full: &DesktopDocStore, id: &str) {
        let entry = actual.get_doc(id).unwrap();
        let baseline = full.get_doc(id).unwrap();
        assert_eq!(entry.snapshot(), baseline.snapshot());
        assert_eq!(
            entry.try_session().unwrap().read_page_snapshot().unwrap(),
            **entry.snapshot()
        );
        assert_eq!(entry.meta.title, baseline.meta.title);
        assert_eq!(entry.meta.summary, baseline.meta.summary);
        assert_eq!(entry.meta.outgoing_refs, baseline.meta.outgoing_refs);
        assert_eq!(entry.note_id, baseline.note_id);
        assert_eq!(entry.surface_id, baseline.surface_id);
        assert_eq!(actual.outline_headings(id), full.outline_headings(id));
        assert_eq!(
            actual.link_graph.outbound_edges(id),
            full.link_graph.outbound_edges(id)
        );
        assert_eq!(
            actual.link_graph.inbound_edges("doc-sync"),
            full.link_graph.inbound_edges("doc-sync")
        );
        assert_eq!(actual.link_graph.indexed_clock(id), Some(entry.revision));
        assert_eq!(full.link_graph.indexed_clock(id), Some(baseline.revision));
    }

    #[test]
    fn mounted_text_projection_matches_full_projection_across_local_remote_and_restored_edits() {
        let mut actual = DesktopDocStore::seed_showcase("2026-12-09");
        let id = actual.create_doc("Title", DocMode::Page, None, 1);
        let excerpt = actual.append_paragraph(&id, "Excerpt", 2).unwrap();
        let body = actual.append_paragraph(&id, "Body", 3).unwrap();
        let entry = actual.get_doc(&id).unwrap();
        let note = entry.note_id.clone();
        let root = entry.snapshot().root.as_ref().unwrap().id.clone();
        let seed = entry.encode_update_v1().unwrap();

        let mut full = DesktopDocStore::seed_showcase("2026-12-09");
        full.docs.insert(
            id.clone(),
            hydrated_doc_entry(entry.meta.clone(), client_id_from_seed(311), &seed).unwrap(),
        );
        full.index_doc_links(&id);
        let mut editor = PageDocSession::new(&id, client_id_from_seed(312)).unwrap();
        editor.apply_remote_update_v1(&seed).unwrap();

        let operations = [
            ("type", true),
            ("excerpt", false),
            ("clear title", false),
            ("insert mention", false),
            ("remove mention", false),
            ("heading", false),
            ("add", false),
            ("move", false),
            ("delete", false),
            ("undo", false),
            ("redo", false),
            ("remote", false),
            ("restore", false),
        ];
        for (index, (operation, incremental)) in operations.into_iter().enumerate() {
            let vector = editor.encode_state_vector_v1().unwrap();
            let pre_entry = actual.get_doc(&id).unwrap();
            let pre_key = actual.docs.projection_key(&id, pre_entry);
            let root_buffer = pre_entry.snapshot().root.as_ref().unwrap().id.as_ptr();
            let now = (index as u64 + 1) * 1_000;
            editor.stop_capturing().unwrap();
            match operation {
                "type" => {
                    editor.insert_text(&body, "prop:text", 0, "x", now).unwrap();
                }
                "excerpt" => {
                    editor
                        .insert_text(&excerpt, "prop:text", 0, "x", now)
                        .unwrap();
                }
                "clear title" => {
                    editor.set_block_title_text(&root, "", now).unwrap();
                }
                "insert mention" => {
                    editor
                        .apply_text_delta(&body, "prop:text", &[mention("doc-sync")], now)
                        .unwrap();
                }
                "remove mention" => {
                    editor.remove_text(&body, "prop:text", 0, 1, now).unwrap();
                }
                "heading" => {
                    editor
                        .set_block_prop(
                            &body,
                            "prop:type",
                            SessionValue::Any(Any::String("h1".into())),
                            now,
                        )
                        .unwrap();
                }
                "add" => {
                    editor
                        .add_block("new", paragraph("New"), Some(&note), None, now)
                        .unwrap();
                }
                "move" => {
                    editor.reparent_block("new", &note, &note, 0, now).unwrap();
                }
                "delete" => {
                    editor.delete_block_subtree(&note, "new", now).unwrap();
                }
                "undo" => {
                    editor.undo().unwrap().unwrap();
                }
                "redo" => {
                    editor.redo().unwrap().unwrap();
                }
                "remote" | "restore" => {
                    editor
                        .insert_text(&excerpt, "prop:text", 0, "z", now)
                        .unwrap();
                }
                _ => unreachable!(),
            }
            let diff = editor.encode_diff_v1(&vector).unwrap();
            if operation == "remote" {
                assert!(actual.apply_stored_doc_update(&id, &diff));
                assert!(full.apply_stored_doc_update(&id, &diff));
            } else if operation == "restore" {
                let state = editor.encode_update_v1().unwrap();
                assert!(actual.apply_restored_doc_state(&id, &state));
                assert!(full.apply_restored_doc_state(&id, &state));
            } else {
                assert!(
                    actual
                        .apply_mounted_doc_update(&id, &diff, &|_, _| {})
                        .is_some()
                );
                assert!(full.apply_remote_doc_update(&id, &diff));
            }
            let entry = actual.get_doc(&id).unwrap();
            assert_eq!(
                actual.docs.projection_key(&id, entry) == pre_key,
                incremental,
                "{operation}"
            );
            if incremental {
                assert_eq!(
                    entry.snapshot().root.as_ref().unwrap().id.as_ptr(),
                    root_buffer
                );
            }
            assert_projection(&actual, &full, &id);
            match operation {
                "clear title" => assert!(entry.meta.title.is_empty()),
                "insert mention" => assert_eq!(entry.meta.outgoing_refs, ["doc-sync"]),
                "remove mention" => assert!(entry.meta.outgoing_refs.is_empty()),
                "heading" => assert_eq!(actual.outline_headings(&id)[0].level, 1),
                _ => {}
            }
        }
    }

    #[test]
    fn mounted_text_update_preserves_the_snapshot_held_by_a_reader() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let doc = store.create_doc("Title", DocMode::Page, None, 1);
        store.append_paragraph(&doc, "Excerpt", 2).unwrap();
        let body = store.append_paragraph(&doc, "Body", 3).unwrap();
        let entry = store.get_doc(&doc).unwrap();
        let old = Arc::clone(entry.snapshot());
        let before = (*old).clone();
        let mut editor = PageDocSession::new(&doc, client_id_from_seed(313)).unwrap();
        editor
            .apply_remote_update_v1(&entry.encode_update_v1().unwrap())
            .unwrap();
        let vector = editor.encode_state_vector_v1().unwrap();
        editor.insert_text(&body, "prop:text", 0, "x", 4).unwrap();
        assert!(
            store
                .apply_mounted_doc_update(
                    &doc,
                    &editor.encode_diff_v1(&vector).unwrap(),
                    &|_, _| {}
                )
                .is_some()
        );
        let current = store.get_doc(&doc).unwrap().snapshot();
        assert_eq!(*old, before);
        assert!(!Arc::ptr_eq(&old, current));
        assert_eq!(**current, editor.read_page_snapshot().unwrap());
    }
}
