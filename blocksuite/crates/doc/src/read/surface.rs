//! Typed whiteboard surface elements decoded from `affine:surface` `prop:elements`.

use std::collections::BTreeMap;

use serde_json::Value as JsonValue;

use super::{RichText, TextAlign};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeType {
    Rect,
    Triangle,
    Ellipse,
    Diamond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrokeStyle {
    Solid,
    Dash,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeStyle {
    General,
    Scribbled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAlign {
    Top,
    Center,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointStyle {
    None,
    Arrow,
    Triangle,
    Circle,
    Diamond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorMode {
    Straight,
    Orthogonal,
    Curve,
}
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceElement {
    pub id: String,
    pub index: String,
    pub hidden: bool,
    pub locked_by_self: bool,
    pub seed: i32,
    pub rotate: f64,
    pub props: BTreeMap<String, JsonValue>,
    pub kind: SurfaceElementKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceShape {
    pub shape_type: ShapeType,
    pub radius: f64,
    pub xywh: [f64; 4],
    pub filled: bool,
    pub fill_color: ColorValue,
    pub stroke_color: ColorValue,
    pub stroke_width: f64,
    pub stroke_style: StrokeStyle,
    pub shape_style: ShapeStyle,
    pub roughness: f64,
    pub text: RichText,
    pub text_display: bool,
    pub color: ColorValue,
    pub font_family: String,
    pub font_size: f64,
    pub font_weight: String,
    pub font_style: String,
    pub text_align: TextAlign,
    pub text_vertical_align: VerticalAlign,
    pub padding: [f64; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorEndpoint {
    pub id: Option<String>,
    pub position: Option<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorLabelOffset {
    pub distance: f64,
    pub anchor: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorLabelConstraints {
    pub has_max_width: bool,
    pub max_width: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorLabelStyle {
    pub color: ColorValue,
    pub font_family: String,
    pub font_size: f64,
    pub font_weight: String,
    pub font_style: String,
    pub text_align: TextAlign,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceConnector {
    pub rough: bool,
    pub mode: ConnectorMode,
    pub source: ConnectorEndpoint,
    pub target: ConnectorEndpoint,
    pub stroke: ColorValue,
    pub stroke_width: f64,
    pub stroke_style: StrokeStyle,
    pub roughness: f64,
    pub front_endpoint_style: EndpointStyle,
    pub rear_endpoint_style: EndpointStyle,
    pub text: RichText,
    pub label_display: bool,
    pub label_xywh: Option<[f64; 4]>,
    pub label_offset: ConnectorLabelOffset,
    pub label_constraints: ConnectorLabelConstraints,
    pub label_style: ConnectorLabelStyle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceStroke {
    pub simulated_pressure: bool,
    pub points: Vec<[f64; 3]>,
    pub xywh: [f64; 4],
    pub color: ColorValue,
    pub line_width: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceText {
    pub xywh: [f64; 4],
    pub text: RichText,
    pub color: ColorValue,
    pub font_family: String,
    pub font_size: f64,
    pub font_weight: String,
    pub font_style: String,
    pub text_align: TextAlign,
    pub has_max_width: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ColorValue {
    Single(String),
    Themed { light: String, dark: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MindmapLayoutType {
    #[default]
    Right = 0,
    Left = 1,
    Balance = 2,
}

impl MindmapLayoutType {
    pub fn from_wire(v: Option<i64>) -> Self {
        match v {
            Some(1) => Self::Left,
            Some(2) => Self::Balance,
            _ => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MindmapStyle {
    #[default]
    One = 1,
    Two = 2,
    Three = 3,
    Four = 4,
}

impl MindmapStyle {
    pub fn from_wire(v: Option<i64>) -> Self {
        match v {
            Some(2) => Self::Two,
            Some(3) => Self::Three,
            Some(4) => Self::Four,
            _ => Self::One,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MindmapNodeDetail {
    pub index: String,
    pub parent: Option<String>,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceMindmap {
    pub layout_type: MindmapLayoutType,
    pub style: MindmapStyle,
    pub nodes: BTreeMap<String, MindmapNodeDetail>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceElementKind {
    Shape(SurfaceShape),
    Connector(SurfaceConnector),
    Brush(SurfaceStroke),
    Highlighter(SurfaceStroke),
    Text(SurfaceText),
    Group {
        title: RichText,
        children: Vec<String>,
    },
    Mindmap(SurfaceMindmap),
    Unknown {
        element_type: String,
    },
}

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while matches!(bytes.get(*pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        *pos += 1;
    }
}

fn parse_json_number(bytes: &[u8], s: &str, pos: &mut usize) -> Option<f64> {
    let start = *pos;
    if bytes.get(*pos) == Some(&b'-') {
        *pos += 1;
    }
    match bytes.get(*pos) {
        Some(b'0') => {
            *pos += 1;
            if matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                return None;
            }
        }
        Some(b'1'..=b'9') => {
            *pos += 1;
            while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                *pos += 1;
            }
        }
        _ => return None,
    }
    if bytes.get(*pos) == Some(&b'.') {
        *pos += 1;
        if !matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            return None;
        }
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }
    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos += 1;
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos += 1;
        }
        if !matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            return None;
        }
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }
    s.get(start..*pos)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

fn parse_json_f64_array<const N: usize>(s: &str) -> Option<[f64; N]> {
    let bytes = s.as_bytes();
    let mut pos = 0;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) != Some(&b'[') {
        return None;
    }
    pos += 1;
    skip_json_ws(bytes, &mut pos);
    let mut out = [0.0_f64; N];
    if N == 0 {
        if bytes.get(pos) != Some(&b']') {
            return None;
        }
        pos += 1;
        skip_json_ws(bytes, &mut pos);
        return (pos == bytes.len()).then_some(out);
    }
    for (idx, slot) in out.iter_mut().enumerate() {
        skip_json_ws(bytes, &mut pos);
        *slot = parse_json_number(bytes, s, &mut pos)?;
        skip_json_ws(bytes, &mut pos);
        let expected = if idx + 1 < N { b',' } else { b']' };
        if bytes.get(pos) != Some(&expected) {
            return None;
        }
        pos += 1;
    }
    skip_json_ws(bytes, &mut pos);
    (pos == bytes.len()).then_some(out)
}

fn coordinates<const N: usize>(value: &JsonValue) -> Option<[f64; N]> {
    match value {
        JsonValue::String(s) => parse_json_f64_array(s),
        JsonValue::Array(arr) if arr.len() == N => {
            let mut out = [0.0_f64; N];
            for (slot, item) in out.iter_mut().zip(arr.iter()) {
                *slot = item.as_f64()?;
            }
            Some(out)
        }
        _ => None,
    }
}

fn field_string(v: &JsonValue, key: &str, default: &str) -> String {
    v[key].as_str().unwrap_or(default).into()
}
fn field_number(v: &JsonValue, key: &str, default: f64) -> f64 {
    v[key].as_f64().filter(|n| n.is_finite()).unwrap_or(default)
}
fn json_exact_i64(v: &JsonValue) -> Option<i64> {
    v.as_i64().or_else(|| {
        v.as_f64().and_then(|n| {
            if n.is_finite() && n.fract() == 0.0 && n >= (i64::MIN as f64) && n < (i64::MAX as f64)
            {
                Some(n as i64)
            } else {
                None
            }
        })
    })
}
fn field_i32(v: &JsonValue, key: &str, default: i32) -> i32 {
    let value = &v[key];
    if let Some(n) = value.as_i64() {
        return i32::try_from(n).unwrap_or(default);
    }
    value
        .as_f64()
        .and_then(|n| {
            if n.is_finite() && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) {
                Some(n as i32)
            } else {
                None
            }
        })
        .unwrap_or(default)
}
fn color(value: &JsonValue, default: &str) -> ColorValue {
    if let (Some(light), Some(dark)) = (value["light"].as_str(), value["dark"].as_str()) {
        ColorValue::Themed {
            light: light.into(),
            dark: dark.into(),
        }
    } else {
        ColorValue::Single(
            value
                .as_str()
                .or_else(|| value["normal"].as_str())
                .unwrap_or(default)
                .into(),
        )
    }
}
fn endpoint(v: &JsonValue) -> ConnectorEndpoint {
    ConnectorEndpoint {
        id: v["id"].as_str().map(String::from),
        position: coordinates(&v["position"]),
    }
}
fn endpoint_style(v: &JsonValue, default: EndpointStyle) -> EndpointStyle {
    match v.as_str() {
        Some("None") => EndpointStyle::None,
        Some("Arrow") => EndpointStyle::Arrow,
        Some("Circle") => EndpointStyle::Circle,
        Some("Diamond") => EndpointStyle::Diamond,
        Some("Triangle") => EndpointStyle::Triangle,
        _ => default,
    }
}

impl ConnectorLabelStyle {
    fn parse(v: &JsonValue, size: f64) -> Self {
        Self {
            color: color(&v["color"], "--affine-text-primary-color"),
            font_family: field_string(v, "fontFamily", "blocksuite:surface:Inter"),
            font_weight: v["fontWeight"]
                .as_i64()
                .map(|w| w.to_string())
                .unwrap_or_else(|| field_string(v, "fontWeight", "400")),
            font_style: field_string(v, "fontStyle", "normal"),
            font_size: field_number(v, "fontSize", size),
            text_align: v["textAlign"]
                .as_str()
                .and_then(TextAlign::parse)
                .unwrap_or(TextAlign::Center),
        }
    }
}

impl SurfaceElement {
    /// Decode normalized properties and the original shared text delta without accessing a document.
    pub fn from_properties(id: String, v: JsonValue, mut text: RichText) -> Self {
        let kind = v["type"].as_str().unwrap_or("");
        if matches!(kind, "shape" | "connector") {
            for op in &mut text.delta {
                if let y_octo::TextDeltaOp::Insert {
                    format: Some(attrs),
                    ..
                } = op
                    && attrs.get("inlineCode") == Some(&y_octo::Any::True)
                {
                    attrs.entry("code".into()).or_insert(y_octo::Any::True);
                }
            }
        }
        let xywh = coordinates(&v["xywh"]).unwrap_or_default();
        let roughness = field_number(&v, "roughness", crate::schema::DEFAULT_ROUGHNESS);
        let stroke_width = field_number(&v, "strokeWidth", 4.);
        let stroke_style = match v["strokeStyle"].as_str() {
            Some("dash") => StrokeStyle::Dash,
            Some("none") => StrokeStyle::None,
            _ => StrokeStyle::Solid,
        };
        let kind = match kind {
            "shape" => {
                let font = ConnectorLabelStyle::parse(&v, 20.);
                SurfaceElementKind::Shape(SurfaceShape {
                    shape_type: match v["shapeType"].as_str() {
                        Some("triangle") => ShapeType::Triangle,
                        Some("diamond") => ShapeType::Diamond,
                        Some("ellipse") => ShapeType::Ellipse,
                        _ => ShapeType::Rect,
                    },
                    xywh: if v["xywh"].is_null() {
                        [0.0, 0.0, 100.0, 100.0]
                    } else {
                        xywh
                    },
                    radius: match field_number(&v, "radius", 0.) {
                        0.0 if v["shapeType"] == "rounded" => 0.1,
                        r => r,
                    },
                    filled: v["filled"].as_bool().unwrap_or(false),
                    fill_color: color(&v["fillColor"], "#fcd34d"),
                    stroke_color: color(&v["strokeColor"], "#fcd34d"),
                    stroke_width,
                    stroke_style,
                    roughness,
                    shape_style: if v["shapeStyle"] == "Scribbled" {
                        ShapeStyle::Scribbled
                    } else {
                        ShapeStyle::General
                    },
                    text,
                    text_display: true,
                    color: font.color,
                    font_family: font.font_family,
                    font_size: font.font_size,
                    font_weight: font.font_weight,
                    font_style: font.font_style,
                    text_align: font.text_align,
                    text_vertical_align: match v["textVerticalAlign"].as_str() {
                        Some("top") => VerticalAlign::Top,
                        Some("bottom") => VerticalAlign::Bottom,
                        _ => VerticalAlign::Center,
                    },
                    padding: coordinates(&v["padding"]).unwrap_or([10., 20.]),
                })
            }
            "connector" => {
                let c = &v["labelConstraints"];
                let offset = &v["labelOffset"];
                SurfaceElementKind::Connector(SurfaceConnector {
                    rough: v["rough"].as_bool().unwrap_or(false),
                    mode: match v["mode"].as_f64() {
                        Some(0.0) => ConnectorMode::Straight,
                        Some(1.0) => ConnectorMode::Orthogonal,
                        _ => ConnectorMode::Curve,
                    },
                    source: endpoint(&v["source"]),
                    target: endpoint(&v["target"]),
                    stroke: color(&v["stroke"], "#929292"),
                    stroke_width,
                    stroke_style,
                    roughness,
                    front_endpoint_style: endpoint_style(
                        &v["frontEndpointStyle"],
                        EndpointStyle::None,
                    ),
                    rear_endpoint_style: endpoint_style(
                        &v["rearEndpointStyle"],
                        EndpointStyle::Arrow,
                    ),
                    text,
                    label_display: v["labelDisplay"].as_bool().unwrap_or(true),
                    label_xywh: coordinates(&v["labelXYWH"]),
                    label_offset: ConnectorLabelOffset {
                        distance: field_number(offset, "distance", 0.5),
                        anchor: field_string(offset, "anchor", "center"),
                    },
                    label_constraints: ConnectorLabelConstraints {
                        has_max_width: c["hasMaxWidth"].as_bool().unwrap_or(true),
                        max_width: field_number(
                            c,
                            "maxWidth",
                            crate::schema::CONNECTOR_LABEL_MAX_WIDTH,
                        ),
                    },
                    label_style: ConnectorLabelStyle::parse(&v["labelStyle"], 16.),
                })
            }
            ty @ ("brush" | "highlighter") => {
                let highlighter = ty == "highlighter";
                let points = v["points"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| {
                        Some([
                            p.get(0)?.as_f64()?,
                            p.get(1)?.as_f64()?,
                            p.get(2).and_then(JsonValue::as_f64).unwrap_or(0.5),
                        ])
                    })
                    .collect();
                let stroke = SurfaceStroke {
                    simulated_pressure: v["points"]
                        .get(0)
                        .and_then(JsonValue::as_array)
                        .is_some_and(|p| p.len() == 2),
                    xywh,
                    points,
                    color: color(
                        &v["color"],
                        if highlighter {
                            "#84cfff4d"
                        } else {
                            "--affine-text-primary-color"
                        },
                    ),
                    line_width: field_number(
                        &v,
                        "lineWidth",
                        if highlighter {
                            crate::schema::DEFAULT_HIGHLIGHTER_LINE_WIDTH
                        } else {
                            4.
                        },
                    ),
                };
                if highlighter {
                    SurfaceElementKind::Highlighter(stroke)
                } else {
                    SurfaceElementKind::Brush(stroke)
                }
            }
            "text" => {
                let font = ConnectorLabelStyle::parse(&v, 16.);
                SurfaceElementKind::Text(SurfaceText {
                    xywh,
                    text,
                    color: font.color,
                    font_family: font.font_family,
                    font_size: font.font_size,
                    font_weight: font.font_weight,
                    font_style: font.font_style,
                    text_align: font.text_align,
                    has_max_width: v["hasMaxWidth"].as_bool().unwrap_or(false),
                })
            }
            "group" => {
                let mut children: Vec<_> = v["children"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, _)| k.clone())
                    .collect();
                crate::wasm_sort::sort(&mut children);
                SurfaceElementKind::Group {
                    title: text,
                    children,
                }
            }
            "mindmap" => {
                let mut nodes = BTreeMap::new();
                if let Some(map) = v["children"].as_object() {
                    for (node_id, detail) in map {
                        let index = detail["index"].as_str().unwrap_or("a0").to_string();
                        let parent = detail["parent"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        let collapsed = detail["collapsed"].as_bool().unwrap_or(false);
                        nodes.insert(
                            node_id.clone(),
                            MindmapNodeDetail {
                                index,
                                parent,
                                collapsed,
                            },
                        );
                    }
                }
                SurfaceElementKind::Mindmap(SurfaceMindmap {
                    layout_type: MindmapLayoutType::from_wire(json_exact_i64(&v["layoutType"])),
                    style: MindmapStyle::from_wire(json_exact_i64(&v["style"])),
                    nodes,
                })
            }
            ty => SurfaceElementKind::Unknown {
                element_type: ty.into(),
            },
        };
        Self {
            id,
            index: field_string(&v, "index", ""),
            hidden: v["hidden"].as_bool().unwrap_or(false),
            locked_by_self: v["lockedBySelf"].as_bool().unwrap_or(false),
            seed: field_i32(&v, "seed", 1),
            rotate: field_number(&v, "rotate", 0.),
            kind,
            props: match v {
                JsonValue::Object(map) => map.into_iter().collect(),
                _ => BTreeMap::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::coordinates;
    use serde_json::{Value as JsonValue, json};

    #[test]
    fn coordinates_matches_serde_json_on_valid_and_invalid_inputs() {
        let str_cases = [
            "[1, 2, 3, 4]",
            " [ -10.5 , 0 , 1e-5 , 2.5E+3 ] ",
            "[-0, 0.0, 1e0, 42]",
            "[+1, 2, 3, 4]",
            "[01, 2, 3, 4]",
            "[-01, 2, 3, 4]",
            "[.5, 2, 3, 4]",
            "[1., 2, 3, 4]",
            "[1e, 2, 3, 4]",
            "[1e+, 2, 3, 4]",
            "[NaN, 2, 3, 4]",
            "[inf, 2, 3, 4]",
            "[-inf, 2, 3, 4]",
            "[Infinity, 2, 3, 4]",
            "[1, 2, 3, 4,]",
            "[1, 2, 3]",
            "[1, 2, 3, 4, 5]",
            "[1, 2, 3, 4] extra",
            "[1e400, 2, 3, 4]",
            "not-json",
        ];
        for raw in str_cases {
            let expected: Option<[f64; 4]> = serde_json::from_str::<Vec<f64>>(raw)
                .ok()
                .and_then(|v| v.try_into().ok());
            assert_eq!(
                coordinates::<4>(&JsonValue::String(raw.into())),
                expected,
                "raw={raw:?}"
            );
        }

        let val_cases = [
            json!([1, 2.5]),
            json!([1]),
            json!([1, 2, 3]),
            json!([1, "2"]),
            json!([1, null]),
            json!({}),
            json!(null),
        ];
        for val in val_cases {
            let expected: Option<[f64; 2]> = serde_json::from_value::<Vec<f64>>(val.clone())
                .ok()
                .and_then(|v| v.try_into().ok());
            assert_eq!(coordinates::<2>(&val), expected, "val={val:?}");
        }
    }

    #[test]
    fn mindmap_enums_seed_bounds_and_shape_xywh_default_match_wire_semantics() {
        use super::{
            MindmapLayoutType, MindmapStyle, RichText, SurfaceElement, SurfaceElementKind,
        };

        let mindmap_cases = [
            (
                json!(0),
                json!(1),
                MindmapLayoutType::Right,
                MindmapStyle::One,
            ),
            (
                json!(1),
                json!(2),
                MindmapLayoutType::Left,
                MindmapStyle::Two,
            ),
            (
                json!(2),
                json!(3),
                MindmapLayoutType::Balance,
                MindmapStyle::Three,
            ),
            (
                json!(0.0),
                json!(4.0),
                MindmapLayoutType::Right,
                MindmapStyle::Four,
            ),
            (
                json!(1.0),
                json!(2.0),
                MindmapLayoutType::Left,
                MindmapStyle::Two,
            ),
            (
                json!(2.0),
                json!(3.0),
                MindmapLayoutType::Balance,
                MindmapStyle::Three,
            ),
            (
                json!(1.5),
                json!(2.5),
                MindmapLayoutType::Right,
                MindmapStyle::One,
            ),
            (
                json!(1e30),
                json!(-1e30),
                MindmapLayoutType::Right,
                MindmapStyle::One,
            ),
            (
                json!("2"),
                json!(null),
                MindmapLayoutType::Right,
                MindmapStyle::One,
            ),
        ];
        for (layout_type, style, expected_layout, expected_style) in mindmap_cases {
            let el = SurfaceElement::from_properties(
                "mm".into(),
                json!({
                    "type": "mindmap",
                    "layoutType": layout_type,
                    "style": style,
                }),
                RichText::default(),
            );
            let SurfaceElementKind::Mindmap(mm) = el.kind else {
                panic!("expected mindmap");
            };
            assert_eq!(mm.layout_type, expected_layout, "layout={layout_type:?}");
            assert_eq!(mm.style, expected_style, "style={style:?}");
        }

        let seed_cases = [
            (json!(null), 1),
            (json!("bad"), 1),
            (json!(0), 0),
            (json!(-42), -42),
            (json!(i32::MIN), i32::MIN),
            (json!(i32::MAX), i32::MAX),
            (json!(i64::from(i32::MAX) + 1), 1),
            (json!(i64::from(i32::MIN) - 1), 1),
            (json!(42.0), 42),
            (json!(42.9), 42),
            (json!(1e20), 1),
            (json!(-1e20), 1),
        ];
        for (seed, expected) in seed_cases {
            let el = SurfaceElement::from_properties(
                "sh".into(),
                json!({
                    "type": "shape",
                    "seed": seed,
                }),
                RichText::default(),
            );
            assert_eq!(el.seed, expected, "seed={seed:?}");
            let SurfaceElementKind::Shape(shape) = el.kind else {
                panic!("expected shape");
            };
            assert_eq!(shape.xywh, [0.0, 0.0, 100.0, 100.0]);
        }

        let shape_xywh_cases = [
            (
                "missing",
                json!({ "type": "shape" }),
                [0.0, 0.0, 100.0, 100.0],
            ),
            (
                "null",
                json!({ "type": "shape", "xywh": null }),
                [0.0, 0.0, 100.0, 100.0],
            ),
            (
                "malformed",
                json!({ "type": "shape", "xywh": "not-json" }),
                [0.0, 0.0, 0.0, 0.0],
            ),
            (
                "explicit-zero",
                json!({ "type": "shape", "xywh": "[0,0,0,0]" }),
                [0.0, 0.0, 0.0, 0.0],
            ),
            (
                "valid",
                json!({ "type": "shape", "xywh": "[10,20,30,40]" }),
                [10.0, 20.0, 30.0, 40.0],
            ),
        ];
        for (name, props, expected) in shape_xywh_cases {
            let el = SurfaceElement::from_properties("sh".into(), props, RichText::default());
            let SurfaceElementKind::Shape(shape) = el.kind else {
                panic!("expected shape");
            };
            assert_eq!(shape.xywh, expected, "shape xywh {name}");
        }
    }
}
