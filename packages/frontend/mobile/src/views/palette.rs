//! Theme color palette of the mobile shell, resolved from the `ui-tokens` light and dark themes.

use ui::Hsla;
use ui_tokens::{DARK_THEME, LIGHT_THEME, Rgba, ThemeMode};

/// Resolved theme color palette for the mobile shell.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MobilePalette {
    pub mode: ThemeMode,
    pub bg_canvas: Hsla,
    /// `layer/background/primary`, the color of the document page and its header.
    pub bg_primary: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_pill: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub border: Hsla,
    pub mobile_border: Hsla,
    pub icon_primary: Hsla,
    pub icon_tertiary: Hsla,
    pub tab_active: Hsla,
    pub tab_default: Hsla,
    pub tab_indicator: Hsla,
    pub accent: Hsla,
    /// `--affine-blue-600`, the color of a checked checkbox icon.
    pub checkbox_checked: Hsla,
    /// `--affine-v2-toast-iconState-regular`, the fill of an incomplete progress bar.
    pub progress_fill: Hsla,
    /// `--affine-v2-status-success`, the fill of a completed (100%) progress bar.
    pub progress_complete: Hsla,
    /// `--affine-primary-color`, the color of a switch that is on.
    pub primary: Hsla,
    /// `--affine-toggle-disable-background-color`, the track of a switch that is off.
    pub toggle_off: Hsla,
    /// `--affine-toggle-circle-background-color`, the knob of a switch.
    pub toggle_knob: Hsla,
    pub button_primary: Hsla,
    pub accent_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub scrim: Hsla,
}

