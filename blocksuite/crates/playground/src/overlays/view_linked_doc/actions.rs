use blocksuite_playground_doc::session::{MentionAnchor, SelectionSnapshot};
use ui::{Context, Window};

use crate::{InviteMembersRequest, PlaygroundView};

use super::*;

/// Callback completing an `@` -> `Import` document import back into the triggering editor.
pub type ImportDocCompletion =
    Box<dyn FnOnce(Vec<crate::directory::EditorDocSummary>, &mut Window, &mut ui::App)>;
/// Host handler opening a document import flow from the editor `@` -> `New` -> `Import` row.
pub type ImportDocHandler = Box<dyn FnMut(ImportDocCompletion, &mut Window, &mut ui::App)>;

/// Event delivered to the host after an inline `@mention` chip is inserted from the `@` menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionInsertedEvent {
    pub doc_id: String,
    pub title: String,
    pub page_instance: u64,
    pub view_revision: u64,
    pub anchor: MentionAnchor,
    pub block_id: String,
    pub table_cell: Option<(String, String)>,
    pub utf16_offset: u64,
    pub member_id: String,
    pub mode: crate::PlaygroundMode,
}

/// Host handler notified when an inline `@mention` chip is inserted (Slice 2 notification hook).
pub type MentionInsertedHandler = Box<dyn FnMut(MentionInsertedEvent, &mut Window, &mut ui::App)>;

impl PlaygroundView {
    /// Register the host action opened by the mention menu's invitation row.
    pub fn set_invite_members_handler(
        &mut self,
        open: impl Fn(InviteMembersRequest, &mut Window, &mut ui::App) + 'static,
    ) {
        self.on_invite_members = Some(Box::new(open));
    }

    pub(crate) fn can_invite_from(&self, table_cell: bool) -> bool {
        let readonly = self.active_mode_readonly() || (table_cell && self.database_readonly);
        !readonly && self.on_invite_members.is_some() && self.doc_directory().can_invite_members()
    }

    /// Register or clear the host handler for the `@` menu `Import` action.
    pub fn set_import_doc_handler(&mut self, handler: Option<ImportDocHandler>) {
        self.on_import_doc = handler;
    }

    /// Register or clear the host handler notified when a member `@mention` is inserted.
    pub fn set_mention_inserted_handler(&mut self, handler: Option<MentionInsertedHandler>) {
        self.on_mention_inserted = handler;
    }

