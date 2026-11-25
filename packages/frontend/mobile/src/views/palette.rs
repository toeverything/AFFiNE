//! Theme color palette of the mobile shell, resolved from the `ui-tokens` light and dark themes.

use ui::{Hsla, hsla};
use ui_tokens::{DARK_THEME, LIGHT_THEME, Rgba, ThemeMode};

/// Resolved theme color palette for the mobile shell.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MobilePalette {
    pub bg_canvas: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_pill: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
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
    let primary_bg = rgba_to_hsla(tokens.background_primary);
    let secondary_bg = rgba_to_hsla(tokens.background_secondary);
    let primary_text = rgba_to_hsla(tokens.text_primary);
    let secondary_text = rgba_to_hsla(tokens.text_secondary);
    let border = rgba_to_hsla(tokens.border);
    let accent = hsla(0.58, 0.85, 0.52, 1.0);
    let (bg_canvas, bg_surface, bg_elevated, bg_pill, accent_soft, danger, danger_soft, scrim) =
        match mode {
            ThemeMode::Light => (
                secondary_bg,
                primary_bg,
                primary_bg,
                hsla(0.0, 0.0, 0.93, 1.0),
                hsla(0.58, 0.85, 0.52, 0.12),
                hsla(0.0, 0.78, 0.52, 1.0),
                hsla(0.0, 0.78, 0.52, 0.12),
                hsla(0.0, 0.0, 0.0, 0.36),
            ),
            ThemeMode::Dark => (
                hsla(0.62, 0.08, 0.09, 1.0),
                hsla(0.62, 0.07, 0.13, 1.0),
                hsla(0.62, 0.07, 0.16, 1.0),
                hsla(0.62, 0.07, 0.21, 1.0),
                hsla(0.58, 0.85, 0.60, 0.18),
                hsla(0.0, 0.78, 0.62, 1.0),
                hsla(0.0, 0.78, 0.62, 0.18),
                hsla(0.0, 0.0, 0.0, 0.55),
            ),
        };
    let text_subtle = match mode {
        ThemeMode::Light => hsla(0.69, 0.04, 0.39, 1.0),
        ThemeMode::Dark => hsla(0.62, 0.05, 0.66, 1.0),
    };
    MobilePalette {
        bg_canvas,
        bg_surface,
        bg_elevated,
        bg_pill,
        text_primary: primary_text,
        text_secondary: secondary_text,
        text_muted: secondary_text,
        text_subtle,
        border,
        accent,
        accent_soft,
        danger,
        danger_soft,
        scrim,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            bits(rgba_to_hsla(LIGHT_THEME.background_primary))
        );
        assert_eq!(bits(ui::white()), bits(hsla(0.0, 0.0, 1.0, 1.0)));
    }
}
