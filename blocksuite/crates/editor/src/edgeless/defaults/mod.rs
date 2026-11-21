//! Default style properties of new Edgeless elements.
//!
//! [`EdgelessDefaults`] has the keys and field shapes of BlockSuite `0.27.5` `NodePropsSchema`
//! (the node part of `EditorSettingSchema`), so a host can store it as the editor setting.
//! [`EdgelessProps`] merges the properties used last in this session over these settings,
//! like `EditPropsStore.lastProps$`: recent > setting > default.

mod merge;
mod props;
mod wire;

use blocksuite_playground_doc::read::{ColorValue, ConnectorMode, MindmapLayoutType, MindmapStyle};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::{BRUSH_LINE_WIDTHS, HIGHLIGHTER_LINE_WIDTHS, ShapePreset};

pub use props::EdgelessProps;

/// A BlockSuite `Color`: one value, `{ normal }`, or a `{ dark, light }` pair.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EdgelessColor {
    Single(String),
    Themed { dark: String, light: String },
    Normal { normal: String },
}

impl EdgelessColor {
    pub fn single(value: &str) -> Self {
        Self::Single(value.to_owned())
    }

    pub fn themed(dark: &str, light: &str) -> Self {
        Self::Themed {
            dark: dark.to_owned(),
            light: light.to_owned(),
        }
    }

    fn theme_pair(&self) -> (&str, &str) {
        match self {
            Self::Single(value) | Self::Normal { normal: value } => {
                (value.as_str(), value.as_str())
            }
            Self::Themed { dark, light } => (dark.as_str(), light.as_str()),
        }
    }

    /// The color as the read side models it, for painting.
    pub fn to_color_value(&self) -> ColorValue {
        match self {
            Self::Single(value) | Self::Normal { normal: value } => {
                ColorValue::Single(value.clone())
            }
            Self::Themed { dark, light } => ColorValue::Themed {
                light: light.clone(),
                dark: dark.clone(),
            },
        }
    }
}

impl PartialEq for EdgelessColor {
    fn eq(&self, other: &Self) -> bool {
        let (ad, al) = self.theme_pair();
        let (bd, bl) = other.theme_pair();
        ad.eq_ignore_ascii_case(bd) && al.eq_ignore_ascii_case(bl)
    }
}

impl Eq for EdgelessColor {}

impl From<ColorValue> for EdgelessColor {
    fn from(value: ColorValue) -> Self {
        match value {
            ColorValue::Single(raw) => Self::Single(raw),
            ColorValue::Themed { light, dark } => Self::Themed { dark, light },
        }
    }
}

macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $wire:literal),+ $(,)? } default $default:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $wire)] $variant),+
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }
    };
}

wire_enum!(
    /// `StrokeStyle` (`model/src/consts/note.ts`).
    StrokeStyle { Solid = "solid", Dash = "dash", None = "none" } default Solid
);
wire_enum!(
    /// `FontFamily` (`model/src/consts/text.ts`).
    FontFamily {
        BebasNeue = "blocksuite:surface:BebasNeue",
        Inter = "blocksuite:surface:Inter",
        Kalam = "blocksuite:surface:Kalam",
        Lora = "blocksuite:surface:Lora",
        OrelegaOne = "blocksuite:surface:OrelegaOne",
        Poppins = "blocksuite:surface:Poppins",
        Satoshi = "blocksuite:surface:Satoshi",
    } default Inter
);
wire_enum!(
    /// `FontWeight` (`model/src/consts/text.ts`).
    FontWeight {
        Light = "300",
        Regular = "400",
        Medium = "500",
        SemiBold = "600",
        Bold = "700",
    } default Regular
);
wire_enum!(
    /// `FontStyle` (`model/src/consts/text.ts`).
    FontStyle { Normal = "normal", Italic = "italic" } default Normal
);
wire_enum!(
    /// `TextAlign` (`model/src/consts/text.ts`).
    TextAlign { Left = "left", Center = "center", Right = "right" } default Left
);
wire_enum!(
    /// `TextVerticalAlign` (`model/src/consts/text.ts`).
    TextVerticalAlign { Top = "top", Center = "center", Bottom = "bottom" } default Center
);
wire_enum!(
    /// `ShapeStyle` (`model/src/consts/shape.ts`).
    ShapeStyle { General = "General", Scribbled = "Scribbled" } default General
);
wire_enum!(
    /// `PointStyle` of a connector endpoint (`model/src/consts/connector.ts`).
    PointStyle {
        None = "None",
        Arrow = "Arrow",
        Triangle = "Triangle",
        Circle = "Circle",
        Diamond = "Diamond",
    } default None
);
wire_enum!(
    /// `NoteShadow` (`model/src/consts/note.ts`).
    NoteShadow {
        None = "",
        Box = "--affine-note-shadow-box",
        Sticker = "--affine-note-shadow-sticker",
        Paper = "--affine-note-shadow-paper",
        Float = "--affine-note-shadow-float",
        Film = "--affine-note-shadow-film",
    } default Box
);
wire_enum!(
    /// `NoteDisplayMode` (`model/src/consts/note.ts`).
    NoteDisplayMode {
        DocAndEdgeless = "both",
        DocOnly = "doc",
        EdgelessOnly = "edgeless",
    } default EdgelessOnly
);

