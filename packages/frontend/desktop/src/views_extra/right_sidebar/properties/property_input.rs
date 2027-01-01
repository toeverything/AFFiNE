use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    Bounds, ClipboardItem, Context, DispatchPhase, ElementInputHandler, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, Styled, Subscription, Window, canvas, div, px,
};
use ui_kit::SingleLineImeHost;

use crate::{DesktopFlexExt, DesktopPalette};

use super::{PropertyFocusStop, input_line::InputLine};

const LINE_HEIGHT: Pixels = px(22.0);

pub(super) type Commit = std::rc::Rc<dyn Fn(String, &mut ui::App) -> bool>;

/// A custom property value field of another table, the field that the properties sidebar edits a
/// `text`, `number`, or `date` value with. It keeps its text under `key` and calls `commit` with
/// a changed text on `Enter` or when it loses the focus.
pub(crate) struct PropertyValueField {
    pub(crate) key: ui::ElementId,
    pub(crate) value: String,
    pub(crate) placeholder: &'static str,
    pub(crate) snapshot: ui::SnapshotId,
    pub(crate) palette: DesktopPalette,
    pub(crate) multiline: bool,
    pub(crate) commit: Commit,
}

impl ui::RenderOnce for PropertyValueField {
    fn render(self, window: &mut Window, app: &mut ui::App) -> impl IntoElement {
        let Self {
            key,
            value,
            placeholder,
            snapshot,
            palette,
            multiline,
            commit,
        } = self;
        let field = window.use_keyed_state(key, app, |_, cx| {
            PropertyInput::new(
                value.clone(),
                placeholder,
                snapshot.clone(),
                palette,
                Some(commit),
                multiline,
                cx,
            )
        });
        field.update(app, |field, _| {
            field.palette = palette;
            field.placeholder = placeholder;
            field.snapshot = snapshot;
            field.sync_source(&value, window);
        });
        field
    }
}

pub(super) struct PropertyInput {
    buffer: Utf16ImeBuffer,
    focus: PropertyFocusStop,
    source: String,
    placeholder: &'static str,
    snapshot: ui::SnapshotId,
    commit: Option<Commit>,
    blur: Option<Subscription>,
    palette: DesktopPalette,
    framed: bool,
    bounds: Option<Bounds<Pixels>>,
    caret_affinity: ui::CaretAffinity,
    multiline: bool,
    area: Option<TextAreaLayout>,
    dragging: bool,
}

struct TextAreaLayout {
    layout: ui::TextLayout,
    text: String,
}

impl TextAreaLayout {
    fn index_at(&self, position: Point<Pixels>) -> usize {
        let byte = self
            .layout
            .index_for_position(position)
            .unwrap_or_else(|byte| byte);
        let byte = byte.min(self.text.len());
        self.text
            .get(..byte)
            .map_or_else(|| utf16_len(&self.text), utf16_len)
    }

    fn caret(&self, index: usize) -> Option<Point<Pixels>> {
        self.layout
            .position_for_index(utf16_to_byte(&self.text, index))
    }

    fn caret_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(
            self.caret(index)?,
            ui::size(px(1.0), LINE_HEIGHT),
        ))
    }

    fn range_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let (start_utf16, end_utf16) = if range.start <= range.end {
            (range.start, range.end)
        } else {
            (range.end, range.start)
        };
        if start_utf16 == end_utf16 {
            return self.caret_bounds(start_utf16);
        }
        let start_byte = utf16_to_byte(&self.text, start_utf16);
        let end_byte = utf16_to_byte(&self.text, end_utf16);
        if start_byte == end_byte {
            return self.caret_bounds(start_utf16);
        }
        let start = self.layout.position_for_index(start_byte)?;
        let end = self.layout.position_for_index(end_byte)?;
        let line_height = self.layout.line_height();
        if (end.y - start.y).abs() <= px(0.5) {
            let left = start.x.min(end.x);
            let width = (end.x - start.x).abs().max(px(1.0));
            return Some(Bounds::new(
                ui::point(left, start.y.min(end.y)),
                ui::size(width, line_height),
            ));
        }
        let layout_bounds = self.layout.bounds();
        let line_left = layout_bounds.left();
        let line_right = layout_bounds.right();
        let left = line_left.min(start.x).min(end.x);
        let right = line_right.max(start.x).max(end.x);
        Some(Bounds::new(
            ui::point(left, start.y),
            ui::size((right - left).max(px(1.0)), end.y - start.y + line_height),
        ))
    }
}

