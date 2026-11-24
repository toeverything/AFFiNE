//! IME and UTF-16 InputConnection editing methods for [`AndroidEditorRuntime`].

use std::ops::Range;

use ui::AppContext;

use crate::ime::{
    find_index_backward_utf16, find_index_forward_utf16, is_high_surrogate, is_low_surrogate,
};

use super::{AndroidEditorRuntime, KEYCODE_DEL, KEYCODE_ENTER, KEYCODE_FORWARD_DEL};

#[derive(Clone, Copy)]
enum DeleteUnit {
    Utf16,
    CodePoint,
}

impl DeleteUnit {
    fn bounds(
        self,
        units: &[u16],
        anchors: Range<usize>,
        before: usize,
        after: usize,
    ) -> Option<Range<usize>> {
        match self {
            Self::CodePoint => Some(
                find_index_backward_utf16(units, anchors.start, before)?
                    ..find_index_forward_utf16(units, anchors.end, after)?,
            ),
            Self::Utf16 => {
                let mut start = anchors.start.saturating_sub(before);
                let mut end = anchors.end.saturating_add(after).min(units.len());
                if start < anchors.start
                    && start > 0
                    && is_low_surrogate(units[start])
                    && is_high_surrogate(units[start - 1])
                {
                    start -= 1;
                }
                if end > anchors.end
                    && end < units.len()
                    && is_high_surrogate(units[end - 1])
                    && is_low_surrogate(units[end])
                {
                    end += 1;
                }
                Some(start..end)
            }
        }
    }
}

impl AndroidEditorRuntime {
    pub(crate) fn ensure_input_handler(&mut self) {
        if self.window.state.borrow().input_handler.is_none() {
            self.window.request_frame_now();
        }
    }

    pub(crate) fn utf16_len(&mut self) -> usize {
        self.ensure_input_handler();
        self.window
            .with_input_handler(|h| {
                // Handlers that do not report a length (the shell's Search field) still answer
                // `text_for_range`, which clamps the range to their text.
                h.text_length_utf16().or_else(|| {
                    h.text_for_range(0..usize::MAX, &mut None)
                        .map(|text| text.encode_utf16().count())
                })
            })
            .flatten()
            .unwrap_or(0)
    }

    pub(crate) fn utf16_text(&mut self) -> Vec<u16> {
        self.ensure_input_handler();
        let len = self.utf16_len();
        if len == 0 {
            return Vec::new();
        }
        let mut adjusted = None;
        self.window
            .with_input_handler(|h| h.text_for_range(0..len, &mut adjusted))
            .flatten()
            .unwrap_or_default()
            .encode_utf16()
            .collect()
    }

    pub(crate) fn utf16_unit(&mut self, index: usize) -> Option<u16> {
        self.utf16_text().get(index).copied()
    }

    pub(crate) fn selection_range(&mut self) -> (usize, usize) {
        if let Some(preserved) = self.preserved_selection_during_composing_region {
            let len = self.utf16_len();
            let s = preserved.0.min(len);
            let e = preserved.1.min(len).max(s);
            return (s, e);
        }
        self.ensure_input_handler();
        self.window
            .with_input_handler(|h| h.selected_text_range(true))
            .flatten()
            .map(|sel| (sel.range.start, sel.range.end))
            .unwrap_or((0, 0))
    }

    pub(crate) fn composing_range(&mut self) -> Option<(usize, usize)> {
        self.ensure_input_handler();
        self.window
            .with_input_handler(|h| h.marked_text_range())
            .flatten()
            .map(|r| (r.start, r.end))
    }

    fn cursor_after_edit(
        start: usize,
        inserted_end: usize,
        new_cursor_pos: i32,
        max_len: usize,
    ) -> usize {
        if new_cursor_pos > 0 {
            inserted_end
                .saturating_add((new_cursor_pos - 1) as usize)
                .min(max_len)
        } else {
            let back = new_cursor_pos.unsigned_abs() as usize;
            start.saturating_sub(back).min(max_len)
        }
    }

    pub(crate) fn commit_text_utf16(&mut self, utf16: &[u16], new_cursor_pos: i32) {
        if self.shell_blocks_text_input() {
            return;
        }
        let text = String::from_utf16_lossy(utf16);
        if matches!(text.as_str(), "\n" | "\r" | "\r\n") {
            self.dispatch_key_code(KEYCODE_ENTER, false, false, false);
            return;
        }
        self.ensure_input_handler();
        self.preserved_selection_during_composing_region = None;
        let replace_start = self
            .composing_range()
            .map(|(s, _)| s)
            .unwrap_or_else(|| self.selection_range().0);
        let _ = self
            .window
            .with_input_handler(|h| h.replace_text_in_range(None, &text));
        if new_cursor_pos != 1 {
            let inserted_end = self.selection_range().1;
            let max_len = self.utf16_len();
            let pos = Self::cursor_after_edit(replace_start, inserted_end, new_cursor_pos, max_len);
            let _ = self
                .window
                .with_input_handler(|h| h.set_selected_text_range(pos..pos));
        }
        self.window.request_frame_now();
    }

