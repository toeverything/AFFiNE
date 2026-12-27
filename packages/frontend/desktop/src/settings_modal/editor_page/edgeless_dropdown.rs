//! 0.27.5 `MenuTrigger` + `DropdownMenu` selectors (text choices and color palettes)
//! for `Settings -> Editor -> Edgeless`.

use std::rc::Rc;

use blocksuite_editor::edgeless::{EdgelessColor, EdgelessDefaults, PaletteSwatch};
use ui::{
    Anchor, App, Div, Entity, FontWeight, Hsla, InteractiveElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, WeakEntity, Window, anchored, deferred, div, point,
    prelude::FluentBuilder, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    DateFormatMenuState,
    edgeless_controls::{
        CONTROL_WIDTH, CardFocusAnchor, child_snap, child_snap_lower, color_matches_swatch,
        playground_theme,
    },
    update_editor_setting,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID,
        controls::{FocusStops, ScrollRegion, focus_stop, scroll_area_snap},
    },
    workbench::DesktopShellView,
};

const ROW_HEIGHT: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
const LIST_PADDING: f32 = 4.0;
const MENU_SCROLL_STATE_ID: &str = "eg-dropdown-scroll-state";
const MENU_SCROLL_ID: &str = "eg-dropdown-scroll";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropdownKey {
    Open,
    Highlight(usize),
    Select(usize),
}

fn dropdown_key_effect(key: &str, open: bool, highlight: usize, len: usize) -> Option<DropdownKey> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    match (open, key) {
        (false, "enter" | "space" | "down") => Some(DropdownKey::Open),
        (true, "enter" | "space") => Some(DropdownKey::Select(highlight.min(last))),
        (true, "down") => Some(DropdownKey::Highlight((highlight + 1).min(last))),
        (true, "up") => Some(DropdownKey::Highlight(highlight.saturating_sub(1))),
        (true, "home") => Some(DropdownKey::Highlight(0)),
        (true, "end") => Some(DropdownKey::Highlight(last)),
        _ => None,
    }
}

/// Formats a palette swatch key for display, matching `0.27.5` `usePalettes` dark-mode
/// Black/White inversion for adaptive swatches (`!is_shape_text`).
pub(super) fn color_display_label(
    key: &'static str,
    mode: ThemeMode,
    is_shape_text: bool,
) -> &'static str {
    if !is_shape_text && mode == ThemeMode::Dark {
        match key {
            "Black" => return "White",
            "White" => return "Black",
            _ => {}
        }
    }
    match key {
        "LightRed" => "Light Red",
        "LightOrange" => "Light Orange",
        "LightYellow" => "Light Yellow",
        "LightGreen" => "Light Green",
        "LightBlue" => "Light Blue",
        "LightPurple" => "Light Purple",
        "LightMagenta" => "Light Magenta",
        "LightGrey" => "Light Grey",
        other => other,
    }
}

/// 0.27.5 `Point` color indicator (10px circular dot with `layer/insideBorder/blackBorder`).
fn color_point(fill: Hsla, transparent: bool, border: Hsla, palette: DesktopPalette) -> Div {
    let mut dot = div()
        .size(px(10.0))
        .rounded(px(5.0))
        .flex_shrink(0.0)
        .border_1()
        .border_color(border);
    if transparent {
        dot = dot
            .bg(palette.bg_canvas)
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(px(6.0)).h(px(1.5)).bg(palette.text_secondary));
    } else {
        dot = dot.bg(fill);
    }
    dot
}

struct DropdownEntry {
    snap: ui::SnapshotId,
    label: &'static str,
    selected: bool,
    dot: Option<(Hsla, bool)>,
}

