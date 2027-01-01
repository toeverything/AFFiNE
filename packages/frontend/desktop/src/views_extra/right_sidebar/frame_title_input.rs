use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    AppContext as _, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    ShapedLine, Styled, Subscription, TextAlign, TextRun, Window, canvas, div, fill, point, px,
    size,
};
use ui_kit::SingleLineImeHost;

use crate::{
    DesktopPalette,
    widgets::single_line_input::{single_line_origin_x, single_line_range_bounds},
};

pub(super) struct FrameTitleInput {
    buffer: Utf16ImeBuffer,
    bounds: Option<Bounds<Pixels>>,
    caret_affinity: ui::CaretAffinity,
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
                caret_affinity: ui::CaretAffinity::Downstream,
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
        let direction = window.layout_direction();
        let base_direction = if direction.is_rtl() {
            ui::BaseDirection::Rtl
        } else {
            ui::BaseDirection::Ltr
        };
        let empty = text.is_empty();
        let line = window.text_system().shape_line_with_direction(
            text.into(),
            px(14.0),
            &[run],
            None,
            base_direction,
        );
        let caret_x = if empty {
            px(0.0)
        } else {
            line.caret_x_for_index(byte, self.caret_affinity)
        };
        let origin_x = single_line_origin_x(bounds, line.width, caret_x, empty, direction);
        let origin = point(origin_x, bounds.origin.y);
        (line, origin)
    }

    fn index_and_affinity_at(
        &self,
        cursor: Point<Pixels>,
        window: &Window,
    ) -> Option<(usize, ui::CaretAffinity)> {
        let bounds = self.bounds?;
        let (line, origin) = self.line(bounds, window);
        let (byte, affinity) = ui::LineLayout::index_for_x(
            &line,
            cursor.x.clamp(bounds.left(), bounds.right()) - origin.x,
        );
        Some((utf16_len(&line.text[..byte]), affinity))
    }

    fn index_at(&self, cursor: Point<Pixels>, window: &Window) -> Option<usize> {
        self.index_and_affinity_at(cursor, window)
            .map(|(idx, _)| idx)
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
            self.caret_affinity = ui::CaretAffinity::Downstream;
        } else if (mods.control || mods.platform) && matches!(key, "a" | "c" | "x") {
            if key == "a" {
                self.buffer.select_all();
                self.caret_affinity = ui::CaretAffinity::Downstream;
            } else if !self.buffer.selected_text().is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.buffer.selected_text().to_owned(),
                ));
                if key == "x" {
                    self.buffer.replace(None, "");
                    self.caret_affinity = ui::CaretAffinity::Downstream;
                }
            }
        } else if self
            .buffer
            .key(key, mods.shift, mods.alt || mods.control)
            .is_some()
        {
            self.caret_affinity = ui::CaretAffinity::Downstream;
        } else {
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
        let affinity = self.caret_affinity;
        let bounds_entity = entity.clone();
        let width = self.line(Bounds::default(), window).0.width() + px(12.0);
        div()
            .id("desktop.inspector.frame.title_input")
            .snapshot(
                ui::snap_id!("desktop.inspector.frame.title_input"),
                Some(ui::snap_id!("desktop.inspector")),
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
                    if let Some((index, affinity)) =
                        this.index_and_affinity_at(event.position, window)
                    {
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        this.caret_affinity = affinity;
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
                            let caret_idx = if reversed {
                                selection.start
                            } else {
                                selection.end
                            };
                            let rect = single_line_range_bounds(
                                &line,
                                origin,
                                bounds,
                                caret_idx..caret_idx,
                                line.text.is_empty(),
                                window.layout_direction(),
                                affinity,
                            );
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(rect.origin.x, bounds.origin.y + px(4.0)),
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

impl SingleLineImeHost for FrameTitleInput {
    fn ime_buffer(&self) -> &Utf16ImeBuffer {
        &self.buffer
    }

    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Utf16ImeBuffer),
    ) {
        self.caret_affinity = ui::CaretAffinity::Downstream;
        edit(&mut self.buffer);
        self.changed(window, cx);
    }

    fn ime_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, origin) = self.line(bounds, window);
        Some(single_line_range_bounds(
            &line,
            origin,
            bounds,
            range,
            line.text.is_empty(),
            window.layout_direction(),
            self.caret_affinity,
        ))
    }

    fn ime_character_index_for_point(
        &mut self,
        cursor: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index_at(cursor, window)
    }
}

ui_kit::impl_single_line_ime!(FrameTitleInput);
