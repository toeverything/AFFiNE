use ui::{Focusable, point, px};
use ui_tokens::ThemeMode;

use super::{Shell, trash_and_tags::inspector_shell};
use crate::{DesktopAppState, DocInspectorTab, DocViewMode};

const DOC: &str = "doc-sync";

pub(super) fn properties(dialog: bool) -> (&'static str, Shell) {
    let app = inspector_shell(DOC);
    if dialog {
        app.open_page_information();
        ("desktop.header.info", app)
    } else {
        ("desktop.inspector", app)
    }
}

#[test]
fn properties_focus_cycles_in_both_directions_from_the_hidden_rows_toggle() {
    for dialog in [false, true] {
        for (key, order) in [
            (
                "tab",
                [
                    Some("links.backlink"),
                    Some("links.outgoing"),
                    None,
                    Some("properties.section"),
                    Some("tag.add"),
                    Some("custom.more"),
                ],
            ),
            (
                "shift-tab",
                [
                    Some("tag.add"),
                    Some("properties.section"),
                    None,
                    Some("links.outgoing"),
                    Some("links.backlink"),
                    Some("custom.more"),
                ],
            ),
        ] {
            let (prefix, app) = properties(dialog);
            app.collapse_hidden_properties(prefix);
            let mut anchor = None;
            // The inspector leaves the cycle after its last stop, and the dialog keeps it.
            let steps = if dialog { 12 } else { 3 };
            for expected in order.into_iter().cycle().take(steps) {
                app.key(key);
                for stop in order.into_iter().flatten() {
                    assert_eq!(
                        app.is_highlighted(&format!("{prefix}.{stop}")),
                        expected == Some(stop),
                        "{prefix}: {key} should focus {expected:?}, checked {stop}"
                    );
                }
                if expected.is_none() {
                    let focused = app.update(|_, window, cx| window.focused(cx));
                    if dialog {
                        let anchor =
                            anchor.get_or_insert_with(|| focused.clone().expect("dialog anchor"));
                        assert_eq!(focused.as_ref(), Some(&*anchor), "{prefix}");
                    } else {
                        let shell = app.update(|shell, _, cx| shell.focus_handle(cx));
                        assert!(focused.is_some_and(|focus| focus != shell), "{prefix}");
                    }
                }
            }
        }
    }
}

#[test]
fn app_tabs_and_properties_share_the_workbench_focus_order() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(DOC);
    while state.split.panes[0].tabs.len() < 4 {
        state.open_app_tab(DocViewMode::Page);
    }
    state.open_doc_in_active_pane(DOC);
    assert_eq!(state.split.panes[0].tabs.len(), 4);
    state.inspector_tab = Some(DocInspectorTab::Info);
    let app = Shell::with_state(1280, state);
    let tab = |index| format!("desktop.app_tabs.tab.{index}");
    let new = "desktop.app_tabs.new";
    for _ in 0..32 {
        app.update(|_, window, cx| window.focus_next(cx));
        app.window.request_frame();
        if app.is_highlighted(&tab(0)) {
            break;
        }
    }
    assert!(app.is_highlighted(&tab(0)));

    for next in [tab(1), tab(2), tab(3), new.to_owned()] {
        app.key("tab");
        assert!(!app.is_highlighted("desktop.inspector.tag.add"));
        app.key("tab");
        assert!(app.is_highlighted(&next), "{next}");
    }
    for index in (0..4).rev() {
        app.key("shift-tab");
        assert!(!app.is_highlighted("desktop.inspector.links.outgoing"));
        app.key("shift-tab");
        assert!(app.is_highlighted(&tab(index)), "tab {index}");
    }

    let order = [
        "properties.section",
        "tag.add",
        "custom.add",
        "custom.more",
        "links.backlink",
        "links.outgoing",
    ];
    let mut stops = Vec::new();
    for _ in 0..96 {
        app.key("tab");
        for suffix in order {
            if app.is_highlighted(&format!("desktop.inspector.{suffix}")) {
                stops.push(suffix);
            }
        }
        if app.is_highlighted(&tab(0)) {
            break;
        }
    }
    assert_eq!(stops, order);
    assert!(app.is_highlighted(&tab(0)));
}

