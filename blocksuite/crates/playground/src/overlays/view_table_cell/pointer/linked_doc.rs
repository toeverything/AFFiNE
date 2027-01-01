//! `@` linked-document and mention chip triggers inside focused `affine:table` cells.

use ui::{Context, Window};

use super::{build_mention_chip_delta, build_reference_chips_delta};
use crate::{PlaygroundView, overlays::Presence};

impl PlaygroundView {
    /// Open the `@` linked-doc menu anchored inside an `affine:table` cell at `at_offset`.
    pub(crate) fn open_typed_table_cell_linked_doc_menu(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        at_offset: usize,
        cx: &mut Context<Self>,
    ) {
        if self.active_mode_readonly() {
            return;
        }
        let now_ms = self.now_ms(cx);
        let results = self.query_non_journal_docs("", None).unwrap_or_default();
        let menu = self.build_linked_doc_menu_state(
            block_id,
            Some((row_id, column_id)),
            at_offset,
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

    pub(crate) fn typed_table_cell_linked_doc(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        at_offset: usize,
    ) -> Option<(usize, usize, String)> {
        let cell = self.table_cell.as_ref()?;
        if cell.block_id != block_id || cell.row_id != row_id || cell.column_id != column_id {
            return None;
        }
        let units: Vec<u16> = cell.input.text.encode_utf16().collect();
        if units.get(at_offset) != Some(&u16::from(b'@')) {
            return None;
        }
        // A running composition replaces its range of the committed text in the query.
        let (end, query) = match cell.input.preedit.as_ref() {
            None => {
                let caret = cell.input.focus();
                if !cell.input.selection.is_empty() || caret <= at_offset {
                    return None;
                }
                (
                    caret,
                    String::from_utf16(units.get(at_offset + 1..caret)?).ok()?,
                )
            }
            Some(pre) => {
                let range = pre.replacement.clone();
                if range.start <= at_offset || range.start > range.end || range.end > units.len() {
                    return None;
                }
                let committed = String::from_utf16(units.get(at_offset + 1..range.start)?);
                (range.end, committed.ok()? + &pre.text)
            }
        };
        if query.contains('\n') || query.starts_with(char::is_whitespace) {
            return None;
        }
        Some((at_offset, end, query))
    }

    /// Drop a running composition of the focused cell that the `@` menu used as its filter,
    /// before the chosen item writes, so the composed text is never written next to the chip.
    pub(crate) fn discard_table_cell_menu_preedit(&mut self, window: &mut Window) {
        let Some(cell) = self
            .table_cell
            .as_mut()
            .filter(|cell| cell.input.composing())
        else {
            return;
        };
        cell.input.cancel_preedit();
        cell.clear_preedit_anchors();
        if let Some(dirty) = &mut self.dirty_text {
            dirty.insert(cell.block_id.clone());
        }
        self.doc_rev += 1;
        window.notify_text_input_changed(&self.editor_focus);
    }

    /// Synchronize an open table-cell `@` linked-doc menu with the focused cell's text and caret.
    pub(crate) fn sync_table_cell_linked_doc_trigger(&mut self, cx: &Context<Self>) {
        self.sync_linked_doc_date_picker_trigger(cx);
        let Some((block_id, row_id, col_id, at_offset, prev_query, prev_exp, prev_m_exp, presence)) =
            self.overlays
                .linked_doc_menu()
                .filter(|m| m.query_in_document)
                .and_then(|m| {
                    let (r, c) = m.table_cell.as_ref()?;
                    Some((
                        m.block_id.clone(),
                        r.clone(),
                        c.clone(),
                        m.utf16_offset,
                        m.query.clone(),
                        m.expanded,
                        m.members_expanded,
                        m.presence,
                    ))
                })
        else {
            return;
        };
        match self.typed_table_cell_linked_doc(&block_id, &row_id, &col_id, at_offset) {
            Some((at, _, query)) => {
                let same_q = prev_query.trim() == query.trim();
                if let Ok(results) = self.query_non_journal_docs(&query, None) {
                    let menu = self.build_linked_doc_menu_state(
                        block_id,
                        Some((row_id, col_id)),
                        at,
                        query,
                        true,
                        prev_exp && same_q,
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
                self.overlays.close_linked_doc(now_ms);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_table_cell_reference_chips(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        offset: u64,
        delete_len: u64,
        doc_ids: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        if doc_ids.is_empty() {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let (delta, inserted_u16) = build_reference_chips_delta(offset, delete_len, doc_ids);
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.apply_table_cell_text_delta(block_id, row_id, column_id, &delta, now)?;
        if let Some(commit) = commit {
            self.did_table_cell_commit(block_id, commit);
        }
        if let Some(cell) = self.table_cell.as_mut()
            && cell.block_id == block_id
            && cell.row_id == row_id
            && cell.column_id == column_id
        {
            let start = offset as usize;
            let end = (start + delete_len as usize)
                .min(blocksuite_editor::inline_input::utf16_len(&cell.input.text));
            let placeholder = " ".repeat(inserted_u16 as usize);
            let _ = cell.input.replace(Some(start..end), &placeholder);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_table_cell_mention_chip(
        &mut self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
        offset: u64,
        delete_len: u64,
        member_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult<bool> {
        if member_id.is_empty() {
            return Ok(false);
        }
        let now = self.now_ms(cx) as u64;
        let (delta, inserted_u16) = build_mention_chip_delta(offset, delete_len, member_id);
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let Some(commit) =
            page.apply_table_cell_text_delta(block_id, row_id, column_id, &delta, now)?
        else {
            return Ok(false);
        };
        self.did_table_cell_commit(block_id, commit);
        if let Some(cell) = self.table_cell.as_mut()
            && cell.block_id == block_id
            && cell.row_id == row_id
            && cell.column_id == column_id
        {
            let start = offset as usize;
            let end = (start + delete_len as usize)
                .min(blocksuite_editor::inline_input::utf16_len(&cell.input.text));
            let placeholder = " ".repeat(inserted_u16 as usize);
            let _ = cell.input.replace(Some(start..end), &placeholder);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Ok(true)
    }
}
