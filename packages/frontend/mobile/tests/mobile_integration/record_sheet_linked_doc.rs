//! End-to-end regression test for creating a linked document from a database row's mobile
//! `RecordSheet` inside a live `MobileShellView`, verifying that the parent database page's
//! `LinkedPage` row-title rewrite persists across navigation to the new document and back.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use affine_mobile::{Locale, MobileShellView, register_mobile_fonts, seed_showcase_state};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

fn seed_database_doc_bytes() -> Vec<u8> {
    let mut session = PageDocSession::new("doc-arch", 401).expect("new page doc");
    session
        .add_block(
            "root",
            BlockSpec::Page {
                title: "DB Host".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
    session
        .add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
    let db_spec = DatabaseSpec {
        title: "Tasks".into(),
        columns: vec![
            DatabaseColumnSpec {
                id: "title".into(),
                column_type: "title".into(),
                name: "Task".into(),
                data: serde_json::json!({}),
            },
            DatabaseColumnSpec {
                id: "col-done".into(),
                column_type: "checkbox".into(),
                name: "Done".into(),
                data: serde_json::json!({}),
            },
        ],
        cells: Default::default(),
        views: vec![DatabaseViewSpec {
            id: "v-table".into(),
            name: "Table".into(),
            mode: "table".into(),
            raw: serde_json::json!({
                "columns": [{"id": "title"}, {"id": "col-done"}],
                "filter": {"type": "group", "op": "and", "conditions": []},
                "header": {"titleColumn": "title", "iconColumn": "type"}
            }),
        }],
    };
    session
        .add_block("db-1", BlockSpec::Database(db_spec), Some("note"), None, 3)
        .unwrap();
    session
        .add_block(
            "row-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Mobile Row Note".into(),
            },
            Some("db-1"),
            None,
            4,
        )
        .unwrap();
    session.stop_capturing().unwrap();
    session.encode_update_v1().unwrap()
}

fn row_resolves_linked_page(bytes: &[u8], expected_doc_id: &str) -> bool {
    let mut session = PageDocSession::new("doc-arch", 402).expect("decode doc-arch");
    session.apply_remote_update_v1(bytes).expect("apply bytes");
    let snap = session.read_page_snapshot().expect("snapshot");
    let Some(BlockContent::Database(db)) = snap.block("db-1").map(|n| &n.content) else {
        return false;
    };
    let Some(row) = db.rows.iter().find(|r| r.row_id == "row-1") else {
        return false;
    };
    let titles = BTreeMap::from([(expected_doc_id.to_string(), "Resolved Title".to_string())]);
    row.title.plain == " "
        && playground::database::resolve_rich_text_plain(&row.title, &titles) == "@Resolved Title"
}

#[test]
fn mobile_shell_record_sheet_create_linked_doc_persists_parent_reference_across_navigation() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-04");
    state
        .active_workspace_mut()
        .set_doc_crdt_update("doc-arch", seed_database_doc_bytes());
    state.open_document("doc-arch", 0.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let out: Rc<RefCell<Option<ui::WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
    let slot = out.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
            )
            .expect("open headless mobile window");
        *slot.borrow_mut() = Some(win);
    });
    let window = out.borrow_mut().take().unwrap();
    let headless = platform.windows().into_iter().next().unwrap();
    let pump = || {
        for _ in 0..4 {
            headless.request_frame();
            platform.run_until_parked();
        }
    };
    pump();

    // Open RecordSheet for row-1 on the live embedded PlaygroundView.
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                let editor = view.page_editor().expect("embedded page editor").clone();
                editor.update(cx, |pv, cx| {
                    pv.open_database_record_sheet("db-1", "row-1", cx);
                });
            })
            .unwrap();
    });
    pump();

    // Click the create-linked-doc prompt inside the rendered RecordSheet.
    let prompt_bounds = app.update(|cx| {
        window
            .update(cx, |_, w, _| {
                w.frame_snapshot()
                    .elements
                    .iter()
                    .find(|(id, _)| id.ends_with("overlay.database_record_sheet.create_linked_doc"))
                    .map(|(_, el)| el.bounds)
                    .expect("create_linked_doc prompt must render in MobileShellView RecordSheet")
            })
            .unwrap()
    });
    let pos = point(
        px(prompt_bounds.x + prompt_bounds.width * 0.5),
        px(prompt_bounds.y + prompt_bounds.height * 0.5),
    );
    headless.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: pos,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    }));
    headless.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: pos,
        modifiers: Modifiers::default(),
        click_count: 1,
    }));
    pump();

    // MobileShellView must have navigated to the newly created document.
    let new_doc_id = app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let active = view
                    .state
                    .page_doc_id()
                    .expect("active page after create_linked_doc")
                    .to_string();
                assert_ne!(active, "doc-arch", "must navigate to the new linked doc");
                let created = view
                    .state
                    .active_workspace()
                    .doc(&active)
                    .expect("new linked doc must exist in workspace");
                assert_eq!(created.title, "Mobile Row Note");
                active
            })
            .unwrap()
    });

    // Navigate back to doc-arch and verify the parent database row persisted LinkedPage(new_doc_id).
    app.update(|cx| {
        window
            .update(cx, |view, _, cx| {
                view.state.open_document("doc-arch", 10.0);
                cx.notify();
            })
            .unwrap();
    });
    pump();

    let persisted = app.update(|cx| {
        window
            .update(cx, |view, _, _| {
                let bytes = view
                    .state
                    .active_workspace()
                    .doc_crdt_updates()
                    .get("doc-arch")
                    .expect("doc-arch CRDT bytes");
                row_resolves_linked_page(bytes, &new_doc_id)
            })
            .unwrap()
    });
    assert!(
        persisted,
        "parent database row must retain LinkedPage({new_doc_id}) after navigating away and back"
    );
}
