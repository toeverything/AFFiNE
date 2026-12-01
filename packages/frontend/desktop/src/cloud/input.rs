//! Single-line IME input for account dialogs.

use std::{ops::Range, rc::Rc};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, ClipboardItem, Context, ElementId, ElementInputHandler, EntityInputHandler,
    FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Pixels, Point, Render, ShapedLine, Styled, TextAlign, TextRun, UTF16Selection, Window, canvas,
    div, fill, point, px, size,
};

use super::view::MODAL_ID;
use crate::{DesktopFlexExt, DesktopPalette};

type SubmitCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type EditCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

#[derive(Clone, Copy)]
pub(crate) struct SignInInputTheme {
    pub bg: Hsla,
    pub border_idle: Hsla,
    pub border_error: Hsla,
    pub placeholder: Hsla,
}

pub(crate) struct CloudTextInput {
    id: ElementId,
    snapshot: ui::SnapshotId,
    buffer: Utf16ImeBuffer,
    secret: bool,
    password_visible: bool,
    invalid: bool,
    focus: FocusHandle,
    placeholder: &'static str,
    palette: DesktopPalette,
    sign_in_theme: Option<SignInInputTheme>,
    bounds: Option<Bounds<Pixels>>,
    disabled: bool,
    on_submit: Option<SubmitCallback>,
    on_edit: Option<EditCallback>,
}

