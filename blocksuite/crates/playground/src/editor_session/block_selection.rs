use std::collections::{HashMap, HashSet, hash_map::Entry};

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot},
    schema::{ListType, ParagraphType},
};
use ui::{Context, KeyDownEvent, Window};

use super::*;
use crate::overlays::SlashCommand;

pub(super) fn conversion_shortcut(key: &str, alt: bool, shift: bool) -> Option<SlashCommand> {
    if alt && !shift {
        return match key {
            "0" => Some(SlashCommand::Paragraph(ParagraphType::Text)),
            "1" => Some(SlashCommand::Paragraph(ParagraphType::H1)),
            "2" => Some(SlashCommand::Paragraph(ParagraphType::H2)),
            "3" => Some(SlashCommand::Paragraph(ParagraphType::H3)),
            "4" => Some(SlashCommand::Paragraph(ParagraphType::H4)),
            "5" => Some(SlashCommand::Paragraph(ParagraphType::H5)),
            "6" => Some(SlashCommand::Paragraph(ParagraphType::H6)),
            "8" => Some(SlashCommand::List(ListType::Bulleted)),
            "9" => Some(SlashCommand::List(ListType::Numbered)),
            "c" => Some(SlashCommand::Code),
            "d" => Some(SlashCommand::Divider),
            _ => None,
        };
    }
    if shift && !alt {
        return match key {
            "0" | ")" => Some(SlashCommand::Paragraph(ParagraphType::Text)),
            "1" | "!" => Some(SlashCommand::Paragraph(ParagraphType::H1)),
            "2" | "@" => Some(SlashCommand::Paragraph(ParagraphType::H2)),
            "3" | "#" => Some(SlashCommand::Paragraph(ParagraphType::H3)),
            "4" | "$" => Some(SlashCommand::Paragraph(ParagraphType::H4)),
            "5" | "%" => Some(SlashCommand::Paragraph(ParagraphType::H5)),
            "6" | "^" => Some(SlashCommand::Paragraph(ParagraphType::H6)),
            "8" | "*" => Some(SlashCommand::List(ListType::Bulleted)),
            "9" | "(" => Some(SlashCommand::List(ListType::Numbered)),
            "d" => Some(SlashCommand::Divider),
            _ => None,
        };
    }
    None
}

/// First-match lookups with the results of [`PageSnapshot::block`] (root tree, then detached
/// trees) and [`parent_of`] (root tree only). They use the index of the snapshot. If it has
/// none, as with few blocks or a repeated ID, one pass over the snapshot fills the maps.
pub(super) struct SnapshotParentIndex<'a> {
    /// The snapshot, if its own index serves the lookups. The maps are then empty.
    indexed: Option<&'a PageSnapshot>,
    blocks: HashMap<&'a str, &'a BlockNode>,
    root_parents: HashMap<&'a str, (&'a BlockNode, usize)>,
    pub(super) has_duplicate_ids: bool,
}

impl<'a> SnapshotParentIndex<'a> {
    pub(super) fn new(snapshot: &'a PageSnapshot) -> Self {
        let mut index = Self {
            indexed: snapshot.ensure_indexed().then_some(snapshot),
            blocks: HashMap::new(),
            root_parents: HashMap::new(),
            has_duplicate_ids: false,
        };
        if index.indexed.is_some() {
            return index;
        }
        for node in snapshot.root.iter().flat_map(BlockNode::walk) {
            for (pos, child) in node.children.iter().enumerate() {
                index.root_parents.entry(&*child.id).or_insert((node, pos));
            }
        }
        let trees = snapshot.root.iter().chain(&snapshot.detached);
        for node in trees.flat_map(BlockNode::walk) {
            let entry = index.blocks.entry(&*node.id);
            index.has_duplicate_ids |= matches!(entry, Entry::Occupied(_));
            entry.or_insert(node);
        }
        index
    }

    pub(super) fn block(&self, id: &str) -> Option<&'a BlockNode> {
        self.indexed
            .map_or_else(|| self.blocks.get(id).copied(), |page| page.block(id))
    }

    pub(super) fn parent_of(&self, id: &str) -> Option<(&'a BlockNode, usize)> {
        let mapped = || self.root_parents.get(id).copied();
        self.indexed.map_or_else(mapped, |page| page.parent_of(id))
    }

    /// Root-tree ancestors of `id`, nearest first. Duplicate IDs can make a parent cycle, so
    /// the steps have a limit.
    pub(super) fn ancestors(&self, id: &str) -> impl Iterator<Item = &'a BlockNode> + '_ {
        let up = |id: &str| self.parent_of(id).map(|(parent, _)| parent);
        let limit = self
            .indexed
            .map_or(self.blocks.len(), |_| MAX_BLOCK_DEPTH + 1);
        std::iter::successors(up(id), move |node| up(&node.id)).take(limit)
    }
}

/// Child lists, parents and collapsed flags of blocks moved since an indexed snapshot, read
/// through to the snapshot for the blocks not moved yet.
pub(super) struct MovedTree<'a, 'i> {
    pub(super) index: &'i SnapshotParentIndex<'a>,
    children: HashMap<&'a str, Vec<&'a str>>,
    pub(super) parents: HashMap<&'a str, &'a str>,
    pub(super) expanded: HashSet<&'a str>,
}

impl<'a, 'i> MovedTree<'a, 'i> {
    pub(super) fn new(index: &'i SnapshotParentIndex<'a>) -> Self {
        let (children, parents, expanded) = Default::default();
        Self {
            index,
            children,
            parents,
            expanded,
        }
    }

    pub(super) fn parent(&self, id: &str) -> Option<&'a str> {
        let moved = self.parents.get(id).copied();
        moved.or_else(|| Some(self.index.parent_of(id)?.0.id.as_str()))
    }

    pub(super) fn children(&mut self, id: &'a str) -> &mut Vec<&'a str> {
        let node = self.index.block(id);
        let ids = node
            .into_iter()
            .flat_map(|n| &n.children)
            .map(|c| c.id.as_str());
        self.children.entry(id).or_insert_with(|| ids.collect())
    }

    /// The level of `id` while it is a collapsed heading.
    pub(super) fn collapsed_heading(&self, id: &str) -> Option<u8> {
        let node = self.index.block(id)?;
        let folded = matches!(node.content, BlockContent::Paragraph { collapsed, .. } if collapsed);
        node.heading_level()
            .filter(|_| folded && !self.expanded.contains(id))
    }
}

