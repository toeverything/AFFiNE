//! Reusable 0.27.5 controls (SettingGroup, SettingRow, RadioGroup, discrete Slider)
//! for `Settings -> Editor -> Edgeless`.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::edgeless::{BRUSH_LINE_WIDTHS, EdgelessDefaults};
use ui::{
    App, AppContext, Bounds, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Render, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas,
    div, px,
};
use ui_tokens::ThemeMode;

mod palettes;

use super::update_editor_setting;
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID,
        controls::{FocusStop, FocusStops, focus_stop},
    },
    workbench::DesktopShellView,
};
pub(super) use palettes::{
    CONTROL_WIDTH, CardFocusAnchor, FRAME_FILL_PALETTES, SHAPE_FILL_PALETTES, SHAPE_FONT_SIZES,
    SHAPE_TEXT_SHORT_PALETTES, STROKE_SHORT_PALETTES, TEXT_FONTS, child_snap, child_snap_lower,
    color_matches_swatch, font_style_opts, font_weight_opts, playground_theme, text_align_opts,
};
use palettes::{is_activate_key, line_width_index, radio_nav_index};

/// A `Reset` button that shows only while its values differ from the defaults, so a default
/// group stays as clean as on Web and a changed group can still go back.
#[allow(clippy::too_many_arguments)]
pub(super) fn reset_button(
    id: &'static str,
    snap: ui::SnapshotId,
    label: &'static str,
    dirty: bool,
    fallback: CardFocusAnchor,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_reset: impl Fn(&mut App) + 'static,
) -> Option<Div> {
    if !dirty {
        return None;
    }
    let stop = focus_stop(id, stops, window, app);
    let focus = stop.handle.clone();
    let focused = focus.is_focused(window) && window.last_input_was_keyboard();
    let down_focus = focus.clone();
    let key_stop = stop.clone();
    let click_fallback = fallback.clone();
    let on_reset: Rc<dyn Fn(&mut App)> = Rc::new(on_reset);
    let key_reset = on_reset.clone();
    let btn = div()
        .id(id)
        .snapshot(snap, Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_text(label)
        .snapshot_focused(focus.is_focused(window))
        .track_focus(&focus)
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if focused {
            palette.accent
        } else {
            palette.border
        })
        .bg(palette.bg_elevated)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, window, app| {
            on_reset(app);
            click_fallback.focus(window, app);
        })
        .on_key_down(move |event, window, app| {
            if !is_activate_key(event) {
                return;
            }
            key_stop.reveal(window);
            key_reset(app);
            fallback.focus(window, app);
            window.prevent_default();
            app.stop_propagation();
        })
        .child(stop.probe())
        .child(label);
    Some(div().child(btn))
}

/// 0.27.5 borderless two-column `SettingRow` (left semibold label, right `250px` control).
pub(super) fn setting_row_line(
    label: &'static str,
    control: Div,
    stacked: bool,
    palette: DesktopPalette,
) -> Div {
    let row = div().flex().min_h(px(32.0)).gap(px(12.0));
    (if stacked {
        row.flex_col().items_start()
    } else {
        row.items_center().justify_between()
    })
    .child(
        div()
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .flex_shrink(0.0)
            .child(label),
    )
    .child(control)
}

