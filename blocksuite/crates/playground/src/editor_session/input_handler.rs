use std::ops::Range;

use blocksuite_playground_doc::schema::{BlockSpec, ListType, ParagraphType};
use ui::{Bounds, EntityInputHandler, Pixels, Point, UTF16Selection};

use super::*;
use crate::overlays::LinkBar;
use crate::rich_text::TextBiIndex;

fn remap_normalized_utf16_offset(raw: &str, idx: usize) -> usize {
    let mut norm = 0usize;
    let mut prev_cr = false;
    for unit in raw.encode_utf16().take(idx) {
        if unit == b'\n' as u16 && prev_cr {
            prev_cr = false;
            continue;
        }
        prev_cr = unit == b'\r' as u16;
        norm += 1;
    }
    norm
}

impl PlaygroundView {
    #[inline]
    pub(crate) fn has_non_text_modal_open(&self) -> bool {
        self.pdf_viewer.is_open()
            || self.overlays.image_lightbox().is_some()
            || self.overlays.linked_doc_date_picker().is_some()
    }

    #[inline]
    fn selection_targets_title(&self, sel: &DocumentSelection) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|snap| snap.root.as_ref())
            .is_some_and(|root| sel.anchor.block_id == root.id || sel.focus.block_id == root.id)
    }
}

