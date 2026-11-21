//! Block-insertion slash commands (`Table`, `Equation`, `Database`) and word/paragraph
//! drag-selection extension.

use std::collections::HashSet;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, PageSnapshot, slot_after_collapsed_heading},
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

fn slash_database_spec(command: SlashCommand) -> Option<DatabaseSpec> {
    let mut columns = Vec::new();
    let (mode, name, mut raw) = match command {
        SlashCommand::Database => (
            "table",
            "Table View",
            json!({
                "columns": [{"id": "title", "width": 260}],
                "header": {"titleColumn": "title", "iconColumn": "type"}
            }),
        ),
        SlashCommand::DatabaseKanban => {
            columns.push(DatabaseColumnSpec {
                id: "col-status".into(),
                column_type: "select".into(),
                name: "Status".into(),
                data: json!({
                    "options": [
                        {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-gray)"},
                        {"id": "opt-doing", "value": "In Progress", "color": "var(--affine-tag-blue)"},
                        {"id": "opt-done", "value": "Done", "color": "var(--affine-tag-green)"}
                    ]
                }),
            });
            (
                "kanban",
                "Kanban View",
                json!({
                    "columns": [{"id": "title"}, {"id": "col-status"}],
                    "groupBy": {"type": "groupBy", "columnId": "col-status", "name": "select", "hideEmpty": false},
                    "header": {"titleColumn": "title", "iconColumn": "type"}
                }),
            )
        }
        SlashCommand::DatabaseCalendar => (
            "calendar",
            "Calendar View",
            json!({
                "date": {},
                "card": {"titleColumnId": "title", "visiblePropertyIds": []},
                "sources": {"workspaceCalendar": {"enabled": true}},
                "ui": {}
            }),
        ),
        _ => return None,
    };
    raw["filter"] = json!({"type": "group", "op": "and", "conditions": []});
    Some(DatabaseSpec {
        columns,
        views: vec![DatabaseViewSpec {
            id: format!("view-{mode}"),
            name: name.into(),
            mode: mode.into(),
            raw,
        }],
        ..DatabaseSpec::default()
    })
}

/// For more blocks than this, one walk of the tree costs less than the lookups of all parents.
const MAX_INDEXED_DRAG: usize = 256;

