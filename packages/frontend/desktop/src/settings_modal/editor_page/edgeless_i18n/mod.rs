//! Localized UI copy for the Edgeless default property settings across 9 languages.

mod cjk;
mod european;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    #[derive(Clone, Copy)]
    pub(super) struct EdgelessStrings {
        pub section_title: str,
        pub reset_all: str,
        pub reset: str,
        pub default_theme_title: str,
        pub default_theme_desc: str,
        pub default_theme_specified: str,
        pub default_theme_dark: str,
        pub default_theme_light: str,
        pub default_theme_auto: str,
        pub scroll_zoom_title: str,
        pub scroll_zoom_desc: str,

        pub note_title: str,
        pub note_background: str,
        pub note_corners: str,
        pub note_shadow: str,
        pub note_border: str,
        pub note_border_thickness: str,
        pub border_solid: str,
        pub border_dash: str,
        pub border_none: str,
        pub corners: [str; 5],
        pub shadows: [str; 6],

        pub text_title: str,
        pub text_color: str,
        pub text_font_family: str,
        pub text_font_style: str,
        pub text_font_weight: str,
        pub text_alignment: str,
        pub style_normal: str,
        pub style_italic: str,
        pub weights: [str; 5],
        pub align_left: str,
        pub align_center: str,
        pub align_right: str,

        pub frame_title: str,
        pub frame_background: str,

        pub pen_title: str,
        pub pen_color: str,
        pub pen_thickness: str,

        pub mindmap_title: str,
        pub mindmap_style: str,
        pub mindmap_styles: [str; 4],
        pub mindmap_layout: str,
        pub layout_left: str,
        pub layout_radial: str,
        pub layout_right: str,

        pub shape_title: str,
        pub shape_names: [str; 5],
        pub shape_style: str,
        pub style_general: str,
        pub style_scribbled: str,
        pub shape_fill_color: str,
        pub shape_border_color: str,
        pub shape_border_style: str,
        pub shape_border_thickness: str,
        pub shape_text_color: str,
        pub shape_font_size: str,

        pub connector_title: str,
        pub connector_color: str,
        pub connector_shape: str,
        pub connector_elbowed: str,
        pub connector_curve: str,
        pub connector_straight: str,
        pub connector_start_endpoint: str,
        pub connector_end_endpoint: str,
        pub endpoints: [str; 5],
        pub connector_label: str,

        pub preview_sample_text: str,
        pub preview_note_title: str,
        pub preview_frame_label: str,
    }
}

pub(super) const EN: EdgelessStrings = EdgelessStrings {
    section_title: "Edgeless",
    reset_all: "Reset all",
    reset: "Reset",
    default_theme_title: "Edgeless default theme",
    default_theme_desc: "Set edgeless default color scheme.",
    default_theme_specified: "Specified by current color mode",
    default_theme_dark: "Dark",
    default_theme_light: "Light",
    default_theme_auto: "Auto",
    scroll_zoom_title: "Scroll wheel zoom",
    scroll_zoom_desc: "Use the scroll wheel to zoom in and out.",

    note_title: "Note",
    note_background: "Background",
    note_corners: "Corners",
    note_shadow: "Shadow style",
    note_border: "Border style",
    note_border_thickness: "Border thickness",
    border_solid: "Solid",
    border_dash: "Dash",
    border_none: "None",
    corners: ["None", "Small", "Medium", "Large", "Huge"],
    shadows: ["None", "Box", "Sticker", "Paper", "Float", "Film"],

    text_title: "Text",
    text_color: "Text color",
    text_font_family: "Font family",
    text_font_style: "Font style",
    text_font_weight: "Font weight",
    text_alignment: "Text alignment",
    style_normal: "Normal",
    style_italic: "Italic",
    weights: ["Light", "Regular", "Medium", "SemiBold", "Bold"],
    align_left: "Left",
    align_center: "Center",
    align_right: "Right",

    frame_title: "Frame",
    frame_background: "Background",

    pen_title: "Pen",
    pen_color: "Color",
    pen_thickness: "Thickness",

    mindmap_title: "Mind Map",
    mindmap_style: "Style",
    mindmap_styles: ["Style 1", "Style 2", "Style 3", "Style 4"],
    mindmap_layout: "Layout",
    layout_left: "Left",
    layout_radial: "Radial",
    layout_right: "Right",

    shape_title: "Shape",
    shape_names: [
        "Square",
        "Ellipse",
        "Diamond",
        "Triangle",
        "Rounded Rectangle",
    ],
    shape_style: "Style",
    style_general: "General",
    style_scribbled: "Scribbled",
    shape_fill_color: "Fill color",
    shape_border_color: "Border color",
    shape_border_style: "Border style",
    shape_border_thickness: "Border thickness",
    shape_text_color: "Text color",
    shape_font_size: "Font size",

    connector_title: "Connector",
    connector_color: "Color",
    connector_shape: "Connector shape",
    connector_elbowed: "Elbowed",
    connector_curve: "Curve",
    connector_straight: "Straight",
    connector_start_endpoint: "Start endpoint",
    connector_end_endpoint: "End endpoint",
    endpoints: ["None", "Arrow", "Triangle", "Circle", "Diamond"],
    connector_label: "Label",

    preview_sample_text: "Edgeless text",
    preview_note_title: "Note",
    preview_frame_label: "Frame",
};

pub(super) fn edgeless_strings_for(language_code: &str) -> &'static EdgelessStrings {
    static TABLES: LocaleCache<EdgelessStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language_code),
        &EN,
        edgeless_strings_pool,
        EdgelessStrings::decode,
    )
}

fn edgeless_strings_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::ZhHans => cjk::ZH_HANS,
        Locale::ZhHant => cjk::ZH_HANT,
        Locale::Ja => cjk::JA,
        Locale::Ko => cjk::KO,
        Locale::Fr => european::FR,
        Locale::De => european::DE,
        Locale::Es => european::ES,
        Locale::PtBr => european::PT_BR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{assert_pools, locale_code};

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            EdgelessStrings::named_texts,
            edgeless_strings_pool,
            EdgelessStrings::decode,
            |locale| edgeless_strings_for(locale_code(locale)),
            &[],
        );
    }
}
