use std::{collections::HashMap, path::Path};

use blocksuite_playground_doc::{
    schema::BlockSpec,
    session::{PageDocSession, any_to_normalized_json},
};
use serde_json::{Value, json};
use ui::{AppContext as _, Application, HeadlessPlatform};

use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundView};

use super::{
    QuickConnectDirection, edgeless_toolbar_tests::build_edgeless_toolbar_test_doc,
    paste_convert::remap_surface_element, sync_selection_from_snapshot,
};

#[path = "../../../doc/tests/support/yjs.rs"]
mod yjs;

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_quick_connect_and_note_slice() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let app = Application::with_platform(HeadlessPlatform::new(32, 32, 1.0)).run_embedded(|_| {});
    app.update(|cx| {
        let view = cx.new(|cx| {
            let mut view = PlaygroundView::with_options(
                PlaygroundOptions {
                    mode: PlaygroundMode::Edgeless,
                    ..Default::default()
                },
                cx,
            );
            view.set_document(build_edgeless_toolbar_test_doc(), cx);
            view
        });
        view.update(cx, |view, cx| {
            let cases = yjs::array_cases();
            let seed = yjs::seed(
                &project,
                r#"
                import { readFileSync } from 'node:fs';
                import * as Y from 'yjs';
                const { base, cases } = JSON.parse(readFileSync(0, 'utf8'));
                const doc = new Y.Doc();
                Y.applyUpdate(doc, Uint8Array.from(base));
                const blocks = doc.getMap('blocks');
                const elements = blocks.get('surf').get('prop:elements').get('value');
                elements.get('shape-a').set('padding', [6, 22]);
                const note = blocks.get('note-main');
                for (const [index, value] of cases.entries()) {
                  note.set('prop:edgeless.case' + index, value);
                }
                process.stdout.write(JSON.stringify(Array.from(Y.encodeStateAsUpdate(doc))));
                "#,
                &json!({ "base": view.page().unwrap().encode_update_v1().unwrap(), "cases": cases }),
            );
            view.page_mut().unwrap().apply_remote_update_v1(&seed).unwrap();
            view.refresh_document();
            view.edgeless_set_selection(["shape-a".into(), "note-main".into()], cx);
            sync_selection_from_snapshot(
                &mut view.edgeless.authoring,
                view.snapshot.as_deref().unwrap(),
            );
            let (shape, _) = view.edgeless_quick_connect_click("shape-a", QuickConnectDirection::East, cx).unwrap();
            view.edgeless_set_selection(["note-main".into()], cx);
            let note = view.edgeless_slice_selected_note(1, cx).unwrap();

            let mut checks = vec![json!([["blocks", "surf", "prop:elements", "value", shape, "padding"], [6, 22]])];
            checks.extend(cases.iter().enumerate().map(|(index, value)| {
                json!([["blocks", note, format!("prop:edgeless.case{index}")], value])
            }));
            let page = view.page().unwrap();
            let checks = json!(checks);
            yjs::assert_native_map_arrays(page.inner(), &checks);
            yjs::assert_map_arrays(&project, &page.encode_update_v1().unwrap(), &checks);
        });
    });
}

#[test]
#[ignore = "Requires Node.js and the repository's Yjs dependency"]
fn js_map_array_fields_survive_mindmap_paste() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut page = PageDocSession::new("mindmap", 1).unwrap();
    page.add_block(
        "page",
        BlockSpec::Page {
            title: "Page".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    let cases = yjs::array_cases();
    let children: serde_json::Map<_, _> = cases
        .iter()
        .enumerate()
        .map(|(index, value)| (index.to_string(), value.clone()))
        .collect();
    let element =
        json!({ "id": "mindmap", "index": "a0", "type": "mindmap", "children": children });
    let entries = remap_surface_element(
        element.as_object().unwrap(),
        "mindmap",
        "a0",
        &HashMap::new(),
    );
    page.paste_edgeless_batch(
        vec![("mindmap".into(), entries)],
        Some("surface".into()),
        Vec::new(),
        2,
    )
    .unwrap()
    .unwrap();
    let checks = Value::Array(
        cases
            .iter()
            .enumerate()
            .map(|(index, value)| {
                json!([
                    [
                        "blocks",
                        "surface",
                        "prop:elements",
                        "value",
                        "mindmap",
                        "children",
                        index.to_string()
                    ],
                    value
                ])
            })
            .collect(),
    );
    yjs::assert_native_map_arrays(page.inner(), &checks);
    yjs::assert_map_arrays(&project, &page.encode_update_v1().unwrap(), &checks);
}
