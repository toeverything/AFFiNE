use std::collections::{BTreeSet, HashSet};

use y_octo::{
    Any, SessionReadValue, SessionValue, StateVector, TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{DocResult, read::DirectTopologyHint};

use super::{
    HistorySpliceOrigin, PageCommit, PageDocSession, TxChildGraph, block_target, split_delta,
};

/// A multi-line paste of plain text into one paragraph or list block.
///
/// The paste removes the text from `from` to `end` and the tail after `end` from the block,
/// and then puts `head` at `from`. The `leaves` go after the block in its parent, and the
/// old tail goes at the end of the last leaf.
pub struct LeafPaste<'a> {
    pub block_id: &'a str,
    pub parent_id: &'a str,
    /// The slot of the first leaf in the parent: the slot after the block.
    pub slot: u64,
    pub from: u64,
    pub end: u64,
    pub head: Vec<TextDeltaOp>,
    /// The ID, flavour, version and `prop:*` entries of each new block.
    pub leaves: Vec<(&'a str, &'a str, i32, &'a [(String, SessionValue)])>,
}

/// The number of new types, items and clocks that a write makes, at most.
#[derive(Clone, Copy, Default)]
struct Cost {
    types: u64,
    items: u64,
    clocks: u64,
}

impl Cost {
    fn add(&mut self, types: u64, items: u64, clocks: u64) -> Option<()> {
        self.types = self.types.checked_add(types)?;
        self.items = self.items.checked_add(items)?;
        self.clocks = self.clocks.checked_add(clocks)?;
        Some(())
    }

    /// Insert ops into a text. `plain` refuses marks and embeds. `boundary` is the cost of
    /// the mark boundaries that the text around the insert can need for each inserted unit.
    /// An embed inserts each of its elements as a unit of its own.
    fn text_ops(&mut self, ops: &[TextDeltaOp], plain: bool, boundary: u64) -> Option<()> {
        // A split at each end of the insert.
        self.add(0, 2, 0)?;
        for op in ops {
            let TextDeltaOp::Insert { insert, format } = op else {
                return None;
            };
            let (units, len) = match insert {
                TextInsert::Text(s) if !s.is_empty() => (1, s.encode_utf16().count() as u64),
                TextInsert::Embed(v) if !plain && !v.is_empty() => (v.len() as u64, v.len() as u64),
                _ => return None,
            };
            let marks = format.as_ref().map_or(0, |f| f.len() as u64);
            if plain && marks > 0 {
                return None;
            }
            let mark_items = units.checked_mul(marks.checked_mul(2)?.checked_add(boundary)?)?;
            self.add(
                0,
                units.checked_add(mark_items)?,
                len.checked_add(mark_items)?,
            )?;
        }
        Some(())
    }

    fn value(&mut self, value: &SessionValue, depth: usize) -> Option<()> {
        if depth > Any::DEFAULT_MAX_DEPTH {
            return None;
        }
        match value {
            SessionValue::Any(any) => {
                if depth.checked_add(any_depth(any)?)? > Any::DEFAULT_MAX_DEPTH {
                    return None;
                }
                self.add(0, 1, 1)
            }
            SessionValue::Text(ops) => {
                self.add(1, 1, 1)?;
                self.text_ops(ops, true, 0)
            }
            SessionValue::Map(entries) => {
                self.add(1, 1, 1)?;
                entries
                    .iter()
                    .try_for_each(|(_, v)| self.value(v, depth + 1))
            }
            SessionValue::Array(values) => {
                self.add(1, 1, 1)?;
                values.iter().try_for_each(|v| self.value(v, depth + 1))
            }
            _ => None,
        }
    }
}

fn any_depth(any: &Any) -> Option<usize> {
    let mut max = 0;
    let mut stack = vec![(any, 1usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > Any::DEFAULT_MAX_DEPTH {
            return None;
        }
        max = max.max(depth);
        match value {
            Any::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
            Any::Object(map) => stack.extend(map.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    Some(max)
}

fn text_len(ops: &[TextDeltaOp]) -> Option<u64> {
    ops.iter().try_fold(0u64, |sum, op| match op {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(s),
            ..
        } => sum.checked_add(s.encode_utf16().count() as u64),
        TextDeltaOp::Insert {
            insert: TextInsert::Embed(v),
            ..
        } => sum.checked_add(v.len() as u64),
        _ => None,
    })
}

/// A write that passed every check, ready for one undo step.
struct Plan {
    text: TypeTarget,
    children: TypeTarget,
    /// The length of the removed selection and of the removed tail.
    removes: (u64, u64),
    head: Vec<TextDeltaOp>,
    blocks: Vec<(String, Vec<(String, SessionValue)>)>,
    /// The tail append to the last leaf.
    tail: Option<(String, Vec<TextDeltaOp>)>,
    /// The least item limit that the paste fits in.
    need: u64,
    #[cfg(test)]
    cost: Cost,
}

impl PageDocSession {
    /// Write a [`LeafPaste`] in one undo step without a validation copy.
    ///
    /// Returns `Ok(None)` and writes nothing when the paste or the document is not in the
    /// narrow form that this path accepts. The caller then uses [`Self::structural_edit`].
    /// The writes and their order are the same as in the structural edit of the paste.
    pub fn paste_leaves_direct(
        &mut self,
        paste: &LeafPaste<'_>,
        now_ms: u64,
    ) -> DocResult<Option<PageCommit>> {
        self.paste_leaves_direct_with_limit(paste, now_ms, u32::MAX.into())
    }

    pub(super) fn paste_leaves_direct_with_limit(
        &mut self,
        paste: &LeafPaste<'_>,
        now_ms: u64,
        limit: u64,
    ) -> DocResult<Option<PageCommit>> {
        if self.session.tx_depth() != 0
            || self.session.client_required()
            || self.in_untracked_tx.get()
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
            || paste.leaves.is_empty()
            || paste.from > paste.end
            || !matches!(
                self.session
                    .get_map_value(&self.blocks_target, paste.block_id)?,
                Some(SessionReadValue::Map(_))
            )
            || !matches!(
                self.block_flavour(paste.block_id)?.as_str(),
                "affine:paragraph" | "affine:list"
            )
        {
            return Ok(None);
        }
        let Some(mut graph) = self.take_clean_topology()? else {
            return Ok(None);
        };
        let plan = match self.paste_plan(&graph, paste) {
            Ok(Some(plan)) if plan.need <= limit => plan,
            other => {
                self.store_clean_topology(graph);
                return other.map(|_| None);
            }
        };
        let Plan {
            text,
            children,
            removes,
            head,
            blocks,
            tail,
            ..
        } = plan;
        let ids: Vec<String> = blocks.iter().map(|(id, _)| id.clone()).collect();
        let anchor_changed = removes.0 > 0 || removes.1 > 0 || !paste.head.is_empty();
        let origin = self
            .open_history_group
            .is_none()
            .then(|| HistorySpliceOrigin::BatchInsert {
                parent_id: paste.parent_id.to_owned(),
                anchor_id: paste.block_id.to_owned(),
                inserted_ids: ids.clone(),
                anchor_changed,
                before: false,
            });
        let hint = DirectTopologyHint::InsertBatch {
            parent_id: paste.parent_id.to_owned(),
            anchor_id: paste.block_id.to_owned(),
            inserted_ids: ids.clone(),
            anchor_changed,
            before: false,
        };
        let commit = self.run_direct_undo_step(now_ms, Some(hint), |session, blocks_target| {
            let from = paste.from;
            if removes.0 > 0 {
                session.text_remove(&text, from, removes.0)?;
            }
            if removes.1 > 0 {
                session.text_remove(&text, from, removes.1)?;
            }
            session.text_apply_delta(&text, &head)?;
            // Keep each map write before its child insert, as the structural batch insert does.
            for (at, (id, entries)) in (paste.slot..).zip(blocks) {
                session.map_set(blocks_target, id.clone(), SessionValue::Map(entries))?;
                session.array_insert(&children, at, vec![SessionValue::Any(Any::String(id))])?;
            }
            if let Some((last_id, delta)) = tail {
                let target = TypePath::root("blocks").key(&last_id).key("prop:text");
                session.text_apply_delta(&TypeTarget::Path(target), &delta)?;
            }
            Ok(())
        })?;
        if commit.is_some() {
            let mut origins = self.history_splice_origins.borrow_mut();
            match origin {
                Some(origin) => origins.push_direct(origin),
                None => origins.clear(),
            }
        }
        if commit.is_some()
            && self.session.tx_depth() == 0
            && (paste.slot..)
                .zip(&ids)
                .all(|(at, id)| graph.add_block(id, Some(paste.parent_id), Some(at)))
        {
            self.store_clean_topology(graph);
        }
        Ok(Some(commit))
    }

    fn is_on_page<'a>(&self, graph: &'a TxChildGraph, mut id: &'a str) -> bool {
        for _ in 0..=graph.block_count() {
            if !graph.is_referenced(id) {
                return self.block_flavour(id).ok().as_deref() == Some("affine:page");
            }
            let Ok((parent, _)) = graph.parent_slot(id) else {
                return false;
            };
            id = parent;
        }
        false
    }

    /// Check the paste against the document and count what it writes. Reads only.
    fn paste_plan(&self, graph: &TxChildGraph, paste: &LeafPaste<'_>) -> DocResult<Option<Plan>> {
        let Some(anchor_slot) = paste.slot.checked_sub(1) else {
            return Ok(None);
        };
        let siblings = match graph.parent_slot(paste.block_id) {
            Ok((parent, slot)) if parent == paste.parent_id && slot == anchor_slot => {
                graph.children(parent).unwrap_or(&[])
            }
            _ => return Ok(None),
        };
        if graph.had_dups(paste.parent_id)
            || !graph
                .children(paste.block_id)
                .is_some_and(|children| children.is_empty())
            || !self.is_on_page(graph, paste.block_id)
        {
            return Ok(None);
        }
        let Some(SessionReadValue::Array(children)) = self
            .session
            .get_map_value(&block_target(paste.parent_id), "sys:children")?
        else {
            return Ok(None);
        };
        let children = TypeTarget::Identity(children);
        if !self.session.verify_array_str_slice(
            &children,
            siblings.len() as u64,
            anchor_slot,
            &[paste.block_id],
        )? {
            return Ok(None);
        }

        let Some(SessionReadValue::Text(text)) = self
            .session
            .get_map_value(&block_target(paste.block_id), "prop:text")?
        else {
            return Ok(None);
        };
        let text = TypeTarget::Identity(text);
        let original = self.session.read_text_delta(&text)?;
        let Some(full_len) = text_len(&original) else {
            return Ok(None);
        };
        if paste.end > full_len {
            return Ok(None);
        }
        let (Ok(_), Ok((_, tail))) = (
            split_delta(&original, paste.from),
            split_delta(&original, paste.end),
        ) else {
            return Ok(None);
        };
        let Some(tail_len) = text_len(&tail) else {
            return Ok(None);
        };
        let marks: BTreeSet<&str> = original
            .iter()
            .filter_map(|op| match op {
                TextDeltaOp::Insert {
                    format: Some(f), ..
                } => Some(f.keys().map(String::as_str)),
                _ => None,
            })
            .flatten()
            .collect();
        let boundary = (marks.len() as u64).saturating_mul(2);

        let mut cost = Cost::default();
        // Each remove can split one item at each end.
        if cost.add(0, 4, 0).is_none() || cost.text_ops(&paste.head, true, boundary).is_none() {
            return Ok(None);
        }
        let mut head = vec![TextDeltaOp::Retain {
            retain: paste.from,
            format: None,
        }];
        head.extend(paste.head.iter().cloned());

        let mut fresh = HashSet::with_capacity(paste.leaves.len());
        let mut blocks = Vec::with_capacity(paste.leaves.len());
        let mut last_len = 0;
        for (id, flavour, version, props) in &paste.leaves {
            let numbered = props.iter().any(|(k, v)| {
                k == "prop:type"
                    && matches!(v, SessionValue::Any(Any::String(t)) if t == "numbered")
            });
            if !fresh.insert(*id)
                || *id == paste.block_id
                || graph.is_referenced(id)
                || graph.children(id).is_some()
                || !matches!(*flavour, "affine:paragraph" | "affine:list")
                || numbered
                || self
                    .session
                    .get_map_value(&self.blocks_target, id)?
                    .is_some()
            {
                return Ok(None);
            }
            let Ok(entries) = Self::raw_block_entries(id, flavour, *version, props.to_vec()) else {
                return Ok(None);
            };
            // A later write of a key replaces the earlier one, so each key must be unique.
            let mut keys = HashSet::with_capacity(entries.len());
            if !entries.iter().all(|(k, _)| keys.insert(k.as_str())) {
                return Ok(None);
            }
            last_len = match entries.iter().find(|(k, _)| k == "prop:text") {
                Some((_, SessionValue::Text(ops))) => match text_len(ops) {
                    Some(len) => len,
                    None => return Ok(None),
                },
                _ => return Ok(None),
            };
            // The map of the block and one child insert that can split an item at each end.
            if cost.value(&SessionValue::Map(Vec::new()), 0).is_none()
                || entries
                    .iter()
                    .try_for_each(|(_, v)| cost.value(v, 1))
                    .is_none()
                || cost.add(0, 3, 1).is_none()
            {
                return Ok(None);
            }
            blocks.push(((*id).to_owned(), entries));
        }
        let tail = if tail_len > 0 {
            // The last leaf is plain text, so its end has no mark boundary.
            if cost.text_ops(&tail, false, 0).is_none() {
                return Ok(None);
            }
            let mut delta = vec![TextDeltaOp::Retain {
                retain: last_len,
                format: None,
            }];
            delta.extend(tail);
            blocks.last().map(|(id, _)| (id.clone(), delta))
        } else {
            None
        };

        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        let Some(sum_clocks) = state
            .iter()
            .try_fold(0u64, |sum, (_, clock)| sum.checked_add(*clock))
        else {
            return Ok(None);
        };
        // A remote clock can make a root type and a child type, so the arena holds at most
        // two types for each clock, and two roots.
        let types = sum_clocks
            .checked_mul(2)
            .and_then(|n| n.checked_add(2))
            .and_then(|n| n.checked_add(cost.types));
        let items = sum_clocks.checked_add(cost.items);
        let clocks_fit = state
            .get(&self.client_id())
            .checked_add(cost.clocks)
            .is_some();
        let slots_fit = paste.slot.checked_add(paste.leaves.len() as u64).is_some();
        let (Some(types), Some(items), true, true) = (types, items, clocks_fit, slots_fit) else {
            return Ok(None);
        };
        Ok(Some(Plan {
            text,
            children,
            removes: (paste.end - paste.from, tail_len),
            head,
            blocks,
            tail,
            need: types.max(items),
            #[cfg(test)]
            cost,
        }))
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{
        Any, ReadLimits, SessionValue, StateVector, TextAttributes, TextDeltaOp, TextInsert, Update,
    };

    use super::LeafPaste;
    use crate::{
        DocResult,
        schema::{BlockSpec, ParagraphType},
        session::{PageCommit, PageDocSession, split_delta},
    };

    const ANCHOR: &str = "An editable 😀 paragraph.";

    /// A page that a client opens from a stored update: no validation copy and no history.
    fn note_page(client: u64) -> DocResult<PageDocSession> {
        note_page_with(client, |_| Ok(()))
    }

    /// [`note_page`] with more writes before the page is stored.
    fn note_page_with(
        client: u64,
        extra: impl FnOnce(&mut PageDocSession) -> DocResult,
    ) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("paste-direct", 9)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 1)?;
        for n in 0..3 {
            let text = if n == 1 {
                ANCHOR.into()
            } else {
                format!("p{n}")
            };
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text,
            };
            page.add_block(format!("p{n}"), spec, Some("note"), None, 1)?;
        }
        // Bold on "paragraph" puts a mark into the moved tail.
        let bold = TextAttributes::from([("bold".to_owned(), Any::True)]);
        page.format_text_untracked("p1", "prop:text", 15, 9, bold)?;
        extra(&mut page)?;
        let mut loaded = PageDocSession::new("paste-direct", client)?;
        loaded.apply_remote_update_v1(&page.encode_update_v1()?)?;
        Ok(loaded)
    }

    fn text(s: &str) -> Vec<TextDeltaOp> {
        vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(s.into()),
            format: None,
        }]
    }

    fn leaf_props(n: usize) -> Vec<(String, SessionValue)> {
        vec![
            (
                "prop:type".into(),
                SessionValue::Any(Any::String("text".into())),
            ),
            (
                "prop:text".into(),
                SessionValue::Text(text(&format!("Line {n}"))),
            ),
        ]
    }

    type Leaf = (String, &'static str, i32, Vec<(String, SessionValue)>);

    fn new_leaves(prefix: &str, count: usize) -> Vec<Leaf> {
        (1..=count)
            .map(|n| {
                (
                    format!("{prefix}-{n}"),
                    "affine:paragraph",
                    1,
                    leaf_props(n),
                )
            })
            .collect()
    }

    fn leaf_paste<'a>(from: u64, end: u64, leaves: &'a [Leaf]) -> LeafPaste<'a> {
        LeafPaste {
            block_id: "p1",
            parent_id: "note",
            slot: 2,
            from,
            end,
            head: text("Head"),
            leaves: leaves
                .iter()
                .map(|(id, f, v, p)| (id.as_str(), *f, *v, p.as_slice()))
                .collect(),
        }
    }

    /// The same writes as the structural paste of `paste_with_target`.
    fn structural(
        page: &mut PageDocSession,
        paste: &LeafPaste<'_>,
        now: u64,
    ) -> DocResult<PageCommit> {
        let LeafPaste {
            block_id: id,
            parent_id,
            slot,
            from,
            end,
            ..
        } = *paste;
        let head = paste.head.clone();
        let leaves: Vec<_> = paste
            .leaves
            .iter()
            .map(|(id, f, v, p)| ((*id).to_owned(), *f, *v, p.to_vec()))
            .collect();
        page.structural_edit(now, move |page| {
            if end > from {
                page.remove_text(id, "prop:text", from, end - from, now)?;
            }
            let (_, suffix) = split_delta(&page.editable_text_delta(id)?, from)?;
            let suffix_len = super::text_len(&suffix).unwrap_or(0);
            if suffix_len > 0 {
                page.remove_text(id, "prop:text", from, suffix_len, now)?;
            }
            let mut delta = vec![TextDeltaOp::Retain {
                retain: from,
                format: None,
            }];
            delta.extend(head.clone());
            page.apply_text_delta(id, "prop:text", &delta, now)?;
            let last = leaves.last().map(|(id, ..)| id.clone()).unwrap_or_default();
            if leaves.len() > 1 {
                page.add_raw_blocks_at(parent_id, slot, leaves.clone(), now)?;
            } else {
                for (id, f, v, p) in leaves.clone() {
                    page.add_raw_block(id, f, v, p, Some(parent_id), Some(slot), now)?;
                }
            }
            if !suffix.is_empty() {
                let last_len = super::text_len(&page.editable_text_delta(&last)?).unwrap_or(0);
                let mut delta = vec![TextDeltaOp::Retain {
                    retain: last_len,
                    format: None,
                }];
                delta.extend(suffix);
                page.apply_text_delta(&last, "prop:text", &delta, now)?;
            }
            Ok(())
        })
    }

    #[test]
    fn direct_paste_matches_structural_bytes_history_and_remote_replay_with_cold_or_warm_shadow()
    -> DocResult {
        let len = ANCHOR.encode_utf16().count() as u64;
        // Caret in the middle, caret at the end, and a selection in the block.
        for (from, end) in [(5, 5), (len, len), (3, 9)] {
            for count in [1, 49] {
                for warm in [false, true] {
                    let leaves = new_leaves("new", count);
                    let paste = leaf_paste(from, end, &leaves);
                    let mut direct = note_page(1)?;
                    let mut reference = note_page(1)?;
                    let base = direct.encode_update_v1()?;
                    let before = direct.export_doc_json()?;
                    if warm {
                        for page in [&mut direct, &mut reference] {
                            page.structural_edit(5, |p| {
                                p.set_block_prop(
                                    "p0",
                                    "prop:type",
                                    SessionValue::Any(Any::String("h1".into())),
                                    5,
                                )
                                .map(drop)
                            })?;
                        }
                    }
                    assert_eq!(direct.has_validation_shadow(), warm);
                    let ours = direct
                        .paste_leaves_direct(&paste, 10)?
                        .expect("direct paste");
                    let theirs = structural(&mut reference, &paste, 10)?;
                    assert_eq!(direct.has_validation_shadow(), warm, "{from} {end} {count}");
                    assert_eq!(
                        ours.as_ref().map(|c| &c.update),
                        theirs.as_ref().map(|c| &c.update)
                    );
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                    let after = direct.export_doc_json()?;
                    assert_eq!(after, reference.export_doc_json()?);
                    assert_eq!(
                        direct.read_page_snapshot()?,
                        reference.read_page_snapshot()?
                    );

                    let mut replica = PageDocSession::new("paste-direct", 7)?;
                    replica.apply_remote_update_v1(&base)?;
                    replica.apply_remote_update_v1(
                        &direct.encode_diff_v1(&replica.encode_state_vector_v1()?)?,
                    )?;
                    assert_eq!(replica.export_doc_json()?, after);

                    // A later structural edit replays the direct write on the kept shadow.
                    for page in [&mut direct, &mut reference] {
                        page.structural_edit(20, |p| {
                            p.set_block_prop(
                                "p2",
                                "prop:type",
                                SessionValue::Any(Any::String("h2".into())),
                                20,
                            )
                            .map(drop)
                        })?;
                    }
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                    for page in [&mut direct, &mut reference] {
                        page.undo()?;
                        page.undo()?;
                    }
                    let undone = direct.export_doc_json()?;
                    assert_eq!(undone, reference.export_doc_json()?);
                    if !warm {
                        assert_eq!(undone, before);
                    }
                    for page in [&mut direct, &mut reference] {
                        page.redo()?;
                    }
                    assert_eq!(direct.export_doc_json()?, after);
                    assert_eq!(reference.export_doc_json()?, after);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn direct_paste_refuses_with_no_write_after_raw_access_failed_remote_update_or_narrow_misses()
    -> DocResult {
        let leaves = new_leaves("new", 3);
        let mut bad_last = leaves.clone();
        bad_last[2].1 = "affine:code";
        let mut numbered = leaves.clone();
        numbered[1].3[0].1 = SessionValue::Any(Any::String("numbered".into()));
        let mut taken = leaves.clone();
        taken[0].0 = "p2".into();
        let mut dangling = leaves.clone();
        dangling[0].0 = "ghost".into();
        let mut marked = leaves.clone();
        marked[0].3[1].1 = SessionValue::Text(vec![TextDeltaOp::Insert {
            insert: TextInsert::Text("x".into()),
            format: Some(TextAttributes::from([("bold".to_owned(), Any::True)])),
        }]);
        let cases: Vec<(&str, LeafPaste<'_>)> = vec![
            ("last leaf is code", leaf_paste(5, 5, &bad_last)),
            ("numbered leaf", leaf_paste(5, 5, &numbered)),
            ("leaf id taken", leaf_paste(5, 5, &taken)),
            ("leaf id dangling", leaf_paste(5, 5, &dangling)),
            ("marked leaf", leaf_paste(5, 5, &marked)),
            ("surrogate half", leaf_paste(13, 13, &leaves)),
            ("end past text", leaf_paste(5, 99, &leaves)),
            (
                "wrong slot",
                LeafPaste {
                    slot: 1,
                    ..leaf_paste(5, 5, &leaves)
                },
            ),
            (
                "title",
                LeafPaste {
                    block_id: "root",
                    parent_id: "note",
                    ..leaf_paste(0, 0, &leaves)
                },
            ),
            ("no leaves", leaf_paste(5, 5, &[])),
        ];
        for (name, paste) in cases {
            let mut page = note_page(1)?;
            if name == "leaf id dangling" {
                page.untracked_edit(|p| {
                    p.session.array_push(
                        &crate::session::children_target("p0"),
                        vec![SessionValue::Any(Any::String("ghost".into()))],
                    )?;
                    Ok(())
                })?;
            }
            let bytes = page.encode_update_v1()?;
            let commits = page.local_commits();
            assert!(page.paste_leaves_direct(&paste, 10)?.is_none(), "{name}");
            assert_eq!(page.encode_update_v1()?, bytes, "{name}");
            assert_eq!(page.local_commits(), commits, "{name}");
            assert!(!page.can_undo(), "{name}");
        }

        // Raw access and a failed remote update turn the direct path off for good. The same
        // remote update without the failure keeps it on.
        let mut raw = note_page(1)?;
        let _ = raw.inner_mut();
        let mut pages = vec![(true, raw)];
        for fail in [true, false] {
            let mut page = note_page(1)?;
            if fail {
                assert!(page.apply_remote_update_v1(&[0xff, 0xff, 0xff]).is_err());
            }
            let mut peer = PageDocSession::new("paste-direct", 2)?;
            peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
            peer.insert_text("p0", "prop:text", 0, "peer ", 3)?;
            page.apply_remote_update_v1(&peer.encode_diff_v1(&page.encode_state_vector_v1()?)?)?;
            pages.push((fail, page));
        }
        for (off, mut page) in pages {
            let first = leaf_paste(5, 5, &leaves);
            assert_eq!(page.paste_leaves_direct(&first, 10)?.is_none(), off);
            if off {
                assert!(structural(&mut page, &first, 10)?.is_some());
                let more = new_leaves("more", 3);
                assert!(
                    page.paste_leaves_direct(&leaf_paste(2, 2, &more), 20)?
                        .is_none()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn direct_paste_refuses_a_leaf_with_a_repeated_key_and_writes_nothing() -> DocResult {
        let mut leaves = new_leaves("new", 3);
        leaves[2]
            .3
            .push(("prop:text".into(), SessionValue::Text(Vec::new())));
        let mut page = note_page(1)?;
        let bytes = page.encode_update_v1()?;
        let commits = page.local_commits();
        assert!(
            page.paste_leaves_direct(&leaf_paste(5, 5, &leaves), 10)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, bytes);
        assert_eq!(page.local_commits(), commits);
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn direct_paste_refuses_a_changed_child_container_slot_or_length_without_writes() -> DocResult {
        let leaves = new_leaves("new", 3);
        let paste = leaf_paste(5, 5, &leaves);
        for (name, children) in [
            (
                "XML fragment with the expected values",
                SessionValue::XmlFragment(vec![
                    SessionValue::Any("p0".into()),
                    SessionValue::Any("p1".into()),
                    SessionValue::Any("p2".into()),
                ]),
            ),
            (
                "wrong anchor slot",
                SessionValue::Array(vec![
                    SessionValue::Any("p1".into()),
                    SessionValue::Any("p0".into()),
                    SessionValue::Any("p2".into()),
                ]),
            ),
            (
                "extra child",
                SessionValue::Array(vec![
                    SessionValue::Any("p0".into()),
                    SessionValue::Any("p1".into()),
                    SessionValue::Any("p2".into()),
                    SessionValue::Any("extra".into()),
                ]),
            ),
        ] {
            let mut page = note_page(1)?;
            let graph = page.take_clean_topology()?.expect("clean topology");
            page.untracked_edit(|page| {
                page.session.map_set(
                    &super::block_target("note"),
                    "sys:children".into(),
                    children,
                )?;
                Ok(())
            })?;
            page.store_clean_topology(graph);
            let before = page.encode_update_v1()?;
            let commits = page.local_commits();
            assert!(page.paste_leaves_direct(&paste, 10)?.is_none(), "{name}");
            assert_eq!(page.encode_update_v1()?, before, "{name}");
            assert_eq!(page.local_commits(), commits, "{name}");
            assert!(!page.can_undo(), "{name}");
        }
        Ok(())
    }

    /// A page whose anchor has bold and italic runs and a two-element embed after the caret.
    fn marked_note_page() -> DocResult<PageDocSession> {
        note_page_with(1, |page| {
            let italic = TextAttributes::from([("italic".to_owned(), Any::True)]);
            page.format_text_untracked("p1", "prop:text", 3, 6, italic)?;
            let embed = vec![
                TextDeltaOp::Retain {
                    retain: 10,
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![
                        Any::String("a".into()),
                        Any::String("b".into()),
                    ]),
                    format: Some(TextAttributes::from([("bold".to_owned(), Any::True)])),
                },
            ];
            page.untracked_edit(|p| p.apply_text_delta("p1", "prop:text", &embed, 2).map(drop))
                .map(drop)
        })
    }

    #[test]
    fn direct_paste_with_marks_and_embeds_fits_at_its_limit_and_writes_no_more_than_it_counts()
    -> DocResult {
        let leaves = new_leaves("new", 49);
        let mut paste = leaf_paste(5, 5, &leaves);
        paste.head = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text("He".into()),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("ad".into()),
                format: None,
            },
        ];
        let mut page = marked_note_page()?;
        let graph = page.take_clean_topology()?.expect("clean topology");
        let plan = page.paste_plan(&graph, &paste)?.expect("plan");
        page.store_clean_topology(graph);
        let bytes = page.encode_update_v1()?;
        assert!(
            page.paste_leaves_direct_with_limit(&paste, 10, plan.need - 1)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, bytes);

        let client = page.client_id();
        let clock = |page: &PageDocSession| -> DocResult<u64> {
            Ok(StateVector::decode_v1(page.encode_state_vector_v1()?)?.get(&client))
        };
        let before = clock(&page)?;
        let commit = page
            .paste_leaves_direct_with_limit(&paste, 10, plan.need)?
            .flatten()
            .expect("direct paste");
        assert!(clock(&page)? - before <= plan.cost.clocks);
        let limits = ReadLimits {
            max_structs: plan.cost.items as usize,
            ..ReadLimits::default()
        };
        assert!(Update::decode_v1_with_limits(&commit.update, &limits).is_ok());
        Ok(())
    }

    #[test]
    fn direct_paste_fits_at_the_exact_item_limit_and_refuses_one_below_it() -> DocResult {
        let leaves = new_leaves("new", 49);
        let paste = leaf_paste(5, 5, &leaves);
        let mut page = note_page(1)?;
        let graph = page.take_clean_topology()?.expect("clean topology");
        let need = page.paste_plan(&graph, &paste)?.expect("plan").need;
        page.store_clean_topology(graph);
        let bytes = page.encode_update_v1()?;
        assert!(
            page.paste_leaves_direct_with_limit(&paste, 10, need - 1)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, bytes);
        assert!(
            page.paste_leaves_direct_with_limit(&paste, 10, need)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        Ok(())
    }
}