/// A `LineWidth` enum value (`2`, `4`, ... `12`) of a brush or a connector.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct LineWidth(f64);

impl LineWidth {
    pub const TWO: Self = Self(2.0);
    pub const FOUR: Self = Self(4.0);

    pub fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for LineWidth {
    type Error = String;

    fn try_from(value: f64) -> Result<Self, String> {
        BRUSH_LINE_WIDTHS
            .contains(&value)
            .then_some(Self(value))
            .ok_or_else(|| format!("{value} is not a line width"))
    }
}

impl From<LineWidth> for f64 {
    fn from(value: LineWidth) -> Self {
        value.0
    }
}

/// A highlighter line width from `HIGHLIGHTER_LINE_WIDTHS`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct HighlighterWidth(f64);

impl HighlighterWidth {
    pub fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for HighlighterWidth {
    type Error = String;

    fn try_from(value: f64) -> Result<Self, String> {
        HIGHLIGHTER_LINE_WIDTHS
            .contains(&value)
            .then_some(Self(value))
            .ok_or_else(|| format!("{value} is not a highlighter width"))
    }
}

impl From<HighlighterWidth> for f64 {
    fn from(value: HighlighterWidth) -> Self {
        value.0
    }
}

fn black() -> EdgelessColor {
    EdgelessColor::themed("#ffffff", "#000000")
}

fn yellow() -> EdgelessColor {
    EdgelessColor::themed("#fcd34d", "#fcd34d")
}

/// `labelStyle` of a connector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyleProps {
    pub color: EdgelessColor,
    pub font_size: f64,
    pub font_family: FontFamily,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub text_align: TextAlign,
}

/// `connector` (`ConnectorSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorProps {
    pub front_endpoint_style: PointStyle,
    pub rear_endpoint_style: PointStyle,
    pub stroke: EdgelessColor,
    pub stroke_style: StrokeStyle,
    pub stroke_width: LineWidth,
    pub rough: bool,
    #[serde(with = "wire::connector_mode")]
    pub mode: ConnectorMode,
    pub label_style: TextStyleProps,
}

impl Default for ConnectorProps {
    fn default() -> Self {
        Self {
            front_endpoint_style: PointStyle::None,
            rear_endpoint_style: PointStyle::Arrow,
            stroke: EdgelessColor::themed("#929292", "#929292"),
            stroke_style: StrokeStyle::Solid,
            stroke_width: LineWidth::TWO,
            rough: false,
            mode: ConnectorMode::Curve,
            label_style: TextStyleProps {
                color: black(),
                font_size: 16.0,
                font_family: FontFamily::Inter,
                font_weight: FontWeight::Regular,
                font_style: FontStyle::Normal,
                text_align: TextAlign::Center,
            },
        }
    }
}

/// `brush` (`BrushSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrushProps {
    pub color: EdgelessColor,
    pub line_width: LineWidth,
}

impl Default for BrushProps {
    fn default() -> Self {
        Self {
            color: black(),
            line_width: LineWidth::FOUR,
        }
    }
}

/// `highlighter` (`HighlighterSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HighlighterProps {
    pub color: EdgelessColor,
    pub line_width: HighlighterWidth,
}

impl Default for HighlighterProps {
    fn default() -> Self {
        Self {
            // `DefaultTheme.hightlighterColor`: `Medium.Blue` at 30 % alpha.
            color: EdgelessColor::single("#84cfff4d"),
            line_width: HighlighterWidth(22.0),
        }
    }
}

/// `text` (`TextSchema`), the surface text element.
pub type TextProps = TextStyleProps;

