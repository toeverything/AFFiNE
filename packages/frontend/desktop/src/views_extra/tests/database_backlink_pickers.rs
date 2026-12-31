//! The option picker of database backlink `select` cells: closing with Page information,
//! keyboard picks after a search, and scrolling through many options.

use blocksuite_playground_doc::{read::DatabaseCellValue, schema::DatabaseCellSpec};
use ui_tokens::ThemeMode;

use super::{
    Shell,
    database_backlinks::{DATABASE, PARENT, ROW, TARGET, backlink_shell, backlink_state, cell},
};
use crate::doc_store::DatabaseCellEdit;

#[test]
fn database_backlink_option_picker_closes_with_page_information_by_pointer_and_escape() {
    let key = format!("{PARENT}/{DATABASE}/{ROW}");
    let prefix = "desktop.header.info";
    let value = format!("{prefix}.database.{key}.cell.col-status.value");
    let picker = format!("{prefix}.database.{key}.cell.col-status.picker");
    for escape in [false, true] {
        let (_, app) = backlink_shell(true);
        app.click(&format!("{prefix}.database.{key}"));
        app.click(&value);
        assert!(app.contains(&picker), "escape {escape}");
        if escape {
            app.key("escape");
            assert!(!app.contains(&picker), "Escape closes the picker first");
            assert!(app.contains("desktop.header.dialog"));
            app.key("escape");
        } else {
            // The backdrop outside the dialog card.
            app.window
                .simulate_click(ui::point(ui::px(8.0), ui::px(792.0)));
            app.window.request_frame();
        }
        assert!(!app.contains("desktop.header.dialog"), "escape {escape}");
        assert!(!app.contains(&picker), "escape {escape}");
        app.open_page_information();
        app.collapse_properties_section(prefix);
        app.click(&format!("{prefix}.database.{key}"));
        assert!(
            !app.contains(&picker),
            "escape {escape}: the dialog opens again without the picker"
        );
    }
}

#[test]
fn database_backlink_option_picker_picks_a_filtered_option_with_down_and_enter() {
    for dialog in [false, true] {
        let (prefix, app) = backlink_shell(dialog);
        let key = format!("{PARENT}/{DATABASE}/{ROW}");
        let cell_id = |part: &str| format!("{prefix}.database.{key}.cell.col-status.{part}");
        app.click(&format!("{prefix}.database.{key}"));
        app.click(&cell_id("value"));
        app.click(&cell_id("search.0"));
        app.input(|input| input.replace_text_in_range(None, "Done"));
        assert!(app.contains(&cell_id("option.opt-done")), "{prefix}");
        assert!(!app.contains(&cell_id("option.opt-todo")), "{prefix}");
        app.key("down");
        app.key("enter");
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-status"),
                DatabaseCellValue::Text("opt-done".into()),
                "{prefix}"
            );
        });
        assert!(!app.contains(&cell_id("picker")), "{prefix}");
        if dialog {
            assert!(app.contains("desktop.header.dialog"));
        }
    }
}

#[test]
fn database_backlink_option_picker_arrows_choose_rows_and_tab_reaches_option_actions() {
    for dialog in [false, true] {
        for (column, first, second, expected) in [
            (
                "col-status",
                "opt-todo",
                "opt-done",
                DatabaseCellValue::Text("opt-done".into()),
            ),
            (
                "col-tags",
                "opt-rust",
                "opt-ui",
                DatabaseCellValue::MultiSelect(vec!["opt-rust".into(), "opt-ui".into()]),
            ),
        ] {
            let (prefix, app) = backlink_shell(dialog);
            let key = format!("{PARENT}/{DATABASE}/{ROW}");
            let cell_id = |part: &str| format!("{prefix}.database.{key}.cell.{column}.{part}");
            let focused = |part: &str| {
                app.update(|_, window, _| window.frame_snapshot().elements[&cell_id(part)].focused)
            };
            app.click(&format!("{prefix}.database.{key}"));
            app.click(&cell_id("value"));
            app.click(&cell_id("search.0"));
            app.key("down");
            assert!(focused(&format!("option.{first}")), "{prefix} {column}");
            app.key("down");
            assert!(focused(&format!("option.{second}")), "{prefix} {column}");
            app.key("enter");
            app.update(|shell, _, _| {
                assert_eq!(cell(&shell.state.store, column), expected, "{prefix}");
            });

            if !app.contains(&cell_id("picker")) {
                app.click(&cell_id("value"));
            }
            app.click(&cell_id("search.0"));
            app.key("up");
            assert!(focused(&format!("option.{second}")), "{prefix} {column}");
            app.key("up");
            assert!(focused(&format!("option.{first}")), "{prefix} {column}");
            app.key("tab");
            assert!(
                focused(&format!("option.{first}.more")),
                "{prefix} {column}"
            );
            app.key("shift-tab");
            assert!(focused(&format!("option.{first}")), "{prefix} {column}");
            app.key("tab");
            app.key(if dialog { "enter" } else { "space" });
            assert!(
                app.contains(&cell_id(&format!("option.{first}.name"))),
                "{prefix} {column}"
            );
            app.update(|shell, _, _| {
                assert_eq!(cell(&shell.state.store, column), expected, "{prefix}");
            });
        }
    }
}

