use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    Render, ShapedLine, Styled, TextAlign, TextRun, UTF16Selection, Window, canvas, div, fill,
    point, px, size,
};

use crate::DesktopPalette;

pub(super) struct NameInput {
    buffer: Utf16ImeBuffer,
    focus: FocusHandle,
    palette: DesktopPalette,
    placeholder: &'static str,
    bounds: Option<Bounds<Pixels>>,
}

impl NameInput {
    pub(super) fn new(
        text: String,
        focus: FocusHandle,
        palette: DesktopPalette,
        language: &str,
    ) -> Self {
        let mut buffer = Utf16ImeBuffer::new(text, false);
        buffer.select_all();
        Self {
            buffer,
            focus,
            palette,
            placeholder: crate::i18n::workbench(language).name_label,
            bounds: None,
        }
    }

    pub(super) fn text(&self) -> &str {
        self.buffer.text()
    }

    pub(super) fn composing(&self) -> bool {
        self.buffer.composing()
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        if self.buffer.composing() {
            match key {
                "escape" => {
                    self.buffer.cancel_preedit();
                    self.changed(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
                "enter" => cx.stop_propagation(),
                _ => {}
            }
            return;
        }

        match key {
            "c" | "x" if command => {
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
                    // Web clipboard events deliver text through the input handler.
                    return;
                };
                self.buffer.replace(None, &text);
            }
            _ if self
                .buffer
                .key(key, stroke.modifiers.shift, command)
                .is_some() => {}
            _ if command => {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        self.changed(window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> InputLine {
        let shown = self.buffer.display_text();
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
        let run = TextRun {
            len: text.len(),
            font,
            color: if empty {
                self.palette.text_muted
            } else {
                self.palette.text_primary
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), px(14.0), &[run], None);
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

impl Render for NameInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let focus = self.focus.clone();
        let palette = self.palette;
        div()
            .id("desktop.sidebar.rename")
            .snapshot("desktop.sidebar.rename", Some("desktop.sidebar.tree_menu"))
            .track_focus(&self.focus)
            .relative()
            .h(px(30.0))
            .rounded(px(4.0))
            .bg(palette.bg_canvas)
            .cursor(ui::CursorStyle::IBeam)
            .child(
                canvas(
                    move |bounds, window, cx| layout_entity.read(cx).line(bounds, window),
                    move |bounds, layout, window, cx| {
                        entity.update(cx, |field, _| field.bounds = Some(bounds));
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);

                        if !selection.is_empty() {
                            let bytes = utf16_to_byte(&layout.line.text, selection.start)
                                ..utf16_to_byte(&layout.line.text, selection.end);
                            for rect in layout.line.selection_rects_for_range(bytes) {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(layout.origin.x + rect.origin.x, bounds.origin.y),
                                        size(rect.size.width, bounds.size.height),
                                    ),
                                    palette.accent_soft,
                                ));
                            }
                        }
                        let _ = layout.line.paint(
                            layout.origin,
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if let Some(range) = marked {
                            let mark = layout.range_bounds(range);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(mark.origin.x, mark.bottom() - px(1.0)),
                                    size(mark.size.width, px(1.0)),
                                ),
                                palette.accent,
                            ));
                        }
                        if selection.is_empty() {
                            window.paint_quad(fill(layout.range_bounds(selection), palette.accent));
                        }
                    },
                )
                .absolute()
                .top(px(4.0))
                .bottom(px(4.0))
                .left(px(6.0))
                .right(px(6.0)),
            )
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if let Some(bounds) = this.bounds {
                        let index = this.line(bounds, window).index_at_x(event.position.x);
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        this.changed(window, cx);
                    }
                    window.request_virtual_keyboard();
                    cx.stop_propagation();
                }),
            )
    }
}

impl EntityInputHandler for NameInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.buffer.text_for_range(range);
        *adjusted = Some(range);
        Some(text)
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
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(range, text);
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.mark(range, text, selected);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.line(bounds, window).range_bounds(range))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        bounds
            .contains(&position)
            .then(|| self.line(bounds, window).index_at_x(position.x))
    }
}
