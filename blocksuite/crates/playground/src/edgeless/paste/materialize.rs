//! Pre-allocation of globally unique IDs and materialization of pasted BlockSuite block trees.

use std::collections::HashMap;

use blocksuite_playground_doc::session::PastedBlockNode;
use serde_json::{Map, Value};
use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

use super::{
    PASTE_OFFSET, block_json_to_session_value, offset_xywh_by, remap_database_cells,
    remap_group_children,
};

pub(in crate::edgeless) struct PreallocatedBlock<'a> {
    new_id: String,
    obj: &'a Map<String, Value>,
    children: Vec<PreallocatedBlock<'a>>,
}

pub(in crate::edgeless) fn preallocate_block_tree<'a>(
    obj: &'a Map<String, Value>,
    id_map: &mut HashMap<String, String>,
    alloc_id: &mut impl FnMut() -> String,
) -> PreallocatedBlock<'a> {
    let new_id = alloc_id();
    if let Some(old_id) = obj.get("id").and_then(Value::as_str)
        && !old_id.is_empty()
    {
        id_map.insert(old_id.to_string(), new_id.clone());
    }
    let mut children = Vec::new();
    if let Some(arr) = obj.get("children").and_then(Value::as_array) {
        for child in arr {
            if let Some(child_obj) = child.as_object() {
                children.push(preallocate_block_tree(child_obj, id_map, alloc_id));
            }
        }
    }
    PreallocatedBlock {
        new_id,
        obj,
        children,
    }
}

pub(super) fn materialize_pasted_block_tree(
    node: &PreallocatedBlock<'_>,
    is_top_note: bool,
    id_map: &HashMap<String, String>,
) -> PastedBlockNode {
    materialize_pasted_block_tree_with_offset(node, is_top_note, PASTE_OFFSET, PASTE_OFFSET, id_map)
}

pub(in crate::edgeless) fn set_block_entry(
    entries: &mut Vec<(String, SessionValue)>,
    key: &str,
    value: SessionValue,
) {
    entries.retain(|(k, _)| k != key);
    entries.push((key.to_string(), value));
}

pub(in crate::edgeless) fn materialize_pasted_block_tree_with_offset(
    node: &PreallocatedBlock<'_>,
    is_top_note: bool,
    dx: f64,
    dy: f64,
    id_map: &HashMap<String, String>,
) -> PastedBlockNode {
    materialize_pasted_block_tree_with_options(node, is_top_note, false, dx, dy, id_map)
}

