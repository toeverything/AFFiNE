//! Theme color palette of the mobile shell, resolved from the `ui-tokens` light and dark themes.

use ui::Hsla;
use ui_tokens::{DARK_THEME, LIGHT_THEME, Rgba, ThemeMode};

/// Resolved theme color palette for the mobile shell.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MobilePalette {
    pub mode: ThemeMode,
    pub bg_canvas: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_pill: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub border: Hsla,
    pub mobile_border: Hsla,
    pub icon_primary: Hsla,
    pub tab_active: Hsla,
    pub tab_default: Hsla,
    pub tab_indicator: Hsla,
    pub accent: Hsla,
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
    let tab_active = color("--affine-v2-tab-fontColor-active", tokens.text_primary);
    let tab_default = color("--affine-v2-tab-fontColor-default", tokens.text_primary);
    let tab_indicator = color("--affine-v2-tab-divider-indicator", tokens.link);
    MobilePalette {
        mode,
        bg_canvas,
        bg_surface,
        bg_elevated: bg_surface,
        bg_pill,
        text_primary: primary_text,
        text_secondary: secondary_text,
        text_muted: secondary_text,
        text_subtle: secondary_text,
        border,
        mobile_border,
        icon_primary,
        tab_active,
        tab_default,
        tab_indicator,
        accent,
        button_primary,
        accent_soft: accent.opacity(soft_alpha),
        danger,
        danger_soft: danger.opacity(soft_alpha),
        scrim,
    }
}

impl MobilePalette {
    /// Resolve a workspace tag color string (`#RRGGBB`, `#RGB`, or `var(--...)`) into the
    /// vivid palette-line color used by the mobile tag dot indicator.
    pub(crate) fn tag_dot_color(&self, raw: Option<&str>) -> Hsla {
        let tokens = match self.mode {
            ThemeMode::Light => &LIGHT_THEME,
            ThemeMode::Dark => &DARK_THEME,
        };
        let trimmed = raw.unwrap_or_default().trim();
        if let Some(hex) = trimmed.strip_prefix('#') {
            if let Some(rgba) = parse_hex_rgba(hex) {
                return rgba_to_hsla(rgba);
            }
        }
        let css_var = trimmed
            .strip_prefix("var(")
            .and_then(|s| s.strip_suffix(')'))
            .map_or(trimmed, str::trim);
        let mapped = match css_var {
            "--affine-tag-red" | "--affine-v2-chip-label-red" | "--affine-chip-label-red" => {
                "--affine-palette-line-red"
            }
            "--affine-tag-teal" | "--affine-v2-chip-label-teal" | "--affine-chip-label-teal" => {
                "--affine-palette-line-teal"
            }
            "--affine-tag-blue" | "--affine-v2-chip-label-blue" | "--affine-chip-label-blue" => {
                "--affine-palette-line-blue"
            }
            "--affine-tag-yellow"
            | "--affine-v2-chip-label-yellow"
            | "--affine-chip-label-yellow" => "--affine-palette-line-yellow",
            "--affine-tag-pink"
            | "--affine-v2-chip-label-magenta"
            | "--affine-chip-label-magenta" => "--affine-palette-line-magenta",
            "--affine-tag-white" | "--affine-v2-chip-label-white" | "--affine-chip-label-white" => {
                "--affine-palette-line-white"
            }
            "--affine-tag-gray" | "--affine-v2-chip-label-grey" | "--affine-chip-label-grey" => {
                "--affine-palette-line-grey"
            }
            "--affine-tag-orange"
            | "--affine-v2-chip-label-orange"
            | "--affine-chip-label-orange" => "--affine-palette-line-orange",
            "--affine-tag-purple"
            | "--affine-v2-chip-label-purple"
            | "--affine-chip-label-purple" => "--affine-palette-line-purple",
            "--affine-tag-green" | "--affine-v2-chip-label-green" | "--affine-chip-label-green" => {
                "--affine-palette-line-green"
            }
            other => other,
        };
        let fallback = tokens
            .color("--affine-palette-line-blue")
            .unwrap_or(Rgba::new(79, 144, 255, 255));
        rgba_to_hsla(tokens.color(mapped).unwrap_or(fallback))
    }
}

fn parse_hex_rgba(hex: &str) -> Option<Rgba> {
    match hex.len() {
        3 => {
            let mut b = hex
                .as_bytes()
                .iter()
                .map(|ch| u8::from_str_radix(std::str::from_utf8(&[*ch, *ch]).ok()?, 16).ok());
            Some(Rgba::new(b.next()??, b.next()??, b.next()??, 255))
        }
        6 => {
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            Some(Rgba::new(
                ((rgb >> 16) & 0xff) as u8,
                ((rgb >> 8) & 0xff) as u8,
                (rgb & 0xff) as u8,
                255,
            ))
        }
        _ => None,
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
        }
        assert_eq!(
            bits(palette_for(ThemeMode::Light).bg_surface),
            bits(rgba_to_hsla(Rgba::new(255, 255, 255, 255)))
        );
        assert_eq!(bits(ui::white()), bits(hsla(0.0, 0.0, 1.0, 1.0)));

        let light = palette_for(ThemeMode::Light);
        assert_eq!(
            bits(light.tag_dot_color(Some("var(--affine-tag-red)"))),
            bits(rgba_to_hsla(Rgba::new(237, 63, 63, 255)))
        );
        assert_eq!(
            bits(light.tag_dot_color(Some("#1e96eb"))),
            bits(rgba_to_hsla(Rgba::new(0x1e, 0x96, 0xeb, 255)))
        );
    }
}
