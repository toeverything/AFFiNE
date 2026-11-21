//! Custom percentage input for the shared Edgeless scale dropdown.

use std::ops::Range;

use ui::{
    Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, EntityInputHandler,
    FocusHandle, MouseButton, Pixels, Point, ShapedLine, SharedString, UTF16Selection, Window,
    canvas, div, point, prelude::*, px, size,
};

use crate::{
    inline_input::{utf16_len, utf16_to_byte},
    overlays::{LinkBar, SingleLineInputSpec, paint_single_line_input_inner_sized},
    theme::{Palette, TYPOGRAPHY},
};

use super::{EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu};

fn parse_scale_percent(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let (radix, digits) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .map_or((10, digits), |digits| (16, digits));
    let mut value = None;
    for digit in digits.chars().map_while(|ch| ch.to_digit(radix)) {
        value = Some(value.unwrap_or(0.0) * f64::from(radix) + f64::from(digit));
    }
    let percent = value? * sign;
    (percent.is_finite() && percent > 0.0).then_some(percent.min(400.0) / 100.0)
}

struct MediaScaleField {
    field: LinkBar,
    focus: FocusHandle,
    geometry: Option<(Bounds<Pixels>, ShapedLine, f32)>,
}

impl MediaScaleField {
    fn index_at(&self, point: Point<Pixels>) -> Option<usize> {
        let (bounds, line, scroll) = self.geometry.as_ref()?;
        let byte = line.closest_index_for_x(point.x - bounds.origin.x + px(*scroll));
        Some(utf16_len(&line.text[..byte]))
    }
}

pub(super) fn build_media_scale_field<V: EdgelessElementToolbarHost>(
    block_id: &str,
    percent: i32,
    palette: &Palette,
    window: &mut Window,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let id = SharedString::from(format!("edgeless-media-scale-input-{block_id}"));
    let state = window.use_keyed_state(id.clone(), cx, |window, cx| {
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        let window = window.window_handle();
        cx.on_release(move |state: &mut MediaScaleField, cx| {
            let focus = state.focus.clone();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    if focus.is_focused(window) {
                        if let Some(previous) = previous_focus {
                            previous.focus(window, cx);
                        } else {
                            window.blur(cx);
                        }
                    }
                });
            });
        })
        .detach();
        MediaScaleField {
            field: LinkBar::default(),
            focus,
            geometry: None,
        }
    });
    let current = state.read(cx);
    let focus = current.focus.clone();
    let focused = focus.is_focused(window);
    let shown = SharedString::from(current.field.text());
    let input = paint_single_line_input_inner_sized(
        &current.field,
        &shown,
        SingleLineInputSpec {
            text_room: 51.0,
            inner_height: 23.0,
            caret_height: 14.0,
            caret_top: 4.5,
            placeholder: format!("{percent}%"),
            focused,
        },
        TYPOGRAPHY.font_sm_px,
        palette,
        window,
    );
    let scroll = input.scroll_x;
    let line = input.line;
    let click_state = state.clone();
    let keys = state.clone();
    let input_focus = focus.clone();
    div()
        .id(id)
        .track_focus(&focus)
        .w_full()
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(8.0))
        .border(px(0.5))
        .border_color(if focused {
            palette.brand
        } else {
            palette.border
        })
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |event, window, cx| {
            click_state.update(cx, |state, cx| {
                state.focus.focus(window, cx);
                if let Some(index) = state.index_at(event.position()) {
                    state.field.select(index..index);
                    window.notify_text_selection_changed(&state.focus);
                }
                cx.notify();
            });
            window.request_virtual_keyboard();
            cx.stop_propagation();
        })
        .on_key_down(
            cx.listener(move |host, event: &ui::KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                let key = stroke.key.as_str();
                let secondary = stroke.modifiers.secondary(cx);
                let action = keys.update(cx, |state, cx| {
                    let field = &mut state.field;
                    let action = match key {
                        "escape" if field.composing() => {
                            field.cancel_preedit();
                            None
                        }
                        "escape" => Some(EdgelessElementAction::ToggleSubMenu(
                            ElementSubMenu::MediaScale,
                        )),
                        _ if field.composing() => None,
                        _ if event.prefer_character_input
                            && let Some(text) = &stroke.key_char =>
                        {
                            field.replace(None, text);
                            None
                        }
                        "enter" => {
                            let scale = parse_scale_percent(field.url());
                            *field = LinkBar::default();
                            scale.map(EdgelessElementAction::MediaSetScale)
                        }
                        "v" if secondary => {
                            if let Some(text) =
                                cx.read_from_clipboard().and_then(|item| item.text())
                            {
                                field.replace(None, &text);
                            }
                            None
                        }
                        "c" | "x" if secondary => {
                            if !field.selected_text().is_empty() {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    field.selected_text().to_owned(),
                                ));
                                if key == "x" {
                                    field.replace(None, "");
                                }
                            }
                            None
                        }
                        _ => {
                            if !field.key(key, &stroke.modifiers, secondary)
                                && !secondary
                                && let Some(text) = &stroke.key_char
                            {
                                field.replace(None, text);
                            }
                            None
                        }
                    };
                    window.notify_text_input_changed(&state.focus);
                    window.notify_text_selection_changed(&state.focus);
                    cx.notify();
                    action
                });
                if let Some(action) = action {
                    host.edgeless_element_action(action, window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
            }),
        )
        .snapshot(
            "chrome.edgeless_element_toolbar.sub.scale_input",
            Some("chrome.edgeless_element_toolbar.sub_menu"),
        )
        .snapshot_focused(focused)
        .snapshot_text(shown)
        .child(
            input.inner.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        state.update(cx, |state, _| state.geometry = Some((bounds, line, scroll)));
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, state),
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            ),
        )
}

impl EntityInputHandler for MediaScaleField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.field.text_for_range(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.field.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.field.marked_range()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.field.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.replace(range, text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.mark(range, text, selected);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (bounds, line, scroll) = self.geometry.as_ref()?;
        let x = |offset| {
            (line.x_for_index(utf16_to_byte(&line.text, offset)) - px(*scroll))
                .clamp(px(0.0), bounds.size.width)
        };
        let (start, end) = (x(range.start), x(range.end));
        Some(Bounds::new(
            point(bounds.origin.x + start.min(end), bounds.origin.y + px(4.5)),
            size((end - start).abs().max(px(1.0)), px(14.0)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.index_at(point)
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.select(range);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(utf16_len(&self.field.text()))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_scale_percent;

    #[test]
    fn custom_card_scale_parses_and_clamps_percentages() {
        for (input, expected) in [
            ("75", Some(0.75)),
            (" 125% ", Some(1.25)),
            ("50.5", Some(0.5)),
            ("0x64", Some(1.0)),
            ("-5", None),
            ("0", None),
            ("-0", None),
            ("NaN", None),
            ("Infinity", None),
            ("402", Some(4.0)),
            ("", None),
            ("large", None),
        ] {
            assert_eq!(parse_scale_percent(input), expected, "{input:?}");
        }
        assert_eq!(parse_scale_percent(&"9".repeat(310)), None);
    }
}
