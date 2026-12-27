//! Touch, keyboard, `UITextInput`, and clipboard methods for [`IosEditorRuntime`].

use ui::{
    KeyDownEvent, Keystroke, Modifiers, PlatformInput, TextInputStateChange, TouchEvent, TouchId,
    TouchPhase, point, px,
};

use crate::{
    AffineUtf16Range,
    clipboard::AffineClipboardProvider,
    editor_platform::{OpenUrlObserver, TextInputObserver},
    selection::{AffinePoint, AffineRect, AffineWritingDirection},
    text_layout::{AffineSelectionRect, detect_paragraph_writing_direction},
};

use super::IosEditorRuntime;

impl IosEditorRuntime {
    #[cfg(test)]
    pub(crate) fn dispatch_touch(&mut self, touch_id: u64, phase: u8, x: f32, y: f32) {
        self.dispatch_touch_at(touch_id, phase, x, y, None);
    }

    pub(crate) fn dispatch_touch_at(
        &mut self,
        touch_id: u64,
        phase: u8,
        x: f32,
        y: f32,
        timestamp_ms: Option<u64>,
    ) {
        if phase == 0 {
            self.window.state.borrow_mut().soft_keyboard_requested = false;
        }
        let touch_phase = match phase {
            0 => TouchPhase::Started,
            1 => TouchPhase::Moved,
            2 => TouchPhase::Ended,
            _ => TouchPhase::Cancelled,
        };
        let event = TouchEvent {
            id: TouchId(touch_id),
            phase: touch_phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
            timestamp_ms,
        };
        let _ = self.window.dispatch_input(PlatformInput::Touch(event));
        if !matches!(touch_phase, TouchPhase::Started) {
            self.sync_shell_workspace();
            self.window.request_frame_now();
        }
        if matches!(touch_phase, TouchPhase::Ended) {
            self.request_keyboard_for_search_focus();
        }
    }

    pub(crate) fn dispatch_touch_moved_batch(
        &mut self,
        touch_id: u64,
        xs: &[f32],
        ys: &[f32],
        timestamps_ms: &[u64],
    ) {
        let count = xs.len().min(ys.len()).min(timestamps_ms.len());
        if count == 0 {
            return;
        }
        for i in 0..count {
            let event = TouchEvent {
                id: TouchId(touch_id),
                phase: TouchPhase::Moved,
                position: point(px(xs[i]), px(ys[i])),
                predicted_position: None,
                force: None,
                timestamp_ms: Some(timestamps_ms[i]),
            };
            let _ = self.window.dispatch_input(PlatformInput::Touch(event));
        }
        self.sync_shell_workspace();
        self.window.request_frame_now();
    }

