//! Rendering for the searchable, pixel-scrollable code-block language selector
//! (`overlay.code_lang_picker`).

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    ScrollEvent, SharedString, Window, canvas, div, point, prelude::*, px,
};

use crate::{
    block_flow::{CODE_PADDING, FlowRect},
    scroll::{snap_device_pixel, wheel_delta},
    theme::Palette,
};

use super::{
    OverlayEvent, OverlayHost, OverlayScene, Overlays, PICKER_ANCHOR_OFFSET, PICKER_EDGE_PAD,
    PICKER_FONT_PX, PICKER_MAX_HEIGHT, PICKER_MIN_THUMB, PICKER_PADDING, PICKER_ROW_HEIGHT_DESKTOP,
    PICKER_ROW_HEIGHT_TOUCH, PICKER_SCROLLBAR_GUTTER, PICKER_SCROLLBAR_WIDTH,
    PICKER_SEARCH_HEIGHT_DESKTOP, PICKER_SEARCH_HEIGHT_TOUCH, PICKER_SEP_HEIGHT, PICKER_SEP_MARGIN,
    PICKER_WIDTH, POPOVER_EDGE_MARGIN, Placement, SingleLineInputSpec, TOOLBAR_RADIUS,
    canonical_code_language, emit, filter_code_languages_ordered,
    paint_single_line_input_inner_sized, place, place_popover,
};

fn paint_search_icon(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let cx = x + w * 0.44;
            let cy = y + h * 0.44;
            let r = w.min(h) * 0.28;
            let mut ring = ui::PathBuilder::stroke(px(1.5));
            const SEGMENTS: usize = 16;
            for i in 0..=SEGMENTS {
                let theta = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
                let pt = point(px(cx + r * theta.cos()), px(cy + r * theta.sin()));
                if i == 0 {
                    ring.move_to(pt);
                } else {
                    ring.line_to(pt);
                }
            }
            ring.close();
            if let Ok(path) = ring.build() {
                window.paint_path(path, color);
            }
            let mut handle = ui::PathBuilder::stroke(px(1.5));
            let d = r * 0.72;
            handle.move_to(point(px(cx + d), px(cy + d)));
            handle.line_to(point(px(x + w * 0.84), px(y + h * 0.84)));
            if let Ok(path) = handle.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(16.0))
    .h(px(16.0))
    .into_any_element()
}

fn paint_done_icon(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let mut check = ui::PathBuilder::stroke(px(1.75));
            check.move_to(point(px(x + w * 0.20), px(y + h * 0.52)));
            check.line_to(point(px(x + w * 0.42), px(y + h * 0.72)));
            check.line_to(point(px(x + w * 0.80), px(y + h * 0.30)));
            if let Ok(path) = check.build() {
                window.paint_path(path, color);
            }
        },
    )
    .flex_none()
    .w(px(20.0))
    .h(px(20.0))
    .into_any_element()
}

impl Overlays {
    pub(crate) fn render_code_lang_picker<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let picker = self.code_lang_picker.as_mut()?;
        picker.rect = None;
        let progress = picker.presence.progress(now_ms);
        if picker.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !picker.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let block = scene.layout.block(&picker.block_id)?;
        let (_, pad_x) = CODE_PADDING;
        let current_lang = scene
            .snapshot
            .block(&picker.block_id)
            .and_then(|n| match &n.content {
                blocksuite_playground_doc::read::BlockContent::Code { language, .. } => {
                    Some(canonical_code_language(language))
                }
                _ => None,
            })
            .unwrap_or_else(|| picker.current_lang.clone());
        picker.current_lang = current_lang.clone();

        // Anchor to the language button position inside the code block's top bar.
        let anchor_world = FlowRect::new(block.x + pad_x, block.y + 4.0, 96.0, 28.0);
        if !scene.anchor_visible(&anchor_world) {
            return None;
        }
        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let row_h = if touch {
            PICKER_ROW_HEIGHT_TOUCH
        } else {
            PICKER_ROW_HEIGHT_DESKTOP
        };
        let search_h = if touch {
            PICKER_SEARCH_HEIGHT_TOUCH
        } else {
            PICKER_SEARCH_HEIGHT_DESKTOP
        };
        picker.row_height = row_h;

        let query = picker.input.text();
        let items =
            filter_code_languages_ordered(&query, &current_lang, &self.recent_code_languages);