fn default_text() -> TextProps {
    TextStyleProps {
        color: black(),
        font_size: 24.0,
        font_family: FontFamily::Inter,
        font_weight: FontWeight::Regular,
        font_style: FontStyle::Normal,
        text_align: TextAlign::Left,
    }
}

/// `mindmap` (`MindmapSchema`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MindmapProps {
    #[serde(with = "wire::mindmap_layout")]
    pub layout_type: MindmapLayoutType,
    #[serde(with = "wire::mindmap_style")]
    pub style: MindmapStyle,
}

/// `affine:edgeless-text` (`EdgelessTextZodSchema`, which has no `fontSize`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgelessTextProps {
    pub color: EdgelessColor,
    pub font_family: FontFamily,
    pub font_style: FontStyle,
    pub font_weight: FontWeight,
    pub text_align: TextAlign,
}

impl Default for EdgelessTextProps {
    fn default() -> Self {
        Self {
            color: black(),
            font_family: FontFamily::Inter,
            font_style: FontStyle::Normal,
            font_weight: FontWeight::Regular,
            text_align: TextAlign::Left,
        }
    }
}

/// `edgeless.style` of a note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteStyleProps {
    pub border_radius: f64,
    pub border_size: f64,
    pub border_style: StrokeStyle,
    pub shadow_type: NoteShadow,
}

/// `edgeless` of a note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteEdgelessProps {
    pub style: NoteStyleProps,
}

/// `affine:note` (`NoteZodSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteProps {
    pub background: EdgelessColor,
    pub display_mode: NoteDisplayMode,
    pub edgeless: NoteEdgelessProps,
}

impl Default for NoteProps {
    fn default() -> Self {
        Self {
            background: EdgelessColor::themed("#252525", "#ffffff"),
            display_mode: NoteDisplayMode::EdgelessOnly,
            edgeless: NoteEdgelessProps {
                style: NoteStyleProps {
                    border_radius: 8.0,
                    border_size: 4.0,
                    border_style: StrokeStyle::None,
                    shadow_type: NoteShadow::Box,
                },
            },
        }
    }
}

/// `affine:frame` (`FrameZodSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameProps {
    pub background: EdgelessColor,
}

impl Default for FrameProps {
    fn default() -> Self {
        Self {
            background: EdgelessColor::single("transparent"),
        }
    }
}

/// `shape:<name>` (`ShapeSchema`, `RoundedShapeSchema`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeProps {
    pub color: EdgelessColor,
    pub fill_color: EdgelessColor,
    pub stroke_color: EdgelessColor,
    pub stroke_style: StrokeStyle,
    pub stroke_width: f64,
    pub shape_style: ShapeStyle,
    pub filled: bool,
    pub radius: f64,
    pub font_size: f64,
    pub font_family: FontFamily,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub text_align: TextAlign,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_horizontal_align: Option<TextAlign>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_vertical_align: Option<TextVerticalAlign>,
    pub roughness: f64,
}

impl ShapeProps {
    fn with_radius(radius: f64) -> Self {
        Self {
            color: EdgelessColor::single("#000000"),
            fill_color: yellow(),
            stroke_color: yellow(),
            stroke_style: StrokeStyle::Solid,
            stroke_width: 2.0,
            shape_style: ShapeStyle::General,
            filled: true,
            radius,
            font_size: 20.0,
            font_family: FontFamily::Inter,
            font_weight: FontWeight::Regular,
            font_style: FontStyle::Normal,
            text_align: TextAlign::Center,
            text_horizontal_align: None,
            text_vertical_align: None,
            roughness: blocksuite_playground_doc::schema::DEFAULT_ROUGHNESS,
        }
    }
}

impl Default for ShapeProps {
    fn default() -> Self {
        Self::with_radius(0.0)
    }
}

/// A key of [`EdgelessDefaults`], as `getLastPropsKey` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgelessPropsKey {
    Connector,
    Brush,
    Highlighter,
    Text,
    Mindmap,
    EdgelessText,
    Note,
    Frame,
    Shape(ShapePreset),
}