pub(in crate::edgeless) fn materialize_pasted_block_tree_with_options(
    node: &PreallocatedBlock<'_>,
    is_top_note: bool,
    is_surface_card: bool,
    dx: f64,
    dy: f64,
    id_map: &HashMap<String, String>,
) -> PastedBlockNode {
    let obj = node.obj;
    let new_id = node.new_id.clone();
    let flavour = obj
        .get("flavour")
        .and_then(Value::as_str)
        .unwrap_or("affine:paragraph");
    let default_version = match flavour {
        "affine:database" => 3,
        _ => 1,
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(default_version);

    let mut entries = vec![
        (
            "sys:id".to_string(),
            SessionValue::Any(Any::String(new_id.clone())),
        ),
        (
            "sys:flavour".to_string(),
            SessionValue::Any(Any::String(flavour.to_string())),
        ),
        (
            "sys:version".to_string(),
            SessionValue::Any(Any::Integer(version)),
        ),
        ("sys:children".to_string(), SessionValue::Array(Vec::new())),
    ];

    if let Some(props) = obj.get("props").and_then(Value::as_object) {
        for (pk, pv) in props {
            let prop_key = if pk.starts_with("prop:") {
                pk.clone()
            } else {
                format!("prop:{pk}")
            };
            if is_top_note && prop_key == "prop:xywh" {
                let shifted = pv
                    .as_str()
                    .map(|s| offset_xywh_by(s, dx, dy))
                    .unwrap_or_else(|| "[0,0,448,120]".to_string());
                set_block_entry(
                    &mut entries,
                    &prop_key,
                    SessionValue::Any(Any::String(shifted)),
                );
            } else if !is_surface_card
                && matches!(prop_key.as_str(), "prop:text" | "prop:title")
                && pv.is_string()
            {
                let s = pv.as_str().unwrap_or("");
                set_block_entry(
                    &mut entries,
                    &prop_key,
                    SessionValue::Text(if s.is_empty() {
                        Vec::new()
                    } else {
                        vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text(s.to_string()),
                            format: None,
                        }]
                    }),
                );
            } else if flavour == "affine:database" && prop_key == "prop:cells" {
                set_block_entry(&mut entries, &prop_key, remap_database_cells(pv, id_map));
            } else if flavour == "affine:surface-ref"
                && prop_key == "prop:reference"
                && let Some(orig) = pv.as_str()
                && let Some(mapped) = id_map.get(orig)
            {
                set_block_entry(
                    &mut entries,
                    &prop_key,
                    SessionValue::Any(Any::String(mapped.clone())),
                );
            } else if matches!(
                flavour,
                "affine:embed-linked-doc" | "affine:embed-synced-doc"
            ) && prop_key == "prop:pageId"
                && let Some(orig) = pv.as_str()
                && let Some(mapped) = id_map.get(orig)
            {
                set_block_entry(
                    &mut entries,
                    &prop_key,
                    SessionValue::Any(Any::String(mapped.clone())),
                );
            } else if flavour == "affine:frame" && prop_key == "prop:childElementIds" {
                set_block_entry(&mut entries, &prop_key, remap_group_children(pv, id_map));
            } else {
                set_block_entry(
                    &mut entries,
                    &prop_key,
                    block_json_to_session_value(pv, id_map),
                );
            }
        }
    }

    let has_key =
        |entries: &[(String, SessionValue)], k: &str| entries.iter().any(|(ek, _)| ek == k);
    match flavour {
        "affine:note" => {
            if !has_key(&entries, "prop:displayMode") {
                entries.push((
                    "prop:displayMode".to_string(),
                    SessionValue::Any(Any::String("both".to_string())),
                ));
            }
            if !has_key(&entries, "prop:xywh") {
                entries.push((
                    "prop:xywh".to_string(),
                    SessionValue::Any(Any::String("[24,24,448,120]".to_string())),
                ));
            }
        }
        "affine:frame" => {
            if !has_key(&entries, "prop:title") {
                entries.push(("prop:title".to_string(), SessionValue::Text(Vec::new())));
            }
            if !has_key(&entries, "prop:xywh") {
                entries.push((
                    "prop:xywh".to_string(),
                    SessionValue::Any(Any::String("[24,24,480,320]".to_string())),
                ));
            }
            if !has_key(&entries, "prop:background") {
                entries.push((
                    "prop:background".to_string(),
                    SessionValue::Any(Any::String("--affine-palette-transparent".to_string())),
                ));
            }
            if !has_key(&entries, "prop:childElementIds") {
                entries.push((
                    "prop:childElementIds".to_string(),
                    SessionValue::Map(Vec::new()),
                ));
            }
        }
        "affine:edgeless-text" => {
            if !has_key(&entries, "prop:xywh") {
                entries.push((
                    "prop:xywh".to_string(),
                    SessionValue::Any(Any::String("[24,24,240,72]".to_string())),
                ));
            }
        }
        "affine:paragraph" => {
            if !has_key(&entries, "prop:type") {
                entries.push((
                    "prop:type".to_string(),
                    SessionValue::Any(Any::String("text".to_string())),
                ));
            }
            if !has_key(&entries, "prop:text") {
                entries.push(("prop:text".to_string(), SessionValue::Text(Vec::new())));
            }
        }
        "affine:list" => {
            if !has_key(&entries, "prop:type") {
                entries.push((
                    "prop:type".to_string(),
                    SessionValue::Any(Any::String("bulleted".to_string())),
                ));
            }
            if !has_key(&entries, "prop:checked") {
                entries.push(("prop:checked".to_string(), SessionValue::Any(Any::False)));
            }
            if !has_key(&entries, "prop:text") {
                entries.push(("prop:text".to_string(), SessionValue::Text(Vec::new())));
            }
        }
        "affine:code" => {
            if !has_key(&entries, "prop:text") {
                entries.push(("prop:text".to_string(), SessionValue::Text(Vec::new())));
            }
        }
        "affine:database" => {
            if !has_key(&entries, "prop:title") {
                entries.push(("prop:title".to_string(), SessionValue::Text(Vec::new())));
            }
            if !has_key(&entries, "prop:views") {
                entries.push(("prop:views".to_string(), SessionValue::Array(Vec::new())));
            }
            if !has_key(&entries, "prop:columns") {
                entries.push(("prop:columns".to_string(), SessionValue::Array(Vec::new())));
            }
            if !has_key(&entries, "prop:cells") {
                entries.push(("prop:cells".to_string(), SessionValue::Map(Vec::new())));
            }
        }
        "affine:transcription" => {
            if !has_key(&entries, "prop:transcription") {
                entries.push((
                    "prop:transcription".to_string(),
                    SessionValue::Map(Vec::new()),
                ));
            }
        }
        _ => {}
    }

    let children = node
        .children
        .iter()
        .map(|child| materialize_pasted_block_tree(child, false, id_map))
        .collect();

    PastedBlockNode {
        id: new_id,
        entries,
        children,
    }
}