    pub(crate) fn dispatch_key_down(
        &mut self,
        key: &str,
        key_char: Option<&str>,
        shift: bool,
        cmd: bool,
        ctrl: bool,
        alt: bool,
    ) {
        if key != "escape" && self.shell_blocks_text_input() {
            return;
        }
        let event = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    control: ctrl,
                    alt,
                    shift,
                    platform: cmd,
                    function: false,
                },
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        };
        let _ = self.window.dispatch_input(PlatformInput::KeyDown(event));
        self.window.request_frame_now();
    }

    pub(crate) fn set_text_input_observer(&self, observer: Option<TextInputObserver>) {
        self.window.set_text_input_observer(observer);
    }

    pub(crate) fn set_open_url_observer(&self, observer: Option<OpenUrlObserver>) {
        self.platform.set_open_url_observer(observer);
    }

    pub(crate) fn text_input_change_seq(&self) -> u64 {
        self.window.text_input_change_seq()
    }

    fn ensure_input_handler(&mut self) {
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
        let text = self
            .window
            .with_input_handler(|h| h.text_for_range(0..len, &mut adjusted))
            .flatten()
            .unwrap_or_default();
        text.encode_utf16().collect()
    }

    pub(crate) fn selected_range(&mut self) -> AffineUtf16Range {
        self.ensure_input_handler();
        self.window
            .with_input_handler(|h| h.selected_text_range(true))
            .flatten()
            .map(|sel| AffineUtf16Range {
                location: sel.range.start.min(u32::MAX as usize) as u32,
                length: sel.range.len().min(u32::MAX as usize) as u32,
            })
            .unwrap_or(AffineUtf16Range {
                location: 0,
                length: 0,
            })
    }

    pub(crate) fn marked_range(&mut self) -> AffineUtf16Range {
        self.ensure_input_handler();
        self.window
            .with_input_handler(|h| h.marked_text_range())
            .flatten()
            .map(|r| AffineUtf16Range {
                location: r.start.min(u32::MAX as usize) as u32,
                length: r.len().min(u32::MAX as usize) as u32,
            })
            .unwrap_or(AffineUtf16Range {
                location: u32::MAX,
                length: 0,
            })
    }

    pub(crate) fn insert_text(&mut self, utf16: &[u16]) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let text = String::from_utf16_lossy(utf16);
        if text == "\n" || text == "\r" {
            self.dispatch_key_down("enter", None, false, false, false, false);
            return;
        }
        let _ = self
            .window
            .with_input_handler(|h| h.replace_text_in_range(None, &text));
        self.window.request_frame_now();
    }

    pub(crate) fn delete_backward(&mut self) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        // Dispatch through editor key handler so block-start Backspace merges with previous block
        // and non-collapsed selections delete across blocks cleanly.
        self.dispatch_key_down("backspace", None, false, false, false, false);
    }

    pub(crate) fn delete_range(&mut self, range: AffineUtf16Range) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        if range.length == 0 {
            return;
        }
        let start = range.location as usize;
        let end = start.saturating_add(range.length as usize);
        let _ = self
            .window
            .with_input_handler(|h| h.replace_text_in_range(Some(start..end), ""));
        self.window.request_frame_now();
    }

    pub(crate) fn replace_range(&mut self, range: AffineUtf16Range, utf16: &[u16]) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let text = String::from_utf16_lossy(utf16);
        let start = range.location as usize;
        let end = start.saturating_add(range.length as usize);
        let _ = self
            .window
            .with_input_handler(|h| h.replace_text_in_range(Some(start..end), &text));
        self.window.request_frame_now();
    }

    pub(crate) fn set_selected_range(&mut self, range: AffineUtf16Range) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        self.restore_software_keyboard();
        let start = range.location as usize;
        let end = start.saturating_add(range.length as usize);
        let _ = self
            .window
            .with_input_handler(|h| h.set_selected_text_range(start..end));
        self.window.request_frame_now();
    }

    pub(crate) fn set_marked_text(&mut self, utf16: &[u16], selected_in_marked: AffineUtf16Range) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let text = String::from_utf16_lossy(utf16);
        let sel_start = selected_in_marked.location as usize;
        let sel_end = sel_start.saturating_add(selected_in_marked.length as usize);
        let _ = self.window.with_input_handler(|h| {
            h.replace_and_mark_text_in_range(None, &text, Some(sel_start..sel_end))
        });
        self.window.request_frame_now();
    }

    pub(crate) fn unmark_text(&mut self) {
        if self.shell_blocks_text_input() {
            return;
        }
        self.ensure_input_handler();
        let _ = self.window.with_input_handler(|h| h.unmark_text());
        self.window.request_frame_now();
    }

    pub(crate) fn writing_direction(&mut self) -> AffineWritingDirection {
        let units = self.utf16_text();
        let sel = self.selected_range();
        detect_paragraph_writing_direction(&units, sel.location as usize)
    }

    pub(crate) fn caret_rect(&mut self, utf16_offset: u32) -> Option<AffineRect> {
        self.ensure_input_handler();
        let off = utf16_offset as usize;
        let bounds = self
            .window
            .with_input_handler(|h| h.bounds_for_range(off..off))
            .flatten()?;
        Some(AffineRect {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width).max(2.0),
            height: f32::from(bounds.size.height).max(20.0),
        })
    }

    pub(crate) fn selection_rects(&mut self, range: AffineUtf16Range) -> Vec<AffineSelectionRect> {
        self.ensure_input_handler();
        let start = range.location as usize;
        let end = start.saturating_add(range.length as usize);
        let bounds_list = self
            .window
            .with_input_handler(|h| h.selection_bounds_for_range(start..end))
            .unwrap_or_default();
        let count = bounds_list.len();
        bounds_list
            .into_iter()
            .enumerate()
            .map(|(idx, b)| AffineSelectionRect {
                rect: AffineRect {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width).max(2.0),
                    height: f32::from(b.size.height).max(20.0),
                },
                contains_start: idx == 0,
                contains_end: idx + 1 == count,
            })
            .collect()
    }

    pub(crate) fn closest_offset(&mut self, pt: AffinePoint) -> Option<u32> {
        self.ensure_input_handler();
        if let Some(off) = self
            .window
            .with_input_handler(|h| h.character_index_for_point(point(px(pt.x), px(pt.y))))
            .flatten()
        {
            return Some(off.min(u32::MAX as usize) as u32);
        }
        self.doc_hit_position(pt.x, pt.y).map(|p| p.utf16_offset)
    }

    pub(crate) fn change_kind_code(change: TextInputStateChange) -> u8 {
        match change {
            TextInputStateChange::FocusGained => 1,
            TextInputStateChange::FocusLost => 2,
            TextInputStateChange::SelectionChanged => 3,
            TextInputStateChange::ContentChanged => 4,
        }
    }

    pub(crate) fn set_clipboard_provider(&self, provider: Option<AffineClipboardProvider>) {
        self.platform.clipboard.set_provider(provider);
    }

    pub(crate) fn wants_software_keyboard(&self) -> bool {
        if self.shell_search_focused() {
            return true;
        }
        self.app
            .update(|cx| {
                self.view()
                    .read_with(cx, |view, _| view.wants_software_keyboard())
            })
            .unwrap_or(false)
    }

    pub(crate) fn take_software_keyboard_request(&self) -> bool {
        std::mem::take(&mut self.window.state.borrow_mut().soft_keyboard_requested)
    }

    pub(crate) fn wants_code_input(&self) -> bool {
        self.app
            .update(|cx| {
                self.view()
                    .read_with(cx, |view, _| view.wants_code_input_mode())
            })
            .unwrap_or(false)
    }

    pub(crate) fn restore_software_keyboard(&mut self) {
        let view = self.view();
        let _ = self.app.update(|cx| {
            let _ = view.update(cx, |v, _, cx| {
                let was_wants_keyboard = v.wants_software_keyboard();
                v.restore_software_keyboard_on_focus();
                if !was_wants_keyboard && v.wants_software_keyboard() {
                    cx.notify();
                }
            });
        });
    }
}
