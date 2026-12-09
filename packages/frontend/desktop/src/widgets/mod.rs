pub(crate) mod menu_item;
pub(crate) mod single_line_input;

macro_rules! single_line_ime {
    ($host:ty) => {
        impl ui::EntityInputHandler for $host {
            fn text_for_range(
                &mut self,
                range: std::ops::Range<usize>,
                adjusted: &mut Option<std::ops::Range<usize>>,
                _: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> Option<String> {
                Some(self.input().ime_text(range, adjusted))
            }

            fn selected_text_range(
                &mut self,
                _: bool,
                _: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> Option<ui::UTF16Selection> {
                Some(self.input().ime_selection())
            }

            fn marked_text_range(
                &self,
                _: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> Option<std::ops::Range<usize>> {
                self.input().buffer.marked_range()
            }

            fn unmark_text(&mut self, window: &mut ui::Window, cx: &mut ui::Context<Self>) {
                self.ime_edit(window, cx, |input| {
                    input.buffer.unmark();
                });
            }

            fn replace_text_in_range(
                &mut self,
                range: Option<std::ops::Range<usize>>,
                text: &str,
                window: &mut ui::Window,
                cx: &mut ui::Context<Self>,
            ) {
                self.ime_edit(window, cx, |input| {
                    input.buffer.replace(range, text);
                });
            }

            fn replace_and_mark_text_in_range(
                &mut self,
                range: Option<std::ops::Range<usize>>,
                text: &str,
                selected: Option<std::ops::Range<usize>>,
                window: &mut ui::Window,
                cx: &mut ui::Context<Self>,
            ) {
                self.ime_edit(window, cx, |input| {
                    if Self::REPLACE_EMPTY_PREEDIT && text.is_empty() {
                        input.buffer.replace(range, text);
                    } else {
                        input.buffer.mark(range, text, selected);
                    }
                });
            }

            fn bounds_for_range(
                &mut self,
                range: std::ops::Range<usize>,
                bounds: ui::Bounds<ui::Pixels>,
                window: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> Option<ui::Bounds<ui::Pixels>> {
                self.ime_active().then(|| {
                    self.input()
                        .shape(self.line_style(), bounds, window)
                        .range_bounds(range)
                })
            }

            fn character_index_for_point(
                &mut self,
                point: ui::Point<ui::Pixels>,
                window: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> Option<usize> {
                self.ime_active().then_some(())?;
                self.input().ime_index(point, self.line_style(), window)
            }
        }
    };
}
pub(crate) use single_line_ime;

use blocksuite_editor::inline_input::utf16_to_byte;
use ui::{
    App, Bounds, Div, ElementInputHandler, Entity, Hsla, InteractiveElement, IntoElement,
    MouseButton, Pixels, RenderOnce, Styled, TextAlign, Window, canvas, fill, point, px, size,
};

use crate::DesktopPalette;

use self::single_line_input::{
    EditKeyOutcome, InputLine, LineStyle, SingleLineHost, SingleLineInput, consume_key,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClickPreedit {
    Commit,
    Discard,
}

#[derive(Clone, Copy)]
pub(crate) struct LinePaint {
    pub selection: Hsla,
    pub caret: Hsla,
    pub mark: Hsla,
    pub caret_inset: Pixels,
    pub caret_width: Pixels,
    pub selection_inset: Pixels,
    pub mark_inset: Pixels,
    pub centered: bool,
    pub solid_selection: bool,
}

impl From<DesktopPalette> for LinePaint {
    fn from(palette: DesktopPalette) -> Self {
        Self {
            selection: palette.accent_soft,
            caret: palette.accent,
            mark: palette.accent,
            caret_inset: px(0.0),
            caret_width: px(1.0),
            selection_inset: px(0.0),
            mark_inset: px(1.0),
            centered: false,
            solid_selection: false,
        }
    }
}

impl InputLine {
    fn paint(self, paint: LinePaint, select: bool, caret: bool, window: &mut Window, cx: &mut App) {
        let bounds = self.bounds;
        let inset = |rect: Bounds<Pixels>, amount: Pixels| {
            Bounds::new(
                point(rect.left(), bounds.top() + amount),
                size(
                    rect.size.width,
                    (bounds.size.height - amount * 2.0).max(px(1.0)),
                ),
            )
        };
        if select && !self.selection.is_empty() {
            if paint.solid_selection {
                window.paint_quad(fill(
                    self.range_bounds(self.selection.clone()),
                    paint.selection,
                ));
            } else {
                let bytes = utf16_to_byte(&self.line.text, self.selection.start)
                    ..utf16_to_byte(&self.line.text, self.selection.end);
                for rect in self.line.selection_rects_for_range(bytes) {
                    let rect = Bounds::new(
                        point(self.origin.x + rect.origin.x, bounds.top()),
                        rect.size,
                    );
                    window.paint_quad(fill(inset(rect, paint.selection_inset), paint.selection));
                }
            }
        }
        let (y, height, width) = if paint.centered {
            (
                self.origin.y + (bounds.size.height - self.line.font_size) / 2.0 - px(1.0),
                self.line.font_size,
                Some(bounds.size.width),
            )
        } else {
            (self.origin.y, bounds.size.height, None)
        };
        let _ = self.line.paint(
            point(self.origin.x, y),
            height,
            TextAlign::Left,
            width,
            window,
            cx,
        );
        if let Some(range) = &self.marked {
            let mark = self.range_bounds(range.clone());
            window.paint_quad(fill(
                Bounds::new(
                    point(mark.left(), mark.bottom() - paint.mark_inset),
                    size(mark.size.width, px(1.0)),
                ),
                paint.mark,
            ));
        }
        if caret && self.selection.is_empty() {
            let mut rect = self.range_bounds(self.selection.clone());
            rect.size.width = paint.caret_width;
            window.paint_quad(fill(inset(rect, paint.caret_inset), paint.caret));
        }
    }
}

pub(crate) fn input_canvas<T: SingleLineHost>(
    entity: Entity<T>,
    focus: ui::FocusHandle,
    style: LineStyle,
    paint: LinePaint,
    select_when_blurred: bool,
    caret_when_blurred: bool,
) -> ui::Canvas<InputLine> {
    let read = entity.clone();
    canvas(
        move |bounds, window, cx| read.read(cx).input().shape(style, bounds, window),
        move |bounds, line, window, cx| {
            let active = entity.update(cx, |host, _| {
                host.set_input_bounds(bounds);
                host.ime_active()
            });
            let focused = active && focus.is_focused(window);
            if active {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
            }
            line.paint(
                paint,
                focused || select_when_blurred,
                focused || caret_when_blurred,
                window,
                cx,
            );
        },
    )
}

struct PresentedInput<T> {
    field: ui::Stateful<Div>,
    focus: ui::FocusHandle,
    entity: Entity<T>,
    get: fn(&mut T) -> &mut SingleLineInput,
}

impl<T: SingleLineHost> RenderOnce for PresentedInput<T> {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            field,
            focus,
            entity,
            get,
        } = self;
        let keys = entity.clone();
        let key_focus = focus.clone();
        field
            .track_focus(&focus)
            .cursor(ui::CursorStyle::IBeam)
            .on_key_down(move |event, window, cx| {
                let action = keys.update(cx, |host, cx| {
                    let input = get(host);
                    let was_composing = input.core.composing();
                    let stroke = &event.keystroke;
                    match input.core.handle_edit_key(stroke, window, cx) {
                        EditKeyOutcome::Handled | EditKeyOutcome::Edited => {
                            input.changed(&key_focus, window, cx);
                            cx.notify();
                        }
                        EditKeyOutcome::Unhandled if !was_composing => {
                            let key = stroke.key.as_str();
                            let modifiers = stroke.modifiers;
                            if !modifiers.modified()
                                && let Some(action) = input.action(key)
                            {
                                consume_key(window, cx);
                                return Some((
                                    action.clone(),
                                    input.core.edit_payload().to_owned(),
                                ));
                            }
                            if input.consume_commands
                                && !matches!(key, "tab" | "v")
                                && (modifiers.control || modifiers.platform)
                            {
                                consume_key(window, cx);
                            }
                        }
                        _ => {}
                    }
                    None
                });
                if let Some((action, payload)) = action {
                    action(&payload, window, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                entity.update(cx, |host, cx| {
                    let input = get(host);
                    if input.core.click(
                        event,
                        &focus,
                        input.style(),
                        ClickPreedit::Commit,
                        window,
                        cx,
                    ) {
                        input.changed(&focus, window, cx);
                        cx.notify();
                    }
                });
                cx.stop_propagation();
            })
    }
}
