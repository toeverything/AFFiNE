use std::collections::{HashMap, hash_map::Entry};

use y_octo::{
    Any, SessionCommit, SessionReadValue, SessionTxOrigin, SessionValue, StateVector,
    TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{DocError, DocResult, read::TextAlign, schema::BlockSpec};

use super::{PageCommit, PageDocSession, SelectionSnapshot, block_target, insertion_marks_at};

#[cfg(test)]
std::thread_local! {
    pub(super) static CHILD_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A property write: block ID, `prop:*` key, and scalar value.
pub type PropWrite<'a> = (&'a str, &'a str, SessionValue);

/// A mark write: block ID, text property, UTF-16 start and length, and marks.
pub type FormatWrite<'a> = (&'a str, &'a str, u64, u64, TextAttributes);

/// The live text of a property and the offsets where a mark can start or end.
struct TextBounds {
    target: TypeTarget,
    len: u64,
    /// The offsets between the two halves of a surrogate pair, in ascending order.
    inside_pairs: Vec<u64>,
}

fn writes_marks((_, _, _, len, attrs): &FormatWrite<'_>) -> bool {
    *len > 0 && !attrs.is_empty()
}

/// Whether `clocks` new items and `splits` item splits fit in the document. Each stored item has
/// at least one clock, so the sum of all clocks is an upper bound for the stored items.
fn format_fits(state: &StateVector, client: u64, clocks: u64, splits: u64, limit: u64) -> bool {
    let items = state
        .iter()
        .try_fold(clocks, |sum, (_, clock)| sum.checked_add(*clock))
        .and_then(|sum| sum.checked_add(splits));
    state.get(&client).checked_add(clocks).is_some() && items.is_some_and(|items| items <= limit)
}

impl PageDocSession {
    /// Add a typed block of a supported flavour with all BlockSuite default properties populated.
    /// If `parent_id` is `Some`, appends `block_id` to `parent.sys:children` (or inserts at `index`).
    pub fn add_block(
        &mut self,
        block_id: impl Into<String>,
        spec: BlockSpec,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        let entries = spec.into_yblock_entries(&block_id);
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    pub(super) fn insert_block(
        &mut self,
        block_id: String,
        entries: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if self
            .session
            .get_map_value(&self.blocks_target, &block_id)
            .ok()
            .flatten()
            .is_some()
        {
            return Err(DocError::InvalidState(format!(
                "duplicate block id: {block_id}"
            )));
        }
        let mut index_had_dups = false;
        if let Some(pid) = parent_id {
            let parent_target = TypeTarget::Path(TypePath::root("blocks").key(pid));
            let children_val = self
                .session
                .get_map_value(&parent_target, "sys:children")
                .map_err(|_| DocError::BlockNotFound(pid.to_string()))?;
            let Some(SessionReadValue::Array(_)) = children_val else {
                return Err(DocError::BlockNotFound(pid.to_string()));
            };
            if let Some(idx) = index {
                let (unique, had_dups) = self.unique_children_with_dups(pid)?;
                index_had_dups = had_dups;
                if idx > unique.len() as u64 {
                    return Err(DocError::Codec(y_octo::JwstCodecError::IndexOutOfBound(
                        idx,
                    )));
                }
            }
        }

        self.advance_time(now_ms)?;
        // Writes that fail part way leave the graph out of date, so the graph returns only
        // after all writes.
        let graph = self.tx_child_graph.take();
        let keeps_graph = !entries.iter().any(|(key, value)| {
            key == "sys:children" && !matches!(value, SessionValue::Array(v) if v.is_empty())
        });
        let graph_entry = graph.filter(|_| keeps_graph).map(|g| (g, block_id.clone()));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        self.session.map_set(
            &self.blocks_target,
            block_id.clone(),
            SessionValue::Map(entries),
        )?;
        if let Some(pid) = parent_id {
            let children_target =
                TypeTarget::Path(TypePath::root("blocks").key(pid).key("sys:children"));
            let child_val = vec![SessionValue::Any(Any::String(block_id))];
            match index {
                Some(idx) => {
                    if index_had_dups {
                        self.dedup_children_in_tx(pid)?;
                    }
                    self.session
                        .array_insert(&children_target, idx, child_val)?;
                }
                None => {
                    self.session.array_push(&children_target, child_val)?;
                }
            }
        }
        if let Some((mut graph, id)) = graph_entry
            && graph.add_block(&id, parent_id, index)
        {
            self.tx_child_graph.replace(Some(graph));
        }
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Move an existing child block to a new index within `parent_id`'s `sys:children`.
    pub fn reorder_child(
        &mut self,
        parent_id: &str,
        child_id: &str,
        new_index: u64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.clear_tx_child_graph();
        let (unique, had_dups) = self.unique_children_with_dups(parent_id)?;
        let old_pos = unique
            .iter()
            .position(|s| s == child_id)
            .ok_or_else(|| DocError::BlockNotFound(child_id.to_string()))?;
        let clamped_index = new_index.min((unique.len().saturating_sub(1)) as u64);

        self.advance_time(now_ms)?;
        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(parent_id).key("sys:children"));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        if had_dups {
            self.dedup_children_in_tx(parent_id)?;
        }
        self.session
            .array_remove(&children_target, old_pos as u64, 1)?;
        self.session.array_insert(
            &children_target,
            clamped_index,
            vec![SessionValue::Any(Any::String(child_id.to_string()))],
        )?;
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Insert text into a block's `Y.Text` property (e.g. `"prop:text"` or `"prop:title"`).
    pub fn insert_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        text: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_insert(&target, index, text)?;
        Ok(self.record_commit(commit))
    }

    /// Remove a UTF-16 range from a block's `Y.Text` property.
    pub fn remove_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_remove(&target, index, len)?;
        Ok(self.record_text_change(commit, block_id, prop_key, true, now_ms))
    }

    /// Apply formatting attributes to a range in a block's `Y.Text` property.
    pub fn format_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_format(&target, index, len, attrs)?;
        Ok(self.record_commit(commit))
    }

    /// Set scalar block properties, then format text ranges, in one undo step.
    ///
    /// The direct path makes no validation copy, and `prop:textAlign` is the only property that it
    /// writes. It reads and checks every target before the first write. If a check fails, the same
    /// writes run through [`Self::structural_edit`].
    pub fn format_text_and_props(
        &mut self,
        props: &[PropWrite<'_>],
        formats: &[FormatWrite<'_>],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let Some(texts) = self.direct_format_targets(props, formats, u32::MAX.into()) else {
            return self.structural_edit(now_ms, |page| {
                for (id, key, value) in props {
                    page.set_block_prop(id, *key, value.clone(), now_ms)?;
                }
                for (id, key, index, len, attrs) in formats {
                    page.format_text(id, key, *index, *len, attrs.clone(), now_ms)?;
                }
                Ok(())
            });
        };
        if props.is_empty() && !formats.iter().any(writes_marks) {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(None);
        }
        self.run_direct_undo_step(now_ms, None, |session, _| {
            for (id, key, value) in props {
                session.map_set(&block_target(id), (*key).to_owned(), value.clone())?;
            }
            for format in formats.iter().filter(|format| writes_marks(format)) {
                let (id, key, index, len, attrs) = format;
                session.text_format(&texts[&(*id, *key)].target, *index, *len, attrs.clone())?;
            }
            Ok(())
        })
    }

    /// Find the text of each format when the document accepts every write. Reads only.
    fn direct_format_targets<'a>(
        &self,
        props: &[PropWrite<'_>],
        formats: &'a [FormatWrite<'_>],
        item_limit: u64,
    ) -> Option<HashMap<(&'a str, &'a str), TextBounds>> {
        if self.session.client_required()
            || self.session.tx_depth() != 0
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
        {
            return None;
        }
        for (id, key, value) in props {
            // A shared type under the key can be the target of a later format.
            if *key != "prop:textAlign"
                || !matches!(
                    value,
                    SessionValue::Any(Any::String(align)) if TextAlign::parse(align).is_some()
                )
                || !self.is_block_map(id)
                || !matches!(
                    self.session.get_map_value(&block_target(id), key),
                    Ok(None | Some(SessionReadValue::Any(_)))
                )
            {
                return None;
            }
        }

        let mut texts = HashMap::new();
        let mut clocks = props.len() as u64;
        let mut splits = 0_u64;
        for format in formats {
            let (id, key, index, len, attrs) = format;
            let text = match texts.entry((*id, *key)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(self.text_bounds(id, key)?),
            };
            if !writes_marks(format) {
                if *index > text.len {
                    return None;
                }
                continue;
            }
            let end = index.checked_add(*len)?;
            if end > text.len
                || [*index, end]
                    .iter()
                    .any(|offset| text.inside_pairs.binary_search(offset).is_ok())
            {
                return None;
            }
            // Each mark adds one item at each end. Each end can split one item.
            clocks = clocks.checked_add((attrs.len() as u64).checked_mul(2)?)?;
            splits = splits.checked_add(2)?;
        }

        let state = StateVector::decode_v1(self.encode_state_vector_v1().ok()?).ok()?;
        format_fits(&state, self.client_id(), clocks, splits, item_limit).then_some(texts)
    }

    fn is_block_map(&self, id: &str) -> bool {
        matches!(
            self.session.get_map_value(&self.blocks_target, id),
            Ok(Some(SessionReadValue::Map(_)))
        )
    }

    fn text_bounds(&self, id: &str, key: &str) -> Option<TextBounds> {
        if !self.is_block_map(id) {
            return None;
        }
        let Ok(Some(SessionReadValue::Text(text_id))) =
            self.session.get_map_value(&block_target(id), key)
        else {
            return None;
        };
        let target = TypeTarget::Identity(text_id);
        let mut len = 0_u64;
        let mut inside_pairs = Vec::new();
        for op in self.session.read_text_delta(&target).ok()? {
            match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(text),
                    ..
                } => {
                    for ch in text.chars() {
                        if ch.len_utf16() == 2 {
                            inside_pairs.push(len + 1);
                        }
                        len += ch.len_utf16() as u64;
                    }
                }
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(values),
                    ..
                } => len += values.len() as u64,
                _ => return None,
            }
        }
        // The delta omits content that it cannot show, and then its offsets are not exact.
        (self.session.read_text_len(&target).ok()? == len).then_some(TextBounds {
            target,
            len,
            inside_pairs,
        })
    }

    /// Apply a raw delta to a block's `Y.Text` property.
    pub fn apply_text_delta(
        &mut self,
        block_id: &str,
        prop_key: &str,
        delta: &[TextDeltaOp],
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_apply_delta(&target, delta)?;
        let deleted = delta
            .iter()
            .any(|op| matches!(op, TextDeltaOp::Delete { .. }));
        Ok(self.record_text_change(commit, block_id, prop_key, deleted, now_ms))
    }

    /// Splice a UTF-16 range on an existing `Y.Text` target via a single tracked
    /// `text_apply_delta` without calling `structural_edit`, preserving the 500 ms undo
    /// merge window and applying [`insertion_marks_at`] so typing never leaks into adjacent
    /// `"code"`, `"link"`, `"reference"`, `"latex"`, `"footnote"`, or `"mention"` runs.
    pub(crate) fn splice_live_text(
        &mut self,
        target: &TypeTarget,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let len = self.session.read_text_len(target)?;
        let start = utf16_start.min(len);
        let del = utf16_delete_len.min(len.saturating_sub(start));
        if del == 0 && insert.is_empty() {
            return Ok(None);
        }
        let mut ops = Vec::with_capacity(3);
        if start > 0 {
            ops.push(TextDeltaOp::Retain {
                retain: start,
                format: None,
            });
        }
        if del > 0 {
            ops.push(TextDeltaOp::Delete { delete: del });
        }
        if !insert.is_empty() {
            let existing_delta = self.session.read_text_delta(target)?;
            let marks = insertion_marks_at(&existing_delta, start);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(insert.to_string()),
                format: (!marks.is_empty()).then_some(marks),
            });
        }
        self.advance_time(now_ms)?;
        let commit = self.session.text_apply_delta(target, &ops)?;
        Ok(self.record_commit(commit))
    }

    /// Set a scalar or nested property on a block (`prop:*`).
    pub fn set_block_prop(
        &mut self,
        block_id: &str,
        prop_key: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms)?;
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let commit = self.session.map_set(&target, prop_key.into(), value)?;
        Ok(self.record_commit(commit))
    }

    /// Resize an `affine:image` block (`prop:width` and `prop:height`) in one tracked undo step.
    pub fn set_image_size(
        &mut self,
        block_id: &str,
        width: f64,
        height: f64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let w = width.round().max(1.0);
        let h = height.round().max(1.0);
        let id = block_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let target = TypeTarget::Path(TypePath::root("blocks").key(&id));
            page.session.map_set(
                &target,
                "prop:width".to_string(),
                SessionValue::Any(Any::Float64(w.into())),
            )?;
            page.session.map_set(
                &target,
                "prop:height".to_string(),
                SessionValue::Any(Any::Float64(h.into())),
            )?;
            Ok(())
        })
    }

    /// Set `prop:caption` as an untrimmed `Any::String` (including `""` when cleared),
    /// coalescing within the 500 ms undo capture window.
    pub fn set_block_caption(
        &mut self,
        block_id: &str,
        caption: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let value = SessionValue::Any(Any::String(caption.to_string()));
        self.set_block_prop(block_id, "prop:caption", value, now_ms)
    }

    /// The `sys:flavour` of block `id`, empty when the block has none.
    pub(super) fn block_flavour(&self, id: &str) -> DocResult<String> {
        match self.session.get_map_value(&block_target(id), "sys:flavour") {
            Ok(Some(SessionReadValue::Any(Any::String(f)))) => Ok(f),
            Ok(_) => Ok(String::new()),
            Err(_) => Err(DocError::BlockNotFound(id.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue, StateVector, TextAttributes, TextDeltaOp, TextInsert};

    use super::{CHILD_SCANS, FormatWrite, PropWrite, format_fits};
    use crate::{
        DocResult,
        schema::{BlockSpec, ParagraphType},
        session::{PageCommit, PageDocSession, block_target},
    };

    const TEXT: &str = "prop:text";
    const ALIGN: &str = "prop:textAlign";

    fn marks(keys: &[&str]) -> TextAttributes {
        keys.iter().map(|k| ((*k).to_owned(), Any::True)).collect()
    }

    fn string(value: &str) -> SessionValue {
        SessionValue::Any(Any::String(value.into()))
    }

    /// `p1` holds a surrogate pair at offset 1, `p2` a bold run and an alignment, and `p3` an
    /// embed at offset 2.
    fn seed() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("format-page", 1)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 1)?;
        for (id, text) in [("p1", "a🦀hello"), ("p2", "second line"), ("p3", "abcd")] {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            };
            page.add_block(id, spec, Some("note"), None, 1)?;
        }
        page.format_text("p2", TEXT, 2, 4, marks(&["bold"]), 1)?;
        page.set_block_prop("p2", ALIGN, string("left"), 1)?;
        let embed = [
            TextDeltaOp::Retain {
                retain: 2,
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::Integer(1)]),
                format: None,
            },
        ];
        page.apply_text_delta("p3", TEXT, &embed, 1)?;
        Ok(page)
    }

    fn load(base: &[u8], client: u64) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("format-page", client)?;
        page.apply_remote_update_v1(base)?;
        Ok(page)
    }

    fn structural(
        page: &mut PageDocSession,
        props: &[PropWrite<'_>],
        formats: &[FormatWrite<'_>],
        now: u64,
    ) -> DocResult<PageCommit> {
        page.structural_edit(now, |page| {
            for (id, key, value) in props {
                page.set_block_prop(id, *key, value.clone(), now)?;
            }
            for (id, key, index, len, attrs) in formats {
                page.format_text(id, key, *index, *len, attrs.clone(), now)?;
            }
            Ok(())
        })
    }

    fn assert_same_commit(a: &PageCommit, b: &PageCommit, label: &str) {
        let [a, b] = [a, b].map(|commit| {
            let mut commit = commit.clone();
            if let Some(commit) = &mut commit {
                commit
                    .changed
                    .sort_by_cached_key(|change| format!("{:?}", change.identity));
            }
            commit
        });
        assert_eq!(a, b, "{label}");
    }

    #[test]
    fn direct_format_matches_structural_edit_history_and_remote_replay() -> DocResult {
        let base = seed()?.encode_update_v1()?;
        let bold = || marks(&["bold"]);
        let clear = || TextAttributes::from([("bold".to_owned(), Any::Null)]);
        let link =
            || TextAttributes::from([("link".to_owned(), Any::String("https://a.b".into()))]);
        let cases: Vec<(&str, Vec<PropWrite<'_>>, Vec<FormatWrite<'_>>)> = vec![
            ("one mark", vec![], vec![("p1", TEXT, 3, 2, bold())]),
            ("beside a pair", vec![], vec![("p1", TEXT, 1, 2, bold())]),
            (
                "two marks",
                vec![],
                vec![("p1", TEXT, 0, 8, marks(&["bold", "italic"]))],
            ),
            ("over a run", vec![], vec![("p2", TEXT, 0, 11, bold())]),
            ("clear a run", vec![], vec![("p2", TEXT, 0, 11, clear())]),
            ("present mark", vec![], vec![("p2", TEXT, 2, 4, bold())]),
            (
                "several blocks and the title",
                vec![],
                vec![
                    ("root", "prop:title", 0, 1, bold()),
                    ("p1", TEXT, 3, 5, bold()),
                    ("p2", TEXT, 0, 4, bold()),
                ],
            ),
            (
                "ranges in one block",
                vec![],
                vec![("p2", TEXT, 0, 3, link()), ("p2", TEXT, 7, 4, link())],
            ),
            ("over an embed", vec![], vec![("p3", TEXT, 1, 3, bold())]),
            ("before an embed", vec![], vec![("p3", TEXT, 0, 2, bold())]),
            ("after an embed", vec![], vec![("p3", TEXT, 3, 2, bold())]),
            (
                "one alignment",
                vec![("p1", ALIGN, string("center"))],
                vec![],
            ),
            (
                "several alignments",
                vec![
                    ("p1", ALIGN, string("right")),
                    ("p2", ALIGN, string("right")),
                ],
                vec![],
            ),
            (
                "same alignment",
                vec![("p2", ALIGN, string("left"))],
                vec![],
            ),
            (
                "alignment and link",
                vec![
                    ("p1", ALIGN, string("center")),
                    ("p2", ALIGN, string("center")),
                ],
                vec![("p1", TEXT, 3, 5, link()), ("p2", TEXT, 0, 6, link())],
            ),
            (
                "empty range beside a full one",
                vec![],
                vec![("p1", TEXT, 0, 0, bold()), ("p2", TEXT, 0, 2, bold())],
            ),
        ];
        for (name, props, formats) in &cases {
            for warm in [false, true] {
                let label = format!("{name}, warm {warm}");
                let mut direct = load(&base, 3)?;
                let mut reference = load(&base, 3)?;
                let mut peers = [load(&base, 4)?, load(&base, 4)?];
                for page in [&mut direct, &mut reference] {
                    page.read_page_snapshot()?;
                    if warm {
                        page.structural_edit(5, |_| Ok(()))?;
                    }
                }
                let limit = u32::MAX.into();
                assert!(
                    direct
                        .direct_format_targets(props, formats, limit)
                        .is_some(),
                    "{label}"
                );

                let ours = direct.format_text_and_props(props, formats, 10)?;
                let theirs = structural(&mut reference, props, formats, 10)?;
                assert_eq!(ours.is_some(), *name != "present mark", "{label}");
                assert_eq!(direct.has_validation_shadow(), warm, "{label}");
                assert_same_commit(&ours, &theirs, &label);
                let mut steps = vec![(ours, theirs)];
                for redo in [false, true] {
                    let step = |page: &mut PageDocSession| {
                        if redo { page.redo() } else { page.undo() }
                    };
                    steps.push((step(&mut direct)?, step(&mut reference)?));
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                    assert_eq!(
                        direct.read_page_snapshot()?,
                        reference.read_page_snapshot()?
                    );
                }
                let next = [("p2", TEXT, 1, 3, marks(&["code"]))];
                steps.push((
                    direct.format_text_and_props(&[], &next, 20)?,
                    structural(&mut reference, &[], &next, 20)?,
                ));
                let edit = |page: &mut PageDocSession| {
                    page.structural_edit(30, |page| {
                        page.insert_text("p1", TEXT, 0, "x", 30)?;
                        Ok(())
                    })
                };
                steps.push((edit(&mut direct)?, edit(&mut reference)?));
                for (ours, theirs) in &steps {
                    assert_same_commit(ours, theirs, &label);
                    for (peer, commit) in peers.iter_mut().zip([ours, theirs]) {
                        if let Some(commit) = commit {
                            peer.apply_remote_update_v1(&commit.update)?;
                        }
                    }
                }
                let snapshot = direct.read_page_snapshot()?;
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                assert_eq!(snapshot, reference.read_page_snapshot()?, "{label}");
                let [ours, theirs] = &peers;
                assert_eq!(ours.encode_update_v1()?, theirs.encode_update_v1()?);
                assert_eq!(ours.read_page_snapshot()?, snapshot, "{label}");
            }
        }
        Ok(())
    }

    #[test]
    fn empty_format_splits_the_undo_capture_like_a_structural_edit() -> DocResult {
        let base = seed()?.encode_update_v1()?;
        let batches: [&[FormatWrite<'_>]; 3] = [
            &[],
            &[("p1", TEXT, 3, 0, marks(&["bold"]))],
            &[("p1", TEXT, 3, 2, TextAttributes::new())],
        ];
        for formats in batches {
            let mut direct = load(&base, 3)?;
            let mut reference = load(&base, 3)?;
            for page in [&mut direct, &mut reference] {
                page.insert_text("p1", TEXT, 0, "x", 10)?;
            }
            assert!(direct.format_text_and_props(&[], formats, 11)?.is_none());
            assert!(structural(&mut reference, &[], formats, 11)?.is_none());
            assert!(!direct.has_validation_shadow());
            for page in [&mut direct, &mut reference] {
                page.insert_text("p1", TEXT, 1, "y", 12)?;
            }
            for text in ["xa🦀hello", "a🦀hello"] {
                let ours = direct.undo()?;
                let theirs = reference.undo()?;
                assert_same_commit(&ours, &theirs, text);
                assert_eq!(direct.read_editable_text("p1")?.0.plain, text);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
            }
            assert!(!direct.can_undo() && !reference.can_undo());
        }
        Ok(())
    }

    #[test]
    fn refused_format_reads_only_and_falls_back_to_a_structural_edit() -> DocResult {
        let mut raw = seed()?;
        let blocks = raw.blocks_target().clone();
        let inner = raw.inner_mut();
        inner.map_set(&blocks, "scalar".into(), string("no block"))?;
        inner.map_set(&block_target("p2"), "prop:plain".into(), string("no text"))?;
        let nested = SessionValue::Map(Vec::new());
        inner.map_set(&block_target("p3"), ALIGN.into(), nested)?;
        let base = raw.encode_update_v1()?;

        let bold = || marks(&["bold"]);
        let align = |id| vec![(id, ALIGN, string("center"))];
        let cases: Vec<(&str, Vec<PropWrite<'_>>, Vec<FormatWrite<'_>>)> = vec![
            ("start in a pair", vec![], vec![("p1", TEXT, 2, 3, bold())]),
            ("end in a pair", vec![], vec![("p1", TEXT, 0, 2, bold())]),
            ("past the end", vec![], vec![("p1", TEXT, 3, 99, bold())]),
            ("overflow", vec![], vec![("p1", TEXT, 3, u64::MAX, bold())]),
            (
                "empty past the end",
                vec![],
                vec![("p1", TEXT, 99, 0, bold())],
            ),
            (
                "system key",
                vec![("p1", "sys:version", string("2"))],
                vec![],
            ),
            (
                "shared value",
                vec![("p1", ALIGN, SessionValue::Array(Vec::new()))],
                vec![],
            ),
            (
                "shared alignment property",
                vec![("p3", ALIGN, string("center"))],
                vec![],
            ),
            (
                "other property",
                vec![("p1", "prop:type", string("h1"))],
                vec![],
            ),
            (
                "unknown alignment",
                vec![("p1", ALIGN, string("justify"))],
                vec![],
            ),
            (
                "alignment without a string",
                vec![("p1", ALIGN, SessionValue::Any(Any::True))],
                vec![],
            ),
            (
                "property over the text",
                vec![("p1", TEXT, string("x"))],
                vec![("p1", TEXT, 0, 1, bold())],
            ),
            ("missing block", align("missing"), vec![]),
            ("scalar block", align("scalar"), vec![]),
            (
                "text of a missing block",
                align("p1"),
                vec![("missing", TEXT, 0, 1, bold())],
            ),
            (
                "text of a scalar block",
                vec![],
                vec![("scalar", TEXT, 0, 1, bold())],
            ),
            (
                "missing text",
                vec![],
                vec![("p2", "prop:none", 0, 1, bold())],
            ),
            (
                "scalar text",
                vec![],
                vec![("p2", "prop:plain", 0, 1, bold())],
            ),
            ("raw write", align("p1"), vec![]),
            ("failed update", align("p1"), vec![]),
        ];
        for (name, props, formats) in &cases {
            let prepare = || -> DocResult<PageDocSession> {
                let mut page = load(&base, 3)?;
                match *name {
                    "raw write" => {
                        let _ = page.inner_mut();
                    }
                    "failed update" => {
                        assert!(page.apply_remote_update_v1(&[0xff]).is_err());
                    }
                    _ => {}
                }
                Ok(page)
            };
            let mut page = prepare()?;
            let mut reference = prepare()?;
            let before = page.encode_update_v1()?;
            let commits = page.local_commits();
            assert!(
                page.direct_format_targets(props, formats, u32::MAX.into())
                    .is_none(),
                "{name}"
            );
            assert_eq!(page.encode_update_v1()?, before, "{name}");
            assert_eq!(page.local_commits(), commits, "{name}");
            assert!(!page.can_undo() && !page.has_validation_shadow(), "{name}");

            let ours = page.format_text_and_props(props, formats, 10);
            let theirs = structural(&mut reference, props, formats, 10);
            match (ours, theirs) {
                (Ok(ours), Ok(theirs)) => assert_same_commit(&ours, &theirs, name),
                (Err(ours), Err(theirs)) => {
                    assert_eq!(format!("{ours:?}"), format!("{theirs:?}"), "{name}");
                    assert_eq!(page.encode_update_v1()?, before, "{name}");
                }
                other => panic!("{name}: {other:?}"),
            }
            assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
        }
        Ok(())
    }

    #[test]
    fn direct_format_needs_room_for_each_item_and_clock() -> DocResult {
        let page = seed()?;
        let props = [("p1", ALIGN, string("center"))];
        let formats = [("p2", TEXT, 1, 3, marks(&["bold", "italic"]))];
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        let used: u64 = state.iter().map(|(_, clock)| *clock).sum();
        // One property, two marks at two ends, and two splits.
        for (limit, fits) in [(used + 6, false), (used + 7, true)] {
            let targets = page.direct_format_targets(&props, &formats, limit);
            assert_eq!(targets.is_some(), fits);
        }
        let limit = u64::MAX;
        for (clock, fits) in [(u64::MAX - 5, true), (u64::MAX - 4, false)] {
            let mut state = StateVector::default();
            state.set_max(7, clock);
            assert_eq!(format_fits(&state, 7, 5, 0, limit), fits);
        }
        Ok(())
    }

    #[test]
    fn direct_format_keeps_the_child_graph_without_a_child_scan() -> DocResult {
        let base = seed()?.encode_update_v1()?;
        for hot in [false, true] {
            let mut page = load(&base, 3)?;
            if hot {
                let graph = page.build_child_graph(true)?;
                page.clean_topology.replace(Some(graph));
            }
            let scans = CHILD_SCANS.get();
            let props = [("p1", ALIGN, string("center"))];
            let formats = [("p2", TEXT, 0, 4, marks(&["italic"]))];
            assert!(page.format_text_and_props(&props, &formats, 10)?.is_some());
            assert_eq!(page.has_clean_topology(), hot);
            assert_eq!(CHILD_SCANS.get(), scans);
            assert!(!page.has_validation_shadow());
        }
        Ok(())
    }

    #[test]
    fn format_in_an_open_structural_edit_joins_its_undo_step() -> DocResult {
        let base = seed()?.encode_update_v1()?;
        let mut page = load(&base, 3)?;
        let before = page.read_page_snapshot()?;
        let formats = [("p1", TEXT, 0, 2, marks(&["bold"]))];
        page.structural_edit(10, |page| {
            page.insert_text("p1", TEXT, 0, "x", 10)?;
            assert!(page.format_text_and_props(&[], &formats, 10)?.is_none());
            Ok(())
        })?;
        assert_ne!(page.read_page_snapshot()?, before);
        page.undo()?;
        assert_eq!(page.read_page_snapshot()?, before);
        assert!(!page.can_undo());
        Ok(())
    }
}