        let anchor = scene.world_to_screen(&anchor_world);
        let mut viewport = scene.popover_viewport();
        if touch {
            viewport.h = (viewport.h - 60.0).max(160.0);
        }
        let room_below =
            (viewport.bottom() - anchor.bottom() - PICKER_ANCHOR_OFFSET - PICKER_EDGE_PAD).max(0.0);
        let room_above = (anchor.y - viewport.y - PICKER_ANCHOR_OFFSET - PICKER_EDGE_PAD).max(0.0);
        let available_h = room_below.max(room_above).max(120.0);
        let max_panel_h = PICKER_MAX_HEIGHT.min(available_h);

        let chrome_h =
            2.0 * PICKER_PADDING + search_h + 2.0 * PICKER_SEP_MARGIN + PICKER_SEP_HEIGHT + 1.0;
        let empty_h = row_h.max(36.0);
        let content_h = if items.is_empty() {
            empty_h
        } else {
            items.len() as f32 * row_h
        };
        let max_list_h = (max_panel_h - chrome_h).max(0.0);
        let list_h = content_h.min(max_list_h);
        let panel_h = (chrome_h + list_h).min(max_panel_h);
        let width = PICKER_WIDTH.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0));

        picker.list_height = list_h;
        let max_scroll = if items.is_empty() {
            0.0
        } else {
            (content_h - list_h).max(0.0)
        };
        picker.max_scroll = max_scroll;
        if query != picker.last_query {
            picker.last_query = query.clone();
            picker.selected = 0;
            picker.scroll_offset = 0.0;
        } else if items.is_empty() {
            picker.selected = 0;
            picker.scroll_offset = 0.0;
        } else {
            picker.selected = picker.selected.min(items.len() - 1);
            picker.scroll_offset = picker.scroll_offset.clamp(0.0, max_scroll);
        }

        let placed = place_popover(
            anchor,
            (width, panel_h),
            viewport,
            Placement::BelowStart,
            PICKER_ANCHOR_OFFSET,
            PICKER_EDGE_PAD,
        );
        picker.rect = Some(placed.rect);

        let block_id = picker.block_id.clone();
        let selected_idx = picker.selected;
        let scale = window.scale_factor();
        let paint_scroll = snap_device_pixel(picker.scroll_offset, scale);
        let panel_bg = palette
            .theme
            .css_color("--affine-v2-layer-background-overlayPanel")
            .unwrap_or(palette.panel);
        let border_color = palette
            .theme
            .css_color("--affine-v2-layer-insideBorder-border")
            .unwrap_or(palette.border);
        let focus_blue = palette.focus_ring;
        let hover_filled = palette
            .theme
            .css_color("--affine-hover-color-filled")
            .unwrap_or(palette.hover);
        let thumb_color = palette
            .theme
            .css_color("--affine-v2-icon-secondary")
            .unwrap_or_else(|| palette.text_secondary.opacity(0.45));

        let inner_w = (width - 2.0 * PICKER_PADDING - 1.0).max(1.0);
        let text_room = (inner_w - 20.0 - 16.0 - 6.0).max(24.0);
        let shown: SharedString = picker.input.input.display_text().into();
        let search_inner_h = (search_h - 8.0).max(16.0);
        let input_inner = paint_single_line_input_inner_sized(
            &picker.input,
            &shown,
            SingleLineInputSpec {
                text_room,
                inner_height: search_inner_h,
                caret_height: 16.0,
                caret_top: ((search_inner_h - 16.0) * 0.5).max(0.0),
                placeholder: "Search for a language",
                focused: interactive,
            },
            PICKER_FONT_PX,
            palette,
            window,
        );

        let search_box = div()
            .flex_none()
            .w_full()
            .h(px(search_h))
            .px(px(10.0))
            .py(px(4.0))
            .gap(px(6.0))
            .rounded(px(4.0))
            .bg(palette.background)
            .border_1()
            .border_color(if interactive {
                focus_blue
            } else {
                ui::transparent_black()
            })
            .when(interactive, |el| {
                el.shadow(palette.theme.shadows("--affine-active-shadow").into())
            })
            .flex()
            .items_center()
            .text_size(px(PICKER_FONT_PX))
            .snapshot(
                "overlay.code_lang_picker.search",
                Some("overlay.code_lang_picker"),
            )
            .snapshot_focused(interactive)
            .snapshot_text(query)
            .child(paint_search_icon(palette.icon))
            .child(input_inner);

        let separator = div()
            .flex_none()
            .w_full()
            .h(px(PICKER_SEP_HEIGHT))
            .my(px(PICKER_SEP_MARGIN))
            .bg(palette.divider);

        let row_width = if max_scroll > 0.0 {
            (inner_w - PICKER_SCROLLBAR_GUTTER).max(1.0)
        } else {
            inner_w
        };
        let mut list = div()
            .relative()
            .flex_none()
            .w(px(inner_w))
            .h(px(list_h))
            .overflow_hidden();

        if items.is_empty() {
            list = list.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(PICKER_FONT_PX - 1.0))
                    .text_color(palette.text_secondary)
                    .snapshot(
                        "overlay.code_lang_picker.empty",
                        Some("overlay.code_lang_picker"),
                    )
                    .snapshot_text("No matching language")
                    .child("No matching language"),
            );
        } else {
            for (idx, &(wire_id, label)) in items.iter().enumerate() {
                let top = idx as f32 * row_h - paint_scroll;
                if top + row_h <= 0.0 || top >= list_h {
                    continue;
                }
                let fully_visible = top >= -0.5 && top + row_h <= list_h + 0.5;
                let is_current = current_lang == wire_id;
                let is_focused = idx == selected_idx;
                let bid = block_id.clone();
                let lang = wire_id.to_string();
                let mut row = div()
                    .id(SharedString::from(format!("code-lang-row-{idx}")))
                    .absolute()
                    .left(px(0.0))
                    .top(px(top))
                    .w(px(row_width))
                    .h(px(row_h))
                    .px(px(12.0))
                    .gap(px(4.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .text_size(px(PICKER_FONT_PX))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(if is_focused {
                        focus_blue
                    } else {
                        palette.text_primary
                    })
                    .when(is_focused, |el| el.bg(hover_filled))
                    .child(div().flex_1().overflow_hidden().child(label));
                if fully_visible {
                    row = row
                        .snapshot(
                            format_args!(
                                "overlay.code_lang_picker.item.{}",
                                if wire_id.is_empty() { "plain" } else { wire_id }
                            ),
                            Some("overlay.code_lang_picker"),
                        )
                        .snapshot_focused(is_current)
                        .snapshot_text(label);
                }
                if is_current {
                    row = row.child(paint_done_icon(focus_blue));
                }
                if interactive {
                    row = row
                        .cursor_pointer()
                        .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                            OverlayEvent::CodeLangPickerHover(idx)
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| {
                            OverlayEvent::SetCodeLanguage {
                                block_id: bid.clone(),
                                language: lang.clone(),
                            }
                        }));
                }
                list = list.child(row);
            }
        }

        if max_scroll > 0.0 && list_h > 4.0 {
            let thumb_h =
                ((list_h / content_h) * list_h).clamp(PICKER_MIN_THUMB.min(list_h), list_h);
            let travel = (list_h - thumb_h).max(0.0);
            let thumb_top = snap_device_pixel((picker.scroll_offset / max_scroll) * travel, scale);
            list = list.child(
                div()
                    .absolute()
                    .right(px(0.0))
                    .top(px(thumb_top))
                    .w(px(PICKER_SCROLLBAR_WIDTH))
                    .h(px(thumb_h))
                    .rounded(px(PICKER_SCROLLBAR_WIDTH * 0.5))
                    .bg(thumb_color)
                    .snapshot(
                        "overlay.code_lang_picker.scrollbar",
                        Some("overlay.code_lang_picker"),
                    ),
            );
        }

        let overlay_shadow = {
            let s = palette.theme.shadows("--affine-overlay-shadow");
            if s.is_empty() {
                palette.theme.shadows("--affine-overlay-panel-shadow")
            } else {
                s
            }
        };
        // Screen y of the list top: border, padding, search box, and separator above it.
        let list_top = placed.rect.y
            + 0.5
            + PICKER_PADDING
            + search_h
            + 2.0 * PICKER_SEP_MARGIN
            + PICKER_SEP_HEIGHT;
        let mut root = place(placed.rect)
            .id("code-lang-picker")
            .flex()
            .flex_col()
            .p(px(PICKER_PADDING))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_color)
            .shadow(overlay_shadow.into())
            .opacity(progress)
            .snapshot("overlay.code_lang_picker", Some("root.canvas"))
            .snapshot_focused(interactive)
            .child(search_box)
            .child(separator)
            .child(list);

        if interactive {
            root = root
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(cx.listener(move |view: &mut V, ev: &ScrollEvent, w, cx| {
                    cx.stop_propagation();
                    let (_, delta_y) = wheel_delta(ev, list_h.max(row_h));
                    if delta_y != 0.0 {
                        let list_y = f32::from(ev.position.y) - list_top;
                        let pointer_y = (0.0..list_h).contains(&list_y).then_some(list_y);
                        view.dispatch_overlay(
                            OverlayEvent::CodeLangPickerScroll { delta_y, pointer_y },
                            w,
                            cx,
                        );
                    }
                }))
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseCodeLangPicker
                }));
        }
        Some(root.into_any_element())
    }
}
