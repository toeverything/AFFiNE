use y_octo::{Any, SessionReadValue, SessionValue, StateVector, TypeTarget};

use crate::{
    DocError, DocResult,
    read::DirectTopologyHint,
    schema::{BlockSpec, ListType, ParagraphType},
};

#[cfg(test)]
use super::{HistoryGroupId, ResolvedSelection};
use super::{PageCommit, PageDocSession, block_target, child_values, children_target};

enum DirectConvert {
    Committed(PageCommit),
    Fallback,
}

/// A text range to remove from the block `id`, and the dividers to insert beside it.
struct DividerInsert<'a> {
    id: &'a str,
    parent: &'a str,
    /// The slot of `id` in `parent`.
    index: usize,
    /// The UTF-16 offset and length of the text to remove.
    strip: Option<(u64, u64)>,
    divider_id: &'a str,
    /// The slot of the new divider: before or after `id`.
    at: usize,
    /// An empty paragraph to add after the divider.
    trailing_id: Option<&'a str>,
}

fn empty_paragraph() -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: String::new(),
    }
}

/// `true` when `entries` holds the four `sys:*` fields and `props`, all without content.
fn is_empty_leaf(entries: &[(String, SessionValue)], props: &[&str]) -> bool {
    let sys = ["sys:id", "sys:flavour", "sys:version", "sys:children"];
    entries.len() == sys.len() + props.len()
        && entries
            .iter()
            .zip(sys.iter().chain(props))
            .all(|((key, value), expected)| {
                key == expected
                    && match (key.as_str(), value) {
                        ("sys:children", SessionValue::Array(values)) => values.is_empty(),
                        ("prop:text", SessionValue::Text(delta)) => delta.is_empty(),
                        ("sys:children" | "prop:text", _) => false,
                        (_, value) => matches!(value, SessionValue::Any(_)),
                    }
            })
}

impl PageDocSession {
    pub fn convert_block_flavour(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.convert_with_initial_order(id, replacement_id, spec, 1, now_ms)
    }

    /// A typed numbered prefix supplies its starting order when no numbered sibling precedes it.
    pub fn convert_markdown_block(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let initial = match &spec {
            BlockSpec::List { order: Some(n), .. } => *n,
            _ => 1,
        };
        self.convert_with_initial_order(id, replacement_id, spec, initial, now_ms)
    }

    /// Remove a typed Markdown prefix and convert the block in one undo step.
    pub fn remove_prefix_and_convert_markdown_block(
        &mut self,
        id: &str,
        prefix_end: u64,
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.remove_text_and_convert_block(id, (0, prefix_end), replacement_id, spec, now_ms)
    }

    /// Remove a UTF-16 `(offset, length)` range of text and convert the block in one undo step.
    pub fn remove_text_and_convert_block(
        &mut self,
        id: &str,
        range: (u64, u64),
        replacement_id: &str,
        spec: BlockSpec,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        match self.try_remove_text_and_convert_direct(id, range, &spec, now_ms, u32::MAX.into())? {
            DirectConvert::Committed(commit) => Ok(commit),
            DirectConvert::Fallback => self.structural_edit(now_ms, |page| {
                page.remove_text(id, "prop:text", range.0, range.1, now_ms)?;
                page.convert_markdown_block(id, replacement_id, spec, now_ms)?;
                Ok(())
            }),
        }
    }

