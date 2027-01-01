//! Metadata, labels, and keyboard shortcut badges for edgeless toolbar and zoom controls.

use std::borrow::Cow;

use ui::OperatingSystem;

use crate::i18n::{Key, Locale};

/// Owner bar for an active hover tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TooltipOwner {
    Toolbar,
    Zoom,
}

/// Interactive button target across the edgeless toolbar, subpanels, and zoom controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ChromeHoverTarget {
    Tool(usize),
    RegionTool(&'static str),
    QuickMore,
    SeniorPrev,
    SeniorNext,
    Shape(usize),
    Pen(bool),
    BrushSwatch(usize),
    BrushWidth(usize),
    Zoom(usize),
}

impl ChromeHoverTarget {
    /// Return `(label, shortcut_badge, owner)` for this target under the current brush/highlighter mode.
    pub(super) fn tooltip_spec(
        self,
        highlighter: bool,
        brush_widths: &[f64],
        os: OperatingSystem,
        locale: Locale,
    ) -> Option<(Cow<'static, str>, Option<&'static str>, TooltipOwner)> {
        let apple = matches!(os, OperatingSystem::Mac | OperatingSystem::Ios);
        match self {
            Self::Tool(i) => TOOL_SPECS.get(i).map(|s| {
                let (label, shortcut) = if s.id == "brush" && highlighter {
                    (
                        Key::EditorEdgelessToolbarToolHighlighter,
                        Some(if apple { "⇧ P" } else { "Shift+P" }),
                    )
                } else {
                    (s.label, s.shortcut)
                };
                (
                    Cow::Borrowed(label.t(locale)),
                    shortcut,
                    TooltipOwner::Toolbar,
                )
            }),
            Self::RegionTool(_) => None,
            Self::QuickMore => Some((
                Cow::Borrowed(Key::EditorCommonMore.t(locale)),
                None,
                TooltipOwner::Toolbar,
            )),
            Self::SeniorPrev | Self::SeniorNext => None,
            Self::Pen(highlighter) => Some((
                Cow::Borrowed(pen_label(highlighter).t(locale)),
                Some(if !highlighter {
                    "P"
                } else if apple {
                    "⇧ P"
                } else {
                    "Shift+P"
                }),
                TooltipOwner::Toolbar,
            )),
            Self::Shape(i) => SHAPE_SPECS.get(i).map(|s| {
                (
                    Cow::Borrowed(s.label.t(locale)),
                    s.shortcut,
                    TooltipOwner::Toolbar,
                )
            }),
            Self::BrushSwatch(i) => BRUSH_TOOL_SWATCH_SPECS.get(i).map(|(_, _, label)| {
                let tool = pen_label(highlighter).t(locale);
                (
                    Cow::Owned(crate::i18n::editor_edgeless_toolbar_brush_swatch(
                        locale,
                        &tool,
                        &label.t(locale),
                    )),
                    None,
                    TooltipOwner::Toolbar,
                )
            }),
            Self::BrushWidth(i) => brush_widths.get(i).map(|w| {
                (
                    Cow::Owned(format!("{}px", *w as i32)),
                    None,
                    TooltipOwner::Toolbar,
                )
            }),
            Self::Zoom(i) => ZOOM_SPECS.get(i).map(|s| {
                let shortcut = if apple { s.apple_shortcut } else { s.shortcut };
                (
                    Cow::Borrowed(s.label.t(locale)),
                    Some(shortcut),
                    TooltipOwner::Zoom,
                )
            }),
        }
    }
}

/// Tooltip text of the pen button in the active brush mode.
fn pen_label(highlighter: bool) -> Key {
    if highlighter {
        Key::EditorEdgelessToolbarToolHighlighter
    } else {
        Key::EditorEdgelessToolbarToolPen
    }
}

/// Metadata describing a primary creation-bar tool button and its hover tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ToolButtonSpec {
    pub(super) id: &'static str,
    pub(super) label: Key,
    pub(super) shortcut: Option<&'static str>,
}

/// Ordered creation-bar tool specs matching BlockSuite 0.27.5.
pub(super) const TOOL_SPECS: [ToolButtonSpec; super::TOOL_COUNT] = [
    ToolButtonSpec {
        id: "select",
        label: Key::EditorEdgelessToolbarToolSelect,
        shortcut: Some("V"),
    },
    ToolButtonSpec {
        id: "hand",
        label: Key::EditorEdgelessToolbarToolHand,
        shortcut: Some("H"),
    },
    ToolButtonSpec {
        id: "note",
        label: Key::EditorEdgelessToolbarToolNote,
        shortcut: Some("N"),
    },
    ToolButtonSpec {
        id: "shape",
        label: Key::EditorEdgelessToolbarToolShape,
        shortcut: Some("S"),
    },
    ToolButtonSpec {
        id: "connector",
        label: Key::EditorEdgelessToolbarToolConnector,
        shortcut: Some("C"),
    },
    ToolButtonSpec {
        id: "brush",
        label: Key::EditorEdgelessToolbarToolPen,
        shortcut: Some("P"),
    },
    ToolButtonSpec {
        id: "eraser",
        label: Key::EditorEdgelessToolbarToolEraser,
        shortcut: Some("E"),
    },
    ToolButtonSpec {
        id: "text",
        label: Key::EditorEdgelessToolbarToolText,
        shortcut: Some("T"),
    },
    ToolButtonSpec {
        id: "frame",
        label: Key::EditorEdgelessToolbarToolFrame,
        shortcut: Some("F"),
    },
    ToolButtonSpec {
        id: "mindmap",
        label: Key::EditorEdgelessToolbarToolOthers,
        shortcut: None,
    },
    ToolButtonSpec {
        id: "link",
        label: Key::EditorEdgelessToolbarToolLink,
        shortcut: Some("@"),
    },
    ToolButtonSpec {
        id: "present",
        label: Key::EditorEdgelessToolbarToolPresent,
        shortcut: None,
    },
];

