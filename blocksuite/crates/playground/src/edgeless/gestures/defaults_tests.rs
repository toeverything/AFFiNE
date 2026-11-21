//! Default properties of new elements, end to end: settings in, Yjs properties out.

#[cfg(test)]
mod cases {
    use std::collections::BTreeSet;

    use blocksuite_playground_doc::read::{
        BlockContent, ColorValue, ConnectorMode, MindmapLayoutType, MindmapStyle, PageSnapshot,
    };
    use serde_json::{Value, json};
    use ui::{Modifiers, MouseButton, MouseUpEvent, Window, point, px};

    use crate::PlaygroundView;
    use crate::edgeless::{
        EdgelessColor, EdgelessDefaults, EdgelessElementAction, EdgelessGesture, EdgelessPropsKey,
        EdgelessTool, EdgelessToolbarHost, ElementColorSlot, ShapePreset,
        defaults::{FontFamily, FontStyle, FontWeight, NoteDisplayMode, NoteShadow, PointStyle},
        defaults::{ShapeStyle, StrokeStyle, TextAlign},
        edgeless_toolbar_tests::start_edgeless_toolbar_view,
        find_block, find_surface_element,
    };

    fn all_ids(snapshot: &PageSnapshot) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for node in snapshot.root.iter().flat_map(|root| root.walk()) {
            ids.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                ids.extend(elements.iter().map(|e| e.id.clone()));
            }
        }
        ids
    }

    /// The wire properties of `id`: surface element fields, or `prop:*` of a block.
    fn props(v: &PlaygroundView, id: &str) -> Value {
        let snap = v.page_snapshot().unwrap();
        let map = match find_surface_element(&snap, id) {
            Some((_, el)) => el.props.clone(),
            None => find_block(&snap, id).unwrap().props.clone(),
        };
        Value::Object(map.into_iter().collect())
    }

    fn same(a: &Value, b: &Value) -> bool {
        match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => x == y,
            _ => a == b,
        }
    }

    fn assert_props(name: &str, props: &Value, expected: &[(&str, Value)]) {
        for (pointer, want) in expected {
            let got = props.pointer(pointer).unwrap_or(&Value::Null);
            assert!(same(got, want), "{name} {pointer}: {got} != {want}");
        }
    }

    fn release(
        v: &mut PlaygroundView,
        gesture: EdgelessGesture,
        w: &mut Window,
        cx: &mut ui::Context<PlaygroundView>,
    ) {
        v.edgeless.authoring.gesture = Some(gesture);
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(0.0), px(0.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
        };
        v.on_edgeless_left_up(&up, w, cx);
    }

    /// Run `create` and return the id of the one element of `model` it added.
    fn created(
        v: &mut PlaygroundView,
        w: &mut Window,
        cx: &mut ui::Context<PlaygroundView>,
        model: &str,
        create: impl FnOnce(&mut PlaygroundView, &mut Window, &mut ui::Context<PlaygroundView>),
    ) -> String {
        let before = all_ids(&v.page_snapshot().unwrap());
        create(v, w, cx);
        let after = all_ids(&v.page_snapshot().unwrap());
        let snap = v.page_snapshot().unwrap();
        let new: Vec<String> = after
            .difference(&before)
            .filter(|id| {
                let element_type = find_surface_element(&snap, id)
                    .and_then(|(_, el)| el.props.get("type").and_then(Value::as_str));
                element_type == Some(model)
                    || find_block(&snap, id).is_some_and(|b| b.flavour == model)
            })
            .cloned()
            .collect();
        assert_eq!(new.len(), 1, "{model}: {new:?}");
        new[0].clone()
    }

    fn shape(preset: ShapePreset, x: f32) -> EdgelessGesture {
        EdgelessGesture::CreateShape {
            shape_type: preset,
            start_world: (x, 100.0),
            current_world: (x + 120.0, 180.0),
            shift: false,
        }
    }

    fn note() -> EdgelessGesture {
        EdgelessGesture::CreateNote {
            start_world: (100.0, 400.0),
            current_world: (500.0, 520.0),
        }
    }

    fn connector(mode: ConnectorMode) -> EdgelessGesture {
        EdgelessGesture::CreateConnector {
            mode,
            source_id: None,
            source_port: None,
            source_world: (-300.0, -300.0),
            current_world: (-100.0, -250.0),
            target_id: None,
            target_port: None,
            target_world: None,
        }
    }

    fn stroke(highlighter: bool) -> EdgelessGesture {
        EdgelessGesture::DrawStroke {
            highlighter,
            points_world: vec![(-400.0, 600.0), (-350.0, 640.0), (-300.0, 610.0)],
        }
    }

    fn create_all(
        v: &mut PlaygroundView,
        w: &mut Window,
        cx: &mut ui::Context<PlaygroundView>,
    ) -> Vec<(EdgelessPropsKey, Value)> {
        let mut out = Vec::new();
        for (i, preset) in ShapePreset::ALL.into_iter().enumerate() {
            let id = created(v, w, cx, "shape", |v, w, cx| {
                release(v, shape(preset, 100.0 + 200.0 * i as f32), w, cx)
            });
            out.push((EdgelessPropsKey::Shape(preset), props(v, &id)));
        }
        let id = created(v, w, cx, "affine:note", |v, w, cx| {
            release(v, note(), w, cx)
        });
        out.push((EdgelessPropsKey::Note, props(v, &id)));
        v.edgeless_commit_inline_edit(w, cx);
        let id = created(v, w, cx, "affine:edgeless-text", |v, w, cx| {
            v.create_edgeless_text_at(900.0, 600.0, w, cx)
        });
        out.push((EdgelessPropsKey::EdgelessText, props(v, &id)));
        v.edgeless_commit_inline_edit(w, cx);
        let id = created(v, w, cx, "affine:frame", |v, w, cx| {
            let gesture = EdgelessGesture::CreateFrame {
                start_world: (2000.0, 2000.0),
                current_world: (2400.0, 2300.0),
            };
            release(v, gesture, w, cx)
        });
        out.push((EdgelessPropsKey::Frame, props(v, &id)));
        let mode = v.edgeless.authoring.props.connector_mode();
        let id = created(v, w, cx, "connector", |v, w, cx| {
            release(v, connector(mode), w, cx)
        });
        out.push((EdgelessPropsKey::Connector, props(v, &id)));
        let id = created(v, w, cx, "brush", |v, w, cx| {
            release(v, stroke(false), w, cx)
        });
        out.push((EdgelessPropsKey::Brush, props(v, &id)));
        let id = created(v, w, cx, "highlighter", |v, w, cx| {
            release(v, stroke(true), w, cx)
        });
        out.push((EdgelessPropsKey::Highlighter, props(v, &id)));
        let style = v.edgeless_mindmap_style();
        let id = created(v, w, cx, "mindmap", |v, w, cx| {
            v.edgeless_place_mindmap(style, (3000.0, 3000.0), w, cx)
        });
        out.push((EdgelessPropsKey::Mindmap, props(v, &id)));
        out
    }

    /// Wire pointers of every non-null leaf of a group, below `prefix` (`/prop:` for blocks).
    fn leaves(value: &Value, pointer: String, nested: bool, out: &mut Vec<(String, Value)>) {
        match value {
            Value::Object(map)
                if nested && !(map.contains_key("dark") && map.contains_key("light")) =>
            {
                for (k, v) in map {
                    leaves(v, format!("{pointer}/{k}"), true, out);
                }
            }
            Value::Null => {}
            other => out.push((pointer, other.clone())),
        }
    }

    #[test]
    fn default_props_match_what_each_creation_entry_writes() {
        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let defaults = EdgelessDefaults::default();
                for (key, created_props) in create_all(v, w, cx) {
                    let block = key.as_str().starts_with("affine:");
                    let mut expected = Vec::new();
                    let Value::Object(group) = defaults.group_json(key) else {
                        unreachable!()
                    };
                    for (field, value) in group {
                        // The schema leaves `rough` unset on a new connector; it reads as false.
                        if key == EdgelessPropsKey::Connector && field == "rough" {
                            continue;
                        }
                        let pointer = if block {
                            format!("/prop:{field}")
                        } else {
                            format!("/{field}")
                        };
                        leaves(&value, pointer, true, &mut expected);
                    }
                    let expected: Vec<(&str, Value)> = expected
                        .iter()
                        .map(|(p, v)| (p.as_str(), v.clone()))
                        .collect();
                    assert_props(key.as_str(), &created_props, &expected);
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn injected_defaults_reach_every_creation_entry() {
        let mut d = EdgelessDefaults::default();
        d.note.background = EdgelessColor::themed("#111111", "#eeeeee");
        d.note.display_mode = NoteDisplayMode::DocAndEdgeless;
        d.note.edgeless.style.border_size = 2.0;
        d.note.edgeless.style.border_style = StrokeStyle::Dash;
        d.note.edgeless.style.shadow_type = NoteShadow::Paper;
        d.edgeless_text.color = EdgelessColor::single("#123456");
        d.edgeless_text.font_family = FontFamily::Lora;
        d.edgeless_text.font_weight = FontWeight::Bold;
        d.edgeless_text.font_style = FontStyle::Italic;
        d.edgeless_text.text_align = TextAlign::Center;
        let fills = ["#ff0000", "#00ff00", "#0000ff", "#ff00ff", "#00ffff"];
        for (preset, fill) in ShapePreset::ALL.into_iter().zip(fills) {
            let shape = match preset {
                ShapePreset::Rect => &mut d.shape_rect,
                ShapePreset::Ellipse => &mut d.shape_ellipse,
                ShapePreset::Diamond => &mut d.shape_diamond,
                ShapePreset::Triangle => &mut d.shape_triangle,
                ShapePreset::RoundedRect => &mut d.shape_rounded_rect,
            };
            shape.fill_color = EdgelessColor::single(fill);
        }
        d.shape_rounded_rect.stroke_width = 6.0;
        d.shape_rounded_rect.shape_style = ShapeStyle::Scribbled;
        d.shape_rounded_rect.font_size = 28.0;
        d.frame.background = EdgelessColor::themed("#333333", "#cccccc");
        d.connector.stroke = EdgelessColor::single("#abcdef");
        d.connector.rough = true;
        d.connector.rear_endpoint_style = PointStyle::Circle;
        d.connector.mode = ConnectorMode::Orthogonal;
        d.connector.label_style.font_size = 20.0;
        d.brush.color = EdgelessColor::single("#ff8800");
        d.brush.line_width = serde_json::from_value(json!(8)).unwrap();
        d.highlighter.line_width = serde_json::from_value(json!(30)).unwrap();
        d.mindmap.layout_type = MindmapLayoutType::Left;
        d.mindmap.style = MindmapStyle::Three;

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_defaults(d.clone(), cx);
                let ids = create_all(v, w, cx);
                let of =
                    |key: EdgelessPropsKey| ids.iter().find(|(k, _)| *k == key).unwrap().1.clone();
                for (preset, fill) in ShapePreset::ALL.into_iter().zip(fills) {
                    let p = of(EdgelessPropsKey::Shape(preset));
                    let rounded = preset == ShapePreset::RoundedRect;
                    assert_props(
                        EdgelessPropsKey::Shape(preset).as_str(),
                        &p,
                        &[
                            ("/fillColor", json!(fill)),
                            ("/strokeWidth", json!(if rounded { 6 } else { 2 })),
                            (
                                "/shapeStyle",
                                json!(if rounded { "Scribbled" } else { "General" }),
                            ),
                            ("/fontSize", json!(if rounded { 28 } else { 20 })),
                            ("/radius", json!(if rounded { 0.1 } else { 0.0 })),
                        ],
                    );
                }
                assert_props(
                    "note",
                    &of(EdgelessPropsKey::Note),
                    &[
                        (
                            "/prop:background",
                            json!({ "dark": "#111111", "light": "#eeeeee" }),
                        ),
                        ("/prop:displayMode", json!("both")),
                        ("/prop:edgeless/style/borderSize", json!(2)),
                        ("/prop:edgeless/style/borderStyle", json!("dash")),
                        (
                            "/prop:edgeless/style/shadowType",
                            json!("--affine-note-shadow-paper"),
                        ),
                        ("/prop:edgeless/style/borderRadius", json!(8)),
                    ],
                );
                assert_props(
                    "text",
                    &of(EdgelessPropsKey::EdgelessText),
                    &[
                        ("/prop:color", json!("#123456")),
                        ("/prop:fontFamily", json!("blocksuite:surface:Lora")),
                        ("/prop:fontWeight", json!("700")),
                        ("/prop:fontStyle", json!("italic")),
                        ("/prop:textAlign", json!("center")),
                    ],
                );
                assert_props(
                    "frame",
                    &of(EdgelessPropsKey::Frame),
                    &[(
                        "/prop:background",
                        json!({ "dark": "#333333", "light": "#cccccc" }),
                    )],
                );
                assert_props(
                    "connector",
                    &of(EdgelessPropsKey::Connector),
                    &[
                        ("/mode", json!(1)),
                        ("/stroke", json!("#abcdef")),
                        ("/rough", json!(true)),
                        ("/rearEndpointStyle", json!("Circle")),
                        ("/frontEndpointStyle", json!("None")),
                        ("/labelStyle/fontSize", json!(20)),
                        ("/labelStyle/textAlign", json!("center")),
                    ],
                );
                assert_props(
                    "brush",
                    &of(EdgelessPropsKey::Brush),
                    &[("/color", json!("#ff8800")), ("/lineWidth", json!(8))],
                );
                assert_props(
                    "highlighter",
                    &of(EdgelessPropsKey::Highlighter),
                    &[("/color", json!("#84cfff4d")), ("/lineWidth", json!(30))],
                );
                let mindmap = of(EdgelessPropsKey::Mindmap);
                assert_props(
                    "mindmap",
                    &mindmap,
                    &[("/layoutType", json!(1)), ("/style", json!(3))],
                );
                let snap = v.page_snapshot().unwrap();
                let children = mindmap["children"].as_object().unwrap();
                let root_id = children
                    .iter()
                    .find(|(_, c)| c.get("parent").is_none())
                    .unwrap()
                    .0;
                let x = |id: &str| {
                    let xywh = &find_surface_element(&snap, id).unwrap().1.props["xywh"];
                    crate::edgeless::parse_xywh(xywh.as_str().unwrap())
                        .unwrap()
                        .x
                };
                for (child, _) in children.iter().filter(|(c, _)| *c != root_id) {
                    assert!(
                        x(child) < x(root_id),
                        "a left layout puts {child} left of the root"
                    );
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn canvas_edits_override_settings_for_the_session_only() {
        let mut settings = EdgelessDefaults::default();
        settings.shape_rect.fill_color = EdgelessColor::single("#ff0000");
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let a = app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_defaults(settings.clone(), cx);
                let a = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 100.0), w, cx)
                });
                assert_props(
                    "setting",
                    &props(v, &a),
                    &[("/fillColor", json!("#ff0000"))],
                );
                a
            })
            .unwrap()
        });
        // The element toolbar acts on the items of the painted frame.
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetColor {
                        slot: ElementColorSlot::Fill,
                        color: ColorValue::Single("#0000aa".into()),
                    },
                    cx,
                );
                let edited = props(v, &a)["fillColor"].clone();
                assert_eq!(edited, json!("#0000aa"));
                assert_eq!(
                    v.edgeless_defaults(),
                    &settings,
                    "canvas edits never write the settings"
                );

                let b = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 400.0), w, cx)
                });
                assert_props("recent", &props(v, &b), &[("/fillColor", edited.clone())]);
                let e = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Ellipse, 700.0), w, cx)
                });
                assert_props(
                    "other shape",
                    &props(v, &e),
                    &[(
                        "/fillColor",
                        json!({ "dark": "#fcd34d", "light": "#fcd34d" }),
                    )],
                );

                let mut next = settings.clone();
                next.shape_rect.fill_color = EdgelessColor::single("#00ff00");
                next.shape_rect.stroke_width = 6.0;
                v.set_edgeless_defaults(next, cx);
                let c = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 1000.0), w, cx)
                });
                assert_props(
                    "recent over new setting",
                    &props(v, &c),
                    &[("/fillColor", edited), ("/strokeWidth", json!(6))],
                );

                v.edgeless_select_tool(EdgelessTool::Brush, w, cx);
                v.edgeless_set_brush_color(false, "--affine-palette-line-green".into(), w, cx);
                v.edgeless_set_brush_width(true, 10.0, w, cx);
                let brush = created(v, w, cx, "brush", |v, w, cx| {
                    release(v, stroke(false), w, cx)
                });
                assert_props(
                    "brush",
                    &props(v, &brush),
                    &[
                        ("/color", json!("--affine-palette-line-green")),
                        ("/lineWidth", json!(4)),
                    ],
                );
                let hl = created(v, w, cx, "highlighter", |v, w, cx| {
                    release(v, stroke(true), w, cx)
                });
                assert_props(
                    "highlighter",
                    &props(v, &hl),
                    &[("/color", json!("#84cfff4d")), ("/lineWidth", json!(10))],
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn batch_style_edit_deduplicates_per_props_key_and_records_latest_style() {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let (a, b) = app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let a = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 100.0), w, cx)
                });
                let b = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 320.0), w, cx)
                });
                v.edgeless_set_selection([a.clone(), b.clone()], cx);
                (a, b)
            })
            .unwrap()
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetColor {
                        slot: ElementColorSlot::Fill,
                        color: ColorValue::Single("#2266aa".into()),
                    },
                    cx,
                );
                assert_eq!(props(v, &a)["fillColor"], json!("#2266aa"));
                assert_eq!(props(v, &b)["fillColor"], json!("#2266aa"));

                let c = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 540.0), w, cx)
                });
                assert_props(
                    "batch recorded",
                    &props(v, &c),
                    &[("/fillColor", json!("#2266aa"))],
                );

                // Setting identical defaults is a no-op that preserves current resolved settings.
                let same = v.edgeless_defaults().clone();
                v.set_edgeless_defaults(same.clone(), cx);
                assert_eq!(v.edgeless_defaults(), &same);
            })
            .unwrap();
        });
    }

    #[test]
    fn shape_creation_preserves_explicit_preset_radius_over_defaults() {
        let mut d = EdgelessDefaults::default();
        d.shape_rounded_rect.radius = 0.0;
        d.shape_rounded_rect.fill_color = EdgelessColor::single("#ff5500");
        d.shape_rect.radius = 0.4;
        d.shape_rect.fill_color = EdgelessColor::single("#0055ff");

        let (_, app, win, _) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                v.set_edgeless_defaults(d, cx);
                let rounded_id = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::RoundedRect, 100.0), w, cx)
                });
                let rect_id = created(v, w, cx, "shape", |v, w, cx| {
                    release(v, shape(ShapePreset::Rect, 340.0), w, cx)
                });
                assert_props(
                    "roundedRect explicit radius",
                    &props(v, &rounded_id),
                    &[("/radius", json!(0.1)), ("/fillColor", json!("#ff5500"))],
                );
                assert_props(
                    "rect explicit radius",
                    &props(v, &rect_id),
                    &[("/radius", json!(0.0)), ("/fillColor", json!("#0055ff"))],
                );
            })
            .unwrap();
        });
    }
}
