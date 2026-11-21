//! Metadata, labels, and keyboard shortcut badges for edgeless toolbar and zoom controls.

use std::borrow::Cow;

use ui::OperatingSystem;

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
    ) -> Option<(Cow<'static, str>, Option<&'static str>, TooltipOwner)> {
        let apple = matches!(os, OperatingSystem::Mac | OperatingSystem::Ios);
        match self {
            Self::Tool(i) => TOOL_SPECS.get(i).map(|s| {
                let (label, shortcut) = if s.id == "brush" && highlighter {
                    ("Highlighter", Some(if apple { "⇧ P" } else { "Shift+P" }))
                } else {
                    (s.label, s.shortcut)
                };
                (Cow::Borrowed(label), shortcut, TooltipOwner::Toolbar)
            }),
            Self::Pen(highlighter) => Some((
                Cow::Borrowed(if highlighter { "Highlighter" } else { "Pen" }),
                Some(if !highlighter {
                    "P"
                } else if apple {
                    "⇧ P"
                } else {
                    "Shift+P"
                }),
                TooltipOwner::Toolbar,
            )),
            Self::Shape(i) => SHAPE_SPECS
                .get(i)
                .map(|s| (Cow::Borrowed(s.label), s.shortcut, TooltipOwner::Toolbar)),
            Self::BrushSwatch(i) => BRUSH_TOOL_SWATCH_SPECS.get(i).map(|(_, _, label)| {
                let prefix = if highlighter { "Highlighter" } else { "Pen" };
                (
                    Cow::Owned(format!("{prefix}: {label}")),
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
                (Cow::Borrowed(s.label), Some(shortcut), TooltipOwner::Zoom)
            }),
        }
    }
}

/// Metadata describing a primary creation-bar tool button and its hover tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ToolButtonSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) shortcut: Option<&'static str>,
}

/// Ordered creation-bar tool specs matching BlockSuite 0.27.5.
pub(super) const TOOL_SPECS: [ToolButtonSpec; super::TOOL_COUNT] = [
    ToolButtonSpec {
        id: "select",
        label: "Select",
        shortcut: Some("V"),
    },
    ToolButtonSpec {
        id: "hand",
        label: "Hand",
        shortcut: Some("H"),
    },
    ToolButtonSpec {
        id: "note",
        label: "Note",
        shortcut: Some("N"),
    },
    ToolButtonSpec {
        id: "shape",
        label: "Shape",
        shortcut: Some("S"),
    },
    ToolButtonSpec {
        id: "connector",
        label: "Connector",
        shortcut: Some("C"),
    },
    ToolButtonSpec {
        id: "brush",
        label: "Pen",
        shortcut: Some("P"),
    },
    ToolButtonSpec {
        id: "eraser",
        label: "Eraser",
        shortcut: Some("E"),
    },
    ToolButtonSpec {
        id: "text",
        label: "Text",
        shortcut: Some("T"),
    },
    ToolButtonSpec {
        id: "frame",
        label: "Frame",
        shortcut: Some("F"),
    },
    ToolButtonSpec {
        id: "mindmap",
        label: "Others",
        shortcut: None,
    },
    ToolButtonSpec {
        id: "link",
        label: "Link",
        shortcut: Some("@"),
    },
    ToolButtonSpec {
        id: "present",
        label: "Present",
        shortcut: None,
    },
];

/// Metadata describing a shape sub-picker preset button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShapePresetSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) shortcut: Option<&'static str>,
}

/// Ordered shape presets matching BlockSuite `ShapeMenuConfig`.
pub(super) const SHAPE_SPECS: [ShapePresetSpec; 5] = [
    ShapePresetSpec {
        id: "rect",
        label: "Square",
        shortcut: None,
    },
    ShapePresetSpec {
        id: "ellipse",
        label: "Ellipse",
        shortcut: None,
    },
    ShapePresetSpec {
        id: "diamond",
        label: "Diamond",
        shortcut: None,
    },
    ShapePresetSpec {
        id: "triangle",
        label: "Triangle",
        shortcut: None,
    },
    ShapePresetSpec {
        id: "rounded_rect",
        label: "Rounded rectangle",
        shortcut: None,
    },
];

/// Brush and highlighter swatch specs `(id_suffix, css_token, label)`.
pub(crate) const BRUSH_TOOL_SWATCH_SPECS: [(&str, &str, &str); 10] = [
    (
        "red",
        "--affine-v2-edgeless-palette-medium-redMedium",
        "Red",
    ),
    (
        "orange",
        "--affine-v2-edgeless-palette-medium-orangeMedium",
        "Orange",
    ),
    (
        "yellow",
        "--affine-v2-edgeless-palette-medium-yellowMedium",
        "Yellow",
    ),
    (
        "green",
        "--affine-v2-edgeless-palette-medium-greenMedium",
        "Green",
    ),
    (
        "blue",
        "--affine-v2-edgeless-palette-medium-blueMedium",
        "Blue",
    ),
    (
        "purple",
        "--affine-v2-edgeless-palette-medium-purpleMedium",
        "Purple",
    ),
    (
        "magenta",
        "--affine-v2-edgeless-palette-medium-magentaMedium",
        "Magenta",
    ),
    (
        "grey",
        "--affine-v2-edgeless-palette-medium-greyMedium",
        "Grey",
    ),
    ("black", "--affine-v2-edgeless-palette-black", "Black"),
    ("white", "--affine-v2-edgeless-palette-white", "White"),
];

/// Metadata describing a zoom toolbar button and its hover tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ZoomButtonSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) apple_shortcut: &'static str,
    pub(super) shortcut: &'static str,
}

/// Ordered zoom toolbar buttons matching BlockSuite `EdgelessZoomToolbar`.
pub(super) const ZOOM_SPECS: [ZoomButtonSpec; 4] = [
    ZoomButtonSpec {
        id: "fit",
        label: "Fit to screen",
        apple_shortcut: "⌥ 1",
        shortcut: "Alt+1",
    },
    ZoomButtonSpec {
        id: "out",
        label: "Zoom out",
        apple_shortcut: "⌘ -",
        shortcut: "Ctrl+-",
    },
    ZoomButtonSpec {
        id: "reset",
        label: "Reset zoom",
        apple_shortcut: "⌥ 0",
        shortcut: "Alt+0",
    },
    ZoomButtonSpec {
        id: "in",
        label: "Zoom in",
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
                ChromeHoverTarget::Pen(true).tooltip_spec(false, &[], os),
                Some((
                    Cow::Borrowed("Highlighter"),
                    Some(expected),
                    TooltipOwner::Toolbar
                ))
            );
        }
    }
}