/// 0.27.5 borderless Edgeless settings group: the `snapshotTitle`, the live preview, and the
/// `SettingRow`s `24px` apart.
pub(super) fn setting_group(
    title: &'static str,
    preview_snap: ui::SnapshotId,
    reset_btn: Option<Div>,
    preview: Div,
    rows: Vec<Div>,
    palette: DesktopPalette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(24.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .min_h(px(24.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .line_height(px(22.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .child(title),
                        )
                        .children(reset_btn),
                )
                .child(
                    div()
                        .snapshot(preview_snap, Some(ui::snap_id!("{MODAL_ID}")))
                        .relative()
                        .child(preview)
                        .child(snapshot_label(title, palette)),
                ),
        )
        .children(rows)
}

/// Web `.snapshotLabel`: the name of the preview in a pill `12px` above the bottom of the stage.
fn snapshot_label(title: &'static str, palette: DesktopPalette) -> Div {
    div()
        .absolute()
        .left_0()
        .right(px(0.0))
        .bottom(px(12.0))
        .flex()
        .justify_center()
        .child(
            div()
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .bg(palette.hover_color)
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(palette.text_secondary)
                .child(title),
        )
}

#[derive(Clone, Copy)]
enum RadioVariant {
    /// Standard 0.27.5 `RadioGroup` (`250px` switch track with elevated active pill).
    Standard,
    /// 0.27.5 Shape preset tabs (`w_full`, transparent track, `tertiary` active pill).
    ShapeTabs,
}

#[allow(clippy::too_many_arguments)]
fn build_radio_group<T: Copy + PartialEq + 'static>(
    id: &'static str,
    snap: ui::SnapshotId,
    options: &[(&'static str, &'static str, T)],
    current: T,
    variant: RadioVariant,
    mode: ThemeMode,
    palette: DesktopPalette,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_select: impl Fn(T, &mut App) + 'static,
) -> Div {
    let tokens = crate::theme_tokens_for(mode);
    let tok = |name| crate::theme_color(tokens, name, tokens.text_primary);
    let track_bg = match variant {
        RadioVariant::Standard => tok("--affine-v2-switch-switchBackground-background"),
        RadioVariant::ShapeTabs => ui::transparent_black(),
    };
    let active_bg = match variant {
        RadioVariant::Standard => tok("--affine-v2-switch-buttonBackground-active"),
        RadioVariant::ShapeTabs => tok("--affine-v2-layer-background-tertiary"),
    };
    let hover_bg = match variant {
        RadioVariant::Standard => tok("--affine-v2-switch-buttonBackground-hover"),
        RadioVariant::ShapeTabs => palette.hover_overlay,
    };
    let text_idle = tok("--affine-v2-switch-fontColor-tertiary");
    let text_active = tok("--affine-v2-switch-fontColor-primary");

    let on_select: Rc<dyn Fn(T, &mut App)> = Rc::new(on_select);
    let selected_idx = options
        .iter()
        .position(|(_, _, v)| *v == current)
        .unwrap_or(0);
    let stop = focus_stop(id, stops, window, app);
    if let Some(a) = anchor {
        a.record(&stop);
    }
    let focus = stop.handle.clone();
    let focused = focus.is_focused(window);
    let keyboard_focus = focused && window.last_input_was_keyboard();
    let key_stop = stop.clone();
    let key_select = on_select.clone();
    let values: Rc<[T]> = options.iter().map(|(_, _, v)| *v).collect();

    let (padding, gap, radius, pill_radius, height) = match variant {
        RadioVariant::Standard => (2.0_f32, 2.0_f32, 10.0_f32, 8.0_f32, 32.0_f32),
        RadioVariant::ShapeTabs => (0.0_f32, 4.0_f32, 8.0_f32, 8.0_f32, 28.0_f32),
    };

    let mut row = div()
        .id(id)
        .snapshot(snap.clone(), Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_focused(focused)
        .track_focus(&focus)
        .relative()
        .flex()
        .items_center()
        .h(px(height))
        .p(px(padding))
        .gap(px(gap))
        .rounded(px(radius))
        .bg(track_bg)
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let Some(next_idx) =
                radio_nav_index(event.keystroke.key.as_str(), selected_idx, values.len())
            else {
                return;
            };
            key_stop.reveal(window);
            key_select(values[next_idx], app);
            window.prevent_default();
            app.stop_propagation();
        })
        .child(stop.probe());
    if keyboard_focus {
        row = row.child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .border_1()
                .border_color(palette.accent),
        );
    }

    row = match variant {
        RadioVariant::Standard => {
            row.style().max_size.width = Some(ui::relative(1.0).into());
            row.w(px(CONTROL_WIDTH)).flex_shrink(0.0)
        }
        RadioVariant::ShapeTabs => row.w_full(),
    };

    for (idx, &(key, label, value)) in options.iter().enumerate() {
        let selected = current == value;
        let down_focus = focus.clone();
        let click_select = on_select.clone();
        let mut pill = div()
            .id((id, idx))
            .snapshot(child_snap(&snap, key), Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(label)
            .min_w_0()
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(pill_radius))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, app| {
                window.focus(&down_focus, app);
            })
            .on_click(move |_, _, app| click_select(value, app))
            .child(div().min_w_0().truncate().child(label));
        pill = match variant {
            RadioVariant::Standard => pill.flex_1(),
            RadioVariant::ShapeTabs => pill.flex_grow(1.0),
        };
        if selected {
            pill = pill.bg(active_bg).text_color(text_active);
            if matches!(variant, RadioVariant::Standard) {
                pill = pill.shadow(crate::theme_shadow(mode, "--affine-button-shadow"));
            }
        } else {
            pill = pill.text_color(text_idle).hover(move |s| s.bg(hover_bg));
        }
        row = row.child(pill);
    }

    div().child(row)
}

