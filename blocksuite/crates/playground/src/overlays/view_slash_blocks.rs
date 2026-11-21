//! Block-insertion slash commands (`Table`, `Equation`, `Database`) and word/paragraph
//! drag-selection extension.

use std::collections::{BTreeMap, HashSet};

use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode},
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
    session::SelectionSnapshot,
};
use serde_json::json;
use ui::{Context, Window};

use crate::{
    PlaygroundView,
    block_flow::FlowLayout,
    editor_session::{DocPoint, DocumentSelection, DragSelectionMode, word_range},
};

use super::*;

fn default_database_spec() -> DatabaseSpec {
    DatabaseSpec {
        title: "Database".to_string(),
        columns: vec![DatabaseColumnSpec {
            id: "col-tags".into(),
            column_type: "multi-select".into(),
            name: "Tags".into(),
            data: json!({ "options": [] }),
        }],
        views: vec![DatabaseViewSpec {
            id: "view-table".into(),
            name: "Table View".into(),
            mode: "table".into(),
            raw: json!({
                "columns": [
                    {"id": "title", "width": 220},
                    {"id": "col-tags", "width": 160}
                ],
                "filter": {"type": "group", "op": "and", "conditions": []},
                "header": {"titleColumn": "title", "iconColumn": "type"}
            }),
        }],
        cells: BTreeMap::new(),
    }
}

impl PlaygroundView {
    /// The editor typed a `/` into paragraph or list text: open the slash menu on it.
    pub(crate) fn open_typed_slash_menu(
        &mut self,
        block_id: String,
        slash_offset: u64,
        cx: &mut Context<Self>,
    ) {
        if self.editor.slash_trigger.is_some() && self.overlays.slash_menu().is_some() {
            return;
        }
        let Some(position) = self.page().and_then(|page| {
            page.capture_selection_snapshot(&block_id, slash_offset, &block_id, slash_offset)
                .ok()
        }) else {
            return;
        };
        let now_ms = self.now_ms(cx);
        self.editor.slash_trigger = Some((block_id.clone(), position));
        self.overlays
            .open_typed_slash(block_id, slash_offset as usize, now_ms);
        self.overlays.set_slash_context(SlashContext {
            calendar_now: Some(self.local_calendar_now(cx)),
            ..SlashContext::default()
        });
        self.schedule_slash_preview_timer(cx);
        cx.notify();
    }

    /// Where the `/` remembered as `position` is now, the caret behind it, and the filter
    /// typed between the two (allowing inter-word spaces like `/heading 1`).
    pub(super) fn typed_slash(
        &self,
        block_id: &str,
        position: &SelectionSnapshot,
    ) -> Option<(u64, u64, String)> {
        let page = self.page()?;
        let resolved = page.resolve_selection_snapshot(position).ok()??;
        let slash = resolved.anchor.1;
        if resolved.anchor.0 != block_id
            || resolved.focus.0 != block_id
            || resolved.focus.1 != slash
        {
            return None;
        }
        let units: Vec<u16> = page
            .read_editable_text(block_id)
            .ok()?
            .0
            .plain
            .encode_utf16()
            .collect();
        if units.get(slash as usize) != Some(&u16::from(b'/')) {
            return None;
        }
        if page
            .capture_selection_snapshot(block_id, slash, block_id, slash)
            .ok()?
            != *position
        {
            return None;
        }
        let selection = self.editor.selection.as_ref()?;
        let caret = selection.focus.offset();
        if !selection.empty() || selection.focus.block_id != block_id || caret <= slash {
            return None;
        }
        let query = String::from_utf16(units.get(slash as usize + 1..caret as usize)?).ok()?;
        if query.contains('\n')
            || query.contains('\r')
            || query.starts_with(char::is_whitespace)
            || query.contains("  ")
            || (query.ends_with(char::is_whitespace)
                && slash_entries_in_context(
                    &query,
                    !self.database_readonly,
                    self.can_pick_images(),
                    self.can_pick_attachments(),
                    self.overlays
                        .slash_menu()
                        .map(|menu| menu.context.clone())
                        .unwrap_or_default(),
                )
                .is_empty())
        {
            return None;
        }
        Some((slash, caret, query))
    }

    /// Synchronize the typed `/` slash menu filter with the document text and caret.
    pub(crate) fn sync_slash_trigger(&mut self, cx: &Context<Self>) {
        let Some(menu_block) = self
            .overlays
            .slash_menu()
            .filter(|menu| menu.query_in_document)
            .map(|menu| menu.block_id.clone())
        else {
            return;
        };
        let typed = self
            .editor
            .slash_trigger
            .as_ref()
            .filter(|(block_id, _)| *block_id == menu_block)
            .and_then(|(block_id, position)| self.typed_slash(block_id, position));
        match typed {
            Some((slash, _, query)) => self.overlays.set_typed_slash(slash as usize, query),
            None => {
                let now_ms = self.now_ms(cx);
                self.editor.slash_trigger = None;
                self.overlays.close_slash(now_ms);
            }
        }
    }