impl EntityInputHandler for PlaygroundView {
    fn paste(&mut self, item: ui::ClipboardItem, w: &mut Window, cx: &mut Context<Self>) {
        if self.has_non_text_modal_open() {
            return;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_paste(&item, w, cx);
        }
        self.touch_selection_menu_open = false;
        if self.overlays.active_text_field().is_some() {
            if let Some(text) = item.text() {
                let _ = self.link_input(w, cx, |link| link.replace(None, &text));
            }
            return;
        }
        if self.table_cell.is_some() {
            self.paste_table_cell_item(&item, w, cx);
            return;
        }
        if self.caption_editor.is_some() {
            if let Some(text) = item.text() {
                let normalized = crate::overlays::normalize_caption_paste(&text);
                let _ = self.caption_editor_edit(w, cx, |ed| ed.input.replace(None, &normalized));
            }
            return;
        }
        if self.edgeless.authoring.label_editor().is_some() {
            if let Some(text) = item.text() {
                let _ = self.edgeless_label_edit(w, cx, |ed| ed.replace(None, &text));
            }
            return;
        }
        if self.database_input.is_some() {
            if let Some(text) = item.text() {
                let _ = self.database_authoring_input_edit(w, cx, |a| a.input.replace(None, &text));
            }
            return;
        }
        if self.paste_into_focused_database_cell(&item, cx) {
            return;
        }
        if self.is_editor_write_blocked() {
            return;
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            if !self.edgeless_readonly {
                let _ = self.paste_edgeless_clipboard_item(&item, w, cx);
            }
            return;
        }
        if !self.editor.block_selection.is_empty() {
            let _ = self.paste_into_block_selection(&item, w, cx);
            return;
        }
        self.paste_body_clipboard_item(&item, w, cx);
    }
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.has_non_text_modal_open() || self.has_table_area() {
            return None;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_text_for_range(range, adjusted);
        }
        if let Some(link) = self.overlays.active_text_field() {
            let (text, covered) = link.text_for_range(range);
            *adjusted = Some(covered);
            return Some(text);
        }
        if let Some(cell) = self.table_cell.as_ref() {
            let (text, covered) = cell.input.text_for_range(range);
            *adjusted = Some(covered);
            return Some(text);
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            let (text, covered) = ed.input.text_for_range(range);
            *adjusted = Some(covered);
            return Some(text);
        }
        if let Some(ed) = self.edgeless.authoring.label_editor() {
            let (text, covered) = ed.text_for_range(range);
            *adjusted = Some(covered);
            return Some(text);
        }
        if let Some(db_in) = self.database_input.as_ref() {
            let (text, covered) = db_in.anchored.input.text_for_range(range);
            *adjusted = Some(covered);
            return Some(text);
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return None;
        }
        let text = self.display_text()?;
        let index = TextBiIndex::new(&text);
        let start = index.utf16_to_utf8_clamped(range.start as u64);
        let end = index.utf16_to_utf8_clamped(range.end as u64).max(start);
        *adjusted = Some(index.utf8_to_utf16(start) as usize..index.utf8_to_utf16(end) as usize);
        Some(text[start..end].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.input_selected_text_range()
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        if self.has_non_text_modal_open() || self.has_table_area() {
            return None;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_len();
        }
        if let Some(link) = self.overlays.active_text_field() {
            return Some(link.text().encode_utf16().count());
        }
        if let Some(cell) = self.table_cell.as_ref() {
            return Some(cell.input.display_text().encode_utf16().count());
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            return Some(ed.input.display_text().encode_utf16().count());
        }
        if let Some(ed) = self.edgeless.authoring.label_editor() {
            return Some(ed.display_text().encode_utf16().count());
        }
        if let Some(db_in) = self.database_input.as_ref() {
            return Some(db_in.anchored.input.display_text().encode_utf16().count());
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return None;
        }
        Some(self.display_text()?.encode_utf16().count())
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if self.has_non_text_modal_open()
            || self.has_table_area()
            || (self.table_cell.is_some() && self.table_is_readonly())
        {
            return;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_input(w, cx, |q| q.select(r));
        }
        if self
            .link_input(w, cx, |link| link.select(r.clone()))
            .is_some()
        {
            return;
        }
        if self
            .table_cell_input(w, cx, |cell| cell.input.select(r.clone()))
            .is_some()
        {
            return;
        }
        if self
            .caption_editor_input(w, cx, |ed| ed.input.select(r.clone()))
            .is_some()
        {
            return;
        }
        if self
            .edgeless_label_input(w, cx, |ed| ed.select(r.clone()))
            .is_some()
        {
            return;
        }
        if self.database_authoring_input_edit(w, cx, |a| {
            a.input.select(r.clone());
            None
        }) {
            return;
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return;
        }
        if let Some(focus) = self.visual_focus() {
            self.change_selection(
                DocumentSelection {
                    anchor: DocPoint::new(&focus.block_id, r.start as u64),
                    focus: DocPoint::new(&focus.block_id, r.end as u64),
                },
                w,
                cx,
            );
        }
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.input_marked_text_range()
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .table_cell
            .as_ref()
            .is_some_and(|cell| self.is_block_locked_in_subtree(&cell.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self.has_non_text_modal_open()
            || self.has_table_area()
            || (self.table_cell.is_some() && self.table_is_readonly())
        {
            return;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_input(w, cx, |q| q.unmark());
        }
        self.touch_selection_menu_open = false;
        if self.link_input(w, cx, LinkBar::unmark).is_some() {
            return;
        }
        if self
            .table_cell_edit(w, cx, |cell| cell.input.unmark())
            .is_some()
        {
            return;
        }
        if self
            .caption_editor
            .as_ref()
            .is_some_and(|c| self.is_block_write_blocked(&c.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self
            .caption_editor_edit(w, cx, |ed| ed.input.unmark())
            .is_some()
        {
            return;
        }
        if self
            .edgeless_label_edit(w, cx, crate::edgeless::EdgelessLabelEditor::unmark)
            .is_some()
        {
            return;
        }
        if self.database_authoring_input_edit(w, cx, |a| a.input.unmark()) {
            return;
        }
        if self.is_editor_write_blocked() {
            return;
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return;
        }
        if let Some(pre) = self.editor.preedit.as_ref() {
            let text = pre.text.clone();
            self.replace_text_in_range(None, &text, w, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .table_cell
            .as_ref()
            .is_some_and(|cell| self.is_block_locked_in_subtree(&cell.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self.has_non_text_modal_open()
            || self.has_table_area()
            || (self.table_cell.is_some() && self.table_is_readonly())
        {
            return;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_input(w, cx, |q| q.replace(r, text));
        }
        self.touch_selection_menu_open = false;
        if self
            .link_input(w, cx, |link| link.replace(r.clone(), text))
            .is_some()
        {
            return;
        }
        if self
            .table_cell_edit(w, cx, |cell| cell.input.replace(r.clone(), text))
            .is_some()
        {
            return;
        }
        if self
            .caption_editor
            .as_ref()
            .is_some_and(|c| self.is_block_write_blocked(&c.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self
            .caption_editor_edit(w, cx, |ed| ed.input.replace(r.clone(), text))
            .is_some()
        {
            return;
        }
        if self
            .edgeless_label_edit(w, cx, |ed| ed.replace(r.clone(), text))
            .is_some()
        {
            return;
        }
        if self.database_authoring_input_edit(w, cx, |a| a.input.replace(r.clone(), text)) {
            return;
        }
        if self.start_database_cell_edit_with_text(text, w, cx) {
            return;
        }
        if self.is_editor_write_blocked() {
            return;
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return;
        }
        if r.is_none() && self.editor.preedit.is_none() && matches!(text, "\n" | "\r" | "\r\n") {
            let enter = ui::KeyDownEvent {
                keystroke: ui::Keystroke {
                    modifiers: ui::Modifiers::default(),
                    key: "enter".to_string(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            };
            self.editor_key_down(&enter, w, cx);
            return;
        }
        if self.editor.selection.is_none()
            && !self.editor.block_selection.is_empty()
            && let Some(ret_id) = self.block_selection_return_caret.take()
        {
            self.clear_block_selection_fields();
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(ret_id, 0)));
        }
        let selection = self.replacement_selection(r);
        if self.editor.preedit.is_some() {
            self.clear_composition(w, cx);
            if text.is_empty() {
                return self.sync_typed_menus(cx);
            }
        }
        if let Some(sel) = selection
            && let Err(e) = self.replace_selection(sel, text, w, cx)
        {
            eprintln!("text replacement: {e}");
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .table_cell
            .as_ref()
            .is_some_and(|cell| self.is_block_locked_in_subtree(&cell.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self.has_non_text_modal_open()
            || self.has_table_area()
            || (self.table_cell.is_some() && self.table_is_readonly())
        {
            return;
        }
        if self.has_edgeless_link_picker() {
            return self.edgeless_link_picker_input(w, cx, |q| q.mark(r, text, selected));
        }
        self.touch_selection_menu_open = false;
        if self
            .link_input(w, cx, |link| link.mark(r.clone(), text, selected.clone()))
            .is_some()
        {
            return;
        }
        if self
            .table_cell_input(w, cx, |cell| {
                cell.input.mark(r.clone(), text, selected.clone())
            })
            .is_some()
        {
            return;
        }
        if self
            .caption_editor
            .as_ref()
            .is_some_and(|c| self.is_block_write_blocked(&c.block_id))
        {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                Some(w),
                Some(cx),
            );
            return;
        }
        if self
            .caption_editor_input(w, cx, |ed| ed.input.mark(r.clone(), text, selected.clone()))
            .is_some()
        {
            return;
        }
        if self
            .edgeless_label_input(w, cx, |ed| ed.mark(r.clone(), text, selected.clone()))
            .is_some()
        {
            // `edgeless-shape-text-editor.ts` fits the shape to the composed text. Native shows
            // that height as a preview and writes it only with the committed text.
            self.edgeless_preview_shape_auto_height(w);
            return;
        }
        if self.database_authoring_input_edit(w, cx, |a| {
            a.input.mark(r.clone(), text, selected.clone());
            None
        }) {
            return;
        }
        if self.start_database_cell_edit_with_mark(text, selected.clone(), w, cx) {
            return;
        }
        if self.is_editor_write_blocked() {
            return;
        }
        if self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.editing_spatial_block().is_none()
        {
            return;
        }
        if self.editor.selection.is_none()
            && !self.editor.block_selection.is_empty()
            && let Some(ret_id) = self.block_selection_return_caret.take()
        {
            self.clear_block_selection_fields();
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(ret_id, 0)));
        }
        if text.is_empty() {
            self.clear_composition(w, cx);
            return self.sync_typed_menus(cx);
        }
        let Some(sel) = self.replacement_selection(r) else {
            return;
        };
        let normalized;
        let (text, selected) = if self.selection_targets_title(&sel) && text.contains(['\n', '\r'])
        {
            normalized = blocksuite_playground_doc::session::normalize_single_line_text(text);
            let mapped = selected.map(|range| {
                remap_normalized_utf16_offset(text, range.start)
                    ..remap_normalized_utf16_offset(text, range.end)
            });
            (normalized.as_str(), mapped)
        } else {
            (text, selected)
        };
        let Some(page) = self.page() else { return };
        let backward = if sel.empty() {
            false
        } else if let Some(pre) = &self.editor.preedit {
            pre.backward
        } else {
            let range = self
                .page_snapshot()
                .and_then(|snapshot| sel.in_document(snapshot, &self.active_content_scope()));
            let Some((_, _, _, backward)) = range else {
                return;
            };
            backward
        };
        let Ok(replacement) = sel.snapshot(page) else {
            return;
        };
        let n = text.encode_utf16().count();
        let selected = selected.unwrap_or(n..n);
        self.editor.preedit = Some(Preedit {
            replacement,
            backward,
            text: text.into(),
            selected: selected.start.min(n)..selected.end.min(n),
        });
        self.editor.reveal = true;
        // The stored document did not change: the next layout pass marks the blocks that
        // show the old and the new preedit, and the math memo stays valid.
        let prev_rev = self.doc_rev;
        self.doc_rev += 1;
        self.advance_math_cache(prev_rev, false, false);
        self.sync_typed_menus(cx);
        self.reset_caret_blink(cx);
        w.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.selection_bounds_for_range(r, bounds, w, cx)
            .into_iter()
            .next()
    }
    fn selection_bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        w: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.input_selection_bounds_for_range(r, w)
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        w: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.input_character_index_for_point(p, w)
    }
    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> ui::TextInputConfiguration {
        self.input_text_configuration()
    }
}

pub(super) fn paragraph() -> BlockSpec {
    BlockSpec::Paragraph {
        paragraph_type: ParagraphType::Text,
        text: String::new(),
    }
}
pub(super) fn list(kind: ListType, checked: bool, order: Option<i32>) -> BlockSpec {
    BlockSpec::List {
        list_type: kind,
        text: String::new(),
        checked,
        order,
    }
}
