//! Multiline wrapping, hit testing, and painting for [`super::CardAliasEdit`] description.

use std::{borrow::Cow, cell::Cell, rc::Rc};

use ui::{
    AnyElement, Context, Hsla, MouseDownEvent, ShapedLine, SharedString, TextRun, Window, div,
    prelude::*, px,
};

use crate::{
    inline_input::{utf16_len, utf16_to_byte},
    overlays::{OverlayEvent, OverlayHost},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    CARD_EDIT_DESC_LINE_H, CARD_EDIT_DESC_PAD_X, CARD_EDIT_DESC_PAD_Y, CardAliasEdit,
    CardAliasField,
};

impl CardAliasEdit {
    pub(in crate::overlays) fn hit_test_description(
        &self,
        screen_x: f32,
        screen_y: f32,
    ) -> Option<usize> {
        let bounds = self.description.bounds?;
        if !bounds.contains(screen_x, screen_y) || self.desc_lines.is_empty() {
            return None;
        }
        let local_x = (screen_x - (bounds.x + CARD_EDIT_DESC_PAD_X + 1.0)).max(0.0);
        let local_y =
            (screen_y - (bounds.y + CARD_EDIT_DESC_PAD_Y + 1.0) + self.desc_scroll_y).max(0.0);
        let row_idx = ((local_y / CARD_EDIT_DESC_LINE_H).floor() as usize)
            .min(self.desc_lines.len().saturating_sub(1));
        Some(self.desc_lines[row_idx].nearest_u16_for_x(local_x))
    }

    pub(in crate::overlays) fn drag_hit_description(
        &self,
        screen_x: f32,
        screen_y: f32,
    ) -> Option<usize> {
        let bounds = self.description.bounds?;
        if self.desc_lines.is_empty() {
            return None;
        }
        let inner_top_y = bounds.y + CARD_EDIT_DESC_PAD_Y + 1.0;
        let inner_h = (bounds.h - 2.0 * (CARD_EDIT_DESC_PAD_Y + 1.0)).max(1.0);
        let inner_bottom_y = inner_top_y + inner_h;
        let last_idx = self.desc_lines.len().saturating_sub(1);
        let first_visible = (self.desc_scroll_y / CARD_EDIT_DESC_LINE_H).floor() as usize;
        let last_visible = (((self.desc_scroll_y + inner_h - 1.0).max(0.0)) / CARD_EDIT_DESC_LINE_H)
            .floor() as usize;
        let row_idx = if screen_y < inner_top_y {
            first_visible.saturating_sub(1)
        } else if screen_y >= inner_bottom_y {
            (last_visible + 1).min(last_idx)
        } else {
            let local_y = screen_y - inner_top_y + self.desc_scroll_y;
            ((local_y / CARD_EDIT_DESC_LINE_H).floor() as usize).min(last_idx)
        };
        let local_x = (screen_x - (bounds.x + CARD_EDIT_DESC_PAD_X + 1.0)).max(0.0);
        Some(self.desc_lines[row_idx].nearest_u16_for_x(local_x))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::overlays) struct VisualDescLine {
    pub(in crate::overlays) start_u16: usize,
    pub(in crate::overlays) end_u16: usize,
    pub(in crate::overlays) soft_wrapped_next: bool,
    pub(in crate::overlays) stops: Vec<(usize, f32)>,
}

impl VisualDescLine {
    pub(super) fn x_for_u16(&self, u16_off: usize) -> f32 {
        let clamped = u16_off.clamp(self.start_u16, self.end_u16);
        self.stops
            .iter()
            .find(|&&(off, _)| off >= clamped)
            .or_else(|| self.stops.last())
            .map_or(0.0, |&(_, x)| x)
    }