#[test]
fn link_headers_toggle_by_pointer_and_keyboard_with_bidirectional_focus() {
    for dialog in [false, true] {
        let (prefix, app) = properties(dialog);
        app.collapse_properties_section(prefix);
        let outgoing = format!("{prefix}.links.outgoing");
        let backlinks = format!("{prefix}.links.backlink");
        app.click(&backlinks);
        app.key("tab");
        assert!(app.is_highlighted(&outgoing), "{prefix}");
        app.key("space");
        assert!(
            !app.contains(&format!("{prefix}.outgoing.doc-arch")),
            "{prefix}"
        );
        app.key("shift-tab");
        assert!(app.is_highlighted(&backlinks), "{prefix}");
        assert!(!app.is_highlighted(&outgoing), "{prefix}");
        app.key("space");
        assert!(
            app.contains(&format!("{prefix}.backlink.doc-arch")),
            "{prefix}"
        );
        app.key("enter");
        assert!(
            !app.contains(&format!("{prefix}.backlink.doc-arch")),
            "{prefix}"
        );
    }
}

#[test]
fn properties_leaves_tab_with_the_focused_writable_editor() {
    let app = inspector_shell(DOC);
    let body = app.bounds("page.block.p-sync");
    app.window
        .simulate_click(point(px(body.x + 12.0), px(body.y + 8.0)));
    app.window.request_frame();
    let editor_focused = || {
        app.update(|shell, window, cx| {
            shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .is_some_and(|editor| editor.read(cx).editor_input_is_focused(window))
        })
    };
    assert!(editor_focused());
    for key in ["tab", "shift-tab"] {
        app.key(key);
        assert!(editor_focused(), "{key}");
    }
}

#[test]
fn short_page_information_scrolls_the_input_and_both_headers_into_view() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(DOC);
    let app = Shell::with_size(640, 400, state);
    app.open_page_information();
    app.collapse_hidden_properties("desktop.header.info");
    let assert_visible = |stop| {
        let id = format!("desktop.header.info.{stop}");
        assert!(app.is_highlighted(&id), "{id}");
        app.update(|_, window, _| {
            let row = &window.frame_snapshot().elements[&id];
            assert!(
                row.bounds.y >= row.content_mask.y - 0.5
                    && row.bounds.bottom() <= row.content_mask.bottom() + 0.5,
                "{id}: {:?} outside {:?}",
                row.bounds,
                row.content_mask,
            );
        });
    };
    app.key("shift-tab");
    assert_visible("tag.add");
    app.key("enter");
    assert_visible("tag.input");
    for (key, stop) in [
        ("tab", "custom.more"),
        ("tab", "links.backlink"),
        ("tab", "links.outgoing"),
        ("shift-tab", "links.backlink"),
        ("shift-tab", "custom.more"),
        ("shift-tab", "tag.input"),
        ("shift-tab", "properties.section"),
    ] {
        app.key(key);
        assert_visible(stop);
    }
}

#[test]
fn filtering_keeps_a_chosen_index_and_does_not_choose_a_row_on_its_own() {
    for (query, downs, selected) in [("ru", 1, false), ("ru", 2, false), ("", 0, true)] {
        let app = inspector_shell(DOC);
        app.click("desktop.inspector.tag.add");
        app.set_query("", query);
        for _ in 0..downs {
            app.key("down");
        }
        if downs == 1 {
            assert!(app.is_highlighted("desktop.inspector.tag.create"));
        }
        app.input(|input| {
            input.replace_text_in_range(None, if query.is_empty() { "rust" } else { "st" })
        });
        assert_eq!(
            app.is_highlighted("desktop.inspector.tag.option.rust"),
            downs > 0
        );
        app.key("enter");
        assert_eq!(app.doc_tags(DOC).iter().any(|tag| tag == "rust"), selected);
    }
}

