//! Reusable 0.27.5 controls (SettingGroup, SettingRow, RadioGroup, discrete Slider)
//! and shared palettes for `Settings -> Editor -> Edgeless`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::{
    edgeless::{
        BRUSH_LINE_WIDTHS, EdgelessColor, EdgelessDefaults, PaletteSwatch,
        defaults::{FontFamily, FontStyle, FontWeight as EdgelessFontWeight, TextAlign},
    },
    theme::PlaygroundTheme,
};
use ui::{
    App, AppContext, Bounds, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Render, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas,
    div, px,
};
use ui_tokens::ThemeMode;

use super::{edgeless_i18n::EdgelessStrings, update_editor_setting};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID,
        controls::{FocusStop, FocusStops, focus_stop},
    },
    workbench::DesktopShellView,
};

/// Standard 0.27.5 right-column control width (`menuTrigger`, `RadioGroup`, `Slider`).
pub(super) const CONTROL_WIDTH: f32 = 250.0;

pub(super) const STROKE_SHORT_PALETTES: [PaletteSwatch; 9] = [
    PaletteSwatch::themed("Black", "#000000", "#ffffff"),
    PaletteSwatch::single("Grey", "#929292"),
    PaletteSwatch::single("Red", "#fb7081"),
    PaletteSwatch::single("Orange", "#ff8c38"),
    PaletteSwatch::single("Yellow", "#fcd34d"),
    PaletteSwatch::single("Green", "#3cbc36"),
    PaletteSwatch::single("Blue", "#84cfff"),
    PaletteSwatch::single("Purple", "#6e52df"),
    PaletteSwatch::single("Magenta", "#e96cab"),
];

pub(super) const FRAME_FILL_PALETTES: [PaletteSwatch; 10] = [
    PaletteSwatch::single("Transparent", "transparent"),
    PaletteSwatch::single("LightRed", "#fce5e6"),
    PaletteSwatch::single("LightOrange", "#ffebd5"),
    PaletteSwatch::single("LightYellow", "#fffbd5"),
    PaletteSwatch::single("LightGreen", "#f1fdf4"),
    PaletteSwatch::single("LightBlue", "#e6f5ff"),
    PaletteSwatch::themed("LightPurple", "#ede9ff", "#d7cdff"),
    PaletteSwatch::single("LightMagenta", "#ffecf6"),
    PaletteSwatch::single("LightGrey", "#e6e6e6"),
    PaletteSwatch::themed("White", "#ffffff", "#000000"),
];

pub(super) const SHAPE_FILL_PALETTES: [PaletteSwatch; 12] = [
    PaletteSwatch::single("Transparent", "transparent"),
    PaletteSwatch::single("Yellow", "#fcd34d"),
    PaletteSwatch::single("LightRed", "#fce5e6"),
    PaletteSwatch::single("LightOrange", "#ffebd5"),
    PaletteSwatch::single("LightYellow", "#fffbd5"),
    PaletteSwatch::single("LightGreen", "#f1fdf4"),
    PaletteSwatch::single("LightBlue", "#e6f5ff"),
    PaletteSwatch::themed("LightPurple", "#ede9ff", "#d7cdff"),
    PaletteSwatch::single("LightMagenta", "#ffecf6"),
    PaletteSwatch::single("LightGrey", "#e6e6e6"),
    PaletteSwatch::themed("White", "#ffffff", "#000000"),
    PaletteSwatch::themed("Black", "#000000", "#ffffff"),
];

pub(super) const SHAPE_TEXT_SHORT_PALETTES: [PaletteSwatch; 10] = [
    PaletteSwatch::single("Black", "#000000"),
    PaletteSwatch::single("White", "#ffffff"),
    PaletteSwatch::single("Grey", "#929292"),
    PaletteSwatch::single("Red", "#fb7081"),
    PaletteSwatch::single("Orange", "#ff8c38"),
    PaletteSwatch::single("Yellow", "#fcd34d"),
    PaletteSwatch::single("Green", "#3cbc36"),
    PaletteSwatch::single("Blue", "#84cfff"),
    PaletteSwatch::single("Purple", "#6e52df"),
    PaletteSwatch::single("Magenta", "#e96cab"),
];

