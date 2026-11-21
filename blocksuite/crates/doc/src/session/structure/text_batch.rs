use std::collections::HashSet;

use y_octo::{SessionReadValue, StateVector, TextDeltaOp, TextInsert, TypeTarget};

use crate::DocResult;

use super::{PageCommit, PageDocSession};

impl PageDocSession {
    /// Apply text deltas as one undo step. Call `on_delta` before each application,
    /// including applications to the validation copy when a batch needs one.
    pub fn apply_text_deltas(
        &mut self,
        edits: &[(&str, &str, Vec<TextDeltaOp>)],
        now_ms: u64,
        on_delta: impl Fn() + Clone,
    ) -> DocResult<PageCommit> {
        if edits.is_empty() {
            return Ok(None);
        }
        if let Some(targets) = self.text_batch_targets(edits, u32::MAX.into())? {
            return self.run_direct_undo_step(now_ms, None, |session, _| {
                for (target, (_, _, delta)) in targets.iter().zip(edits) {
                    on_delta();
                    session.text_apply_delta(target, delta)?;
                }
                Ok(())
            });
        }
        self.structural_edit(now_ms, |page| {
            for (id, key, delta) in edits {
                on_delta();
                page.apply_text_delta(id, key, delta, now_ms)?;
            }
            Ok(())
        })
    }

    fn text_batch_targets(
        &self,
        edits: &[(&str, &str, Vec<TextDeltaOp>)],
        item_limit: u64,
    ) -> DocResult<Option<Vec<TypeTarget>>> {
        if self.session.tx_depth() != 0
            || self.session.client_required()
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
        {
            return Ok(None);
        }

        let mut targets = Vec::with_capacity(edits.len());
        let mut seen = HashSet::with_capacity(edits.len());
        let mut need_items = 0u64;
        let mut need_clocks = 0u64;
        for (id, key, delta) in edits {
            if !matches!(*key, "prop:text" | "prop:title") {
                return Ok(None);
            }
            let Some(SessionReadValue::Map(block)) =
                self.session.get_map_value(&self.blocks_target, id)?
            else {
                return Ok(None);
            };
            let Some(SessionReadValue::Text(text)) = self
                .session
                .get_map_value(&TypeTarget::Identity(block), key)?
            else {
                return Ok(None);
            };
            if !seen.insert(text.clone()) {
                return Ok(None);
            }
            let target = TypeTarget::Identity(text);
            let current = self.session.read_text_delta(&target)?;
            let len = self.session.read_text_len(&target)?;
            let Some((items, clocks)) =
                text_delta_cost(&current, len, delta).and_then(|(items, clocks)| {
                    Some((
                        need_items.checked_add(items)?,
                        need_clocks.checked_add(clocks)?,
                    ))
                })
            else {
                return Ok(None);
            };
            need_items = items;
            need_clocks = clocks;
            targets.push(target);
        }

        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        let enough_items = state
            .iter()
            .try_fold(need_items, |sum, (_, clock)| sum.checked_add(*clock))
            .is_some_and(|total| total <= item_limit);
        if !enough_items
            || state
                .get(&self.client_id())
                .checked_add(need_clocks)
                .is_none()
        {
            return Ok(None);
        }
        Ok(Some(targets))
    }
}