    pub(super) fn nearest_u16_for_x(&self, target_x: f32) -> usize {
        let max_off = if self.soft_wrapped_next && self.end_u16 > self.start_u16 {
            self.end_u16 - 1
        } else {
            self.end_u16
        };
        let mut best_off = self.start_u16;
        let mut best_dist = f32::INFINITY;
        for &(off, x) in &self.stops {
            if off > max_off {
                break;
            }
            let dist = (x - target_x).abs();
            if dist < best_dist {
                best_dist = dist;
                best_off = off;
            }
        }
        best_off
    }
}

pub(super) struct WrappedDescLine {
    shaped: ShapedLine,
    start_u16: usize,
    end_u16: usize,
    text: String,
}

fn shape_desc_segment(segment: &str, font: &ui::Font, color: Hsla, window: &Window) -> ShapedLine {
    let shown = SharedString::from(segment.to_string());
    window.text_system().shape_line(
        shown.clone(),
        px(TYPOGRAPHY.font_sm_px),
        &[TextRun {
            len: shown.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    )
}

pub(super) fn wrap_desc_lines(
    text: &str,
    max_w: f32,
    font: &ui::Font,
    color: Hsla,
    window: &Window,
) -> Vec<WrappedDescLine> {
    let mut out = Vec::new();
    let mut base_u16 = 0usize;
    for raw_line in text.split('\n') {
        let clean: Cow<'_, str> = if raw_line.contains('\r') {
            Cow::Owned(raw_line.replace('\r', ""))
        } else {
            Cow::Borrowed(raw_line)
        };
        if clean.is_empty() {
            let shaped = shape_desc_segment("", font, color, window);
            out.push(WrappedDescLine {
                shaped,
                start_u16: base_u16,
                end_u16: base_u16,
                text: String::new(),
            });
            base_u16 += utf16_len(raw_line) + 1;
            continue;
        }
        let mut rem = clean.as_ref();
        let mut seg_u16 = base_u16;
        while !rem.is_empty() {
            let full = shape_desc_segment(rem, font, color, window);
            if f32::from(full.width()) <= max_w {
                let len_u16 = utf16_len(rem);
                out.push(WrappedDescLine {
                    shaped: full,
                    start_u16: seg_u16,
                    end_u16: seg_u16 + len_u16,
                    text: rem.to_string(),
                });
                break;
            }
            let mut best_byte = 0usize;
            let mut last_space = 0usize;
            for (byte, ch) in rem.char_indices() {
                if byte == 0 {
                    continue;
                }
                if f32::from(full.x_for_index(byte)) > max_w {
                    break;
                }
                best_byte = byte;
                if ch.is_whitespace() {
                    last_space = byte + ch.len_utf8();
                }
            }
            let split_at = if last_space > 0 && last_space <= best_byte {
                last_space
            } else if best_byte > 0 {
                best_byte
            } else {
                rem.chars().next().map_or(rem.len(), char::len_utf8)
            };
            let (head, tail) = rem.split_at(split_at);
            let len_u16 = utf16_len(head);
            let shaped = shape_desc_segment(head, font, color, window);
            out.push(WrappedDescLine {
                shaped,
                start_u16: seg_u16,
                end_u16: seg_u16 + len_u16,
                text: head.to_string(),
            });
            seg_u16 += len_u16;
            rem = tail;
        }
        base_u16 += utf16_len(raw_line) + 1;
    }
    out
}

pub(super) fn build_visual_desc_lines(wrapped: &[WrappedDescLine]) -> Vec<VisualDescLine> {
    wrapped
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            let soft_wrapped_next =
                idx + 1 < wrapped.len() && wrapped[idx + 1].start_u16 == line.end_u16;
            let mut stops = Vec::with_capacity(line.text.chars().count() + 1);
            let mut rel_u16 = 0usize;
            for (byte_idx, ch) in line.text.char_indices() {
                let x = f32::from(line.shaped.x_for_index(byte_idx));
                stops.push((line.start_u16 + rel_u16, x));
                rel_u16 += ch.len_utf16();
            }
            stops.push((line.end_u16, f32::from(line.shaped.width())));
            VisualDescLine {
                start_u16: line.start_u16,
                end_u16: line.end_u16,
                soft_wrapped_next,
                stops,
            }
        })
        .collect()
}