    /// Collect top-level blocks in document order when dragging a block: expands any
    /// multi-block `block_selection` AND packs contiguous collapsed siblings under any
    /// dragged collapsed Heading (`H1`–`H6` with `collapsed == true`) so dragging a
    /// collapsed section never orphans its hidden body or swallows target blocks.
    pub(crate) fn resolve_multi_drag_ids(&self, block_id: &str) -> Vec<String> {
        let Some(root) = self.snapshot.as_ref().and_then(|s| s.root.as_ref()) else {
            return vec![block_id.to_string()];
        };
        let mut selected: HashSet<String> = if self.editor.block_selection.len() > 1
            && self.editor.block_selection.iter().any(|id| id == block_id)
        {
            self.editor.block_selection.iter().cloned().collect()
        } else {
            HashSet::from([block_id.to_string()])
        };

        fn expand_collapsed_headings(node: &BlockNode, selected: &mut HashSet<String>) {
            let mut i = 0;
            while i < node.children.len() {
                let child = &node.children[i];
                if selected.contains(&child.id)
                    && matches!(
                        child.content,
                        BlockContent::Paragraph {
                            collapsed: true,
                            ..
                        }
                    )
                    && child.heading_level().is_some()
                {
                    let end =
                        blocksuite_playground_doc::read::slot_after_collapsed_heading(node, i);
                    for sib in &node.children[i + 1..end] {
                        selected.insert(sib.id.clone());
                    }
                }
                expand_collapsed_headings(child, selected);
                i += 1;
            }
        }
        expand_collapsed_headings(root, &mut selected);

        let mut out = Vec::new();
        fn walk(node: &BlockNode, selected: &HashSet<String>, out: &mut Vec<String>) {
            for child in &node.children {
                if selected.contains(&child.id) {
                    out.push(child.id.clone());
                } else {
                    walk(child, selected, out);
                }
            }
        }
        walk(root, &selected, &mut out);
        if out.is_empty() {
            vec![block_id.to_string()]
        } else {
            out
        }
    }