#[test]
fn clearing_the_query_restores_the_explicit_tag_index_in_both_views() {
    for dialog in [false, true] {
        let (prefix, app) = properties(dialog);
        let id = |tag| format!("{prefix}.tag.option.{tag}");
        app.click(&format!("{prefix}.tag.add"));
        for _ in 0..3 {
            app.key("down");
        }
        assert!(app.is_highlighted(&id("release")), "{prefix}");
        app.set_query("", "rust");
        assert!(app.is_highlighted(&id("rust")), "{prefix}");
        app.set_query("rust", "");
        assert!(app.is_highlighted(&id("release")), "{prefix}");
        app.key("enter");
        assert_eq!(app.doc_tags(DOC), ["rust"], "{prefix}");
    }
}

#[test]
fn custom_property_creation_and_ime_value_edit_work_in_both_properties_views() {
    for dialog in [false, true] {
        let (prefix, app) = properties(dialog);
        let custom = |id: &str| format!("{prefix}.custom.{id}");
        app.click(&custom("add"));
        app.click(&custom("create.text"));
        let id = app.update(|shell, _, _| {
            let rows = shell.state.store.custom_property_rows(DOC);
            let (row, value) = rows.first().expect("new property");
            assert_eq!(row.name.as_deref(), Some("Text"));
            assert_eq!(row.property_type, "text");
            assert!(value.is_empty());
            row.id.clone()
        });
        app.click(&custom(&format!("{id}.edit.name")));
        app.input(|input| input.replace_text_in_range(Some(0..4), "Summary"));
        app.key("enter");
        app.key("escape");
        app.update(|shell, _, _| {
            let rows = shell.state.store.custom_property_rows(DOC);
            assert_eq!(rows[0].0.name.as_deref(), Some("Summary"));
        });
        let value = custom(&format!("{id}.value"));
        app.click(&value);
        app.input(|input| input.replace_and_mark_text_in_range(None, "临时", Some(2..2)));
        app.key("escape");
        if dialog {
            assert!(app.contains("desktop.header.dialog"));
        }
        app.input(|input| assert_eq!(input.marked_text_range(), None));
        app.input(|input| input.replace_text_in_range(None, "交付"));
        app.key("enter");
        app.input(|input| input.replace_text_in_range(None, "临时"));
        app.key("escape");
        if dialog {
            assert!(app.contains("desktop.header.dialog"));
        }
        app.update(|shell, _, _| {
            assert_eq!(
                shell.state.store.custom_property_rows(DOC)[0].1,
                "交付\n临时"
            );
        });
        app.click(&value);
        app.input(|input| input.replace_text_in_range(Some(0..5), "验收"));
        app.key("tab");
        app.update(|shell, _, _| {
            assert_eq!(shell.state.store.custom_property_rows(DOC)[0].1, "验收");
        });
    }
}

#[test]
fn short_page_information_reveals_custom_property_focus_and_sqlite_keeps_it_read_only() {
    for read_only in [false, true] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        let mut id = String::new();
        for index in 0..5 {
            id = state
                .store
                .create_custom_property(DOC, &format!("Field {index}"), "text")
                .expect("property");
        }
        assert!(state.store.set_custom_property_value(DOC, &id, "Visible"));
        if read_only {
            state.store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
                "readonly-properties.affine",
                "ws-readonly-properties",
                0,
            ));
        }
        let app = Shell::with_size(640, 400, state);
        app.open_page_information();
        let last = format!("desktop.header.info.custom.{id}.value");
        if read_only {
            assert!(!app.contains("desktop.header.info.custom.add"));
            assert!(!app.contains(&last));
            app.update(|shell, _, _| {
                assert!(
                    !shell
                        .state
                        .store
                        .set_custom_property_value(DOC, &id, "Blocked")
                );
                assert_eq!(
                    shell
                        .state
                        .store
                        .custom_property_rows(DOC)
                        .last()
                        .unwrap()
                        .1,
                    "Visible"
                );
            });
        } else {
            for _ in 0..64 {
                if app.is_highlighted(&last) {
                    break;
                }
                app.key("tab");
            }
            assert!(app.is_highlighted(&last));
            app.update(|_, window, _| {
                let row = &window.frame_snapshot().elements[&last];
                assert!(row.bounds.y >= row.content_mask.y - 0.5);
                assert!(row.bounds.bottom() <= row.content_mask.bottom() + 0.5);
            });
        }
    }
}

