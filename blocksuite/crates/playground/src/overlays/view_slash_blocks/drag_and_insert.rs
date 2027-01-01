use std::collections::HashSet;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockContent, BlockNode, PageSnapshot, slot_after_collapsed_heading},
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
};
use serde_json::json;
use ui::{Context, Window};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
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
    pub(in crate::overlays) fn toggle_local_collapse_state(
        &mut self,
        block_id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.flow.local_collapsed.remove(&block_id) {
            self.flow.local_collapsed.insert(block_id);
        }
        self.page_fold_visibility_changed();
        cx.notify();
    }

    pub(in crate::overlays) fn execute_block_menu_action(
        &mut self,
        block_id: &str,
        action: BlockMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.active_mode_readonly() && action != BlockMenuAction::Copy {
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
                self.duplicate_block_with_focus(block_id, None, window, cx)?;
            }
        }
        Ok(())
    }

    pub(in crate::overlays) fn duplicate_block_with_focus(
        &mut self,
        block_id: &str,
        focus_source_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.active_mode_readonly() {
            return Ok(());
        }
        let ids = self.resolve_multi_drag_ids(block_id);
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
            self.duplicate_slice_after_block_inner(
                &parent.id,
                insert_slot,
                &slice,
                None,
                focus_source_id,
                window,
                cx,
            )?;
        }
        Ok(())
    }

    pub(in crate::overlays) fn duplicate_slice_after_block_with_strip(
        &mut self,
        parent_id: &str,
        insert_slot: usize,
        slice: &crate::clipboard::Slice,
        strip: Option<(&str, u64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        self.duplicate_slice_after_block_inner(
            parent_id,
            insert_slot,
            slice,
            strip,
            None,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn duplicate_slice_after_block_inner(
        &mut self,
        parent_id: &str,
        insert_slot: usize,
        slice: &crate::clipboard::Slice,
        strip: Option<(&str, u64, u64)>,
        focus_source_id: Option<&str>,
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
        let focused_fresh = if let Some(fresh_id) = focus_source_id.and_then(|src| id_map.get(src))
        {
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(fresh_id, 0)));
            self.clear_block_selection_fields();
            true
        } else {
            false
        };
        self.did_edit(commit, None, window, cx);
        if focused_fresh {
            window.notify_text_selection_changed(&self.editor_focus);
        }
        Ok(())
    }

    /// Execute `SlashCommand::Image`, `Bookmark`, `Attachment`, or `Pdf`: strips any typed `/query`
    /// from `block_id` without inserting empty blocks, then opens the URL prompt or the file picker.
    pub(in crate::overlays) fn run_media_slash_command(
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
    pub(in crate::overlays) fn run_block_insert_slash_command(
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
