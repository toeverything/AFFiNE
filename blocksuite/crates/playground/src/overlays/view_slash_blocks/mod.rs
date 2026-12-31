//! Block-insertion slash commands (`Table`, `Equation`, `Database`) and word/paragraph
//! drag-selection extension.

use blocksuite_playground_doc::session::SelectionSnapshot;
use ui::{Context, Window};

use crate::{
    PlaygroundView,
    block_flow::FlowLayout,
    editor_session::{DocPoint, DocumentSelection, DragSelectionMode, word_range},
};

use super::*;

mod drag_and_insert;
#[cfg(test)]
pub(super) mod ime_menu_tests;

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

    pub(super) fn slash_context_for_block(
        &self,
        block_id: &str,
        cx: &Context<Self>,
    ) -> SlashContext {
        let calendar_now = Some(self.local_calendar_now(cx));
        let in_edgeless_canvas = self.mode == crate::PlaygroundMode::Edgeless;
        let flatten_submenus = self.is_touch_host() || self.form_factor.is_touch_form_factor();
        let host_actions = self.overlays.host_slash_actions();
        if let Some(snapshot) = self.snapshot.as_deref() {
            slash_context_for_block(
                snapshot,
                block_id,
                in_edgeless_canvas,
                flatten_submenus,
                calendar_now,
                host_actions,
                self.locale,
            )
        } else {
            SlashContext {
                in_edgeless_canvas,
                flatten_submenus,
                calendar_now,
                host_actions: host_actions.to_vec(),
                locale: self.locale,
                ..SlashContext::default()
            }
        }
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
        let context = self.slash_context_for_block(&block_id, cx);
        self.editor.slash_trigger = Some((block_id.clone(), position));
        self.overlays
            .open_typed_slash(block_id, slash_offset as usize, now_ms);
        self.overlays.set_slash_context(context);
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