#[test]
fn property_menu_renames_reveals_and_deletes_a_checkbox_in_both_views() {
    for dialog in [false, true] {
        let (prefix, app) = properties(dialog);
        let custom = |id: &str| format!("{prefix}.custom.{id}");
        app.click(&custom("add"));
        app.click(&custom("create.checkbox"));
        let id =
            app.update(|shell, _, _| shell.state.store.custom_property_rows(DOC)[0].0.id.clone());
        let name = custom(&format!("{id}.name"));
        let value = custom(&format!("{id}.value"));
        let row =
            || app.update(|shell, _, _| shell.state.store.custom_property_rows(DOC).remove(0));

        app.click(&value);
        assert_eq!(row().1, "true");
        app.click(&name);
        app.click(&custom(&format!("{id}.edit.name")));
        app.input(|input| input.replace_text_in_range(Some(0..8), "Reviewed"));
        app.key("enter");
        assert_eq!(row().0.name.as_deref(), Some("Reviewed"));
        app.click(&custom("visibility.always-hide"));
        assert!(app.contains(&name), "{prefix}: the hidden rows start shown");
        // The row stays, so its menu stays open too.
        assert!(app.contains(&custom("visibility.always-show")), "{prefix}");
        app.key("escape");
        app.click(&custom("add"));
        let reveal = custom(&format!("show.{id}"));
        app.update(|_, window, _| {
            let row = &window.frame_snapshot().elements[&reveal];
            assert!(row.bounds.bottom() > row.content_mask.bottom(), "{row:?}");
        });
        let first = app.bounds(&custom("create.text"));
        app.scroll(first.x + 20.0, first.y + 10.0, -300.0);
        app.update(|_, window, _| {
            let row = &window.frame_snapshot().elements[&reveal];
            assert!(row.bounds.y >= row.content_mask.y - 0.5, "{row:?}");
            assert!(
                row.bounds.bottom() <= row.content_mask.bottom() + 0.5,
                "{row:?}"
            );
        });
        app.click(&reveal);
        assert!(app.contains(&name));
        assert_eq!(row().0.show.as_deref(), Some("always-show"));

        app.click(&name);
        app.click(&custom("delete"));
        app.click(&custom("delete.cancel"));
        assert!(app.contains(&name));
        app.click(&name);
        app.click(&custom("delete"));
        app.click(&custom("delete.confirm"));
        assert!(!app.contains(&name));
        assert_eq!(row().0.is_deleted, Some(true));
    }
}

#[test]
fn calendar_selection_and_clear_write_the_date_string() {
    let (prefix, app) = properties(false);
    let custom = |id: &str| format!("{prefix}.custom.{id}");
    let id = app.update(|shell, _, cx| {
        let id = shell
            .state
            .store
            .create_custom_property(DOC, "Due date", "date")
            .expect("date property");
        cx.notify();
        id
    });
    app.window.request_frame();
    let calendar = custom(&format!("{id}.calendar"));
    app.click(&calendar);
    app.click(&custom("date.8"));
    let value =
        || app.update(|shell, _, _| shell.state.store.custom_property_rows(DOC).remove(0).1);
    assert_eq!(value(), "2026-12-08");
    app.click(&calendar);
    app.click(&custom("date.clear"));
    assert_eq!(value(), "");
}

