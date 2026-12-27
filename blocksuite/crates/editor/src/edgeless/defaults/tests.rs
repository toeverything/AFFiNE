use serde_json::{Value, json};

use super::*;

const ALL_KEYS: [EdgelessPropsKey; 13] = [
    EdgelessPropsKey::Connector,
    EdgelessPropsKey::Brush,
    EdgelessPropsKey::Highlighter,
    EdgelessPropsKey::Text,
    EdgelessPropsKey::Mindmap,
    EdgelessPropsKey::EdgelessText,
    EdgelessPropsKey::Note,
    EdgelessPropsKey::Frame,
    EdgelessPropsKey::Shape(ShapePreset::Rect),
    EdgelessPropsKey::Shape(ShapePreset::Ellipse),
    EdgelessPropsKey::Shape(ShapePreset::Diamond),
    EdgelessPropsKey::Shape(ShapePreset::Triangle),
    EdgelessPropsKey::Shape(ShapePreset::RoundedRect),
];

fn shape_json(radius: f64) -> Value {
    json!({
        "color": "#000000",
        "fillColor": { "dark": "#fcd34d", "light": "#fcd34d" },
        "strokeColor": { "dark": "#fcd34d", "light": "#fcd34d" },
        "strokeStyle": "solid",
        "strokeWidth": 2.0,
        "shapeStyle": "General",
        "filled": true,
        "radius": radius,
        "fontSize": 20.0,
        "fontFamily": "blocksuite:surface:Inter",
        "fontWeight": "400",
        "fontStyle": "normal",
        "textAlign": "center",
        "roughness": 1.4,
    })
}

#[test]
fn default_json_matches_node_props_schema_defaults() {
    let black = json!({ "dark": "#ffffff", "light": "#000000" });
    let expected = json!({
        "connector": {
            "frontEndpointStyle": "None",
            "rearEndpointStyle": "Arrow",
            "stroke": { "dark": "#929292", "light": "#929292" },
            "strokeStyle": "solid",
            "strokeWidth": 2.0,
            "rough": false,
            "mode": 2,
            "labelStyle": {
                "color": black,
                "fontSize": 16.0,
                "fontFamily": "blocksuite:surface:Inter",
                "fontWeight": "400",
                "fontStyle": "normal",
                "textAlign": "center",
            },
        },
        "brush": { "color": black, "lineWidth": 4.0 },
        "highlighter": { "color": "#84cfff4d", "lineWidth": 22.0 },
        "text": {
            "color": black,
            "fontSize": 24.0,
            "fontFamily": "blocksuite:surface:Inter",
            "fontWeight": "400",
            "fontStyle": "normal",
            "textAlign": "left",
        },
        "mindmap": { "layoutType": 0, "style": 1 },
        "affine:edgeless-text": {
            "color": black,
            "fontFamily": "blocksuite:surface:Inter",
            "fontStyle": "normal",
            "fontWeight": "400",
            "textAlign": "left",
        },
        "affine:note": {
            "background": { "dark": "#252525", "light": "#ffffff" },
            "displayMode": "edgeless",
            "edgeless": { "style": {
                "borderRadius": 8.0,
                "borderSize": 4.0,
                "borderStyle": "none",
                "shadowType": "--affine-note-shadow-box",
            } },
        },
        "affine:frame": { "background": "transparent" },
        "shape:diamond": shape_json(0.0),
        "shape:ellipse": shape_json(0.0),
        "shape:rect": shape_json(0.0),
        "shape:triangle": shape_json(0.0),
        "shape:roundedRect": shape_json(0.1),
    });
    let actual = serde_json::to_value(EdgelessDefaults::default()).unwrap();
    assert_eq!(actual, expected);
    for key in ALL_KEYS {
        assert_eq!(
            EdgelessDefaults::default().group_json(key),
            expected[key.as_str()],
            "{}",
            key.as_str()
        );
    }
}