impl EdgelessPropsKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connector => "connector",
            Self::Brush => "brush",
            Self::Highlighter => "highlighter",
            Self::Text => "text",
            Self::Mindmap => "mindmap",
            Self::EdgelessText => "affine:edgeless-text",
            Self::Note => "affine:note",
            Self::Frame => "affine:frame",
            Self::Shape(ShapePreset::Rect) => "shape:rect",
            Self::Shape(ShapePreset::Ellipse) => "shape:ellipse",
            Self::Shape(ShapePreset::Diamond) => "shape:diamond",
            Self::Shape(ShapePreset::Triangle) => "shape:triangle",
            Self::Shape(ShapePreset::RoundedRect) => "shape:roundedRect",
        }
    }

    /// The key of a surface element type or block flavour with these wire properties
    /// (`getLastPropsKey`): a `rect` shape with a radius is a `roundedRect`.
    pub fn for_model(model_type: &str, shape_type: Option<&str>, radius: f64) -> Option<Self> {
        Some(match model_type {
            "shape" => Self::Shape(match shape_type? {
                "rect" if radius > 0.0 => ShapePreset::RoundedRect,
                "rect" => ShapePreset::Rect,
                "ellipse" => ShapePreset::Ellipse,
                "diamond" => ShapePreset::Diamond,
                "triangle" => ShapePreset::Triangle,
                _ => return None,
            }),
            "connector" => Self::Connector,
            "brush" => Self::Brush,
            "highlighter" => Self::Highlighter,
            "text" => Self::Text,
            "mindmap" => Self::Mindmap,
            "affine:edgeless-text" => Self::EdgelessText,
            "affine:note" => Self::Note,
            "affine:frame" => Self::Frame,
            _ => return None,
        })
    }
}

macro_rules! edgeless_defaults {
    ($($field:ident: $ty:ty = $key:literal => $default:expr),+ $(,)?) => {
        /// Default properties of new Edgeless elements by `NodePropsSchema` key.
        #[derive(Clone, Debug, PartialEq, Serialize)]
        pub struct EdgelessDefaults {
            $(#[serde(rename = $key)] pub $field: $ty),+
        }

        impl Default for EdgelessDefaults {
            fn default() -> Self {
                Self { $($field: $default),+ }
            }
        }

        impl EdgelessDefaults {
            /// These defaults with the valid leaves of `patch` applied. A leaf that is
            /// unknown or fails its group's schema keeps the current value.
            pub fn patched(&self, patch: &Value) -> Self {
                Self {
                    $($field: match patch.get($key) {
                        Some(group) => merge::patch_leaves(&self.$field, group),
                        None => self.$field.clone(),
                    }),+
                }
            }
        }
    };
}

edgeless_defaults! {
    connector: ConnectorProps = "connector" => ConnectorProps::default(),
    brush: BrushProps = "brush" => BrushProps::default(),
    highlighter: HighlighterProps = "highlighter" => HighlighterProps::default(),
    text: TextProps = "text" => default_text(),
    mindmap: MindmapProps = "mindmap" => MindmapProps::default(),
    edgeless_text: EdgelessTextProps = "affine:edgeless-text" => EdgelessTextProps::default(),
    note: NoteProps = "affine:note" => NoteProps::default(),
    frame: FrameProps = "affine:frame" => FrameProps::default(),
    shape_diamond: ShapeProps = "shape:diamond" => ShapeProps::default(),
    shape_ellipse: ShapeProps = "shape:ellipse" => ShapeProps::default(),
    shape_rect: ShapeProps = "shape:rect" => ShapeProps::default(),
    shape_triangle: ShapeProps = "shape:triangle" => ShapeProps::default(),
    shape_rounded_rect: ShapeProps = "shape:roundedRect" => ShapeProps::with_radius(0.1),
}

impl EdgelessDefaults {
    pub fn shape(&self, preset: ShapePreset) -> &ShapeProps {
        match preset {
            ShapePreset::Rect => &self.shape_rect,
            ShapePreset::Ellipse => &self.shape_ellipse,
            ShapePreset::Diamond => &self.shape_diamond,
            ShapePreset::Triangle => &self.shape_triangle,
            ShapePreset::RoundedRect => &self.shape_rounded_rect,
        }
    }

    pub fn shape_mut(&mut self, preset: ShapePreset) -> &mut ShapeProps {
        match preset {
            ShapePreset::Rect => &mut self.shape_rect,
            ShapePreset::Ellipse => &mut self.shape_ellipse,
            ShapePreset::Diamond => &mut self.shape_diamond,
            ShapePreset::Triangle => &mut self.shape_triangle,
            ShapePreset::RoundedRect => &mut self.shape_rounded_rect,
        }
    }

    /// JSON object containing only the leaves that differ from [`EdgelessDefaults::default`].
    pub fn diff_json(&self) -> Value {
        let Ok(current) = serde_json::to_value(self) else {
            return Value::Object(serde_json::Map::new());
        };
        let Ok(base) = serde_json::to_value(Self::default()) else {
            return Value::Object(serde_json::Map::new());
        };
        wire::diff_object(&current, &base).unwrap_or_else(|| Value::Object(serde_json::Map::new()))
    }

    /// The JSON of one group.
    pub fn group_json(&self, key: EdgelessPropsKey) -> Value {
        serde_json::to_value(self)
            .ok()
            .and_then(|mut all| all.get_mut(key.as_str()).map(Value::take))
            .unwrap_or(Value::Null)
    }

    /// The wire properties a new element of `key` needs on top of what the document schema
    /// writes for it: each leaf whose value differs from [`EdgelessDefaults::default`], as a
    /// path below the element (`["edgeless", "style", "shadowType"]` for a note) and the
    /// value. Surface element groups compare whole top-level values, so `labelStyle` stays
    /// one plain object. Keys in `skip` are written by the element spec itself.
    pub fn creation_overrides(
        &self,
        key: EdgelessPropsKey,
        skip: &[&str],
    ) -> Vec<(Vec<String>, Value)> {
        let nested = matches!(key, EdgelessPropsKey::Note);
        let mut out = Vec::new();
        wire::diff(
            &self.group_json(key),
            &Self::default().group_json(key),
            nested,
            &mut Vec::new(),
            &mut out,
        );
        out.retain(|(path, _)| path.first().is_none_or(|k| !skip.contains(&k.as_str())));
        out
    }
}

impl<'de> Deserialize<'de> for EdgelessDefaults {
    /// Never fails on a JSON value: missing, unknown, or invalid leaves fall back to the
    /// default, so older or newer stored settings still load.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Ok(Self::default().patched(&value))
    }
}

