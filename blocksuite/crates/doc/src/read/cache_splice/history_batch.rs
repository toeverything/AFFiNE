//! Validate history steps for same-parent batch insert and batch delete splices.

use std::collections::BTreeSet;

use y_octo::{Any, PathSegment::Key, SessionCommit, SessionReadValue, TypePath, TypeTarget};

use crate::{
    read::{BlockContent, cache::SnapshotReadCache, cache_assemble::resolve_node_ref},
    session::{PageDocSession, SelectionSnapshot},
};

fn distinct_nonempty_ids<'a>(
    parent_id: &str,
    excluded_id: Option<&str>,
    ids: &'a [String],
) -> Option<BTreeSet<&'a str>> {
    let set: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    (!set.is_empty()
        && set.len() == ids.len()
        && excluded_id.is_none_or(|id| id != parent_id)
        && !set.contains("")
        && !set.contains(parent_id)
        && excluded_id.is_none_or(|id| !set.contains(id)))
    .then_some(set)
}

fn verify_batch_commit_paths(
    commit: &SessionCommit<SelectionSnapshot>,
    parent_id: &str,
    text_block_id: Option<&str>,
    batch_ids: &BTreeSet<&str>,
) -> bool {
    let mut touched_blocks = BTreeSet::new();
    let mut saw_children = false;
    let mut saw_text = false;
    for change in &commit.changed {
        let Some(path) = change.path.as_ref().filter(|p| p.root == "blocks") else {
            return false;
        };
        match path.segments.as_slice() {
            [] if !change.keys.is_empty() => {
                touched_blocks.extend(change.keys.iter().map(String::as_str));
            }
            [Key(id), Key(field)]
                if id == parent_id && field == "sys:children" && change.keys.is_empty() =>
            {
                saw_children = true;
            }
            [Key(id), Key(field)]
                if Some(id.as_str()) == text_block_id
                    && field == "prop:text"
                    && change.keys.is_empty() =>
            {
                saw_text = true;
            }
            // UndoManager can emit resurrected or removed child paths for blocks in this batch.
            [Key(id), ..] if batch_ids.contains(id.as_str()) => {}
            _ => return false,
        }
    }
    saw_children && touched_blocks == *batch_ids && (text_block_id.is_some() || !saw_text)
}

impl SnapshotReadCache {
    /// Validate a history step that removes `removed_ids` from `parent_id`, returning the
    /// splice slot (`edited_id`'s slot when `edited_id` is `Some` and `!edited_after`, else the
    /// first removed slot).
    pub(crate) fn matches_history_delete_range(
        &self,
        page: &PageDocSession,
        commit: &SessionCommit<SelectionSnapshot>,
        parent_id: &str,
        edited_id: Option<&str>,
        removed_ids: &[String],
        edited_after: bool,
    ) -> Option<usize> {
        if !self.is_clean_warm_for_topology_splice() || (edited_after && edited_id.is_none()) {
            return None;
        }
        let expected = distinct_nonempty_ids(parent_id, edited_id, removed_ids)?;
        if removed_ids
            .iter()
            .any(|id| self.page_block_ids.contains(id) || self.surface_ids.contains(id))
            || edited_id
                .is_some_and(|id| self.page_block_ids.contains(id) || self.surface_ids.contains(id))
            || !verify_batch_commit_paths(commit, parent_id, edited_id, &expected)
        {
            return None;
        }

        let parent_leaf = self.leaves.get(parent_id)?;
        let snap = self.assembled.as_deref()?;
        let parent_path = self.assembled_paths.get(parent_id)?;
        let parent_node = resolve_node_ref(snap, &parent_path)?;
        if parent_node.id != parent_id || matches!(parent_node.content, BlockContent::Database(_)) {
            return None;
        }
        let first_slot = self
            .assembled_paths
            .child_slot_of(&removed_ids[0], parent_id)?;
        let end_slot = first_slot.checked_add(removed_ids.len())?;
        if parent_leaf.children().get(first_slot..end_slot)? != removed_ids
            || !removed_ids.iter().all(|id| self.leaf_is_childless(id))
        {
            return None;
        }
        let patch_slot = match (edited_id, edited_after) {
            (Some(eid), false) => {
                let slot = first_slot.checked_sub(1)?;
                if parent_leaf.children().get(slot).map(String::as_str) != Some(eid)
                    || !self.leaf_is_childless(eid)
                {
                    return None;
                }
                slot
            }
            (Some(eid), true) => {
                if parent_leaf.children().get(end_slot).map(String::as_str) != Some(eid)
                    || !self.leaf_is_childless(eid)
                {
                    return None;
                }
                first_slot
            }
            (None, false) => first_slot,
            (None, true) => return None,
        };

        let new_len = parent_leaf
            .children()
            .len()
            .checked_sub(removed_ids.len())?;
        if new_len == 0 {
            return None;
        }
        for id in removed_ids {
            if page
                .inner()
                .get_map_value(page.blocks_target(), id)
                .ok()?
                .is_some()
            {
                return None;
            }
        }
        let parent_target = TypeTarget::Path(TypePath::root("blocks").key(parent_id));
        let Some(SessionReadValue::Array(arr_id)) = page
            .inner()
            .get_map_value(&parent_target, "sys:children")
            .ok()?
        else {
            return None;
        };
        let arr_target = TypeTarget::Identity(arr_id);
        let prev = first_slot
            .checked_sub(1)
            .and_then(|slot| parent_leaf.children().get(slot))
            .map(String::as_str);
        let next = parent_leaf.children().get(end_slot).map(String::as_str);
        let (check_start, seam): (usize, Vec<&str>) = match (prev, next) {
            (Some(p), Some(n)) => (first_slot - 1, vec![p, n]),
            (Some(p), None) => (first_slot - 1, vec![p]),
            (None, Some(n)) => (0, vec![n]),
            (None, None) => return None,
        };
        page.inner()
            .verify_array_str_slice(&arr_target, new_len as u64, check_start as u64, &seam)
            .ok()
            .filter(|&ok| ok)?;
        Some(patch_slot)
    }

