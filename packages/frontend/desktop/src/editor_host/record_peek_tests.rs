#![cfg(not(target_family = "wasm"))]

use blocksuite_playground_doc::schema::{
    BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType,
};
use ui::{point, px};
use ui_tokens::ThemeMode;

use super::desktop_ui_tests::Desktop;
use crate::DesktopAppState;

#[test]
fn database_record_peek_create_linked_doc_opens_desktop_center_peek() {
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
                        None,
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
    desktop.inspect(|shell, _, _| {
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
    });
}
