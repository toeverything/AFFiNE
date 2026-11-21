//! Canonical tag indicator color parsing, `--affine-palette-line-*` mapping, and default
//! tag palette aligned with AFFiNE Web (`packages/frontend/core/src/modules/tag/`).

/// Nine-color default palette used when creating tags without an explicit color
/// (`TagService.tagColors` in `packages/frontend/core/src/modules/tag/service/tag.ts`).
pub const DEFAULT_TAG_COLORS: [&str; 9] = [
    "var(--affine-palette-line-red)",
    "var(--affine-palette-line-magenta)",
    "var(--affine-palette-line-orange)",
    "var(--affine-palette-line-yellow)",
    "var(--affine-palette-line-green)",
    "var(--affine-palette-line-teal)",
    "var(--affine-palette-line-blue)",
    "var(--affine-palette-line-purple)",
    "var(--affine-palette-line-grey)",
];

/// Pick a deterministic default tag color from the 9-color palette.
#[must_use]
pub fn default_tag_color(index: usize) -> &'static str {
    DEFAULT_TAG_COLORS[index % DEFAULT_TAG_COLORS.len()]
}

/// Parsed tag indicator color: either a literal `#rrggbb` RGB or a CSS token name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TagDotColor<'a> {
    Rgb(u32),
    Token(&'a str),
}

/// Map `--affine-tag-*` and `--affine-v2-chip-label-*` (or `--affine-chip-label-*`)
/// token names to their saturated `--affine-palette-line-*` token names, matching
/// `databaseTagColorToAffineLabel` in `packages/frontend/core/src/modules/tag/entities/utils.ts`.
#[must_use]
pub fn database_tag_color_to_palette_line(token: &str) -> &str {
    match token {
        "--affine-tag-red" | "--affine-v2-chip-label-red" | "--affine-chip-label-red" => {
            "--affine-palette-line-red"
        }
        "--affine-tag-teal" | "--affine-v2-chip-label-teal" | "--affine-chip-label-teal" => {
            "--affine-palette-line-teal"
        }
        "--affine-tag-blue" | "--affine-v2-chip-label-blue" | "--affine-chip-label-blue" => {
            "--affine-palette-line-blue"
        }
        "--affine-tag-yellow" | "--affine-v2-chip-label-yellow" | "--affine-chip-label-yellow" => {
            "--affine-palette-line-yellow"
        }
        // JS `utils.ts` maps `--affine-tag-pink` and `--affine-v2-chip-label-magenta` to
        // `--affine-palette-line-magenta`; `--affine-tag-magenta` / `--affine-chip-label-*`
        // are accepted as legacy/compat aliases.
        "--affine-tag-pink"
        | "--affine-tag-magenta"
        | "--affine-v2-chip-label-magenta"
        | "--affine-chip-label-magenta" => "--affine-palette-line-magenta",
        "--affine-tag-white" | "--affine-v2-chip-label-white" | "--affine-chip-label-white" => {
            "--affine-palette-line-white"
        }
        "--affine-tag-gray"
        | "--affine-tag-grey"
        | "--affine-v2-chip-label-grey"
        | "--affine-v2-chip-label-gray"
        | "--affine-chip-label-grey"
        | "--affine-chip-label-gray" => "--affine-palette-line-grey",
        "--affine-tag-orange" | "--affine-v2-chip-label-orange" | "--affine-chip-label-orange" => {
            "--affine-palette-line-orange"
        }
        "--affine-tag-purple" | "--affine-v2-chip-label-purple" | "--affine-chip-label-purple" => {
            "--affine-palette-line-purple"
        }
        "--affine-tag-green" | "--affine-v2-chip-label-green" | "--affine-chip-label-green" => {
            "--affine-palette-line-green"
        }
        _ => token,
    }
}