/// 0.27.5 `RadioGroup` bound to an `EdgelessDefaults` field.
#[allow(clippy::too_many_arguments)]
pub(super) fn radio_group<T: Copy + PartialEq + 'static>(
    id: &'static str,
    snap: ui::SnapshotId,
    options: &[(&'static str, &'static str, T)],
    current: T,
    mode: ThemeMode,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    apply: impl Fn(&mut EdgelessDefaults, T) + Copy + 'static,
) -> Div {
    let weak = shell.clone();
    build_radio_group(
        id,
        snap,
        options,
        current,
        RadioVariant::Standard,
        mode,
        palette,
        anchor,
        stops,
        window,
        app,
        move |value, app| {
            update_editor_setting(&weak, app, move |state| {
                apply(&mut state.editor_settings.edgeless_defaults, value);
            });
        },
    )
}

/// 0.27.5 full-width Shape preset tab `RadioGroup`.
#[allow(clippy::too_many_arguments)]
pub(super) fn shape_tabs_radio_group<T: Copy + PartialEq + 'static>(
    id: &'static str,
    snap: ui::SnapshotId,
    options: &[(&'static str, &'static str, T)],
    current: T,
    mode: ThemeMode,
    palette: DesktopPalette,
    anchor: Option<&CardFocusAnchor>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    on_select: impl Fn(T, &mut App) + 'static,
) -> Div {
    build_radio_group(
        id,
        snap,
        options,
        current,
        RadioVariant::ShapeTabs,
        mode,
        palette,
        anchor,
        stops,
        window,
        app,
        on_select,
    )
}

struct LineWidthDrag {
    id: &'static str,
}

impl Render for LineWidthDrag {
    fn render(&mut self, _: &mut ui::Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        div()
    }
}

fn write_line_width_if_changed(
    last: &Cell<f64>,
    shell: &WeakEntity<DesktopShellView>,
    width: f64,
    app: &mut App,
    apply: impl Fn(&mut EdgelessDefaults, f64) + Copy + 'static,
) {
    if (width - last.get()).abs() < f64::EPSILON {
        return;
    }
    last.set(width);
    update_editor_setting(shell, app, move |state| {
        apply(&mut state.editor_settings.edgeless_defaults, width);
    });
}

/// The slider spans the whole `250px` control column of a `SettingRow`.
const SLIDER_TRACK_WIDTH: f32 = CONTROL_WIDTH;
const SLIDER_HIT_HEIGHT: f32 = 28.0;
const SLIDER_NODE_HIT: f32 = 24.0;
const SLIDER_STEP_PX: f32 = (SLIDER_TRACK_WIDTH - SLIDER_NODE_HIT) / 5.0;
const SLIDER_THUMB: f32 = 14.0;
const SLIDER_DOT: f32 = 8.0;
const SLIDER_KEYS: [&str; 6] = ["2", "4", "6", "8", "10", "12"];

fn step_from_pointer(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
    let left = f32::from(bounds.origin.x) + SLIDER_NODE_HIT * 0.5;
    let span = (f32::from(bounds.size.width) - SLIDER_NODE_HIT).max(1.0);
    let frac = ((f32::from(x) - left) / span).clamp(0.0, 1.0);
    let idx = (frac * (BRUSH_LINE_WIDTHS.len() - 1) as f32).round() as usize;
    BRUSH_LINE_WIDTHS[idx.min(BRUSH_LINE_WIDTHS.len() - 1)]
}

