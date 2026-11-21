use blocksuite_playground_doc::session::SelectionSnapshot;
use ui::{Context, KeyDownEvent, Window};

use crate::PlaygroundView;

use super::*;

mod actions;
pub use actions::{
    ImportDocCompletion, ImportDocHandler, MentionInsertedEvent, MentionInsertedHandler,
};

impl PlaygroundView {
    pub(super) fn handle_linked_doc_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(picker) = self.overlays.linked_doc_date_picker().cloned() {
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.dispatch_overlay(OverlayEvent::CloseLinkedDocDatePicker, window, cx);
                }
                "enter" => {
                    if picker.mode == blocksuite_editor::database::DatePickerMode::Days {
                        self.dispatch_overlay(
                            OverlayEvent::LinkedDocPickDate(picker.focused_day),
                            window,
                            cx,
                        );
                    }
                }
                "left" | "right" | "up" | "down" => {
                    let delta = match event.keystroke.key.as_str() {
                        "left" => -1,
                        "right" => 1,
                        "up" => -7,
                        _ => 7,
                    };
                    if picker.mode == blocksuite_editor::database::DatePickerMode::Days {
                        if let Some(state) = self.overlays.linked_doc_date_picker_mut() {
                            state.move_day(delta);
                            cx.notify();
                        }
                    } else {
                        let step = if matches!(event.keystroke.key.as_str(), "left" | "up") {
                            -1
                        } else {
                            1
                        };
                        self.dispatch_overlay(
                            OverlayEvent::LinkedDocDatePickerAction(
                                blocksuite_editor::overlays::LinkedDocDatePickerAction::Step(step),
                            ),
                            window,
                            cx,
                        );
                    }
                }
                _ => {}
            }
            return true;
        }
        let Some(menu) = self.overlays.linked_doc_menu() else {
            return false;
        };
        let row_count = menu.row_count().max(1);
        let selected = menu.selected;
        let ctrl_nav = event.keystroke.modifiers.control && !event.keystroke.modifiers.alt;
        match event.keystroke.key.as_str() {
            "down" => {
                let next = (selected + 1) % row_count;
                self.dispatch_overlay(OverlayEvent::LinkedDocHover(next), window, cx);
                true
            }
            "up" => {
                let next = (selected + row_count - 1) % row_count;
                self.dispatch_overlay(OverlayEvent::LinkedDocHover(next), window, cx);
                true
            }
            "n" if ctrl_nav => {
                let next = (selected + 1) % row_count;
                self.dispatch_overlay(OverlayEvent::LinkedDocHover(next), window, cx);
                true
            }
            "p" if ctrl_nav => {
                let next = (selected + row_count - 1) % row_count;
                self.dispatch_overlay(OverlayEvent::LinkedDocHover(next), window, cx);
                true
            }
            "tab" => {
                let next = if event.keystroke.modifiers.shift {
                    (selected + row_count - 1) % row_count
                } else {
                    (selected + 1) % row_count
                };
                self.dispatch_overlay(OverlayEvent::LinkedDocHover(next), window, cx);
                true
            }
            "enter" => {
                self.dispatch_overlay(OverlayEvent::LinkedDocSelect(selected), window, cx);
                true
            }
            "escape" => {
                self.dispatch_overlay(OverlayEvent::CloseLinkedDocMenu, window, cx);
                true
            }
            _ => false,
        }
    }

    /// Handles `@` linked-document overlay events. Returns `true` when consumed.
    pub(super) fn handle_linked_doc_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::OpenLinkedDocMenu { block_id, query } => {
                let now_ms = self.now_ms(cx);
                let offset = self
                    .editor
                    .selection
                    .as_ref()
                    .filter(|sel| sel.focus.block_id == *block_id)
                    .map_or(0, |sel| sel.focus.offset() as usize);
                if let Ok(results) = self.query_non_journal_docs(query, None) {
                    let menu = self.build_linked_doc_menu_state(
                        block_id.clone(),
                        None,
                        offset,
                        query.clone(),
                        false,
                        false,
                        false,
                        Presence::opening(now_ms),
                        results,
                        cx,
                    );
                    self.overlays.set_linked_doc_menu(Some(menu));
                    cx.notify();
                }
                true
            }
            OverlayEvent::SetLinkedDocQuery(query) => {
                if let Some((
                    block_id,
                    table_cell,
                    utf16_offset,
                    query_in_document,
                    prev_query,
                    prev_expanded,
                    prev_members_expanded,
                    presence,
                )) = self.overlays.linked_doc_menu().map(|menu| {
                    (
                        menu.block_id.clone(),
                        menu.table_cell.clone(),
                        menu.utf16_offset,
                        menu.query_in_document,
                        menu.query.clone(),
                        menu.expanded,
                        menu.members_expanded,
                        menu.presence,
                    )
                }) {
                    let same_query = prev_query.trim() == query.trim();
                    let expanded = prev_expanded && same_query;
                    let members_expanded = prev_members_expanded && same_query;
                    if let Ok(results) = self.query_non_journal_docs(query, None) {
                        let menu = self.build_linked_doc_menu_state(
                            block_id,
                            table_cell,
                            utf16_offset,
                            query.clone(),
                            query_in_document,
                            expanded,
                            members_expanded,
                            presence,
                            results,
                            cx,
                        );
                        self.overlays.set_linked_doc_menu(Some(menu));
                        cx.notify();
                    }
                }
                true
            }
            OverlayEvent::LinkedDocHover(idx) => {
                if let Some(menu) = self.overlays.linked_doc_menu_mut() {
                    let max_idx = menu.row_count().saturating_sub(1);
                    let next = (*idx).min(max_idx);
                    menu.selection_explicit = true;
                    if menu.selected != next {
                        menu.selected = next;
                        menu.reveal_selected = true;
                        cx.notify();
                    }
                }
                true
            }
            OverlayEvent::LinkedDocExpandMore => {
                if let Some((query, cursor)) = self
                    .overlays
                    .linked_doc_menu()
                    .map(|m| (m.query.clone(), m.results.next_cursor.clone()))
                {
                    if let Some(cursor) = cursor {
                        if let Ok(next_page) = self.query_non_journal_docs(&query, Some(cursor))
                            && let Some(menu) = self.overlays.linked_doc_menu_mut()
                        {
                            menu.results.items.extend(next_page.items);
                            menu.results.next_cursor = next_page.next_cursor;
                            menu.expanded = true;
                            menu.reveal_selected = true;
                            let max_idx = menu.row_count().saturating_sub(1);
                            menu.selected = menu.selected.min(max_idx);
                            cx.notify();
                        }
                    } else if let Some(menu) = self.overlays.linked_doc_menu_mut() {
                        menu.expanded = true;
                        menu.reveal_selected = true;
                        let max_idx = menu.row_count().saturating_sub(1);
                        menu.selected = menu.selected.min(max_idx);
                        cx.notify();
                    }
                }
                true
            }
            OverlayEvent::LinkedDocSelect(_) | OverlayEvent::LinkedDocClick(_) => {
                let Some(menu) = self.overlays.linked_doc_menu().cloned() else {
                    return true;
                };
                let Some(row_kind) = Self::linked_doc_row_for_event(&menu, event) else {
                    return true;
                };
                if matches!(row_kind, LinkedDocRowKind::More) {
                    return self.handle_linked_doc_event(
                        &OverlayEvent::LinkedDocExpandMore,
                        window,
                        cx,
                    );
                }
                if matches!(row_kind, LinkedDocRowKind::MoreMembers) {
                    if let Some(menu) = self.overlays.linked_doc_menu_mut() {
                        menu.members_expanded = true;
                        if menu.members_has_more {
                            use std::sync::atomic::{AtomicU64, Ordering};
                            static NEXT_REQUEST: AtomicU64 = AtomicU64::new(2);
                            menu.member_request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
                        }
                        menu.reveal_selected = true;
                        let max_idx = menu.row_count().saturating_sub(1);
                        menu.selected = menu.selected.min(max_idx);
                        cx.notify();
                    }
                    return true;
                }

                let now_ms = self.now_ms(cx);
                if matches!(row_kind, LinkedDocRowKind::DatePicker) {
                    self.overlays.set_linked_doc_menu(None);
                    let picker = blocksuite_editor::overlays::LinkedDocDatePickerState::open(
                        menu.block_id,
                        menu.table_cell,
                        menu.utf16_offset,
                        menu.query,
                        menu.query_in_document,
                        menu.calendar_now,
                        now_ms,
                    );
                    self.overlays.set_linked_doc_date_picker(Some(picker));
                    cx.notify();
                    return true;
                }

                let trigger = self.editor.linked_doc_trigger.take();
                if matches!(row_kind, LinkedDocRowKind::InviteMembers) {
                    self.overlays.close_linked_doc(now_ms);
                    cx.notify();
                    self.invite_mention_members(menu, trigger, window, cx);
                    return true;
                }
                if matches!(row_kind, LinkedDocRowKind::Import) {
                    self.overlays.close_linked_doc(now_ms);
                    cx.notify();
                    self.launch_linked_doc_import(menu, trigger, window, cx);
                    return true;
                }

                let Some((offset, delete_len)) = self.resolve_linked_doc_replace_span(
                    &menu.block_id,
                    menu.table_cell.as_ref(),
                    menu.utf16_offset,
                    menu.query_in_document,
                    trigger.as_ref(),
                    window,
                ) else {
                    self.overlays.close_linked_doc(now_ms);
                    cx.notify();
                    return true;
                };
                self.overlays.close_linked_doc(now_ms);

                if let LinkedDocRowKind::Member(idx) = row_kind {
                    self.commit_linked_doc_member_row(&menu, idx, offset, delete_len, window, cx);
                    return true;
                }

                let (target_doc_id, effective_intent_id) = match row_kind {
                    LinkedDocRowKind::Doc(doc_idx) => (
                        menu.results
                            .items
                            .get(doc_idx)
                            .map(|m| m.doc.id.as_str().to_string()),
                        None,
                    ),
                    LinkedDocRowKind::Journal(journal) => (
                        self.ensure_linked_journal_doc(&journal.date_title, journal.relative, cx),
                        None,
                    ),
                    LinkedDocRowKind::CreatePage => {
                        let title = if menu.query.trim().is_empty() {
                            "Untitled".to_string()
                        } else {
                            menu.query.trim().to_string()
                        };
                        let intent = trigger.as_ref().map(|(_, _, intent)| intent.clone());
                        let doc_id = self.resolve_or_create_linked_doc(
                            &title,
                            crate::directory::EditorDocMode::Page,
                            intent.as_deref(),
                            false,
                            cx,
                        );
                        (doc_id, intent)
                    }
                    LinkedDocRowKind::CreateEdgeless => {
                        let title = if menu.query.trim().is_empty() {
                            "Untitled".to_string()
                        } else {
                            menu.query.trim().to_string()
                        };
                        let intent = trigger
                            .as_ref()
                            .map(|(_, _, intent)| format!("{intent}-edgeless"));
                        let doc_id = self.resolve_or_create_linked_doc(
                            &title,
                            crate::directory::EditorDocMode::Edgeless,
                            intent.as_deref(),
                            false,
                            cx,
                        );
                        (doc_id, intent)
                    }
                    LinkedDocRowKind::More
                    | LinkedDocRowKind::Member(_)
                    | LinkedDocRowKind::InviteMembers
                    | LinkedDocRowKind::MoreMembers
                    | LinkedDocRowKind::DatePicker
                    | LinkedDocRowKind::Import => (None, None),
                };

                if let Some(doc_id) = target_doc_id {
                    let should_insert_chip = effective_intent_id
                        .as_deref()
                        .is_none_or(|intent| !self.doc_directory().is_create_intent_linked(intent));
                    if should_insert_chip
                        && self
                            .insert_linked_doc_chips(
                                &menu.block_id,
                                menu.table_cell.as_ref(),
                                offset,
                                delete_len,
                                &[doc_id.as_str()],
                                window,
                                cx,
                            )
                            .is_ok()
                        && let Some(intent) = effective_intent_id.as_deref()
                    {
                        self.doc_directory_mut().mark_create_intent_linked(intent);
                    }
                }
                true
            }
            OverlayEvent::LinkedDocDatePickerAction(action) => {
                if let Some(picker) = self.overlays.linked_doc_date_picker_mut() {
                    picker.apply_action(*action);
                    cx.notify();
                }
                true
            }
            OverlayEvent::LinkedDocPickDate(day_index) => {
                let Some(picker) = self.overlays.linked_doc_date_picker().cloned() else {
                    return true;
                };
                let now_ms = self.now_ms(cx);
                let trigger = self.editor.linked_doc_trigger.take();
                self.overlays.set_linked_doc_date_picker(None);
                let Some((offset, delete_len)) = self.resolve_linked_doc_replace_span(
                    &picker.block_id,
                    picker.table_cell.as_ref(),
                    picker.utf16_offset,
                    picker.query_in_document,
                    trigger.as_ref(),
                    window,
                ) else {
                    cx.notify();
                    return true;
                };
                let (y, m, d) = blocksuite_editor::block_flow::civil_from_days(*day_index);
                let iso = format!("{y:04}-{m:02}-{d:02}");
                let relative = if *day_index == picker.today_day {
                    crate::directory::JournalDay::Today
                } else if *day_index < picker.today_day {
                    crate::directory::JournalDay::Past
                } else {
                    crate::directory::JournalDay::Future
                };
                if let Some(doc_id) = self.ensure_linked_journal_doc(&iso, relative, cx) {
                    let _ = self.insert_linked_doc_chips(
                        &picker.block_id,
                        picker.table_cell.as_ref(),
                        offset,
                        delete_len,
                        &[doc_id.as_str()],
                        window,
                        cx,
                    );
                }
                let _ = now_ms;
                self.editor_focus.focus(window, cx);
                cx.notify();
                true
            }
            OverlayEvent::CloseLinkedDocDatePicker => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                if self.overlays.close_linked_doc_date_picker(now_ms) {
                    self.editor_focus.focus(window, cx);
                    cx.notify();
                }
                true
            }
            OverlayEvent::CloseLinkedDocMenu => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                if self.overlays.close_linked_doc(now_ms) {
                    cx.notify();
                }
                true
            }
            OverlayEvent::CreateLinkedDoc {
                block_id,
                title,
                mode,
                intent_id,
            } => {
                if let Some(doc_id) =
                    self.resolve_or_create_linked_doc(title, *mode, intent_id.as_deref(), false, cx)
                {
                    let now_ms = self.now_ms(cx);
                    self.editor.linked_doc_trigger = None;
                    self.overlays.close_linked_doc(now_ms);
                    let should_insert_chip = intent_id
                        .as_deref()
                        .is_none_or(|intent| !self.doc_directory().is_create_intent_linked(intent));
                    if should_insert_chip {
                        let offset = self
                            .editor
                            .selection
                            .as_ref()
                            .filter(|sel| sel.focus.block_id == *block_id)
                            .map_or(0, |sel| sel.focus.offset());
                        if self
                            .insert_inline_reference_chip(block_id, offset, 0, &doc_id, window, cx)
                            .is_ok()
                            && let Some(intent) = intent_id.as_deref()
                        {
                            self.doc_directory_mut().mark_create_intent_linked(intent);
                        }
                    } else {
                        cx.notify();
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The editor typed an `@` into paragraph or list text: open the linked-doc menu on it.
    pub(crate) fn open_typed_linked_doc_menu(
        &mut self,
        block_id: String,
        at_offset: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self.page().and_then(|page| {
            page.capture_selection_snapshot(&block_id, at_offset, &block_id, at_offset)
                .ok()
        }) else {
            return;
        };
        let now_ms = self.now_ms(cx);
        let intent_id = loop {
            let candidate = format!("at-{}", self.fresh_block_id());
            if !self.doc_directory().has_create_intent(&candidate) {
                break candidate;
            }
        };
        self.editor.linked_doc_trigger = Some((block_id.clone(), position, intent_id));
        let results = self.query_non_journal_docs("", None).unwrap_or_default();
        let menu = self.build_linked_doc_menu_state(
            block_id,
            None,
            at_offset as usize,
            String::new(),
            true,
            false,
            false,
            Presence::opening(now_ms),
            results,
            cx,
        );
        self.overlays.set_linked_doc_menu(Some(menu));
        cx.notify();
    }

    pub(super) fn typed_linked_doc(
        &self,
        block_id: &str,
        position: &SelectionSnapshot,
    ) -> Option<(u64, u64, String)> {
        let page = self.page()?;
        let resolved = page.resolve_selection_snapshot(position).ok()??;
        let at = resolved.anchor.1;
        if resolved.anchor.0 != block_id || resolved.focus.0 != block_id || resolved.focus.1 != at {
            return None;
        }
        let units: Vec<u16> = page
            .read_editable_text(block_id)
            .ok()?
            .0
            .plain
            .encode_utf16()
            .collect();
        if units.get(at as usize) != Some(&u16::from(b'@')) {
            return None;
        }
        if page
            .capture_selection_snapshot(block_id, at, block_id, at)
            .ok()?
            != *position
        {
            return None;
        }
        let (end, query) = self.typed_menu_query(block_id, at, &units)?;
        if query.contains('\n') || query.starts_with(char::is_whitespace) {
            return None;
        }
        Some((at, end, query))
    }

    /// Keeps an open typed `@` date picker synchronized with the document text.
    pub(crate) fn sync_linked_doc_date_picker_trigger(&mut self, cx: &Context<Self>) {
        let Some((block_id, table_cell, utf16_offset)) = self
            .overlays
            .linked_doc_date_picker()
            .filter(|picker| picker.query_in_document)
            .map(|picker| {
                (
                    picker.block_id.clone(),
                    picker.table_cell.clone(),
                    picker.utf16_offset,
                )
            })
        else {
            return;
        };
        let resolved_at = match table_cell {
            Some((row_id, col_id)) => self
                .typed_table_cell_linked_doc(&block_id, &row_id, &col_id, utf16_offset)
                .map(|(at, _, _)| at),
            None => self
                .editor
                .linked_doc_trigger
                .as_ref()
                .filter(|(b, _, _)| *b == block_id)
                .and_then(|(b, pos, _)| self.typed_linked_doc(b, pos))
                .map(|(at, _, _)| at as usize),
        };
        match resolved_at {
            Some(at) => {
                if let Some(picker) = self.overlays.linked_doc_date_picker_mut() {
                    picker.utf16_offset = at;
                }
            }
            None => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                self.overlays.close_linked_doc_date_picker(now_ms);
            }
        }
    }

    /// Keeps an open typed `@` linked-document menu synchronized with the document text.
    pub(crate) fn sync_linked_doc_trigger(&mut self, cx: &Context<Self>) {
        self.sync_linked_doc_date_picker_trigger(cx);
        if self
            .overlays
            .linked_doc_menu()
            .is_some_and(|m| m.table_cell.is_some())
        {
            self.sync_table_cell_linked_doc_trigger(cx);
            return;
        }
        let Some((menu_block, prev_query, prev_expanded, prev_m_exp, presence)) = self
            .overlays
            .linked_doc_menu()
            .filter(|m| m.query_in_document)
            .map(|m| {
                (
                    m.block_id.clone(),
                    m.query.clone(),
                    m.expanded,
                    m.members_expanded,
                    m.presence,
                )
            })
        else {
            return;
        };
        let typed = self
            .editor
            .linked_doc_trigger
            .as_ref()
            .filter(|(block_id, _, _)| *block_id == menu_block)
            .and_then(|(block_id, position, _)| self.typed_linked_doc(block_id, position));
        match typed {
            Some((at, _, query)) => {
                let same_q = prev_query.trim() == query.trim();
                if let Ok(results) = self.query_non_journal_docs(&query, None) {
                    let menu = self.build_linked_doc_menu_state(
                        menu_block,
                        None,
                        at as usize,
                        query,
                        true,
                        prev_expanded && same_q,
                        prev_m_exp && same_q,
                        presence,
                        results,
                        cx,
                    );
                    self.overlays.set_linked_doc_menu(Some(menu));
                }
            }
            None => {
                let now_ms = self.now_ms(cx);
                self.editor.linked_doc_trigger = None;
                self.overlays.close_linked_doc(now_ms);
            }
        }
    }

    /// Ensures `summary.id` exists in `self.state.workspace` (both root metadata and 4-block
    /// `0.27.5` child page structure) and broadcasts newly produced updates to `self.room`.
    pub(crate) fn ensure_workspace_page_and_broadcast(
        &mut self,
        summary: &crate::directory::EditorDocSummary,
        now_ms: u64,
    ) -> Result<(), crate::directory::DirectoryError> {
        let doc_id = summary.id.as_str();
        let root_exists = if self.state.workspace.page(doc_id).is_some()
            || self.page_titles.contains_key(doc_id)
        {
            self.state
                .workspace
                .list_pages_shared()
                .map(|pages| pages.iter().any(|p| p.id == doc_id))
                .unwrap_or(false)
        } else {
            false
        };
        let root_commit = if root_exists {
            None
        } else {
            match self
                .state
                .workspace
                .create_page(doc_id, &summary.title, now_ms as i64)
            {
                Ok(commit) => commit,
                Err(err) => {
                    return Err(crate::directory::DirectoryError::Other(err.to_string()));
                }
            }
        };

        let has_root_block = self
            .state
            .workspace
            .page(doc_id)
            .and_then(|page| page.read_page_snapshot().ok())
            .is_some_and(|snap| snap.root.is_some());
        let (page_res, page_commit, clear_res) = if has_root_block {
            (Ok(()), None, Ok(()))
        } else {
            match self.state.workspace.ensure_page(doc_id) {
                Ok(page) => {
                    let page_block = format!("page-{doc_id}");
                    let surface_block = format!("surface-{doc_id}");
                    let note_block = format!("note-{doc_id}");
                    let para_block = format!("para-{doc_id}");
                    match page.structural_edit(now_ms, |page| {
                        page.add_block(
                            &page_block,
                            blocksuite_playground_doc::schema::BlockSpec::Page {
                                title: summary.title.clone(),
                            },
                            None,
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &surface_block,
                            blocksuite_playground_doc::schema::BlockSpec::Surface,
                            Some(&page_block),
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &note_block,
                            blocksuite_playground_doc::schema::BlockSpec::Note {
                                xywh: Some("[0, 0, 800, 92]".to_string()),
                            },
                            Some(&page_block),
                            None,
                            now_ms,
                        )?;
                        page.add_block(
                            &para_block,
                            blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                                paragraph_type:
                                    blocksuite_playground_doc::schema::ParagraphType::Text,
                                text: String::new(),
                            },
                            Some(&note_block),
                            None,
                            now_ms,
                        )?;
                        Ok(())
                    }) {
                        Ok(commit) => (Ok(()), commit, page.clear_undo_history()),
                        Err(err) => (Err(err), None, Ok(())),
                    }
                }
                Err(err) => (Err(err), None, Ok(())),
            }
        };

        if let Some(room) = &self.room {
            if let Some(commit) = root_commit {
                room.link
                    .send_binary(blocksuite_playground_doc::wire::RoomBinaryFrame::Doc {
                        doc_id: self.state.workspace.room().into(),
                        message: blocksuite_playground_doc::wire::DocMessage::Update(commit.update),
                    });
            }
            if let Some(commit) = page_commit {
                room.link
                    .send_binary(blocksuite_playground_doc::wire::RoomBinaryFrame::Doc {
                        doc_id: doc_id.to_string(),
                        message: blocksuite_playground_doc::wire::DocMessage::Update(commit.update),
                    });
            }
        }

        if let Err(err) = page_res {
            return Err(crate::directory::DirectoryError::Other(err.to_string()));
        }
        if let Err(err) = clear_res {
            return Err(crate::directory::DirectoryError::Other(err.to_string()));
        }

        self.doc_directory_mut()
            .mark_doc_root_registered(&summary.id);
        self.page_titles
            .insert(doc_id.to_string(), summary.title.clone());
        self.env_rev += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::{
        session::WorkspaceSession,
        wire::{DocMessage, RoomBinaryFrame, decode_binary_frame},
    };

    use crate::{
        PlaygroundOptions,
        directory::{EditorDocId, EditorDocMode, EditorDocSummary},
        room_client::{RoomCommand, RoomConfig, RoomFrame, RoomLink, RoomProtocol},
        tests::open,
        view_room::RoomRuntime,
    };

    #[test]
    fn linked_doc_creates_missing_blocks_and_broadcasts_only_new_updates() {
        let session = open(320, 480, PlaygroundOptions::default());
        session.view(|view, _| {
            let room = view.state.workspace.room().to_owned();
            let mut peer = WorkspaceSession::new(&room, 2).unwrap();
            view.state
                .workspace
                .create_page("existing", "Existing", 1)
                .unwrap();
            peer.apply_root_update_v1(&view.state.workspace.root().encode_update_v1().unwrap())
                .unwrap();

            let sent = Rc::new(RefCell::new(Vec::new()));
            let sink = sent.clone();
            let (_tx, rx) = async_channel::unbounded();
            view.room = Some(RoomRuntime {
                config: RoomConfig::new(&room, None),
                protocol: RoomProtocol::new(&room),
                error: None,
                link: RoomLink::from_parts(rx, move |cmd| {
                    if let RoomCommand::Send(RoomFrame::Binary(bytes)) = cmd {
                        sink.borrow_mut().push(decode_binary_frame(&bytes).unwrap());
                    }
                }),
            });

            for (id, title, expected) in [
                ("existing", "Existing", vec!["existing"]),
                ("new", "New", vec![room.as_str(), "new"]),
            ] {
                let summary = EditorDocSummary {
                    id: EditorDocId::new(id),
                    title: title.into(),
                    mode: EditorDocMode::Page,
                    updated_at_ms: 2,
                };
                view.ensure_workspace_page_and_broadcast(&summary, 2)
                    .unwrap();
                let updates = sent.take();
                assert_eq!(updates.len(), expected.len());
                for (frame, expected_id) in updates.into_iter().zip(expected) {
                    let RoomBinaryFrame::Doc {
                        doc_id,
                        message: DocMessage::Update(update),
                    } = frame
                    else {
                        panic!("expected a document update");
                    };
                    assert_eq!(doc_id, expected_id);
                    if doc_id == room {
                        peer.apply_root_update_v1(&update).unwrap();
                    } else {
                        peer.ensure_page(&doc_id)
                            .unwrap()
                            .apply_remote_update_v1(&update)
                            .unwrap();
                    }
                }

                view.ensure_workspace_page_and_broadcast(&summary, 3)
                    .unwrap();
                assert!(sent.borrow().is_empty());
                for workspace in [&view.state.workspace, &peer] {
                    let pages = workspace.list_pages_shared().unwrap();
                    let mut entries = pages.iter().filter(|page| page.id == id);
                    assert_eq!(entries.next().unwrap().title, title);
                    assert!(entries.next().is_none());
                    let page = workspace.page(id).unwrap().read_page_snapshot().unwrap();
                    assert_eq!(page.title(), title);
                    assert_eq!(page.block_count(), 4);
                    let root = page.root.as_ref().unwrap();
                    assert_eq!(root.id, format!("page-{id}"));
                    assert_eq!(root.children[0].id, format!("surface-{id}"));
                    assert_eq!(root.children[1].id, format!("note-{id}"));
                    assert_eq!(root.children[1].children[0].id, format!("para-{id}"));
                }
            }
        });
    }
}