pub(super) fn compute_desc_caret(wrapped: &[WrappedDescLine], caret_u16: usize) -> (usize, f32) {
    wrapped
        .iter()
        .enumerate()
        .find(|(idx, line)| {
            caret_u16 >= line.start_u16
                && (caret_u16 < line.end_u16
                    || (caret_u16 == line.end_u16
                        && (*idx + 1 == wrapped.len()
                            || wrapped[*idx + 1].start_u16 > line.end_u16)))
        })
        .map(|(idx, line)| {
            let rel = caret_u16.saturating_sub(line.start_u16);
            let bx = f32::from(line.shaped.x_for_index(utf16_to_byte(&line.text, rel)));
            (idx, bx)
        })
        .unwrap_or_else(|| {
            let last_idx = wrapped.len().saturating_sub(1);
            let bx = wrapped.last().map_or(0.0, |l| f32::from(l.shaped.width()));
            (last_idx, bx)
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn card_alias_description_field<V: OverlayHost>(
    text: &str,
    selection: &std::ops::Range<usize>,
    marked: Option<&std::ops::Range<usize>>,
    wrapped: &[WrappedDescLine],
    visual_lines: &[VisualDescLine],
    drag_active: Rc<Cell<bool>>,
    placeholder: &'static str,
    snap: ui::SnapshotId,
    width: f32,
    height: f32,
    text_room: f32,
    inner_h: f32,
    scroll_y: f32,
    caret_top_y: f32,
    caret_x: f32,
    focused: bool,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    let mut inner = div()
        .relative()
        .flex_none()
        .w(px(text_room))
        .h(px(inner_h))
        .overflow_hidden();

    for (idx, line) in wrapped.iter().enumerate() {
        let line_y = idx as f32 * CARD_EDIT_DESC_LINE_H - scroll_y;
        if line_y + CARD_EDIT_DESC_LINE_H <= 0.0 || line_y >= inner_h {
            continue;
        }
        let span_bar = |r: &std::ops::Range<usize>, top: f32, h: f32, color: Hsla| {
            let (a, b) = (r.start.max(line.start_u16), r.end.min(line.end_u16));
            (b > a).then(|| {
                let x = |u: usize| {
                    f32::from(
                        line.shaped
                            .x_for_index(utf16_to_byte(&line.text, u - line.start_u16)),
                    )
                };
                let (x0, x1) = (x(a), x(b));
                div()
                    .absolute()
                    .left(px(x0.round()))
                    .top(px(line_y + top))
                    .w(px((x1 - x0).round().max(1.0)))
                    .h(px(h))
                    .bg(color)
            })
        };
        if focused
            && marked.is_none()
            && !selection.is_empty()
            && let Some(b) = span_bar(selection, 3.0, 16.0, palette.brand.opacity(0.22))
        {
            inner = inner.child(b);
        }
        if focused && let Some(m) = marked {
            if let Some(b) = span_bar(m, 18.0, 1.0, palette.text_secondary) {
                inner = inner.child(b);
            }
            if !selection.is_empty() {
                if let Some(b) = span_bar(selection, 3.0, 16.0, palette.brand.opacity(0.18)) {
                    inner = inner.child(b);
                }
                if let Some(b) = span_bar(selection, 17.0, 2.0, palette.brand) {
                    inner = inner.child(b);
                }
            }
        }
        if !line.text.is_empty() {
            let shaped = line.shaped.clone();
            inner = inner.child(
                ui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let origin = ui::point(bounds.origin.x, bounds.origin.y + px(line_y));
                        let _ = shaped.paint(
                            origin,
                            px(CARD_EDIT_DESC_LINE_H),
                            ui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            );
        }
    }

    if text.is_empty() {
        inner = inner.child(
            div()
                .absolute()
                .left(px(1.0))
                .top(px(2.0))
                .w(px((text_room - 1.0).max(1.0)))
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .line_height(px(18.0))
                .text_color(palette.text_secondary)
                .child(placeholder),
        );
    }

    if focused {
        let caret_y = caret_top_y - scroll_y + 3.0;
        if caret_y + 16.0 > 0.0 && caret_y < inner_h {
            inner = inner.child(
                div()
                    .absolute()
                    .left(px(caret_x.round()))
                    .top(px(caret_y))
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(palette.text_primary),
            );
        }
    }

    let text_origin = Rc::new(Cell::new((px(0.0), px(0.0))));
    if interactive {
        let text_origin = text_origin.clone();
        let drag_move_flag = drag_active.clone();
        let drag_up_flag = drag_active.clone();
        let on_move = cx.listener(move |view: &mut V, ev: &ui::MouseMoveEvent, w, cx| {
            if drag_move_flag.get() {
                if ev.pressed_button == Some(ui::MouseButton::Left) {
                    cx.stop_propagation();
                    view.dispatch_overlay(
                        OverlayEvent::CardAliasDragMove {
                            x: f32::from(ev.position.x),
                            y: f32::from(ev.position.y),
                        },
                        w,
                        cx,
                    );
                } else {
                    drag_move_flag.set(false);
                    view.dispatch_overlay(OverlayEvent::CardAliasDragEnd, w, cx);
                }
            }
        });
        let on_up = cx.listener(move |view: &mut V, _ev: &ui::MouseUpEvent, w, cx| {
            if drag_up_flag.get() {
                drag_up_flag.set(false);
                cx.stop_propagation();
                view.dispatch_overlay(OverlayEvent::CardAliasDragEnd, w, cx);
            }
        });
        inner = inner.child(
            ui::canvas(
                move |bounds, _, _| text_origin.set((bounds.origin.x, bounds.origin.y)),
                move |_, (), window, _| {
                    window.on_mouse_event(move |ev: &ui::MouseMoveEvent, phase, window, cx| {
                        if phase == ui::DispatchPhase::Capture {
                            on_move(ev, window, cx);
                        }
                    });
                    window.on_mouse_event(move |ev: &ui::MouseUpEvent, phase, window, cx| {
                        if phase == ui::DispatchPhase::Capture && ev.button == ui::MouseButton::Left
                        {
                            on_up(ev, window, cx);
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        );
    }

    let border = if focused {
        palette.brand
    } else {
        palette.border
    };
    let shown: SharedString = text.to_string().into();
    let mut el = div()
        .id("card-edit-description")
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .px(px(CARD_EDIT_DESC_PAD_X))
        .py(px(CARD_EDIT_DESC_PAD_Y))
        .rounded(px(4.0))
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .snapshot(
            snap,
            Some(ui::snap_id!("overlay.embed_toolbar.card_edit_prompt")),
        )
        .snapshot_focused(focused)
        .snapshot_text(shown)
        .child(inner);
    if interactive {
        let visual_lines = visual_lines.to_vec();
        el = el
            .cursor(ui::CursorStyle::IBeam)
            .on_scroll(
                cx.listener(move |view: &mut V, event: &ui::ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    let delta = f32::from(event.delta.pixel_delta(px(CARD_EDIT_DESC_LINE_H)).y);
                    view.dispatch_overlay(OverlayEvent::CardAliasScroll(delta), window, cx);
                }),
            )
            .on_mouse_down(
                ui::MouseButton::Left,
                cx.listener(move |view: &mut V, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let (ox, oy) = text_origin.get();
                    let local_x = f32::from(event.position.x - ox).max(0.0);
                    let local_y = (f32::from(event.position.y - oy) + scroll_y).max(0.0);
                    let row_idx = ((local_y / CARD_EDIT_DESC_LINE_H).floor() as usize)
                        .min(visual_lines.len().saturating_sub(1));
                    let offset = visual_lines
                        .get(row_idx)
                        .map_or(0, |l| l.nearest_u16_for_x(local_x));
                    drag_active.set(true);
                    view.dispatch_overlay(
                        OverlayEvent::CardAliasClick {
                            field: CardAliasField::Description,
                            offset,
                            shift: event.modifiers.shift,
                        },
                        window,
                        cx,
                    );
                }),
            );
    }
    el.into_any_element()
}