/// Parse a stored workspace tag color (`#RGB`, `#RRGGBB`, `var(--...)`, or bare `--...`) into
/// either an RGB integer or the mapped `--affine-palette-line-*` token name.
#[must_use]
pub fn parse_tag_dot_color(raw: &str) -> Option<TagDotColor<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_rgb(hex).map(TagDotColor::Rgb);
    }
    let token = trimmed
        .strip_prefix("var(")
        .and_then(|inner| inner.strip_suffix(')'))
        .map_or(trimmed, str::trim);
    if token.is_empty() {
        return None;
    }
    Some(TagDotColor::Token(database_tag_color_to_palette_line(
        token,
    )))
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let mut bytes = hex.bytes().map(|b| {
                let nib = match b {
                    b'0'..=b'9' => b - b'0',
                    b'a'..=b'f' => b - b'a' + 10,
                    b'A'..=b'F' => b - b'A' + 10,
                    _ => return None,
                };
                Some(u32::from((nib << 4) | nib))
            });
            let r = bytes.next()??;
            let g = bytes.next()??;
            let b = bytes.next()??;
            Some((r << 16) | (g << 8) | b)
        }
        6 => u32::from_str_radix(hex, 16).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn maps_every_legacy_and_v2_tag_token_to_palette_line() {
        for (raw, expected) in [
            ("var(--affine-tag-red)", "--affine-palette-line-red"),
            ("--affine-tag-red", "--affine-palette-line-red"),
            (
                "var(--affine-v2-chip-label-red)",
                "--affine-palette-line-red",
            ),
            ("var(--affine-chip-label-red)", "--affine-palette-line-red"),
            ("var(--affine-tag-orange)", "--affine-palette-line-orange"),
            (
                "var(--affine-v2-chip-label-orange)",
                "--affine-palette-line-orange",
            ),
            ("var(--affine-tag-yellow)", "--affine-palette-line-yellow"),
            (
                "var(--affine-v2-chip-label-yellow)",
                "--affine-palette-line-yellow",
            ),
            ("var(--affine-tag-green)", "--affine-palette-line-green"),
            (
                "var(--affine-v2-chip-label-green)",
                "--affine-palette-line-green",
            ),
            ("var(--affine-tag-teal)", "--affine-palette-line-teal"),
            (
                "var(--affine-v2-chip-label-teal)",
                "--affine-palette-line-teal",
            ),
            ("var(--affine-tag-blue)", "--affine-palette-line-blue"),
            (
                "var(--affine-v2-chip-label-blue)",
                "--affine-palette-line-blue",
            ),
            ("var(--affine-tag-purple)", "--affine-palette-line-purple"),
            (
                "var(--affine-v2-chip-label-purple)",
                "--affine-palette-line-purple",
            ),
            ("var(--affine-tag-pink)", "--affine-palette-line-magenta"),
            ("var(--affine-tag-magenta)", "--affine-palette-line-magenta"),
            (
                "var(--affine-v2-chip-label-magenta)",
                "--affine-palette-line-magenta",
            ),
            ("var(--affine-tag-gray)", "--affine-palette-line-grey"),
            ("var(--affine-tag-grey)", "--affine-palette-line-grey"),
            (
                "var(--affine-v2-chip-label-grey)",
                "--affine-palette-line-grey",
            ),
            (
                "var(--affine-v2-chip-label-gray)",
                "--affine-palette-line-grey",
            ),
            ("var(--affine-tag-white)", "--affine-palette-line-white"),
            (
                "var(--affine-v2-chip-label-white)",
                "--affine-palette-line-white",
            ),
            (
                "var(--affine-palette-line-purple)",
                "--affine-palette-line-purple",
            ),
            (
                "  var( --affine-tag-purple )  ",
                "--affine-palette-line-purple",
            ),
            ("var(--unknown-token)", "--unknown-token"),
        ] {
            assert_eq!(
                parse_tag_dot_color(raw),
                Some(TagDotColor::Token(expected)),
                "{raw}"
            );
        }
    }

    #[test]
    fn parses_hex_and_rejects_empty_or_malformed_inputs() {
        assert_eq!(
            parse_tag_dot_color("#17aC09"),
            Some(TagDotColor::Rgb(0x17ac09))
        );
        assert_eq!(
            parse_tag_dot_color("#abc"),
            Some(TagDotColor::Rgb(0xaabbcc))
        );
        assert_eq!(
            parse_tag_dot_color("  #F0A "),
            Some(TagDotColor::Rgb(0xff00aa))
        );
        for invalid in [
            "", "   ", "var()", "var(  )", "#", "#12", "#12345", "#+12345", "#gggggg",
        ] {
            assert_eq!(parse_tag_dot_color(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn default_tag_colors_cycle_across_all_nine_js_palette_line_colors() {
        let picked: Vec<&str> = (0..9).map(default_tag_color).collect();
        let unique: BTreeSet<&str> = picked.iter().copied().collect();
        assert_eq!(unique.len(), 9);
        assert_eq!(default_tag_color(9), default_tag_color(0));
    }
}