impl PlaygroundView {
    /// Set or clear whole-block selection (`editor.block_selection`), committing any active IME
    /// preedit, clearing text selection, and synchronizing awareness and platform input handlers.
    pub(crate) fn set_block_selection(
        &mut self,
        ids: Vec<String>,
        keep_keyboard: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_active_preedit(w, cx);
        self.editor.selection = None;
        self.pending_media_pick = None;
        let first = ids.first().cloned();
        let last = ids.last().cloned();
        self.editor.block_selection = ids;
        self.editor.block_selection_anchor = first;
        self.editor.block_selection_focus = last;
        self.keep_keyboard_on_block_selection = keep_keyboard;
        if !keep_keyboard {
            self.block_selection_return_caret = None;
        }
        self.editor.pending_marks.clear();
        self.editor.last_typing = None;
        self.editor.goal_x = None;
        self.editor.dragging = false;
        self.announce_selection(cx);
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
        self.reset_caret_blink(cx);
        w.notify_text_input_changed(&self.editor_focus);
        w.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    pub(crate) fn block_selection_slice(&self) -> Option<crate::clipboard::Slice> {
        self.slice_for_block_ids(&self.editor.block_selection)
    }

    /// Build a clipboard/duplicate [`crate::clipboard::Slice`] for the given `block_ids` (and
    /// their full nested subtrees, including `affine:database` row children) without mutating
    /// `self.editor.block_selection`.
    pub(crate) fn slice_for_block_ids(
        &self,
        block_ids: &[String],
    ) -> Option<crate::clipboard::Slice> {
        if block_ids.is_empty() {
            return None;
        }
        let snapshot = self.page_snapshot()?;
        let page = self.page()?;
        let root = snapshot.root.as_ref()?;
        let index = SnapshotParentIndex::new(snapshot);
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for id in block_ids {
            if let Some(node) = index.block(id) {
                for desc in node.walk() {
                    ids.insert(desc.id.as_str());
                }
            } else {
                ids.insert(id.as_str());
            }
        }
        let scope = self.active_content_scope();
        let scope_roots = scope.content_roots(root);
        let mut selected = BTreeMap::new();
        for node in scope_roots.iter().copied().flat_map(BlockNode::walk) {
            if !ids.contains(node.id.as_str()) {
                continue;
            }
            let delta = if text_content(node).is_some() {
                page.read_editable_text(&node.id).ok()?.0.delta
            } else {
                Vec::new()
            };
            selected.insert(
                node.id.clone(),
                crate::clipboard::SliceBlock::from_node(
                    node,
                    page.export_slice_props(&node.id).ok()?,
                    &delta,
                ),
            );
        }
        let mut blocks = Vec::new();
        for child in scope_roots {
            crate::clipboard::SliceBlock::keep_selected(child, &mut selected, &mut blocks);
        }
        (!blocks.is_empty()).then(|| {
            crate::clipboard::Slice::new(
                self.state.workspace.room(),
                self.page_id.as_deref().unwrap_or(""),
                blocks,
            )
        })
    }

    pub(crate) fn delete_selected_blocks(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        let ids = self.editor.block_selection.clone();
        self.delete_blocks_by_ids(&ids, w, cx)
    }

    pub(crate) fn delete_blocks_by_ids(
        &mut self,
        target_ids: &[String],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == crate::PlaygroundMode::Page && self.page_readonly {
            return Ok(());
        }
        if target_ids.is_empty() {
            return Ok(());
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return Ok(());
        };
        let Some(root) = snapshot.root.as_ref() else {
            return Ok(());
        };
        let index = SnapshotParentIndex::new(&snapshot);
        let selected_set: BTreeSet<&str> = target_ids.iter().map(String::as_str).collect();
        // Only remove top-level selected blocks (skip descendants whose ancestor is also selected).
        let mut top_selected: Vec<(String, String)> = Vec::new();
        for id in target_ids {
            if !index
                .ancestors(id)
                .any(|a| selected_set.contains(a.id.as_str()))
                && let Some((parent, _)) = index.parent_of(id)
            {
                top_selected.push((parent.id.clone(), id.clone()));
            }
        }
        let first_parent_id = top_selected
            .first()
            .map(|(parent_id, _)| parent_id.clone())
            .or_else(|| self.active_content_scope().default_parent_id(root));
        let fallback_slot = first_parent_id
            .as_deref()
            .and_then(|id| snapshot.block(id))
            .map(|parent| paragraph_slot(&snapshot, parent, 0))
            .map(|(parent, slot)| (parent.id.clone(), slot as u64));
        let deleted_subtree_ids: BTreeSet<String> = (top_selected.iter())
            .filter_map(|(_, id)| index.block(id))
            .flat_map(BlockNode::walk)
            .map(|node| node.id.clone())
            .collect();
        let return_caret_id = (self.block_selection_return_caret.take())
            .filter(|id| !deleted_subtree_ids.contains(id) && snapshot.block(id).is_some());
        let keep_kb = std::mem::take(&mut self.keep_keyboard_on_block_selection);
        let prev_editable_before_deleted = self.flow_layout().and_then(|layout| {
            let first_deleted_idx = layout
                .blocks
                .iter()
                .position(|b| deleted_subtree_ids.contains(&b.block_id))?;
            layout.blocks[..first_deleted_idx]
                .iter()
                .rev()
                .find(|b| {
                    b.editable()
                        && !matches!(b.body.kind, block_flow::FlowKind::Title)
                        && !deleted_subtree_ids.contains(&b.block_id)
                })
                .map(|b| {
                    (
                        b.block_id.clone(),
                        b.body.plain.encode_utf16().count() as u64,
                    )
                })
        });
        let remaining_editable = self.flow_layout().and_then(|layout| {
            layout
                .blocks
                .iter()
                .find(|b| {
                    b.editable()
                        && !matches!(b.body.kind, block_flow::FlowKind::Title)
                        && !deleted_subtree_ids.contains(&b.block_id)
                })
                .map(|b| b.block_id.clone())
        });
        let fallback_id = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let fallback = (fallback_slot.as_ref())
            .filter(|_| remaining_editable.is_none())
            .map(|(parent_id, slot)| (fallback_id.as_str(), parent_id.as_str(), *slot));
        let splice =
            self.delete_selection_splice_candidate(&snapshot, &top_selected, fallback.is_some());
        let page = self.page_mut()?;
        let commit = page.delete_selected_blocks(&top_selected, fallback, now)?;
        self.clear_block_selection_fields();
        self.editor.selection = if fallback.is_some() {
            Some(DocumentSelection::caret(DocPoint::new(fallback_id, 0)))
        } else if keep_kb {
            (return_caret_id.map(|id| (id, 0)))
                .or(prev_editable_before_deleted)
                .map(|(id, offset)| DocumentSelection::caret(DocPoint::new(id, offset)))
        } else {
            None
        };
        self.editor.last_typing = None;
        // The snapshot cache updates its page in place only while no other holder shares it.
        drop(snapshot);
        self.did_edit(commit, None, w, cx);
        self.arm_delete_selection_splice(splice);
        if self.editor.selection.is_some() {
            self.reset_caret_blink(cx);
        }
        Ok(())
    }

    pub(super) fn handle_block_selection_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.editor.block_selection.is_empty() {
            return Ok(false);
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let key = e.keystroke.key.as_str();
        if cmd && let Some(command) = conversion_shortcut(key, m.alt, m.shift) {
            self.convert_selected_blocks(command, w, cx)?;
            return Ok(true);
        }
        match key {
            "up" | "down" if !cmd && !m.alt => {
                self.navigate_block_selection(key == "up", m.shift, w, cx);
                Ok(true)
            }
            "tab" if !cmd && !m.alt => {
                let ids = self.editor.block_selection.clone();
                self.indent_or_outdent_blocks(&ids, m.shift, None, w, cx)?;
                Ok(true)
            }
            "escape" => {
                self.clear_block_selection_fields();
                self.announce_selection(cx);
                w.notify_text_selection_changed(&self.editor_focus);
                cx.notify();
                Ok(true)
            }
            "backspace" | "delete" if m.number_of_modifiers() == 0 => {
                self.delete_selected_blocks(w, cx)?;
                Ok(true)
            }
            "backspace" | "delete" => Ok(true),
            "enter" => {
                if self.editor.block_selection.len() == 1
                    && let Some(single_id) = self.editor.block_selection.first().cloned()
                    && let Some(snapshot) = self.snapshot.as_ref()
                    && let Some(node) = snapshot.block(&single_id)
                    && !matches!(node.content, BlockContent::Page { .. })
                    && let Some(text) = text_content(node)
                {
                    let len = text.encode_utf16().count() as u64;
                    self.change_selection(
                        DocumentSelection::caret(DocPoint::new(single_id, len)),
                        w,
                        cx,
                    );
                    return Ok(true);
                }
                let last_id = self.editor.block_selection.last().cloned();
                if let Some(last_id) = last_id
                    && let Some(snapshot) = self.snapshot.clone()
                    && let Some((parent, slot)) = parent_of(&snapshot, &last_id)
                {
                    let (parent, insert_slot) = paragraph_slot(
                        &snapshot,
                        parent,
                        blocksuite_playground_doc::read::slot_after_collapsed_heading(parent, slot),
                    );
                    let new_id = self.fresh_block_id();
                    let now = self.now_ms(cx) as u64;
                    let page = self.page_mut()?;
                    page.stop_capturing()?;
                    let commit = page.add_block(
                        &new_id,
                        paragraph(),
                        Some(&parent.id),
                        Some(insert_slot as u64),
                        now,
                    )?;
                    self.clear_block_selection_fields();
                    self.editor.selection =
                        Some(DocumentSelection::caret(DocPoint::new(new_id, 0)));
                    self.editor.last_typing = None;
                    self.did_edit(commit, None, w, cx);
                }
                Ok(true)
            }
            "c" | "x" if cmd => {
                if let Some(slice) = self.block_selection_slice() {
                    self.write_clipboard_slice(&slice, cx);
                    if key == "x" {
                        self.delete_selected_blocks(w, cx)?;
                    }
                }
                Ok(true)
            }
            "a" if cmd => {
                self.select_all_blocks(w, cx);
                Ok(true)
            }
            "z" if cmd => {
                self.clear_block_selection_fields();
                self.history(m.shift, w, cx)?;
                Ok(true)
            }
            "y" if cmd => {
                self.clear_block_selection_fields();
                self.history(true, w, cx)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn navigate_block_selection(
        &mut self,
        up: bool,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = if self.mode == crate::PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        let Some(layout) = layout else {
            return;
        };
        let body: Vec<&crate::block_flow::FlowBlock> = layout
            .blocks
            .iter()
            .filter(|b| !matches!(b.body.kind, block_flow::FlowKind::Title))
            .collect();
        if body.is_empty() {
            return;
        }
        if shift {
            let anchor_id = self
                .editor
                .block_selection_anchor
                .clone()
                .or_else(|| {
                    if up {
                        self.editor.block_selection.first().cloned()
                    } else {
                        self.editor.block_selection.last().cloned()
                    }
                })
                .unwrap_or_else(|| body[0].block_id.clone());
            let focus_id = self
                .editor
                .block_selection_focus
                .clone()
                .unwrap_or_else(|| anchor_id.clone());
            let Some(anchor_idx) = body.iter().position(|b| b.block_id == anchor_id) else {
                return;
            };
            let focus_idx = body
                .iter()
                .position(|b| b.block_id == focus_id)
                .unwrap_or(anchor_idx);
            let next_idx = if up {
                focus_idx.saturating_sub(1)
            } else {
                (focus_idx + 1).min(body.len() - 1)
            };
            let lo = anchor_idx.min(next_idx);
            let hi = anchor_idx.max(next_idx);
            self.editor.block_selection =
                body[lo..=hi].iter().map(|b| b.block_id.clone()).collect();
            self.editor.block_selection_anchor = Some(anchor_id);
            self.editor.block_selection_focus = Some(body[next_idx].block_id.clone());
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
            return;
        }
        let edge_id = if up {
            self.editor.block_selection.first()
        } else {
            self.editor.block_selection.last()
        };
        let Some(cur_idx) = edge_id.and_then(|id| body.iter().position(|b| b.block_id == *id))
        else {
            return;
        };
        let target_idx = if up {
            let Some(prev) = cur_idx.checked_sub(1) else {
                return;
            };
            prev
        } else if cur_idx + 1 < body.len() {
            cur_idx + 1
        } else {
            return;
        };
        let target = body[target_idx];
        if target.editable() {
            let offset = if up {
                target.body.plain.encode_utf16().count() as u64
            } else {
                0
            };
            self.change_selection(
                DocumentSelection::caret(DocPoint::new(&target.block_id, offset)),
                w,
                cx,
            );
        } else {
            self.editor.block_selection = vec![target.block_id.clone()];
            self.editor.block_selection_anchor = Some(target.block_id.clone());
            self.editor.block_selection_focus = Some(target.block_id.clone());
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(crate) fn run_selection_copy(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target.or_else(|| self.capture_context_target()) {
            self.execute_copy_or_cut_on_target(&target, false, window, cx);
        }
    }

    pub(crate) fn run_selection_cut(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target.or_else(|| self.capture_context_target()) {
            self.execute_copy_or_cut_on_target(&target, true, window, cx);
        }
    }

    pub(crate) fn run_selection_paste(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target.or_else(|| self.capture_context_target()) else {
            return;
        };
        if !self.can_execute_paste_on_target(&target) {
            return;
        }
        if let Some(item) = cx.read_from_clipboard()
            && Self::clipboard_item_has_pasteable_content(&item)
        {
            self.execute_paste_on_target(&target, item, window, cx);
            return;
        }
        let read_task = cx.read_from_clipboard_async();
        self.spawn_context_paste_task(read_task, target, window, cx);
    }

    pub(crate) fn run_selection_select_all(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target.or_else(|| self.capture_context_target()) else {
            return;
        };
        match target.kind {
            crate::overlays::ContextTargetKind::TableCell { .. } => {
                let _ = self.table_cell_input(window, cx, |c| {
                    let end = blocksuite_editor::inline_input::utf16_len(&c.input.text);
                    c.input.select(0..end);
                });
            }
            crate::overlays::ContextTargetKind::EdgelessLabel { .. } => {
                let _ = self.edgeless_label_input(window, cx, |ed| {
                    let end = blocksuite_editor::inline_input::utf16_len(&ed.input.text);
                    ed.select(0..end);
                });
            }
            crate::overlays::ContextTargetKind::BlockSelection { .. } => {
                self.select_all_blocks(window, cx);
            }
            crate::overlays::ContextTargetKind::BodySelection { .. } => {
                self.select_all_progressive(window, cx);
            }
            crate::overlays::ContextTargetKind::NonEditableSurface => {}
        }
    }

    /// `Mod+A` on a text selection, as BlockSuite's `textCommonKeymap`: the whole text of the
    /// block where the selection starts, then that block, then every block (the block
    /// selection's own `Mod+A`). The page title is an editing host of its own, so it keeps its
    /// whole text, and a block without text selects every block at once.
    pub(crate) fn select_all_progressive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let layout = if self.mode == PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        let (Some(sel), Some(layout)) = (self.editor.selection.clone(), layout) else {
            return;
        };
        let Some((start, end, ..)) = sel.ordered(&layout) else {
            return;
        };
        let id = start.block_id.clone();
        let node = self.snapshot.as_ref().and_then(|s| s.block(&id));
        let Some(text) = node.and_then(text_content) else {
            return self.select_all_blocks(w, cx);
        };
        let full_len = text.encode_utf16().count() as u64;
        let is_title = matches!(node.map(|n| &n.content), Some(BlockContent::Page { .. }));
        let whole = start.offset() == 0 && (end.block_id != id || end.offset() == full_len);
        if whole && !is_title {
            self.set_block_selection(vec![id], false, w, cx);
        } else {
            let anchor = DocPoint::new(&id, 0);
            let focus = DocPoint::new(&id, full_len);
            self.change_selection(DocumentSelection { anchor, focus }, w, cx);
        }
    }

    pub(crate) fn select_all_blocks(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let ids = self.all_scope_block_ids();
        if !ids.is_empty() {
            self.editor.selection = None;
            self.editor.block_selection_anchor = ids.first().cloned();
            self.editor.block_selection_focus = ids.last().cloned();
            self.editor.block_selection = ids;
            self.editor.pending_marks.clear();
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(crate) fn open_link_bar_shortcut(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let width = self
            .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
            .column_width;
        let Some(layout) = self.ensure_layout(width, w) else {
            return;
        };
        let Some(selection_format) = self.selection_format(&layout) else {
            return;
        };
        let now_ms = self.now_ms(cx);
        let before = self.link_input_state();
        self.overlays.open_link_field(&selection_format, now_ms);
        self.sync_link_input(before, w, cx);
    }

    /// Append viewport-culled whole-block selection highlight elements using the cached
    /// world-space selection rectangles when layout, revision, and selection ids are unchanged.
    pub(super) fn block_selection_elements(
        &mut self,
        layout: &std::rc::Rc<crate::block_flow::FlowLayout>,
        v: crate::block_flow::PageViewport,
        palette: &crate::theme::Palette,
        el: &mut Vec<ui::AnyElement>,
    ) {
        if self.editor.block_selection.is_empty() {
            return;
        }
        let cache_hit = self
            .overlays
            .block_selection_rects_cache
            .as_ref()
            .is_some_and(|c| {
                c.key.matches(self.doc_rev, layout)
                    && c.selected_ids.as_slice() == self.editor.block_selection.as_slice()
            });
        if !cache_hit {
            let items = overlays::block_selection_visual_items(
                self.snapshot.as_deref(),
                layout,
                &self.editor.block_selection,
            );
            let (rects, is_surface_ref) = items
                .into_iter()
                .map(|i| (i.rect, i.is_surface_ref))
                .unzip();
            self.overlays.block_selection_rects_cache = Some(overlays::BlockSelectionRectsCache {
                key: overlays::LayoutCacheKey::new(self.doc_rev, layout),
                selected_ids: self.editor.block_selection.clone(),
                rects,
                is_surface_ref,
            });
        }
        let Some(cache) = self.overlays.block_selection_rects_cache.as_ref() else {
            return;
        };
        let frame_border_active = self
            .theme
            .css_var("--affine-v2-edgeless-frame-border-active")
            .unwrap_or(palette.brand);
        let mut first_block = true;
        for (&r, &is_surface_ref) in cache.rects.iter().zip(&cache.is_surface_ref) {
            if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
                continue;
            }
            let base = ui::div()
                .absolute()
                .left(px(v.column_x + r.x))
                .top(px(r.y - v.scroll_y))
                .w(px(r.w.max(1.0)))
                .h(px(r.h));
            let mut d = if is_surface_ref {
                base.rounded(px(8.0))
                    .border_1()
                    .border_color(frame_border_active)
            } else {
                base.rounded(px(4.0)).bg(palette.brand.opacity(0.14))
            };
            if r.y >= v.scroll_y
                && r.bottom() <= v.scroll_y + v.height
                && std::mem::take(&mut first_block)
            {
                d = d.snapshot(
                    ui::snap_id!("page.block_selection"),
                    Some(ui::snap_id!("{}", crate::block_flow::PAGE_SURFACE_ID)),
                );
            }
            el.push(d.into_any_element());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: "affine:divider".into(),
            version: None,
            content: BlockContent::Divider,
            props: Default::default(),
            children,
        }
    }

    fn snapshot(root: BlockNode, detached: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "index".into(),
            root: Some(root),
            detached,
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn snapshot_parent_index_matches_first_match_scans_over_root_detached_and_duplicates() {
        let leaf = |id| node(id, Vec::new());
        let cases = [
            (
                snapshot(node("r", vec![node("a", vec![leaf("x")])]), vec![leaf("d")]),
                false,
            ),
            (
                snapshot(
                    node(
                        "r",
                        vec![
                            node("a", vec![leaf("x"), leaf("y")]),
                            node("b", vec![leaf("x"), leaf("c")]),
                            node("a", vec![leaf("z")]),
                        ],
                    ),
                    vec![node("d", vec![leaf("e"), leaf("y")]), leaf("c")],
                ),
                true,
            ),
        ];
        for (snapshot, duplicates) in &cases {
            let index = SnapshotParentIndex::new(snapshot);
            assert_eq!(index.has_duplicate_ids, *duplicates);
            for id in ["r", "a", "b", "c", "d", "e", "x", "y", "z", "missing"] {
                let by_index = index.block(id).map(|n| n as *const BlockNode);
                let by_scan = snapshot.block(id).map(|n| n as *const BlockNode);
                assert_eq!(by_index, by_scan, "block {id}");
                let parent = |found: Option<(&BlockNode, usize)>| {
                    found.map(|(n, pos)| (n as *const BlockNode, pos))
                };
                assert_eq!(
                    parent(index.parent_of(id)),
                    parent(parent_of(snapshot, id)),
                    "parent {id}"
                );
            }
        }
        // A long page with unique IDs needs no maps, and gives what the maps give.
        let rows = (0..40).map(|i| node(&format!("p{i}"), vec![node(&format!("c{i}"), vec![])]));
        let long = snapshot(
            node("r", vec![node("n", rows.collect())]),
            vec![node("d", vec![leaf("e")])],
        );
        let index = SnapshotParentIndex::new(&long);
        assert!(index.indexed.is_some() && index.blocks.is_empty() && !index.has_duplicate_ids);
        let ids = |id: &str| -> Vec<&str> { index.ancestors(id).map(|a| a.id.as_str()).collect() };
        for (id, found, want) in [
            ("r", true, &[][..]),
            ("n", true, &["r"]),
            ("p7", true, &["n", "r"]),
            ("c39", true, &["p39", "n", "r"]),
            ("d", true, &[]),
            ("e", true, &[]),
            ("missing", false, &[]),
        ] {
            assert_eq!(index.block(id).is_some_and(|n| n.id == id), found, "{id}");
            assert_eq!(ids(id), want, "{id}");
        }
        assert_eq!(index.parent_of("p7").map(|(_, slot)| slot), Some(7));

        let index = SnapshotParentIndex::new(&cases[1].0);
        assert!(index.block("z").is_some(), "a duplicate keeps its subtree");

        // Duplicate IDs can make `parent_of` loop: `q` is the parent of `p`, and `p` of `q`.
        let cycle = snapshot(node("q", vec![node("p", vec![leaf("q")])]), Vec::new());
        let index = SnapshotParentIndex::new(&cycle);
        assert_eq!(index.ancestors("p").count(), 2);
    }

    use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
    use ui::{AppContext, EntityInputHandler, Keystroke, Modifiers};

    use crate::{DocState, HOME_PAGE_ID};

    enum Step {
        Key(&'static str, Modifiers),
        Type(&'static str),
        /// Drags a block by its handle to the gap after `above` (and before `below`, when not
        /// empty), at a nesting depth, and drops it there unless `hold`.
        Drag {
            block: &'static str,
            above: &'static str,
            below: &'static str,
            depth: usize,
            hold: bool,
        },
        /// Releases a held drag where the pointer is, without moving it.
        Release,
        /// An edit from elsewhere: moves `block` from `parent` to the note, after `parent`.
        MoveToNote {
            block: &'static str,
            parent: &'static str,
        },
    }

    fn mods(cmd: bool, shift: bool, alt: bool) -> Modifiers {
        Modifiers {
            platform: cmd && cfg!(target_os = "macos"),
            control: cmd && !cfg!(target_os = "macos"),
            shift,
            alt,
            ..Default::default()
        }
    }

    fn key_down(key: &str, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn key(name: &'static str) -> Step {
        Step::Key(name, Modifiers::default())
    }

    fn cmd(name: &'static str) -> Step {
        Step::Key(name, mods(true, false, false))
    }

    fn page_doc(blocks: &[(&str, Option<&str>, BlockSpec)]) -> DocState {
        let mut state = DocState::new(HOME_PAGE_ID, 17).unwrap();
        state.workspace.create_page(HOME_PAGE_ID, "Doc", 1).unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let title = BlockSpec::Page {
            title: "Doc".into(),
        };
        page.add_block("root", title, None, None, 1).unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("note", note, Some("root"), None, 2).unwrap();
        for (t, (id, parent, spec)) in blocks.iter().enumerate() {
            let parent = Some(parent.unwrap_or("note"));
            page.add_block(*id, spec.clone(), parent, None, 3 + t as u64)
                .unwrap();
        }
        state
    }

    fn para(kind: ParagraphType, text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: kind,
            text: text.into(),
        }
    }

    fn todo(text: &str) -> BlockSpec {
        BlockSpec::List {
            list_type: ListType::Todo,
            text: text.into(),
            checked: false,
            order: None,
        }
    }

    /// `(id, type, text, depth)` of every block under the note, in document order.
    fn outline(view: &PlaygroundView) -> Vec<(String, String, String, usize)> {
        fn walk(n: &BlockNode, depth: usize, out: &mut Vec<(String, String, String, usize)>) {
            let kind = match &n.content {
                BlockContent::Paragraph { kind, .. } => kind.as_str(),
                BlockContent::List { kind, .. } => kind.as_str(),
                BlockContent::Code { .. } => "code",
                _ => "other",
            };
            let text = text_content(n).unwrap_or_default().to_string();
            out.push((n.id.clone(), kind.into(), text, depth));
            for c in &n.children {
                walk(c, depth + 1, out);
            }
        }
        let snap = view.page_snapshot().unwrap();
        let note = snap.block("note").unwrap();
        let mut out = Vec::new();
        for c in &note.children {
            walk(c, 0, &mut out);
        }
        out
    }

    #[test]
    fn delete_of_50_blocks_skips_covered_children_and_keeps_the_other_blocks() {
        let names: Vec<String> = (0..80).map(|i| format!("p{i}")).collect();
        let mut blocks: Vec<_> = names
            .iter()
            .map(|id| (id.as_str(), None, para(ParagraphType::Text, id)))
            .collect();
        for (child, parent) in [("in", "p20"), ("kept", "p5"), ("lone", "p6")] {
            blocks.push((child, Some(parent), para(ParagraphType::Text, child)));
        }
        run_steps(
            page_doc(&blocks),
            DocumentSelection::caret(DocPoint::new("p0", 0)),
            &[],
            |view, w, cx| {
                let before = outline(view);
                // `in` goes with its parent, and `lone` goes without its parent.
                let mut ids = names[10..60].to_vec();
                ids.extend(["in".to_string(), "lone".to_string(), "missing".to_string()]);
                view.set_block_selection(ids.clone(), false, w, cx);
                view.delete_selected_blocks(w, cx).unwrap();
                let mut want = before.clone();
                want.retain(|(id, ..)| !ids.contains(id));
                assert_eq!(want.len(), 80 + 3 - 52);
                assert_eq!(outline(view), want);
                assert!(view.editor.block_selection.is_empty());
                view.history(false, w, cx).unwrap();
                assert_eq!(outline(view), before, "one undo step");
            },
        );
    }

    /// Opens `doc` in a 1280 × 800 headless view, places `selection`, and runs `steps` with a
    /// frame between each; `check` reads the view after the last step.
    fn run_steps(
        doc: DocState,
        selection: DocumentSelection,
        steps: &[Step],
        check: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>),
    ) {
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        app.update(|cx| win.update(cx, |v, _, cx| v.set_document(doc, cx)).unwrap());
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| v.select_document_range(selection, w, cx))
                .unwrap()
        });
        let update =
            |f: &mut dyn FnMut(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
                hw.request_frame();
                app.update(|cx| win.update(cx, |v, w, cx| f(v, w, cx)).unwrap());
            };
        let mut at = ui::point(ui::px(0.0), ui::px(0.0));
        let release = |at| {
            move |v: &mut PlaygroundView, w: &mut Window, cx: &mut Context<PlaygroundView>| {
                let event = ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position: at,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                };
                v.root_mouse_up(&event, w, cx);
            }
        };
        for step in steps {
            match step {
                Step::Key(name, modifiers) => {
                    update(&mut |v, w, cx| v.editor_key_down(&key_down(name, *modifiers), w, cx))
                }
                Step::Type(text) => {
                    update(&mut |v, w, cx| v.replace_text_in_range(None, text, w, cx))
                }
                Step::Drag {
                    block,
                    above,
                    below,
                    depth,
                    hold,
                } => {
                    let start = crate::overlays::OverlayEvent::DragStart(block.to_string());
                    let mut start = Some(start);
                    update(&mut |v, w, cx| v.dispatch_overlay(start.take().unwrap(), w, cx));
                    update(&mut |v, w, cx| {
                        let layout = v.flow_layout().unwrap();
                        let top = layout.block(above).unwrap().rect().bottom();
                        let bottom = layout.block(below).map_or(top, |b| b.rect().y);
                        let x = crate::block_flow::page_geometry(1280.0).column_x
                            + *depth as f32 * 24.0
                            + 8.0;
                        let y = crate::TOPBAR_HEIGHT + (top + bottom) * 0.5;
                        at = ui::point(ui::px(x), ui::px(y));
                        let event = ui::MouseMoveEvent {
                            position: at,
                            pressed_button: Some(ui::MouseButton::Left),
                            modifiers: Modifiers::none(),
                        };
                        v.root_mouse_move(&event, w, cx);
                    });
                    if !hold {
                        update(&mut release(at));
                    }
                }
                Step::Release => update(&mut release(at)),
                Step::MoveToNote { block, parent } => update(&mut |v, _, cx| {
                    let slot = (v.page_snapshot().unwrap().block("note").unwrap().children)
                        .iter()
                        .position(|c| c.id == *parent)
                        .unwrap() as u64;
                    let moved = v.edit_page(cx, |page| {
                        page.reparent_block(block, parent, "note", slot + 1, 5_000)
                    });
                    assert!(moved.is_ok(), "{block} moves out of {parent}");
                }),
            }
        }
        hw.request_frame();
        app.update(|cx| win.update(cx, check).unwrap());
    }

    fn range(anchor: (&str, u64), focus: (&str, u64)) -> DocumentSelection {
        DocumentSelection {
            anchor: DocPoint::new(anchor.0, anchor.1),
            focus: DocPoint::new(focus.0, focus.1),
        }
    }

    fn caret(id: &str, offset: u64) -> DocumentSelection {
        range((id, offset), (id, offset))
    }

    /// The selection as `(text block, UTF-16 length)` of a whole-text selection or the ids of
    /// a block selection.
    fn shape(view: &PlaygroundView) -> (Option<(String, u64)>, Vec<String>) {
        let text = view.document_selection().map(|sel| {
            let same = sel.anchor.block_id == sel.focus.block_id && sel.anchor.offset() == 0;
            let id = if same {
                sel.anchor.block_id.clone()
            } else {
                "?".into()
            };
            (id, sel.focus.offset())
        });
        (text, view.block_selection().to_vec())
    }

    fn text(id: &str, len: u64) -> (Option<(String, u64)>, Vec<String>) {
        (Some((id.into(), len)), Vec::new())
    }

    fn blocks(ids: &[&str]) -> (Option<(String, u64)>, Vec<String>) {
        (None, ids.iter().map(|id| id.to_string()).collect())
    }

    #[test]
    fn mod_a_widens_text_then_block_then_page_and_backspace_and_undo_follow() {
        let doc = || {
            page_doc(&[
                ("h1", None, para(ParagraphType::H1, "Head")),
                ("p", None, para(ParagraphType::Text, "Body text")),
                ("h2", None, para(ParagraphType::H2, "Sub")),
                ("l1", None, todo("L1")),
                ("l1c", Some("l1"), todo("Child")),
                ("l2", None, todo("L2")),
                ("q", None, para(ParagraphType::Quote, "Ref")),
                (
                    "code",
                    None,
                    BlockSpec::Code {
                        text: "fn x()".into(),
                        language: None,
                        caption: String::new(),
                    },
                ),
                ("e", None, para(ParagraphType::Text, "")),
            ])
        };
        let all = vec!["h1", "p", "h2", "l1", "l1c", "l2", "q", "code", "e"];
        let without = |gone: &[&str]| -> Vec<&'static str> {
            all.iter()
                .copied()
                .filter(|id| !gone.contains(id))
                .collect()
        };
        let cases = [
            ("caret x1", caret("p", 4), 1, text("p", 9), all.clone()),
            (
                "caret x2",
                caret("p", 4),
                2,
                blocks(&["p"]),
                without(&["p"]),
            ),
            ("caret x3", caret("p", 4), 3, blocks(&all), vec![]),
            (
                "part",
                range(("p", 2), ("p", 5)),
                1,
                text("p", 9),
                all.clone(),
            ),
            (
                "whole backward",
                range(("p", 9), ("p", 0)),
                1,
                blocks(&["p"]),
                without(&["p"]),
            ),
            (
                "empty x1",
                caret("e", 0),
                1,
                blocks(&["e"]),
                without(&["e"]),
            ),
            ("empty x2", caret("e", 0), 2, blocks(&all), vec![]),
            (
                "heading x2",
                caret("h1", 1),
                2,
                blocks(&["h1"]),
                without(&["h1"]),
            ),
            (
                "quote x2",
                caret("q", 3),
                2,
                blocks(&["q"]),
                without(&["q"]),
            ),
            (
                "nested x2",
                caret("l1c", 2),
                2,
                blocks(&["l1c"]),
                without(&["l1c"]),
            ),
            (
                "parent x2",
                caret("l1", 0),
                2,
                blocks(&["l1"]),
                without(&["l1", "l1c"]),
            ),
            ("code x1", caret("code", 3), 1, text("code", 6), all.clone()),
            (
                "code x2",
                caret("code", 3),
                2,
                blocks(&["code"]),
                without(&["code"]),
            ),
            ("code x3", caret("code", 3), 3, blocks(&all), vec![]),
            (
                "from start",
                range(("p", 0), ("h2", 2)),
                1,
                blocks(&["p"]),
                without(&["p"]),
            ),
            (
                "from middle",
                range(("p", 3), ("h2", 2)),
                1,
                text("p", 9),
                all.clone(),
            ),
            (
                "title x1",
                caret("root", 1),
                1,
                text("root", 3),
                all.clone(),
            ),
            (
                "title x3",
                caret("root", 1),
                3,
                text("root", 3),
                all.clone(),
            ),
        ];
        for (name, selection, presses, want, survivors) in cases {
            for touch in [false, true] {
                let name = format!("{name} touch={touch}");
                let steps: Vec<Step> = (0..presses).map(|_| cmd("a")).collect();
                let doc = doc();
                let check = |v: &mut PlaygroundView, w: &mut Window, cx: &mut Context<_>| {
                    let before = outline(v);
                    if touch {
                        // The touch menu reaches the same entry as the key.
                        v.select_document_range(selection.clone(), w, cx);
                        for _ in 0..presses {
                            v.selection_select_all(w, cx);
                        }
                    }
                    assert_eq!(shape(v), want, "{name}: selection");
                    v.editor_key_down(&key_down("backspace", Modifiers::default()), w, cx);
                    let ids: Vec<String> = outline(v).into_iter().map(|b| b.0).collect();
                    let left: Vec<&str> = ids
                        .iter()
                        .map(String::as_str)
                        .filter(|id| all.contains(id))
                        .collect();
                    assert_eq!(left, survivors, "{name}: blocks after Backspace");
                    v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                    assert_eq!(outline(v), before, "{name}: Undo restores the page");
                };
                let steps = if touch { &[][..] } else { &steps[..] };
                run_steps(doc, selection.clone(), steps, check);
            }
        }
    }

    #[test]
    fn block_selection_delete_updates_the_snapshot_in_place_without_a_validation_copy() {
        let ids: Vec<String> = (0..12).map(|i| format!("p{i}")).collect();
        let rows: Vec<_> = (ids.iter())
            .map(|id| (id.as_str(), None, para(ParagraphType::Text, "Body")))
            .collect();
        for selected in [5..6, 3..9] {
            // A copy from a peer has no raw session access and no validation copy.
            let source = page_doc(&rows);
            let mut doc = DocState::new(HOME_PAGE_ID, 18).unwrap();
            doc.workspace.create_page(HOME_PAGE_ID, "Doc", 1).unwrap();
            let update = (source.workspace.page(HOME_PAGE_ID).unwrap())
                .encode_update_v1()
                .unwrap();
            let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.apply_remote_update_v1(&update).unwrap();
            run_steps(doc, caret("p0", 0), &[], |v, w, cx| {
                v.editor.block_selection = ids[selected.clone()].to_vec();
                let before = v.snapshot.as_ref().map(std::sync::Arc::as_ptr);
                v.editor_key_down(&key_down("backspace", Modifiers::default()), w, cx);
                assert!(!v.page_mut().unwrap().has_validation_shadow());
                let after = v.snapshot.as_ref().map(std::sync::Arc::as_ptr);
                assert_eq!(after, before, "{selected:?}");
                let left: Vec<_> = outline(v).into_iter().map(|(id, ..)| id).collect();
                let kept: Vec<_> = (ids.iter().enumerate())
                    .filter(|(i, _)| !selected.contains(i))
                    .map(|(_, id)| id.clone())
                    .collect();
                assert_eq!(left, kept);
            });
        }
    }

    #[test]
    fn mod_a_waits_for_an_active_composition() {
        let doc = page_doc(&[("p", None, para(ParagraphType::Text, "Body text"))]);
        run_steps(doc, caret("p", 4), &[], |v, w, cx| {
            v.replace_and_mark_text_in_range(None, "に", None, w, cx);
            let before = v.document_selection().cloned();
            v.editor_key_down(&key_down("a", mods(true, false, false)), w, cx);
            assert!(v.editor.preedit.is_some());
            assert!(v.block_selection().is_empty());
            assert_eq!(v.document_selection().cloned(), before);
        });
    }

    /// Each case is a key sequence of the RIIR review (`k*` keys, `m*` keys and the mouse, `s*`
    /// and `v*` mouse ranges, here as text selections) on the review's page shape: heading,
    /// paragraph, heading, three to-dos, quote. The expected outline is the block list that
    /// BlockSuite `v0.27.5-beta.5` gave for the same input, with its texts shortened.
    #[test]
    fn page_key_sequences_match_blocksuite_outlines() {
        let doc = || {
            page_doc(&[
                ("h1", None, para(ParagraphType::H1, "Multi-Pane Workbench")),
                (
                    "p",
                    None,
                    para(ParagraphType::Text, "Sync without duplicating state."),
                ),
                ("h2", None, para(ParagraphType::H2, "Core Milestones")),
                ("l1", None, todo("L1")),
                ("l2", None, todo("L2")),
                ("l3", None, todo("L3")),
                ("q", None, para(ParagraphType::Quote, "Reference")),
            ])
        };
        let base: Vec<(&str, &str, &str, usize)> = vec![
            ("h1", "h1", "Multi-Pane Workbench", 0),
            ("p", "text", "Sync without duplicating state.", 0),
            ("h2", "h2", "Core Milestones", 0),
            ("l1", "todo", "L1", 0),
            ("l2", "todo", "L2", 0),
            ("l3", "todo", "L3", 0),
            ("q", "quote", "Reference", 0),
        ];
        let with = |edit: &dyn Fn(&mut Vec<(&'static str, &'static str, String, usize)>)| {
            let mut rows: Vec<_> = base
                .iter()
                .map(|&(id, kind, text, depth)| (id, kind, text.to_string(), depth))
                .collect();
            edit(&mut rows);
            rows
        };
        let p_end = caret("p", 31);
        let shift = mods(false, true, false);
        let alt_shift = mods(false, true, true);
        let cmd_shift = mods(true, true, false);
        // `*` marks a block the editor created; its ID is not compared.
        let cases: Vec<(&str, DocumentSelection, Vec<Step>, Vec<_>)> = vec![
            (
                "k1 alt+shift+left x2, X",
                p_end.clone(),
                vec![
                    Step::Key("left", alt_shift),
                    Step::Key("left", alt_shift),
                    Step::Type("X"),
                ],
                with(&|r| r[1].2 = "Sync without X".into()),
            ),
            (
                "k3 mod+a, X",
                p_end.clone(),
                vec![cmd("a"), Step::Type("X")],
                with(&|r| r[1].2 = "X".into()),
            ),
            (
                "k3b mod+a x2, X",
                p_end.clone(),
                vec![cmd("a"), cmd("a"), Step::Type("X")],
                with(&|_| {}),
            ),
            (
                "k3c mod+a x2, backspace",
                p_end.clone(),
                vec![cmd("a"), cmd("a"), key("backspace")],
                with(&|r| {
                    r.remove(1);
                }),
            ),
            (
                "k4 escape, backspace",
                p_end.clone(),
                vec![key("escape"), key("backspace")],
                with(&|r| {
                    r.remove(1);
                }),
            ),
            (
                "k5 escape, enter, X",
                p_end.clone(),
                vec![key("escape"), key("enter"), Step::Type("X")],
                with(&|r| r[1].2.push('X')),
            ),
            (
                "k5b escape, X",
                p_end.clone(),
                vec![key("escape"), Step::Type("X")],
                with(&|_| {}),
            ),
            (
                "k6 escape, down, backspace",
                p_end.clone(),
                vec![key("escape"), key("down"), key("backspace")],
                with(&|r| r[2] = ("*", "text", "Core Milestones".into(), 0)),
            ),
            (
                "k7 escape, shift+down, backspace",
                p_end.clone(),
                vec![key("escape"), Step::Key("down", shift), key("backspace")],
                with(&|r| {
                    r.drain(1..3);
                }),
            ),
            (
                "k11 list home, backspace",
                caret("l1", 0),
                vec![key("backspace")],
                with(&|r| r[3] = ("*", "text", "L1".into(), 0)),
            ),
            (
                "k11b list home, backspace x2",
                caret("l1", 0),
                vec![key("backspace"), key("backspace")],
                with(&|r| {
                    r[2].2.push_str("L1");
                    r.remove(3);
                }),
            ),
            (
                "k12 heading end, enter, X",
                caret("h1", 20),
                vec![key("enter"), Step::Type("X")],
                with(&|r| r.insert(1, ("*", "text", "X".into(), 0))),
            ),
            (
                "k12b heading home, enter",
                caret("h1", 0),
                vec![key("enter")],
                with(&|r| {
                    r[0].2.clear();
                    r.insert(1, ("*", "h1", "Multi-Pane Workbench".into(), 0));
                }),
            ),
            (
                "k13 list end, enter x2, X",
                caret("l3", 2),
                vec![key("enter"), key("enter"), Step::Type("X")],
                with(&|r| r.insert(6, ("*", "text", "X".into(), 0))),
            ),
            (
                "k14 paragraph tab",
                p_end.clone(),
                vec![key("tab")],
                with(&|r| r[1].3 = 1),
            ),
            (
                "k14b list tab",
                caret("l3", 2),
                vec![key("tab")],
                with(&|r| r[5].3 = 1),
            ),
            (
                "k14c list tab, shift+tab x2",
                caret("l3", 2),
                vec![key("tab"), Step::Key("tab", shift), Step::Key("tab", shift)],
                with(&|_| {}),
            ),
            (
                "k15 type, undo",
                p_end.clone(),
                vec![Step::Type("a"), Step::Type("b"), Step::Type("c"), cmd("z")],
                with(&|_| {}),
            ),
            (
                "k15b type, undo, redo",
                p_end.clone(),
                vec![
                    Step::Type("a"),
                    Step::Type("b"),
                    Step::Type("c"),
                    cmd("z"),
                    Step::Key("z", cmd_shift),
                ],
                with(&|r| r[1].2.push_str("abc")),
            ),
            (
                "k16 quote end, enter, X",
                caret("q", 9),
                vec![key("enter"), Step::Type("X")],
                with(&|r| r[6].2.push_str("\nX")),
            ),
            (
                "k16b quote end, enter x2, X",
                caret("q", 9),
                vec![key("enter"), key("enter"), Step::Type("X")],
                with(&|r| r.push(("*", "text", "X".into(), 0))),
            ),
            (
                "k17 delete at end merges",
                p_end.clone(),
                vec![key("delete")],
                with(&|r| {
                    r[1].2.push_str("Core Milestones");
                    r.remove(2);
                }),
            ),
            (
                "k18 shift+enter, X",
                p_end.clone(),
                vec![Step::Key("enter", shift), Step::Type("X")],
                with(&|r| r[1].2.push_str("\nX")),
            ),
            (
                "k19 mod+enter, X",
                p_end.clone(),
                vec![cmd("enter"), Step::Type("X")],
                with(&|r| r.insert(2, ("*", "text", "X".into(), 0))),
            ),
            (
                "k20 escape, mod+d",
                p_end.clone(),
                vec![key("escape"), cmd("d")],
                with(&|_| {}),
            ),
            (
                "k14 paragraph tab, shift+tab",
                p_end.clone(),
                vec![key("tab"), Step::Key("tab", shift)],
                with(&|_| {}),
            ),
            (
                "m2 first list item tab",
                caret("l1", 2),
                vec![key("tab")],
                with(&|r| r[3].3 = 1),
            ),
            (
                "s7 range from paragraph to second list item, tab",
                range(("p", 3), ("l2", 1)),
                vec![key("tab")],
                with(&|r| r[1..=4].iter_mut().for_each(|row| row.3 = 1)),
            ),
            (
                "v1 range over second and third list items, tab",
                range(("l2", 0), ("l3", 2)),
                vec![key("tab")],
                with(&|r| r[4..=5].iter_mut().for_each(|row| row.3 = 1)),
            ),
            (
                "m7 list end, mod+enter",
                caret("l1", 2),
                vec![cmd("enter")],
                with(&|r| r.insert(4, ("*", "todo", String::new(), 0))),
            ),
            (
                "s8 range from paragraph, escape, backspace",
                range(("p", 3), ("l2", 1)),
                vec![key("escape"), key("backspace")],
                with(&|r| {
                    r.remove(1);
                }),
            ),
            (
                "v4 range over list items, escape, backspace",
                range(("l1", 0), ("l2", 1)),
                vec![key("escape"), key("backspace")],
                with(&|r| {
                    r.remove(3);
                }),
            ),
            (
                "v3 backward range to paragraph, escape, backspace",
                range(("l2", 1), ("p", 3)),
                vec![key("escape"), key("backspace")],
                with(&|r| {
                    r.remove(1);
                }),
            ),
        ];
        for (name, selection, steps, want) in cases {
            run_steps(doc(), selection, &steps, |v, _, _| {
                let got: Vec<_> = outline(v)
                    .into_iter()
                    .zip(want.iter().map(|row| row.0).chain(std::iter::repeat("?")))
                    .map(|((id, kind, text, depth), want_id)| {
                        let id = if want_id == "*" { "*".to_string() } else { id };
                        (id, kind, text, depth)
                    })
                    .collect();
                let want: Vec<_> = want
                    .iter()
                    .map(|(id, kind, text, depth)| {
                        (id.to_string(), kind.to_string(), text.clone(), *depth)
                    })
                    .collect();
                assert_eq!(got, want, "{name}");
            });
        }
    }

    /// Inline mark shortcuts on a caret, a text selection, and a block selection, with the
    /// text runs that BlockSuite `0.27.5` writes for the same keys (`[text|marks]` per run,
    /// one string per block). Native keeps a pending inline code mark for all the typed text,
    /// where BlockSuite puts it on the first character only.
    #[test]
    fn inline_mark_key_sequences_match_blocksuite_runs() {
        use y_octo::{Any, TextDeltaOp, TextInsert};
        fn runs(view: &PlaygroundView) -> Vec<String> {
            let page = view.page().unwrap();
            let snap = view.page_snapshot().unwrap();
            let note = snap.block("note").unwrap();
            let run = |op: &TextDeltaOp| match op {
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(t),
                    format,
                } => {
                    let marks: Vec<&str> = (format.iter().flatten())
                        .filter(|(_, v)| **v == Any::True)
                        .map(|(k, _)| k.as_str())
                        .collect();
                    if marks.is_empty() {
                        format!("[{t}]")
                    } else {
                        format!("[{t}|{}]", marks.join(","))
                    }
                }
                other => format!("{other:?}"),
            };
            (note.children.iter())
                .map(|c| {
                    let (rich, _) = page.read_editable_text(&c.id).unwrap();
                    rich.delta.iter().map(run).collect()
                })
                .collect()
        }
        let doc = || page_doc(&[("p", None, para(ParagraphType::Text, ""))]);
        let cmd_shift = mods(true, true, false);
        let t = Step::Type;
        let cases: Vec<(&str, Vec<Step>, Vec<&str>)> = vec![
            (
                "enter after a pending bold starts plain",
                vec![t("ab"), cmd("b"), t("cd"), key("enter"), t("ef")],
                vec!["[ab][cd|bold]", "[ef]"],
            ),
            (
                "enter after a pending italic starts plain",
                vec![t("ab"), cmd("i"), t("cd"), key("enter"), t("ef")],
                vec!["[ab][cd|italic]", "[ef]"],
            ),
            (
                "enter after a pending inline code starts plain",
                vec![t("ab"), cmd("e"), t("cd"), key("enter"), t("ef")],
                vec!["[ab][cd|code]", "[ef]"],
            ),
            (
                "backspace right after mod+b keeps the pending bold",
                vec![t("ab"), cmd("b"), key("backspace"), t("x")],
                vec!["[a][x|bold]"],
            ),
            (
                "delete right after mod+b keeps the pending bold",
                vec![t("ab"), key("left"), cmd("b"), key("delete"), t("x")],
                vec!["[a][x|bold]"],
            ),
            (
                "bold toggled off ends the run",
                vec![t("ab"), cmd("b"), t("cd"), cmd("b"), t("ef")],
                vec!["[ab][cd|bold][ef]"],
            ),
            (
                "backspace into bold continues bold",
                vec![
                    t("ab"),
                    cmd("b"),
                    t("cd"),
                    cmd("b"),
                    t("e"),
                    key("backspace"),
                    key("backspace"),
                    t("x"),
                ],
                vec!["[ab][cx|bold]"],
            ),
            (
                "backspace into strike continues strike",
                vec![
                    t("ab"),
                    Step::Key("s", cmd_shift),
                    t("cd"),
                    Step::Key("s", cmd_shift),
                    t("e"),
                    key("backspace"),
                    key("backspace"),
                    t("x"),
                ],
                vec!["[ab][cx|strike]"],
            ),
            (
                "backspace into inline code ends the code",
                vec![
                    t("ab"),
                    cmd("e"),
                    t("cd"),
                    cmd("e"),
                    t("e"),
                    key("backspace"),
                    key("backspace"),
                    t("x"),
                ],
                vec!["[ab][c|code][x]"],
            ),
            (
                "pending inline code covers the typed text",
                vec![t("ab"), cmd("e"), t("cd"), cmd("e"), t("ef")],
                vec!["[ab][cd|code][ef]"],
            ),
            (
                "mod+a then mod+b twice on the text",
                vec![t("abcd"), cmd("a"), cmd("b"), cmd("b")],
                vec!["[abcd]"],
            ),
            (
                "mod+a mod+b, then mod+a mod+b on the block",
                vec![t("abcd"), cmd("a"), cmd("b"), cmd("a"), cmd("b")],
                vec!["[abcd]"],
            ),
            (
                "mod+a twice selects the current block for bold",
                vec![
                    t("abc"),
                    key("enter"),
                    t("def"),
                    cmd("a"),
                    cmd("a"),
                    cmd("b"),
                ],
                vec!["[abc]", "[def|bold]"],
            ),
            (
                "italic on a block selection toggles back",
                vec![
                    t("abc"),
                    key("enter"),
                    t("def"),
                    cmd("a"),
                    cmd("a"),
                    cmd("i"),
                    cmd("i"),
                ],
                vec!["[abc]", "[def]"],
            ),
            (
                "underline on every block",
                vec![
                    t("abc"),
                    key("enter"),
                    t("def"),
                    cmd("a"),
                    cmd("a"),
                    cmd("a"),
                    cmd("u"),
                ],
                vec!["[abc|underline]", "[def|underline]"],
            ),
            (
                "bold on blocks where one is bold marks all",
                vec![
                    t("abc"),
                    cmd("a"),
                    cmd("b"),
                    key("right"),
                    key("enter"),
                    t("def"),
                    cmd("a"),
                    cmd("a"),
                    cmd("a"),
                    cmd("b"),
                ],
                vec!["[abc|bold]", "[def|bold]"],
            ),
            (
                "bold on blocks that are all bold clears all",
                vec![
                    t("abc"),
                    key("enter"),
                    t("def"),
                    cmd("a"),
                    cmd("a"),
                    cmd("a"),
                    cmd("b"),
                    cmd("b"),
                ],
                vec!["[abc]", "[def]"],
            ),
            (
                "undo of a block selection mark restores the text",
                vec![t("abc"), cmd("a"), cmd("a"), cmd("b"), cmd("z")],
                vec!["[abc]"],
            ),
            (
                "inline code on a block selection",
                vec![t("abc"), cmd("a"), cmd("a"), cmd("e")],
                vec!["[abc|code]"],
            ),
        ];
        for (name, steps, want) in cases {
            run_steps(doc(), caret("p", 0), &steps, |v, _, _| {
                assert_eq!(runs(v), want, "{name}");
            });
        }
    }

    #[test]
    fn mod_enter_in_list_items_splits_like_enter() {
        let list = |kind, text: &str| BlockSpec::List {
            list_type: kind,
            text: text.into(),
            checked: false,
            order: None,
        };
        let doc = || {
            page_doc(&[
                ("b", None, list(ListType::Bulleted, "Bullet")),
                ("n", None, list(ListType::Numbered, "Number")),
                ("t", None, list(ListType::Todo, "Todo")),
                ("e", None, list(ListType::Todo, "")),
            ])
        };
        let cases = [
            ("b", 6),
            ("b", 2),
            ("n", 6),
            ("n", 3),
            ("t", 4),
            ("t", 0),
            ("e", 0),
        ];
        for (id, offset) in cases {
            let outcome = |modifiers: Modifiers| {
                let mut got = None;
                run_steps(
                    doc(),
                    caret(id, offset),
                    &[Step::Key("enter", modifiers)],
                    |v, _, _| {
                        let rows = outline(v)
                            .into_iter()
                            .map(|(_, kind, text, depth)| (kind, text, depth));
                        got = Some(rows.collect::<Vec<_>>());
                    },
                );
                got.unwrap()
            };
            let with_mod = outcome(mods(true, false, false));
            assert_eq!(with_mod, outcome(Modifiers::default()), "{id}@{offset}");
            assert!(
                with_mod.len() > 4 || id == "e",
                "{id}@{offset} adds a block"
            );
        }
    }

    /// Enter on a range across blocks deletes the range and then splits at the caret, an
    /// intended difference from 0.27.5, whose paragraph `Enter` reads only the first block.
    /// Both directions of a range give the same page, also when it starts or ends in a quote or
    /// code block.
    #[test]
    fn enter_on_a_range_across_blocks_keeps_head_and_tail_in_both_directions() {
        let doc = || {
            page_doc(&[
                ("h1", None, para(ParagraphType::H1, "Heading one")),
                ("p", None, para(ParagraphType::Text, "Para text")),
                ("l1", None, todo("List one")),
                ("l2", None, todo("List two")),
                (
                    "c",
                    None,
                    BlockSpec::Code {
                        text: "let x = 1;".into(),
                        language: None,
                        caption: String::new(),
                    },
                ),
                ("q", None, para(ParagraphType::Quote, "Quote")),
                ("t", None, para(ParagraphType::Text, "Closing")),
            ])
        };
        let all = ["h1", "p", "l1", "l2", "c", "q", "t"];
        let cases = [
            (("p", 4), ("l2", 5), "Para", "two", &["l1", "l2"][..]),
            (("p", 9), ("l1", 2), "Para text", "st one", &["l1"]),
            (("l1", 4), ("t", 2), "List", "osing", &["l2", "c", "q", "t"]),
            (("h1", 7), ("p", 5), "Heading", "text", &["p"]),
            (("l2", 4), ("q", 2), "List", "ote", &["c", "q"]),
            (("q", 2), ("t", 3), "Qu", "sing", &["t"]),
            (("c", 3), ("q", 1), "let", "uote", &["q"]),
            (("p", 4), ("c", 4), "Para", "x = 1;", &["l1", "l2", "c"]),
        ];
        for (start, end, head, tail, removed) in cases {
            let mut pages = Vec::new();
            for (anchor, focus) in [(start, end), (end, start)] {
                let name = format!("{anchor:?} -> {focus:?}");
                run_steps(doc(), range(anchor, focus), &[], |v, w, cx| {
                    let before = outline(v);
                    v.editor_key_down(&key_down("enter", Modifiers::default()), w, cx);
                    let rows = outline(v);
                    let at = rows.iter().position(|row| row.0 == start.0).unwrap();
                    assert_eq!(rows[at].2, head, "{name}: head");
                    let new = &rows[at + 1];
                    assert!(!all.contains(&new.0.as_str()), "{name}: new block {new:?}");
                    assert_eq!(new.2, tail, "{name}: tail");
                    let ids: Vec<&str> = rows.iter().map(|row| row.0.as_str()).collect();
                    let kept: Vec<&str> =
                        all.iter().copied().filter(|id| ids.contains(id)).collect();
                    let want: Vec<&str> = all
                        .iter()
                        .copied()
                        .filter(|id| !removed.contains(id))
                        .collect();
                    assert_eq!(kept, want, "{name}: blocks");
                    assert_eq!(
                        v.document_selection(),
                        Some(&caret(&new.0, 0)),
                        "{name}: caret"
                    );
                    let masked: Vec<_> = rows
                        .iter()
                        .map(|(id, kind, text, depth)| {
                            let id = if all.contains(&id.as_str()) {
                                id.as_str()
                            } else {
                                "*"
                            };
                            (id.to_string(), kind.clone(), text.clone(), *depth)
                        })
                        .collect();
                    pages.push(masked);
                    v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                    assert_eq!(outline(v), before, "{name}: one Undo restores the page");
                });
            }
            assert_eq!(pages[0], pages[1], "{start:?} -> {end:?}: both directions");
        }
    }

    /// `Mod+Enter` takes the block where the selection starts, as `Escape` and `Mod+A` do.
    #[test]
    fn mod_enter_on_a_range_across_blocks_is_the_same_in_both_directions() {
        let doc = || {
            page_doc(&[
                ("p", None, para(ParagraphType::Text, "Para text")),
                ("l1", None, todo("List one")),
                ("l2", None, todo("List two")),
            ])
        };
        let cases = [(("p", 3), ("l1", 1)), (("l1", 2), ("l2", 1))];
        for (start, end) in cases {
            let mut pages = Vec::new();
            for (anchor, focus) in [(start, end), (end, start)] {
                let name = format!("{anchor:?} -> {focus:?}");
                run_steps(doc(), range(anchor, focus), &[], |v, w, cx| {
                    let before = outline(v);
                    v.editor_key_down(&key_down("enter", mods(true, false, false)), w, cx);
                    let rows = outline(v);
                    assert_ne!(rows, before, "{name}: Mod+Enter edits the page");
                    let masked: Vec<_> = rows
                        .into_iter()
                        .map(|(id, kind, text, depth)| {
                            let id = if ["p", "l1", "l2"].contains(&id.as_str()) {
                                id
                            } else {
                                "*".into()
                            };
                            (id, kind, text, depth)
                        })
                        .collect();
                    pages.push(masked);
                    v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                    assert_eq!(outline(v), before, "{name}: one Undo restores the page");
                });
            }
            assert_eq!(pages[0], pages[1], "{start:?} -> {end:?}: both directions");
        }
        // From a paragraph, BlockSuite's `addParagraphCommand` adds an empty paragraph after it.
        run_steps(doc(), range(("l1", 1), ("p", 3)), &[], |v, w, cx| {
            v.editor_key_down(&key_down("enter", mods(true, false, false)), w, cx);
            let rows: Vec<_> = outline(v).into_iter().map(|row| (row.1, row.2)).collect();
            let want = [
                ("text", "Para text"),
                ("text", ""),
                ("todo", "List one"),
                ("todo", "List two"),
            ];
            let want: Vec<_> = want
                .iter()
                .map(|(k, t)| (k.to_string(), t.to_string()))
                .collect();
            assert_eq!(rows, want);
        });
    }

    /// BlockSuite's `splitListCommand` moves an empty item out of a content block parent with
    /// `Enter` and `Mod+Enter` alike: the item stays a to-do, after its former parent.
    #[test]
    fn enter_on_an_empty_nested_item_moves_it_out_of_its_parent() {
        let parents = [
            ("heading", para(ParagraphType::H2, "Parent")),
            ("paragraph", para(ParagraphType::Text, "Parent")),
            ("list", todo("Parent")),
        ];
        for (kind, parent) in parents {
            for modifiers in [Modifiers::default(), mods(true, false, false)] {
                let doc = page_doc(&[
                    ("parent", None, parent.clone()),
                    ("item", Some("parent"), todo("")),
                    ("next", None, para(ParagraphType::Text, "Next")),
                ]);
                let name = format!("{kind} parent, {modifiers:?}");
                run_steps(doc, caret("item", 0), &[], |v, w, cx| {
                    let before = outline(v);
                    v.editor_key_down(&key_down("enter", modifiers), w, cx);
                    let rows: Vec<_> = outline(v)
                        .into_iter()
                        .map(|(id, kind, _, depth)| (id, kind, depth))
                        .collect();
                    let item = ("item".to_string(), "todo".to_string(), 0);
                    assert_eq!(rows[1], item, "{name}: {rows:?}");
                    assert_eq!(rows.len(), 3, "{name}: {rows:?}");
                    assert_eq!(
                        v.document_selection(),
                        Some(&caret("item", 0)),
                        "{name}: caret"
                    );
                    v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                    assert_eq!(outline(v), before, "{name}: one Undo restores the page");
                });
            }
        }
    }

    /// A drop never nests directly inside a heading, but lands between the children that `Tab`
    /// gave it, as BlockSuite drops `before` or `after` a child into the child's parent.
    #[test]
    fn drops_land_between_the_children_of_a_heading() {
        let doc = || {
            page_doc(&[
                ("h", None, para(ParagraphType::H2, "Head")),
                ("a", Some("h"), todo("A")),
                ("b", Some("h"), todo("B")),
                ("x", None, para(ParagraphType::Text, "X")),
            ])
        };
        let drag = |block, above, below, depth| Step::Drag {
            block,
            above,
            below,
            depth,
            hold: false,
        };
        let cases = [
            (
                "swap the children",
                drag("b", "h", "a", 1),
                [("h", 0), ("b", 1), ("a", 1), ("x", 0)],
            ),
            (
                "between the children",
                drag("x", "a", "b", 1),
                [("h", 0), ("a", 1), ("x", 1), ("b", 1)],
            ),
            (
                "out to the note",
                drag("a", "b", "x", 0),
                [("h", 0), ("b", 1), ("a", 0), ("x", 0)],
            ),
        ];
        for (name, step, want) in cases {
            run_steps(doc(), caret("x", 0), &[step], |v, w, cx| {
                let rows: Vec<_> = outline(v).into_iter().map(|row| (row.0, row.3)).collect();
                let want: Vec<_> = want.iter().map(|(id, d)| (id.to_string(), *d)).collect();
                assert_eq!(rows, want, "{name}");
                v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                let rows: Vec<_> = outline(v).into_iter().map(|row| (row.0, row.3)).collect();
                let base = [("h", 0), ("a", 1), ("b", 1), ("x", 0)];
                let base: Vec<_> = base.iter().map(|(id, d)| (id.to_string(), *d)).collect();
                assert_eq!(rows, base, "{name}: one Undo restores the page");
            });
        }
    }

    /// A drop checks its parent again on release: a held drop into a heading or paragraph whose
    /// last child an edit moved away writes nothing, as neither takes a direct `in` drop. A list
    /// does, so the same drop there lands as a fresh drop at that point would. Dropping the only
    /// child of a heading back before itself writes nothing either.
    #[test]
    fn drops_into_a_heading_need_a_child_that_stays() {
        let doc = |parent| {
            page_doc(&[
                ("h", None, parent),
                ("a", Some("h"), todo("A")),
                ("x", None, para(ParagraphType::Text, "X")),
            ])
        };
        let hold = |block, above, below| Step::Drag {
            block,
            above,
            below,
            depth: 1,
            hold: true,
        };
        let move_out = || Step::MoveToNote {
            block: "a",
            parent: "h",
        };
        let in_place = || Step::Drag {
            block: "a",
            above: "h",
            below: "a",
            depth: 1,
            hold: false,
        };
        // (case, parent, whether an edit empties the parent under a held drop, outline, drop
        // commits)
        let cases = [
            (
                "heading emptied under a held drop",
                para(ParagraphType::H2, "Head"),
                true,
                vec![("h", 0), ("a", 0), ("x", 0)],
                0,
            ),
            (
                "paragraph emptied under a held drop",
                para(ParagraphType::Text, "Para"),
                true,
                vec![("h", 0), ("a", 0), ("x", 0)],
                0,
            ),
            (
                "list emptied under a held drop",
                todo("List"),
                true,
                vec![("h", 0), ("x", 1), ("a", 0)],
                1,
            ),
            (
                "only child of a heading dropped in place",
                para(ParagraphType::H2, "Head"),
                false,
                vec![("h", 0), ("a", 1), ("x", 0)],
                0,
            ),
        ];
        for (name, parent, emptied, want, drop_commits) in cases {
            // The same page and edit without the drag gives the commits that are not the drop's.
            let (steps, edits) = if emptied {
                (
                    vec![hold("x", "h", "a"), move_out(), Step::Release],
                    vec![move_out()],
                )
            } else {
                (vec![in_place()], Vec::new())
            };
            let mut base = 0;
            run_steps(doc(parent.clone()), caret("x", 0), &edits, |v, _, _| {
                base = v.local_commits();
            });
            run_steps(doc(parent), caret("x", 0), &steps, |v, _, _| {
                let rows: Vec<_> = outline(v).into_iter().map(|row| (row.0, row.3)).collect();
                let want: Vec<_> = want.iter().map(|(id, d)| (id.to_string(), *d)).collect();
                assert_eq!(rows, want, "{name}");
                assert_eq!(
                    v.local_commits(),
                    base + drop_commits,
                    "{name}: drop commits"
                );
            });
        }
    }

    #[test]
    fn block_edits_in_a_transcription_put_new_paragraphs_after_its_attachment() {
        use y_octo::{Any, SessionValue};

        let doc = || {
            let attachment = BlockSpec::Attachment {
                name: "Audio.opus".into(),
                size: 1,
                mime_type: "audio/opus".into(),
                source_id: "blob".into(),
                caption: String::new(),
                embed: true,
            };
            let mut state = page_doc(&[("audio", None, attachment)]);
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            let job = (
                "prop:jobId".into(),
                SessionValue::Any(Any::String("job-1".into())),
            );
            page.add_raw_block(
                "tr",
                "affine:transcription",
                1,
                vec![job],
                Some("audio"),
                None,
                20,
            )
            .unwrap();
            let callout = BlockSpec::Callout {
                icon: "💬".into(),
                background_color: None,
            };
            page.add_block("callout", callout, Some("tr"), None, 21)
                .unwrap();
            page.add_block(
                "line",
                para(ParagraphType::Text, "Hi"),
                Some("callout"),
                None,
                22,
            )
            .unwrap();
            state
        };
        // The children of the note, the children of the transcription, and the job of the
        // transcription.
        let tree = |v: &PlaygroundView| {
            let snap = v.page_snapshot().unwrap();
            let ids = |id: &str| -> Vec<String> {
                let node = snap.block(id).unwrap();
                node.children.iter().map(|c| c.id.clone()).collect()
            };
            let tr = snap.block("tr").unwrap();
            (ids("note"), ids("tr"), tr.props.get("prop:jobId").cloned())
        };
        for key in ["enter", "backspace"] {
            run_steps(doc(), caret("line", 0), &[], |v, w, cx| {
                let before = tree(v);
                assert_eq!(before.1, ["callout"], "{key}");
                v.set_block_selection(vec!["callout".into()], false, w, cx);
                v.editor_key_down(&key_down(key, Modifiers::default()), w, cx);
                let (note, tr, job) = tree(v);
                assert_eq!(note.len(), 2, "{key}: a paragraph after the attachment");
                assert_eq!(note[0], "audio", "{key}");
                let added = v.page_snapshot().unwrap().block(&note[1]).cloned().unwrap();
                assert!(
                    matches!(added.content, BlockContent::Paragraph { .. }),
                    "{key}"
                );
                let kept: &[&str] = if key == "enter" { &["callout"] } else { &[] };
                assert_eq!(tr, kept, "{key}: no paragraph under the transcription");
                assert_eq!(job, before.2, "{key}: the transcription keeps its job");
                v.editor_key_down(&key_down("z", mods(true, false, false)), w, cx);
                assert_eq!(tree(v), before, "{key}: Undo restores the page");
            });
        }
    }
}