fn rgba_to_hsla(c: Rgba) -> Hsla {
    ui::Rgba {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
    .into()
}

pub(crate) fn palette_for(mode: ThemeMode) -> MobilePalette {
    let tokens = match mode {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    };
    let color = |name, fallback| rgba_to_hsla(tokens.color(name).unwrap_or(fallback));
    let bg_canvas = color(
        "--affine-v2-layer-background-mobile-primary",
        tokens.background_primary,
    );
    let bg_primary = color(
        "--affine-v2-layer-background-primary",
        tokens.background_primary,
    );
    let bg_surface = color(
        "--affine-v2-layer-background-mobile-secondary",
        tokens.background_secondary,
    );
    let bg_pill = color(
        "--affine-v2-layer-background-mobile-tertiary",
        tokens.background_secondary,
    );
    let scrim = color(
        "--affine-v2-layer-background-mobile-modal",
        Rgba::new(0, 0, 0, 43),
    );
    let button_primary = color("--affine-v2-button-primary", tokens.link);
    let accent = color("--affine-v2-text-link", tokens.link);
    let danger = color("--affine-v2-text-error", Rgba::new(237, 63, 63, 255));
    let soft_alpha = if mode == ThemeMode::Dark { 0.18 } else { 0.12 };
    let primary_text = rgba_to_hsla(tokens.text_primary);
    let secondary_text = primary_text.opacity(0.7);
    let border = rgba_to_hsla(tokens.border);
    let mobile_border = color("--affine-v2-layer-insideBorder-border", tokens.border);
    let icon_primary = color("--affine-v2-icon-primary", tokens.text_primary);
    let icon_tertiary = color("--affine-v2-icon-tertiary", tokens.text_primary);
    let tab_active = color("--affine-v2-tab-fontColor-active", tokens.text_primary);
    let tab_default = color("--affine-v2-tab-fontColor-default", tokens.text_primary);
    let tab_indicator = color("--affine-v2-tab-divider-indicator", tokens.link);
    MobilePalette {
        mode,
        bg_canvas,
        bg_primary,
        bg_surface,
        bg_elevated: bg_surface,
        bg_pill,
        text_primary: primary_text,
        text_secondary: secondary_text,
        text_tertiary: color("--affine-v2-text-tertiary", tokens.text_primary),
        text_muted: secondary_text,
        text_subtle: secondary_text,
        border,
        mobile_border,
        icon_primary,
        icon_tertiary,
        tab_active,
        tab_default,
        tab_indicator,
        accent,
        checkbox_checked: color("--affine-blue-600", tokens.link),
        progress_fill: color("--affine-v2-toast-iconState-regular", tokens.link),
        progress_complete: color("--affine-v2-status-success", Rgba::new(68, 185, 49, 255)),
        primary: color("--affine-primary-color", tokens.link),
        toggle_off: color(
            "--affine-toggle-disable-background-color",
            Rgba::new(119, 117, 125, 255),
        ),
        toggle_knob: color(
            "--affine-toggle-circle-background-color",
            Rgba::new(255, 255, 255, 255),
        ),
        button_primary,
        accent_soft: accent.opacity(soft_alpha),
        danger,
        danger_soft: danger.opacity(soft_alpha),
        scrim,
    }
}

/// Color of a theme token, or `fallback` when the theme has none.
pub(crate) fn theme_color(mode: ThemeMode, css_var: &str, fallback: Rgba) -> Hsla {
    let tokens = match mode {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    };
    rgba_to_hsla(tokens.color(css_var).unwrap_or(fallback))
}

/// Box shadows of a theme shadow token (none when the theme has none).
pub(crate) fn theme_shadow(mode: ThemeMode, css_var: &str) -> Vec<ui::BoxShadow> {
    let tokens = match mode {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    };
    tokens
        .shadow(css_var)
        .into_iter()
        .flatten()
        .map(|layer| {
            ui::BoxShadow::new(
                ui::px(layer.offset_x),
                ui::px(layer.offset_y),
                ui::Rgba {
                    r: layer.r,
                    g: layer.g,
                    b: layer.b,
                    a: layer.a,
                }
                .into(),
            )
            .blur_radius(ui::px(layer.blur_radius))
            .spread_radius(ui::px(layer.spread_radius))
        })
        .collect()
}

impl MobilePalette {
    /// Resolve a workspace tag color string (`#RRGGBB`, `#RGB`, or `var(--...)`) into the
    /// vivid palette-line color used by the mobile tag dot indicator.
    pub(crate) fn tag_dot_color(&self, raw: Option<&str>) -> Hsla {
        use affine_client::domain::tag_color::{TagDotColor, parse_tag_dot_color};

        let tokens = match self.mode {
            ThemeMode::Light => &LIGHT_THEME,
            ThemeMode::Dark => &DARK_THEME,
        };
        let fallback = tokens
            .color("--affine-palette-line-blue")
            .unwrap_or(Rgba::new(79, 144, 255, 255));
        match raw.and_then(parse_tag_dot_color) {
            Some(TagDotColor::Rgb(rgb)) => rgba_to_hsla(Rgba::new(
                ((rgb >> 16) & 0xff) as u8,
                ((rgb >> 8) & 0xff) as u8,
                (rgb & 0xff) as u8,
                255,
            )),
            Some(TagDotColor::Token(name)) => rgba_to_hsla(tokens.color(name).unwrap_or(fallback)),
            None => rgba_to_hsla(fallback),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::hsla;

    fn bits(c: Hsla) -> [u32; 4] {
        [c.h, c.s, c.l, c.a].map(f32::to_bits)
    }

    #[test]
    fn typed_theme_fields_match_css_variable_lookups_in_both_themes() {
        for (mode, tokens) in [
            (ThemeMode::Light, &LIGHT_THEME),
            (ThemeMode::Dark, &DARK_THEME),
        ] {
            for (var, field) in [
                (
                    "--affine-background-primary-color",
                    tokens.background_primary,
                ),
                (
                    "--affine-background-secondary-color",
                    tokens.background_secondary,
                ),
                ("--affine-text-primary-color", tokens.text_primary),
                ("--affine-text-secondary-color", tokens.text_secondary),
                ("--affine-border-color", tokens.border),
            ] {
                let css = tokens
                    .color(var)
                    .unwrap_or_else(|| panic!("{mode:?} theme lacks {var}"));
                assert_eq!(
                    bits(rgba_to_hsla(css)),
                    bits(rgba_to_hsla(field)),
                    "{mode:?} {var}"
                );
            }
            let palette = palette_for(mode);
            assert_eq!(
                bits(palette.text_primary),
                bits(rgba_to_hsla(tokens.text_primary))
            );
            assert_eq!(bits(palette.border), bits(rgba_to_hsla(tokens.border)));
            for (field, var) in [
                (palette.checkbox_checked, "--affine-blue-600"),
                (palette.progress_fill, "--affine-v2-toast-iconState-regular"),
                (palette.progress_complete, "--affine-v2-status-success"),
                (
                    palette.toggle_off,
                    "--affine-toggle-disable-background-color",
                ),
                (
                    palette.toggle_knob,
                    "--affine-toggle-circle-background-color",
                ),
            ] {
                let css = tokens
                    .color(var)
                    .unwrap_or_else(|| panic!("{mode:?} theme lacks {var}"));
                assert_eq!(bits(field), bits(rgba_to_hsla(css)), "{mode:?} {var}");
            }
        }
        assert_eq!(
            bits(palette_for(ThemeMode::Light).bg_surface),
            bits(rgba_to_hsla(Rgba::new(255, 255, 255, 255)))
        );
        assert_eq!(bits(ui::white()), bits(hsla(0.0, 0.0, 1.0, 1.0)));

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(mode);
            let tokens = match mode {
                ThemeMode::Light => &LIGHT_THEME,
                ThemeMode::Dark => &DARK_THEME,
            };
            for (raw, line_token) in [
                ("var(--affine-tag-red)", "--affine-palette-line-red"),
                ("var(--affine-tag-orange)", "--affine-palette-line-orange"),
                ("var(--affine-tag-yellow)", "--affine-palette-line-yellow"),
                ("var(--affine-tag-green)", "--affine-palette-line-green"),
                ("var(--affine-tag-teal)", "--affine-palette-line-teal"),
                ("var(--affine-tag-blue)", "--affine-palette-line-blue"),
                ("var(--affine-tag-purple)", "--affine-palette-line-purple"),
                ("var(--affine-tag-pink)", "--affine-palette-line-magenta"),
                ("var(--affine-tag-magenta)", "--affine-palette-line-magenta"),
                ("var(--affine-tag-gray)", "--affine-palette-line-grey"),
                ("var(--affine-tag-grey)", "--affine-palette-line-grey"),
                ("var(--affine-tag-white)", "--affine-palette-line-white"),
                (
                    "var(--affine-v2-chip-label-purple)",
                    "--affine-palette-line-purple",
                ),
            ] {
                assert_eq!(
                    bits(palette.tag_dot_color(Some(raw))),
                    bits(rgba_to_hsla(tokens.color(line_token).unwrap())),
                    "{mode:?} {raw}"
                );
            }
            assert_eq!(
                bits(palette.tag_dot_color(Some("#1e96eb"))),
                bits(rgba_to_hsla(Rgba::new(0x1e, 0x96, 0xeb, 255)))
            );
            assert_eq!(
                bits(palette.tag_dot_color(Some("#abc"))),
                bits(rgba_to_hsla(Rgba::new(0xaa, 0xbb, 0xcc, 255)))
            );
        }
    }
}
