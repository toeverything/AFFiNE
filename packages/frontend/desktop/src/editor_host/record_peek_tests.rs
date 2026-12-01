#![cfg(not(target_family = "wasm"))]

use affine_store::directory::DocMode;
use blocksuite_editor::database::DatabaseAuthoringHitKind;
use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use ui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px,
};
use ui_tokens::ThemeMode;

use super::desktop_ui_tests::Desktop;
use crate::DesktopAppState;

#[test]
fn database_record_peek_creates_linked_doc_then_opens_its_default_mode_or_row_properties() {
    let desktop = Desktop::new_sized(
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02"),
        1280,
        800,
    );
    desktop.inspect(|shell, _, cx| {
        let pane = shell.state.split.active().id;
        let editor = shell.editor_host().pane_entity(pane).unwrap();
        editor.update(cx, |editor, cx| {
            editor
                .edit_page(cx, |page| {
                    let note_id = page
                        .read_page_snapshot()?
                        .root
                        .and_then(|root| {
                            root.children
                                .into_iter()
                                .find(|n| n.flavour == "affine:note")
                                .map(|n| n.id)
                        })
                        .expect("page note");
                    page.add_block(
                        "db-peek-1",
                        BlockSpec::Database(DatabaseSpec {
                            title: "Tasks".into(),
                            columns: vec![DatabaseColumnSpec {
                                id: "title".into(),
                                column_type: "title".into(),
                                name: "Title".into(),
                                data: serde_json::json!({}),
                            }],
                            views: vec![DatabaseViewSpec {
                                id: "v-table".into(),
                                name: "Table".into(),
                                mode: "table".into(),
                                raw: serde_json::json!({
                                    "id": "v-table",
                                    "name": "Table",
                                    "mode": "table",
                                    "columns": [{ "id": "title", "width": 220 }],
                                    "filter": { "type": "group", "op": "and", "conditions": [] }
                                }),
                            }],
                            cells: std::collections::BTreeMap::new(),
                        }),
                        Some(&note_id),
                        Some(0),
                        1_796_169_600_100,
                    )?;
                    page.add_block(
                        "db-row-1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Launch Checklist".into(),
                        },
                        Some("db-peek-1"),
                        None,
                        1_796_169_600_101,
                    )?;
                    Ok(())
                })
                .unwrap();
            editor.open_database_record_sheet("db-peek-1", "db-row-1", cx);
        });
    });
    desktop.frame();
    let prompt_center = desktop.inspect(|_, window, _| {
        let bounds = window
            .frame_snapshot()
            .elements
            .iter()
            .find(|(id, _)| id.ends_with("overlay.database_record_sheet.create_linked_doc"))
            .map(|(_, el)| el.bounds)
            .expect("RecordPeek create_linked_doc CTA");
        point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        )
    });
    desktop.window.simulate_click(prompt_center);
    desktop.frame();
    let linked_doc = desktop.inspect(|shell, _, _| {
        assert!(
            shell.state.peek_view.is_open(),
            "clicking RecordPeek create_linked_doc must open desktop CenterPeek"
        );
        let new_doc_id = shell
            .state
            .peek_view
            .doc_id
            .clone()
            .expect("CenterPeek doc_id");
        assert!(
            shell.state.is_openable_doc(&new_doc_id),
            "newly created linked doc must be hydrated and openable in DesktopDocStore"
        );
        let doc = shell
            .state
            .store
            .get_doc(&new_doc_id)
            .expect("newly created linked doc stored in DesktopDocStore");
        assert_eq!(doc.meta.title, "Launch Checklist");
        new_doc_id
    });

    desktop.change(|state| {
        state.peek_view.close();
        assert!(
            state
                .store
                .set_doc_default_mode(&linked_doc, DocMode::Edgeless)
        );
    });
    click_expand_row(&desktop);
    desktop.inspect(|shell, _, cx| {
        assert_eq!(
            shell.state.peek_view.doc_id.as_deref(),
            Some(linked_doc.as_str())
        );
        let peek = shell
            .editor_host()
            .peek_entity()
            .expect("CenterPeek editor");
        assert_eq!(peek.read(cx).mode(), playground::PlaygroundMode::Edgeless);
    });

    // A trashed document keeps its read-only peek, so close it before the row opens again.
    desktop.change(|state| {
        assert!(state.trash_doc(&linked_doc));
        assert!(state.peek_view.is_open());
        state.peek_view.close();
    });
    click_expand_row(&desktop);
    desktop.inspect(|shell, _, cx| {
        assert!(!shell.state.peek_view.is_open());
        let pane = shell.state.split.active().id;
        let editor = shell.editor_host().pane_entity(pane).unwrap();
        let sheet = editor
            .read(cx)
            .database_record_sheet()
            .expect("RecordSheet");
        assert_eq!(sheet.block_id, "db-peek-1");
        assert_eq!(sheet.row_id, "db-row-1");
    });
}

fn click_expand_row(desktop: &Desktop) {
    let cell = desktop.inspect(|shell, window, cx| {
        let pane = shell.state.split.active().id;
        let editor = shell.editor_host().pane_entity(pane).unwrap();
        let (x, y) = editor
            .read(cx)
            .database_authoring_hit_screen_center("db-peek-1", window, |hit| {
                matches!(hit, DatabaseAuthoringHitKind::EditCell { row_id, .. } if row_id == "db-row-1")
            })
            .expect("row title cell");
        point(px(x), px(y))
    });
    let right = MouseButton::Right;
    let modifiers = Modifiers::default();
    for input in [
        PlatformInput::MouseMove(MouseMoveEvent {
            position: cell,
            pressed_button: None,
            modifiers,
        }),
        PlatformInput::MouseDown(MouseDownEvent {
            button: right,
            position: cell,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            button: right,
            position: cell,
            modifiers,
            click_count: 1,
        }),
    ] {
        desktop.window.dispatch_input(input);
    }
    desktop.frame();

    let expand = desktop.inspect(|_, window, _| {
        let bounds =
            window.frame_snapshot().elements["overlay.database_popover.row_menu.open"].bounds;
        point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        )
    });
    desktop.window.simulate_click(expand);
    desktop.frame();
}
