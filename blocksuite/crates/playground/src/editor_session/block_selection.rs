use std::collections::{HashMap, HashSet, hash_map::Entry};

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, PageSnapshot},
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

/// First-match lookups built in one pass over a [`PageSnapshot`]: [`Self::block`] matches
/// [`PageSnapshot::block`] (root tree, then detached trees) and [`Self::parent_of`] matches
/// [`parent_of`] (root tree only).
pub(super) struct SnapshotParentIndex<'a> {
    blocks: HashMap<&'a str, &'a BlockNode>,
    root_parents: HashMap<&'a str, (&'a BlockNode, usize)>,
    pub(super) has_duplicate_ids: bool,
}

impl<'a> SnapshotParentIndex<'a> {
    pub(super) fn new(snapshot: &'a PageSnapshot) -> Self {
        let mut index = Self {
            blocks: HashMap::new(),
            root_parents: HashMap::new(),
            has_duplicate_ids: false,
        };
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
        self.blocks.get(id).copied()
    }

    pub(super) fn parent_of(&self, id: &str) -> Option<(&'a BlockNode, usize)> {
        self.root_parents.get(id).copied()
    }

    /// Root-tree ancestors of `id`, nearest first. At most one step per indexed block, so a
    /// parent cycle of duplicate IDs ends.
    pub(super) fn ancestors(&self, id: &str) -> impl Iterator<Item = &'a BlockNode> + '_ {
        let up = |id: &str| self.parent_of(id).map(|(parent, _)| parent);
        std::iter::successors(up(id), move |node| up(&node.id)).take(self.blocks.len())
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
        let mut deleted_subtree_ids: BTreeSet<String> = BTreeSet::new();
        for (_, id) in &top_selected {
            if let Some(node) = index.block(id) {
                for desc in node.walk() {
                    deleted_subtree_ids.insert(desc.id.clone());
                }
            } else {
                deleted_subtree_ids.insert(id.clone());
            }
        }
        let return_caret_id = self.block_selection_return_caret.take();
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
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            for (parent_id, id) in &top_selected {
                let _ = page.delete_block_subtree(parent_id, id, now);
            }
            if remaining_editable.is_none()
                && let Some(parent_id) = &first_parent_id
            {
                page.add_block(&fallback_id, paragraph(), Some(parent_id), Some(0), now)?;
            }
            Ok(())
        })?;
        self.clear_block_selection_fields();
        self.editor.selection = if remaining_editable.is_none() && first_parent_id.is_some() {
            Some(DocumentSelection::caret(DocPoint::new(fallback_id, 0)))
        } else if keep_kb {
            if let Some(ret_id) = return_caret_id
                .filter(|id| !deleted_subtree_ids.contains(id) && snapshot.block(id).is_some())
            {
                Some(DocumentSelection::caret(DocPoint::new(ret_id, 0)))
            } else {
                prev_editable_before_deleted
                    .map(|(id, offset)| DocumentSelection::caret(DocPoint::new(id, offset)))
            }
        } else {
            None
        };
        self.editor.last_typing = None;
        self.did_edit(commit, None, w, cx);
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
                    let insert_slot =
                        blocksuite_playground_doc::read::slot_after_collapsed_heading(parent, slot);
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

    pub(crate) fn select_all_progressive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let layout = if self.mode == PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        if let Some(sel) = self.editor.selection.clone()
            && let Some(layout) = layout
            && let Some(block) = layout.block(&sel.focus.block_id)
        {
            let full_len = block.body.plain.encode_utf16().count() as u64;
            let anchor = DocPoint::new(&block.block_id, 0);
            let focus = DocPoint::new(&block.block_id, full_len);
            let already_full_block = full_len == 0
                || (sel.anchor == anchor && sel.focus == focus)
                || (sel.focus == anchor && sel.anchor == focus);
            if already_full_block {
                self.select_all_blocks(w, cx);
            } else {
                self.change_selection(DocumentSelection { anchor, focus }, w, cx);
            }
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
            .current_page_geometry(f32::from(w.viewport_size().width))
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
            let rects = overlays::block_selection_visual_rects(
                self.snapshot.as_deref(),
                layout,
                &self.editor.block_selection,
            );
            self.overlays.block_selection_rects_cache = Some(overlays::BlockSelectionRectsCache {
                key: overlays::LayoutCacheKey::new(self.doc_rev, layout),
                selected_ids: self.editor.block_selection.clone(),
                rects,
            });
        }
        let Some(cache) = self.overlays.block_selection_rects_cache.as_ref() else {
            return;
        };
        let mut first_block = true;
        for &r in &cache.rects {
            if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
                continue;
            }
            let mut d = ui::div()
                .absolute()
                .left(px(v.column_x + r.x))
                .top(px(r.y - v.scroll_y))
                .w(px(r.w.max(1.0)))
                .h(px(r.h))
                .rounded(px(4.0))
                .bg(palette.brand.opacity(0.14));
            if r.y >= v.scroll_y
                && r.bottom() <= v.scroll_y + v.height
                && std::mem::take(&mut first_block)
            {
                d = d.snapshot(
                    "page.block_selection",
                    Some(crate::block_flow::PAGE_SURFACE_ID),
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
        let index = SnapshotParentIndex::new(&cases[1].0);
        assert!(index.block("z").is_some(), "a duplicate keeps its subtree");

        // Duplicate IDs can make `parent_of` loop: `q` is the parent of `p`, and `p` of `q`.
        let cycle = snapshot(node("q", vec![node("p", vec![leaf("q")])]), Vec::new());
        let index = SnapshotParentIndex::new(&cycle);
        assert_eq!(index.ancestors("p").count(), 2);
    }
}
