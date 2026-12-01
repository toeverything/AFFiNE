use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    AppContext as _, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    ShapedLine, Styled, Subscription, TextAlign, TextRun, UTF16Selection, Window, canvas, div,
    fill, point, px, size,
};

use crate::DesktopPalette;

pub(super) struct FrameTitleInput {
    buffer: Utf16ImeBuffer,
    bounds: Option<Bounds<Pixels>>,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    palette: DesktopPalette,
    finish: Option<FinishFrameTitle>,
    blur: Option<Subscription>,
}

type FinishFrameTitle = Box<dyn FnOnce(Option<String>, &mut ui::App)>;

impl FrameTitleInput {
    pub(super) fn open(
        original: String,
        palette: DesktopPalette,
        window: &mut Window,
        app: &mut ui::App,
        finish: impl FnOnce(Option<String>, &mut ui::App) + 'static,
    ) -> Entity<Self> {
        let focus = app.focus_handle();
        let previous_focus = window.focused(app);
        let mut buffer = Utf16ImeBuffer::new(original, false);
        buffer.select_all();
        let input = app.new(|cx: &mut Context<Self>| {
            let blur = cx.on_focus_out(&focus, window, |input, _, _, cx| input.finish(true, cx));
            Self {
                buffer,
                bounds: None,
                focus: focus.clone(),
                previous_focus,
                palette,
                finish: Some(Box::new(finish)),
                blur: Some(blur),
            }
        });
        focus.focus(window, app);
        input
    }

    fn finish(&mut self, commit: bool, cx: &mut Context<Self>) {
        self.blur.take();
        if let Some(finish) = self.finish.take() {
            let text = commit.then(|| std::mem::take(&mut self.buffer).into_committed_text());
            finish(text, cx);
        }
    }

    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> (ShapedLine, Point<Pixels>) {
        let text = self.buffer.display_text();
        let (selection, reversed) = self.buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let byte = utf16_to_byte(&text, caret);
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let run = TextRun {
            len: text.len(),
            font,
            color: self.palette.text_primary,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), px(14.0), &[run], None);
        let overflow = (line.x_for_index(byte) + px(1.0) - bounds.size.width).max(px(0.0));
        let origin = point(bounds.origin.x - overflow, bounds.origin.y);
        (line, origin)
    }

    fn index_at(&self, cursor: Point<Pixels>, window: &Window) -> Option<usize> {
        let (line, origin) = self.line(self.bounds?, window);
        let byte = line.closest_index_for_x(cursor.x - origin.x);
        Some(utf16_len(&line.text[..byte]))
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if key == "escape" || (key == "enter" && !self.buffer.composing()) {
            self.finish(key == "enter", cx);
            if let Some(previous) = self.previous_focus.take() {
                previous.focus(window, cx);
            } else {
                window.blur(cx);
            }
        } else if self.buffer.composing() {
            cx.stop_propagation();
            return;
        } else if (mods.control || mods.platform) && key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return;
            };
            self.buffer.replace(None, &text);
        } else if (mods.control || mods.platform) && matches!(key, "a" | "c" | "x") {
            if key == "a" {
                self.buffer.select_all();
            } else if !self.buffer.selected_text().is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.buffer.selected_text().to_owned(),
                ));
                if key == "x" {
                    self.buffer.replace(None, "");
                }
            }
        } else if self
            .buffer
            .key(key, mods.shift, mods.alt || mods.control)
            .is_none()
        {
            cx.stop_propagation();
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        self.changed(window, cx);
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
}

impl ui::Render for FrameTitleInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        let palette = self.palette;
        let (selection, reversed) = self.buffer.shown_selection();
        let bounds_entity = entity.clone();
        let width = self.line(Bounds::default(), window).0.width() + px(12.0);
        div()
            .id("desktop.inspector.frame.title_input")
            .snapshot(
                "desktop.inspector.frame.title_input",
                Some("desktop.inspector"),
            )
            .snapshot_focused(self.focus.is_focused(window))
            .snapshot_text(self.buffer.display_text())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_mouse_down_out(cx.listener(|input, _, window, cx| {
                if input.focus.is_focused(window) {
                    input.finish(true, cx);
                    window.blur(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    if let Some(index) = this.index_at(event.position, window) {
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        this.changed(window, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .cursor(ui::CursorStyle::IBeam)
            .w(width)
            .min_w(px(8.0))
            .h(px(20.0))
            .bg(palette.bg_canvas)
            .relative()
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.accent)
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, window, cx| bounds_entity.read(cx).line(bounds, window),
                    move |bounds, (line, origin), window, cx| {
                        entity.update(cx, |input, _| input.bounds = Some(bounds));
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        let from = utf16_to_byte(&line.text, selection.start);
                        let to = utf16_to_byte(&line.text, selection.end);
                        if selection.is_empty() {
                            let x = line.x_for_index(if reversed { from } else { to });
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(origin.x + x, bounds.origin.y + px(4.0)),
                                    size(px(1.0), bounds.size.height - px(8.0)),
                                ),
                                palette.accent,
                            ));
                        } else {
                            for rect in line.selection_rects_for_range(from..to) {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(origin.x + rect.origin.x, bounds.origin.y),
                                        size(rect.size.width, bounds.size.height),
                                    ),
                                    palette.accent_soft,
                                ));
                            }
                        }
                        let _ = line.paint(
                            origin,
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .left(px(5.0))
                .right(px(5.0)),
            )
    }
}

impl ui::EntityInputHandler for FrameTitleInput {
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
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.mark(range, text, selection);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.line(bounds, window);
        let x = |index| origin.x + line.x_for_index(utf16_to_byte(&line.text, index));
        let left = x(range.start).clamp(bounds.left(), bounds.right());
        let right = x(range.end).clamp(left, bounds.right());
        Some(Bounds::new(
            point(left, bounds.top()),
            size((right - left).max(px(1.0)), bounds.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        cursor: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index_at(cursor, window)
    }
}