pub(super) const TEXT_FONTS: [(&str, &str, FontFamily); 7] = [
    ("inter", "Inter", FontFamily::Inter),
    ("poppins", "Poppins", FontFamily::Poppins),
    ("satoshi", "Satoshi", FontFamily::Satoshi),
    ("kalam", "Kalam", FontFamily::Kalam),
    ("lora", "Lora", FontFamily::Lora),
    ("bebas_neue", "BebasNeue", FontFamily::BebasNeue),
    ("orelega_one", "OrelegaOne", FontFamily::OrelegaOne),
];

pub(super) const SHAPE_FONT_SIZES: [(&str, &str, f64); 6] = [
    ("16", "16px", 16.0),
    ("20", "20px", 20.0),
    ("24", "24px", 24.0),
    ("32", "32px", 32.0),
    ("40", "40px", 40.0),
    ("64", "64px", 64.0),
];

pub(super) fn font_style_opts(t: &EdgelessStrings) -> [(&'static str, &'static str, FontStyle); 2] {
    [
        ("normal", t.style_normal, FontStyle::Normal),
        ("italic", t.style_italic, FontStyle::Italic),
    ]
}

pub(super) fn font_weight_opts(
    t: &EdgelessStrings,
) -> [(&'static str, &'static str, EdgelessFontWeight); 5] {
    [
        ("300", t.weights[0], EdgelessFontWeight::Light),
        ("400", t.weights[1], EdgelessFontWeight::Regular),
        ("500", t.weights[2], EdgelessFontWeight::Medium),
        ("600", t.weights[3], EdgelessFontWeight::SemiBold),
        ("700", t.weights[4], EdgelessFontWeight::Bold),
    ]
}

pub(super) fn text_align_opts(t: &EdgelessStrings) -> [(&'static str, &'static str, TextAlign); 3] {
    [
        ("left", t.align_left, TextAlign::Left),
        ("center", t.align_center, TextAlign::Center),
        ("right", t.align_right, TextAlign::Right),
    ]
}

/// Captures the first focusable control of a settings group so activating its `Reset` button
/// (which becomes disabled on reset) moves focus cleanly into that group.
#[derive(Clone, Default)]
pub(super) struct CardFocusAnchor(Rc<RefCell<Option<FocusStop>>>);

impl CardFocusAnchor {
    pub(super) fn record(&self, stop: &FocusStop) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(stop.clone());
        }
    }

    pub(super) fn focus(&self, window: &mut Window, app: &mut App) {
        if let Some(target) = self.0.borrow().as_ref() {
            target.reveal(window);
            window.focus(&target.handle, app);
            window.refresh();
        }
    }
}

pub(super) fn color_matches_swatch(color: &EdgelessColor, swatch: PaletteSwatch) -> bool {
    *color == EdgelessColor::from(swatch.to_color_value())
}

pub(super) fn playground_theme(mode: ThemeMode) -> PlaygroundTheme {
    match mode {
        ThemeMode::Light => PlaygroundTheme::Light,
        ThemeMode::Dark => PlaygroundTheme::Dark,
    }
}

fn is_activate_key(event: &ui::KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space")
        && !event.keystroke.modifiers.modified()
}

fn radio_nav_index(key: &str, selected_idx: usize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        "left" | "up" => Some((selected_idx + len - 1) % len),
        "right" | "down" => Some((selected_idx + 1) % len),
        "home" => Some(0),
        "end" => Some(len - 1),
        _ => None,
    }
}

#[inline(always)]
pub(super) fn child_snap(parent: &ui::SnapshotId, suffix: &str) -> ui::SnapshotId {
    ui::snap_id!("{}.{suffix}", ui::SharedString::from(parent.clone()))
}