/// Metadata describing a shape sub-picker preset button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShapePresetSpec {
    pub(super) id: &'static str,
    pub(super) label: Key,
    pub(super) shortcut: Option<&'static str>,
}

/// Ordered shape presets matching BlockSuite `ShapeMenuConfig`.
pub(super) const SHAPE_SPECS: [ShapePresetSpec; 5] = [
    ShapePresetSpec {
        id: "rect",
        label: Key::EditorEdgelessToolbarShapeSquare,
        shortcut: None,
    },
    ShapePresetSpec {
        id: "ellipse",
        label: Key::EditorEdgelessToolbarShapeEllipse,
        shortcut: None,
    },
    ShapePresetSpec {
        id: "diamond",
        label: Key::EditorEdgelessToolbarShapeDiamond,
        shortcut: None,
    },
    ShapePresetSpec {
        id: "triangle",
        label: Key::EditorEdgelessToolbarShapeTriangle,
        shortcut: None,
    },
    ShapePresetSpec {
        id: "rounded_rect",
        label: Key::EditorEdgelessToolbarShapeRoundedRectangle,
        shortcut: None,
    },
];

/// Brush and highlighter swatch specs `(id_suffix, css_token, label)`.
pub(crate) const BRUSH_TOOL_SWATCH_SPECS: [(&str, &str, Key); 10] = [
    (
        "red",
        "--affine-v2-edgeless-palette-medium-redMedium",
        Key::EditorEdgelessColorRed,
    ),
    (
        "orange",
        "--affine-v2-edgeless-palette-medium-orangeMedium",
        Key::EditorEdgelessColorOrange,
    ),
    (
        "yellow",
        "--affine-v2-edgeless-palette-medium-yellowMedium",
        Key::EditorEdgelessColorYellow,
    ),
    (
        "green",
        "--affine-v2-edgeless-palette-medium-greenMedium",
        Key::EditorEdgelessColorGreen,
    ),
    (
        "blue",
        "--affine-v2-edgeless-palette-medium-blueMedium",
        Key::EditorEdgelessColorBlue,
    ),
    (
        "purple",
        "--affine-v2-edgeless-palette-medium-purpleMedium",
        Key::EditorEdgelessColorPurple,
    ),
    (
        "magenta",
        "--affine-v2-edgeless-palette-medium-magentaMedium",
        Key::EditorEdgelessColorMagenta,
    ),
    (
        "grey",
        "--affine-v2-edgeless-palette-medium-greyMedium",
        Key::EditorEdgelessColorGrey,
    ),
    (
        "black",
        "--affine-v2-edgeless-palette-black",
        Key::EditorEdgelessColorBlack,
    ),
    (
        "white",
        "--affine-v2-edgeless-palette-white",
        Key::EditorEdgelessColorWhite,
    ),
];

/// Metadata describing a zoom toolbar button and its hover tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ZoomButtonSpec {
    pub(super) id: &'static str,
    pub(super) label: Key,
    pub(super) apple_shortcut: &'static str,
    pub(super) shortcut: &'static str,
}

/// Ordered zoom toolbar buttons matching BlockSuite `EdgelessZoomToolbar`.
pub(super) const ZOOM_SPECS: [ZoomButtonSpec; 4] = [
    ZoomButtonSpec {
        id: "fit",
        label: Key::EditorEdgelessZoomFitToScreen,
        apple_shortcut: "⌥ 1",
        shortcut: "Alt+1",
    },
    ZoomButtonSpec {
        id: "out",
        label: Key::EditorEdgelessZoomZoomOut,
        apple_shortcut: "⌘ -",
        shortcut: "Ctrl+-",
    },
    ZoomButtonSpec {
        id: "reset",
        label: Key::EditorEdgelessZoomResetZoom,
        apple_shortcut: "⌥ 0",
        shortcut: "Alt+0",
    },
    ZoomButtonSpec {
        id: "in",
        label: Key::EditorEdgelessZoomZoomIn,
        apple_shortcut: "⌘ +",
        shortcut: "Ctrl++",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighter_shortcut_follows_host_platform() {
        for (os, expected) in [
            (OperatingSystem::Mac, "⇧ P"),
            (OperatingSystem::Ios, "⇧ P"),
            (OperatingSystem::Linux, "Shift+P"),
            (OperatingSystem::Windows, "Shift+P"),
            (OperatingSystem::Android, "Shift+P"),
        ] {
            assert_eq!(
                ChromeHoverTarget::Pen(true).tooltip_spec(false, &[], os, Locale::En),
                Some((
                    Cow::Borrowed("Highlighter"),
                    Some(expected),
                    TooltipOwner::Toolbar
                ))
            );
        }
    }
}