/// Extract container-level typography and alignment for an `affine:edgeless-text` block.
pub(crate) fn edgeless_text_container_style(
    node: &blocksuite_playground_doc::read::BlockNode,
) -> crate::block_flow::ContainerTextStyle {
    let font_family = node
        .props
        .get("prop:fontFamily")
        .and_then(Value::as_str)
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| crate::surface::parse_css_font_stack(raw).0);
    let font_weight = node.props.get("prop:fontWeight").and_then(|value| {
        value
            .as_str()
            .and_then(|raw| raw.trim().parse::<f32>().ok())
            .or_else(|| value.as_f64().map(|n| n as f32))
            .filter(|w| w.is_finite() && *w > 0.0)
    });
    let italic = node
        .props
        .get("prop:fontStyle")
        .and_then(Value::as_str)
        .is_some_and(|raw| raw.eq_ignore_ascii_case("italic"));
    let default_align = node
        .props
        .get("prop:textAlign")
        .and_then(Value::as_str)
        .and_then(|raw| match raw {
            "left" => Some(blocksuite_playground_doc::read::TextAlign::Left),
            "center" => Some(blocksuite_playground_doc::read::TextAlign::Center),
            "right" => Some(blocksuite_playground_doc::read::TextAlign::Right),
            _ => None,
        });
    crate::block_flow::ContainerTextStyle {
        font_family,
        font_weight,
        italic,
        default_align,
    }
}

/// Apply container-level color, typography, and alignment of an `affine:edgeless-text` block.
pub(crate) fn apply_edgeless_text_style(
    flow: &mut crate::block_flow::BlockFlow,
    node: &blocksuite_playground_doc::read::BlockNode,
    theme: crate::theme::PlaygroundTheme,
) {
    flow.text_color_override = super::canvas::edgeless_text_color_override(node, theme);
    flow.container_text_style = edgeless_text_container_style(node);
}

/// Measure natural content width of an auto-width `affine:edgeless-text` block.
pub(crate) fn measure_edgeless_text_width(
    node: &blocksuite_playground_doc::read::BlockNode,
    input: &crate::block_flow::FlowInput<'_>,
    window: &ui::Window,
) -> f32 {
    let mut flow = crate::block_flow::BlockFlow::new();
    apply_edgeless_text_style(&mut flow, node, input.theme);
    let measured = flow.layout_nodes(&node.children, input, window);
    measured
        .blocks
        .iter()
        .filter_map(|b| {
            b.body
                .text
                .as_ref()
                .map(|t| b.x + t.x + t.layout.natural_width())
        })
        .fold(0.0_f32, f32::max)
}

#[cfg(test)]
mod tests;
