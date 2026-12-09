#[cfg(test)]
mod cases {
    use std::collections::BTreeSet;

    use affine_store::directory::DocMode;
    use blocksuite_editor::edgeless::{
        EdgelessColor, EdgelessDefaults, EdgelessTool, ShapePreset,
        defaults::{
            FontFamily, FontStyle, FontWeight, HighlighterWidth, LineWidth, NoteShadow, PointStyle,
            ShapeStyle, StrokeStyle, TextAlign,
        },
    };
    use blocksuite_playground_doc::read::{
        BlockContent, ConnectorMode, MindmapLayoutType, MindmapStyle, PageSnapshot,
    };
    use serde_json::{Value, json};
    use ui::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState,
        settings_modal::{
            Page,
            editor_page::edgeless_i18n::{EN, edgeless_strings_for},
            tests::Session,
        },
        workbench::{DesktopShellView, editor_prefs},
    };

    #[test]
    fn edgeless_i18n_covers_9_languages_without_html_entities() {
        let sources = [
            ("edgeless_i18n/mod.rs", include_str!("edgeless_i18n/mod.rs")),
            ("edgeless_i18n/cjk.rs", include_str!("edgeless_i18n/cjk.rs")),
            (
                "edgeless_i18n/european.rs",
                include_str!("edgeless_i18n/european.rs"),
            ),
        ];
        let entities = ["#", "amp;", "lt;", "gt;", "quot;", "apos;"].map(|tail| format!("&{tail}"));
        for (file, source) in sources {
            for entity in &entities {
                assert!(
                    !source.contains(entity.as_str()),
                    "found {entity} in {file}"
                );
            }
        }
        for (lang, expect_diff) in [
            ("en", false),
            ("zh-Hans", true),
            ("zh-Hant", true),
            ("ja", true),
            ("ko", true),
            ("fr", true),
            ("de", true),
            ("es", true),
            ("pt-BR", true),
        ] {
            let s = edgeless_strings_for(lang);
            for text in [
                s.section_title,
                s.reset_all,
                s.note_title,
                s.text_title,
                s.frame_title,
                s.pen_title,
                s.mindmap_title,
                s.shape_title,
                s.connector_title,
                s.preview_sample_text,
            ] {
                assert!(!text.is_empty(), "empty label in {lang}");
            }
            assert!(s.corners.iter().all(|c| !c.is_empty()));
            assert!(s.shadows.iter().all(|c| !c.is_empty()));
            assert!(s.weights.iter().all(|c| !c.is_empty()));
            assert!(s.mindmap_styles.iter().all(|c| !c.is_empty()));
            assert!(s.shape_names.iter().all(|c| !c.is_empty()));
            assert!(s.endpoints.iter().all(|c| !c.is_empty()));
            if expect_diff {
                for (got, en, field) in [
                    (s.reset_all, EN.reset_all, "reset_all"),
                    (s.note_background, EN.note_background, "note_background"),
                    (s.mindmap_title, EN.mindmap_title, "mindmap_title"),
                    (s.shape_title, EN.shape_title, "shape_title"),
                    (s.connector_title, EN.connector_title, "connector_title"),
                    (s.corners[1], EN.corners[1], "corner"),
                    (s.shadows[3], EN.shadows[3], "shadow"),
                    (s.weights[4], EN.weights[4], "weight"),
                    (s.endpoints[1], EN.endpoints[1], "endpoint"),
                ] {
                    assert_ne!(got, en, "untranslated {field}: {lang}");
                }
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn edgeless_prefs_persists_only_changed_leaves_and_recovers_corrupt_leaves() {
        let dir =
            std::env::temp_dir().join(format!("affine-edgeless-prefs-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("preferences.json");
        let _ = std::fs::remove_file(&path);

        let mut settings = crate::state::EditorSettings::default();
        editor_prefs::save_editor_settings_to(Some(&path), &settings);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read prefs"))
            .expect("json");
        assert_eq!(raw["edgeless_defaults"], json!({}));

        settings.edgeless_defaults.note.background = EdgelessColor::themed("#004b7b", "#ceecff");
        editor_prefs::save_editor_settings_to(Some(&path), &settings);
        let diff_only: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read diff prefs"))
                .expect("json");
        assert_eq!(
            diff_only["edgeless_defaults"],
            json!({ "affine:note": { "background": { "dark": "#004b7b", "light": "#ceecff" } } })
        );

        settings.edgeless_defaults.note.edgeless.style.border_radius = 24.0;
        settings.edgeless_defaults.edgeless_text.font_family = FontFamily::Lora;
        settings.edgeless_defaults.edgeless_text.font_style = FontStyle::Italic;
        settings.edgeless_defaults.edgeless_text.font_weight = FontWeight::Bold;
        settings.edgeless_defaults.edgeless_text.text_align = TextAlign::Center;
        settings.edgeless_defaults.frame.background = EdgelessColor::themed("#d7cdff", "#ede9ff");
        settings.edgeless_defaults.brush.line_width = LineWidth::try_from(8.0).expect("width 8");
        settings.edgeless_defaults.mindmap.layout_type = MindmapLayoutType::Balance;
        settings.edgeless_defaults.mindmap.style = MindmapStyle::Three;
        settings.edgeless_defaults.shape_rect.shape_style = ShapeStyle::Scribbled;
        settings.edgeless_defaults.connector.mode = ConnectorMode::Orthogonal;
        settings.edgeless_defaults.connector.rear_endpoint_style = PointStyle::Diamond;

        editor_prefs::save_editor_settings_to(Some(&path), &settings);
        let loaded = editor_prefs::load_editor_settings_from(Some(&path));
        assert_eq!(loaded.edgeless_defaults, settings.edgeless_defaults);

        std::fs::write(
            &path,
            serde_json::to_string(&json!({
                "edgeless_defaults": {
                    "affine:note": {
                        "background": { "dark": "#004b7b", "light": "#ceecff" },
                        "edgeless": { "style": { "borderRadius": 16, "shadowType": "invalid" } }
                    },
                    "brush": { "lineWidth": 999, "color": "#3cbc36" }
                }
            }))
            .expect("serialize"),
        )
        .expect("write corrupt prefs");
        let recovered = editor_prefs::load_editor_settings_from(Some(&path));
        assert_eq!(
            recovered.edgeless_defaults.note.background,
            EdgelessColor::themed("#004b7b", "#ceecff")
        );
        assert_eq!(
            recovered
                .edgeless_defaults
                .note
                .edgeless
                .style
                .border_radius,
            16.0
        );
        assert_eq!(
            recovered.edgeless_defaults.note.edgeless.style.shadow_type,
            NoteShadow::Box
        );
        assert_eq!(
            recovered.edgeless_defaults.brush.line_width,
            LineWidth::FOUR
        );
        assert_eq!(
            recovered.edgeless_defaults.brush.color,
            EdgelessColor::single("#3cbc36")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_family = "wasm"))]
    fn scroll_region(session: &Session, region_id: &str, dy: f32) {
        let position = session.bounds(region_id).center();
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        session
            .window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        session.window.request_frame();
    }

    #[cfg(not(target_family = "wasm"))]
    fn scroll_settings(session: &Session, dy: f32) {
        scroll_region(session, "desktop.settings.scroll", dy);
    }

    #[cfg(not(target_family = "wasm"))]
    fn scroll_in_region_and_click(session: &Session, region_id: &str, id: &str, step: f32) {
        for _ in 0..24 {
            let state = session.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let (Some(scroll), Some(target)) = (elements.get(region_id), elements.get(id))
                else {
                    return 0;
                };
                let (top, bottom) = (scroll.bounds.y, scroll.bounds.y + scroll.bounds.height);
                let cy = target.bounds.y + target.bounds.height * 0.5;
                if cy > top + 4.0 && cy < bottom - 4.0 {
                    1
                } else if cy <= top + 4.0 {
                    -1
                } else {
                    2
                }
            });
            if state == 1 {
                session.click(id);
                return;
            }
            if state == 0 {
                break;
            }
            scroll_region(session, region_id, if state == -1 { step } else { -step });
        }
        session.click(id);
    }

    #[cfg(not(target_family = "wasm"))]
    fn scroll_and_click(session: &Session, id: &str) {
        scroll_in_region_and_click(session, "desktop.settings.scroll", id, 260.0);
    }

    #[cfg(not(target_family = "wasm"))]
    fn select_dropdown(session: &Session, trigger_id: &str, option_suffix: &str) {
        let menu_id = format!("{trigger_id}.menu");
        let scroll_id = format!("{trigger_id}.scroll");
        let option_id = format!("{trigger_id}.{option_suffix}");
        scroll_and_click(session, trigger_id);
        let has_scroll = session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(
                elements.contains_key(&menu_id),
                "expected dropdown menu {menu_id} to open"
            );
            elements.contains_key(&scroll_id)
        });
        if has_scroll {
            scroll_in_region_and_click(session, &scroll_id, &option_id, 120.0);
        } else {
            session.click(&option_id);
        }
        session.shell(|_, window, _| {
            assert!(
                !window.frame_snapshot().elements.contains_key(&menu_id),
                "expected dropdown menu {menu_id} to close after selecting {option_id}"
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    fn collect_ids(snapshot: &PageSnapshot) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for node in snapshot.root.iter().flat_map(|r| r.walk()) {
            ids.insert(node.id.clone());
            if let BlockContent::Surface { elements, .. } = &node.content {
                ids.extend(elements.iter().map(|e| e.id.clone()));
            }
        }
        ids
    }

    #[cfg(not(target_family = "wasm"))]
    fn element_props(snapshot: &PageSnapshot, id: &str) -> Option<Value> {
        for node in snapshot.root.iter().flat_map(|r| r.walk()) {
            if node.id == id {
                return Some(Value::Object(
                    node.props
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ));
            }
            if let BlockContent::Surface { elements, .. } = &node.content
                && let Some(el) = elements.iter().find(|e| e.id == id)
            {
                return Some(Value::Object(
                    el.props
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ));
            }
        }
        None
    }

    #[cfg(not(target_family = "wasm"))]
    fn find_new_id(before: &BTreeSet<String>, snapshot: &PageSnapshot, model: &str) -> String {
        collect_ids(snapshot)
            .difference(before)
            .find(|id| {
                let Some(props) = element_props(snapshot, id) else {
                    return false;
                };
                props.get("type").and_then(Value::as_str) == Some(model)
                    || snapshot
                        .root
                        .iter()
                        .flat_map(|r| r.walk())
                        .any(|n| n.id == **id && n.flavour == model)
            })
            .cloned()
            .unwrap_or_else(|| panic!("expected new {model} element"))
    }

    #[cfg(not(target_family = "wasm"))]
    fn drag_canvas(session: &Session, from: (f32, f32), to: (f32, f32)) {
        let (p0, p1) = (point(px(from.0), px(from.1)), point(px(to.0), px(to.1)));
        session
            .window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: p0,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: p1,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        session
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: p1,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        session.window.request_frame();
    }

    #[cfg(not(target_family = "wasm"))]
    fn assert_ptrs(props: &Value, expected: &[(&str, Value)]) {
        for (ptr, want) in expected {
            let got = props.pointer(ptr).unwrap_or(&Value::Null);
            let eq = match (got.as_f64(), want.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => got == want,
            };
            assert!(eq, "{ptr}: got {got}, want {want}");
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn edgeless_settings_ui_persists_cold_reloads_and_drives_all_11_element_groups() {
        let dir = std::env::temp_dir().join(format!("affine-edgeless-e2e-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let prefs_path = dir.join("preferences.json");
        let _ = std::fs::remove_file(&prefs_path);

        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Editor.id());

        // Clicking default Yellow on Shape or default Grey on Connector keeps diff empty and clean.
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_shape.fill",
            "yellow",
        );
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_connector.color",
            "grey",
        );
        session.shell(|view, _, _| {
            let d = &view.state.editor_settings.edgeless_defaults;
            assert_eq!(*d, EdgelessDefaults::default());
            assert_eq!(d.diff_json(), json!({}));
        });

        // Transparent fill sets filled = false; restoring a solid swatch sets filled = true.
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_shape.fill",
            "transparent",
        );
        session.shell(|view, _, _| {
            assert!(
                !view
                    .state
                    .editor_settings
                    .edgeless_defaults
                    .shape_rect
                    .filled
            );
        });
        session.shell(|view, _, cx| {
            let rect = &mut view.state.editor_settings.edgeless_defaults.shape_rect;
            rect.filled = false;
            rect.fill_color = EdgelessColor::single("#fcd34d");
            cx.notify();
        });
        session.window.request_frame();
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_shape.fill",
            "lightred",
        );
        session.shell(|view, _, _| {
            assert!(
                view.state
                    .editor_settings
                    .edgeless_defaults
                    .shape_rect
                    .filled
            );
        });

        session.shell(|view, _, cx| {
            view.state.prefs_path = Some(prefs_path.clone());
            view.state.editor_settings.edgeless_defaults = EdgelessDefaults::default();
            view.state
                .editor_settings
                .edgeless_defaults
                .highlighter
                .line_width = HighlighterWidth::try_from(30.0).expect("hl width 30");
            view.state
                .editor_settings
                .edgeless_defaults
                .text
                .font_family = FontFamily::Kalam;
            cx.notify();
        });
        session.window.request_frame();

        session.shell(|_, window, _| {
            for key in window.frame_snapshot().elements.keys() {
                for forbidden in [
                    "edgeless_highlighter",
                    "edgeless_shape.valign",
                    "edgeless.shape.",
                    "edgeless.connector.",
                    "edgeless.note.",
                    "edgeless.text.",
                    "edgeless.frame.",
                ] {
                    assert!(!key.contains(forbidden), "unexpected control id: {key}");
                }
            }
        });

        for (trigger, opt) in [
            ("desktop.settings.editor.edgeless_note.bg", "blue"),
            ("desktop.settings.editor.edgeless_note.corners", "24"),
            ("desktop.settings.editor.edgeless_note.shadow", "float"),
        ] {
            select_dropdown(&session, trigger, opt);
        }
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_note.border.dash",
        );
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_note.border_size.8",
        );
        for (trigger, opt) in [
            ("desktop.settings.editor.edgeless_text.color", "red"),
            ("desktop.settings.editor.edgeless_text.font_family", "lora"),
            ("desktop.settings.editor.edgeless_text.font_style", "italic"),
            ("desktop.settings.editor.edgeless_text.font_weight", "700"),
        ] {
            select_dropdown(&session, trigger, opt);
        }
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_text.align.center",
        );
        for (trigger, opt) in [
            ("desktop.settings.editor.edgeless_frame.bg", "lightpurple"),
            ("desktop.settings.editor.edgeless_pen.color", "green"),
        ] {
            select_dropdown(&session, trigger, opt);
        }
        scroll_and_click(&session, "desktop.settings.editor.edgeless_pen.width.8");
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_mindmap.style",
            "3",
        );
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_mindmap.layout.radial",
        );

        let shape_fills = [
            ("rect", "lightred", "#fce5e6"),
            ("ellipse", "lightgreen", "#f1fdf4"),
            ("diamond", "lightblue", "#e6f5ff"),
            ("triangle", "lightorange", "#ffebd5"),
            ("rounded_rect", "lightmagenta", "#ffecf6"),
        ];
        for (tab, swatch, _) in shape_fills {
            scroll_and_click(
                &session,
                &format!("desktop.settings.editor.edgeless_shape.tab.{tab}"),
            );
            select_dropdown(
                &session,
                "desktop.settings.editor.edgeless_shape.fill",
                swatch,
            );
        }
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_shape.style.scribbled",
        );
        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_shape.stroke",
            "purple",
        );
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_shape.border_style.dash",
        );
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_shape.border_width.6",
        );
        for (trigger, opt) in [
            ("desktop.settings.editor.edgeless_shape.text_color", "blue"),
            (
                "desktop.settings.editor.edgeless_shape.font_family",
                "poppins",
            ),
            ("desktop.settings.editor.edgeless_shape.font_size", "24"),
            (
                "desktop.settings.editor.edgeless_shape.font_style",
                "italic",
            ),
            ("desktop.settings.editor.edgeless_shape.font_weight", "600"),
        ] {
            select_dropdown(&session, trigger, opt);
        }
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_shape.align.left",
        );

        select_dropdown(
            &session,
            "desktop.settings.editor.edgeless_connector.color",
            "orange",
        );
        for id in [
            "desktop.settings.editor.edgeless_connector.style.scribbled",
            "desktop.settings.editor.edgeless_connector.mode.elbowed",
            "desktop.settings.editor.edgeless_connector.stroke_style.dash",
            "desktop.settings.editor.edgeless_connector.stroke_width.6",
        ] {
            scroll_and_click(&session, id);
        }
        for (trigger, opt) in [
            (
                "desktop.settings.editor.edgeless_connector.front_endpoint",
                "circle",
            ),
            (
                "desktop.settings.editor.edgeless_connector.rear_endpoint",
                "diamond",
            ),
            (
                "desktop.settings.editor.edgeless_connector.label_color",
                "purple",
            ),
            (
                "desktop.settings.editor.edgeless_connector.font_family",
                "lora",
            ),
            ("desktop.settings.editor.edgeless_connector.font_size", "20"),
            (
                "desktop.settings.editor.edgeless_connector.font_style",
                "italic",
            ),
            (
                "desktop.settings.editor.edgeless_connector.font_weight",
                "700",
            ),
        ] {
            select_dropdown(&session, trigger, opt);
        }
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_connector.align.right",
        );

        let saved =
            session.shell(|view, _, _| view.state.editor_settings.edgeless_defaults.clone());
        assert_eq!(
            saved.note.background,
            EdgelessColor::themed("#004b7b", "#ceecff")
        );
        assert_eq!(saved.note.edgeless.style.border_radius, 24.0);
        assert_eq!(saved.note.edgeless.style.shadow_type, NoteShadow::Float);
        assert_eq!(saved.note.edgeless.style.border_style, StrokeStyle::Dash);
        assert_eq!(saved.note.edgeless.style.border_size, 8.0);
        assert_eq!(saved.edgeless_text.color, EdgelessColor::single("#fb7081"));
        assert_eq!(saved.edgeless_text.font_family, FontFamily::Lora);
        assert_eq!(saved.edgeless_text.font_style, FontStyle::Italic);
        assert_eq!(saved.edgeless_text.font_weight, FontWeight::Bold);
        assert_eq!(saved.edgeless_text.text_align, TextAlign::Center);
        assert_eq!(
            saved.frame.background,
            EdgelessColor::themed("#d7cdff", "#ede9ff")
        );
        assert_eq!(saved.brush.color, EdgelessColor::single("#3cbc36"));
        assert_eq!(saved.brush.line_width.get(), 8.0);
        assert_eq!(saved.mindmap.style, MindmapStyle::Three);
        assert_eq!(saved.mindmap.layout_type, MindmapLayoutType::Balance);
        assert_eq!(saved.shape_rounded_rect.shape_style, ShapeStyle::Scribbled);
        assert_eq!(saved.connector.mode, ConnectorMode::Orthogonal);
        assert_eq!(saved.connector.front_endpoint_style, PointStyle::Circle);
        assert_eq!(saved.connector.rear_endpoint_style, PointStyle::Diamond);

        let mut reloaded_state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        reloaded_state.bind_prefs_path(prefs_path.clone());
        assert_eq!(reloaded_state.editor_settings.edgeless_defaults, saved);

        let cold = Session::new(1280, 800, ThemeMode::Light);
        cold.shell(|view, _, cx| {
            view.state.bind_prefs_path(prefs_path.clone());
            view.state.modal = None;
            let id = view.state.create_new_doc(DocMode::Edgeless);
            view.state.open_doc_in_active_pane(&id);
            cx.notify();
        });
        cold.window.request_frame();

        let active_editor = |shell: &DesktopShellView| {
            shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .expect("mounted edgeless editor")
        };
        cold.shell(|view, _, cx| {
            assert_eq!(active_editor(view).read(cx).edgeless_defaults(), &saved);
        });
        let (ox, oy) = cold.shell(|_, window, _| {
            let r = window.frame_snapshot().elements["edgeless.viewport"].bounds;
            (r.x, r.y)
        });
        let snap = || {
            cold.shell(|view, _, cx| {
                active_editor(view)
                    .read(cx)
                    .page_snapshot()
                    .expect("snapshot")
                    .clone()
            })
        };
        let select_tool = |tool: EdgelessTool| {
            cold.shell(|view, window, cx| {
                active_editor(view).update(cx, |v, cx| {
                    v.edgeless_set_selection(std::iter::empty::<String>(), cx);
                    v.edgeless_select_tool(tool, window, cx);
                });
            });
            cold.window.request_frame();
        };

        // 1. Note
        let before = collect_ids(&snap());
        select_tool(EdgelessTool::Note);
        drag_canvas(&cold, (ox + 160.0, oy + 140.0), (ox + 162.0, oy + 142.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "affine:note")).unwrap(),
            &[
                (
                    "/prop:background",
                    json!({ "dark": "#004b7b", "light": "#ceecff" }),
                ),
                ("/prop:edgeless/style/borderRadius", json!(24.0)),
                (
                    "/prop:edgeless/style/shadowType",
                    json!("--affine-note-shadow-float"),
                ),
                ("/prop:edgeless/style/borderStyle", json!("dash")),
                ("/prop:edgeless/style/borderSize", json!(8.0)),
            ],
        );

        // 2. EdgelessText
        let before = collect_ids(&s);
        select_tool(EdgelessTool::Text);
        drag_canvas(&cold, (ox + 340.0, oy + 140.0), (ox + 342.0, oy + 142.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "affine:edgeless-text")).unwrap(),
            &[
                ("/prop:color", json!("#fb7081")),
                ("/prop:fontFamily", json!("blocksuite:surface:Lora")),
                ("/prop:fontStyle", json!("italic")),
                ("/prop:fontWeight", json!("700")),
                ("/prop:textAlign", json!("center")),
            ],
        );

        // 3. Frame
        let before = collect_ids(&s);
        select_tool(EdgelessTool::Frame);
        drag_canvas(&cold, (ox + 160.0, oy + 260.0), (ox + 300.0, oy + 360.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "affine:frame")).unwrap(),
            &[(
                "/prop:background",
                json!({ "dark": "#d7cdff", "light": "#ede9ff" }),
            )],
        );

        // 4. Pen (Brush)
        let before = collect_ids(&s);
        select_tool(EdgelessTool::Brush);
        drag_canvas(&cold, (ox + 420.0, oy + 260.0), (ox + 520.0, oy + 320.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "brush")).unwrap(),
            &[("/color", json!("#3cbc36")), ("/lineWidth", json!(8.0))],
        );

        // 5. Mind Map
        let before = collect_ids(&s);
        let mm_style =
            cold.shell(|v, _, cx| active_editor(v).read(cx).edgeless_defaults().mindmap.style);
        select_tool(EdgelessTool::Mindmap(mm_style));
        drag_canvas(&cold, (ox + 220.0, oy + 460.0), (ox + 222.0, oy + 462.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "mindmap")).unwrap(),
            &[("/style", json!(3.0)), ("/layoutType", json!(2.0))],
        );

        // 6-10. All 5 Shapes
        for (idx, (preset, (_, _, expected_fill))) in ShapePreset::ALL
            .into_iter()
            .zip(shape_fills.iter())
            .enumerate()
        {
            let before = collect_ids(&snap());
            select_tool(EdgelessTool::Shape(preset));
            let x = ox + 100.0 + (idx as f32) * 140.0;
            drag_canvas(&cold, (x, oy + 560.0), (x + 80.0, oy + 620.0));
            let s = snap();
            let props = element_props(&s, &find_new_id(&before, &s, "shape")).unwrap();
            assert_eq!(
                props["fillColor"],
                json!(expected_fill),
                "preset={preset:?}"
            );
            if preset == ShapePreset::RoundedRect {
                assert_ptrs(
                    &props,
                    &[
                        ("/radius", json!(0.1)),
                        ("/shapeStyle", json!("Scribbled")),
                        ("/strokeColor", json!("#6e52df")),
                        ("/strokeStyle", json!("dash")),
                        ("/strokeWidth", json!(6.0)),
                        ("/color", json!("#84cfff")),
                        ("/fontFamily", json!("blocksuite:surface:Poppins")),
                        ("/fontSize", json!(24.0)),
                        ("/fontStyle", json!("italic")),
                        ("/fontWeight", json!("600")),
                        ("/textAlign", json!("left")),
                    ],
                );
            }
        }

        // 11. Connector
        let before = collect_ids(&snap());
        select_tool(EdgelessTool::Connector);
        drag_canvas(&cold, (ox + 480.0, oy + 380.0), (ox + 640.0, oy + 430.0));
        let s = snap();
        assert_ptrs(
            &element_props(&s, &find_new_id(&before, &s, "connector")).unwrap(),
            &[
                ("/stroke", json!("#ff8c38")),
                ("/rough", json!(true)),
                ("/mode", json!(1.0)),
                ("/strokeStyle", json!("dash")),
                ("/strokeWidth", json!(6.0)),
                ("/frontEndpointStyle", json!("Circle")),
                ("/rearEndpointStyle", json!("Diamond")),
                ("/labelStyle/color", json!("#6e52df")),
                ("/labelStyle/fontFamily", json!("blocksuite:surface:Lora")),
                ("/labelStyle/fontSize", json!(20.0)),
                ("/labelStyle/fontStyle", json!("italic")),
                ("/labelStyle/fontWeight", json!("700")),
                ("/labelStyle/textAlign", json!("right")),
            ],
        );

        // Per-shape Reset and Reset all preserve non-exposed highlighter and text groups.
        scroll_and_click(&session, "desktop.settings.editor.edgeless_shape.reset");
        session.shell(|view, _, _| {
            let base = EdgelessDefaults::default();
            assert_eq!(
                view.state
                    .editor_settings
                    .edgeless_defaults
                    .shape_rounded_rect,
                base.shape_rounded_rect
            );
            assert_eq!(
                view.state
                    .editor_settings
                    .edgeless_defaults
                    .shape_rect
                    .fill_color,
                EdgelessColor::single("#fce5e6")
            );
        });
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_defaults.reset_all",
        );
        session.shell(|view, _, _| {
            let d = &view.state.editor_settings.edgeless_defaults;
            let base = EdgelessDefaults::default();
            assert_eq!(d.note, base.note);
            assert_eq!(d.edgeless_text, base.edgeless_text);
            assert_eq!(d.frame, base.frame);
            assert_eq!(d.brush, base.brush);
            assert_eq!(d.mindmap, base.mindmap);
            assert_eq!(d.shape_rect, base.shape_rect);
            assert_eq!(d.shape_ellipse, base.shape_ellipse);
            assert_eq!(d.shape_diamond, base.shape_diamond);
            assert_eq!(d.shape_triangle, base.shape_triangle);
            assert_eq!(d.shape_rounded_rect, base.shape_rounded_rect);
            assert_eq!(d.connector, base.connector);
            assert_eq!(d.highlighter.line_width.get(), 30.0);
            assert_eq!(d.text.font_family, FontFamily::Kalam);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn edgeless_keyboard_skips_disabled_controls_moves_focus_on_reset_and_passes_frame_audit() {
        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Editor.id());

        for step in 0..6 {
            scroll_settings(&session, -520.0);
            session.shell(|_, window, _| {
                let violations: Vec<_> = ui::audit_frame_snapshot(window.frame_snapshot())
                    .into_iter()
                    .filter(|v| v.element_id.starts_with("desktop.settings."))
                    .collect();
                assert_eq!(violations, Vec::new(), "frame audit failed at step={step}");
            });
        }

        scroll_settings(&session, 4000.0);
        let (mut reached_note_border, mut reached_text_color) = (false, false);
        for _ in 0..80 {
            assert!(session.press_key("tab"));
            let focused_id = session.shell(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find(|(_, el)| el.focused)
                    .map(|(id, _)| id.clone())
            });
            if let Some(id) = focused_id {
                assert!(
                    id != "desktop.settings.editor.edgeless_defaults.reset_all"
                        && id != "desktop.settings.editor.edgeless_note.reset"
                        && id != "desktop.settings.editor.edgeless_note.border_size"
                        && !id.starts_with("desktop.settings.editor.edgeless_note.border_size."),
                    "disabled control must not receive Tab focus: {id}"
                );
                if id == "desktop.settings.editor.edgeless_note.border" {
                    reached_note_border = true;
                }
                if id == "desktop.settings.editor.edgeless_text.color" {
                    reached_text_color = true;
                    break;
                }
            }
        }
        assert!(reached_note_border && reached_text_color);

        for _ in 0..20 {
            assert!(session.press_key("shift-tab"));
            if session.shell(|_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get("desktop.settings.editor.edgeless_note.bg")
                    .is_some_and(|el| el.focused)
            }) {
                break;
            }
        }
        // Keyboard opens the Note Background dropdown, moves highlight, commits with Enter, and Escape closes.
        assert!(session.press_key("enter"));
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.editor.edgeless_note.bg.menu"));
            let violations: Vec<_> = ui::audit_frame_snapshot(window.frame_snapshot())
                .into_iter()
                .filter(|v| v.element_id.starts_with("desktop.settings."))
                .collect();
            assert_eq!(violations, Vec::new(), "frame audit failed with open menu");
        });
        assert!(session.press_key("home"));
        assert!(session.press_key("down"));
        assert!(session.press_key("enter"));
        session.shell(|v, window, _| {
            assert_eq!(
                v.state.editor_settings.edgeless_defaults.note.background,
                EdgelessColor::themed("#843b06", "#ffc58f")
            );
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.edgeless_note.bg.menu")
            );
        });

        // Opening another dropdown enforces single-open exclusivity, and Escape closes menu without dismissing modal.
        scroll_and_click(&session, "desktop.settings.editor.edgeless_note.corners");
        scroll_and_click(&session, "desktop.settings.editor.edgeless_note.bg");
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.settings.editor.edgeless_note.corners.menu"));
            assert!(elements.contains_key("desktop.settings.editor.edgeless_note.bg.menu"));
        });
        assert!(session.press_key("escape"));
        session.shell(|view, window, _| {
            assert!(view.state.modal.is_some());
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.edgeless_note.bg.menu")
            );
        });

        // Switching settings page closes any open Edgeless dropdown cleanly.
        scroll_and_click(&session, "desktop.settings.editor.edgeless_note.corners");
        session.click(Page::Shortcuts.id());
        session.click(Page::Editor.id());
        session.shell(|_, window, _| {
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.edgeless_note.corners.menu")
            );
        });

        // RadioGroup keyboard navigation (Space/Enter do not advance; Left/Right/Home/End switch).
        scroll_and_click(
            &session,
            "desktop.settings.editor.edgeless_note.border.solid",
        );
        let _ = session.press_key("space");
        let _ = session.press_key("enter");
        session.shell(|v, _, _| {
            assert_eq!(
                v.state
                    .editor_settings
                    .edgeless_defaults
                    .note
                    .edgeless
                    .style
                    .border_style,
                StrokeStyle::Solid
            );
        });
        assert!(session.press_key("right"));
        session.shell(|v, _, _| {
            assert_eq!(
                v.state
                    .editor_settings
                    .edgeless_defaults
                    .note
                    .edgeless
                    .style
                    .border_style,
                StrokeStyle::Dash
            );
        });

        // Enabled Border thickness slider steps with keyboard arrows.
        assert!(session.press_key("tab"));
        assert!(session.press_key("right"));
        assert!(session.press_key("end"));
        session.shell(|v, _, _| {
            assert_eq!(
                v.state
                    .editor_settings
                    .edgeless_defaults
                    .note
                    .edgeless
                    .style
                    .border_size,
                12.0
            );
        });
        assert!(session.press_key("home"));
        session.shell(|v, _, _| {
            assert_eq!(
                v.state
                    .editor_settings
                    .edgeless_defaults
                    .note
                    .edgeless
                    .style
                    .border_size,
                2.0
            );
        });

        // Shift-Tab back to dirty Note Reset and press Enter -> resets Note and moves focus to Note bg.
        for _ in 0..10 {
            assert!(session.press_key("shift-tab"));
            if session.shell(|_, w, _| {
                w.frame_snapshot()
                    .elements
                    .get("desktop.settings.editor.edgeless_note.reset")
                    .is_some_and(|el| el.focused)
            }) {
                break;
            }
        }
        session.shell(|_, w, _| {
            assert!(
                w.frame_snapshot().elements["desktop.settings.editor.edgeless_note.reset"].focused
            )
        });
        assert!(session.press_key("enter"));
        session.shell(|view, window, _| {
            assert_eq!(
                view.state.editor_settings.edgeless_defaults.note,
                EdgelessDefaults::default().note
            );
            assert!(
                window.frame_snapshot().elements["desktop.settings.editor.edgeless_note.bg"]
                    .focused
            );
        });

        // Mouse-clicking dirty Note Reset also moves focus cleanly into the group.
        select_dropdown(&session, "desktop.settings.editor.edgeless_note.bg", "blue");
        scroll_and_click(&session, "desktop.settings.editor.edgeless_note.reset");
        session.shell(|view, window, _| {
            assert_eq!(
                view.state.editor_settings.edgeless_defaults.note,
                EdgelessDefaults::default().note
            );
            assert!(
                window.frame_snapshot().elements["desktop.settings.editor.edgeless_note.bg"]
                    .focused
            );
        });
    }

    #[test]
    fn mindmap_preview_styles_match_v027_palettes_connectors_and_theme_flip() {
        use crate::{
            palette_for,
            settings_modal::editor_page::{
                edgeless_mindmap_preview::{NodeRenderKind, mindmap_style_spec},
                edgeless_preview::font_family_spec,
            },
        };

        let light = palette_for(ThemeMode::Light);
        let dark = palette_for(ThemeMode::Dark);

        // Style 1: 6-color curved branches, outlined cards with #53b2ef root border.
        let s1 = mindmap_style_spec(MindmapStyle::One, ThemeMode::Light, light);
        assert_eq!(s1.connector_mode, ConnectorMode::Curve);
        assert_eq!(s1.node_kind, NodeRenderKind::Outlined);
        assert!(!s1.color_by_depth);
        assert!(s1.root_border.is_some());
        assert_ne!(s1.branch_colors[0], s1.branch_colors[1]);
        assert_ne!(s1.branch_colors[2], s1.branch_colors[5]);

        // Style 2: Orthogonal ink connectors + neo-brutalist filled cards (Yellow root, Blue/Teal/Yellow depths) with ink border & shadow.
        let s2_light = mindmap_style_spec(MindmapStyle::Two, ThemeMode::Light, light);
        let s2_dark = mindmap_style_spec(MindmapStyle::Two, ThemeMode::Dark, dark);
        assert_eq!(s2_light.connector_mode, ConnectorMode::Orthogonal);
        assert_eq!(s2_dark.connector_mode, ConnectorMode::Orthogonal);
        assert_eq!(s2_light.node_kind, NodeRenderKind::BrutalistCard);
        assert!(s2_light.color_by_depth);
        assert!(s2_light.ink.l < 0.1 && s2_dark.ink.l > 0.9);
        assert_eq!(s2_light.root_border, Some(s2_light.ink));
        assert_eq!(s2_dark.root_border, Some(s2_dark.ink));
        assert_eq!(s2_light.root_fill, s2_light.depth_colors[2]);
        assert_ne!(s2_light.depth_colors[0], s2_light.depth_colors[1]);
        assert_ne!(s2_light.depth_colors[1], s2_light.depth_colors[2]);
        assert!(
            s2_light.shadow_color == Some(s2_light.ink)
                && s2_dark.shadow_color == Some(s2_dark.ink)
        );

        // Style 3: Curved depth hierarchy [Yellow, Green, #5cc7ba]; root filled Yellow with no border,
        // L1 connector & L1 border share depth_colors[0] (Yellow), L2 shares depth_colors[1] (Green).
        let s3 = mindmap_style_spec(MindmapStyle::Three, ThemeMode::Light, light);
        assert_eq!(s3.connector_mode, ConnectorMode::Curve);
        assert_eq!(s3.node_kind, NodeRenderKind::Outlined);
        assert!(s3.color_by_depth);
        assert_eq!(s3.root_fill, s3.depth_colors[0]);
        assert_eq!(s3.root_border, None);
        assert_eq!(s2_light.root_fill, s3.root_fill);
        assert_ne!(s3.depth_colors[0], s3.depth_colors[1]);
        assert_ne!(s3.depth_colors[1], s3.depth_colors[2]);
        assert_ne!(s3.depth_colors[0], s3.depth_colors[2]);

        // Style 4: 6-color curved branches + borderless transparent hand-lettered nodes.
        let s4 = mindmap_style_spec(MindmapStyle::Four, ThemeMode::Light, light);
        assert_eq!(s4.connector_mode, ConnectorMode::Curve);
        assert_eq!(s4.node_kind, NodeRenderKind::HandLettered);
        assert!(!s4.color_by_depth);
        assert_eq!(s4.root_fill.a, 0.0);
        assert_eq!(s4.root_border, None);
        assert_eq!(s4.node_surface.a, 0.0);
        assert_ne!(s4.branch_colors[5], s1.branch_colors[5]);

        // Font family OpenType names map spaced faces while keeping compact UI labels.
        assert_eq!(
            font_family_spec(FontFamily::BebasNeue),
            ("BebasNeue", "Bebas Neue")
        );
        assert_eq!(
            font_family_spec(FontFamily::OrelegaOne),
            ("OrelegaOne", "Orelega One")
        );
        assert_eq!(
            font_family_spec(FontFamily::Satoshi),
            ("Satoshi", "Satoshi")
        );

        // Zero bare `ui::hsla(` calls remain in preview or control modules.
        for (name, src) in [
            ("edgeless_preview.rs", include_str!("edgeless_preview.rs")),
            (
                "edgeless_mindmap_preview.rs",
                include_str!("edgeless_mindmap_preview.rs"),
            ),
            (
                "edgeless_controls/mod.rs",
                include_str!("edgeless_controls/mod.rs"),
            ),
            (
                "edgeless_controls/palettes.rs",
                include_str!("edgeless_controls/palettes.rs"),
            ),
            ("edgeless_dropdown.rs", include_str!("edgeless_dropdown.rs")),
        ] {
            assert!(!src.contains("ui::hsla("), "bare ui::hsla in {name}");
        }

        // Adaptive color display labels invert Black/White in dark mode matching 0.27.5 usePalettes.
        use crate::settings_modal::editor_page::edgeless_dropdown::color_display_label;
        assert_eq!(
            color_display_label("Black", ThemeMode::Light, false),
            "Black"
        );
        assert_eq!(
            color_display_label("Black", ThemeMode::Dark, false),
            "White"
        );
        assert_eq!(
            color_display_label("White", ThemeMode::Dark, false),
            "Black"
        );
        assert_eq!(color_display_label("Black", ThemeMode::Dark, true), "Black");
        assert_eq!(
            color_display_label("LightRed", ThemeMode::Light, false),
            "Light Red"
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn dragging_one_line_width_slider_isolates_other_sliders_and_skips_redundant_writes() {
        let dir = std::env::temp_dir().join(format!(
            "affine-edgeless-slider-drag-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let prefs_path = dir.join("preferences.json");
        let _ = std::fs::remove_file(&prefs_path);

        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Editor.id());

        // Enable Note border thickness (distinct initial value 2px) alongside Pen (4px),
        // Shape (2px), and Connector (2px) so multiple enabled sliders coexist in the modal.
        session.shell(|view, _, cx| {
            view.state.prefs_path = Some(prefs_path.clone());
            let d = &mut view.state.editor_settings.edgeless_defaults;
            d.note.edgeless.style.border_style = StrokeStyle::Solid;
            d.note.edgeless.style.border_size = 2.0;
            d.brush.line_width = LineWidth::FOUR;
            d.shape_rect.stroke_width = 2.0;
            d.connector.stroke_width = LineWidth::TWO;
            cx.notify();
        });
        session.window.request_frame();

        // Scroll Pen thickness slider into view.
        for _ in 0..24 {
            let visible = session.shell(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let (Some(scroll), Some(target)) = (
                    elements.get("desktop.settings.scroll"),
                    elements.get("desktop.settings.editor.edgeless_pen.width"),
                ) else {
                    return false;
                };
                let cy = target.bounds.y + target.bounds.height * 0.5;
                cy > scroll.bounds.y + 4.0 && cy < scroll.bounds.y + scroll.bounds.height - 4.0
            });
            if visible {
                break;
            }
            scroll_settings(&session, -260.0);
        }

        let (start_x, mid_same_x, end_x, cy) = session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let p4 = elements["desktop.settings.editor.edgeless_pen.width.4"].bounds;
            let p10 = elements["desktop.settings.editor.edgeless_pen.width.10"].bounds;
            (
                p4.x + p4.width * 0.5,
                p4.x + p4.width * 0.5 + 3.0,
                p10.x + p10.width * 0.5,
                p4.y + p4.height * 0.5,
            )
        });

        // Clicking and moving within the already-selected 4px bucket triggers zero disk writes.
        session
            .window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(start_x), px(cy)),
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(mid_same_x), px(cy)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        session.window.request_frame();
        assert!(
            !prefs_path.exists(),
            "redundant press/move within same quantized width must not write prefs"
        );

        // Dragging Pen slider across to 10px updates ONLY Pen (not Note, Shape, or Connector).
        session
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(end_x), px(cy)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
        session
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(end_x), px(cy)),
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        session.window.request_frame();

        session.shell(|view, _, _| {
            let d = &view.state.editor_settings.edgeless_defaults;
            assert_eq!(d.brush.line_width.get(), 10.0);
            assert_eq!(d.note.edgeless.style.border_size, 2.0);
            assert_eq!(d.shape_rect.stroke_width, 2.0);
            assert_eq!(d.connector.stroke_width.get(), 2.0);
        });

        let reloaded = editor_prefs::load_editor_settings_from(Some(&prefs_path));
        assert_eq!(reloaded.edgeless_defaults.brush.line_width.get(), 10.0);
        assert_eq!(
            reloaded.edgeless_defaults.note.edgeless.style.border_size,
            2.0
        );
        assert_eq!(reloaded.edgeless_defaults.shape_rect.stroke_width, 2.0);
        assert_eq!(reloaded.edgeless_defaults.connector.stroke_width.get(), 2.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn edgeless_general_theme_applies_on_doc_creation_and_scroll_zoom_syncs_live() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use affine_store::directory::DocMode;

        use crate::state::{EdgelessDefaultTheme, ThemePreference};

        static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "affine-edgeless-general-settings-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let prefs_path = dir.join("preferences.json");

        let session = Session::new(1280, 800, ThemeMode::Light);
        let existing_doc = session.shell(|view, _, cx| {
            view.state.prefs_path = Some(prefs_path.clone());
            let first_doc = view
                .state
                .store
                .docs
                .keys()
                .next()
                .expect("showcase doc")
                .clone();
            view.state.open_doc_in_active_pane(&first_doc);
            view.state
                .split
                .active_mut()
                .set_mode(crate::DocViewMode::Edgeless);
            cx.notify();
            first_doc
        });
        session.window.request_frame();
        session.click(Page::Editor.id());

        // 1. Changing global Edgeless default theme to Dark persists, does NOT alter existing
        //    documents, and toggling Scroll wheel zoom syncs live to the mounted Edgeless view.
        scroll_and_click(&session, "desktop.settings.editor.edgeless_default_theme");
        session.click("desktop.settings.editor.edgeless_default_theme.dark");
        scroll_and_click(&session, "desktop.settings.editor.edgeless_scroll_zoom");
        session.window.request_frame();

        session.shell(|view, _, cx| {
            assert_eq!(
                view.state.editor_settings.edgeless_default_theme,
                EdgelessDefaultTheme::Dark
            );
            assert!(view.state.editor_settings.edgeless_scroll_zoom);
            let pane_id = view.state.split.active().id;
            let editor = view
                .editor_host()
                .pane_entity(pane_id)
                .expect("mounted edgeless editor");
            let pg = editor.read(cx);
            assert_eq!(
                pg.theme(),
                playground::PlaygroundTheme::Light,
                "existing doc without edgelessColorTheme must keep app_theme (Light)"
            );
            assert!(pg.edgeless_scroll_zoom());
        });

        let reloaded = editor_prefs::load_editor_settings_from(Some(&prefs_path));
        assert_eq!(reloaded.edgeless_default_theme, EdgelessDefaultTheme::Dark);
        assert!(reloaded.edgeless_scroll_zoom);

        // 2. Creating new documents writes edgelessColorTheme across all 4 modes:
        //    Dark -> "dark", Light -> "light", Specified -> creation-time app_theme, Auto -> "system".
        let (doc_dark, doc_light, doc_specified, doc_auto) = session.shell(|view, _, _| {
            view.state.set_theme_preference(ThemePreference::Light);
            view.state.editor_settings.edgeless_default_theme = EdgelessDefaultTheme::Dark;
            let d_dark = view.state.create_new_doc(DocMode::Edgeless);
            assert_eq!(
                view.state
                    .store
                    .doc_edgeless_color_theme(&d_dark)
                    .as_deref(),
                Some("dark")
            );

            view.state.editor_settings.edgeless_default_theme = EdgelessDefaultTheme::Light;
            let d_light = view.state.create_new_doc(DocMode::Edgeless);
            assert_eq!(
                view.state
                    .store
                    .doc_edgeless_color_theme(&d_light)
                    .as_deref(),
                Some("light")
            );

            // Specified captures creation-time app_theme (Light) as explicit "light".
            view.state.editor_settings.edgeless_default_theme = EdgelessDefaultTheme::Specified;
            let d_spec = view.state.create_new_doc(DocMode::Edgeless);
            assert_eq!(
                view.state
                    .store
                    .doc_edgeless_color_theme(&d_spec)
                    .as_deref(),
                Some("light")
            );

            // Auto writes "system" so it dynamically follows app_theme.
            view.state.editor_settings.edgeless_default_theme = EdgelessDefaultTheme::Auto;
            let d_auto = view.state.create_new_doc(DocMode::Edgeless);
            assert_eq!(
                view.state
                    .store
                    .doc_edgeless_color_theme(&d_auto)
                    .as_deref(),
                Some("system")
            );
            (d_dark, d_light, d_spec, d_auto)
        });

        // 3. Switch app_theme to Dark and local setting to Light:
        //    - doc_dark stays Dark;
        //    - doc_light stays Light;
        //    - doc_specified stays Light (fixed at creation time);
        //    - doc_auto follows app_theme -> Dark;
        //    - existing_doc (no property) follows app_theme -> Dark.
        for (doc_id, expected) in [
            (doc_dark, playground::PlaygroundTheme::Dark),
            (doc_light, playground::PlaygroundTheme::Light),
            (doc_specified, playground::PlaygroundTheme::Light),
            (doc_auto, playground::PlaygroundTheme::Dark),
            (existing_doc, playground::PlaygroundTheme::Dark),
        ] {
            session.shell(|view, _, cx| {
                view.state.set_theme_preference(ThemePreference::Dark);
                view.state.editor_settings.edgeless_default_theme = EdgelessDefaultTheme::Light;
                view.state.open_doc_in_active_pane(&doc_id);
                view.state
                    .split
                    .active_mut()
                    .set_mode(crate::DocViewMode::Edgeless);
                cx.notify();
            });
            session.window.request_frame();
            session.shell(|view, _, cx| {
                let pane_id = view.state.split.active().id;
                let editor = view
                    .editor_host()
                    .pane_entity(pane_id)
                    .expect("mounted edgeless editor");
                assert_eq!(editor.read(cx).theme(), expected, "doc_id={doc_id}");
            });
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    #[ignore]
    fn capture_settings_general_about_screenshots() {
        let out_dir = std::env::var("AFFINE_SETTINGS_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("affine-settings-shots"));
        std::fs::create_dir_all(&out_dir).expect("create shot dir");

        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            // 1. Settings -> Appearance (Web host showing Image antialiasing + Open AFFiNE links)
            let session = Session::new(1280, 800, theme);
            session.shell(|view, _, cx| {
                view.state.web_chrome = true;
                cx.notify();
            });
            session.window.request_frame();
            session.shell(|_, window, _| {
                window
                    .render_to_image()
                    .expect("render")
                    .save(out_dir.join(format!("appearance-web-{tag}.png")))
                    .expect("save");
            });

            // 2. Settings -> Editor -> Edgeless General section
            session.click(Page::Editor.id());
            scroll_settings(&session, -460.0);
            session.shell(|_, window, _| {
                window
                    .render_to_image()
                    .expect("render")
                    .save(out_dir.join(format!("editor-edgeless-general-{tag}.png")))
                    .expect("save");
            });

            // 3. Settings -> About (left-aligned 56x56 AFFiNE icon, no Updates row)
            session.click(Page::About.id());
            session.window.request_frame();
            session.shell(|_, window, _| {
                window
                    .render_to_image()
                    .expect("render")
                    .save(out_dir.join(format!("about-{tag}.png")))
                    .expect("save");
            });
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    #[ignore]
    fn capture_edgeless_settings_screenshots() {
        let out_dir = std::env::var("EDGELESS_SETTINGS_SHOT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("edgeless-settings-shots"));
        std::fs::create_dir_all(&out_dir).expect("create shot dir");

        for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let session = Session::new(1280, 800, theme);
            session.click(Page::Editor.id());
            for (name, dy) in [
                ("note-text", -520.0_f32),
                ("frame-pen-mindmap", -680.0_f32),
                ("shapes", -740.0_f32),
                ("connector", -740.0_f32),
            ] {
                scroll_settings(&session, dy);
                session.shell(|_, window, _| {
                    window
                        .render_to_image()
                        .expect("render")
                        .save(out_dir.join(format!("edgeless-settings-{name}-{tag}.png")))
                        .expect("save");
                });
            }
        }
    }
}