#[test]
fn serde_round_trip_and_bad_fields_fall_back() {
    let mut custom = EdgelessDefaults::default();
    custom.note.background = EdgelessColor::themed("#111111", "#eeeeee");
    custom.connector.mode = ConnectorMode::Orthogonal;
    custom.mindmap.layout_type = MindmapLayoutType::Balance;
    custom.shape_ellipse.text_vertical_align = Some(TextVerticalAlign::Top);
    let text = serde_json::to_string(&custom).unwrap();
    assert_eq!(
        serde_json::from_str::<EdgelessDefaults>(&text).unwrap(),
        custom
    );

    let cases: [(&str, Value, fn(&EdgelessDefaults) -> bool); 8] = [
        ("empty object", json!({}), |d| {
            *d == EdgelessDefaults::default()
        }),
        ("not an object", json!([1, 2]), |d| {
            *d == EdgelessDefaults::default()
        }),
        (
            "brush width outside the tiers keeps the default",
            json!({ "brush": { "lineWidth": 5, "color": "#123456" } }),
            |d| {
                d.brush.line_width == LineWidth::FOUR
                    && d.brush.color == EdgelessColor::single("#123456")
            },
        ),
        (
            "unknown keys and fields are ignored",
            json!({ "future": 1, "affine:frame": { "background": "#abcdef", "extra": true } }),
            |d| d.frame.background == EdgelessColor::single("#abcdef"),
        ),
        (
            "an unknown enum value keeps only that leaf",
            json!({ "connector": { "mode": 7, "rearEndpointStyle": "Circle" } }),
            |d| {
                d.connector.mode == ConnectorMode::Curve
                    && d.connector.rear_endpoint_style == PointStyle::Circle
            },
        ),
        (
            "nested note style merges per field",
            json!({ "affine:note": { "edgeless": { "style": { "borderRadius": 24, "shadowType": "bad" } } } }),
            |d| {
                d.note.edgeless.style.border_radius == 24.0
                    && d.note.edgeless.style.shadow_type == NoteShadow::Box
            },
        ),
        (
            "float wire numbers decode mind map enums",
            json!({ "mindmap": { "layoutType": 1.0, "style": 4.0 } }),
            |d| {
                d.mindmap.layout_type == MindmapLayoutType::Left
                    && d.mindmap.style == MindmapStyle::Four
            },
        ),
        (
            "optional shape text aligns patch in while omitted or null radius keeps roundedRect default",
            json!({
                "shape:roundedRect": {
                    "radius": null,
                    "textHorizontalAlign": "left",
                    "textVerticalAlign": "bottom"
                }
            }),
            |d| {
                d.shape_rounded_rect.radius == 0.1
                    && d.shape_rounded_rect.text_horizontal_align == Some(TextAlign::Left)
                    && d.shape_rounded_rect.text_vertical_align == Some(TextVerticalAlign::Bottom)
            },
        ),
    ];
    for (name, input, check) in cases {
        let parsed: EdgelessDefaults = serde_json::from_value(input).unwrap();
        assert!(check(&parsed), "{name}: {parsed:?}");
    }
}

#[test]
fn recent_overrides_setting_overrides_default() {
    let mut props = EdgelessProps::default();
    assert_eq!(props.resolved(), &EdgelessDefaults::default());

    let mut settings = EdgelessDefaults::default();
    settings.shape_rect.fill_color = EdgelessColor::single("#ff0000");
    settings.shape_rect.stroke_width = 6.0;
    settings.note.edgeless.style.border_radius = 16.0;
    props.set_settings(settings.clone());
    assert_eq!(
        props.resolved().shape_rect.fill_color,
        EdgelessColor::single("#ff0000")
    );
    assert_eq!(props.resolved().shape_ellipse, ShapeProps::default());

    props.record(
        EdgelessPropsKey::Shape(ShapePreset::Rect),
        json!({ "fillColor": { "dark": "#000001", "light": "#000002" } }),
    );
    props.record(
        EdgelessPropsKey::Note,
        json!({ "edgeless": { "style": { "shadowType": "" } } }),
    );
    props.record_connector_mode(ConnectorMode::Straight);
    let resolved = props.resolved();
    assert_eq!(
        resolved.shape_rect.fill_color,
        EdgelessColor::themed("#000001", "#000002")
    );
    assert_eq!(resolved.shape_rect.stroke_width, 6.0);
    assert_eq!(resolved.note.edgeless.style.border_radius, 16.0);
    assert_eq!(resolved.note.edgeless.style.shadow_type, NoteShadow::None);
    assert_eq!(props.connector_mode(), ConnectorMode::Straight);
    assert_eq!(
        props.settings(),
        &settings,
        "recent never writes the settings"
    );

    let mut next = EdgelessDefaults::default();
    next.shape_rect.stroke_width = 8.0;
    next.connector.mode = ConnectorMode::Orthogonal;
    props.set_settings(next);
    assert_eq!(props.resolved().shape_rect.stroke_width, 8.0);
    assert_eq!(
        props.resolved().shape_rect.fill_color,
        EdgelessColor::themed("#000001", "#000002")
    );
    assert_eq!(props.connector_mode(), ConnectorMode::Straight);
}

