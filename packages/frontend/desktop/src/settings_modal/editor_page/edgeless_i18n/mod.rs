//! Localized UI copy for the Edgeless default property settings across 9 languages.

mod cjk;
mod european;

use crate::i18n::Locale;

#[derive(Clone, Copy)]
pub(super) struct EdgelessStrings {
    pub section_title: &'static str,
    pub reset_all: &'static str,
    pub reset: &'static str,

    pub note_title: &'static str,
    pub note_background: &'static str,
    pub note_corners: &'static str,
    pub note_shadow: &'static str,
    pub note_border: &'static str,
    pub note_border_thickness: &'static str,
    pub border_solid: &'static str,
    pub border_dash: &'static str,
    pub border_none: &'static str,
    pub corners: [&'static str; 5],
    pub shadows: [&'static str; 6],

    pub text_title: &'static str,
    pub text_color: &'static str,
    pub text_font_family: &'static str,
    pub text_font_style: &'static str,
    pub text_font_weight: &'static str,
    pub text_alignment: &'static str,
    pub style_normal: &'static str,
    pub style_italic: &'static str,
    pub weights: [&'static str; 5],
    pub align_left: &'static str,
    pub align_center: &'static str,
    pub align_right: &'static str,

    pub frame_title: &'static str,
    pub frame_background: &'static str,

    pub pen_title: &'static str,
    pub pen_color: &'static str,
    pub pen_thickness: &'static str,

    pub mindmap_title: &'static str,
    pub mindmap_style: &'static str,
    pub mindmap_styles: [&'static str; 4],
    pub mindmap_layout: &'static str,
    pub layout_left: &'static str,
    pub layout_radial: &'static str,
    pub layout_right: &'static str,

    pub shape_title: &'static str,
    pub shape_names: [&'static str; 5],
    pub shape_style: &'static str,
    pub style_general: &'static str,
    pub style_scribbled: &'static str,
    pub shape_fill_color: &'static str,
    pub shape_border_color: &'static str,
    pub shape_border_style: &'static str,
    pub shape_border_thickness: &'static str,
    pub shape_text_color: &'static str,
    pub shape_font_size: &'static str,

    pub connector_title: &'static str,
    pub connector_color: &'static str,
    pub connector_shape: &'static str,
    pub connector_elbowed: &'static str,
    pub connector_curve: &'static str,
    pub connector_straight: &'static str,
    pub connector_start_endpoint: &'static str,
    pub connector_end_endpoint: &'static str,
    pub endpoints: [&'static str; 5],
    pub connector_label: &'static str,

    pub preview_sample_text: &'static str,
    pub preview_note_title: &'static str,
    pub preview_frame_label: &'static str,
}

pub(super) const EN: EdgelessStrings = EdgelessStrings {
    section_title: "Edgeless",
    reset_all: "Reset all",
    reset: "Reset",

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
    match Locale::parse(language_code) {
        Locale::ZhHans => &cjk::ZH_HANS,
        Locale::ZhHant => &cjk::ZH_HANT,
        Locale::Ja => &cjk::JA,
        Locale::Ko => &cjk::KO,
        Locale::Fr => &european::FR,
        Locale::De => &european::DE,
        Locale::Es => &european::ES,
        Locale::PtBr => &european::PT_BR,
        _ => &EN,
    }
}