    pub(crate) fn set_composing_text_utf16(&mut self, utf16: &[u16], new_cursor_pos: i32) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        self.preserved_selection_during_composing_region = None;
        let text = String::from_utf16_lossy(utf16);
        let inserted_len = utf16.len();
        let rel_cursor = if new_cursor_pos > 0 {
            inserted_len
                .saturating_add((new_cursor_pos - 1) as usize)
                .min(inserted_len)
        } else {
            0
        };
        let _ = self.window.with_input_handler(|h| {
            h.replace_and_mark_text_in_range(None, &text, Some(rel_cursor..rel_cursor))
        });
        self.window.request_frame_now();
    }

    /// H-A1: Marks `[start, end)` with the exact authoritative UTF-16 slice so subsequent
    /// `setComposingText` replaces `[start, end)` instead of duplicating text.
    pub(crate) fn set_composing_region(&mut self, start: usize, end: usize) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let prev_sel = self.selection_range();
        let len = self.utf16_len();
        let a = start.min(len);
        let b = end.min(len);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if lo == hi {
            self.preserved_selection_during_composing_region = None;
            let _ = self.window.with_input_handler(|h| h.unmark_text());
            let _ = self
                .window
                .with_input_handler(|h| h.set_selected_text_range(prev_sel.0..prev_sel.1));
            self.window.request_frame_now();
            return;
        }
        // Commit any previous composing span first so `lo..hi` addresses current document text.
        if self.composing_range().is_some() {
            let _ = self.window.with_input_handler(|h| h.unmark_text());
        }
        // Align interior UTF-16 surrogate-pair indices to full scalar boundaries so
        // `text_for_range` and `replace_and_mark_text_in_range` never split an emoji.
        let units = self.utf16_text();
        let mut lo = lo.min(units.len());
        let mut hi = hi.min(units.len());
        if lo > 0 && lo < units.len() && is_low_surrogate(units[lo]) {
            lo -= 1;
        }
        if hi > 0 && hi < units.len() && is_low_surrogate(units[hi]) {
            hi += 1;
        }
        let mut adjusted = None;
        let existing = self
            .window
            .with_input_handler(|h| h.text_for_range(lo..hi, &mut adjusted))
            .flatten()
            .unwrap_or_default();
        let effective = adjusted.unwrap_or(lo..hi);
        let sel_in_region = if prev_sel.0 >= effective.start && prev_sel.1 <= effective.end {
            self.preserved_selection_during_composing_region = None;
            Some((prev_sel.0 - effective.start)..(prev_sel.1 - effective.start))
        } else {
            self.preserved_selection_during_composing_region = Some(prev_sel);
            Some(existing.encode_utf16().count()..existing.encode_utf16().count())
        };
        let _ = self.window.with_input_handler(|h| {
            h.replace_and_mark_text_in_range(Some(effective), &existing, sel_in_region)
        });
        let _ = self.dispatcher.drain_ready();
        self.window.request_frame_now();
    }

    pub(crate) fn finish_composing_text(&mut self) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let preserved = self.preserved_selection_during_composing_region.take();
        let _ = self.window.with_input_handler(|h| h.unmark_text());
        if let Some((s, e)) = preserved {
            let _ = self
                .window
                .with_input_handler(|h| h.set_selected_text_range(s..e));
        }
        self.window.request_frame_now();
    }

    pub(crate) fn set_selection(&mut self, start: usize, end: usize) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        self.preserved_selection_during_composing_region = None;
        let len = self.utf16_len();
        let a = start.min(len);
        let b = end.min(len);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let _ = self
            .window
            .with_input_handler(|h| h.set_selected_text_range(lo..hi));
        self.window.request_frame_now();
    }

    pub(crate) fn replace_text_utf16(
        &mut self,
        start: usize,
        end: usize,
        utf16: &[u16],
        new_cursor_pos: i32,
    ) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        self.preserved_selection_during_composing_region = None;
        if self.composing_range().is_some() {
            let _ = self.window.with_input_handler(|h| h.unmark_text());
        }
        let len = self.utf16_len();
        let a = start.min(len);
        let b = end.min(len);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let text = String::from_utf16_lossy(utf16);
        let _ = self
            .window
            .with_input_handler(|h| h.replace_text_in_range(Some(lo..hi), &text));
        if new_cursor_pos != 1 {
            let inserted_end = self.selection_range().1;
            let max_len = self.utf16_len();
            let pos = Self::cursor_after_edit(lo, inserted_end, new_cursor_pos, max_len);
            let _ = self
                .window
                .with_input_handler(|h| h.set_selected_text_range(pos..pos));
        }
        self.window.request_frame_now();
    }

    pub(crate) fn delete_surrounding_text(&mut self, before: usize, after: usize) {
        self.delete_surrounding(before, after, DeleteUnit::Utf16);
    }

    pub(crate) fn delete_surrounding_text_in_code_points(
        &mut self,
        before: usize,
        after: usize,
    ) -> bool {
        self.delete_surrounding(before, after, DeleteUnit::CodePoint)
    }

    fn delete_surrounding(&mut self, before: usize, after: usize, unit: DeleteUnit) -> bool {
        if self.shell_blocks_text_input() {
            return false;
        }
        if before == 0 && after == 0 {
            return true;
        }
        let Some(focus) = self
            .window
            .state
            .borrow()
            .input_handler
            .as_ref()
            .and_then(ui::PlatformInputHandler::focus_id)
        else {
            return true;
        };
        let structural_delete = self.app.update(|cx| {
            let editor = self.root.editor(cx);
            cx.update_window(self.root.window(), |_, window, cx| {
                focus.is_focused(window).then(|| {
                    editor.is_some_and(|view| {
                        view.read(cx).has_active_structural_delete_selection(window)
                    })
                })
            })
            .ok()
            .flatten()
        });
        let Some(structural_delete) = structural_delete else {
            return true;
        };
        let key = match (before, after) {
            (1.., 0) => Some(KEYCODE_DEL),
            (0, 1..) => Some(KEYCODE_FORWARD_DEL),
            _ => None,
        };
        if structural_delete {
            if let Some(key) = key
                && self
                    .window
                    .with_input_handler(|h| h.marked_text_range().is_none())
                    == Some(true)
            {
                self.dispatch_key_code(key, false, false, false);
            }
            return true;
        }
        let Some((selection, composing, text)) = self
            .window
            .with_input_handler(|h| {
                let selection = h.selected_text_range(true)?.range;
                let composing = h.marked_text_range().map(|range| (range.start, range.end));
                let len = h.text_length_utf16().unwrap_or(usize::MAX);
                let text = h.text_for_range(0..len, &mut None)?;
                Some((selection, composing, text))
            })
            .flatten()
        else {
            return true;
        };
        let units: Vec<u16> = text.encode_utf16().collect();
        let len = units.len();
        let (sel_start, sel_end) = self.preserved_selection_during_composing_region.map_or(
            (selection.start, selection.end),
            |(start, end)| {
                let start = start.min(len);
                (start, end.min(len).max(start))
            },
        );
        // AOSP measures surrounding text from outside both the selection and the marked span.
        let (anchor_before, anchor_after) = composing.map_or((sel_start, sel_end), |(cs, ce)| {
            (sel_start.min(cs), sel_end.max(ce))
        });
        if anchor_after > len {
            return false;
        }
        let Some(bounds) = unit.bounds(&units, anchor_before..anchor_after, before, after) else {
            return false;
        };
        let del_before_start = bounds.start;
        let del_after_end = bounds.end;
        let removed_before = anchor_before - del_before_start;
        let removed_after = del_after_end - anchor_after;
        if removed_before == 0 && removed_after == 0 {
            // A one-direction request with no text to remove has reached its boundary.
            if composing.is_none()
                && sel_start == sel_end
                && let Some(key) = key
            {
                self.dispatch_key_code(key, false, false, false);
            }
            return true;
        }

        if let Some((cs, ce)) = composing {
            let comp_text = String::from_utf16_lossy(&units[cs..ce]);
            let _ = self.window.with_input_handler(|h| h.unmark_text());
            if removed_after > 0 {
                let _ = self.window.with_input_handler(|h| {
                    h.replace_text_in_range(Some(anchor_after..del_after_end), "")
                });
            }
            if removed_before > 0 {
                let _ = self.window.with_input_handler(|h| {
                    h.replace_text_in_range(Some(del_before_start..anchor_before), "")
                });
            }
            let new_cs = cs.saturating_sub(removed_before);
            let new_ce = ce.saturating_sub(removed_before);
            let new_sel_s = sel_start.saturating_sub(removed_before);
            let new_sel_e = sel_end.saturating_sub(removed_before);
            let rel = if new_sel_s >= new_cs && new_sel_e <= new_ce {
                self.preserved_selection_during_composing_region = None;
                (new_sel_s - new_cs)..(new_sel_e - new_cs)
            } else {
                self.preserved_selection_during_composing_region = Some((new_sel_s, new_sel_e));
                (new_ce - new_cs)..(new_ce - new_cs)
            };
            let _ = self.window.with_input_handler(|h| {
                h.replace_and_mark_text_in_range(Some(new_cs..new_ce), &comp_text, Some(rel))
            });
        } else {
            if removed_after > 0 {
                let _ = self.window.with_input_handler(|h| {
                    h.replace_text_in_range(Some(anchor_after..del_after_end), "")
                });
            }
            if removed_before > 0 {
                let _ = self.window.with_input_handler(|h| {
                    h.replace_text_in_range(Some(del_before_start..anchor_before), "")
                });
            }
            let new_start = sel_start.saturating_sub(removed_before);
            let new_end = sel_end.saturating_sub(removed_before);
            let _ = self
                .window
                .with_input_handler(|h| h.set_selected_text_range(new_start..new_end));
        }
        self.window.request_frame_now();
        true
    }
}