#[test]
fn creation_overrides_list_changed_wire_leaves() {
    let defaults = EdgelessDefaults::default();
    for key in ALL_KEYS {
        assert!(
            defaults.creation_overrides(key, &[]).is_empty(),
            "{}",
            key.as_str()
        );
    }
    let mut custom = EdgelessDefaults::default();
    custom.note.background = EdgelessColor::single("#ffe0e0");
    custom.note.edgeless.style.border_size = 2.0;
    custom.connector.mode = ConnectorMode::Straight;
    custom.connector.label_style.font_size = 20.0;
    custom.shape_rect.stroke_width = 2.0;
    custom.shape_rect.text_vertical_align = Some(TextVerticalAlign::Bottom);
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        custom.creation_overrides(EdgelessPropsKey::Note, &[]),
        vec![
            (path(&["background"]), json!("#ffe0e0")),
            (path(&["edgeless", "style", "borderSize"]), json!(2.0)),
        ]
    );
    let connector = custom.creation_overrides(EdgelessPropsKey::Connector, &["mode"]);
    assert_eq!(connector.len(), 1);
    assert_eq!(connector[0].0, path(&["labelStyle"]));
    assert_eq!(connector[0].1["fontSize"], json!(20.0));
    assert_eq!(connector[0].1["textAlign"], json!("center"));
    assert_eq!(
        custom.creation_overrides(EdgelessPropsKey::Shape(ShapePreset::Rect), &[]),
        vec![(path(&["textVerticalAlign"]), json!("bottom"))]
    );
}

#[test]
fn props_keys_follow_get_last_props_key() {
    let cases = [
        ("shape", Some("rect"), 0.0, Some("shape:rect")),
        ("shape", Some("rect"), 0.1, Some("shape:roundedRect")),
        ("shape", Some("triangle"), 0.0, Some("shape:triangle")),
        ("shape", None, 0.0, None),
        ("connector", None, 0.0, Some("connector")),
        ("mindmap", None, 0.0, Some("mindmap")),
        ("affine:note", None, 0.0, Some("affine:note")),
        (
            "affine:edgeless-text",
            None,
            0.0,
            Some("affine:edgeless-text"),
        ),
        ("affine:frame", None, 0.0, Some("affine:frame")),
        ("affine:image", None, 0.0, None),
        ("group", None, 0.0, None),
    ];
    for (model, shape, radius, expected) in cases {
        assert_eq!(
            EdgelessPropsKey::for_model(model, shape, radius).map(EdgelessPropsKey::as_str),
            expected,
            "{model} {shape:?} {radius}"
        );
    }
}

#[test]
fn semantic_color_equality_keeps_default_single_swatches_clean_with_zero_overrides() {
    assert_eq!(
        EdgelessColor::single("#fcd34d"),
        EdgelessColor::themed("#FCD34D", "#fcd34d")
    );
    assert_eq!(
        EdgelessColor::Normal {
            normal: "#929292".into()
        },
        EdgelessColor::themed("#929292", "#929292")
    );
    assert_ne!(
        EdgelessColor::single("#000000"),
        EdgelessColor::themed("#ffffff", "#000000")
    );

    let mut d = EdgelessDefaults::default();
    d.shape_rect.fill_color = EdgelessColor::single("#fcd34d");
    d.shape_rect.stroke_color = EdgelessColor::single("#fcd34d");
    d.connector.stroke = EdgelessColor::single("#929292");
    assert_eq!(d, EdgelessDefaults::default());
    assert_eq!(d.diff_json(), json!({}));
    assert!(
        d.creation_overrides(EdgelessPropsKey::Shape(ShapePreset::Rect), &[])
            .is_empty()
    );
    assert!(
        d.creation_overrides(EdgelessPropsKey::Connector, &[])
            .is_empty()
    );
}

#[test]
fn single_string_hex_color_case_folds_without_affecting_non_color_strings() {
    let mut settings = EdgelessDefaults::default();
    settings.highlighter.color = EdgelessColor::single("#84CFFF4D");
    assert_eq!(settings, EdgelessDefaults::default());
    assert_eq!(settings.diff_json(), json!({}));
    assert!(
        settings
            .creation_overrides(EdgelessPropsKey::Highlighter, &[])
            .is_empty()
    );

    let cases = [
        ("#84cfff4d", "#84CFFF4D", true),
        ("#abc", "#ABC", true),
        ("#abcd", "#ABCD", true),
        ("#fcd34d", "#FCD34D", true),
        ("transparent", "TRANSPARENT", true),
        (
            "blocksuite:surface:Inter",
            "blocksuite:surface:inter",
            false,
        ),
        ("General", "general", false),
        ("#12345", "#12345a", false),
        ("#zzzzzz", "#ZZZZZZ", false),
    ];
    for (lhs, rhs, expected) in cases {
        assert_eq!(
            wire::same(&json!(lhs), &json!(rhs)),
            expected,
            "wire::same({lhs:?}, {rhs:?})"
        );
    }
}