/// The outermost blocks of `ids` under the root and the blocks folded under each collapsed
/// heading of `ids`, in document order, by a walk of the whole tree.
fn walked_drag_ids<'a>(snapshot: &'a PageSnapshot, mut ids: HashSet<&'a str>) -> Vec<String> {
    fn expand<'a>(node: &'a BlockNode, ids: &mut HashSet<&'a str>) {
        for (slot, child) in node.children.iter().enumerate() {
            if ids.contains(child.id.as_str()) {
                let folded = slot + 1..slot_after_collapsed_heading(node, slot);
                ids.extend(node.children[folded].iter().map(|sib| sib.id.as_str()));
            }
            expand(child, ids);
        }
    }
    fn collect(node: &BlockNode, ids: &HashSet<&str>, out: &mut Vec<String>) {
        for child in &node.children {
            if ids.contains(child.id.as_str()) {
                out.push(child.id.clone());
            } else {
                collect(child, ids, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(root) = &snapshot.root {
        expand(root, &mut ids);
        collect(root, &ids, &mut out);
    }
    out
}

/// [`walked_drag_ids`] for a snapshot without repeated IDs: reads only the parents of `ids`.
fn indexed_drag_ids(snapshot: &PageSnapshot, ids: &HashSet<&str>) -> Vec<String> {
    // The child slots from the root to each block. They sort in document order, and a block
    // sorts before the blocks under it.
    let mut found: Vec<(Vec<usize>, &str)> = Vec::new();
    for (parent, slot) in ids.iter().filter_map(|id| snapshot.parent_of(id)) {
        let up = |node: &BlockNode| snapshot.parent_of(&node.id);
        let mut path: Vec<usize> = std::iter::successors(up(parent), |(node, _)| up(node))
            .map(|(_, slot)| slot)
            .collect();
        path.reverse();
        for at in slot..slot_after_collapsed_heading(parent, slot) {
            found.push(([&path[..], &[at]].concat(), &parent.children[at].id));
        }
    }
    found.sort_unstable();
    found.dedup_by(|(path, _), (kept, _)| path.starts_with(kept));
    found.into_iter().map(|(_, id)| id.to_owned()).collect()
}

impl PlaygroundView {
    /// Resolve a typed `/` trigger offset in `inserted` when inserting at UTF-16 `start_offset`
    /// in `plain`. Returns `(slash_utf16_offset, require_match)`: a bare `"/"` always opens the
    /// full menu, while a multi-character insertion (e.g. `"/table"` or `" /h1"`) only triggers
    /// when `/` starts the block or follows whitespace and carries a valid single-line query.
    pub(crate) fn typed_slash_trigger_offset(
        plain: &str,
        start_offset: u64,
        inserted: &str,
    ) -> Option<(u64, bool)> {
        if inserted == "/" {
            return Some((start_offset, false));
        }
        let slash_byte = inserted.rfind('/')?;
        let before_in_insert = &inserted[..slash_byte];
        let prev_char = if !before_in_insert.is_empty() {
            before_in_insert.chars().next_back()
        } else {
            let before_byte =
                crate::rich_text::TextBiIndex::new(plain).utf16_to_utf8_clamped(start_offset);
            plain[..before_byte].chars().next_back()
        };
        if !prev_char.is_none_or(char::is_whitespace) {
            return None;
        }
        let query = &inserted[slash_byte + 1..];
        if query.contains('\n')
            || query.contains('\r')
            || query.starts_with(char::is_whitespace)
            || query.contains("  ")
        {
            return None;
        }
        let slash_offset = start_offset + before_in_insert.encode_utf16().count() as u64;
        Some((slash_offset, !query.is_empty()))
    }

    /// The editor typed a `/` (or batch-inserted `/query`) into paragraph or list text:
    /// open the slash menu on that `/` and immediately synchronize any trailing query text.
    /// When `require_match` is set (multi-character batch insertion with a non-empty query),
    /// close right away if no slash command matches so ordinary paths never arm the menu.
    pub(crate) fn open_typed_slash_menu(
        &mut self,
        block_id: String,
        slash_offset: u64,
        require_match: bool,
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
            locale: self.locale,
            ..SlashContext::default()
        });
        self.sync_slash_trigger(cx);
        if require_match
            && let Some(menu) = self.overlays.slash_menu()
            && slash_entries_in_context(
                &menu.query,
                !self.database_readonly,
                self.can_pick_images(),
                self.can_pick_attachments(),
                menu.context.clone(),
            )
            .is_empty()
        {
            self.editor.slash_trigger = None;
            self.overlays.close_slash(now_ms);
            return;
        }
        if self.overlays.slash_menu().is_some() {
            self.schedule_slash_preview_timer(cx);
        }
        cx.notify();
    }

    /// Where the `/` remembered as `position` is now, the end of the committed query after
    /// it, and the filter (allowing inter-word spaces like `/heading 1`).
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
        let (end, query) = self.typed_menu_query(block_id, slash, &units)?;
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
        Some((slash, end, query))
    }

    /// The query typed after the trigger at `trigger` of `block_id`, as the end of the
    /// committed text that it covers and the text that the menu filters by. A running
    /// composition replaces its range of the committed text in the query, so the query is
    /// what the user sees. A composition that replaces the trigger closes the menu.
    pub(super) fn typed_menu_query(
        &self,
        block_id: &str,
        trigger: u64,
        units: &[u16],
    ) -> Option<(u64, String)> {
        let Some(preedit) = self.editor.preedit.as_ref() else {
            let selection = self.editor.selection.as_ref()?;
            let caret = selection.focus.offset();
            if !selection.empty() || selection.focus.block_id != block_id || caret <= trigger {
                return None;
            }
            let query = String::from_utf16(units.get(trigger as usize + 1..caret as usize)?);
            return Some((caret, query.ok()?));
        };
        let range = self
            .page()?
            .resolve_selection_snapshot(&preedit.replacement)
            .ok()??;
        if range.anchor.0 != block_id || range.focus.0 != block_id {
            return None;
        }
        let start = range.anchor.1.min(range.focus.1);
        let end = range.anchor.1.max(range.focus.1);
        if start <= trigger || end as usize > units.len() {
            return None;
        }
        let mut query =
            String::from_utf16(units.get(trigger as usize + 1..start as usize)?).ok()?;
        query.push_str(&preedit.text);
        Some((end, query))
    }

    /// Drop a running composition that a typed menu used as its filter, before the chosen
    /// item writes. A commit would write the composed text a second time next to the result.
    pub(super) fn discard_menu_preedit(&mut self, window: &mut Window) {
        if self.editor.preedit.take().is_some() {
            self.dirty_text = None;
            self.doc_rev += 1;
            window.notify_text_input_changed(&self.editor_focus);
        }
    }

    /// Take the slash trigger of `block_id` and return the typed `/query` as `(slash, len)`.
    /// `len` counts committed text only, so the removal keeps the text after the query.
    pub(super) fn take_typed_slash_strip(
        &mut self,
        block_id: &str,
        window: &mut Window,
    ) -> Option<(u64, u64)> {
        let (trigger, position) = self.editor.slash_trigger.take()?;
        if trigger != block_id {
            return None;
        }
        let (slash, end, _) = self.typed_slash(block_id, &position)?;
        self.discard_menu_preedit(window);
        Some((slash, end - slash))
    }

    /// Filter the typed `/` and `@` menus again after the running composition changed.
    pub(crate) fn sync_typed_menus(&mut self, cx: &Context<Self>) {
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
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
        let selection = &self.editor.block_selection;
        let ids = if selection.len() > 1 && selection.iter().any(|id| id == block_id) {
            selection.iter().map(String::as_str).collect()
        } else {
            HashSet::from([block_id])
        };
        let out = match self.snapshot.as_deref() {
            Some(snapshot) if ids.len() <= MAX_INDEXED_DRAG && snapshot.ensure_indexed() => {
                indexed_drag_ids(snapshot, &ids)
            }
            Some(snapshot) => walked_drag_ids(snapshot, ids),
            None => Vec::new(),
        };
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
        self.page_fold_visibility_changed();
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
                if let Some(slice) = self.slice_for_block_ids(&ids)
                    && self.write_clipboard_slice(&slice, cx) == 0
                {
                    self.show_timed_context_toast(
                        Key::EditorCommonCopiedToClipboard.t(self.locale),
                        cx,
                    );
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
                let insert_slot = slot_after_collapsed_heading(parent, slot);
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
        let remaining_empty = super::view_slash_extended::block_is_empty_after_strip(node, strip);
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

    /// Insert a simple table, equation, or database in one undo step.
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
        let database = slash_database_spec(command);
        if database.is_some() && self.database_readonly {
            self.show_database_readonly_toast_once(cx);
            return Ok(());
        }
        let remaining_empty = super::view_slash_extended::block_is_empty_after_strip(node, strip);
        let fresh = self.fresh_block_id();
        let row_count = if database.is_some() { 3 } else { 0 };
        let row_ids: Vec<_> = (0..row_count).map(|_| self.fresh_block_id()).collect();
        let spec = database.map_or_else(|| command.block_spec(), BlockSpec::Database);
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let commit = page.structural_edit(now, |page| {
            if let Some((slash, len)) = strip {
                page.remove_text(block_id, "prop:text", slash, len, now)?;
            }
            page.add_block(&fresh, spec, Some(parent_id), Some(slot as u64 + 1), now)?;
            for (index, row_id) in row_ids.iter().enumerate() {
                page.add_block(
                    row_id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&fresh),
                    Some(index as u64),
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

#[cfg(test)]
pub(in crate::overlays) mod ime_menu_tests {
    use blocksuite_editor::directory::{
        EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory,
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode},
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        AppContext as _, Bounds, EntityInputHandler, Window, WindowBounds, WindowOptions, point,
        px, size,
    };
    use y_octo::{Any, TextDeltaOp};

    use crate::{
        HOME_PAGE_ID, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
        overlays::{OverlayEvent, tests::Session},
        room_client::DocState,
    };

    /// A 1280 × 900 view of a page whose note `n` holds `blocks` as `(id, text, parent)`
    /// paragraphs (`None` puts the block in the note), and a linked-doc directory with
    /// one document titled `Target Spec`.
    pub(in crate::overlays) fn open_doc(
        blocks: &[(&str, &str, Option<&str>)],
        extra: impl FnOnce(&mut PageDocSession),
    ) -> Session {
        let mut state = DocState::new("menu-doc", 71).expect("doc");
        state
            .workspace
            .create_page(HOME_PAGE_ID, "T", 1)
            .expect("page meta");
        let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
            .expect("root");
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("page"), None, 2)
            .expect("note");
        for (index, (id, text, parent)) in blocks.iter().enumerate() {
            page.add_block(
                *id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: (*text).to_string(),
                },
                Some(parent.unwrap_or("n")),
                None,
                3 + index as u64,
            )
            .expect("paragraph");
        }
        extra(page);
        let mut directory = InMemoryDocDirectory::new();
        directory.upsert(EditorDocSummary {
            id: EditorDocId("ref-target".into()),
            title: "Target Spec".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 100,
        });
        let platform = ui::HeadlessPlatform::new(1280, 900, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("fonts");
        });
        let window = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(900.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::new(cx);
                        view.set_document(state, cx);
                        view.set_doc_directory(Box::new(directory));
                        view
                    })
                },
            )
            .expect("window")
        });
        let headless = platform.windows().into_iter().next().expect("headless");
        let session = Session {
            platform,
            app,
            window,
            headless,
        };
        session.frame();
        session.platform.run_until_parked();
        session
    }

    pub(in crate::overlays) fn with<R>(
        session: &Session,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        session
            .app
            .update(|cx| session.window.update(cx, f).expect("update view"))
    }

    pub(in crate::overlays) fn select(session: &Session, anchor: (&str, u64), focus: (&str, u64)) {
        with(session, |view, window, cx| {
            view.select_document_range(
                DocumentSelection {
                    anchor: DocPoint::new(anchor.0, anchor.1),
                    focus: DocPoint::new(focus.0, focus.1),
                },
                window,
                cx,
            );
        });
        session.frame();
    }

    /// Committed plain text of a block, or `None` when the block is gone.
    pub(in crate::overlays) fn plain(session: &Session, id: &str) -> Option<String> {
        session.view(|view, _| {
            view.page_snapshot()?.block(id)?;
            view.page()?
                .read_editable_text(id)
                .ok()
                .map(|(rich, _)| rich.plain)
        })
    }

    pub(in crate::overlays) fn children(session: &Session, id: &str) -> Vec<String> {
        session.view(|view, _| {
            view.page_snapshot()
                .and_then(|snapshot| snapshot.block(id))
                .map(|node| node.children.iter().map(|c| c.id.clone()).collect())
                .unwrap_or_default()
        })
    }

    pub(in crate::overlays) fn node(session: &Session, id: &str) -> Option<BlockNode> {
        session.view(|view, _| view.page_snapshot()?.block(id).cloned())
    }

    fn type_text(session: &Session, text: &str) {
        with(session, |view, window, cx| {
            view.replace_text_in_range(None, text, window, cx);
        });
        session.frame();
    }

    fn compose(session: &Session, text: &str) {
        with(session, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, text, None, window, cx);
        });
        session.frame();
    }

    fn reference_page(session: &Session, id: &str) -> Option<String> {
        session.view(|view, _| {
            let (rich, _) = view.page()?.read_editable_text(id).ok()?;
            rich.delta.iter().find_map(|op| match op {
                TextDeltaOp::Insert {
                    format: Some(format),
                    ..
                } => match format.get("reference") {
                    Some(Any::Object(reference)) => match reference.get("pageId") {
                        Some(Any::String(page_id)) => Some(page_id.clone()),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
        })
    }

    #[test]
    fn typed_slash_filters_on_composition_and_writes_no_composed_text() {
        let session = open_doc(&[("p", "tail", None)], |_| {});

        // A composition of `/` itself is not a trigger.
        select(&session, ("p", 0), ("p", 0));
        compose(&session, "/");
        assert!(session.view(|view, _| view.overlays().slash_menu().is_none()));
        compose(&session, "");
        assert_eq!(plain(&session, "p").as_deref(), Some("tail"));

        // A committed `/` opens the menu; the composition after it filters the menu.
        type_text(&session, "/");
        compose(&session, "head");
        let menu = session
            .view(|view, _| view.overlays().slash_menu().cloned())
            .expect("slash menu");
        assert_eq!((menu.query.as_str(), menu.utf16_offset), ("head", 0));
        assert_eq!(plain(&session, "p").as_deref(), Some("/tail"));
        let snapshot = session.settle();
        assert!(snapshot.elements.contains_key("overlay.slash_menu.item.h1"));
        assert!(
            !snapshot
                .elements
                .contains_key("overlay.slash_menu.item.quote")
        );

        // A click on a row removes only the committed `/` and drops the composition.
        session.click(&snapshot, "overlay.slash_menu.item.h1");
        session.frame();
        assert!(matches!(
            node(&session, "p").map(|n| n.content),
            Some(BlockContent::Paragraph {
                kind: ParagraphType::H1,
                ..
            })
        ));
        assert_eq!(plain(&session, "p").as_deref(), Some("tail"));
        assert!(session.view(|view, _| !view.editor.composing()));
        let written = session.written();
        with(&session, |view, window, cx| {
            view.commit_active_preedit(window, cx)
        });
        assert_eq!(session.written(), written);
        assert_eq!(plain(&session, "p").as_deref(), Some("tail"));
    }

    #[test]
    fn typed_at_filters_on_composition_and_inserts_a_clean_chip_in_text_and_table_cells() {
        let session = open_doc(&[("p", "tail", None)], |page| {
            page.add_block(
                "tbl",
                BlockSpec::Table {
                    rows: vec![vec!["tail".into()]],
                },
                Some("n"),
                None,
                10,
            )
            .expect("table");
        });

        // Paragraph text.
        select(&session, ("p", 0), ("p", 0));
        type_text(&session, "@");
        compose(&session, "tar");
        let menu = session
            .view(|view, _| view.overlays().linked_doc_menu().cloned())
            .expect("linked-doc menu");
        assert_eq!(menu.query, "tar");
        assert_eq!(menu.results.items[0].doc.id.0, "ref-target");
        assert_eq!(plain(&session, "p").as_deref(), Some("@tail"));
        session.overlay(OverlayEvent::LinkedDocSelect(0));
        assert_eq!(plain(&session, "p").as_deref(), Some(" tail"));
        assert_eq!(reference_page(&session, "p").as_deref(), Some("ref-target"));
        assert!(session.view(|view, _| !view.editor.composing()));
        let written = session.written();
        with(&session, |view, window, cx| {
            view.commit_active_preedit(window, cx)
        });
        assert_eq!(session.written(), written);

        // Table cell text.
        let (row, column) = session.view(|view, _| {
            let Some(BlockContent::Table(table)) = view
                .page_snapshot()
                .and_then(|s| s.block("tbl"))
                .map(|b| b.content.clone())
            else {
                panic!("table");
            };
            (
                table.rows[0].row_id.clone(),
                table.columns[0].column_id.clone(),
            )
        });
        let cell_text = || {
            session.view(|view, _| {
                let Some(BlockContent::Table(table)) = view
                    .page_snapshot()
                    .and_then(|s| s.block("tbl"))
                    .map(|b| b.content.clone())
                else {
                    panic!("table");
                };
                let cell = &table.cells[&(row.clone(), column.clone())];
                let reference = cell.text.delta.iter().any(|op| {
                    matches!(op, TextDeltaOp::Insert { format: Some(f), .. }
                        if f.contains_key("reference"))
                });
                (cell.text.plain.clone(), reference)
            })
        };
        with(&session, |view, window, cx| {
            view.focus_table_cell("tbl".into(), row.clone(), column.clone(), None, window, cx);
            view.table_cell_input(window, cx, |cell| cell.input.select(0..0));
        });
        type_text(&session, "@");
        compose(&session, "tar");
        let menu = session
            .view(|view, _| view.overlays().linked_doc_menu().cloned())
            .expect("table cell linked-doc menu");
        assert_eq!(
            (menu.query.as_str(), menu.table_cell.is_some()),
            ("tar", true)
        );
        assert_eq!(cell_text(), ("@tail".to_string(), false));
        session.overlay(OverlayEvent::LinkedDocSelect(0));
        assert_eq!(cell_text(), (" tail".to_string(), true));
        assert!(session.view(|view, _| {
            view.active_table_cell()
                .is_some_and(|cell| !cell.input.composing() && cell.input.text == " tail")
        }));
        let written = session.written();
        with(&session, |view, window, cx| {
            view.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                Some(window),
                Some(cx),
            );
        });
        assert_eq!(session.written(), written);
        assert_eq!(cell_text(), (" tail".to_string(), true));
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Surface {
        Slash,
        At,
        CellAt,
    }

    /// A page with paragraph `p` and a one-cell table `tbl`, both `"尾😀"`, with the caret at
    /// the start of the text of `surface`.
    fn open_surface(surface: Surface) -> Session {
        let session = open_doc(&[("p", "尾😀", None)], |page| {
            page.add_block(
                "tbl",
                BlockSpec::Table {
                    rows: vec![vec!["尾😀".into()]],
                },
                Some("n"),
                None,
                10,
            )
            .expect("table");
        });
        with(&session, |view, _, _| {
            let mut directory = InMemoryDocDirectory::new();
            directory.upsert(EditorDocSummary {
                id: EditorDocId("ref-daily".into()),
                title: "日报".into(),
                mode: EditorDocMode::Page,
                updated_at_ms: 100,
            });
            view.set_doc_directory(Box::new(directory));
        });
        if surface == Surface::CellAt {
            let (row, column) = cell_ids(&session);
            with(&session, |view, window, cx| {
                view.focus_table_cell("tbl".into(), row, column, None, window, cx);
                view.table_cell_input(window, cx, |cell| cell.input.select(0..0));
            });
        } else {
            select(&session, ("p", 0), ("p", 0));
        }
        session
    }

    fn cell_ids(session: &Session) -> (String, String) {
        session.view(
            |view, _| match view.page_snapshot().and_then(|s| s.block("tbl")) {
                Some(BlockNode {
                    content: BlockContent::Table(table),
                    ..
                }) => (
                    table.rows[0].row_id.clone(),
                    table.columns[0].column_id.clone(),
                ),
                _ => panic!("table"),
            },
        )
    }

    /// The committed text of `surface` and the page of its first inline reference.
    fn committed(session: &Session, surface: Surface) -> (String, Option<String>) {
        let rich = session.view(|view, _| {
            if surface != Surface::CellAt {
                return view.page()?.read_editable_text("p").ok().map(|(r, _)| r);
            }
            let BlockContent::Table(table) = &view.page_snapshot()?.block("tbl")?.content else {
                return None;
            };
            table.cells.values().next().map(|cell| cell.text.clone())
        });
        let rich = rich.expect("committed text");
        let page = rich.delta.iter().find_map(|op| match op {
            TextDeltaOp::Insert {
                format: Some(format),
                ..
            } => match format.get("reference") {
                Some(Any::Object(reference)) => match reference.get("pageId") {
                    Some(Any::String(page_id)) => Some(page_id.clone()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        });
        (rich.plain, page)
    }

    fn menu_query(session: &Session, surface: Surface) -> Option<String> {
        session.view(|view, _| match surface {
            Surface::Slash => view.overlays().slash_menu().map(|m| m.query.clone()),
            _ => view.overlays().linked_doc_menu().map(|m| m.query.clone()),
        })
    }

    fn composing(session: &Session, surface: Surface) -> bool {
        session.view(|view, _| match surface {
            Surface::CellAt => view
                .active_table_cell()
                .is_some_and(|cell| cell.input.composing()),
            _ => view.editor.composing(),
        })
    }

    fn compose_over(session: &Session, range: std::ops::Range<usize>, text: &str) {
        with(session, |view, window, cx| {
            view.replace_and_mark_text_in_range(Some(range), text, None, window, cx);
        });
        session.frame();
    }

    const RECOMPOSED_MENUS: [(Surface, &str, &str, &str); 3] = [
        (Surface::Slash, "/", "head", "quote"),
        (Surface::At, "@", "tar", "日报"),
        (Surface::CellAt, "@", "tar", "日报"),
    ];

    fn type_before_recomposition(
        session: &Session,
        surface: Surface,
        trigger: &str,
        text: &str,
        caret: usize,
    ) {
        type_text(session, trigger);
        type_text(session, text);
        // The platform can replace a range before it reports a change to the
        // committed selection. Keep the original menu open for this input event.
        with(session, |view, window, cx| {
            if surface == Surface::CellAt {
                view.table_cell_input(window, cx, |cell| cell.input.select(caret..caret));
            } else {
                view.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new("p", caret as u64)));
            }
        });
    }

    #[test]
    fn mention_invite_cleans_only_the_committed_query_during_ime() {
        for surface in [Surface::At, Surface::CellAt] {
            for (typed, range, caret) in [("Z", 1..1, 1), ("abcZ", 1..4, 5)] {
                let session = open_surface(surface);
                let opens = std::rc::Rc::new(std::cell::Cell::new(0));
                with(&session, |view, _, _| {
                    view.set_doc_directory(crate::mention_members_tests::invite_test_directory());
                    let opens = opens.clone();
                    view.set_invite_members_handler(move |request, window, app| {
                        let opens = opens.clone();
                        window.defer(app, move |window, app| {
                            request
                                .source
                                .clone()
                                .update(app, |view, cx| {
                                    if view.complete_invite_members(request, window, cx) {
                                        opens.set(opens.get() + 1);
                                    }
                                })
                                .unwrap();
                        });
                    });
                    view.set_mention_inserted_handler(Some(Box::new(|_, _, _| {
                        panic!("invite inserted a mention")
                    })));
                });
                type_before_recomposition(&session, surface, "@", typed, caret);
                compose_over(&session, range, "日报");
                assert_eq!(menu_query(&session, surface).as_deref(), Some("日报"));
                let before = format!("@{typed}尾😀");
                assert_eq!(committed(&session, surface), (before.clone(), None));
                let snapshot = session.settle();
                session.click(&snapshot, "overlay.linked_doc_menu.item.invite_members");
                session.frame();
                assert_eq!(opens.get(), 1);
                assert_eq!(committed(&session, surface), ("Z尾😀".into(), None));
                assert!(!composing(&session, surface));
                let written = session.written();
                with(&session, |view, window, cx| {
                    view.commit_active_preedit(window, cx);
                    view.finish_inline_targets(
                        crate::overlays::InlineTargetEnd::CommitPreedit,
                        Some(window),
                        Some(cx),
                    );
                });
                assert_eq!(session.written(), written);
                session.undo();
                assert_eq!(committed(&session, surface), (before, None));
            }
        }
    }

    #[test]
    fn a_recomposed_query_filters_the_menu_and_its_item_preserves_the_suffix() {
        let mut failures = Vec::new();
        for (surface, trigger, original, recomposed) in RECOMPOSED_MENUS {
            for (typed, end, caret, suffix) in [
                (original, 1 + original.len(), 1 + original.len(), "尾😀"),
                ("abcZ", 4, 5, "Z尾😀"),
                ("abcZ", 4, 1, "Z尾😀"),
                ("abcZ", 4, 0, "Z尾😀"),
            ] {
                let session = open_surface(surface);
                type_before_recomposition(&session, surface, trigger, typed, caret);
                let before_write = session.written();
                compose_over(&session, 1..end, recomposed);
                let query = menu_query(&session, surface);
                if query.as_deref() != Some(recomposed) {
                    failures.push((surface, caret, query));
                    continue;
                }
                let before = format!("{trigger}{typed}尾😀");
                assert_eq!(committed(&session, surface).0, before, "{surface:?}");
                assert_eq!(session.written(), before_write, "{surface:?}");

                let snapshot = session.settle();
                let item = if surface == Surface::Slash {
                    "overlay.slash_menu.item.quote"
                } else {
                    "overlay.linked_doc_menu.item.0"
                };
                session.click(&snapshot, item);
                session.frame();
                let (text, page) = committed(&session, surface);
                if surface == Surface::Slash {
                    assert_eq!(text, suffix);
                    assert!(matches!(
                        node(&session, "p").map(|n| n.content),
                        Some(BlockContent::Paragraph {
                            kind: ParagraphType::Quote,
                            ..
                        })
                    ));
                } else {
                    assert_eq!(text, format!(" {suffix}"), "{surface:?}");
                    assert_eq!(page.as_deref(), Some("ref-daily"), "{surface:?}");
                }
                assert!(!composing(&session, surface), "{surface:?}");
                let written = session.written();
                assert_ne!(written, before_write, "{surface:?}");
                with(&session, |view, window, cx| {
                    view.commit_active_preedit(window, cx);
                    view.finish_inline_targets(
                        crate::overlays::InlineTargetEnd::CommitPreedit,
                        Some(window),
                        Some(cx),
                    );
                });
                assert_eq!(session.written(), written, "{surface:?}");
                session.undo();
                assert_eq!(committed(&session, surface), (before, None), "{surface:?}");
            }

            // A composition that replaces the trigger itself closes the menu.
            let session = open_surface(surface);
            type_text(&session, trigger);
            type_text(&session, original);
            compose_over(&session, 0..1 + original.len(), recomposed);
            assert_eq!(menu_query(&session, surface), None, "{surface:?}");
        }
        assert!(failures.is_empty(), "query changed or closed: {failures:?}");
    }

    #[test]
    fn committing_a_recomposed_query_keeps_the_menu_open_at_the_end_of_the_query() {
        for (surface, trigger, _, recomposed) in RECOMPOSED_MENUS {
            let session = open_surface(surface);
            type_before_recomposition(&session, surface, trigger, "abcZ", 5);
            compose_over(&session, 1..4, recomposed);
            let caret = 1 + recomposed.encode_utf16().count();
            let selection = |session| {
                with(session, |view, window, cx| {
                    view.selected_text_range(false, window, cx).map(|s| s.range)
                })
            };
            assert_eq!(selection(&session), Some(caret..caret), "{surface:?}");

            type_text(&session, recomposed);
            assert!(!composing(&session, surface), "{surface:?}");
            assert_eq!(selection(&session), Some(caret..caret), "{surface:?}");
            assert_eq!(
                committed(&session, surface),
                (format!("{trigger}{recomposed}Z尾😀"), None),
                "{surface:?}"
            );
            assert_eq!(
                menu_query(&session, surface).as_deref(),
                Some(recomposed),
                "{surface:?}"
            );
        }
    }

    #[test]
    fn an_empty_commit_cancels_the_composition_and_restores_the_committed_query() {
        for (surface, trigger) in [
            (Surface::Slash, "/"),
            (Surface::At, "@"),
            (Surface::CellAt, "@"),
        ] {
            let session = open_surface(surface);
            type_text(&session, trigger);
            compose(&session, "ta");
            assert_eq!(
                menu_query(&session, surface).as_deref(),
                Some("ta"),
                "{surface:?}"
            );
            let written = session.written();
            with(&session, |view, window, cx| {
                view.replace_text_in_range(None, "", window, cx);
                view.unmark_text(window, cx);
            });
            session.frame();
            assert_eq!(
                menu_query(&session, surface).as_deref(),
                Some(""),
                "{surface:?}"
            );
            assert!(!composing(&session, surface), "{surface:?}");
            assert_eq!(session.written(), written, "{surface:?}");
            assert_eq!(
                committed(&session, surface).0,
                format!("{trigger}尾😀"),
                "{surface:?}"
            );
        }
    }
}

#[cfg(test)]
mod drag_ids_tests {
    use super::*;

    /// A paragraph of `kind`. A collapsed heading folds the siblings below it.
    fn block(
        id: &str,
        kind: ParagraphType,
        collapsed: bool,
        children: Vec<BlockNode>,
    ) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: "affine:paragraph".into(),
            version: None,
            content: BlockContent::Paragraph {
                kind,
                text: Default::default(),
                collapsed,
                text_align: None,
            },
            props: Default::default(),
            children,
        }
    }

    fn text(id: &str, children: Vec<BlockNode>) -> BlockNode {
        block(id, ParagraphType::Text, false, children)
    }

    fn page(children: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "drag".into(),
            root: Some(text("root", children)),
            detached: vec![text("lost", vec![text("lost-child", vec![])])],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn drag_ids_pack_folded_sections_and_drop_covered_blocks_in_document_order() {
        use ParagraphType::{H1, H2, Text};
        let cases: [(&[&str], &[&str]); 9] = [
            (&["a"], &["a"]),
            (&["a2"], &["a2"]),
            (&["h1"], &["h1", "b", "h2", "c"]),
            (&["h2"], &["h2", "c"]),
            (&["open"], &["open"]),
            // A child of a folded block goes with it, and the order is that of the document.
            (
                &["z0", "b1", "h1", "a2", "a"],
                &["a", "h1", "b", "h2", "c", "z0"],
            ),
            (&["root", "a"], &["a"]),
            (&["root"], &[]),
            (&["lost", "lost-child", "missing"], &[]),
        ];
        // The long page has an index, and the short page has none.
        for filler in [1, 80] {
            let mut children = vec![
                text("a", vec![text("a1", vec![]), text("a2", vec![])]),
                block("h1", H1, true, vec![]),
                text("b", vec![text("b1", vec![])]),
                block("h2", H2, true, vec![]),
                block("c", Text, true, vec![]),
                block("open", H1, false, vec![]),
            ];
            children.extend((0..filler).map(|i| text(&format!("z{i}"), vec![])));
            let page = page(children);
            assert_eq!(page.ensure_indexed(), filler > 1);
            for (ids, want) in cases {
                let ids: HashSet<&str> = ids.iter().copied().collect();
                assert_eq!(indexed_drag_ids(&page, &ids), want, "{ids:?}");
                assert_eq!(walked_drag_ids(&page, ids.clone()), want, "{ids:?}");
            }
        }
    }

    #[test]
    fn indexed_drag_ids_match_the_walk_on_generated_pages() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        for case in 0..200 {
            // Each block goes under one of the last open blocks, so trees nest and widen.
            let mut open = vec![text("root", vec![])];
            for i in 0..90 {
                let keep = 1 + next(open.len().min(6));
                while open.len() > keep {
                    let Some(done) = open.pop() else { break };
                    open.last_mut().unwrap().children.push(done);
                }
                let kind = [
                    ParagraphType::Text,
                    ParagraphType::H1,
                    ParagraphType::H2,
                    ParagraphType::H3,
                ][next(4)];
                open.push(block(&format!("b{i}"), kind, next(2) == 0, vec![]));
            }
            while open.len() > 1 {
                let done = open.pop().unwrap();
                open.last_mut().unwrap().children.push(done);
            }
            let page = page(open.remove(0).children);
            assert!(page.ensure_indexed());
            for count in [1, 2, 7, 40] {
                let ids: Vec<String> = (0..count).map(|_| format!("b{}", next(92))).collect();
                let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
                let indexed = indexed_drag_ids(&page, &ids);
                assert_eq!(
                    indexed,
                    walked_drag_ids(&page, ids.clone()),
                    "{case} {ids:?}"
                );
            }
        }
    }
}