fn reveal_dropdown_highlight(index: usize, scroll: &ScrollRegion, scrollable: bool) {
    if scrollable {
        let top = index as f32 * (ROW_HEIGHT + ROW_GAP);
        scroll.reveal_on_layout(top, ROW_HEIGHT + 2.0 * LIST_PADDING);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_dropdown(
    id: &'static str,
    snap: ui::SnapshotId,
    current_label: &'static str,
    current_dot: Option<(Hsla, bool)>,
    more: bool,
    selected_idx: usize,
    entries: Vec<DropdownEntry>,
    mode: ThemeMode,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_select: Rc<dyn Fn(usize, &mut App)>,
) -> Div {
    let tokens = crate::theme_tokens_for(mode);
    let point_border = crate::theme_color(
        tokens,
        "--affine-v2-layer-insideBorder-blackBorder",
        tokens.border,
    );
    let panel_bg = crate::rgba_to_hsla(tokens.background_overlay_panel);
    let menu_scroll = ScrollRegion::use_state(MENU_SCROLL_STATE_ID, window, app);

    let stop = focus_stop(id, stops, window, app);
    if let Some(a) = anchor {
        a.record(&stop);
    }
    let focus_key = ui::ElementId::from(&stop.handle);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();

    let (mut is_open, highlight) = {
        let state = menu.read(app);
        (state.edgeless_open == Some(id), state.edgeless_highlight)
    };
    if is_open {
        let need_blur = menu
            .read(app)
            .edgeless_blur
            .as_ref()
            .is_none_or(|(key, _)| *key != focus_key);
        if need_blur {
            let blur_menu = menu.clone();
            let sub = window.on_focus_out(&stop.handle, app, move |_, _, app| {
                if blur_menu.read(app).edgeless_open == Some(id) {
                    blur_menu.update(app, |state, cx| {
                        state.edgeless_open = None;
                        cx.notify();
                    });
                }
            });
            menu.update(app, |state, _| {
                state.edgeless_blur = Some((focus_key, sub));
            });
        }
        if !focused {
            menu.update(app, |state, _| {
                if state.edgeless_open == Some(id) {
                    state.edgeless_open = None;
                }
            });
            is_open = false;
        }
    }

    let entry_count = entries.len();
    let content_height = if entry_count == 0 {
        0.0
    } else {
        entry_count as f32 * (ROW_HEIGHT + ROW_GAP) - ROW_GAP + 2.0 * LIST_PADDING
    };
    let max_menu_height = (f32::from(window.viewport_size().height) * 0.55)
        .floor()
        .max(240.0);
    let scrollable = content_height > max_menu_height;
    let down_focus = stop.handle.clone();
    let click_focus = stop.handle.clone();
    let click_menu = menu.clone();
    let click_scroll = menu_scroll.clone();
    let key_menu = menu.clone();
    let key_scroll = menu_scroll.clone();
    let key_stop = stop.clone();
    let key_select = on_select.clone();

    let trigger_width = if more { 24.0 } else { CONTROL_WIDTH };
    let mut wrapper = div().relative().w(px(trigger_width)).flex_shrink(0.0);
    wrapper.style().max_size.width = Some(ui::relative(1.0).into());

    let mut trigger = div()
        .id(id)
        .snapshot(snap.clone(), Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_focused(focused)
        .snapshot_text(current_label)
        .track_focus(&stop.handle)
        .relative()
        .w_full()
        .h(px(if more { 24.0 } else { 32.0 }))
        .px(px(if more { 0.0 } else { 10.0 }))
        .rounded(px(if more { 4.0 } else { 8.0 }))
        .bg(if more {
            ui::transparent_black()
        } else {
            palette.bg_elevated
        })
        .border_1()
        .border_color(if is_open || (focused && keyboard) {
            palette.accent
        } else if more {
            ui::transparent_black()
        } else {
            palette.border
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, window, app| {
            window.focus(&click_focus, app);
            click_menu.update(app, |state, cx| {
                if state.edgeless_open == Some(id) {
                    state.edgeless_open = None;
                    click_scroll.reset();
                } else {
                    state.open = false;
                    state.edgeless_open = Some(id);
                    state.edgeless_highlight = selected_idx;
                    click_scroll.reset();
                    reveal_dropdown_highlight(selected_idx, &click_scroll, scrollable);
                }
                cx.notify();
            });
        })
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let (open_now, hi_now) = {
                let s = key_menu.read(app);
                (s.edgeless_open == Some(id), s.edgeless_highlight)
            };
            let Some(effect) =
                dropdown_key_effect(event.keystroke.key.as_str(), open_now, hi_now, entry_count)
            else {
                return;
            };
            match effect {
                DropdownKey::Open => {
                    key_stop.reveal(window);
                    key_menu.update(app, |state, cx| {
                        state.open = false;
                        state.edgeless_open = Some(id);
                        state.edgeless_highlight = selected_idx;
                        key_scroll.reset();
                        reveal_dropdown_highlight(selected_idx, &key_scroll, scrollable);
                        cx.notify();
                    });
                }
                DropdownKey::Highlight(next) => {
                    key_menu.update(app, |state, cx| {
                        state.edgeless_highlight = next;
                        reveal_dropdown_highlight(next, &key_scroll, scrollable);
                        cx.notify();
                    });
                }
                DropdownKey::Select(idx) => {
                    key_select(idx, app);
                    key_scroll.reset();
                    key_menu.update(app, |state, cx| {
                        state.edgeless_open = None;
                        cx.notify();
                    });
                }
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(stop.probe());

    if more {
        trigger = trigger.justify_center().child(
            svg()
                .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        );
    } else {
        trigger = trigger
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .flex_1()
                    .children(current_dot.map(|(fill, transparent)| {
                        color_point(fill, transparent, point_border, palette)
                    }))
                    .child(div().min_w_0().truncate().child(current_label)),
            )
            .child(
                svg()
                    .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            );
    }
    wrapper = wrapper.child(trigger);
    if is_open {
        let bounds = stop.bounds.get();
        let trigger_bounds = stop.bounds.clone();
        let close_out = menu.clone();
        let out_scroll = menu_scroll.clone();
        let (esc_menu, esc_scroll) = (menu.clone(), menu_scroll.clone());
        let menu_snap = child_snap(&snap, "menu");
        let item_parent = (!scrollable).then(|| ui::snap_id!("{MODAL_ID}"));

        let mut list = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(ROW_GAP))
            .p(px(LIST_PADDING));
        for (idx, entry) in entries.into_iter().enumerate() {
            let marked = idx == highlight;
            let selected = entry.selected;
            let pick_menu = menu.clone();
            let pick_scroll = menu_scroll.clone();
            let pick_select = on_select.clone();
            let row = div()
                .id((id, idx))
                .snapshot(entry.snap, item_parent.clone())
                .snapshot_focused(marked)
                .snapshot_text(entry.label)
                .h(px(ROW_HEIGHT))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .text_size(px(13.0))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(palette.text_primary)
                .bg(if marked {
                    palette.hover_overlay
                } else if selected {
                    palette.hover_color
                } else {
                    ui::transparent_black()
                })
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
                .on_click(move |_, _, app| {
                    pick_select(idx, app);
                    pick_scroll.reset();
                    pick_menu.update(app, |state, cx| {
                        state.edgeless_open = None;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .min_w_0()
                        .flex_1()
                        .children(entry.dot.map(|(fill, transparent)| {
                            color_point(fill, transparent, point_border, palette)
                        }))
                        .child(div().min_w_0().truncate().child(entry.label)),
                )
                .when(selected, |el| {
                    el.child(
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent),
                    )
                });
            list = list.child(row);
        }

        let mut panel = div()
            .id((id, 1000_usize))
            .snapshot(menu_snap, Some(ui::snap_id!("{MODAL_ID}")))
            .occlude()
            .w(px(if more {
                176.0
            } else {
                CONTROL_WIDTH.min(f32::from(bounds.size.width))
            }))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(panel_bg)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"))
            .on_mouse_down_out(move |event, _, app| {
                if !trigger_bounds.get().contains(&event.position) {
                    out_scroll.reset();
                    close_out.update(app, |state, cx| {
                        if state.edgeless_open == Some(id) {
                            state.edgeless_open = None;
                            cx.notify();
                        }
                    });
                }
            });
        panel = if scrollable {
            let expected_max = (content_height - max_menu_height).max(0.0);
            panel.child(
                scroll_area_snap(
                    MENU_SCROLL_ID,
                    child_snap(&snap, "scroll"),
                    &menu_scroll,
                    list,
                )
                .h(px(max_menu_height))
                .snapshot_scroll_range(
                    point(px(0.0), px(menu_scroll.offset())),
                    point(px(0.0), px(expected_max)),
                ),
            )
        } else {
            panel.child(list)
        };

        wrapper = wrapper.child(
            deferred(ui_kit::dismiss_layer(
                ui::SharedString::from(format!("settings-edgeless-dropdown-layer.{id}")),
                anchored()
                    .anchor(if more {
                        Anchor::TopRight
                    } else {
                        Anchor::TopLeft
                    })
                    .attach(
                        bounds,
                        if more {
                            Anchor::BottomRight
                        } else {
                            Anchor::BottomLeft
                        },
                    )
                    .offset(point(px(0.0), px(4.0)))
                    .child(panel),
                move |_, app| {
                    esc_scroll.reset();
                    esc_menu.update(app, |state, cx| {
                        if state.edgeless_open == Some(id) {
                            state.edgeless_open = None;
                            cx.notify();
                        }
                    });
                },
            ))
            .priority(10),
        );
    }

    wrapper
}

#[allow(clippy::too_many_arguments)]
pub(in crate::settings_modal) fn text_menu<T: Copy + PartialEq + 'static>(
    id: &'static str,
    snap: ui::SnapshotId,
    options: &[(ui::SnapshotId, &'static str, T)],
    current: T,
    more: bool,
    mode: ThemeMode,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    select: impl Fn(T, &mut App) + 'static,
) -> Div {
    let selected_idx = options
        .iter()
        .position(|(_, _, value)| *value == current)
        .unwrap_or(0);
    let label = options.get(selected_idx).map_or("", |(_, label, _)| *label);
    let entries = options
        .iter()
        .map(|(snap, label, value)| DropdownEntry {
            snap: snap.clone(),
            label,
            selected: *value == current,
            dot: None,
        })
        .collect();
    let values: Vec<_> = options.iter().map(|(_, _, value)| *value).collect();
    render_dropdown(
        id,
        snap,
        label,
        None,
        more,
        selected_idx,
        entries,
        mode,
        palette,
        menu,
        None,
        stops,
        window,
        app,
        Rc::new(move |index, app| {
            if let Some(&value) = values.get(index) {
                select(value, app);
            }
        }),
    )
}

/// 0.27.5 text-option `DropdownMenu` selector.
#[allow(clippy::too_many_arguments)]
pub(super) fn dropdown_select<T: Copy + PartialEq + 'static>(
    id: &'static str,
    snap: ui::SnapshotId,
    options: &[(&'static str, &'static str, T)],
    current: T,
    mode: ThemeMode,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
    menu: &Entity<DateFormatMenuState>,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    apply: impl Fn(&mut EdgelessDefaults, T) + Copy + 'static,
) -> Div {
    let selected_idx = options
        .iter()
        .position(|(_, _, value)| *value == current)
        .unwrap_or(0);
    let current_label = options.get(selected_idx).map_or("", |(_, label, _)| *label);
    let entries = options
        .iter()
        .map(|&(key, label, value)| DropdownEntry {
            snap: child_snap(&snap, key),
            label,
            selected: current == value,
            dot: None,
        })
        .collect();
    let values: Rc<Vec<T>> = Rc::new(options.iter().map(|(_, _, v)| *v).collect());
    let weak = shell.clone();
    let on_select: Rc<dyn Fn(usize, &mut App)> = Rc::new(move |idx, app| {
        if let Some(&value) = values.get(idx) {
            update_editor_setting(&weak, app, move |state| {
                apply(&mut state.editor_settings.edgeless_defaults, value);
            });
        }
    });
    render_dropdown(
        id,
        snap,
        current_label,
        None,
        false,
        selected_idx,
        entries,
        mode,
        palette,
        menu,
        anchor,
        stops,
        window,
        app,
        on_select,
    )
}

/// 0.27.5 color-palette `DropdownMenu` selector with `Point` swatch dot + color label.
#[allow(clippy::too_many_arguments)]
pub(super) fn color_dropdown(
    id: &'static str,
    snap: ui::SnapshotId,
    palettes: &[PaletteSwatch],
    current: &EdgelessColor,
    is_shape_text: bool,
    mode: ThemeMode,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
    menu: &Entity<DateFormatMenuState>,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    apply: impl Fn(&mut EdgelessDefaults, EdgelessColor) + Copy + 'static,
) -> Div {
    let theme = playground_theme(mode);
    let selected_idx = palettes
        .iter()
        .position(|swatch| color_matches_swatch(current, *swatch))
        .unwrap_or(0);
    let (current_label, current_dot) = palettes
        .get(selected_idx)
        .map(|swatch| {
            (
                color_display_label(swatch.key, mode, is_shape_text),
                Some((swatch.resolve_hsla(theme), swatch.is_transparent())),
            )
        })
        .unwrap_or(("", None));
    let entries = palettes
        .iter()
        .map(|swatch| DropdownEntry {
            snap: child_snap_lower(&snap, swatch.key),
            label: color_display_label(swatch.key, mode, is_shape_text),
            selected: color_matches_swatch(current, *swatch),
            dot: Some((swatch.resolve_hsla(theme), swatch.is_transparent())),
        })
        .collect();
    let colors: Rc<Vec<EdgelessColor>> = Rc::new(
        palettes
            .iter()
            .map(|swatch| EdgelessColor::from(swatch.to_color_value()))
            .collect(),
    );
    let weak = shell.clone();
    let on_select: Rc<dyn Fn(usize, &mut App)> = Rc::new(move |idx, app| {
        if let Some(color) = colors.get(idx) {
            let next = color.clone();
            update_editor_setting(&weak, app, move |state| {
                apply(&mut state.editor_settings.edgeless_defaults, next);
            });
        }
    });
    render_dropdown(
        id,
        snap,
        current_label,
        current_dot,
        false,
        selected_idx,
        entries,
        mode,
        palette,
        menu,
        anchor,
        stops,
        window,
        app,
        on_select,
    )
}