    /// Validate a history step that inserts `inserted_ids` beside `anchor_id` in `parent_id`,
    /// returning the old slot of `anchor_id` before the insert.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn matches_history_insert_batch(
        &self,
        page: &PageDocSession,
        commit: &SessionCommit<SelectionSnapshot>,
        parent_id: &str,
        anchor_id: &str,
        inserted_ids: &[String],
        anchor_changed: bool,
        before: bool,
    ) -> Option<usize> {
        if !self.is_clean_warm_for_topology_splice() {
            return None;
        }
        let expected = distinct_nonempty_ids(parent_id, Some(anchor_id), inserted_ids)?;
        let text_block_id = anchor_changed.then_some(anchor_id);
        if !verify_batch_commit_paths(commit, parent_id, text_block_id, &expected) {
            return None;
        }
        let (old_children, anchor_slot) =
            self.history_splice_parent_context(parent_id, anchor_id)?;
        if inserted_ids.iter().any(|id| {
            self.leaves.contains_key(id)
                || self.assembled_paths.contains_key(id)
                || self.evicted_topology.contains_key(id)
                || self.page_block_ids.contains(id)
                || self.surface_ids.contains(id)
        }) {
            return None;
        }

        let new_len = old_children.len().checked_add(inserted_ids.len())?;
        for id in inserted_ids {
            let Some(SessionReadValue::Map(map_id)) =
                page.inner().get_map_value(page.blocks_target(), id).ok()?
            else {
                return None;
            };
            let map_target = TypeTarget::Identity(map_id);
            let Some(SessionReadValue::Any(Any::String(flavour))) = page
                .inner()
                .get_map_value(&map_target, "sys:flavour")
                .ok()?
            else {
                return None;
            };
            if matches!(flavour.as_str(), "affine:page" | "affine:surface") {
                return None;
            }
            if let Some(SessionReadValue::Array(child_arr)) = page
                .inner()
                .get_map_value(&map_target, "sys:children")
                .ok()?
                && page
                    .inner()
                    .read_array_at(&TypeTarget::Identity(child_arr), 0)
                    .ok()?
                    .is_some()
            {
                return None;
            }
        }

        let parent_target = TypeTarget::Path(TypePath::root("blocks").key(parent_id));
        let Some(SessionReadValue::Array(arr_id)) = page
            .inner()
            .get_map_value(&parent_target, "sys:children")
            .ok()?
        else {
            return None;
        };
        let mut slice = Vec::with_capacity(inserted_ids.len() + 1);
        if before {
            slice.extend(inserted_ids.iter().map(String::as_str));
            slice.push(anchor_id);
        } else {
            slice.push(anchor_id);
            slice.extend(inserted_ids.iter().map(String::as_str));
        }
        page.inner()
            .verify_array_str_slice(
                &TypeTarget::Identity(arr_id),
                new_len as u64,
                anchor_slot as u64,
                &slice,
            )
            .ok()
            .filter(|&ok| ok)?;
        Some(anchor_slot)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use y_octo::{Any, PathSegment::Key, SessionValue, TextDeltaOp, TextInsert};

    use crate::{
        DocResult,
        read::{
            DirectTopologyPatch, PageSnapshot,
            cache_splice::tests::{para, seed_multi_note_page, verify_snapshot_and_paths},
        },
        schema::{BlockSpec, ListType, ParagraphType},
        session::{LeafPaste, PageDocSession},
    };

    fn text_ops(s: &str) -> Vec<TextDeltaOp> {
        if s.is_empty() {
            return Vec::new();
        }
        vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format: None,
        }]
    }

    fn cold_parity(page: &PageDocSession, label: &str) -> DocResult<Arc<PageSnapshot>> {
        let hot = verify_snapshot_and_paths(page, label)?;
        let mut cold = PageDocSession::new(page.guid(), 91)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(*hot, cold.read_page_snapshot()?, "{label}");
        assert_eq!(page.export_doc_json()?, cold.export_doc_json()?, "{label}");
        Ok(hot)
    }

    fn seed_replica(count: usize, client: u64) -> DocResult<PageDocSession> {
        let seed = seed_multi_note_page(count)?;
        let mut page = PageDocSession::new(seed.guid(), client)?;
        page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
        Ok(page)
    }

    #[test]
    fn paste_50_history_splices_snapshot_four_way_with_v1_parity() -> DocResult {
        let mut page = seed_replica(80, 44)?;
        let mut compound = PageDocSession::new(page.guid(), 44)?;
        compound.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
        let before_json = page.export_doc_json()?;

        let leaves: Vec<(String, Vec<(String, SessionValue)>)> = (0..49)
            .map(|i| {
                (
                    format!("paste-{i:02}"),
                    vec![
                        (
                            "prop:type".into(),
                            SessionValue::Any(Any::String("text".into())),
                        ),
                        (
                            "prop:text".into(),
                            SessionValue::Text(text_ops(&format!("pasted line {i}"))),
                        ),
                    ],
                )
            })
            .collect();
        let paste = LeafPaste {
            block_id: "p20",
            parent_id: "note",
            slot: 21,
            from: 4,
            end: 4,
            head: text_ops("HEAD"),
            leaves: leaves
                .iter()
                .map(|(id, props)| (id.as_str(), "affine:paragraph", 1, props.as_slice()))
                .collect(),
        };
        assert!(page.paste_leaves_direct(&paste, 100)?.flatten().is_some());
        let compound_leaves: Vec<_> = leaves
            .iter()
            .map(|(id, props)| (id.clone(), "affine:paragraph", 1, props.clone()))
            .collect();
        compound.structural_edit(100, |p| {
            let delta = p.editable_text_delta("p20")?;
            let (_, tail) = crate::session::split_delta(&delta, 4)?;
            let tail_len = tail
                .iter()
                .map(|op| match op {
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(s),
                        ..
                    } => s.encode_utf16().count() as u64,
                    _ => 0,
                })
                .sum::<u64>();
            if tail_len > 0 {
                p.remove_text("p20", "prop:text", 4, tail_len, 100)?;
            }
            let mut head = vec![TextDeltaOp::Retain {
                retain: 4,
                format: None,
            }];
            head.extend(text_ops("HEAD"));
            p.apply_text_delta("p20", "prop:text", &head, 100)?;
            p.add_raw_blocks_at("note", 21, compound_leaves.clone(), 100)?;
            if !tail.is_empty() {
                let last_id = &leaves[48].0;
                let last_len = p
                    .read_editable_text(last_id)?
                    .0
                    .plain
                    .encode_utf16()
                    .count() as u64;
                let mut append = vec![TextDeltaOp::Retain {
                    retain: last_len,
                    format: None,
                }];
                append.extend(tail);
                p.apply_text_delta(last_id, "prop:text", &append, 100)?;
            }
            Ok(())
        })?;
        drop(cold_parity(&page, "after paste")?);
        let after_json = page.export_doc_json()?;
        assert_eq!(page.encode_update_v1()?, compound.encode_update_v1()?);
        assert_eq!(page.snapshot_cache_mut().insert_batch_splice_hits, 1);

        let mut del_hits = 0usize;
        let mut ins_hits = 1usize;
        for (step, redo) in [false, true, false, true].into_iter().enumerate() {
            let label = format!("paste_50 step={step} redo={redo}");
            let (c1, c2) = if redo {
                (page.redo()?.unwrap(), compound.redo()?.unwrap())
            } else {
                (page.undo()?.unwrap(), compound.undo()?.unwrap())
            };
            assert_eq!(c1.update, c2.update, "{label}");
            assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
            let patch = page.take_last_history_topology_patch();
            if redo {
                assert!(
                    matches!(
                        patch,
                        Some(DirectTopologyPatch::InsertBatch { slot: 20, .. })
                    ),
                    "{label}: {patch:?}"
                );
                ins_hits += 1;
            } else {
                assert!(
                    matches!(
                        patch,
                        Some(DirectTopologyPatch::DeleteRange {
                            slot: 20,
                            edited_id: Some(_),
                            ..
                        })
                    ),
                    "{label}: {patch:?}"
                );
                del_hits += 1;
            }
            assert!(page.has_clean_topology(), "{label}");
            let snap = cold_parity(&page, &label)?;
            assert_eq!(Arc::as_ptr(&snap), ptr, "{label}");
            drop(snap);
            assert_eq!(
                page.snapshot_cache_mut().delete_range_splice_hits,
                del_hits,
                "{label}"
            );
            assert_eq!(
                page.snapshot_cache_mut().insert_batch_splice_hits,
                ins_hits,
                "{label}"
            );
            assert_eq!(
                page.export_doc_json()?,
                if redo {
                    after_json.clone()
                } else {
                    before_json.clone()
                },
                "{label}"
            );
            assert_eq!(
                page.encode_update_v1()?,
                compound.encode_update_v1()?,
                "{label}"
            );
        }
        Ok(())
    }

    #[test]
    fn cross_block_delete_history_refreshes_page_title_before_snapshot() -> DocResult {
        let mut page = seed_multi_note_page(4)?;
        page.add_block(
            "a_page",
            BlockSpec::Page {
                title: "Hijack".into(),
            },
            Some("note"),
            Some(1),
            5,
        )?;
        let before = page.read_page_snapshot_arc()?.as_ref().clone();
        assert_eq!(page.read_page_title()?.as_deref(), Some("Hijack"));
        let before_json = page.export_doc_json()?;

        page.stop_capturing()?;
        assert!(
            page.delete_cross_block_range(("p0", 2), ("p1", 3), &["a_page".into()], &[], 100)?
                .is_some()
        );
        let deleted = page.read_page_snapshot_arc()?.as_ref().clone();
        assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
        let deleted_json = page.export_doc_json()?;

        for (redo, title, expected, json) in [
            (false, "Hijack", &before, &before_json),
            (true, "Title", &deleted, &deleted_json),
        ] {
            assert!(if redo { page.redo()? } else { page.undo()? }.is_some());
            let mut cold = PageDocSession::new(page.guid(), 91)?;
            cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
            let live_title = page.read_page_title()?;
            assert_eq!(live_title.as_deref(), Some(title));
            assert_eq!(live_title, cold.read_page_title()?);
            let snapshot = page.read_page_snapshot_arc()?;
            assert_eq!(&*snapshot, expected);
            assert_eq!(*snapshot, cold.read_page_snapshot()?);
            let live_json = page.export_doc_json()?;
            assert_eq!(&live_json, json);
            assert_eq!(live_json, cold.export_doc_json()?);
        }
        Ok(())
    }

    #[test]
    fn delete_50_and_slot0_mobile_delete_history_splice_four_way() -> DocResult {
        for mode in ["cross_block_edited", "selected_mid", "selected_slot0"] {
            let mut page = seed_replica(80, 44)?;
            let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
            let before_json = page.export_doc_json()?;

            match mode {
                "cross_block_edited" => {
                    let mid: Vec<String> = (11..59).map(|i| format!("p{i}")).collect();
                    page.delete_cross_block_range(("p10", 2), ("p59", 3), &mid, &[], 100)?
                        .unwrap();
                }
                "selected_mid" => {
                    let sel: Vec<(String, String)> =
                        (10..60).map(|i| ("note".into(), format!("p{i}"))).collect();
                    page.delete_selected_blocks(&sel, None, 100)?.unwrap();
                }
                "selected_slot0" => {
                    page.delete_selected_blocks(&[("note".into(), "p0".into())], None, 100)?
                        .unwrap();
                }
                _ => unreachable!(),
            }
            drop(cold_parity(&page, mode)?);
            let after_json = page.export_doc_json()?;
            assert_eq!(
                page.snapshot_cache_mut().delete_range_splice_hits,
                1,
                "{mode}"
            );

            let mut del_hits = 1usize;
            let mut ins_hits = 0usize;
            for (step, redo) in [false, true, false, true].into_iter().enumerate() {
                let label = format!("{mode} step={step} redo={redo}");
                let commit = if redo { page.redo()? } else { page.undo()? };
                assert!(commit.is_some(), "{label}");
                assert_eq!(page.read_page_title()?.as_deref(), Some("Title"));
                let patch = page.take_last_history_topology_patch();
                if redo {
                    assert!(
                        matches!(patch, Some(DirectTopologyPatch::DeleteRange { .. })),
                        "{label}: {patch:?}"
                    );
                    del_hits += 1;
                } else {
                    let expected_before = mode == "selected_slot0";
                    assert!(
                        matches!(
                            patch,
                            Some(DirectTopologyPatch::InsertBatch { before, .. })
                                if before == expected_before
                        ),
                        "{label}: {patch:?}"
                    );
                    ins_hits += 1;
                }
                assert!(page.has_clean_topology(), "{label}");
                let snap = cold_parity(&page, &label)?;
                assert_eq!(Arc::as_ptr(&snap), ptr, "{label}");
                drop(snap);
                assert_eq!(
                    page.snapshot_cache_mut().delete_range_splice_hits,
                    del_hits,
                    "{label}"
                );
                assert_eq!(
                    page.snapshot_cache_mut().insert_batch_splice_hits,
                    ins_hits,
                    "{label}"
                );
                assert_eq!(
                    page.export_doc_json()?,
                    if redo {
                        after_json.clone()
                    } else {
                        before_json.clone()
                    },
                    "{label}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn batch_history_splices_dividers_and_falls_back_on_drift_remote_and_unsafe_neighbors()
    -> DocResult {
        // 1. slash_divider (before=false, anchor_changed=true) and
        //    md_divider (before=true, anchor_changed=true) both splice four-way.
        let mut slash_page = seed_replica(10, 44)?;
        slash_page.insert_text("p3", "prop:text", 0, "/divider", 10)?;
        let slash_ptr = Arc::as_ptr(&slash_page.read_page_snapshot_arc()?);
        let slash_before = slash_page.export_doc_json()?;
        let slash_commit = slash_page.insert_divider_after(
            "p3",
            ("note", 3),
            Some((0, 8)),
            "div-slash",
            None,
            20,
        )?;
        assert!(slash_commit.is_some());
        drop(cold_parity(&slash_page, "slash_divider")?);
        let slash_after = slash_page.export_doc_json()?;
        for (step, redo) in [false, true, false, true].into_iter().enumerate() {
            let label = format!("slash_divider step={step} redo={redo}");
            assert!(
                if redo {
                    slash_page.redo()?
                } else {
                    slash_page.undo()?
                }
                .is_some()
            );
            assert!(
                slash_page.take_last_history_topology_patch().is_some(),
                "{label}"
            );
            let snap = cold_parity(&slash_page, &label)?;
            assert_eq!(Arc::as_ptr(&snap), slash_ptr, "{label}");
            assert_eq!(
                slash_page.export_doc_json()?,
                if redo {
                    slash_after.clone()
                } else {
                    slash_before.clone()
                },
                "{label}"
            );
        }

        // 1b. md_divider (before=true, anchor_changed=true) splices four-way at slot 0 and mid.
        for (target_id, slot) in [("p0", 0usize), ("p3", 3usize)] {
            let mut page = seed_replica(10, 44)?;
            page.insert_text(target_id, "prop:text", 0, "--- ", 10)?;
            let ptr = Arc::as_ptr(&page.read_page_snapshot_arc()?);
            let before_json = page.export_doc_json()?;
            let md_commit =
                page.insert_markdown_divider(target_id, "note", slot, 4, "div-md", 20)?;
            assert!(md_commit.is_some());
            drop(cold_parity(&page, &format!("md_divider slot={slot}"))?);
            let after_json = page.export_doc_json()?;
            let mut del_hits = 0usize;
            let mut ins_hits = 1usize;
            for (step, redo) in [false, true, false, true].into_iter().enumerate() {
                let label = format!("md_divider slot={slot} step={step} redo={redo}");
                assert!(if redo { page.redo()? } else { page.undo()? }.is_some());
                let patch = page.take_last_history_topology_patch();
                if redo {
                    assert!(
                        matches!(
                            patch,
                            Some(DirectTopologyPatch::InsertBatch {
                                slot: s,
                                before: true,
                                anchor_changed: true,
                                ..
                            }) if s == slot
                        ),
                        "{label}: {patch:?}"
                    );
                    ins_hits += 1;
                } else {
                    assert!(
                        matches!(
                            patch,
                            Some(DirectTopologyPatch::DeleteRange {
                                slot: s,
                                edited_id: Some(_),
                                edited_after: true,
                                ..
                            }) if s == slot
                        ),
                        "{label}: {patch:?}"
                    );
                    del_hits += 1;
                }
                let snap = cold_parity(&page, &label)?;
                assert_eq!(Arc::as_ptr(&snap), ptr, "{label}");
                drop(snap);
                assert_eq!(
                    page.snapshot_cache_mut().delete_range_splice_hits,
                    del_hits,
                    "{label}"
                );
                assert_eq!(
                    page.snapshot_cache_mut().insert_batch_splice_hits,
                    ins_hits,
                    "{label}"
                );
                assert_eq!(
                    page.export_doc_json()?,
                    if redo {
                        after_json.clone()
                    } else {
                        before_json.clone()
                    },
                    "{label}"
                );
            }
        }

        // 1c. edited_after == true fails closed when edited_id is affine:page / affine:surface,
        //     drifts from end_slot, is None, or the cache is not clean-warm.
        for (bad_case, bad_id, spec) in [
            (
                "hijack_page",
                "bad_page",
                BlockSpec::Page {
                    title: "Sub".into(),
                },
            ),
            ("hijack_surface", "bad_surface", BlockSpec::Surface),
        ] {
            let mut page = seed_replica(8, 44)?;
            page.add_block(bad_id, spec, Some("note"), Some(3), 5)?;
            page.set_block_prop(
                bad_id,
                "prop:text",
                SessionValue::Text(text_ops("--- ")),
                10,
            )?;
            page.stop_capturing()?;
            drop(page.read_page_snapshot_arc()?);
            let md_commit = page.insert_markdown_divider(bad_id, "note", 3, 4, "div-md", 20)?;
            assert!(md_commit.is_some(), "{bad_case}");
            drop(cold_parity(&page, bad_case)?);
            let del_before = page.snapshot_cache_mut().delete_range_splice_hits;
            assert!(page.undo()?.is_some(), "{bad_case}");
            assert!(
                page.take_last_history_topology_patch().is_none(),
                "{bad_case}"
            );
            drop(cold_parity(&page, &format!("{bad_case} undo"))?);
            assert_eq!(
                page.snapshot_cache_mut().delete_range_splice_hits,
                del_before,
                "{bad_case}"
            );
        }

        // Direct guard checks on matches_history_delete_range with a real md_divider undo commit
        // against a clean-warm pre-undo cache and post-undo CRDT state.
        let mut pre_page = seed_replica(8, 44)?;
        let mut post_page = seed_replica(8, 44)?;
        for page in [&mut pre_page, &mut post_page] {
            page.insert_text("p3", "prop:text", 0, "--- ", 10)?;
            page.stop_capturing()?;
            drop(page.read_page_snapshot_arc()?);
            assert!(
                page.insert_markdown_divider("p3", "note", 3, 4, "div-md", 20)?
                    .is_some()
            );
            drop(page.read_page_snapshot_arc()?);
        }
        let undo_commit = post_page.undo()?.unwrap();
        let removed = vec!["div-md".to_owned()];
        assert_eq!(
            pre_page.snapshot_cache_mut().matches_history_delete_range(
                &post_page,
                &undo_commit,
                "note",
                Some("p3"),
                &removed,
                true,
            ),
            Some(3),
            "baseline md_divider undo matches"
        );
        let mut drifted_commit = undo_commit.clone();
        for change in &mut drifted_commit.changed {
            if let Some(path) = change.path.as_mut()
                && let [Key(id), Key(field)] = path.segments.as_mut_slice()
                && id == "p3"
                && field == "prop:text"
            {
                *id = "p4".into();
            }
        }
        assert!(
            pre_page
                .snapshot_cache_mut()
                .matches_history_delete_range(
                    &post_page,
                    &drifted_commit,
                    "note",
                    Some("p4"),
                    &removed,
                    true,
                )
                .is_none(),
            "drifted_edited_id must fail closed"
        );
        let mut anchorless_commit = undo_commit.clone();
        anchorless_commit.changed.retain(|change| {
            !change.path.as_ref().is_some_and(|p| {
                matches!(
                    p.segments.as_slice(),
                    [Key(id), Key(field)] if id == "p3" && field == "prop:text"
                )
            })
        });
        assert!(
            pre_page
                .snapshot_cache_mut()
                .matches_history_delete_range(
                    &post_page,
                    &anchorless_commit,
                    "note",
                    None,
                    &removed,
                    true,
                )
                .is_none(),
            "(None, true) must fail closed"
        );
        assert!(
            post_page
                .snapshot_cache_mut()
                .matches_history_delete_range(
                    &post_page,
                    &undo_commit,
                    "note",
                    Some("p3"),
                    &removed,
                    true,
                )
                .is_none(),
            "non-warm cache must fail closed"
        );

        // 2. Remote peer edit interleaved between delete and undo clears history_splice_origins.
        let mut page = seed_replica(15, 44)?;
        drop(page.read_page_snapshot_arc()?);
        let sel: Vec<(String, String)> = (4..8).map(|i| ("note".into(), format!("p{i}"))).collect();
        page.delete_selected_blocks(&sel, None, 100)?.unwrap();
        drop(cold_parity(&page, "before peer")?);
        let mut peer = PageDocSession::new(page.guid(), 55)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let remote = peer
            .add_block("peer-b", para("peer"), Some("note"), Some(2), 110)?
            .unwrap();
        page.apply_remote_update_v1(&remote.update)?;
        drop(cold_parity(&page, "after peer")?);
        assert!(page.undo()?.is_some());
        assert!(page.take_last_history_topology_patch().is_none());
        drop(cold_parity(&page, "undo after peer")?);

        // 3. Numbered list neighbor and collapsed heading fall back safely on undo/redo.
        for case in ["numbered", "collapsed_heading"] {
            let mut page = seed_replica(10, 44)?;
            if case == "numbered" {
                page.add_block(
                    "num",
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: "one".into(),
                        checked: false,
                        order: Some(1),
                    },
                    Some("note"),
                    Some(4),
                    5,
                )?;
            } else {
                page.add_block(
                    "h",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::H1,
                        text: "H".into(),
                    },
                    Some("note"),
                    Some(0),
                    5,
                )?;
                page.set_block_prop("h", "prop:collapsed", SessionValue::Any(Any::True), 6)?;
            }
            drop(page.read_page_snapshot_arc()?);
            page.delete_selected_blocks(&[("note".into(), "p3".into())], None, 20)?
                .unwrap();
            drop(cold_parity(&page, case)?);
            let before_ins = page.snapshot_cache_mut().insert_batch_splice_hits;
            assert!(page.undo()?.is_some());
            drop(cold_parity(&page, &format!("{case} undo"))?);
            assert_eq!(
                page.snapshot_cache_mut().insert_batch_splice_hits,
                before_ins,
                "{case}"
            );
        }
        Ok(())
    }
}
