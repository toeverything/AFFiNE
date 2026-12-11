//! Properties for mindmap node shapes written by BlockSuite.

use blocksuite_editor::PlaygroundTheme;
use blocksuite_editor::surface::mindmap::mindmap_branch_style;
use blocksuite_playground_doc::read::{ColorValue, MindmapStyle};
use serde_json::{Map, Value, json};
use y_octo::{Any, SessionValue};

fn wire_color(color: ColorValue) -> Value {
    match color {
        ColorValue::Single(color) => {
            let resolved = PlaygroundTheme::Light
                .tokens()
                .color(&color)
                .map_or(color, |color| {
                    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
                });
            json!(resolved)
        }
        ColorValue::Themed { light, dark } => json!({ "light": light, "dark": dark }),
    }
}

pub(super) fn mindmap_node_style(
    style: MindmapStyle,
    first_branch: usize,
    depth: usize,
) -> Map<String, Value> {
    let (stroke, stroke_width, _) =
        mindmap_branch_style(style, first_branch, depth.saturating_sub(1));
    let black = json!({"light": "#000000", "dark": "#ffffff"});
    let yellow = "#fcd34d";
    let root = depth == 0;
    let mut value = Map::from_iter([
        ("radius".into(), 8.into()),
        ("textResizing".into(), 0.into()),
        ("maxWidth".into(), 512.into()),
        ("strokeWidth".into(), stroke_width.into()),
        ("strokeColor".into(), wire_color(stroke)),
        ("fontFamily".into(), "blocksuite:surface:Poppins".into()),
        ("fontSize".into(), 16.into()),
        ("fontWeight".into(), "500".into()),
        ("color".into(), "#000000".into()),
        ("filled".into(), true.into()),
        ("fillColor".into(), "#ffffff".into()),
        ("padding".into(), json!([6, 22])),
        (
            "shadow".into(),
            json!({ "offsetX": 0, "offsetY": 6, "blur": 12, "color": "rgba(0, 0, 0, 0.14)" }),
        ),
    ]);
    match style {
        MindmapStyle::One if root => {
            value.insert("strokeWidth".into(), 4.into());
            value.insert("strokeColor".into(), "#53b2ef".into());
            value.insert("fontSize".into(), 20.into());
            value.insert("fontWeight".into(), "600".into());
            value.insert("padding".into(), json!([11, 22]));
        }
        MindmapStyle::One => {}
        MindmapStyle::Two => {
            value.insert("radius".into(), 3.into());
            value.insert("strokeColor".into(), black.clone());
            value.insert("fontWeight".into(), "600".into());
            value.insert(
                "fillColor".into(),
                if root {
                    yellow
                } else {
                    ["#84cfff", "#7ae2d5", yellow][depth.saturating_sub(1).min(2)]
                }
                .into(),
            );
            value.insert(
                "shadow".into(),
                json!({ "blur": 0, "offsetX": 3, "offsetY": 3, "color": black }),
            );
            if root {
                value.insert("fontSize".into(), 18.into());
                value.insert("padding".into(), json!([11, 22]));
            }
        }
        MindmapStyle::Three => {
            value.insert("radius".into(), 10.into());
            value.insert("shadow".into(), json!({ "blur": 12, "offsetX": 0, "offsetY": 0, "color": "rgba(66, 65, 73, 0.18)" }));
            if root {
                value.insert("strokeWidth".into(), 0.into());
                value.insert("strokeColor".into(), "transparent".into());
                value.insert("fillColor".into(), yellow.into());
                value.insert("padding".into(), json!([10, 22]));
            }
        }
        MindmapStyle::Four => {
            value.insert("radius".into(), 0.into());
            value.insert("strokeWidth".into(), 0.into());
            value.insert("strokeColor".into(), "transparent".into());
            value.insert("fontFamily".into(), "blocksuite:surface:Kalam".into());
            value.insert("fontSize".into(), if root { 22 } else { 18 }.into());
            value.insert("fontWeight".into(), "700".into());
            value.insert("color".into(), black);
            value.insert("fillColor".into(), "transparent".into());
            value.insert(
                "padding".into(),
                if root {
                    json!([0, 10])
                } else {
                    json!([1.5, 10])
                },
            );
            value.remove("shadow");
        }
    }
    value
}

pub(super) fn mindmap_node_path(
    root: &blocksuite_editor::surface::MindmapTreeNode,
    id: &str,
) -> Option<(usize, usize)> {
    let mut stack = vec![(root, 0, 0)];
    while let Some((node, branch, depth)) = stack.pop() {
        if node.id == id {
            return Some((branch, depth));
        }
        stack.extend(
            node.children
                .iter()
                .enumerate()
                .map(|(index, child)| (child, if depth == 0 { index } else { branch }, depth + 1)),
        );
    }
    None
}

pub(super) fn style_field(value: &Value) -> SessionValue {
    let encoded = super::paste_convert::json_to_any(value);
    SessionValue::Any(match encoded {
        Any::Array(items) => blocksuite_playground_doc::schema::map_array_any(items),
        other => other,
    })
}
