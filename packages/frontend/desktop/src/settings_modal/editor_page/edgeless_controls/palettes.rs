//! Shared palettes, option tables, snapshot IDs, key helpers, and the group focus anchor
//! of the `Settings -> Editor -> Edgeless` controls.

use std::{cell::RefCell, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::{
    edgeless::{
        BRUSH_LINE_WIDTHS, EdgelessColor, PaletteSwatch,
        defaults::{FontFamily, FontStyle, FontWeight as EdgelessFontWeight, TextAlign},
    },
    theme::PlaygroundTheme,
};
use ui::{App, Window};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::FocusStop;

/// Standard 0.27.5 right-column control width (`menuTrigger`, `RadioGroup`, `Slider`).
pub(crate) const CONTROL_WIDTH: f32 = 250.0;

pub(crate) const STROKE_SHORT_PALETTES: [PaletteSwatch; 9] = [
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

pub(crate) const FRAME_FILL_PALETTES: [PaletteSwatch; 10] = [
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

pub(crate) const SHAPE_FILL_PALETTES: [PaletteSwatch; 12] = [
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

pub(crate) const SHAPE_TEXT_SHORT_PALETTES: [PaletteSwatch; 10] = [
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

pub(crate) const TEXT_FONTS: [(&str, &str, FontFamily); 7] = [
    ("inter", "Inter", FontFamily::Inter),
    ("poppins", "Poppins", FontFamily::Poppins),
    ("satoshi", "Satoshi", FontFamily::Satoshi),
    ("kalam", "Kalam", FontFamily::Kalam),
    ("lora", "Lora", FontFamily::Lora),
    ("bebas_neue", "BebasNeue", FontFamily::BebasNeue),
    ("orelega_one", "OrelegaOne", FontFamily::OrelegaOne),
];

pub(crate) const SHAPE_FONT_SIZES: [(&str, &str, f64); 6] = [
    ("16", "16px", 16.0),
    ("20", "20px", 20.0),
    ("24", "24px", 24.0),
    ("32", "32px", 32.0),
    ("40", "40px", 40.0),
    ("64", "64px", 64.0),
];

pub(crate) fn font_style_opts(locale: Locale) -> [(&'static str, &'static str, FontStyle); 2] {
    [
        (
            "normal",
            Key::SettingsEdgelessStyleNormal.t(locale),
            FontStyle::Normal,
        ),
        (
            "italic",
            Key::SettingsEdgelessStyleItalic.t(locale),
            FontStyle::Italic,
        ),
    ]
}

pub(crate) fn font_weight_opts(
    locale: Locale,
) -> [(&'static str, &'static str, EdgelessFontWeight); 5] {
    [
        (
            "300",
            Key::SettingsEdgelessWeightsLight.t(locale),
            EdgelessFontWeight::Light,
        ),
        (
            "400",
            Key::SettingsEdgelessWeightsRegular.t(locale),
            EdgelessFontWeight::Regular,
        ),
        (
            "500",
            Key::SettingsEdgelessWeightsMedium.t(locale),
            EdgelessFontWeight::Medium,
        ),
        (
            "600",
            Key::SettingsEdgelessWeightsSemibold.t(locale),
            EdgelessFontWeight::SemiBold,
        ),
        (
            "700",
            Key::SettingsEdgelessWeightsBold.t(locale),
            EdgelessFontWeight::Bold,
        ),
    ]
}

pub(crate) fn text_align_opts(locale: Locale) -> [(&'static str, &'static str, TextAlign); 3] {
    [
        (
            "left",
            Key::SettingsEdgelessAlignLeft.t(locale),
            TextAlign::Left,
        ),
        (
            "center",
            Key::SettingsEdgelessAlignCenter.t(locale),
            TextAlign::Center,
        ),
        (
            "right",
            Key::SettingsEdgelessAlignRight.t(locale),
            TextAlign::Right,
        ),
    ]
}

/// Captures the first focusable control of a settings group so activating its `Reset` button
/// (which becomes disabled on reset) moves focus cleanly into that group.
#[derive(Clone, Default)]
pub(crate) struct CardFocusAnchor(Rc<RefCell<Option<FocusStop>>>);

impl CardFocusAnchor {
    pub(crate) fn record(&self, stop: &FocusStop) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(stop.clone());
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, app: &mut App) {
        if let Some(target) = self.0.borrow().as_ref() {
            target.reveal(window);
            window.focus(&target.handle, app);
            window.refresh();
        }
    }
}

pub(crate) fn color_matches_swatch(color: &EdgelessColor, swatch: PaletteSwatch) -> bool {
    *color == EdgelessColor::from(swatch.to_color_value())
}

pub(crate) fn playground_theme(mode: ThemeMode) -> PlaygroundTheme {
    match mode {
        ThemeMode::Light => PlaygroundTheme::Light,
        ThemeMode::Dark => PlaygroundTheme::Dark,
    }
}

pub(super) fn is_activate_key(event: &ui::KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space")
        && !event.keystroke.modifiers.modified()
}

pub(super) fn radio_nav_index(key: &str, selected_idx: usize, len: usize) -> Option<usize> {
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
pub(crate) fn child_snap(parent: &ui::SnapshotId, suffix: &str) -> ui::SnapshotId {
    ui::snap_id!("{}.{suffix}", ui::SharedString::from(parent.clone()))
}

#[inline(always)]
pub(crate) fn child_snap_lower(parent: &ui::SnapshotId, suffix: &str) -> ui::SnapshotId {
    ui::snap_id!(
        "{}.{}",
        ui::SharedString::from(parent.clone()),
        suffix.to_ascii_lowercase()
    )
}

pub(super) fn line_width_index(current: f64) -> usize {
    BRUSH_LINE_WIDTHS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a - current).abs()).total_cmp(&((*b - current).abs())))
        .map_or(0, |(idx, _)| idx)
}