impl PropertyInput {
    pub(super) fn new(
        text: String,
        placeholder: &'static str,
        snapshot: ui::SnapshotId,
        palette: DesktopPalette,
        commit: Option<Commit>,
        multiline: bool,
        cx: &Context<Self>,
    ) -> Self {
        let buffer = Utf16ImeBuffer::new(text.clone(), multiline);
        Self {
            buffer,
            focus: PropertyFocusStop::new(cx),
            source: text,
            placeholder,
            snapshot,
            palette,
            framed: false,
            commit,
            blur: None,
            bounds: None,
            caret_affinity: ui::CaretAffinity::Downstream,
            multiline,
            area: None,
            dragging: false,
        }
    }

    pub(super) fn sync_source(&mut self, text: &str, window: &Window) {
        if self.source != text && !self.focus.handle.is_focused(window) {
            self.source = text.to_owned();
            self.buffer = Utf16ImeBuffer::new(self.source.clone(), self.multiline);
            self.caret_affinity = ui::CaretAffinity::Downstream;
        }
    }

    pub(super) fn focus_stop(&self) -> PropertyFocusStop {
        self.focus.clone()
    }

    pub(super) fn frame_for_popover(&mut self, palette: DesktopPalette) {
        self.palette = palette;
        self.framed = true;
    }

    pub(super) fn text(&self) -> String {
        self.buffer.clone().into_committed_text()
    }

    pub(super) fn discard_draft(&mut self) {
        self.buffer = Utf16ImeBuffer::new(self.source.clone(), self.multiline);
        self.caret_affinity = ui::CaretAffinity::Downstream;
    }