    pub(crate) fn query_non_journal_docs(
        &self,
        query: &str,
        mut cursor: Option<String>,
    ) -> Result<crate::directory::DocQueryPage, crate::directory::DirectoryError> {
        const PAGE_LIMIT: usize = 104;
        const MAX_PAGES: usize = 32;
        let dir = self.doc_directory();
        let mut items = Vec::new();
        let mut cancelled = false;
        for _ in 0..MAX_PAGES {
            let page = dir.query_linked_docs(
                &crate::directory::DocQueryRequest::new(query.to_string(), PAGE_LIMIT)
                    .with_cursor(cursor.take()),
            )?;
            if page.cancelled {
                cancelled = true;
            }
            for item in page.items {
                let is_journal = dir
                    .doc_display(&item.doc.id)
                    .is_some_and(|display| display.journal.is_some());
                if !is_journal {
                    items.push(item);
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() || items.len() >= PAGE_LIMIT {
                break;
            }
        }
        Ok(crate::directory::DocQueryPage {
            items,
            next_cursor: cursor,
            cancelled,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_linked_doc_menu_state(
        &self,
        block_id: String,
        table_cell: Option<(String, String)>,
        utf16_offset: usize,
        query: String,
        query_in_document: bool,
        expanded: bool,
        members_expanded: bool,
        presence: Presence,
        results: crate::directory::DocQueryPage,
        cx: &Context<Self>,
    ) -> LinkedDocMenuState {
        let members = self.doc_directory().search_members(&query);
        let members_has_more = self.doc_directory().member_search_has_more(&query);
        let member_request = self
            .overlays
            .linked_doc_menu()
            .filter(|menu| members_expanded && menu.query.trim() == query.trim())
            .map_or(1, |menu| menu.member_request);
        let can_invite_members = self.can_invite_from(table_cell.is_some());
        let members_loading = self.doc_directory().member_search_loading(&query);
        let members_raw_count = self.doc_directory().member_search_raw_count(&query);
        let mut menu = LinkedDocMenuState {
            block_id,
            table_cell,
            utf16_offset,
            query,
            query_in_document,
            selected: 0,
            selection_explicit: false,
            scroll: 0.0,
            reveal_selected: true,
            expanded,
            members_expanded,
            member_request,
            members_has_more,
            members_loading,
            members_raw_count,
            can_invite_members,
            can_import: self.on_import_doc.is_some() && !self.active_mode_readonly(),
            is_touch: self.is_touch_host(),
            calendar_now: self.local_calendar_now(cx),
            results,
            members,
            presence,
            rect: None,
        };
        menu.selected = menu.default_selection();
        menu
    }

    pub(super) fn resolve_linked_doc_replace_span(
        &mut self,
        block_id: &str,
        table_cell: Option<&(String, String)>,
        utf16_offset: usize,
        query_in_document: bool,
        trigger: Option<&(String, SelectionSnapshot, String)>,
        window: &mut Window,
    ) -> Option<(u64, u64)> {
        if let Some((row_id, col_id)) = table_cell {
            let found = self.typed_table_cell_linked_doc(block_id, row_id, col_id, utf16_offset);
            if query_in_document && found.is_none() {
                return None;
            }
            if query_in_document {
                self.discard_table_cell_menu_preedit(window);
            }
            return Some(found.map_or((utf16_offset as u64, 0), |(at, caret, _)| {
                (at as u64, (caret - at) as u64)
            }));
        }
        let strip = if query_in_document {
            let found = trigger
                .filter(|(b, _, _)| b == block_id)
                .and_then(|(b, pos, _)| self.typed_linked_doc(b, pos))
                .map(|(at, caret, _)| (at, caret - at));
            found?;
            self.discard_menu_preedit(window);
            found
        } else {
            None
        };
        let off = strip.map(|(at, _)| at).unwrap_or_else(|| {
            self.editor
                .selection
                .as_ref()
                .filter(|sel| sel.focus.block_id == block_id)
                .map_or(utf16_offset as u64, |sel| sel.focus.offset())
        });
        Some((off, strip.map_or(0, |(_, len)| len)))
    }

    pub(super) fn linked_doc_row_for_event(
        menu: &LinkedDocMenuState,
        event: &OverlayEvent,
    ) -> Option<LinkedDocRowKind> {
        let rows = menu.rows();
        match event {
            OverlayEvent::LinkedDocSelect(index) => rows.get(*index).cloned(),
            OverlayEvent::LinkedDocClick(identity) => rows
                .into_iter()
                .find(|row| menu.row_identity(row) == *identity),
            _ => None,
        }
    }

    pub(super) fn invite_mention_members(
        &mut self,
        menu: LinkedDocMenuState,
        trigger: Option<(String, SelectionSnapshot, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_block_write_blocked(&menu.block_id)
            || !self.can_invite_from(menu.table_cell.is_some())
        {
            return;
        }
        let Some(doc_id) = self.active_page_id().map(str::to_owned) else {
            return;
        };
        let request = InviteMembersRequest {
            source: cx.weak_entity(),
            doc_id,
            generation: self.page_generation(),
            revision: self.doc_revision(),
            mode: self.mode,
            menu,
            trigger,
        };
        if let Some(open) = self.on_invite_members.take() {
            open(request, window, cx);
            self.on_invite_members.get_or_insert(open);
        }
    }

    /// Consume the pending query after the host has verified workspace and surface access.
    pub fn complete_invite_members(
        &mut self,
        request: InviteMembersRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page_generation() != request.generation
            || self.active_page_id() != Some(request.doc_id.as_str())
            || self.mode != request.mode
            || !self.can_invite_from(request.menu.table_cell.is_some())
        {
            return false;
        }
        if !request.menu.query_in_document {
            return true;
        }
        self.delete_invite_query(request, window, cx).is_some()
    }

    fn delete_invite_query(
        &mut self,
        request: InviteMembersRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
        use blocksuite_playground_doc::read::BlockContent;

        let menu = request.menu;
        let block = &menu.block_id;
        if self.is_block_write_blocked(block) {
            return None;
        }
        let page = self.page()?;
        let (start, end) = if let Some((row, column)) = &menu.table_cell {
            if self.doc_revision() != request.revision || self.table_is_readonly() {
                return None;
            }
            let (start, end, live_query) =
                self.typed_table_cell_linked_doc(block, row, column, menu.utf16_offset)?;
            if live_query != menu.query {
                return None;
            }
            let snapshot = page.read_page_snapshot().ok()?;
            let BlockContent::Table(table) = &snapshot.block(block)?.content else {
                return None;
            };
            let committed: Vec<_> = table.cell(row, column)?.text.plain.encode_utf16().collect();
            let span = committed.get(start..end)?;
            let input = self.table_cell.as_ref()?.input.text.encode_utf16();
            if span.first() != Some(&u16::from(b'@'))
                || !span.iter().copied().eq(input.skip(start).take(span.len()))
            {
                return None;
            }
            (start, end)
        } else {
            let (trigger_block, position, _) = request.trigger.as_ref()?;
            if trigger_block != block {
                return None;
            }
            let (start, end, live_query) = self.typed_linked_doc(block, position)?;
            let (start, end) = (start as usize, end as usize);
            let committed: Vec<_> = page
                .read_editable_text(block)
                .ok()?
                .0
                .plain
                .encode_utf16()
                .collect();
            if live_query != menu.query
                || committed.get(start..end)?.first() != Some(&u16::from(b'@'))
            {
                return None;
            }
            (start, end)
        };
        let (offset, len) = self.resolve_linked_doc_replace_span(
            block,
            menu.table_cell.as_ref(),
            menu.utf16_offset,
            true,
            request.trigger.as_ref(),
            window,
        )?;
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut().ok()?;
        page.stop_capturing().ok()?;
        if let Some((row, column)) = &menu.table_cell {
            let commit = page
                .splice_table_cell_text(block, row, column, offset, len, "", now)
                .ok()??;
            self.did_table_cell_commit(block, commit);
            if let Some(cell) = &mut self.table_cell {
                let _ = cell.input.replace(Some(start..end), "");
            }
            self.reveal_table_cell();
            self.table_cell_update_anchors();
            self.reset_caret_blink(cx);
            window.notify_text_input_changed(&self.editor_focus);
            window.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        } else {
            let selection = DocumentSelection {
                anchor: DocPoint::new(block, offset),
                focus: DocPoint::new(block, offset + len),
            };
            let revision = self.doc_revision();
            self.replace_selection(selection, "", window, cx).ok()?;
            if revision == self.doc_revision() {
                return None;
            }
        }
        Some(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::overlays) fn insert_linked_doc_chips(
        &mut self,
        block_id: &str,
        table_cell: Option<&(String, String)>,
        offset: u64,
        delete_len: u64,
        doc_ids: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult<bool> {
        if self.is_block_write_blocked(block_id) {
            return Ok(false);
        }
        if let Some((row_id, col_id)) = table_cell {
            self.insert_table_cell_reference_chips(
                block_id, row_id, col_id, offset, delete_len, doc_ids, window, cx,
            )?;
        } else {
            self.insert_inline_reference_chips(block_id, offset, delete_len, doc_ids, window, cx)?;
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_linked_doc_member_row(
        &mut self,
        menu: &LinkedDocMenuState,
        member_idx: usize,
        offset: u64,
        delete_len: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(member) = menu.members.get(member_idx) {
            let _ = self.insert_linked_doc_mention(
                &menu.block_id,
                menu.table_cell.as_ref(),
                offset,
                delete_len,
                &member.id,
                window,
                cx,
            );
        }
    }

    pub(crate) fn insert_linked_doc_mention(
        &mut self,
        block_id: &str,
        table_cell: Option<&(String, String)>,
        offset: u64,
        delete_len: u64,
        member_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult<bool> {
        if member_id.is_empty() || self.is_block_write_blocked(block_id) {
            return Ok(false);
        }
        let committed = if let Some((row_id, col_id)) = table_cell {
            self.insert_table_cell_mention_chip(
                block_id, row_id, col_id, offset, delete_len, member_id, window, cx,
            )?
        } else {
            self.insert_inline_mention_chip(block_id, offset, delete_len, member_id, window, cx)?
        };
        if !committed {
            return Ok(false);
        }
        if self.on_mention_inserted.is_some()
            && let Some(page) = self.page()
            && let Some(anchor) =
                page.capture_mention_anchor(block_id, table_cell, offset, member_id)?
        {
            let page_instance = page.instance_id();
            let mut handler = self
                .on_mention_inserted
                .take()
                .expect("mention handler is set");
            let event = MentionInsertedEvent {
                doc_id: self.page_id.clone().unwrap_or_default(),
                title: self
                    .page_snapshot()
                    .map_or_else(String::new, |page| page.title().to_owned()),
                page_instance,
                view_revision: self.doc_rev(),
                anchor,
                block_id: block_id.to_string(),
                table_cell: table_cell.cloned(),
                utf16_offset: offset,
                member_id: member_id.to_string(),
                mode: self.mode,
            };
            handler(event, window, cx);
            if self.on_mention_inserted.is_none() {
                self.on_mention_inserted = Some(handler);
            }
        }
        Ok(true)
    }

    pub(super) fn ensure_linked_journal_doc(
        &mut self,
        date: &str,
        relative: crate::directory::JournalDay,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let summary = self
            .doc_directory_mut()
            .ensure_journal_doc(date, relative)
            .ok()?;
        let now = self.now_ms(cx) as u64;
        self.ensure_workspace_page_and_broadcast(&summary, now)
            .ok()?;
        Some(summary.id.as_str().to_string())
    }

    pub(super) fn launch_linked_doc_import(
        &mut self,
        menu: LinkedDocMenuState,
        trigger: Option<(String, SelectionSnapshot, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_block_write_blocked(&menu.block_id) {
            return;
        }
        let Some(mut handler) = self.on_import_doc.take() else {
            return;
        };
        let expected_gen = self.page_generation();
        let weak_view = cx.entity().downgrade();
        let completion: crate::ImportDocCompletion = Box::new(move |docs, window, app| {
            if docs.is_empty() {
                return;
            }
            let _ = weak_view.update(app, |view, cx| {
                view.finish_import_linked_docs(expected_gen, menu, trigger, docs, window, cx);
            });
        });
        handler(completion, window, cx);
        if self.on_import_doc.is_none() {
            self.on_import_doc = Some(handler);
        }
    }

    pub(super) fn finish_import_linked_docs(
        &mut self,
        expected_gen: u64,
        menu: LinkedDocMenuState,
        trigger: Option<(String, SelectionSnapshot, String)>,
        docs: Vec<crate::directory::EditorDocSummary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if docs.is_empty()
            || self.is_block_write_blocked(&menu.block_id)
            || self.page_generation() != expected_gen
        {
            return;
        }
        let now = self.now_ms(cx) as u64;
        for doc in &docs {
            let _ = self.ensure_workspace_page_and_broadcast(doc, now);
        }
        let Some((offset, delete_len)) = self.resolve_linked_doc_replace_span(
            &menu.block_id,
            menu.table_cell.as_ref(),
            menu.utf16_offset,
            menu.query_in_document,
            trigger.as_ref(),
            window,
        ) else {
            return;
        };
        let ids: Vec<&str> = docs.iter().map(|d| d.id.as_str()).collect();
        let _ = self.insert_linked_doc_chips(
            &menu.block_id,
            menu.table_cell.as_ref(),
            offset,
            delete_len,
            &ids,
            window,
            cx,
        );
        self.editor_focus.focus(window, cx);
    }

    pub(super) fn resolve_or_create_linked_doc(
        &mut self,
        title: &str,
        mode: crate::directory::EditorDocMode,
        intent_id: Option<&str>,
        reuse_exact_title: bool,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if reuse_exact_title {
            let req = crate::directory::DocQueryRequest::new(title, 20);
            if let Ok(page) = self.doc_directory().query_linked_docs(&req)
                && let Some(found) = page.items.iter().find(|m| m.doc.title == title)
            {
                return Some(found.doc.id.as_str().to_string());
            }
        }
        let summary = self
            .doc_directory_mut()
            .create_linked_doc(title, mode, intent_id)
            .ok()?;
        let now = self.now_ms(cx) as u64;
        self.ensure_workspace_page_and_broadcast(&summary, now)
            .ok()?;
        Some(summary.id.as_str().to_string())
    }
}
