use std::rc::Rc;

use blocksuite_editor::inline_input::Utf16ImeBuffer;
use ui::{
    AnyElement, App, Context, DispatchPhase, FocusHandle, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, RenderOnce, Styled,
    Window, canvas, div, px,
};
use ui_tokens::FONT_SANS;

use crate::{DesktopPalette, rgba_to_hsla, workbench::DesktopShellView};

mod header;
mod rows;
#[cfg(test)]
mod tests;

#[cfg(test)]
use super::{CommandGroup, ItemGroup, QuickCommandId};
use super::{
    INPUT_HEIGHT, LIST_PAD, LabelContext, QuickSearchItem, RESULT_ROW, SECTION_HEADER,
    ShellCommand, list_height, modal_helpers, modal_top,
};
use crate::motion::{OverlayPresenceStyle, OverlayTransform, overlay_presence_slot, policy};
use ui_kit::{LogicalStyled as _, motion::QUICK_PANEL_FADE_SCALE};

#[derive(Clone)]
struct QuickSearchSnapshot {
    size: (f32, f32),
    query: String,
    tag_filter_mode: bool,
    labels: LabelContext,
    selected_index: usize,
    scroll_y: f32,
    generation: u64,
    items: Rc<[QuickSearchItem]>,
    ends: Rc<[f32]>,
}

/// Render the desktop command palette with enter/exit presence motion.
pub(crate) fn render_quick_search_modal(
    shell_view: &DesktopShellView,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let qs = &shell_view.state.quick_search;
    let sidebar_open = shell_view.state.sidebar.open;
    let (focus, input, shell) = (
        shell_view.quick_search_focus.clone(),
        shell_view.search_input.buffer.clone(),
        cx.entity(),
    );
    let snap = qs.open.then(|| {
        qs.set_sidebar_open(sidebar_open);
        let (items, ends) = shell_view.state.quick_search_items().into_parts();
        QuickSearchSnapshot {
            size,
            query: qs.query.clone(),
            tag_filter_mode: qs.tag_filter_mode,
            labels: qs.label_context(),
            selected_index: qs.selected_index,
            scroll_y: qs.scroll_y,
            generation: qs.block_query.generation,
            items,
            ends,
        }
    });
    if policy(cx).resolve_duration_ms(QUICK_PANEL_FADE_SCALE.duration_ms) == 0.0 {
        return snap.map(|snap| {
            ui::ViewElement::new(QuickSearchModal {
                snap,
                focus,
                input,
                palette,
                shell,
                presence: OverlayPresenceStyle::STATIC,
            })
            .into_any_element()
        });
    }
    Some(overlay_presence_slot(
        ("quick-search-presence", cx.entity_id()),
        snap,
        QUICK_PANEL_FADE_SCALE,
        cx.entity(),
        move |_, snap, presence, _| {
            ui::ViewElement::new(QuickSearchModal {
                snap: snap.clone(),
                focus: focus.clone(),
                input: input.clone(),
                palette,
                shell: shell.clone(),
                presence,
            })
            .into_any_element()
        },
    ))
}

struct QuickSearchModal {
    snap: QuickSearchSnapshot,
    focus: FocusHandle,
    input: Utf16ImeBuffer,
    palette: DesktopPalette,
    shell: ui::Entity<DesktopShellView>,
    presence: OverlayPresenceStyle,
}