fn text_delta_cost(
    current: &[TextDeltaOp],
    text_len: u64,
    delta: &[TextDeltaOp],
) -> Option<(u64, u64)> {
    let mut format_keys = HashSet::new();
    let mut surrogate_midpoints = Vec::new();
    let mut total_len = 0u64;
    for op in current {
        let TextDeltaOp::Insert { insert, format } = op else {
            return None;
        };
        if let Some(attrs) = format {
            format_keys.extend(attrs.keys());
        }
        match insert {
            TextInsert::Text(text) if text.is_ascii() => {
                total_len = total_len.checked_add(text.len() as u64)?;
            }
            TextInsert::Text(text) => {
                for scalar in text.chars() {
                    let width = scalar.len_utf16() as u64;
                    total_len = total_len.checked_add(width)?;
                    if width == 2 {
                        surrogate_midpoints.push(total_len - 1);
                    }
                }
            }
            TextInsert::Embed(values) => {
                total_len = total_len.checked_add(values.len() as u64)?;
            }
        }
    }
    if total_len != text_len {
        return None;
    }
    for op in delta {
        if let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
        {
            format_keys.extend(attrs.keys());
        }
    }

    let insert_marks = (format_keys.len() as u64).checked_mul(2)?;
    let is_boundary = |offset| surrogate_midpoints.binary_search(&offset).is_err();
    let mut cursor = 0u64;
    let mut items = 0u64;
    let mut clocks = 0u64;
    for op in delta {
        // Count up to two splits and the opening and closing format markers.
        let (len, split, item_cost, clock_cost) = match op {
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(_),
                ..
            } => return None,
            TextDeltaOp::Insert {
                insert: TextInsert::Text(text),
                ..
            } => {
                if text.is_empty() {
                    continue;
                }
                if !is_boundary(cursor) {
                    return None;
                }
                let units = text.encode_utf16().count() as u64;
                (
                    0,
                    false,
                    insert_marks.checked_add(2)?,
                    units.checked_add(insert_marks)?,
                )
            }
            TextDeltaOp::Delete { delete } if *delete > 0 => (*delete, true, 2, 0),
            TextDeltaOp::Retain {
                format: Some(attrs),
                ..
            } if !attrs.is_empty() => return None,
            TextDeltaOp::Retain { retain, .. } => (*retain, false, 0, 0),
            TextDeltaOp::Delete { .. } => continue,
        };
        let end = cursor.checked_add(len)?;
        if end > total_len || !is_boundary(end) || (split && !is_boundary(cursor)) {
            return None;
        }
        cursor = end;
        items = items.checked_add(item_cost)?;
        clocks = clocks.checked_add(clock_cost)?;
    }
    Some((items, clocks))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use y_octo::{Any, SessionCommit, SessionTxOrigin, SessionValue, TextAttributes};

    use crate::schema::{BlockSpec, ParagraphType};

    use super::super::{SelectionSnapshot, block_target};
    use super::*;

    fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format,
        }
    }

    fn retain(retain: u64) -> TextDeltaOp {
        TextDeltaOp::Retain {
            retain,
            format: None,
        }
    }

    fn replace_head() -> Vec<TextDeltaOp> {
        vec![TextDeltaOp::Delete { delete: 1 }, insert("Z", None)]
    }

    fn fixture() -> DocResult<Vec<u8>> {
        let mut page = PageDocSession::new("text-batch", 11)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            0,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            0,
        )?;
        for id in ["plain", "rich", "embed"] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "A😀B".into(),
                },
                Some("note"),
                None,
                0,
            )?;
        }
        let bold = TextAttributes::from([("bold".into(), Any::True)]);
        page.format_text("rich", "prop:text", 1, 2, bold, 1)?;
        page.apply_text_delta(
            "embed",
            "prop:text",
            &[
                retain(1),
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::Object(Box::new(
                        [("mention".into(), Any::String("member".into()))]
                            .into_iter()
                            .collect(),
                    ))]),
                    format: None,
                },
            ],
            1,
        )?;
        page.encode_update_v1()
    }

    fn replica(bytes: &[u8], client: u64) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("text-batch", client)?;
        page.apply_remote_update_v1(bytes)?;
        Ok(page)
    }

    fn normalize(mut commit: SessionCommit<SelectionSnapshot>) -> SessionCommit<SelectionSnapshot> {
        for change in &mut commit.changed {
            change.keys.sort();
        }
        commit
            .changed
            .sort_by_cached_key(|change| format!("{:?}", change.identity));
        commit.subdocs_added.sort();
        commit.subdocs_removed.sort();
        commit
    }

    #[test]
    fn text_batch_matches_structural_edit_on_wire_in_snapshots_and_through_history() -> DocResult {
        let bytes = fixture()?;
        let rich_edit = (
            "rich",
            "prop:text",
            vec![
                retain(1),
                TextDeltaOp::Delete { delete: 2 },
                insert(
                    "é",
                    Some(TextAttributes::from([("italic".into(), Any::True)])),
                ),
            ],
        );
        let embed_edit = (
            "embed",
            "prop:text",
            vec![
                retain(2),
                TextDeltaOp::Delete { delete: 2 },
                insert("emoji", None),
            ],
        );
        for edits in [
            vec![("plain", "prop:text", replace_head())],
            vec![rich_edit.clone()],
            vec![("root", "prop:title", replace_head())],
            vec![embed_edit.clone()],
            vec![
                ("plain", "prop:text", replace_head()),
                rich_edit,
                embed_edit,
            ],
        ] {
            let mut direct = replica(&bytes, 22)?;
            let mut structural = replica(&bytes, 22)?;
            let mut left = replica(&bytes, 33)?;
            let mut right = replica(&bytes, 44)?;
            let calls = Cell::new(0);
            let a = direct
                .apply_text_deltas(&edits, 20, || calls.set(calls.get() + 1))?
                .unwrap();
            assert_eq!(calls.get(), edits.len());
            let b = structural
                .structural_edit(20, |page| {
                    for (id, key, delta) in &edits {
                        page.apply_text_delta(id, key, delta, 20)?;
                    }
                    Ok(())
                })?
                .unwrap();

            let undo_a = direct.undo()?.unwrap();
            let undo_b = structural.undo()?.unwrap();
            let redo_a = direct.redo()?.unwrap();
            let redo_b = structural.redo()?.unwrap();
            for (a, b) in [(a, b), (undo_a, undo_b), (redo_a, redo_b)] {
                assert_eq!(a.update, b.update);
                left.apply_remote_update_v1(&a.update)?;
                right.apply_remote_update_v1(&b.update)?;
                assert_eq!(left.encode_update_v1()?, right.encode_update_v1()?);
                assert_eq!(
                    left.read_page_snapshot_uncached()?,
                    right.read_page_snapshot_uncached()?
                );
                assert_eq!(normalize(a), normalize(b));
            }
            assert_eq!(direct.encode_update_v1()?, structural.encode_update_v1()?);
            assert_eq!(
                direct.read_page_snapshot_uncached()?,
                structural.read_page_snapshot_uncached()?
            );
            assert_eq!(
                direct.read_page_snapshot_uncached()?,
                left.read_page_snapshot_uncached()?
            );
            assert!(!direct.can_redo());
        }
        Ok(())
    }

    #[test]
    fn text_batch_rejects_unsupported_and_invalid_targets_before_any_write() -> DocResult {
        let mut page = replica(&fixture()?, 22)?;
        page.session.begin_tx(SessionTxOrigin::Untracked)?;
        page.session.map_set(
            &page.blocks_target,
            "scalar".into(),
            SessionValue::Any(Any::True),
        )?;
        page.session.map_set(
            &block_target("note"),
            "prop:text".into(),
            SessionValue::Any(Any::True),
        )?;
        page.session.commit_tx()?;
        let before = page.encode_update_v1()?;
        let edits = [("plain", "prop:text", replace_head())];
        assert!(page.text_batch_targets(&edits, 0)?.is_none());
        for (id, key, delta) in [
            ("plain", "prop:text", replace_head()),
            (
                "rich",
                "prop:text",
                vec![retain(1), TextDeltaOp::Delete { delete: 1 }],
            ),
            ("rich", "prop:text", vec![retain(2)]),
            ("rich", "prop:text", vec![retain(5)]),
            ("rich", "prop:text", vec![TextDeltaOp::Delete { delete: 5 }]),
            (
                "rich",
                "prop:text",
                vec![TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::True]),
                    format: None,
                }],
            ),
            ("plain", "sys:id", replace_head()),
            ("missing", "prop:text", replace_head()),
            ("scalar", "prop:text", replace_head()),
            ("note", "prop:text", replace_head()),
        ] {
            let batch = [edits[0].clone(), (id, key, delta)];
            assert!(
                page.text_batch_targets(&batch, u32::MAX.into())?.is_none(),
                "{batch:?}"
            );
            assert_eq!(page.encode_update_v1()?, before);
        }
        let batch = [edits[0].clone(), ("missing", "prop:text", replace_head())];
        assert!(page.apply_text_deltas(&batch, 20, || {}).is_err());
        assert_eq!(page.encode_update_v1()?, before);
        assert!(!page.can_undo());

        page.had_failed_remote_apply = true;
        assert!(page.text_batch_targets(&edits, u32::MAX.into())?.is_none());
        page.had_failed_remote_apply = false;
        let _ = page.inner_mut();
        assert!(page.text_batch_targets(&edits, u32::MAX.into())?.is_none());
        assert_eq!(page.encode_update_v1()?, before);
        Ok(())
    }

    #[test]
    fn formatted_retains_validate_on_a_copy_before_applying_the_batch() -> DocResult {
        let bytes = fixture()?;
        let formatted = TextDeltaOp::Retain {
            retain: 1,
            format: Some(TextAttributes::from([("italic".into(), Any::True)])),
        };
        for edits in [
            vec![(
                "plain",
                "prop:text",
                vec![formatted.clone(), insert("Z", None)],
            )],
            vec![
                ("plain", "prop:text", vec![formatted]),
                ("rich", "prop:text", vec![insert("Z", None)]),
            ],
        ] {
            let mut page = replica(&bytes, 22)?;
            let mut structural = replica(&bytes, 22)?;
            let before = page.encode_update_v1()?;
            assert!(page.text_batch_targets(&edits, u32::MAX.into())?.is_none());
            assert_eq!(page.encode_update_v1()?, before);
            assert!(!page.can_undo());

            let calls = Cell::new(0);
            let actual = page
                .apply_text_deltas(&edits, 20, || calls.set(calls.get() + 1))?
                .unwrap();
            assert_eq!(calls.get(), edits.len() * 2);
            let expected = structural
                .structural_edit(20, |page| {
                    for (id, key, delta) in &edits {
                        page.apply_text_delta(id, key, delta, 20)?;
                    }
                    Ok(())
                })?
                .unwrap();

            assert_eq!(normalize(actual), normalize(expected));
            assert_eq!(page.encode_update_v1()?, structural.encode_update_v1()?);
        }
        Ok(())
    }

    #[test]
    fn text_batch_keeps_topology_and_clears_last_deletion_only_after_a_commit() -> DocResult {
        let bytes = fixture()?;
        for warm in [false, true] {
            let mut page = replica(&bytes, 22)?;
            if warm {
                assert!(page.has_clean_single_parent_topology()?);
            }
            let before = page
                .clean_topology
                .borrow()
                .as_ref()
                .map(|graph| graph.graph().clone());
            assert_eq!(before.is_some(), warm);
            page.last_text_deletion = Some(("plain".into(), 10));
            let revision = page.revision();
            assert!(
                page.apply_text_deltas(&[], 15, || panic!("empty batch"))?
                    .is_none()
            );
            assert_eq!(page.revision(), revision);
            assert_eq!(page.last_text_deletion, Some(("plain".into(), 10)));
            assert!(
                page.apply_text_deltas(&[("plain", "prop:text", vec![retain(1)])], 16, || {})?
                    .is_none()
            );
            assert_eq!(page.revision(), revision);
            assert_eq!(page.last_text_deletion, Some(("plain".into(), 10)));
            page.apply_text_deltas(&[("plain", "prop:text", replace_head())], 20, || {})?
                .unwrap();
            assert_eq!(
                page.clean_topology
                    .borrow()
                    .as_ref()
                    .map(|graph| graph.graph()),
                before.as_ref()
            );
            assert_eq!(page.last_text_deletion, None);
            assert!(!page.has_validation_shadow());
        }
        Ok(())
    }
}