    fn try_remove_text_and_convert_direct(
        &mut self,
        id: &str,
        (start, len): (u64, u64),
        spec: &BlockSpec,
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<DirectConvert> {
        if self.requires_structural_edit() {
            return Ok(DirectConvert::Fallback);
        }
        let Some((block, target_type, same_type)) = self.same_flavour_type(id, spec)? else {
            return Ok(DirectConvert::Fallback);
        };
        if !self.verify_mounted_in_clean_topology(id)? {
            return Ok(DirectConvert::Fallback);
        }
        let Some(SessionReadValue::Text(text)) = self.session.get_map_value(&block, "prop:text")?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let text = TypeTarget::Identity(text);
        if !self.can_remove_text_range(&text, start, len)? {
            return Ok(DirectConvert::Fallback);
        }
        if len == 0 && same_type {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(DirectConvert::Committed(None));
        }
        // The removal can split two items. The type change can add one item.
        if !self.markdown_write_fits(0, 3, 1, item_limit)? {
            return Ok(DirectConvert::Fallback);
        }
        let commit = self.run_direct_undo_step(now_ms, None, |session, _| {
            if len > 0 {
                session.text_remove(&text, start, len)?;
            }
            if !same_type {
                session.map_set(
                    &block,
                    "prop:type".to_owned(),
                    SessionValue::Any(Any::String(target_type.to_owned())),
                )?;
            }
            Ok(())
        })?;
        Ok(DirectConvert::Committed(commit))
    }

    /// Remove the typed prefix and insert a divider before the paragraph in one undo step.
    pub fn insert_markdown_divider(
        &mut self,
        id: &str,
        parent: &str,
        slot: usize,
        prefix_end: u64,
        divider_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let edit = DividerInsert {
            id,
            parent,
            index: slot,
            strip: Some((0, prefix_end)),
            divider_id,
            at: slot,
            trailing_id: None,
        };
        self.insert_divider(&edit, now_ms)
    }

    /// Remove an optional UTF-16 `(offset, length)` range of text from the block at `slot` and
    /// insert a divider after the block in one undo step. `trailing_id` adds an empty paragraph
    /// after the divider.
    pub fn insert_divider_after(
        &mut self,
        id: &str,
        (parent, slot): (&str, usize),
        strip: Option<(u64, u64)>,
        divider_id: &str,
        trailing_id: Option<&str>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let at = slot
            .checked_add(1)
            .ok_or_else(|| DocError::InvalidState(format!("slot {slot} is too large")))?;
        let edit = DividerInsert {
            id,
            parent,
            index: slot,
            strip,
            divider_id,
            at,
            trailing_id,
        };
        self.insert_divider(&edit, now_ms)
    }

    fn insert_divider(&mut self, edit: &DividerInsert<'_>, now_ms: u64) -> DocResult<PageCommit> {
        match self.try_insert_divider_direct(edit, now_ms, u32::MAX.into())? {
            DirectConvert::Committed(commit) => Ok(commit),
            DirectConvert::Fallback => self.structural_edit(now_ms, |page| {
                if let Some((start, len)) = edit.strip {
                    page.remove_text(edit.id, "prop:text", start, len, now_ms)?;
                }
                let parent = Some(edit.parent);
                let at = edit.at as u64;
                page.add_block(
                    edit.divider_id,
                    BlockSpec::Divider,
                    parent,
                    Some(at),
                    now_ms,
                )?;
                if let Some(id) = edit.trailing_id {
                    page.add_block(id, empty_paragraph(), parent, Some(at + 1), now_ms)?;
                }
                Ok(())
            }),
        }
    }

    fn try_insert_divider_direct(
        &mut self,
        edit: &DividerInsert<'_>,
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<DirectConvert> {
        let &DividerInsert {
            id,
            parent,
            index,
            strip,
            divider_id,
            at,
            trailing_id,
        } = edit;
        if self.requires_structural_edit() || parent == id || trailing_id == Some(divider_id) {
            return Ok(DirectConvert::Fallback);
        }
        for fresh in [Some(divider_id), trailing_id].into_iter().flatten() {
            if fresh.is_empty()
                || fresh == id
                || fresh == parent
                || self
                    .session
                    .get_map_value(&self.blocks_target, fresh)?
                    .is_some()
            {
                return Ok(DirectConvert::Fallback);
            }
        }
        let Some(SessionReadValue::Map(block)) =
            self.session.get_map_value(&self.blocks_target, id)?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let mut removal = None;
        if let Some((start, len)) = strip {
            let Some(SessionReadValue::Text(text)) = self
                .session
                .get_map_value(&TypeTarget::Identity(block), "prop:text")?
            else {
                return Ok(DirectConvert::Fallback);
            };
            let text = TypeTarget::Identity(text);
            if !self.can_remove_text_range(&text, start, len)? {
                return Ok(DirectConvert::Fallback);
            }
            removal = (len > 0).then_some((text, start, len));
        }
        let divider = BlockSpec::Divider.into_yblock_entries(divider_id);
        let trailing = trailing_id.map(|id| (id, empty_paragraph().into_yblock_entries(id)));
        // A divider map, its four fields, and its child reference use six clocks. An empty
        // paragraph map, its seven fields, and its child reference use nine clocks.
        // Allow two splits in the text and two splits in the child list for each block.
        let (types, items, clocks) = if trailing.is_some() {
            (5, 21, 15)
        } else {
            (2, 10, 6)
        };
        if !is_empty_leaf(&divider, &[])
            || !trailing.as_ref().is_none_or(|(_, entries)| {
                is_empty_leaf(entries, &["prop:type", "prop:text", "prop:collapsed"])
            })
            || !self.markdown_write_fits(types, items, clocks, item_limit)?
        {
            return Ok(DirectConvert::Fallback);
        }

        let Some(SessionReadValue::Map(parent_map)) =
            self.session.get_map_value(&self.blocks_target, parent)?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let Some(SessionReadValue::Array(children)) = self
            .session
            .get_map_value(&TypeTarget::Identity(parent_map), "sys:children")?
        else {
            return Ok(DirectConvert::Fallback);
        };
        let children = TypeTarget::Identity(children);
        let slot = index as u64;
        let graph = self.clean_topology.borrow();
        let scanned;
        // An old reference to a new block ID can give the block another parent. Without proof
        // that no such reference exists, the next read must assemble the full tree.
        let mut single_parents = true;
        let (len, last) = if let Some(graph) = graph.as_ref() {
            let in_graph = |id: &str| graph.is_referenced(id) || graph.children(id).is_some();
            if !graph.is_clean_single_parent()
                || in_graph(divider_id)
                || trailing_id.is_some_and(in_graph)
                || !matches!(graph.parent_slot(id), Ok(found) if found == (parent, slot))
            {
                return Ok(DirectConvert::Fallback);
            }
            let Some(siblings) = graph.children(parent) else {
                return Ok(DirectConvert::Fallback);
            };
            let Some(last) = siblings.last() else {
                return Ok(DirectConvert::Fallback);
            };
            (siblings.len() as u64, last.as_ref())
        } else {
            let (list, had_dups, irregular) = self.scan_children(parent)?;
            if had_dups
                || irregular
                || list.get(index).is_none_or(|value| value != id)
                || list
                    .iter()
                    .any(|value| value == divider_id || Some(value.as_str()) == trailing_id)
            {
                return Ok(DirectConvert::Fallback);
            }
            single_parents = self.snapshot_cache.borrow().proves_single_parents(id);
            scanned = list;
            let Some(last) = scanned.last() else {
                return Ok(DirectConvert::Fallback);
            };
            (scanned.len() as u64, last.as_str())
        };
        let child_is = |at, expected: &str| -> DocResult<bool> {
            Ok(matches!(
                self.session.read_array_at(&children, at)?,
                Some(SessionReadValue::Any(Any::String(value))) if value == expected
            ))
        };
        let added = 1 + u64::from(trailing.is_some());
        if len.checked_add(added).is_none() || (trailing.is_some() && at as u64 != len) {
            return Ok(DirectConvert::Fallback);
        }
        let slots_match = child_is(slot, id)?
            && (slot == len - 1 || child_is(len - 1, last)?)
            && self.session.read_array_at(&children, len)?.is_none();
        drop(graph);
        if !slots_match {
            self.clean_topology.take();
            return Ok(DirectConvert::Fallback);
        }

        let graph = self.clean_topology.take();
        let at = at as u64;
        let before = at == slot;
        let anchor_changed = removal.is_some();
        let inserted_ids: Vec<String> = [Some(divider_id), trailing_id]
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect();
        let origin = (single_parents && self.open_history_group.is_none()).then(|| {
            super::HistorySpliceOrigin::BatchInsert {
                parent_id: parent.to_owned(),
                anchor_id: id.to_owned(),
                inserted_ids: inserted_ids.clone(),
                anchor_changed,
                before,
            }
        });
        let hint = single_parents.then(|| DirectTopologyHint::InsertBatch {
            parent_id: parent.to_owned(),
            anchor_id: id.to_owned(),
            inserted_ids,
            anchor_changed,
            before,
        });
        let commit = self.run_direct_undo_step(now_ms, hint, |session, blocks| {
            if let Some((text, start, len)) = &removal {
                session.text_remove(text, *start, *len)?;
            }
            // Keep each map write before its child insert to preserve the CRDT clock order.
            for (at, (id, entries)) in
                (at..).zip([(divider_id, divider)].into_iter().chain(trailing))
            {
                session.map_set(blocks, id.to_owned(), SessionValue::Map(entries))?;
                session.array_insert(
                    &children,
                    at,
                    vec![SessionValue::Any(Any::String(id.to_owned()))],
                )?;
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
            && let Some(mut graph) = graph
            && graph.add_block(divider_id, Some(parent), Some(at))
            && trailing_id.is_none_or(|id| graph.add_block(id, Some(parent), Some(at + 1)))
        {
            self.store_clean_topology(graph);
        }
        Ok(DirectConvert::Committed(commit))
    }

    fn requires_structural_edit(&self) -> bool {
        self.session.client_required()
            || self.session.tx_depth() != 0
            || self.had_raw_inner_mut
            || self.had_failed_remote_apply
    }

    /// `true` when the text holds only characters and both ends of the range are between them.
    /// An empty range removes no text. It must only start inside the text or at its end.
    fn can_remove_text_range(&self, target: &TypeTarget, start: u64, len: u64) -> DocResult<bool> {
        let text_len = self.session.read_text_len(target)?;
        let Some(end) = start.checked_add(len).filter(|end| *end <= text_len) else {
            return Ok(false);
        };
        if len == 0 {
            return Ok(true);
        }
        let mut offset = 0;
        let mut ends = usize::from(start == 0);
        for ch in self.session.read_text_string(target)?.chars() {
            offset += ch.len_utf16() as u64;
            ends += usize::from(offset == start || offset == end);
        }
        Ok(offset == text_len && ends == 2)
    }

    fn markdown_write_fits(
        &self,
        types: u64,
        items: u64,
        clocks: u64,
        item_limit: u64,
    ) -> DocResult<bool> {
        let state = StateVector::decode_v1(self.encode_state_vector_v1()?)?;
        let sum = state
            .iter()
            .try_fold(0_u64, |sum, (_, clock)| sum.checked_add(*clock));
        Ok(sum.is_some_and(|sum| {
            sum.checked_add(items).is_some_and(|n| n <= item_limit)
                && sum
                    .checked_mul(2)
                    .and_then(|n| n.checked_add(2 + types))
                    .is_some_and(|n| n <= u32::MAX.into())
                && state.get(&self.client_id()).checked_add(clocks).is_some()
        }))
    }

    fn verify_mounted_in_clean_topology(&self, id: &str) -> DocResult<bool> {
        if let Some(graph) = self.clean_topology.borrow().as_ref() {
            if !graph.is_clean_single_parent() {
                return Ok(false);
            }
            graph.parent_slot(id)?;
            return Ok(true);
        }
        let graph = self.build_child_graph(true)?;
        if !graph.is_clean_single_parent() {
            return Ok(false);
        }
        let res = graph.parent_slot(id).map(|_| true);
        if self.session.tx_depth() == 0 {
            self.clean_topology.replace(Some(graph));
        }
        res
    }

    /// The block, its target `prop:type`, and whether the block has that type already. Returns
    /// `None` when the conversion must write more than `prop:type`.
    fn same_flavour_type(
        &self,
        id: &str,
        spec: &BlockSpec,
    ) -> DocResult<Option<(TypeTarget, &'static str, bool)>> {
        let (target_flavour, target_type) = match spec {
            BlockSpec::Paragraph { paragraph_type, .. } => {
                ("affine:paragraph", paragraph_type.as_str())
            }
            BlockSpec::List {
                list_type: list_type @ (ListType::Bulleted | ListType::Toggle),
                checked: false,
                order: None,
                ..
            } => ("affine:list", list_type.as_str()),
            _ => return Ok(None),
        };
        if self.block_flavour(id)? != target_flavour {
            return Ok(None);
        }
        let block = block_target(id);
        let is_list = target_flavour == "affine:list";
        let same_type = match self.session.get_map_value(&block, "prop:type")? {
            None => false,
            Some(SessionReadValue::Any(Any::String(current)))
                if !is_list || (current != "numbered" && current != "todo") =>
            {
                current == target_type
            }
            _ => return Ok(None),
        };
        if is_list
            && (self.session.get_map_value(&block, "prop:checked")?
                != Some(SessionReadValue::Any(Any::False))
                || self.session.get_map_value(&block, "prop:order")?
                    != Some(SessionReadValue::Any(Any::Null)))
        {
            return Ok(None);
        }
        Ok(Some((block, target_type, same_type)))
    }

    fn try_convert_same_flavour_type_direct(
        &mut self,
        id: &str,
        spec: &BlockSpec,
        now_ms: u64,
    ) -> DocResult<DirectConvert> {
        if self.session.tx_depth() > 0 || self.session.client_required() {
            return Ok(DirectConvert::Fallback);
        }
        let Some((block, target_type, same_type)) = self.same_flavour_type(id, spec)? else {
            return Ok(DirectConvert::Fallback);
        };
        if !self.verify_mounted_in_clean_topology(id)? {
            return Ok(DirectConvert::Fallback);
        }
        if same_type {
            self.stop_capturing()?;
            self.advance_time(now_ms)?;
            return Ok(DirectConvert::Committed(None));
        }
        let commit = self.single_map_set_undo_step(
            None,
            id,
            &block,
            "prop:type".to_owned(),
            SessionValue::Any(Any::String(target_type.to_owned())),
            now_ms,
        )?;
        Ok(DirectConvert::Committed(commit))
    }

    fn convert_with_initial_order(
        &mut self,
        id: &str,
        replacement_id: &str,
        spec: BlockSpec,
        initial: i32,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if let DirectConvert::Committed(commit) =
            self.try_convert_same_flavour_type_direct(id, &spec, now_ms)?
        {
            return Ok(commit);
        }
        let accepts_children = matches!(
            spec,
            BlockSpec::Paragraph { .. }
                | BlockSpec::List { .. }
                | BlockSpec::Callout { .. }
                | BlockSpec::Note { .. }
                | BlockSpec::Frame { .. }
                | BlockSpec::EdgelessText { .. }
                | BlockSpec::Page { .. }
        );
        let numbered = matches!(
            spec,
            BlockSpec::List {
                list_type: ListType::Numbered,
                ..
            }
        );
        let old_flavour = self.block_flavour(id)?;
        let same = old_flavour == spec.flavour();
        if !same
            && self
                .session
                .get_map_value(&self.blocks_target, replacement_id)?
                .is_some()
        {
            return Err(DocError::InvalidState(
                "replacement id must be fresh".into(),
            ));
        }
        let topology = if !same || numbered {
            Some(self.with_child_graph(true, |g| {
                let (old_children, _) = if same {
                    (Vec::new(), false)
                } else {
                    self.children_in(g, id)?
                };
                let (parent, slot) = g.parent_slot(id)?;
                Ok((old_children, parent.to_owned(), slot, g.had_dups(parent)))
            })?)
        } else {
            if self.session.tx_depth() > 0 || !self.verify_mounted_in_clean_topology(id)? {
                self.with_child_graph(true, |g| g.parent_slot(id).map(|_| ()))?;
            }
            None
        };
        self.structural_edit_keeping_graph(now_ms, move |page| {
            if same {
                for (key, value) in spec.into_yblock_entries(id) {
                    if matches!(
                        key.as_str(),
                        "prop:type" | "prop:checked" | "prop:order" | "prop:language"
                    ) && let SessionValue::Any(v) = &value
                        && page.session.get_map_value(&block_target(id), &key)?
                            != Some(SessionReadValue::Any(v.clone()))
                    {
                        page.session.map_set(&block_target(id), key, value)?;
                    }
                }
            } else {
                let (old_children, parent, slot, parent_had_dups) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing conversion topology".into()))?;
                let slot = *slot;
                let delta = if matches!(
                    spec,
                    BlockSpec::Paragraph { .. } | BlockSpec::List { .. } | BlockSpec::Code { .. }
                ) {
                    page.read_editable_text(id)?.0.delta
                } else {
                    Vec::new()
                };
                let align = page
                    .session
                    .get_map_value(&block_target(id), "prop:textAlign")?;
                if *parent_had_dups {
                    page.dedup_children_in_tx(parent)?;
                }
                page.add_block(replacement_id, spec, Some(parent), Some(slot), now_ms)?;
                if !delta.is_empty() {
                    page.apply_text_delta(replacement_id, "prop:text", &delta, now_ms)?;
                }
                if let Some(SessionReadValue::Any(value)) = align {
                    page.set_block_prop(
                        replacement_id,
                        "prop:textAlign",
                        SessionValue::Any(value),
                        now_ms,
                    )?;
                }
                page.session
                    .array_remove(&children_target(parent), slot + 1, 1)?;
                page.session.map_remove(&page.blocks_target, id)?;
                if !old_children.is_empty() {
                    if accepts_children {
                        page.session.array_push(
                            &children_target(replacement_id),
                            child_values(old_children),
                        )?;
                    } else {
                        page.session.array_insert(
                            &children_target(parent),
                            slot + 1,
                            child_values(old_children),
                        )?;
                    }
                }
                let (old, new) = ((slot as usize + 1, id), replacement_id);
                let children = (&old_children[..], accepts_children);
                page.update_tx_child_graph(|g| g.replace_block(parent, old, new, children));
            }
            if numbered {
                let (_, parent, slot, _) = topology
                    .as_ref()
                    .ok_or_else(|| DocError::InvalidState("missing numbered topology".into()))?;
                page.correct_numbered_order_from(parent, *slot as usize, initial)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue, StateVector, TextAttributes, TextDeltaOp, TextInsert};

    use super::{
        DirectConvert, DividerInsert, HistoryGroupId, PageCommit, PageDocSession,
        ResolvedSelection, children_target,
    };
    use crate::{
        DocError, DocResult,
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
    };

    fn para(paragraph_type: ParagraphType, text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type,
            text: text.into(),
        }
    }

    fn list(list_type: ListType, text: &str, checked: bool, order: Option<i32>) -> BlockSpec {
        BlockSpec::List {
            list_type,
            text: text.into(),
            checked,
            order,
        }
    }

    fn seeded_page() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("convert-page", 1)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p1",
            para(ParagraphType::Text, "hello world"),
            Some("note"),
            None,
            1,
        )?;
        page.add_block(
            "l1",
            list(ListType::Bulleted, "item one", false, None),
            Some("note"),
            None,
            1,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        Ok(page)
    }

    fn assert_matches_cold_read(page: &PageDocSession) -> DocResult {
        let live = page.read_page_snapshot()?;
        let bytes = page.encode_update_v1()?;
        let mut cold = PageDocSession::new("convert-page", 99)?;
        cold.apply_remote_update_v1(&bytes)?;
        assert_eq!(live, cold.read_page_snapshot()?);
        Ok(())
    }

    fn structural_markdown_conversion(
        page: &mut PageDocSession,
        end: u64,
        kind: ParagraphType,
        now: u64,
    ) -> DocResult<PageCommit> {
        page.structural_edit(now, |page| {
            page.remove_text("p1", "prop:text", 0, end, now)?;
            page.convert_markdown_block("p1", "replacement", para(kind, ""), now)?;
            Ok(())
        })
    }

    fn assert_same_commit(mut a: PageCommit, mut b: PageCommit) {
        for commit in [&mut a, &mut b].into_iter().flatten() {
            commit
                .changed
                .sort_by_cached_key(|change| format!("{:?}", change.identity));
        }
        assert_eq!(a, b);
    }

    #[test]
    fn direct_markdown_conversion_matches_updates_history_and_remote_replay() -> DocResult {
        let bold = TextAttributes::from([("bold".into(), Any::True)]);
        let mention = TextAttributes::from([("mention".into(), Any::String("member".into()))]);
        for (before, offset, input, kind, now, marks) in [
            ("", 0, "# ", ParagraphType::H1, 0, None),
            ("#", 1, "# ", ParagraphType::H2, 0, None),
            (">", 1, " ", ParagraphType::Quote, 12, None),
            ("#hello", 1, " ", ParagraphType::H1, 12, None),
            ("#🦀hello", 1, " ", ParagraphType::H1, 12, None),
            ("#hello", 1, " ", ParagraphType::H1, 12, Some(&bold)),
            (">@", 1, " ", ParagraphType::Quote, 12, Some(&mention)),
        ] {
            let mut seed = seeded_page()?;
            seed.remove_text("p1", "prop:text", 0, 11, 0)?;
            seed.insert_text("p1", "prop:text", 0, before, 0)?;
            if let Some(attrs) = marks {
                seed.format_text(
                    "p1",
                    "prop:text",
                    0,
                    before.encode_utf16().count() as u64,
                    attrs.clone(),
                    0,
                )?;
            }
            let base = seed.encode_update_v1()?;
            for warm in [false, true] {
                let mut direct = PageDocSession::new(seed.guid(), 3)?;
                let mut reference = PageDocSession::new(seed.guid(), 3)?;
                let mut peer = PageDocSession::new(seed.guid(), 4)?;
                peer.apply_remote_update_v1(&base)?;
                for page in [&mut direct, &mut reference] {
                    page.apply_remote_update_v1(&base)?;
                    page.read_page_snapshot()?;
                    if warm {
                        page.structural_edit(0, |_| Ok(()))?;
                    }
                }

                let mut ops = Vec::new();
                if offset > 0 {
                    ops.push(TextDeltaOp::Retain {
                        retain: offset,
                        format: None,
                    });
                }
                ops.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(input.into()),
                    format: marks.cloned(),
                });
                let end = offset + input.encode_utf16().count() as u64;
                let mut input_commits = Vec::new();
                let mut selections = Vec::new();
                for page in [&mut direct, &mut reference] {
                    let selection = page.capture_selection_snapshot("p1", offset, "p1", offset)?;
                    let commit = page
                        .apply_text_delta("p1", "prop:text", &ops, now)?
                        .unwrap();
                    assert!(page.set_undo_selection_snapshot(selection)?);
                    selections.push(page.capture_selection_snapshot("p1", end, "p1", end)?);
                    page.stop_capturing()?;
                    input_commits.push(commit);
                }
                assert_same_commit(
                    Some(input_commits[0].clone()),
                    Some(input_commits[1].clone()),
                );
                let ours = direct
                    .remove_prefix_and_convert_markdown_block(
                        "p1",
                        end,
                        "replacement",
                        para(kind, ""),
                        now,
                    )?
                    .unwrap();
                let theirs =
                    structural_markdown_conversion(&mut reference, end, kind, now)?.unwrap();
                assert_same_commit(Some(ours.clone()), Some(theirs));
                assert_eq!(direct.has_validation_shadow(), warm, "{before:?}");
                assert!(direct.has_clean_topology());
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                assert!(direct.set_undo_selection_snapshot(selections.remove(0))?);
                assert!(reference.set_undo_selection_snapshot(selections.remove(0))?);
                peer.apply_remote_update_v1(&input_commits[0].update)?;
                peer.apply_remote_update_v1(&ours.update)?;
                assert_eq!(peer.read_page_snapshot()?, direct.read_page_snapshot()?);
                if warm {
                    for page in [&mut direct, &mut reference] {
                        assert!(page.structural_edit(now, |_| Ok(()))?.is_none());
                        assert!(page.has_validation_shadow());
                    }
                }

                for (redo, expected) in [
                    (false, Some(end)),
                    (false, Some(offset)),
                    (true, None),
                    (true, None),
                ] {
                    let step = |page: &mut PageDocSession| {
                        if redo { page.redo() } else { page.undo() }
                    };
                    let a = step(&mut direct)?.unwrap();
                    let b = step(&mut reference)?.unwrap();
                    assert_same_commit(Some(a.clone()), Some(b.clone()));
                    let resolve = |page: &PageDocSession,
                                   meta: &Option<crate::session::SelectionSnapshot>|
                     -> DocResult<Option<ResolvedSelection>> {
                        meta.as_ref()
                            .map(|sel| page.resolve_selection_snapshot(sel))
                            .transpose()
                            .map(Option::flatten)
                    };
                    let selection = resolve(&direct, &a.selection_meta)?;
                    assert_eq!(selection, resolve(&reference, &b.selection_meta)?);
                    if let Some(offset) = expected {
                        let point = ("p1".to_owned(), offset);
                        assert_eq!(
                            selection,
                            Some(ResolvedSelection {
                                anchor: point.clone(),
                                focus: point
                            })
                        );
                    }
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                }
                let edit = |page: &mut PageDocSession| {
                    page.structural_edit(now + 1, |page| {
                        page.add_block(
                            "next",
                            para(ParagraphType::Text, "next"),
                            Some("note"),
                            None,
                            now + 1,
                        )?;
                        Ok(())
                    })
                };
                assert_same_commit(edit(&mut direct)?, edit(&mut reference)?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
            }
        }
        Ok(())
    }

    fn divider_before_p1(slot: usize) -> DividerInsert<'static> {
        DividerInsert {
            id: "p1",
            parent: "note",
            index: slot,
            strip: Some((0, 1)),
            divider_id: "divider",
            at: slot,
            trailing_id: None,
        }
    }

    fn structural_markdown_divider(
        page: &mut PageDocSession,
        divider_id: &str,
        end: u64,
        slot: usize,
    ) -> DocResult<PageCommit> {
        page.structural_edit(10, |page| {
            page.remove_text("p1", "prop:text", 0, end, 10)?;
            page.add_block(
                divider_id,
                BlockSpec::Divider,
                Some("note"),
                Some(slot as u64),
                10,
            )?;
            Ok(())
        })
    }

    #[test]
    fn markdown_divider_matches_structural_updates_history_and_remote_replay() -> DocResult {
        for (input, before, offset, slot, marked, numbered, mounted) in [
            ("--- ", "", 0, 0, false, false, true),
            (" ", "***tail", 3, 1, true, false, true),
            (" ", "___🦀tail", 3, 2, true, false, true),
            ("- ", "---tail", 3, 1, false, true, true),
            (" ", "---tail", 3, 1, false, false, false),
        ] {
            let mut seed = seeded_page()?;
            seed.remove_text("p1", "prop:text", 0, 11, 2)?;
            seed.insert_text("p1", "prop:text", 0, before, 2)?;
            seed.add_block(
                "child",
                para(ParagraphType::Text, "nested"),
                Some("p1"),
                None,
                2,
            )?;
            let preceding = if numbered {
                list(ListType::Numbered, "item", false, Some(1))
            } else {
                para(ParagraphType::Text, "sibling")
            };
            seed.add_block("before", preceding, Some("note"), None, 2)?;
            if numbered {
                seed.reorder_child("note", "before", 0, 2)?;
            }
            seed.reorder_child("note", "p1", slot as u64, 2)?;
            let marks = marked.then(|| TextAttributes::from([("bold".into(), Any::True)]));
            if let Some(marks) = &marks {
                seed.format_text(
                    "p1",
                    "prop:text",
                    0,
                    before.encode_utf16().count() as u64,
                    marks.clone(),
                    2,
                )?;
            }
            if !mounted {
                seed.session.array_remove(&children_target("root"), 0, 1)?;
            }
            let base = seed.encode_update_v1()?;
            for (warm_shadow, warm_graph) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let mut direct = PageDocSession::new(seed.guid(), 3)?;
                let mut reference = PageDocSession::new(seed.guid(), 3)?;
                let mut peer_a = PageDocSession::new(seed.guid(), 4)?;
                let mut peer_b = PageDocSession::new(seed.guid(), 5)?;
                for peer in [&mut peer_a, &mut peer_b] {
                    peer.apply_remote_update_v1(&base)?;
                }
                let mut input_commits = Vec::new();
                let end = offset + input.encode_utf16().count() as u64;
                let mut selections = Vec::new();
                for page in [&mut direct, &mut reference] {
                    page.apply_remote_update_v1(&base)?;
                    page.read_page_snapshot()?;
                    if warm_shadow {
                        page.structural_edit(0, |_| Ok(()))?;
                    }
                    if warm_graph {
                        let graph = page.take_clean_topology()?.unwrap();
                        page.store_clean_topology(graph);
                    }
                    let mut ops = Vec::new();
                    if offset > 0 {
                        ops.push(TextDeltaOp::Retain {
                            retain: offset,
                            format: None,
                        });
                    }
                    ops.push(TextDeltaOp::Insert {
                        insert: TextInsert::Text(input.into()),
                        format: marks.clone(),
                    });
                    let before = page.capture_selection_snapshot("p1", offset, "p1", offset)?;
                    let commit = page.apply_text_delta("p1", "prop:text", &ops, 10)?;
                    assert!(page.set_undo_selection_snapshot(before)?);
                    selections.push(page.capture_selection_snapshot("p1", end, "p1", end)?);
                    page.stop_capturing()?;
                    input_commits.push(commit.unwrap());
                }

                assert_same_commit(
                    Some(input_commits[0].clone()),
                    Some(input_commits[1].clone()),
                );
                assert_eq!(direct.has_clean_topology(), warm_graph);
                let ours =
                    direct.insert_markdown_divider("p1", "note", slot, end, "divider", 10)?;
                let theirs = structural_markdown_divider(&mut reference, "divider", end, slot)?;
                assert_same_commit(ours.clone(), theirs.clone());
                assert_eq!(direct.has_validation_shadow(), warm_shadow);
                assert_eq!(direct.has_clean_topology(), warm_graph, "{input:?}");
                assert_eq!(direct.export_doc_json()?, reference.export_doc_json()?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                for (page, selection) in [&mut direct, &mut reference].into_iter().zip(selections) {
                    assert!(page.set_undo_selection_snapshot(selection)?);
                }
                for ((peer, input), divider) in [&mut peer_a, &mut peer_b]
                    .into_iter()
                    .zip(input_commits)
                    .zip([ours.unwrap(), theirs.unwrap()])
                {
                    peer.apply_remote_update_v1(&input.update)?;
                    peer.apply_remote_update_v1(&divider.update)?;
                }
                assert!(peer_a.encode_update_v1()? == peer_b.encode_update_v1()?);
                let snapshot = direct.read_page_snapshot()?;
                assert_eq!(peer_a.read_page_snapshot()?, snapshot);
                assert_eq!(peer_b.read_page_snapshot()?, snapshot);
                assert_eq!(reference.read_page_snapshot()?, snapshot);
                if mounted {
                    assert_eq!(snapshot.block("p1").unwrap().children[0].id, "child");
                    assert!(matches!(
                        snapshot.block("divider").unwrap().content,
                        BlockContent::Divider
                    ));
                }
                assert_matches_cold_read(&direct)?;

                for (redo, expected) in [
                    (false, Some(end)),
                    (false, Some(offset)),
                    (true, None),
                    (true, None),
                ] {
                    let step = |page: &mut PageDocSession| {
                        if redo { page.redo() } else { page.undo() }
                    };
                    let a = step(&mut direct)?.unwrap();
                    let b = step(&mut reference)?.unwrap();
                    assert_same_commit(Some(a.clone()), Some(b.clone()));
                    let resolve = |page: &PageDocSession,
                                   commit: &y_octo::SessionCommit<_>|
                     -> DocResult<_> {
                        match &commit.selection_meta {
                            Some(meta) => page.resolve_selection_snapshot(meta),
                            None => Ok(None),
                        }
                    };
                    let selection = resolve(&direct, &a)?;
                    assert_eq!(selection, resolve(&reference, &b)?);
                    if let Some(offset) = expected {
                        let point = ("p1".to_owned(), offset);
                        assert_eq!(
                            selection,
                            Some(ResolvedSelection {
                                anchor: point.clone(),
                                focus: point
                            })
                        );
                    }
                    assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                    assert_eq!(direct.export_doc_json()?, reference.export_doc_json()?);
                }

                let next = |page: &mut PageDocSession| {
                    page.structural_edit(11, |p| {
                        p.add_block(
                            "next",
                            para(ParagraphType::Text, "next"),
                            Some("note"),
                            Some(1),
                            11,
                        )?;
                        Ok(())
                    })
                };
                assert_same_commit(next(&mut direct)?, next(&mut reference)?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                assert_matches_cold_read(&direct)?;
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_divider_wrong_slot_keeps_topology_until_the_structural_edit() -> DocResult {
        let mut page = seeded_page()?;
        let graph = page.take_clean_topology()?.unwrap();
        assert_eq!(graph.parent_slot("p1")?, ("note", 0));
        page.store_clean_topology(graph);
        let before = page.encode_update_v1()?;
        let commits = page.local_commits();

        assert!(matches!(
            page.try_insert_divider_direct(&divider_before_p1(1), 10, u32::MAX.into())?,
            DirectConvert::Fallback
        ));
        assert!(page.has_clean_topology());
        assert_eq!(page.encode_update_v1()?, before);
        assert_eq!(page.local_commits(), commits);
        assert!(!page.can_undo());
        assert!(!page.can_redo());

        let commit = page.insert_markdown_divider("p1", "note", 1, 1, "divider", 10)?;
        assert!(commit.is_some());
        assert_eq!(page.local_commits(), commits + 1);
        assert!(page.can_undo());
        assert!(!page.has_clean_topology());
        Ok(())
    }

    #[test]
    fn markdown_divider_preflight_keeps_topology_and_leaves_the_document_unchanged() -> DocResult {
        use y_octo::{CrdtWriter, RawEncoder};

        for reason in [
            "duplicate",
            "dangling",
            "array-string",
            "array-value",
            "duplicate-child",
            "embed",
            "half-surrogate",
            "capacity",
        ] {
            let mut seed = seeded_page()?;
            let slot = 0;
            match reason {
                "duplicate" => {
                    seed.add_block("divider", BlockSpec::Divider, None, None, 2)?;
                }
                "dangling" | "array-value" | "duplicate-child" => {
                    let value = match reason {
                        "dangling" => Any::String("divider".into()),
                        "duplicate-child" => Any::String("p1".into()),
                        _ => Any::True,
                    };
                    seed.session
                        .array_push(&children_target("note"), vec![SessionValue::Any(value)])?;
                }
                "array-string" => {
                    let mut update = RawEncoder::default();
                    let left = seed
                        .session
                        .create_relative_position(&children_target("note"), 1, 0)?
                        .item
                        .unwrap();
                    for word in [1, 1, 2, 0] {
                        update.write_var_u64(word)?;
                    }
                    // One array item with a left origin and string content.
                    update.write_info(0x84)?;
                    update.write_item_id(&left)?;
                    update.write_var_string("foreign")?;
                    update.write_var_u64(0)?;
                    seed.apply_remote_update_v1(&update.into_inner())?;
                    assert_eq!(seed.session.read_array(&children_target("note"))?.len(), 3);
                    assert!(
                        seed.session
                            .read_array_at(&children_target("note"), 3)?
                            .is_some()
                    );
                }
                "embed" => {
                    seed.apply_text_delta(
                        "p1",
                        "prop:text",
                        &[TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::Integer(1)]),
                            format: None,
                        }],
                        2,
                    )?;
                }
                "half-surrogate" => {
                    seed.insert_text("p1", "prop:text", 0, "🦀", 2)?;
                }
                _ => {}
            }
            let state = seed.encode_update_v1()?;
            for warm in [false, true] {
                let (mut page, mut reference) = (
                    PageDocSession::new(seed.guid(), 3)?,
                    PageDocSession::new(seed.guid(), 3)?,
                );
                for page in [&mut page, &mut reference] {
                    page.apply_remote_update_v1(&state)?;
                    if warm && let Some(graph) = page.take_clean_topology()? {
                        page.store_clean_topology(graph);
                    }
                }
                let before = page.encode_update_v1()?;
                let limit = if reason == "capacity" {
                    StateVector::decode_v1(page.encode_state_vector_v1()?)?
                        .iter()
                        .map(|(_, clock)| *clock)
                        .sum::<u64>()
                        + 9
                } else {
                    u64::from(u32::MAX)
                };
                assert!(
                    matches!(
                        page.try_insert_divider_direct(&divider_before_p1(slot), 10, limit)?,
                        DirectConvert::Fallback
                    ),
                    "{reason}, warm={warm}"
                );
                assert_eq!(
                    page.has_clean_topology(),
                    warm && matches!(
                        reason,
                        "duplicate" | "dangling" | "embed" | "half-surrogate" | "capacity"
                    ),
                    "{reason}, warm={warm}"
                );
                assert_eq!(page.encode_update_v1()?, before);
                assert_eq!(page.local_commits(), 0);
                assert!(!page.can_undo());

                if reason == "duplicate" {
                    let err = page
                        .insert_markdown_divider("p1", "note", slot, 1, "divider", 10)
                        .unwrap_err();
                    assert!(
                        matches!(err, DocError::InvalidState(message) if message == "duplicate block id: divider")
                    );
                    assert_eq!(page.encode_update_v1()?, before);
                }
                if matches!(
                    reason,
                    "dangling" | "array-string" | "array-value" | "duplicate-child" | "embed"
                ) {
                    let ours =
                        page.insert_markdown_divider("p1", "note", slot, 1, "divider", 10)?;
                    assert_same_commit(
                        ours,
                        structural_markdown_divider(&mut reference, "divider", 1, slot)?,
                    );
                    assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_conversion_checks_capacity_text_boundaries_and_raw_writes_before_edit() -> DocResult
    {
        let mut seed = seeded_page()?;
        seed.insert_text("p1", "prop:text", 0, "🦀", 0)?;
        let base = seed.encode_update_v1()?;
        let kind = para(ParagraphType::H1, "");
        for reason in ["half-surrogate", "past-end", "capacity", "raw", "embed"] {
            let prepare = || -> DocResult<PageDocSession> {
                let mut page = PageDocSession::new(seed.guid(), 3)?;
                page.apply_remote_update_v1(&base)?;
                if reason == "embed" {
                    page.apply_text_delta(
                        "p1",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 2,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Embed(vec![Any::Integer(1)]),
                                format: None,
                            },
                        ],
                        1,
                    )?;
                }
                Ok(page)
            };
            let mut page = prepare()?;
            if reason == "raw" {
                let _ = page.inner_mut();
            }
            let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
            let sum: u64 = state.iter().map(|(_, clock)| *clock).sum();
            let limit = sum + if reason == "capacity" { 2 } else { 3 };
            let end = match reason {
                "half-surrogate" => 1,
                "past-end" => 99,
                _ => 2,
            };
            let before = page.encode_update_v1()?;
            let commits = page.local_commits();
            let can_undo = page.can_undo();
            assert!(
                matches!(
                    page.try_remove_text_and_convert_direct("p1", (0, end), &kind, 2, limit)?,
                    DirectConvert::Fallback
                ),
                "{reason}"
            );
            assert_eq!(page.encode_update_v1()?, before);
            assert_eq!(page.local_commits(), commits);
            assert_eq!(page.can_undo(), can_undo);
            assert!(!page.has_validation_shadow());

            if matches!(reason, "raw" | "embed") {
                let mut reference = prepare()?;
                let ours = page
                    .remove_prefix_and_convert_markdown_block(
                        "p1",
                        end,
                        "replacement",
                        kind.clone(),
                        2,
                    )?
                    .unwrap();
                let theirs =
                    structural_markdown_conversion(&mut reference, end, ParagraphType::H1, 2)?
                        .unwrap();
                assert_eq!(ours.update, theirs.update);
                assert_eq!(page.encode_update_v1()?, reference.encode_update_v1()?);
                assert!(page.has_validation_shadow());
            }
        }
        Ok(())
    }

    #[test]
    fn markdown_conversion_skips_a_matching_type_and_preserves_the_local_clock() -> DocResult {
        let mut page = seeded_page()?;
        let spec = para(ParagraphType::Text, "");
        let before = page.encode_update_v1()?;
        let state = page.encode_state_vector_v1()?;
        assert!(
            page.remove_prefix_and_convert_markdown_block("p1", 0, "replacement", spec.clone(), 0)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before);
        assert!(!page.can_undo());
        assert!(
            page.remove_prefix_and_convert_markdown_block("p1", 1, "replacement", spec, 0)?
                .is_some()
        );
        assert_eq!(page.encode_state_vector_v1()?, state);
        assert_eq!(page.read_editable_text("p1")?.0.plain, "ello world");
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    type Edit<'a> = &'a dyn Fn(&mut PageDocSession) -> DocResult<PageCommit>;

    /// Run both edits on equal pages. Compare the updates, the pages, the peers, and the history.
    fn assert_direct_matches_structural(
        seed: &PageDocSession,
        label: &str,
        direct_edit: Edit,
        structural_edit: Edit,
    ) -> DocResult {
        let base = seed.encode_update_v1()?;
        for (warm_shadow, warm_graph) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let label = format!("{label}, shadow={warm_shadow}, graph={warm_graph}");
            let mut pages = Vec::new();
            for client in [3, 3, 4, 5] {
                let mut page = PageDocSession::new(seed.guid(), client)?;
                page.apply_remote_update_v1(&base)?;
                pages.push(page);
            }
            let [direct, reference, peer_a, peer_b] = pages.as_mut_slice() else {
                unreachable!()
            };
            for page in [&mut *direct, &mut *reference] {
                page.read_page_snapshot()?;
                if warm_shadow {
                    page.structural_edit(0, |_| Ok(()))?;
                }
                if warm_graph {
                    let graph = page.take_clean_topology()?.unwrap();
                    page.store_clean_topology(graph);
                }
            }

            let ours = direct_edit(direct)?;
            let theirs = structural_edit(reference)?;
            assert_same_commit(ours.clone(), theirs.clone());
            assert_eq!(direct.has_validation_shadow(), warm_shadow, "{label}");
            assert!(direct.has_clean_topology() || !warm_graph, "{label}");
            assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
            assert_eq!(direct.export_doc_json()?, reference.export_doc_json()?);
            assert_eq!(direct.can_undo(), ours.is_some(), "{label}");
            let snapshot = direct.read_page_snapshot()?;
            assert_eq!(reference.read_page_snapshot()?, snapshot, "{label}");
            for (peer, commit) in [(&mut *peer_a, &ours), (&mut *peer_b, &theirs)] {
                if let Some(commit) = commit {
                    peer.apply_remote_update_v1(&commit.update)?;
                }
                assert_eq!(peer.read_page_snapshot()?, snapshot, "{label}");
            }
            assert_eq!(peer_a.encode_update_v1()?, peer_b.encode_update_v1()?);
            assert_matches_cold_read(direct)?;

            for redo in [false, true, false, true] {
                let step = |page: &mut PageDocSession| {
                    if redo { page.redo() } else { page.undo() }
                };
                let commit = step(direct)?;
                assert_eq!(commit.is_some(), ours.is_some(), "{label}, redo={redo}");
                assert_same_commit(commit, step(reference)?);
                assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
                let shown = direct.read_page_snapshot()?;
                assert_eq!(shown, reference.read_page_snapshot()?, "{label}");
                assert_eq!(shown == snapshot, redo || ours.is_none(), "{label}");
            }

            // The next edit reads the updated child graph.
            let next = |page: &mut PageDocSession| {
                page.structural_edit(11, |p| {
                    let text = para(ParagraphType::Text, "next");
                    p.add_block("next", text, Some("note"), Some(1), 11)?;
                    Ok(())
                })
            };
            assert_same_commit(next(direct)?, next(reference)?);
            assert_eq!(direct.encode_update_v1()?, reference.encode_update_v1()?);
            assert_matches_cold_read(direct)?;
        }
        Ok(())
    }

    #[test]
    fn range_removal_with_conversion_matches_structural_updates_history_and_replay() -> DocResult {
        use ListType::{Bulleted, Toggle};
        use ParagraphType::{H2, Quote, Text};

        let plain = |kind| para(kind, "");
        let item = |kind| list(kind, "", false, None);
        for (from, text, range, to, marked) in [
            (plain(Text), "🦀a/h2尾", (3, 3), plain(H2), false),
            (plain(Text), "🦀a/h2尾", (3, 3), plain(H2), true),
            (plain(Text), "/quote tail", (0, 6), plain(Quote), false),
            (plain(H2), "head/text", (4, 5), plain(Text), false),
            (plain(H2), "/h2", (0, 3), plain(H2), false),
            (plain(Text), "same", (2, 0), plain(Text), false),
            (item(Bulleted), "a/toggle尾", (1, 7), item(Toggle), true),
            (item(Toggle), "/bullet", (0, 7), item(Bulleted), false),
            (item(Bulleted), "a/bullet", (1, 7), item(Bulleted), false),
            (item(Toggle), "same", (4, 0), item(Toggle), false),
        ] {
            let mut seed = seeded_page()?;
            seed.add_block("block", from, Some("note"), Some(1), 2)?;
            seed.insert_text("block", "prop:text", 0, text, 2)?;
            seed.add_block("child", plain(Text), Some("block"), None, 2)?;
            if marked {
                let bold = TextAttributes::from([("bold".into(), Any::True)]);
                seed.format_text("block", "prop:text", 1, 3, bold, 2)?;
            }
            assert_direct_matches_structural(
                &seed,
                &format!("{text} to {to:?}"),
                &|page| page.remove_text_and_convert_block("block", range, "fresh", to.clone(), 10),
                &|page| {
                    page.structural_edit(10, |page| {
                        page.remove_text("block", "prop:text", range.0, range.1, 10)?;
                        page.convert_block_flavour("block", "fresh", to.clone(), 10)?;
                        Ok(())
                    })
                },
            )?;
        }
        Ok(())
    }

    #[test]
    fn divider_after_a_block_matches_structural_updates_history_and_replay() -> DocResult {
        for (id, text, strip, trailing) in [
            ("p1", "🦀a/divider尾", Some((3, 8)), false),
            ("l1", "/divider", Some((0, 8)), false),
            ("image", "", None, false),
            ("p1", "plain", None, false),
            ("last", "🦀a/divider尾", Some((3, 8)), true),
            ("last", "/divider", Some((0, 8)), true),
            ("last", "tail", Some((2, 0)), true),
            ("rule", "", None, true),
        ] {
            let mut seed = seeded_page()?;
            let image = BlockSpec::Image {
                source_id: "blob".into(),
                caption: String::new(),
                width: 10.0,
                height: 10.0,
                xywh: None,
            };
            seed.add_block("image", image, Some("note"), None, 2)?;
            let numbered = list(ListType::Numbered, "one", false, Some(1));
            seed.add_block("number", numbered, Some("note"), None, 2)?;
            let last = if id == "rule" {
                BlockSpec::Divider
            } else {
                para(ParagraphType::Text, "")
            };
            let last_id = if id == "rule" { "rule" } else { "last" };
            seed.add_block(last_id, last, Some("note"), None, 2)?;
            if !text.is_empty() {
                let len = seed.read_editable_text(id)?.0.plain.encode_utf16().count() as u64;
                if len > 0 {
                    seed.remove_text(id, "prop:text", 0, len, 2)?;
                }
                seed.insert_text(id, "prop:text", 0, text, 2)?;
            }
            let siblings = seed.unique_children("note")?;
            let slot = siblings.iter().position(|child| child == id).unwrap();
            assert_eq!(slot + 1 == siblings.len(), trailing, "{id}");
            let trailing = trailing.then_some("trailing");
            assert_direct_matches_structural(
                &seed,
                &format!("{id} {text} {strip:?}"),
                &|page| {
                    let commit = page.insert_divider_after(
                        id,
                        ("note", slot),
                        strip,
                        "divider",
                        trailing,
                        10,
                    )?;
                    let mut expected = siblings.clone();
                    expected.insert(slot + 1, "divider".into());
                    expected.extend(trailing.map(str::to_owned));
                    assert_eq!(page.unique_children("note")?, expected);
                    Ok(commit)
                },
                &|page| {
                    page.structural_edit(10, |page| {
                        if let Some((start, len)) = strip {
                            page.remove_text(id, "prop:text", start, len, 10)?;
                        }
                        let at = Some(slot as u64 + 1);
                        page.add_block("divider", BlockSpec::Divider, Some("note"), at, 10)?;
                        if let Some(trailing) = trailing {
                            let text = para(ParagraphType::Text, "");
                            let at = Some(slot as u64 + 2);
                            page.add_block(trailing, text, Some("note"), at, 10)?;
                        }
                        Ok(())
                    })
                },
            )?;
        }
        Ok(())
    }

    fn clock_sum(page: &PageDocSession) -> DocResult<u64> {
        let state = StateVector::decode_v1(page.encode_state_vector_v1()?)?;
        Ok(state.iter().map(|(_, clock)| *clock).sum())
    }

    /// Run a direct edit that must refuse. The document, history, and child graph stay the same.
    fn assert_refused(
        seed: &PageDocSession,
        label: &str,
        prepare: &dyn Fn(&mut PageDocSession) -> DocResult,
        attempt: &dyn Fn(&mut PageDocSession) -> DocResult<DirectConvert>,
    ) -> DocResult {
        for warm in [false, true] {
            let mut page = PageDocSession::new(seed.guid(), 3)?;
            page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
            prepare(&mut page)?;
            if warm && let Some(graph) = page.take_clean_topology()? {
                page.store_clean_topology(graph);
                assert!(page.has_clean_topology(), "{label}");
            }
            let before = page.encode_update_v1()?;
            let history = (page.local_commits(), page.can_undo(), page.can_redo());
            let had_graph = page.has_clean_topology();
            assert!(
                matches!(attempt(&mut page)?, DirectConvert::Fallback),
                "{label}, warm={warm}"
            );
            assert_eq!(page.encode_update_v1()?, before, "{label}");
            assert_eq!(
                (page.local_commits(), page.can_undo(), page.can_redo()),
                history,
                "{label}"
            );
            assert!(page.has_clean_topology() || !had_graph, "{label}");
            assert!(!page.has_validation_shadow(), "{label}");
        }
        Ok(())
    }

    fn embed_in(page: &mut PageDocSession, id: &str) -> DocResult {
        let insert = TextInsert::Embed(vec![Any::Integer(1)]);
        page.apply_text_delta(
            id,
            "prop:text",
            &[TextDeltaOp::Insert {
                insert,
                format: None,
            }],
            2,
        )?;
        Ok(())
    }

    fn mark_raw_write(page: &mut PageDocSession) -> DocResult {
        let _ = page.inner_mut();
        Ok(())
    }

    fn fail_remote_apply(page: &mut PageDocSession) -> DocResult {
        assert!(page.apply_remote_update_v1(&[0xff]).is_err());
        assert!(page.had_failed_remote_apply);
        Ok(())
    }

    fn no_change(_: &mut PageDocSession) -> DocResult {
        Ok(())
    }

    #[test]
    fn range_removal_with_conversion_refuses_without_side_effects() -> DocResult {
        type Prepare = fn(&mut PageDocSession) -> DocResult;
        let mut seed = seeded_page()?;
        seed.remove_text("p1", "prop:text", 0, 11, 2)?;
        seed.insert_text("p1", "prop:text", 0, "a🦀b", 2)?;
        for (id, kind, checked, order) in [
            ("todo", ListType::Todo, false, None),
            ("numbered", ListType::Numbered, false, Some(1)),
            ("checked", ListType::Bulleted, true, None),
            ("ordered", ListType::Bulleted, false, Some(1)),
        ] {
            let spec = list(kind, "item", checked, order);
            seed.add_block(id, spec, Some("note"), None, 2)?;
        }
        for id in ["shared-list", "shared-para"] {
            let spec = if id == "shared-list" {
                list(ListType::Bulleted, "item", false, None)
            } else {
                para(ParagraphType::Text, "item")
            };
            seed.add_block(id, spec, Some("note"), None, 2)?;
            seed.session.map_set(
                &super::block_target(id),
                "prop:type".into(),
                SessionValue::Text(Vec::new()),
            )?;
        }
        let h2 = para(ParagraphType::H2, "");
        let toggle = list(ListType::Toggle, "", false, None);
        let numbered = list(ListType::Numbered, "", false, None);
        for (label, id, range, spec, prepare) in [
            (
                "embed",
                "p1",
                (0, 1),
                &h2,
                (|page| embed_in(page, "p1")) as Prepare,
            ),
            ("half start", "p1", (2, 1), &h2, no_change),
            ("half end", "p1", (0, 2), &h2, no_change),
            ("past end", "p1", (3, 9), &h2, no_change),
            ("overflow", "p1", (1, u64::MAX), &h2, no_change),
            ("raw write", "p1", (0, 1), &h2, mark_raw_write),
            ("failed apply", "p1", (0, 1), &h2, fail_remote_apply),
            (
                "shared paragraph type",
                "shared-para",
                (0, 1),
                &h2,
                no_change,
            ),
            (
                "shared list type",
                "shared-list",
                (0, 1),
                &toggle,
                no_change,
            ),
            ("todo", "todo", (0, 1), &toggle, no_change),
            ("numbered", "numbered", (0, 1), &toggle, no_change),
            ("checked", "checked", (0, 1), &toggle, no_change),
            ("ordered", "ordered", (0, 1), &toggle, no_change),
            ("to numbered", "l1", (0, 1), &numbered, no_change),
            ("list to paragraph", "l1", (0, 1), &h2, no_change),
            ("paragraph to list", "p1", (0, 1), &toggle, no_change),
        ] {
            assert_refused(&seed, label, &prepare, &|page| {
                page.try_remove_text_and_convert_direct(id, range, spec, 10, u32::MAX.into())
            })?;
        }
        for (id, spec) in [("p1", &h2), ("l1", &toggle)] {
            assert_refused(&seed, "capacity", &no_change, &|page| {
                let limit = clock_sum(page)? + 2;
                page.try_remove_text_and_convert_direct(id, (0, 1), spec, 10, limit)
            })?;
            let limit = clock_sum(&seed)? + 3;
            let mut page = PageDocSession::new(seed.guid(), 3)?;
            page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
            assert!(matches!(
                page.try_remove_text_and_convert_direct(id, (0, 1), spec, 10, limit)?,
                DirectConvert::Committed(Some(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn divider_after_the_largest_slot_fails_without_side_effects() -> DocResult {
        for strip in [None, Some((0, 1))] {
            for trailing in [None, Some("trailing")] {
                let mut page = seeded_page()?;
                for (now, text) in [(1_000, "x"), (2_000, "y")] {
                    page.stop_capturing()?;
                    page.insert_text("p1", "prop:text", 0, text, now)?;
                }
                let redone = page.read_editable_text("p1")?.0.plain;
                assert!(page.undo()?.is_some());
                let undone = page.read_editable_text("p1")?.0.plain;
                let before = page.encode_update_v1()?;
                let history = (page.local_commits(), page.can_undo(), page.can_redo());
                assert_eq!((history.1, history.2), (true, true));

                let slot = ("note", usize::MAX);
                assert!(matches!(
                    page.insert_divider_after("p1", slot, strip, "divider", trailing, 3_000),
                    Err(DocError::InvalidState(_))
                ));
                assert_eq!(page.encode_update_v1()?, before);
                assert_eq!(
                    (page.local_commits(), page.can_undo(), page.can_redo()),
                    history
                );
                assert!(!page.has_validation_shadow());
                assert!(page.redo()?.is_some());
                assert_eq!(page.read_editable_text("p1")?.0.plain, redone);
                assert!(page.undo()?.is_some());
                assert_eq!(page.read_editable_text("p1")?.0.plain, undone);
            }
        }
        Ok(())
    }

    #[test]
    fn divider_after_a_block_refuses_without_side_effects() -> DocResult {
        type Prepare = fn(&mut PageDocSession) -> DocResult;
        let mut seed = seeded_page()?;
        seed.add_block("detached", BlockSpec::Divider, None, None, 2)?;
        let text = para(ParagraphType::Text, "a🦀b");
        seed.add_block("last", text, Some("note"), None, 2)?;
        let valid = || DividerInsert {
            id: "last",
            parent: "note",
            index: 2,
            strip: Some((0, 1)),
            divider_id: "divider",
            at: 3,
            trailing_id: Some("trailing"),
        };
        let strip = |start, len| DividerInsert {
            strip: Some((start, len)),
            ..valid()
        };
        let divider = |divider_id| DividerInsert {
            divider_id,
            ..valid()
        };
        let trailing = |id| DividerInsert {
            trailing_id: Some(id),
            ..valid()
        };
        for (label, edit, prepare) in [
            ("embed", valid(), (|page| embed_in(page, "last")) as Prepare),
            ("half start", strip(2, 1), no_change),
            ("half end", strip(0, 2), no_change),
            ("past end", strip(0, 9), no_change),
            ("overflow", strip(1, u64::MAX), no_change),
            ("raw write", valid(), mark_raw_write),
            ("failed apply", valid(), fail_remote_apply),
            ("empty divider", divider(""), no_change),
            ("divider is the block", divider("last"), no_change),
            ("divider is the parent", divider("note"), no_change),
            ("divider exists", divider("detached"), no_change),
            ("empty trailing", trailing(""), no_change),
            ("equal ids", trailing("divider"), no_change),
            ("trailing is the block", trailing("last"), no_change),
            ("trailing is the parent", trailing("note"), no_change),
            ("trailing exists", trailing("detached"), no_change),
            (
                "trailing before the end",
                DividerInsert {
                    id: "p1",
                    index: 0,
                    at: 1,
                    ..valid()
                },
                no_change,
            ),
            (
                "wrong slot",
                DividerInsert {
                    index: 1,
                    at: 2,
                    trailing_id: None,
                    ..valid()
                },
                no_change,
            ),
            (
                "slot past the end",
                DividerInsert {
                    index: 9,
                    at: 10,
                    trailing_id: None,
                    ..valid()
                },
                no_change,
            ),
            (
                "wrong parent",
                DividerInsert {
                    parent: "root",
                    ..valid()
                },
                no_change,
            ),
            (
                "no text",
                DividerInsert {
                    id: "note",
                    parent: "root",
                    index: 0,
                    at: 1,
                    ..valid()
                },
                no_change,
            ),
        ] {
            assert_refused(&seed, label, &prepare, &|page| {
                page.try_insert_divider_direct(&edit, 10, u32::MAX.into())
            })?;
        }

        // A child reference without a block must not match the ID of the empty paragraph.
        let mut dangling = seeded_page()?;
        dangling.session.array_insert(
            &children_target("note"),
            0,
            vec![SessionValue::Any(Any::String("trailing".into()))],
        )?;
        let edit = DividerInsert {
            id: "l1",
            ..valid()
        };
        assert_refused(&dangling, "dangling trailing", &no_change, &|page| {
            page.try_insert_divider_direct(&edit, 10, u32::MAX.into())
        })?;

        for (trailing_id, items) in [(None, 10), (Some("trailing"), 21)] {
            let edit = DividerInsert {
                trailing_id,
                ..valid()
            };
            assert_refused(&seed, "capacity", &no_change, &|page| {
                let limit = clock_sum(page)? + items - 1;
                page.try_insert_divider_direct(&edit, 10, limit)
            })?;
            let mut page = PageDocSession::new(seed.guid(), 3)?;
            page.apply_remote_update_v1(&seed.encode_update_v1()?)?;
            let limit = clock_sum(&page)? + items;
            assert!(matches!(
                page.try_insert_divider_direct(&edit, 10, limit)?,
                DirectConvert::Committed(Some(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn direct_same_flavour_paragraph_and_list_preserves_shadow_topology_and_undo() -> DocResult {
        let mut page = seeded_page()?;
        let cases: &[(&str, BlockSpec, &str)] = &[
            ("p1", para(ParagraphType::H2, ""), "h2"),
            ("p1", para(ParagraphType::Quote, ""), "quote"),
            ("p1", para(ParagraphType::Text, ""), "text"),
            ("l1", list(ListType::Toggle, "", false, None), "toggle"),
            ("l1", list(ListType::Bulleted, "", false, None), "bulleted"),
        ];

        for (step, (id, spec, expected_type)) in cases.iter().enumerate() {
            let now = 100 + step as u64 * 10;
            let sel = page.capture_selection_snapshot(id, 1, id, 4)?;
            let commit = page.convert_block_flavour(id, id, spec.clone(), now)?;
            assert!(commit.is_some(), "step {step} should commit");
            assert!(
                !page.has_validation_shadow(),
                "step {step} should bypass validation shadow"
            );
            assert!(
                page.clean_topology.borrow().is_some(),
                "step {step} should keep clean_topology warm"
            );
            assert_eq!(
                page.resolve_selection_snapshot(&sel)?,
                Some(ResolvedSelection {
                    anchor: ((*id).to_owned(), 1),
                    focus: ((*id).to_owned(), 4),
                })
            );
            assert_matches_cold_read(&page)?;

            let snap = page.read_page_snapshot()?;
            let node = snap
                .root
                .as_ref()
                .unwrap()
                .walk()
                .find(|n| n.id == *id)
                .unwrap();
            match &node.content {
                BlockContent::Paragraph { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                BlockContent::List { kind, .. } => assert_eq!(kind.as_str(), *expected_type),
                other => panic!("unexpected content: {other:?}"),
            }
        }

        // Single-step undo/redo round-trip.
        let before_undo = page.read_page_snapshot()?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_page_snapshot()?, before_undo);
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_writes_nothing() -> DocResult {
        let mut page = seeded_page()?;
        page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?;
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        for (id, spec) in [
            ("p1", para(ParagraphType::H2, "")),
            ("l1", list(ListType::Bulleted, "", false, None)),
        ] {
            let commit = page.convert_block_flavour(id, id, spec, 20)?;
            assert!(commit.is_none());
            assert_eq!(page.encode_update_v1()?, before_bytes);
            assert_eq!(page.local_commits(), before_commits);
            assert!(!page.has_validation_shadow());
            assert!(page.clean_topology.borrow().is_some());
        }
        // Only the single real H2 conversion should be on the undo stack.
        assert!(page.undo()?.is_some());
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn direct_same_flavour_noop_isolates_same_ms_typing_and_closes_history_group() -> DocResult {
        // 1. Same-ms typing around a same-value conversion stays split into two undo steps.
        let mut page = seeded_page()?;
        page.insert_text("p1", "prop:text", 11, "a", 100)?;
        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 100)?
                .is_none()
        );
        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.has_validation_shadow());
        page.insert_text("p1", "prop:text", 12, "b", 100)?;

        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello worlda");
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_editable_text("p1")?.0.plain, "hello world");
        assert!(!page.can_undo());

        // 2. An open history group is closed by a same-value conversion without cloning a shadow.
        let mut page = seeded_page()?;
        let group = HistoryGroupId::next();
        page.structural_edit_checked(
            10,
            Some(group),
            |p| {
                p.insert_text("p1", "prop:text", 11, "a", 10)?;
                Ok(())
            },
            |_, _| Ok(()),
        )?;
        *page.validation_shadow.get_mut() = None;
        assert!(page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());

        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::Text, ""), 11)?
                .is_none()
        );
        assert!(!page.is_history_group_open(group));
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_rejects_orphan_and_missing_blocks() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block("orphan", para(ParagraphType::H2, "detached"), None, None, 2)?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        let before_bytes = page.encode_update_v1()?;
        let before_commits = page.local_commits();

        // Missing block -> BlockNotFound.
        assert!(matches!(
            page.convert_block_flavour("missing", "missing", para(ParagraphType::H2, ""), 10),
            Err(DocError::BlockNotFound(ref id)) if id == "missing"
        ));

        // Orphan block with cold clean_topology -> InvalidState("block orphan has no parent").
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::Quote, ""), 11),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));
        // Orphan block with warm clean_topology, including same-value H2 -> H2.
        assert!(page.clean_topology.borrow().is_some());
        assert!(matches!(
            page.convert_block_flavour("orphan", "orphan", para(ParagraphType::H2, ""), 12),
            Err(DocError::InvalidState(ref msg)) if msg == "block orphan has no parent"
        ));

        assert_eq!(page.encode_update_v1()?, before_bytes);
        assert_eq!(page.local_commits(), before_commits);
        assert!(!page.can_undo());
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn direct_conversion_with_children_and_adjacent_numbered_list() -> DocResult {
        let mut page = seeded_page()?;
        page.add_block(
            "child1",
            para(ParagraphType::Text, "nested"),
            Some("p1"),
            None,
            2,
        )?;
        page.add_block(
            "n1",
            list(ListType::Numbered, "first", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "p2",
            para(ParagraphType::Text, "between"),
            Some("note"),
            None,
            2,
        )?;
        page.add_block(
            "n2",
            list(ListType::Numbered, "second", false, Some(1)),
            Some("note"),
            None,
            2,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;

        // Paragraph with children -> H2 takes direct path and preserves child subtree.
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 10)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        let snap = page.read_page_snapshot()?;
        let p1 = snap
            .root
            .as_ref()
            .unwrap()
            .walk()
            .find(|n| n.id == "p1")
            .unwrap();
        assert_eq!(p1.children.len(), 1);
        assert_eq!(p1.children[0].id, "child1");

        // Non-numbered block adjacent to numbered items takes direct path.
        assert!(
            page.convert_block_flavour("p2", "p2", para(ParagraphType::H2, ""), 20)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        assert_matches_cold_read(&page)?;

        // Converting a numbered item itself or into numbered falls back to structural_edit.
        assert!(
            page.convert_block_flavour("n1", "n1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;

        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Numbered, "", false, None), 40)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;
        Ok(())
    }

    #[test]
    fn fallback_paths_cross_flavour_todo_and_dirty_topology() -> DocResult {
        // 1. Cross-flavour: Paragraph -> Code and Paragraph -> List.
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour(
                "p1",
                "code1",
                BlockSpec::Code {
                    text: String::new(),
                    language: Some("rust".into()),
                    caption: String::new(),
                },
                10,
            )?
            .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        assert!(page.undo()?.is_some());
        assert_matches_cold_read(&page)?;

        // 2. Todo fallback: Bulleted -> Todo (and checked Todo -> Bulleted).
        let mut page = seeded_page()?;
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Todo, "", true, None), 20)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert!(
            page.convert_block_flavour("l1", "l1", list(ListType::Bulleted, "", false, None), 30)?
                .is_some()
        );
        assert_matches_cold_read(&page)?;

        // 3. Dirty topology (duplicate child ID in sys:children) falls back cleanly.
        let mut page = seeded_page()?;
        page.inner_mut().array_push(
            &children_target("note"),
            vec![SessionValue::Any(Any::String("p1".into()))],
        )?;
        assert!(
            page.convert_block_flavour("p1", "p1", para(ParagraphType::H2, ""), 40)?
                .is_some()
        );
        assert!(page.has_validation_shadow());
        assert_matches_cold_read(&page)?;
        Ok(())
    }
}