impl RenderOnce for QuickSearchModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell_view = self.shell.read(app);
        let state = shell_view.state();
        let locale = state.locale();
        let snap = &self.snap;
        let (items, ends) = (Rc::clone(&snap.items), Rc::clone(&snap.ends));
        let (raw_query, tag_filter_mode) = (snap.query.as_str(), snap.tag_filter_mode);
        let palette = self.palette;
        let mode = state.theme;
        let tokens = crate::theme_tokens_for(mode);
        let selected_bg = rgba_to_hsla(tokens.background_secondary);
        let keycap_bg = rgba_to_hsla(tokens.background_tertiary);
        let selected = snap.selected_index.min(items.len().saturating_sub(1));
        let is_mac = app.platform_info().is_mac();
        let viewport = window.viewport_size();
        let (vp_w, vp_h) = (f32::from(viewport.width), f32::from(viewport.height));
        let compact = vp_w < 640.0;
        let query = raw_query.trim();
        let needle = if tag_filter_mode {
            query.strip_prefix('#').unwrap_or(query).trim()
        } else {
            query
        };
        let content_height = ends.last().copied().unwrap_or(RESULT_ROW);
        let height = list_height(&ends, content_height, vp_w, vp_h, snap.size.1);
        let max_scroll = (content_height - height).max(0.0);
        let scroll_y = snap.scroll_y.clamp(0.0, max_scroll);
        let viewport_end = scroll_y + height;
        let first = if height > 0.0 {
            ends.partition_point(|&end| end <= scroll_y)
        } else {
            items.len()
        };

        let rows = rows::build_result_rows(
            &self.shell,
            shell_view,
            state,
            snap,
            &items,
            &ends,
            first,
            scroll_y,
            viewport_end,
            height,
            selected,
            needle,
            palette,
            selected_bg,
            keycap_bg,
            is_mac,
            self.presence.accepts_input,
        );
        let input = header::build_search_input(
            &self.shell,
            self.focus,
            &self.input,
            raw_query,
            tag_filter_mode,
            locale,
            palette,
            selected_bg,
            self.presence.accepts_input,
        );
        let width = if compact {
            snap.size.0
        } else {
            snap.size.0.min(vp_w - 50.0)
        };
        let top = if compact {
            ((vp_h - INPUT_HEIGHT - height - LIST_PAD - 2.0) * 0.5).max(0.0)
        } else {
            modal_top(vp_h)
        };
        let panel = rgba_to_hsla(tokens.background_overlay_panel);
        let before = rows.first().map_or(0.0, |(start, _, _)| *start);
        let after = content_height - rows.last().map_or(0.0, |(_, end, _)| *end);
        let mut mask = div()
            .id("desktop.qs.backdrop")
            .snapshot(
                ui::snap_id!("desktop.qs.backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .inset_0()
            .occlude();
        if self.presence.accepts_input {
            // A press beside the palette closes it, also in the tag filter.
            let shell = self.shell.clone();
            mask = mask.on_mouse_down(ui::MouseButton::Left, move |_, window, app| {
                app.stop_propagation();
                shell.update(app, |shell, cx| shell.dismiss_modal(window, cx));
            });
        }
        let mask = mask.into_any_element();
        let direction = window.layout_direction();
        let mut results = div()
            .id("desktop.qs.results")
            .snapshot(
                ui::snap_id!("desktop.qs.results"),
                Some(ui::snap_id!("desktop.qs.modal")),
            )
            .relative()
            .mx(px(5.0))
            .mb(px(LIST_PAD))
            .h(px(height))
            .overflow_hidden()
            .snapshot_scroll_range(
                ui::point(px(0.0), px(scroll_y)),
                ui::point(px(0.0), px(max_scroll)),
            );
        let generation = self.snap.generation;
        if self.presence.accepts_input {
            let scroll_shell = self.shell.clone();
            results = results.on_scroll(move |event: &ui::ScrollEvent, _, app| {
                let delta = f32::from(event.delta.pixel_delta(px(20.0)).y);
                scroll_shell.update(app, |shell, cx| {
                    let qs = &mut shell.state.quick_search;
                    if !qs.open || qs.block_query.generation != generation {
                        return;
                    }
                    let next = (qs.scroll_y.clamp(0.0, max_scroll) - delta).clamp(0.0, max_scroll);
                    if (qs.scroll_y - next).abs() > f32::EPSILON {
                        qs.scroll_y = next;
                        cx.notify();
                    }
                });
                app.stop_propagation();
            });
        }
        let scrollbar_shell = self.shell.clone();
        let accepts_input = self.presence.accepts_input;
        let drag_gen = state.quick_search.scrollbar_drag_generation.clone();
        if !accepts_input {
            drag_gen.set(None);
        }
        let gen_for_events = drag_gen.clone();
        let gen_for_range = drag_gen.clone();
        let gen_for_scroll = drag_gen;
        let modal = div()
            .id("desktop.qs.modal")
            .snapshot(
                ui::snap_id!("desktop.qs.modal"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .w(px(width))
            .flex()
            .flex_col()
            .occlude()
            .rounded(px(12.0))
            .bg(panel)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
            .font_family(FONT_SANS)
            .child(input)
            .child(
                results
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |_, _, window, _| {
                                let down_gen = gen_for_events.clone();
                                window.on_mouse_event(
                                    move |event: &MouseDownEvent, phase, _, _| {
                                        if accepts_input
                                            && phase == DispatchPhase::Capture
                                            && event.button == MouseButton::Left
                                        {
                                            down_gen.set(Some(generation));
                                        }
                                    },
                                );
                                let move_gen = gen_for_events.clone();
                                window.on_mouse_event(
                                    move |event: &MouseMoveEvent, phase, window, _| {
                                        if phase == DispatchPhase::Capture
                                            && event.pressed_button != Some(MouseButton::Left)
                                            && move_gen.take().is_some()
                                        {
                                            window.refresh();
                                        }
                                    },
                                );
                                let up_gen = gen_for_events.clone();
                                window.on_mouse_event(
                                    move |event: &MouseUpEvent, phase, window, _| {
                                        if phase == DispatchPhase::Capture
                                            && event.button == MouseButton::Left
                                            && up_gen.take().is_some()
                                        {
                                            window.refresh();
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .size(px(0.0)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(-scroll_y))
                            .w_full()
                            .pe(px(8.0), direction)
                            .flex()
                            .flex_col()
                            .child(div().h(px(before)).flex_shrink(0.0))
                            .children(rows.into_iter().map(|(_, _, row)| row))
                            .child(div().h(px(after)).flex_shrink(0.0)),
                    )
                    .children((max_scroll > 0.0 && height > 0.0).then(|| {
                        ui::ViewElement::new(ui_kit::vertical_scrollbar::VerticalScrollbar {
                            id: "desktop.qs.scrollbar",
                            thumb_id: ui::snap_id!("desktop.qs.scrollbar.thumb"),
                            range: move || {
                                if gen_for_range
                                    .get()
                                    .is_some_and(|pressed| pressed != generation)
                                {
                                    (scroll_y, 0.0)
                                } else {
                                    (scroll_y, max_scroll)
                                }
                            },
                            thumb: crate::theme_color(
                                tokens,
                                "--affine-divider-color",
                                tokens.border,
                            ),
                            hover_thumb: crate::theme_color(
                                tokens,
                                "--affine-icon-color",
                                tokens.text_primary,
                            ),
                            track: ui::transparent_black(),
                            border: ui::transparent_black(),
                            now_ms: crate::motion::now_ms(app),
                            policy: crate::motion::policy(app),
                            on_scroll: move |offset: f32, _window: &mut Window, app: &mut App| {
                                if !accepts_input
                                    || gen_for_scroll
                                        .get()
                                        .is_some_and(|pressed| pressed != generation)
                                {
                                    return;
                                }
                                let next = offset.clamp(0.0, max_scroll);
                                scrollbar_shell.update(app, |shell, cx| {
                                    let qs = &mut shell.state.quick_search;
                                    if !qs.open || qs.block_query.generation != generation {
                                        return;
                                    }
                                    if (qs.scroll_y - next).abs() > f32::EPSILON {
                                        qs.scroll_y = next;
                                        cx.notify();
                                    }
                                });
                            },
                        })
                    })),
            )
            .into_any_element();
        let layer = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(top))
            .child(self.presence.wrap(mask, OverlayTransform::MASK_FADE))
            .child(
                self.presence
                    .wrap(modal, OverlayTransform::MODAL_FADE_SCALE),
            );
        // `Escape` leaves the tag filter first, as `CMDKQuickSearchService` does.
        let shell = self.shell;
        ui_kit::dismiss_layer("desktop.qs.layer", layer, move |window, app| {
            shell.update(app, |shell, cx| {
                if shell.state.quick_search.tag_filter_mode {
                    shell.exit_tag_filter_mode(window, cx);
                } else {
                    shell.dismiss_modal(window, cx);
                }
            });
        })
        .blocking(true)
        .accepts_input(self.presence.accepts_input)
        .restore_focus(false)
    }
}