/// 0.27.5 discrete step `Slider` (`2..=12px`, 6 step nodes and a thumb). The value shows only
/// to the snapshot, as on Web.
#[allow(clippy::too_many_arguments)]
pub(super) fn line_width_slider(
    id: &'static str,
    snap: ui::SnapshotId,
    current: f64,
    disabled: bool,
    mode: ThemeMode,
    palette: DesktopPalette,
    shell: &WeakEntity<DesktopShellView>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    apply: impl Fn(&mut EdgelessDefaults, f64) + Copy + 'static,
) -> Div {
    let tokens = crate::theme_tokens_for(mode);
    let track_color = crate::theme_color(
        tokens,
        "--affine-v2-layer-insideBorder-border",
        tokens.border,
    );
    let active_color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
    let selected_idx = line_width_index(current);
    let active_w = selected_idx as f32 * SLIDER_STEP_PX;
    let thumb_left = SLIDER_NODE_HIT * 0.5 + active_w - SLIDER_THUMB * 0.5;
    let readout = format!("{}px", current.round() as i32);

    let mut track = div()
        .id(id)
        .snapshot(snap.clone(), Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_text(readout)
        .relative()
        .w(px(SLIDER_TRACK_WIDTH))
        .h(px(SLIDER_HIT_HEIGHT))
        .rounded(px(6.0))
        .flex_shrink(0.0);

    let mut group_focus = None;
    let last_written = Rc::new(Cell::new(current));
    if !disabled {
        let stop = focus_stop(id, stops, window, app);
        let focus = stop.handle.clone();
        let focused = focus.is_focused(window);
        let focus_ring = focused && window.last_input_was_keyboard();
        let bounds = stop.bounds.clone();
        let pointer_bounds = bounds.clone();
        let pointer_focus = focus.clone();
        let pointer_shell = shell.clone();
        let pointer_last = last_written.clone();
        let drag_shell = shell.clone();
        let drag_last = last_written.clone();
        let key_shell = shell.clone();
        let key_last = last_written.clone();
        let key_stop = stop.clone();

        track = track
            .track_focus(&focus)
            .snapshot_focused(focused)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |event, window, app| {
                window.focus(&pointer_focus, app);
                let width = step_from_pointer(pointer_bounds.get(), event.position.x);
                write_line_width_if_changed(&pointer_last, &pointer_shell, width, app, apply);
            })
            .on_drag_move::<LineWidthDrag>(move |event, _, app| {
                if event.drag(app).id != id {
                    return;
                }
                let width = step_from_pointer(event.bounds, event.event.position.x);
                write_line_width_if_changed(&drag_last, &drag_shell, width, app, apply);
            })
            .on_key_down(move |event, window, app| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let next_idx = match event.keystroke.key.as_str() {
                    "left" | "down" => selected_idx.saturating_sub(1),
                    "right" | "up" => (selected_idx + 1).min(BRUSH_LINE_WIDTHS.len() - 1),
                    "home" => 0,
                    "end" => BRUSH_LINE_WIDTHS.len() - 1,
                    _ => return,
                };
                key_stop.reveal(window);
                let width = BRUSH_LINE_WIDTHS[next_idx];
                write_line_width_if_changed(&key_last, &key_shell, width, app, apply);
                window.prevent_default();
                app.stop_propagation();
            });
        if focus_ring {
            track = track.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(palette.accent),
            );
        }
        track = track.child(
            canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {})
                .absolute()
                .inset_0(),
        );
        track
            .interactivity()
            .on_drag(LineWidthDrag { id }, move |_, _, _, app| {
                app.new(|_| LineWidthDrag { id })
            });
        group_focus = Some(focus);
    }

    // 1px track bar + active filled range
    track = track.child(
        div()
            .absolute()
            .left(px(SLIDER_NODE_HIT * 0.5))
            .top(px(13.0))
            .w(px(SLIDER_STEP_PX * 5.0))
            .h(px(1.0))
            .bg(track_color)
            .child(
                div()
                    .w(px(active_w))
                    .h_full()
                    .rounded(px(1.0))
                    .bg(active_color),
            ),
    );

    // 6 discrete clickable step nodes (24x28 hit targets with 8px dots)
    for (idx, (&width, &key)) in BRUSH_LINE_WIDTHS.iter().zip(SLIDER_KEYS.iter()).enumerate() {
        let dot_color = if idx <= selected_idx {
            active_color
        } else {
            track_color
        };
        let mut node = div()
            .id((id, idx))
            .snapshot(child_snap(&snap, key), Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(ui::snap_id!("{key}px"))
            .absolute()
            .left(px(idx as f32 * SLIDER_STEP_PX))
            .top_0()
            .w(px(SLIDER_NODE_HIT))
            .h(px(SLIDER_HIT_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(SLIDER_DOT))
                    .rounded(px(SLIDER_DOT * 0.5))
                    .bg(dot_color),
            );
        if !disabled {
            let down_focus = group_focus.clone();
            let weak = shell.clone();
            let click_last = last_written.clone();
            node = node.cursor_pointer().on_click(move |_, window, app| {
                if let Some(f) = &down_focus {
                    window.focus(f, app);
                }
                write_line_width_if_changed(&click_last, &weak, width, app, apply);
            });
        }
        track = track.child(node);
    }

    // 14px circular thumb
    track = track.child(
        div()
            .absolute()
            .left(px(thumb_left))
            .top(px((SLIDER_HIT_HEIGHT - SLIDER_THUMB) * 0.5))
            .size(px(SLIDER_THUMB))
            .rounded(px(SLIDER_THUMB * 0.5))
            .bg(active_color),
    );

    let mut row = div().w(px(CONTROL_WIDTH)).flex_shrink(0.0);
    row.style().max_size.width = Some(ui::relative(1.0).into());
    let row = row.flex().items_center().child(track);
    if disabled { row.opacity(0.45) } else { row }
}
