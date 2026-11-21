//! Semantic snapshot IDs and states of the database popovers that draw their rows as paint
//! primitives (`overlay.database_popover.<scope>.<item>`).

use blocksuite_editor::database::{ActiveToolbarPanel, ColumnMenuState, DatabaseAuthoringState};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc};

#[test]
fn database_popovers_record_unique_item_ids_with_text_and_states() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        900,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let column_menu = |column: &'static str, types: bool, formats: bool| {
        move |a: &mut DatabaseAuthoringState| {
            a.column_menu = Some(ColumnMenuState {
                column_id: column.into(),
                rename_draft: String::new(),
                type_submenu_open: types,
            });
            a.number_format_open = formats;
        }
    };
    let panel = |panel| move |a: &mut DatabaseAuthoringState| a.toolbar_panel = Some(panel);
    let closed = column_menu("col-budget", false, false);
    let types = column_menu("col-note", true, false);
    let formats = column_menu("col-budget", false, true);
    // (scope, open the popover, items that must be there, `name=state` pairs that must hold)
    type Case<'a> = (
        &'a str,
        &'a dyn Fn(&mut DatabaseAuthoringState),
        &'a [&'a str],
        &'a [(&'a str, &'a str, serde_json::Value)],
    );
    let menu = "overlay.database_popover.column_menu";
    let cases: [Case; 6] = [
        (
            "column_menu",
            &closed,
            &["type", "number_format", "delete"],
            &[
                (
                    "type",
                    "submenu",
                    serde_json::json!(format!("{menu}.type_menu")),
                ),
                ("type", "expanded", serde_json::json!(false)),
                (
                    "number_format",
                    "submenu",
                    serde_json::json!(format!("{menu}.number_format_menu")),
                ),
                ("number_format", "expanded", serde_json::json!(false)),
                ("delete", "submenu", serde_json::json!(false)),
            ],
        ),
        (
            "column_menu",
            &types,
            &[
                "type",
                "type_menu",
                "type_menu.rich-text",
                "type_menu.number",
            ],
            &[
                ("type", "expanded", serde_json::json!(true)),
                ("type_menu.rich-text", "selected", serde_json::json!(true)),
                ("type_menu.number", "selected", serde_json::json!(false)),
            ],
        ),
        (
            "column_menu",
            &formats,
            &[
                "number_format_menu",
                "number_format_menu.currencyUSD",
                "number_format_menu.percent",
            ],
            &[
                ("number_format", "expanded", serde_json::json!(true)),
                (
                    "number_format_menu.currencyUSD",
                    "selected",
                    serde_json::json!(true),
                ),
                (
                    "number_format_menu.percent",
                    "selected",
                    serde_json::json!(false),
                ),
            ],
        ),
        ("sort", &panel(ActiveToolbarPanel::Sort), &[], &[]),
        ("filter", &panel(ActiveToolbarPanel::Filter), &[], &[]),
        (
            "view_settings",
            &panel(ActiveToolbarPanel::ViewOptions),
            &[],
            &[],
        ),
    ];
    for (scope, open, items, states) in cases {
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.update_database_authoring(
                    &db_id,
                    |a| {
                        a.dismiss_popovers();
                        open(a);
                    },
                    cx,
                );
            })
            .unwrap();
        });
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
        let mut frame = app.update(|cx| {
            win.update(cx, |_, w, _| w.frame_snapshot().clone())
                .unwrap()
        });
        ui_kit::apply_snapshot_meta(&mut frame);
        assert!(
            frame.repeated_ids().is_empty(),
            "{scope}: {:?}",
            frame.repeated_ids()
        );
        let root = format!("overlay.database_popover.{scope}");
        let under: Vec<_> = frame
            .elements
            .values()
            .filter(|el| el.local_id().starts_with(&format!("{root}.")))
            .collect();
        let keys: Vec<_> = under.iter().map(|el| el.local_id()).collect();
        assert!(
            frame.elements.contains_key(&root),
            "{scope}: no root in {keys:?}"
        );
        assert!(!under.is_empty(), "{scope}: no items");
        for item in items {
            let id = format!("{root}.{item}");
            assert!(
                frame.elements.contains_key(&id),
                "{scope}: no {id} in {keys:?}"
            );
        }
        assert!(
            frame
                .elements
                .keys()
                .all(|key| !key.contains(ui_kit::META_MARKER))
        );
        let state = |id: &str| serde_json::to_value(&frame.elements[id].state).unwrap();
        // Every direct node is a card or an input marked `menu_item: false`, or a control with
        // states and text.
        for el in under
            .iter()
            .filter(|el| !el.local_id()[root.len() + 1..].contains('.'))
        {
            let local = el.local_id();
            let structural = local.ends_with(".input")
                || local.ends_with(".rename")
                || local.ends_with("_menu")
                || local.ends_with(".close")
                || local.ends_with(".back")
                || local.ends_with(".remove");
            if structural {
                assert_eq!(state(&el.id)["menu_item"], false, "{local}");
                continue;
            }
            assert!(!el.state.contains_key("menu_item"), "{local}");
            assert_eq!(state(&el.id)["disabled"], false, "{local}");
            assert!(el.state.contains_key("submenu"), "{local}");
            assert!(el.text.is_some(), "{scope}: {local} has no text");
        }
        assert_eq!(state(&root)["menu_item"], false, "{scope}");
        for (item, name, value) in states {
            assert_eq!(
                state(&format!("{root}.{item}"))[name],
                *value,
                "{scope} {item} {name}"
            );
        }
    }
}