impl CloudTextInput {
    pub(crate) fn new(
        id: ElementId,
        snapshot: ui::SnapshotId,
        text: &str,
        placeholder: &'static str,
        secret: bool,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> Self {
        Self {
            id,
            snapshot,
            secret,
            password_visible: false,
            invalid: false,
            placeholder,
            palette,
            sign_in_theme: None,
            buffer: Utf16ImeBuffer::new(text.to_owned(), false),
            focus: cx.focus_handle(),
            bounds: None,
            disabled: false,
            on_submit: None,
            on_edit: None,
        }
    }

    pub(crate) fn sync(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        on_submit: SubmitCallback,
    ) {
        self.disabled = disabled;
        self.palette = palette;
        self.on_submit = Some(on_submit);
    }

    pub(crate) fn sync_sign_in(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        placeholder: &'static str,
        invalid: bool,
        on_submit: SubmitCallback,
        on_edit: EditCallback,
    ) {
        self.sync(disabled, palette, on_submit);
        self.sign_in_theme = None;
        self.placeholder = placeholder;
        self.invalid = invalid;
        self.on_edit = Some(on_edit);
    }

    pub(super) fn sync_sign_in_themed(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        theme: SignInInputTheme,
        placeholder: &'static str,
        invalid: bool,
        on_submit: SubmitCallback,
        on_edit: EditCallback,
    ) {
        self.sync_sign_in(disabled, palette, placeholder, invalid, on_submit, on_edit);
        self.sign_in_theme = Some(theme);
    }

    pub(crate) fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn text(&self) -> &str {
        self.buffer.text()
    }

    pub(crate) fn clear(&mut self) {
        self.buffer = Utf16ImeBuffer::new(String::new(), false);
    }

    pub(super) fn submission(&self) -> Option<String> {
        (!self.disabled && !self.buffer.composing()).then(|| self.text().to_owned())
    }

    pub(super) fn password_visible(&self) -> bool {
        self.password_visible
    }

    pub(super) fn toggle_password_visibility(&mut self) {
        self.password_visible = !self.password_visible;
    }

    fn notify_edited(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.on_edit {
            // Only the email field needs to expose its draft to the dialog.
            edit(if self.secret { "" } else { self.text() }, window, cx);
        }
        self.notify_changed(window, cx);
    }

    fn notify_changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        if self.buffer.composing() {
            match key {
                "escape" => {
                    self.buffer.cancel_preedit();
                    self.notify_changed(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
                "enter" => cx.stop_propagation(),
                _ => {}
            }
            return;
        }

        match key {
            "enter" if !stroke.modifiers.modified() => {
                if let Some(submit) = self.on_submit.clone()
                    && let Some(value) = self.submission()
                {
                    submit(value, window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            "c" | "x" if command && !self.secret => {
                let selection = self.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                    }
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                self.buffer.replace(None, &text);
            }
            _ if self
                .buffer
                .key_with_word(
                    key,
                    stroke.modifiers.shift,
                    command,
                    stroke.modifiers.alt
                        || (stroke.modifiers.control && !stroke.modifiers.platform),
                )
                .is_some() => {}
            _ if command => {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        if matches!(key, "backspace" | "delete") || (command && matches!(key, "x" | "v")) {
            self.notify_edited(window, cx);
        } else {
            self.notify_changed(window, cx);
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> InputLine {
        let mut shown = self.buffer.display_text();
        if self.secret && !self.password_visible {
            shown = "•".repeat(utf16_len(&shown));
        }
        let (selection, reversed) = self.buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let empty = shown.is_empty();
        let text = if empty {
            self.placeholder.to_owned()
        } else {
            shown
        };
        let font_size = if self.sign_in_theme.is_some() {
            px(15.0)
        } else {
            px(13.0)
        };
        let placeholder_color = self
            .sign_in_theme
            .map_or(self.palette.text_secondary, |theme| theme.placeholder);
        let run = TextRun {
            len: text.len(),
            font,
            color: if empty {
                placeholder_color
            } else if self.disabled {
                self.palette.text_secondary
            } else {
                self.palette.text_primary
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), font_size, &[run], None);
        let x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let scroll = (x - (bounds.size.width - px(1.0)).max(px(0.0))).max(px(0.0));
        let origin = point(bounds.origin.x - scroll, bounds.origin.y);
        InputLine {
            line,
            origin,
            bounds,
            empty,
        }
    }
}

struct InputLine {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    empty: bool,
}

impl InputLine {
    fn index_at_x(&self, x: Pixels) -> usize {
        if self.empty {
            return 0;
        }
        let index = self.line.closest_index_for_x(x - self.origin.x);
        utf16_len(&self.line.text[..index])
    }

    fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x_at =
            |index| self.origin.x + self.line.x_for_index(utf16_to_byte(&self.line.text, index));
        let (start, end) = (x_at(range.start), x_at(range.end));
        let right = self.bounds.right();
        let left = start.min(end).clamp(
            self.bounds.origin.x,
            (right - px(1.0)).max(self.bounds.origin.x),
        );
        let width = end.max(start).max(left + px(1.0)).min(right) - left;
        Bounds::new(
            point(left, self.bounds.origin.y),
            size(width, self.bounds.size.height),
        )
    }
}

impl Render for CloudTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let focused = !self.disabled && self.focus.is_focused(window);
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let focus = self.focus.clone();
        let palette = self.palette;
        let disabled = self.disabled;
        let (height, pad_x, bg_color, border_idle, border_error) = match self.sign_in_theme {
            Some(theme) => (
                px(40.0),
                px(12.0),
                theme.bg,
                theme.border_idle,
                theme.border_error,
            ),
            None => (
                px(32.0),
                px(10.0),
                palette.bg_elevated,
                palette.border,
                palette.danger,
            ),
        };
        let caret_inset = if self.sign_in_theme.is_some() {
            px(9.0)
        } else {
            px(6.0)
        };
        let mut root = div()
            .id(self.id.clone())
            .snapshot(self.snapshot.to_owned(), Some(MODAL_ID))
            .snapshot_text(self.placeholder)
            .snapshot_focused(focused)
            .relative()
            .track_focus(&self.focus)
            .h(height)
            .px(pad_x)
            .rounded(px(8.0))
            .bg(bg_color)
            .border_1()
            .border_color(if self.invalid {
                border_error
            } else if focused {
                palette.accent
            } else {
                border_idle
            })
            .flex()
            .items_center()
            .child(
                canvas(
                    move |bounds, window, cx| layout_entity.read(cx).line(bounds, window),
                    move |bounds, layout, window, cx| {
                        entity.update(cx, |field, _| field.bounds = Some(bounds));
                        if !disabled {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                        }
                        if focused && !selection.is_empty() {
                            let bytes = utf16_to_byte(&layout.line.text, selection.start)
                                ..utf16_to_byte(&layout.line.text, selection.end);
                            for rect in layout.line.selection_rects_for_range(bytes) {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            layout.origin.x + rect.origin.x,
                                            bounds.origin.y + px(5.0),
                                        ),
                                        size(
                                            rect.size.width,
                                            (bounds.size.height - px(10.0)).max(px(1.0)),
                                        ),
                                    ),
                                    palette.accent_soft,
                                ));
                            }
                        }
                        let y = layout.origin.y
                            + (bounds.size.height - layout.line.font_size) / 2.0
                            - px(1.0);
                        let _ = layout.line.paint(
                            point(layout.origin.x, y),
                            layout.line.font_size,
                            TextAlign::Left,
                            Some(bounds.size.width),
                            window,
                            cx,
                        );
                        if let Some(marked) = marked.filter(|range| !range.is_empty()) {
                            let mark = layout.range_bounds(marked);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(mark.origin.x, bounds.bottom() - px(4.0)),
                                    size(mark.size.width, px(1.0)),
                                ),
                                palette.accent,
                            ));
                        }
                        if focused && selection.is_empty() {
                            let caret = layout.range_bounds(selection.start..selection.start);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(caret.origin.x, bounds.origin.y + caret_inset),
                                    size(
                                        px(1.5),
                                        (bounds.size.height - caret_inset * 2.0).max(px(1.0)),
                                    ),
                                ),
                                palette.accent,
                            ));
                        }
                    },
                )
                .w_full()
                .h_full(),
            );
        if disabled {
            root = root.opacity(0.6).cursor(ui::CursorStyle::Arrow);
        } else {
            root = root
                .tab_index(0)
                .cursor(ui::CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        if let Some(bounds) = this.bounds {
                            let line = this.line(bounds, window);
                            let index = line.index_at_x(event.position.x);
                            this.buffer.move_caret(index, event.modifiers.shift);
                            this.notify_changed(window, cx);
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(Self::key_down));
        }
        root
    }
}

impl EntityInputHandler for CloudTextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let len = utf16_len(self.buffer.text());
        let range = range_utf16.start.min(len)..range_utf16.end.min(len);
        *adjusted_range = Some(range.clone());
        if self.secret {
            return Some("•".repeat(range.len()));
        }
        let start = utf16_to_byte(self.buffer.text(), range.start);
        let end = utf16_to_byte(self.buffer.text(), range.end);
        Some(self.buffer.text()[start..end].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.buffer.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        self.notify_edited(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.buffer.replace(range_utf16, text);
        self.notify_edited(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        if new_text.is_empty() {
            self.buffer.replace(range_utf16, "");
        } else {
            self.buffer
                .mark(range_utf16, new_text, new_selected_range_utf16);
        }
        self.notify_edited(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.line(bounds, window).range_bounds(range_utf16))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.line(self.bounds?, window).index_at_x(point.x))
    }
}