#[inline(always)]
pub(super) fn child_snap_lower(parent: &ui::SnapshotId, suffix: &str) -> ui::SnapshotId {
    ui::snap_id!(
        "{}.{}",
        ui::SharedString::from(parent.clone()),
        suffix.to_ascii_lowercase()
    )
}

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
) -> Div {
    let mut btn = div()
        .id(id)
        .snapshot(snap, Some(MODAL_ID))
        .snapshot_text(label)
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .bg(palette.bg_elevated)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .child(label);
    if dirty {
        let stop = focus_stop(id, stops, window, app);
        let focus = stop.handle.clone();
        let focused = focus.is_focused(window) && window.last_input_was_keyboard();
        let down_focus = focus.clone();
        let key_stop = stop.clone();
        let click_fallback = fallback.clone();
        let on_reset: Rc<dyn Fn(&mut App)> = Rc::new(on_reset);
        let key_reset = on_reset.clone();
        btn = btn
            .snapshot_focused(focus.is_focused(window))
            .track_focus(&focus)
            .border_color(if focused {
                palette.accent
            } else {
                palette.border
            })
            .text_color(palette.text_primary)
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
            .child(stop.probe());
    } else {
        btn = btn
            .border_color(palette.border)
            .text_color(palette.text_secondary)
            .opacity(0.45);
    }
    div().child(btn)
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

/// 0.27.5 borderless Edgeless settings group (`snapshotTitle` + live preview + `SettingRow`s).
pub(super) fn setting_group(
    title: &'static str,
    reset_btn: Div,
    preview: Div,
    rows: Vec<Div>,
    first: bool,
    palette: DesktopPalette,
) -> Div {
    let mut group = div().flex().flex_col().gap(px(14.0));
    if !first {
        group = group.pt(px(16.0));
    }
    group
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
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .child(title),
                        )
                        .child(reset_btn),
                )
                .child(preview),
        )
        .children(rows)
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
    let values: Rc<Vec<T>> = Rc::new(options.iter().map(|(_, _, v)| *v).collect());

    let (padding, gap, radius, pill_radius, height) = match variant {
        RadioVariant::Standard => (2.0_f32, 2.0_f32, 10.0_f32, 8.0_f32, 32.0_f32),
        RadioVariant::ShapeTabs => (0.0_f32, 4.0_f32, 8.0_f32, 8.0_f32, 28.0_f32),
    };

    let mut row = div()
        .id(id)
        .snapshot(snap.clone(), Some(MODAL_ID))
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
            .snapshot(child_snap(&snap, key), Some(MODAL_ID))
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

const SLIDER_TRACK_WIDTH: f32 = 204.0;
const SLIDER_HIT_HEIGHT: f32 = 28.0;
const SLIDER_NODE_HIT: f32 = 24.0;
const SLIDER_STEP_PX: f32 = 36.0;
const SLIDER_THUMB: f32 = 14.0;
const SLIDER_DOT: f32 = 8.0;
const SLIDER_KEYS: [&str; 6] = ["2", "4", "6", "8", "10", "12"];

fn line_width_index(current: f64) -> usize {
    BRUSH_LINE_WIDTHS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a - current).abs()).total_cmp(&((*b - current).abs())))
        .map_or(0, |(idx, _)| idx)
}

fn step_from_pointer(bounds: Bounds<Pixels>, x: Pixels) -> f64 {
    let left = f32::from(bounds.origin.x) + SLIDER_NODE_HIT * 0.5;
    let span = (f32::from(bounds.size.width) - SLIDER_NODE_HIT).max(1.0);
    let frac = ((f32::from(x) - left) / span).clamp(0.0, 1.0);
    let idx = (frac * (BRUSH_LINE_WIDTHS.len() - 1) as f32).round() as usize;
    BRUSH_LINE_WIDTHS[idx.min(BRUSH_LINE_WIDTHS.len() - 1)]
}

/// 0.27.5 discrete step `Slider` (`2..=12px`, 6 step nodes + thumb + value readout).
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
        .snapshot(snap.clone(), Some(MODAL_ID))
        .snapshot_text(readout.clone())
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

    // 6 discrete clickable step nodes (integer-aligned 24x28 hit targets with 8px dots)
    for (idx, (&width, &key)) in BRUSH_LINE_WIDTHS.iter().zip(SLIDER_KEYS.iter()).enumerate() {
        let dot_color = if idx <= selected_idx {
            active_color
        } else {
            track_color
        };
        let mut node = div()
            .id((id, idx))
            .snapshot(child_snap(&snap, key), Some(MODAL_ID))
            .snapshot_text(format!("{key}px"))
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

    let mut val = div()
        .w(px(36.0))
        .flex()
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .child(readout);
    val.style().justify_content = Some(ui::JustifyContent::FlexEnd);
    let mut row = div().w(px(CONTROL_WIDTH)).flex_shrink(0.0);
    row.style().max_size.width = Some(ui::relative(1.0).into());
    let row = row
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(track)
        .child(val);
    if disabled { row.opacity(0.45) } else { row }
}