    /// Toggle local-only collapse state for a non-heading `Paragraph`/`Quote` block.
    pub(super) fn toggle_local_collapse_state(&mut self, block_id: String, cx: &mut Context<Self>) {
        if !self.flow.local_collapsed.remove(&block_id) {
            self.flow.local_collapsed.insert(block_id);
        }
        self.env_rev = self.env_rev.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn execute_block_menu_action(
        &mut self,
        block_id: &str,
        action: BlockMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == crate::PlaygroundMode::Page
            && self.page_readonly
            && action != BlockMenuAction::Copy
        {
            return Ok(());
        }
        let ids = self.resolve_multi_drag_ids(block_id);
        match action {
            BlockMenuAction::Delete => {
                self.delete_blocks_by_ids(&ids, window, cx)?;
            }
            BlockMenuAction::Copy => {
                if let Some(slice) = self.slice_for_block_ids(&ids) {
                    crate::clipboard::write_slice(&slice, cx);
                }
                cx.notify();
            }
            BlockMenuAction::Duplicate => {
                let Some(snapshot) = self.snapshot.clone() else {
                    return Ok(());
                };
                let Some(root) = snapshot.root.as_ref() else {
                    return Ok(());
                };
                let anchor_id = ids.last().map(String::as_str).unwrap_or(block_id);
                let Some((parent, slot)) = find_parent(root, anchor_id) else {
                    return Ok(());
                };
                let insert_slot =
                    blocksuite_playground_doc::read::slot_after_collapsed_heading(parent, slot);
                if let Some(slice) = self.slice_for_block_ids(&ids) {
                    self.duplicate_slice_after_block(&parent.id, insert_slot, &slice, window, cx)?;
                }
            }
        }
        Ok(())
    }

    fn duplicate_slice_after_block(
        &mut self,
        parent_id: &str,
        insert_slot: usize,
        slice: &crate::clipboard::Slice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        self.duplicate_slice_after_block_with_strip(parent_id, insert_slot, slice, None, window, cx)
    }

    pub(super) fn duplicate_slice_after_block_with_strip(
        &mut self,
        parent_id: &str,
        insert_slot: usize,
        slice: &crate::clipboard::Slice,
        strip: Option<(&str, u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if slice.content.is_empty() {
            return Ok(());
        }
        let count: usize = slice.content.iter().map(|b| b.walk().count()).sum();
        let fresh: Vec<String> = (0..count).map(|_| self.fresh_block_id()).collect();
        let mut next = fresh.iter();
        let mut staged = Vec::with_capacity(count);
        let mut id_map = std::collections::HashMap::with_capacity(count);
        for block in &slice.content {
            let mut pending = vec![(block, None)];
            while let Some((block, parent)) = pending.pop() {
                let new_id = next
                    .next()
                    .ok_or_else(|| DocError::InvalidState("missing duplicate id".into()))?
                    .clone();
                if !block.id.is_empty() {
                    id_map.insert(block.id.clone(), new_id.clone());
                }
                staged.push((block, new_id.clone(), parent));
                pending.extend(
                    block
                        .children
                        .iter()
                        .rev()
                        .map(|b| (b, Some(new_id.clone()))),
                );
            }
        }
        let mut entries = Vec::with_capacity(staged.len());
        for (block, new_id, parent) in staged {
            entries.push((
                block.flavour.clone(),
                block
                    .version
                    .and_then(|n| i32::try_from(n).ok())
                    .unwrap_or(1),
                new_id,
                parent,
                block.properties_with_id_map(&id_map)?,
            ));
        }
        let dup_strip_target = strip.and_then(|(bid, _, _)| id_map.get(bid).cloned());
        let strip_owned = strip.map(|(bid, s, len)| (bid.to_string(), s, len));
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let root_parent = parent_id.to_string();
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let has_top_list = entries
            .iter()
            .any(|(flavour, _, _, parent, _)| parent.is_none() && flavour == "affine:list");
        let commit = page.structural_edit(now, move |page| {
            if let Some((ref bid, s, len)) = strip_owned {
                page.remove_text(bid, "prop:text", s, len, now)?;
            }
            let mut slot = insert_slot;
            for (flavour, version, target, parent, props) in entries.clone() {
                let p = parent.as_deref().unwrap_or(&root_parent);
                let at = parent.is_none().then_some(slot as u64);
                if at.is_some() {
                    slot += 1;
                }
                page.add_raw_block(&target, &flavour, version, props, Some(p), at, now)?;
            }
            if let (Some(dup_id), Some((_, s, len))) = (&dup_strip_target, &strip_owned) {
                page.remove_text(dup_id, "prop:text", *s, *len, now)?;
            }
            if has_top_list {
                page.correct_numbered_order_from(&root_parent, insert_slot, 1)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        Ok(())
    }

    /// Execute `SlashCommand::Image`, `Bookmark`, `Attachment`, or `Pdf`: strips any typed `/query`
    /// from `block_id` without inserting empty blocks, then opens the URL prompt or the file picker.
    pub(super) fn run_media_slash_command(
        &mut self,
        block_id: &str,
        node: &BlockNode,
        command: SlashCommand,
        strip: Option<(u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if (command == SlashCommand::Image && !self.can_pick_images())
            || (matches!(command, SlashCommand::Attachment | SlashCommand::Pdf)
                && !self.can_pick_attachments())
        {
            return Ok(());
        }
        let remaining_empty = node.children.is_empty()
            && match &node.content {
                BlockContent::Paragraph { text, .. } => {
                    let total = text.plain.encode_utf16().count() as u64;
                    let stripped = strip.map_or(0, |(_, len)| len);
                    total <= stripped
                }
                _ => false,
            };
        if let Some((slash, len)) = strip {
            let before = self.selection_snapshot();
            let now = self.now_ms(cx) as u64;
            let page = self.page_mut()?;
            page.stop_capturing()?;
            let commit = page.remove_text(block_id, "prop:text", slash, len, now)?;
            if commit.is_some()
                && let Some(before) = before
            {
                page.set_undo_selection_snapshot(before)?;
            }
            page.stop_capturing()?;
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(block_id, slash)));
            self.editor.last_typing = None;
            self.did_edit(commit, Some(block_id), window, cx);
        }
        match command {
            SlashCommand::Bookmark => {
                let now_ms = self.now_ms(cx);
                self.overlays.open_bookmark_prompt_with(
                    block_id.to_string(),
                    remaining_empty,
                    now_ms,
                );
                cx.notify();
            }
            SlashCommand::Image => {
                self.trigger_image_picker_with_anchor(
                    Some((block_id.to_string(), remaining_empty)),
                    cx,
                );
            }
            SlashCommand::Attachment | SlashCommand::Pdf => {
                self.trigger_attachment_picker(Some((block_id.to_string(), remaining_empty)), cx);
            }
            _ => {}
        }
        Ok(())
    }

    /// Execute `SlashCommand::Table`, `SlashCommand::Equation`, or `SlashCommand::Database`
    /// in a single atomic `structural_edit` undo step.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_block_insert_slash_command(
        &mut self,
        block_id: &str,
        parent_id: &str,
        slot: usize,
        node: &BlockNode,
        command: SlashCommand,
        strip: Option<(u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if command == SlashCommand::Database && self.database_readonly {
            self.show_database_readonly_toast_once(cx);
            return Ok(());
        }
        let remaining_empty = node.children.is_empty()
            && match &node.content {
                BlockContent::Paragraph { text, .. } => {
                    let total = text.plain.encode_utf16().count() as u64;
                    let stripped = strip.map_or(0, |(_, len)| len);
                    total <= stripped
                }
                _ => false,
            };
        let fresh = self.fresh_block_id();
        let db_row_id = (command == SlashCommand::Database).then(|| self.fresh_block_id());
        let spec = match command {
            SlashCommand::Database => BlockSpec::Database(default_database_spec()),
            _ => command.block_spec(),
        };
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            if let Some((slash, len)) = strip {
                page.remove_text(block_id, "prop:text", slash, len, now)?;
            }
            page.add_block(&fresh, spec, Some(parent_id), Some(slot as u64 + 1), now)?;
            if let Some(ref row_id) = db_row_id {
                page.add_block(
                    row_id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&fresh),
                    Some(0),
                    now,
                )?;
            }
            if remaining_empty {
                page.delete_block_subtree(parent_id, block_id, now)?;
            }
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        if remaining_empty {
            self.editor.selection = None;
        }
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        match command {
            SlashCommand::Table => {
                let first_cell = self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&fresh))
                    .and_then(|n| match &n.content {
                        BlockContent::Table(t) => Some((
                            t.rows.first()?.row_id.clone(),
                            t.columns.first()?.column_id.clone(),
                        )),
                        _ => None,
                    });
                if let Some((row_id, col_id)) = first_cell {
                    self.focus_table_cell(fresh, row_id, col_id, None, window, cx);
                }
            }
            SlashCommand::Equation => {
                self.dispatch_overlay(
                    OverlayEvent::OpenEquationEditor {
                        target: EquationTarget::Block { block_id: fresh },
                        initial: String::new(),
                    },
                    window,
                    cx,
                );
            }
            SlashCommand::Database => {}
            _ => {}
        }
        Ok(())
    }

    /// Extend a body mouse-drag selection according to `self.editor.drag_mode`
    /// (`Character`, `Word`, or `Paragraph`).
    pub(crate) fn extend_drag_selection(
        &self,
        sel: &DocumentSelection,
        focus: DocPoint,
        layout: Option<&FlowLayout>,
    ) -> DocumentSelection {
        match &self.editor.drag_mode {
            DragSelectionMode::Character => DocumentSelection {
                anchor: sel.anchor.clone(),
                focus,
            },
            DragSelectionMode::Word {
                block_id: anchor_block,
                start: a_start,
                end: a_end,
            } => {
                let focus_text = self.block_text(&focus.block_id).unwrap_or("");
                let f_range = word_range(focus_text, focus.offset());
                let forward = match layout {
                    Some(l) => {
                        let ai = l
                            .blocks
                            .iter()
                            .position(|b| b.block_id == *anchor_block)
                            .unwrap_or(0);
                        let fi = l
                            .blocks
                            .iter()
                            .position(|b| b.block_id == focus.block_id)
                            .unwrap_or(ai);
                        (fi, f_range.start) >= (ai, *a_start)
                    }
                    None => f_range.start >= *a_start,
                };
                if forward {
                    DocumentSelection {
                        anchor: DocPoint::new(anchor_block, *a_start),
                        focus: DocPoint::new(&focus.block_id, f_range.end),
                    }
                } else {
                    DocumentSelection {
                        anchor: DocPoint::new(anchor_block, *a_end),
                        focus: DocPoint::new(&focus.block_id, f_range.start),
                    }
                }
            }
            DragSelectionMode::Paragraph {
                block_id: anchor_block,
            } => {
                let anchor_len = self
                    .block_text(anchor_block)
                    .map_or(0, |s| s.encode_utf16().count() as u64);
                let focus_len = self
                    .block_text(&focus.block_id)
                    .map_or(0, |s| s.encode_utf16().count() as u64);
                let forward = match layout {
                    Some(l) => {
                        let ai = l
                            .blocks
                            .iter()
                            .position(|b| b.block_id == *anchor_block)
                            .unwrap_or(0);
                        let fi = l
                            .blocks
                            .iter()
                            .position(|b| b.block_id == focus.block_id)
                            .unwrap_or(ai);
                        fi >= ai
                    }
                    None => true,
                };
                if forward {
                    DocumentSelection {
                        anchor: DocPoint::new(anchor_block, 0),
                        focus: DocPoint::new(&focus.block_id, focus_len),
                    }
                } else {
                    DocumentSelection {
                        anchor: DocPoint::new(anchor_block, anchor_len),
                        focus: DocPoint::new(&focus.block_id, 0),
                    }
                }
            }
        }
    }
}