    fn commit(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(commit) = &self.commit {
            let text = self.text();
            if text != self.source && commit(text.clone(), cx) {
                self.source = text;
            }
            self.discard_draft();
        }
        self.changed(window, cx);
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus.handle);
        window.notify_text_selection_changed(&self.focus.handle);
        cx.notify();
    }

    fn line_boundary(&self, end: bool) -> usize {
        let text = self.buffer.text();
        let focus = self.buffer.focus();
        let byte = utf16_to_byte(text, focus);
        let start = focus - utf16_len(text[..byte].rsplit('\n').next().unwrap_or_default());
        let end_of_line = focus + utf16_len(text[byte..].split('\n').next().unwrap_or_default());
        let logical_boundary = if end { end_of_line } else { start };
        if let Some(area) = &self.area
            && area.text == text
            && let Some(bounds) = self.bounds
            && let Some(caret) = area.caret(focus)
        {
            let x = if end {
                bounds.right() + px(1.0)
            } else {
                bounds.left()
            };
            return area
                .index_at(ui::point(x, caret.y + px(1.0)))
                .clamp(start, end_of_line);
        }
        logical_boundary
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
            "home" | "end" if self.multiline && !command && !stroke.modifiers.alt => {
                self.buffer
                    .move_caret(self.line_boundary(key == "end"), stroke.modifiers.shift);
            }
            "left" | "right"
                if self.multiline && stroke.modifiers.platform && !stroke.modifiers.control =>
            {
                self.buffer
                    .move_caret(self.line_boundary(key == "right"), stroke.modifiers.shift);
            }
            "enter" if self.multiline => {
                self.buffer.replace(None, "\n");
            }
            "escape" if self.multiline => {
                self.commit(window, cx);
                window.blur(cx);
            }
            "up" | "down" if self.multiline && !command => {
                if let Some(area) = &self.area
                    && let Some(caret) = area.caret(self.buffer.focus())
                {
                    let delta = if key == "up" {
                        -LINE_HEIGHT
                    } else {
                        LINE_HEIGHT
                    };
                    self.buffer.move_caret(
                        area.index_at(ui::point(caret.x, caret.y + delta + px(1.0))),
                        stroke.modifiers.shift,
                    );
                }
            }
            "enter" if self.commit.is_some() => self.commit(window, cx),
            "escape" if self.buffer.text() != self.source => {
                self.buffer = Utf16ImeBuffer::new(self.source.clone(), self.multiline);
            }
            "c" | "x" if command => {
                let selection = self.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                        self.caret_affinity = ui::CaretAffinity::Downstream;
                    }
                }
                self.changed(window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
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
        self.caret_affinity = ui::CaretAffinity::Downstream;
        self.changed(window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> InputLine {
        InputLine::new(
            &self.buffer,
            self.placeholder,
            bounds,
            self.palette,
            self.caret_affinity,
            window,
        )
    }

    fn index_and_affinity_at(
        &self,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        window: &Window,
    ) -> (usize, ui::CaretAffinity) {
        if let Some(area) = &self.area {
            return (area.index_at(position), ui::CaretAffinity::Downstream);
        }
        self.line(bounds, window)
            .index_and_affinity_at_x(position.x)
    }

    fn index_at(&self, bounds: Bounds<Pixels>, position: Point<Pixels>, window: &Window) -> usize {
        self.index_and_affinity_at(bounds, position, window).0
    }

    fn single_line_field(&self, focused: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let palette = self.palette;
        let focus = self.focus.effective_handle();
        canvas(
            move |bounds, window, cx| layout_entity.read(cx).line(bounds, window),
            move |bounds, layout, window, cx| {
                entity.update(cx, |field, _| field.bounds = Some(bounds));
                if focus.tab_stop {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                }

                let selection = if focused { selection.clone() } else { 0..0 };
                layout.paint(selection, marked.clone(), focused, palette, window, cx);
            },
        )
        .absolute()
        .top(px(4.0))
        .bottom(px(4.0))
        .left(px(6.0))
        .right(px(6.0))
    }

    fn multiline_field(&self, focused: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let source = self.buffer.display_text();
        let placeholder = source.is_empty();
        let mut text = if placeholder {
            self.placeholder.to_owned()
        } else {
            source.clone()
        };
        if text.ends_with('\n') {
            text.push('\u{200b}');
        }
        let (selection, _) = self.buffer.shown_selection();
        let caret = selection.start;
        let show_caret = focused && selection.is_empty();
        let bytes = |range: Range<usize>| {
            utf16_to_byte(&source, range.start)..utf16_to_byte(&source, range.end)
        };
        let selection = focused
            .then_some(selection)
            .filter(|range| !range.is_empty())
            .map(|range| {
                (
                    bytes(range),
                    ui::HighlightStyle {
                        background_color: Some(self.palette.accent_soft),
                        ..Default::default()
                    },
                )
            });
        let marked = self.buffer.marked_range().map(|range| {
            (
                bytes(range),
                ui::HighlightStyle {
                    underline: Some(ui::UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(self.palette.accent),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            )
        });
        let content = ui::StyledText::new(text).with_highlights(marked.or(selection));
        let layout = content.layout().clone();
        let entity = cx.entity();
        let focus = self.focus.effective_handle();
        let accent = self.palette.accent;
        let dragging = self.dragging;
        let on_move = cx.listener(|field, event: &MouseMoveEvent, window, cx| {
            if !field.dragging {
                return;
            }
            if event.pressed_button == Some(MouseButton::Left) {
                if let Some(bounds) = field.bounds {
                    let index = field.index_at(bounds, event.position, window);
                    field.buffer.move_caret(index, true);
                    field.changed(window, cx);
                }
            } else {
                field.dragging = false;
                cx.notify();
            }
        });
        let on_up = cx.listener(|field, _: &MouseUpEvent, _, cx| {
            field.dragging = false;
            cx.notify();
        });
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        div()
            .relative()
            .w_full()
            .px(px(6.0))
            .py(px(3.0))
            .font(font)
            .text_size(px(13.0))
            .line_height(LINE_HEIGHT)
            .text_color(if placeholder {
                self.palette.text_muted
            } else {
                self.palette.text_primary
            })
            .child(content)
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, app| {
                        if dragging {
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, app| {
                                    if phase == DispatchPhase::Capture {
                                        on_move(event, window, app);
                                    }
                                },
                            );
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase, window, app| {
                                    if phase == DispatchPhase::Capture
                                        && event.button == MouseButton::Left
                                    {
                                        on_up(event, window, app);
                                    }
                                },
                            );
                        }
                        let area = TextAreaLayout {
                            layout,
                            text: source,
                        };
                        if show_caret && let Some(caret) = area.caret_bounds(caret) {
                            window.paint_quad(ui::fill(caret, accent));
                        }
                        entity.update(app, |field, _| {
                            field.bounds = Some(bounds);
                            field.area = Some(area);
                        });
                        if focus.tab_stop {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity),
                                app,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

impl Render for PropertyInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.blur.is_none() {
            self.blur =
                Some(
                    cx.on_focus_out(&self.focus.handle, window, |field, _, window, cx| {
                        field.commit(window, cx);
                    }),
                );
        }
        let tab_stop = self.focus.enabled.get();
        let focus = self.focus.effective_handle();
        let focused = focus.is_focused(window);
        let palette = self.palette;
        let radius = px(4.0);
        let text = if self.multiline {
            self.multiline_field(focused, cx).into_any_element()
        } else {
            self.single_line_field(focused, cx).into_any_element()
        };
        let field = div()
            .id(&self.focus.handle)
            .snapshot(self.snapshot.clone(), None)
            .snapshot_focused(focused)
            .track_focus(&focus)
            .tab_stop(tab_stop)
            .border_1()
            .min_w_0()
            .w_full()
            .child(self.focus.measure())
            .relative()
            .min_h(px(30.0))
            .rounded(radius)
            .cursor(ui::CursorStyle::IBeam)
            .child(text)
            .overflow_hidden()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    this.focus.handle.focus(window, cx);
                    this.dragging = this.multiline;
                    if let Some(bounds) = this.bounds {
                        let (index, affinity) =
                            this.index_and_affinity_at(bounds, event.position, window);
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        this.caret_affinity = affinity;
                        this.changed(window, cx);
                    }
                    window.request_virtual_keyboard();
                    cx.stop_propagation();
                }),
            );
        if self.framed {
            let theme = if palette.bg_canvas.l < 0.5 {
                ui_tokens::ThemeMode::Dark
            } else {
                ui_tokens::ThemeMode::Light
            };
            let tokens = crate::theme_tokens_for(theme);
            let background = crate::theme_color(
                tokens,
                "--affine-v2-input-background",
                tokens.background_primary,
            );
            let primary = crate::theme_color(tokens, "--affine-v2-button-primary", tokens.primary);
            let border = if focused {
                primary
            } else {
                crate::theme_color(tokens, "--affine-v2-input-border-default", tokens.border)
            };
            // The outline leaves the translucent input background untouched.
            let spread = px(2.0);
            div()
                .relative()
                .children(focused.then(|| {
                    div()
                        .absolute()
                        .inset(-spread)
                        .rounded(radius + spread)
                        .border(spread)
                        .border_color(primary.opacity(0.30))
                }))
                .child(field.bg(background).border_color(border))
                .into_any_element()
        } else {
            field
                .border_color(if focused {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .hover(move |style| style.bg(palette.hover_color))
                .into_any_element()
        }
    }
}

impl SingleLineImeHost for PropertyInput {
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
        if let Some(area) = &self.area {
            return area.range_bounds(range);
        }
        Some(self.line(bounds, window).range_bounds(range))
    }

    fn ime_character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        bounds
            .contains(&position)
            .then(|| self.index_at(bounds, position, window))
    }
}

