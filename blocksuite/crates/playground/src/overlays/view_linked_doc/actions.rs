use blocksuite_playground_doc::session::SelectionSnapshot;
use ui::{Context, Window};

use crate::PlaygroundView;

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
    pub block_id: String,
    pub table_cell: Option<(String, String)>,
    pub utf16_offset: u64,
    pub member_id: String,
    pub mode: crate::PlaygroundMode,
}

/// Host handler notified when an inline `@mention` chip is inserted (Slice 2 notification hook).
pub type MentionInsertedHandler = Box<dyn FnMut(MentionInsertedEvent, &mut Window, &mut ui::App)>;

impl PlaygroundView {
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
        let mut menu = LinkedDocMenuState {
            block_id,
            table_cell,
            utf16_offset,
            query,
            query_in_document,
            selected: 0,
            scroll: 0.0,
            reveal_selected: true,
            expanded,
            members_expanded,
            can_import: self.on_import_doc.is_some() && !self.page_readonly,
            is_touch: self.is_touch_host(),
            calendar_now: self.local_calendar_now(cx),
            results,
            members,
            presence,
            rect: None,
        };
        if !menu.query.trim().is_empty()
            && menu.results.items.is_empty()
            && menu.members.is_empty()
            && let Some(idx) = menu
                .rows()
                .iter()
                .position(|row| matches!(row, LinkedDocRowKind::CreatePage))
        {
            menu.selected = idx;
        }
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_linked_doc_chips(
        &mut self,
        block_id: &str,
        table_cell: Option<&(String, String)>,
        offset: u64,
        delete_len: u64,
        doc_ids: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if let Some((row_id, col_id)) = table_cell {
            self.insert_table_cell_reference_chips(
                block_id, row_id, col_id, offset, delete_len, doc_ids, window, cx,
            )
        } else {
            self.insert_inline_reference_chips(block_id, offset, delete_len, doc_ids, window, cx)
        }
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
        if member_id.is_empty() {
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
        if let Some(mut handler) = self.on_mention_inserted.take() {
            let event = MentionInsertedEvent {
                doc_id: self.page_id.clone().unwrap_or_default(),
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
        if docs.is_empty() || self.page_readonly || self.page_generation() != expected_gen {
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