fn seed_property(
    state: &mut DesktopAppState,
    id: &str,
    name: &str,
    index: &str,
    show: Option<&str>,
) {
    let mut property = serde_json::json!({"id": id, "type": "text", "name": name, "index": index});
    if let Some(show) = show {
        property["show"] = serde_json::json!(show);
    }
    state
        .store
        .directory
        .db_mut()
        .upsert_db_row(
            affine_store::workspace_db::WorkspaceDbTableName::DocCustomPropertyInfo,
            &property,
        )
        .expect("workspace property definition");
}

#[test]
fn multiline_js_text_grows_and_commits_edited_and_pasted_lines_on_blur() {
    use affine_store::workspace_db::WorkspaceDbTableName;
    let (app, input) = multiline_property("First line\nSecond line", false);
    let initial_height = app.bounds(input).height;
    assert!(initial_height >= 44.0);
    app.click(input);
    app.input(|handler| {
        assert_eq!(
            handler.text_for_range(0..22, &mut None).as_deref(),
            Some("First line\nSecond line"),
        );
    });
    app.key("ctrl-end");
    app.key("enter");
    app.input(|handler| handler.replace_text_in_range(None, "Third line"));
    assert!(app.bounds(input).height >= initial_height + 20.0);
    app.app.update(|cx| {
        cx.write_to_clipboard(ui::ClipboardItem::new_string(
            "\r\nPasted one\r\nPasted two  \r\n".into(),
        ))
    });
    app.key("ctrl-v");
    app.key("tab");
    app.update(|shell, _, _| {
        let expected = "First line\nSecond line\nThird line\nPasted one\nPasted two";
        let store = &mut shell.state.store;
        let row = store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .get_raw_row(DOC)
            .unwrap();
        assert_eq!(row["custom:summary"], expected);
        assert_eq!(store.custom_property_rows(DOC)[0].1, expected);
    });
}

#[test]
fn short_add_property_menu_reveals_the_last_hidden_item_by_tab_and_wheel() {
    for wheel in [false, true] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        for i in 1..=18 {
            seed_property(
                &mut state,
                &format!("hidden-{i:02}"),
                &format!("Hidden {i:02}"),
                &format!("a1{i:02}"),
                Some("always-hide"),
            );
        }
        let app = Shell::with_size(640, 400, state);
        app.open_page_information();
        for _ in 0..128 {
            app.key("tab");
            if app.is_highlighted("desktop.header.info.custom.add") {
                break;
            }
        }
        assert!(app.is_highlighted("desktop.header.info.custom.add"));
        app.key("enter");
        let target = "desktop.header.info.custom.show.hidden-18";
        if wheel {
            let first = app.bounds("desktop.header.info.custom.create.text");
            app.scroll(first.x + 20.0, first.y + 10.0, -900.0);
        } else {
            for entry in [
                "create.text",
                "create.number",
                "create.checkbox",
                "create.date",
                "create.createdBy",
                "create.updatedBy",
                "create.updatedAt",
                "create.createdAt",
                "create.docPrimaryMode",
                "create.journal",
                "create.edgelessTheme",
                "create.pageWidth",
                "create.template",
            ] {
                app.key("tab");
                let id = format!("desktop.header.info.custom.{entry}");
                assert!(app.is_highlighted(&id), "{id}");
            }
            for i in 1..=18 {
                app.key("tab");
                let id = format!("desktop.header.info.custom.show.hidden-{i:02}");
                assert!(app.is_highlighted(&id), "{id}");
            }
            app.key("shift-tab");
            assert!(app.is_highlighted("desktop.header.info.custom.show.hidden-17"));
            app.key("tab");
            assert!(app.is_highlighted(target));
        }
        app.update(|_, window, _| {
            let row = &window.frame_snapshot().elements[target];
            assert!(row.bounds.y >= row.content_mask.y - 0.5, "{row:?}");
            assert!(
                row.bounds.bottom() <= row.content_mask.bottom() + 0.5,
                "{row:?}"
            );
            assert!(row.bounds.bottom() < 400.0, "{row:?}");
        });
        app.click(target);
        app.update(|shell, _, _| {
            let rows = shell.state.store.custom_property_rows(DOC);
            assert_eq!(rows[17].0.id, "hidden-18");
            assert_eq!(rows[17].0.show.as_deref(), Some("always-show"));
        });
    }
}