ui_kit::impl_single_line_ime!(PropertyInput);

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, Entity, HeadlessPlatform, IntoElement, ParentElement as _,
        PlatformWindow as _, Styled as _, div, px,
    };
    use ui_tokens::ThemeMode;

    use super::PropertyInput;

    struct Host {
        input: Entity<PropertyInput>,
        width: ui::Pixels,
    }

    impl ui::Render for Host {
        fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div().w(self.width).child(self.input.clone())
        }
    }

    #[test]
    fn a_field_without_its_tab_stop_takes_no_text_input() {
        for multiline in [false, true] {
            for enabled in [true, false] {
                let platform = HeadlessPlatform::new(480, 240, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let (handle, field) = app.update(|cx| {
                    crate::register_desktop_fonts(cx).expect("desktop fonts");
                    let mut field = None;
                    let handle = cx
                        .open_window(ui::WindowOptions::default(), |_, cx| {
                            let input = cx.new(|cx| {
                                PropertyInput::new(
                                    String::new(),
                                    "Empty",
                                    ui::snap_id!("probe.input"),
                                    crate::palette_for(ThemeMode::Light),
                                    None,
                                    multiline,
                                    cx,
                                )
                            });
                            field = Some(input.clone());
                            cx.new(|_| Host {
                                input,
                                width: px(320.0),
                            })
                        })
                        .expect("probe window");
                    (handle, field.expect("field"))
                });
                let mut window = platform.windows().pop().expect("headless window");
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, cx| {
                            let focus = field.read(cx).focus.clone();
                            focus.enabled.set(enabled);
                            window.focus(&focus.handle, cx);
                        })
                        .expect("focus field");
                });
                window.request_frame();
                let handler = window.take_input_handler();
                assert_eq!(
                    handler.is_some(),
                    enabled,
                    "multiline={multiline}: only a field with its tab stop takes the input method"
                );
                if let Some(mut handler) = handler {
                    handler.replace_text_in_range(None, "ab");
                    window.set_input_handler(handler);
                }
                let text = app.update(|cx| field.read(cx).text());
                let want = if enabled { "ab" } else { "" };
                assert_eq!(text, want, "multiline={multiline} enabled={enabled}");
            }
        }
    }

    #[test]
    fn multiline_ime_bounds_for_range_covers_single_line_preedit_and_wrapped_spans() {
        #[derive(Clone, Copy)]
        enum Case {
            SingleLine,
            EmojiPair,
            Preedit,
            TrailingNewline,
            SoftWrapEndBeforeStart,
            SoftWrapEqualX,
        }

        for case in [
            Case::SingleLine,
            Case::EmojiPair,
            Case::Preedit,
            Case::TrailingNewline,
            Case::SoftWrapEndBeforeStart,
            Case::SoftWrapEqualX,
        ] {
            let (initial, width) = match case {
                Case::SingleLine => ("hello world", px(320.0)),
                Case::EmojiPair => ("a😀b", px(320.0)),
                Case::Preedit => ("ab", px(320.0)),
                Case::TrailingNewline => ("abc\n", px(320.0)),
                Case::SoftWrapEndBeforeStart | Case::SoftWrapEqualX => {
                    ("mmmm mmmm mmmm mmmm", px(100.0))
                }
            };
            let platform = HeadlessPlatform::new(480, 240, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let (handle, field) = app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                let mut field = None;
                let handle = cx
                    .open_window(ui::WindowOptions::default(), |_, cx| {
                        let input = cx.new(|cx| {
                            PropertyInput::new(
                                initial.into(),
                                "Empty",
                                ui::snap_id!("probe.multiline"),
                                crate::palette_for(ThemeMode::Light),
                                None,
                                true,
                                cx,
                            )
                        });
                        field = Some(input.clone());
                        cx.new(|_| Host { input, width })
                    })
                    .expect("probe window");
                (handle, field.expect("field"))
            });
            let mut window = platform.windows().pop().expect("headless window");
            app.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        let focus = field.read(cx).focus.handle.clone();
                        window.focus(&focus, cx);
                    })
                    .expect("focus");
            });
            window.request_frame();
            platform.run_until_parked();

            let mut handler = window.take_input_handler().expect("input handler");
            if matches!(case, Case::Preedit) {
                handler.replace_and_mark_text_in_range(None, "中文", Some(2..2));
                window.set_input_handler(handler);
                window.request_frame();
                platform.run_until_parked();
                handler = window.take_input_handler().expect("input handler");
            }

            let (start_pos, end_pos, layout_bounds, range) = app.update(|cx| {
                let field = field.read(cx);
                let area = field.area.as_ref().expect("multiline area");
                let range = match case {
                    Case::SingleLine => 0..5,
                    Case::EmojiPair => 1..3,
                    Case::Preedit => 2..4,
                    Case::TrailingNewline => 0..4,
                    Case::SoftWrapEndBeforeStart => {
                        let row0_y = area.caret(0).expect("row0").y;
                        let total = super::utf16_len(&area.text);
                        let wrap = (1..total)
                            .find(|&i| area.caret(i).expect("caret").y > row0_y + px(0.5))
                            .expect("soft wrap");
                        let start = wrap - 1;
                        let end = (wrap + 1).min(total);
                        start..end
                    }
                    Case::SoftWrapEqualX => {
                        let row0_y = area.caret(0).expect("row0").y;
                        let total = super::utf16_len(&area.text);
                        let wrap = (1..total)
                            .find(|&i| area.caret(i).expect("caret").y > row0_y + px(0.5))
                            .expect("soft wrap");
                        let start = 1;
                        let end = (wrap + 1).min(total);
                        start..end
                    }
                };
                (
                    area.caret(range.start).expect("start caret"),
                    area.caret(range.end).expect("end caret"),
                    area.layout.bounds(),
                    range,
                )
            });

            let rect = handler
                .bounds_for_range(range.clone())
                .expect("bounds for range");
            window.set_input_handler(handler);

            match case {
                Case::SingleLine | Case::EmojiPair | Case::Preedit => {
                    assert!(
                        rect.size.width > px(1.0),
                        "single-line range {range:?} should span text width"
                    );
                    assert_eq!(rect.size.height, super::LINE_HEIGHT);
                    assert!((rect.left() - start_pos.x).abs() <= px(0.5));
                    assert!((rect.right() - end_pos.x).abs() <= px(0.5));
                }
                Case::TrailingNewline => {
                    assert!(end_pos.y > start_pos.y + px(0.5));
                    assert!(rect.size.height >= super::LINE_HEIGHT * 2.0 - px(0.5));
                    assert!(rect.size.width > px(1.0));
                    assert!(rect.left() <= layout_bounds.left() + px(0.5));
                    assert!(rect.right() >= layout_bounds.right() - px(0.5));
                }
                Case::SoftWrapEndBeforeStart => {
                    assert!(end_pos.y > start_pos.y + px(0.5));
                    assert!(
                        end_pos.x < start_pos.x,
                        "test precondition: end_pos.x ({:?}) < start_pos.x ({:?})",
                        end_pos.x,
                        start_pos.x
                    );
                    assert!(rect.size.height >= super::LINE_HEIGHT * 2.0 - px(0.5));
                    assert!(rect.left() <= layout_bounds.left() + px(0.5));
                    assert!(rect.right() >= layout_bounds.right() - px(0.5));
                    assert!(
                        rect.size.width > (start_pos.x - end_pos.x).abs(),
                        "wrapped envelope must not collapse to endpoints"
                    );
                }
                Case::SoftWrapEqualX => {
                    assert!(end_pos.y > start_pos.y + px(0.5));
                    assert!(
                        (end_pos.x - start_pos.x).abs() <= px(0.5),
                        "test precondition: end_pos.x ({:?}) == start_pos.x ({:?})",
                        end_pos.x,
                        start_pos.x
                    );
                    assert!(rect.size.height >= super::LINE_HEIGHT * 2.0 - px(0.5));
                    assert!(rect.left() <= layout_bounds.left() + px(0.5));
                    assert!(rect.right() >= layout_bounds.right() - px(0.5));
                    assert!(rect.size.width > px(1.0));
                }
            }
        }
    }
}