#[test]
fn database_backlink_option_picker_scrolls_to_and_picks_the_last_of_many_options() {
    let key = format!("{PARENT}/{DATABASE}/{ROW}");
    let prefix = "desktop.header.info";
    for (width, height) in [(1280_u32, 800_u32), (640, 400)] {
        let mut state = backlink_state(ThemeMode::Light);
        let row = state.store.database_backlinks(TARGET).remove(0);
        for index in 3..=42 {
            assert!(state.store.edit_database_backlink_cell(
                &row,
                "col-status",
                DatabaseCellEdit::CreateOption(format!("Option {index:02}")),
                1_000 * index,
            ));
        }
        let last = cell(&state.store, "col-status").as_string_list().remove(0);
        assert!(state.store.edit_database_backlink_cell(
            &row,
            "col-status",
            DatabaseCellEdit::Value(DatabaseCellSpec::Text("opt-todo".into())),
            100_000,
        ));
        // Page information only, so that the 640 px window keeps its top bar menu.
        state.open_doc_in_active_pane(TARGET);
        let app = Shell::with_size(width, height, state);
        app.open_page_information();
        let header = format!("{prefix}.database.{key}");
        reveal(&app, &header, width, height);
        app.click(&header);
        let value = format!("{prefix}.database.{key}.cell.col-status.value");
        reveal(&app, &value, width, height);
        app.click(&value);
        let picker = app.bounds(&format!("{prefix}.database.{key}.cell.col-status.picker"));
        let bottom = picker.y + picker.height;
        assert!(
            picker.y >= 0.0 && bottom <= height as f32,
            "{width}x{height}: {picker:?}"
        );
        let item = format!("{prefix}.database.{key}.cell.col-status.option.{last}");
        assert!(app.bounds(&item).y > bottom, "{width}x{height}");
        app.click(&format!("{prefix}.database.{key}.cell.col-status.search.0"));
        app.key("up");
        app.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let row = &frame.elements[&item];
            assert!(row.focused, "{width}x{height}");
            assert!(
                row.bounds.y >= row.content_mask.y - 0.5
                    && row.bounds.bottom() <= row.content_mask.bottom() + 0.5,
                "{width}x{height}: {:?} in {:?}",
                row.bounds,
                row.content_mask
            );
        });
        app.key("enter");
        app.update(|shell, _, _| {
            assert_eq!(
                cell(&shell.state.store, "col-status"),
                DatabaseCellValue::Text(last.clone()),
                "{width}x{height}"
            );
        });
    }
}

/// Scrolls the Page information dialog until `id` lies inside its clip.
fn reveal(app: &Shell, id: &str, width: u32, height: u32) {
    for _ in 0..24 {
        let shown = app.update(|_, window, _| {
            window.frame_snapshot().elements.get(id).is_some_and(|row| {
                row.bounds.y >= row.content_mask.y - 0.5
                    && row.bounds.bottom() <= row.content_mask.bottom() + 0.5
            })
        });
        if shown {
            return;
        }
        app.scroll(width as f32 / 2.0, height as f32 / 2.0, -60.0);
    }
    panic!("{id} stays outside the dialog at {width}x{height}");
}

#[test]
fn database_backlinks_respect_host_doc_lock_and_trash_permissions() {
    let (_dir, app) = backlink_shell(false);
    let header = format!("desktop.inspector.database.{PARENT}/{DATABASE}/{ROW}");
    let cell_row = format!("desktop.inspector.database.{PARENT}/{DATABASE}/{ROW}.cell.col-done");
    let checkbox =
        format!("desktop.inspector.database.{PARENT}/{DATABASE}/{ROW}.cell.col-done.value");
    app.click(&header);
    assert!(app.contains(&cell_row));
    assert!(
        app.contains(&checkbox),
        "unlocked host doc backlink checkbox should be editable"
    );

    // Open the host doc in a second tab and lock it, then return to tab 0 (TARGET) untouched.
    let (pane_id, parent_tab_id) = app.update(|shell, _, cx| {
        let orig_idx = shell.state.split.active().active_tab;
        shell.state.open_header_doc_in_new_tab(PARENT);
        let pane = shell.state.split.active();
        let pane_id = pane.id;
        let parent_tab_id = pane.active_tab().id;
        assert!(shell.toggle_pane_lock(pane_id, parent_tab_id, PARENT));
        shell.state.split.active_mut().select_tab(orig_idx);
        cx.notify();
        (pane_id, parent_tab_id)
    });
    app.window.request_frame();
    assert!(
        app.contains(&cell_row),
        "expanded backlink section must remain open on TARGET tab"
    );
    assert!(
        !app.contains(&checkbox),
        "locked host doc backlink checkbox must render read-only"
    );

    // Unlocking the host doc restores editability.
    app.update(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane_id, parent_tab_id, PARENT));
        cx.notify();
    });
    app.window.request_frame();
    assert!(
        app.contains(&checkbox),
        "unlocking host doc should restore backlink checkbox editability"
    );
}