#[test]
fn native_properties_interleave_custom_and_builtin_rows_in_index_order() {
    for dialog in [false, true] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane(DOC);
        state.inspector_tab = Some(DocInspectorTab::Info);
        seed_property(&mut state, "priority", "Priority", "Zz", None);
        seed_property(&mut state, "rank", "Rank", "a0000004", None);
        let app = Shell::with_state(1280, state);
        let prefix = if dialog {
            app.open_page_information();
            "desktop.header.info"
        } else {
            "desktop.inspector"
        };
        let rows = [
            "custom.priority.name",
            "builtin.tags",
            "builtin.createdAt",
            "custom.rank.name",
            "builtin.updatedAt",
        ]
        .map(|row| app.bounds(&format!("{prefix}.{row}")).y);
        assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "{rows:?}");
    }
}

fn multiline_property(value: &str, dialog: bool) -> (Shell, &'static str) {
    use affine_store::workspace_db::WorkspaceDbTableName;
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(DOC);
    state.inspector_tab = Some(DocInspectorTab::Info);
    seed_property(&mut state, "summary", "Summary", "a1", None);
    state
        .store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({"id": DOC, "custom:summary": value}),
        )
        .expect("JS document property row");
    let app = Shell::with_state(1280, state);
    let input = if dialog {
        app.open_page_information();
        "desktop.header.info.custom.summary.value"
    } else {
        "desktop.inspector.custom.summary.value"
    };
    (app, input)
}

#[test]
fn dragging_across_lines_selects_the_text_replaced_on_blur() {
    use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

    let (app, input) = multiline_property("first line\nsecond line", false);
    app.click(input);
    let (start, end) = app.input(|handler| {
        let point_at = |handler: &mut ui::PlatformInputHandler, index| {
            let caret = handler
                .bounds_for_range(index..index)
                .expect("caret bounds");
            caret.origin + point(px(0.1), px(4.0))
        };
        (point_at(handler, 0), point_at(handler, 16))
    });
    app.window
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: start,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }));
    app.window.request_frame();
    app.window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }));
    app.window.request_frame();
    app.window
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }));
    app.window.request_frame();

    app.input(|handler| {
        let selection = handler.selected_text_range(false).expect("drag selection");
        assert_eq!(selection.range, 0..16);
        assert_eq!(
            handler
                .text_for_range(selection.range, &mut None)
                .as_deref(),
            Some("first line\nsecon"),
        );
        handler.replace_text_in_range(None, "Replacement");
    });
    app.key("tab");
    app.update(|shell, _, _| {
        assert_eq!(
            shell.state.store.custom_property_rows(DOC)[0].1,
            "Replacementd line"
        );
    });
}

#[test]
fn multiline_home_and_end_preserve_other_lines_in_both_properties_views() {
    for dialog in [false, true] {
        let (app, input) = multiline_property("First line\nSecond line", dialog);
        app.click(input);
        app.key("ctrl-home");
        app.key("end");
        app.input(|handler| {
            assert_eq!(
                handler.selected_text_range(false).expect("caret").range,
                10..10
            );
        });
        app.key("cmd-down");
        app.key("cmd-left");
        app.input(|handler| {
            assert_eq!(
                handler.selected_text_range(false).expect("caret").range,
                11..11
            );
        });
        app.key("cmd-right");
        app.key("shift-home");
        app.input(|handler| {
            assert_eq!(
                handler.selected_text_range(false).expect("selection").range,
                11..22
            );
            handler.replace_text_in_range(None, "Replacement");
        });
        app.key("tab");
        app.update(|shell, _, _| {
            assert_eq!(
                shell.state.store.custom_property_rows(DOC)[0].1,
                "First line\nReplacement"
            );
        });
    }
}
