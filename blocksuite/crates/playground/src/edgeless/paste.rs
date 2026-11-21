//! Edgeless canvas clipboard paste for BlockSuite surface snapshots (including Web
//! double-encoded LZ-String `data-blocksuite-snapshot` HTML with `blocksuite/surface`,
//! `mindmap` trees, child `shape`s, `group`s, `connector`s, and `note` blocks) in one
//! atomic undo step and one room sync update.

use std::collections::HashMap;

use blocksuite_playground_doc::session::PastedBlockNode;
use serde_json::{Map, Value};
use ui::{Context, Window};
use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

use super::paste_convert::{
    PASTE_OFFSET, block_json_to_session_value, offset_xywh_by, remap_database_cells,
    remap_group_children, remap_surface_element,
};
use crate::PlaygroundView;

impl PlaygroundView {
    /// Paste BlockSuite surface elements (`mindmap`, `shape`, `group`, `connector`, `text`)
    /// or `note` block subtrees from the clipboard into the current Edgeless canvas in one
    /// atomic undo step, pre-allocating globally unique IDs across all surface elements and
    /// note blocks before remapping connectors/groups/mindmaps, continuing fractional indices
    /// after the current canvas maximum, and offsetting coordinates by `(+24, +24)`.
    pub(crate) fn paste_edgeless_clipboard_item(
        &mut self,
        item: &ui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut surface_elems = Vec::new();
        let mut note_blocks: Vec<Map<String, Value>> = Vec::new();
        let mut loose_blocks: Vec<Map<String, Value>> = Vec::new();
        if let Some(payload) = extract_edgeless_payload_from_item(item) {
            if !collect_edgeless_items(
                &payload,
                &mut surface_elems,
                &mut note_blocks,
                &mut loose_blocks,
            ) {
                return false;
            }
        } else if item.metadata().is_none()
            && let Some(raw) = item.text()
            && let Some(spec) = super::paste_url::canvas_url_card(
                &raw,
                self.block_link_origin.as_deref(),
                self.state.workspace.room(),
            )
        {
            return self.paste_canvas_url(spec, window, cx);
        } else if let Some(fallback) = extract_edgeless_fallback_blocks(item) {
            loose_blocks = fallback;
        } else {
            return false;
        }
        if !loose_blocks.is_empty() {
            if !loose_blocks
                .iter()
                .all(|block| validate_note_block_tree(block, false, 0))
            {
                return false;
            }
            let (_, canvas_size) = self.canvas_rect(window);
            let vp_size = ui::size(
                canvas_size.width.max(ui::px(1.0)),
                canvas_size.height.max(ui::px(1.0)),
            );
            let (cx_w, cy_w) = self.edgeless.camera.viewport_center_world(vp_size);
            let note_w = 448.0_f64;
            let note_h = 120.0_f64;
            let nx = f64::from(cx_w) - note_w * 0.5 - PASTE_OFFSET;
            let ny = f64::from(cy_w) - note_h * 0.5 - PASTE_OFFSET;
            note_blocks.push(wrap_blocks_in_note(
                loose_blocks,
                format!("[{nx:.1},{ny:.1},{note_w:.0},{note_h:.0}]"),
            ));
        }
        if surface_elems.is_empty() && note_blocks.is_empty() {
            return false;
        }
        if !surface_elems.iter().all(validate_surface_element) {
            return false;
        }
        if !note_blocks
            .iter()
            .all(|note| validate_note_block_tree(note, true, 0))
        {
            return false;
        }

        let now_ms = self.now_ms(cx) as u64;
        let Some(page_id) = self.page_id.clone() else {
            return false;
        };
        let mut prev_index = self.snapshot.as_deref().and_then(super::max_spatial_index);

        // Pass 1: allocate globally unique IDs for ALL surface elements AND ALL note subtrees
        // into the same `id_map` so Connectors/Groups pointing to pasted Notes remap cleanly.
        let mut id_map: HashMap<String, String> = HashMap::new();
        let mut assigned_elem_ids: Vec<String> = Vec::with_capacity(surface_elems.len());
        for elem in &surface_elems {
            let new_id = self.fresh_block_id();
            if let Some(old_id) = elem.get("id").and_then(Value::as_str)
                && !old_id.is_empty()
            {
                id_map.insert(old_id.to_string(), new_id.clone());
            }
            assigned_elem_ids.push(new_id);
        }
        let mut preallocated_notes: Vec<PreallocatedBlock> = Vec::with_capacity(note_blocks.len());
        for note in &note_blocks {
            preallocated_notes.push(preallocate_block_tree(note, &mut id_map, &mut || {
                self.fresh_block_id()
            }));
        }
        let prepared_notes: Vec<PastedBlockNode> = preallocated_notes
            .iter()
            .map(|n| materialize_pasted_block_tree(n, true, &id_map))
            .collect();

        let mut remapped_elems: Vec<(String, Vec<(String, SessionValue)>)> =
            Vec::with_capacity(surface_elems.len());
        for (elem, new_id) in surface_elems.iter().zip(assigned_elem_ids) {
            let Ok(next_idx) = super::next_index_after(prev_index.as_deref()) else {
                return false;
            };
            prev_index = Some(next_idx.clone());
            let entries = remap_surface_element(elem, &new_id, &next_idx, &id_map);
            remapped_elems.push((new_id, entries));
        }

        let new_surface_id = (!remapped_elems.is_empty() || !prepared_notes.is_empty())
            .then(|| self.fresh_block_id());
        let Some(page) = self.state.workspace.page_mut(&page_id) else {
            return false;
        };
        let Ok(commit) =
            page.paste_edgeless_batch(remapped_elems, new_surface_id, prepared_notes, now_ms)
        else {
            return false;
        };
        if let Some(commit) = commit {
            if let Some((slice, _, blobs, skipped)) = crate::clipboard::read_slice_with_blobs_within(
                item,
                crate::clipboard::MAX_CLIPBOARD_BLOB_BYTES,
                crate::clipboard::MAX_CLIPBOARD_TOTAL_BLOB_BYTES,
            ) {
                self.apply_clipboard_slice_blobs(&slice, blobs, skipped, cx);
            }
            self.send_page_update(&page_id, commit.update);
        }
        self.refresh_document();
        cx.notify();
        true
    }
}

fn extract_edgeless_payload_from_item(item: &ui::ClipboardItem) -> Option<Value> {
    if let Some(meta_str) = item.metadata()
        && let Ok(meta) = serde_json::from_str::<Value>(meta_str)
    {
        for mime in [
            crate::clipboard::SNAPSHOT_MIME,
            "blocksuite/surface",
            "BLOCKSUITE/SNAPSHOT",
        ] {
            if let Some(v) = meta.get(mime)
                && let Some(parsed) = parse_json_or_lz_value(v)
            {
                return Some(parsed);
            }
        }
        if let Some(html) = meta.get("text/html").and_then(Value::as_str)
            && let Some(parsed) = extract_from_html_snapshot(html)
        {
            return Some(parsed);
        }
    }
    let raw = item.text()?;
    extract_from_html_snapshot(&raw).or_else(|| {
        let trimmed = raw.trim();
        let parsed = (trimmed.starts_with('{') || trimmed.starts_with('['))
            .then(|| serde_json::from_str::<Value>(trimmed).ok())
            .flatten()?;
        is_explicit_blocksuite_envelope(&parsed).then_some(parsed)
    })
}

fn is_explicit_blocksuite_envelope(val: &Value) -> bool {
    match val {
        Value::Object(obj) => {
            obj.contains_key("blocksuite/surface")
                || obj.contains_key("BLOCKSUITE/SNAPSHOT")
                || obj.contains_key("surfaceElements")
                || obj.contains_key("blocks")
                || matches!(
                    obj.get("flavour").and_then(Value::as_str),
                    Some(
                        "affine:surface" | "affine:note" | "affine:frame" | "affine:edgeless-text"
                    )
                )
        }
        Value::Array(items) => {
            !items.is_empty() && items.iter().all(is_explicit_blocksuite_envelope)
        }
        _ => false,
    }
}

fn is_allowed_note_child_flavour(flavour: &str) -> bool {
    matches!(
        flavour,
        "affine:paragraph"
            | "affine:list"
            | "affine:code"
            | "affine:divider"
            | "affine:image"
            | "affine:bookmark"
            | "affine:latex"
            | "affine:callout"
            | "affine:table"
            | "affine:attachment"
            | "affine:database"
            | "affine:surface-ref"
            | "affine:embed-linked-doc"
            | "affine:embed-synced-doc"
            | "affine:embed-youtube"
            | "affine:embed-figma"
            | "affine:embed-github"
            | "affine:embed-loom"
            | "affine:embed-iframe"
            | "affine:embed-html"
            | "affine:embed-web"
    )
}

fn validate_note_block_tree(obj: &Map<String, Value>, is_top_spatial: bool, depth: usize) -> bool {
    validate_block_tree(obj, is_top_spatial, None, depth)
}

fn validate_block_tree(
    obj: &Map<String, Value>,
    is_top_spatial: bool,
    parent_flavour: Option<&str>,
    depth: usize,
) -> bool {
    if depth > 128 {
        return false;
    }
    let Some(flavour) = obj.get("flavour").and_then(Value::as_str) else {
        return false;
    };
    if is_top_spatial {
        if !matches!(
            flavour,
            "affine:note" | "affine:frame" | "affine:edgeless-text"
        ) {
            return false;
        }
        if let Some(xywh) = obj
            .get("props")
            .and_then(Value::as_object)
            .and_then(|p| p.get("xywh").or_else(|| p.get("prop:xywh")))
            && !xywh.is_null()
            && !xywh
                .as_str()
                .is_some_and(|s| super::parse_xywh(s).is_some())
        {
            return false;
        }
    } else {
        if !blocksuite_playground_doc::schema::is_valid_pasted_child_flavour(
            parent_flavour,
            flavour,
        ) {
            return false;
        }
        if parent_flavour != Some("affine:attachment") && !is_allowed_note_child_flavour(flavour) {
            return false;
        }
    }
    if let Some(props) = obj.get("props")
        && !props.is_object()
        && !props.is_null()
    {
        return false;
    }
    if let Some(children_val) = obj.get("children") {
        let Some(arr) = children_val.as_array() else {
            return false;
        };
        let leaf_disallows_children = flavour == "affine:frame"
            || (!is_top_spatial
                && flavour != "affine:attachment"
                && blocksuite_playground_doc::schema::is_leaf_flavour(flavour));
        if leaf_disallows_children && !arr.is_empty() {
            return false;
        }
        for child in arr {
            let Some(child_obj) = child.as_object() else {
                return false;
            };
            if !validate_block_tree(child_obj, false, Some(flavour), depth + 1) {
                return false;
            }
        }
    }
    true
}

fn validate_surface_element(elem: &Map<String, Value>) -> bool {
    let Some(ty) = elem.get("type").and_then(Value::as_str) else {
        return false;
    };
    let valid_xywh = |v: &Value| v.as_str().is_some_and(|s| super::parse_xywh(s).is_some());
    match ty {
        "shape" | "frame" | "text" | "highlighter" => elem.get("xywh").is_some_and(valid_xywh),
        "connector" => {
            elem.get("xywh").is_none_or(valid_xywh)
                && elem.get("source").is_none_or(Value::is_object)
                && elem.get("target").is_none_or(Value::is_object)
        }
        "brush" => elem.get("xywh").is_none_or(valid_xywh),
        "group" | "mindmap" => {
            elem.get("xywh").is_none_or(valid_xywh)
                && elem.get("children").is_none_or(Value::is_object)
        }
        _ => false,
    }
}

fn extract_from_html_snapshot(raw: &str) -> Option<Value> {
    let idx = raw.find("data-blocksuite-snapshot=")?;
    let rest = &raw[idx + "data-blocksuite-snapshot=".len()..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(quote)?;
    let attr = &inner[..end];
    if let Some(decoded) = crate::clipboard::decode_html_snapshot(attr)
        && let Ok(v) = serde_json::from_str::<Value>(&decoded)
    {
        return Some(v);
    }
    let unescaped = crate::clipboard::sanitize::decode_html_entities_attr(attr);
    serde_json::from_str::<Value>(&unescaped).ok()
}

fn parse_json_or_lz_value(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => serde_json::from_str::<Value>(s).ok().or_else(|| {
            crate::clipboard::decode_html_snapshot(s)
                .and_then(|d| serde_json::from_str::<Value>(&d).ok())
        }),
        Value::Object(_) | Value::Array(_) => Some(v.clone()),
        _ => None,
    }
}

fn extract_edgeless_fallback_blocks(item: &ui::ClipboardItem) -> Option<Vec<Map<String, Value>>> {
    if item.metadata().is_none()
        && let Some(raw) = item.text()
    {
        let trimmed = raw.trim();
        if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && serde_json::from_str::<Value>(trimmed).is_ok()
        {
            return None;
        }
    }
    let (mut slice, rich) = crate::clipboard::read_slice(item)?;
    if !rich
        && let Some(raw) = item.text()
        && let Some((md_slice, _)) = crate::editor_session::plain_text_paste_slice(&raw)
    {
        slice = md_slice;
    }
    let blocks: Vec<Map<String, Value>> = slice
        .content
        .iter()
        .filter_map(|b| serde_json::to_value(b).ok()?.as_object().cloned())
        .collect();
    (!blocks.is_empty()).then_some(blocks)
}

fn wrap_blocks_in_note(children: Vec<Map<String, Value>>, xywh: String) -> Map<String, Value> {
    let mut props = Map::new();
    props.insert("xywh".to_string(), Value::String(xywh));
    props.insert("displayMode".to_string(), Value::String("both".to_string()));
    let mut note = Map::new();
    note.insert(
        "flavour".to_string(),
        Value::String("affine:note".to_string()),
    );
    note.insert("props".to_string(), Value::Object(props));
    note.insert(
        "children".to_string(),
        Value::Array(children.into_iter().map(Value::Object).collect()),
    );
    note
}

fn collect_edgeless_items(
    root: &Value,
    surface_out: &mut Vec<Map<String, Value>>,
    notes_out: &mut Vec<Map<String, Value>>,
    loose_out: &mut Vec<Map<String, Value>>,
) -> bool {
    match root {
        Value::Array(items) => {
            for item in items {
                if !collect_edgeless_items(item, surface_out, notes_out, loose_out) {
                    return false;
                }
            }
            true
        }
        Value::Object(obj) => {
            let mut unwrapped_wrapper = false;
            for key in ["BLOCKSUITE/SNAPSHOT", "snapshot"] {
                if let Some(inner) = obj.get(key)
                    && let Some(parsed) = parse_json_or_lz_value(inner)
                {
                    unwrapped_wrapper = true;
                    if !collect_edgeless_items(&parsed, surface_out, notes_out, loose_out) {
                        return false;
                    }
                }
            }
            if let Some(inner) = obj.get("blocksuite/surface")
                && let Some(parsed) = parse_json_or_lz_value(inner)
                && !collect_edgeless_items(&parsed, surface_out, notes_out, loose_out)
            {
                return false;
            }
            let has_sibling_lists = [
                "blocks",
                "content",
                "children",
                "surfaceElements",
                "elements",
            ]
            .iter()
            .any(|k| obj.contains_key(*k));
            if unwrapped_wrapper && !has_sibling_lists {
                return true;
            }
            if obj.contains_key("blocksuite/surface") && !has_sibling_lists {
                return true;
            }

            if obj.get("flavour").is_none()
                && !has_sibling_lists
                && obj
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t != "slice")
            {
                surface_out.push(obj.clone());
                return true;
            }

            if let Some(flavour) = obj.get("flavour").and_then(Value::as_str) {
                if flavour == "affine:surface" {
                    if let Some(el_val) = obj
                        .get("props")
                        .and_then(|p| p.get("elements"))
                        .and_then(|e| e.get("value").or(Some(e)))
                    {
                        return push_surface_elements_collection(el_val, surface_out);
                    }
                    return true;
                }
                if matches!(
                    flavour,
                    "affine:note" | "affine:frame" | "affine:edgeless-text"
                ) {
                    notes_out.push(obj.clone());
                    return true;
                }
                if is_allowed_note_child_flavour(flavour) {
                    loose_out.push(obj.clone());
                    return true;
                }
                return false;
            }

            if let Some(elems) = obj.get("surfaceElements").or_else(|| obj.get("elements"))
                && !push_surface_elements_collection(elems, surface_out)
            {
                return false;
            }
            for list_key in ["blocks", "content", "children"] {
                if let Some(arr) = obj.get(list_key).and_then(Value::as_array) {
                    for item in arr {
                        if !collect_edgeless_items(item, surface_out, notes_out, loose_out) {
                            return false;
                        }
                    }
                }
            }
            true
        }
        _ => true,
    }
}

fn push_surface_elements_collection(val: &Value, out: &mut Vec<Map<String, Value>>) -> bool {
    if let Some(arr) = val.as_array() {
        for item in arr {
            let Some(m) = item.as_object() else {
                return false;
            };
            out.push(m.clone());
        }
        true
    } else if let Some(map) = val.as_object() {
        if let Some(inner) = map.get("value")
            && (inner.is_object() || inner.is_array())
        {
            return push_surface_elements_collection(inner, out);
        }
        for (k, v) in map {
            let Some(mut m) = v.as_object().cloned() else {
                return false;
            };
            m.entry("id".to_string())
                .or_insert_with(|| Value::String(k.clone()));
            out.push(m);
        }
        true
    } else {
        false
    }
}

pub(super) struct PreallocatedBlock<'a> {
    new_id: String,
    obj: &'a Map<String, Value>,
    children: Vec<PreallocatedBlock<'a>>,
}

pub(super) fn preallocate_block_tree<'a>(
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

fn materialize_pasted_block_tree(
    node: &PreallocatedBlock<'_>,
    is_top_note: bool,
    id_map: &HashMap<String, String>,
) -> PastedBlockNode {
    materialize_pasted_block_tree_with_offset(node, is_top_note, PASTE_OFFSET, PASTE_OFFSET, id_map)
}

pub(super) fn materialize_pasted_block_tree_with_offset(
    node: &PreallocatedBlock<'_>,
    is_top_note: bool,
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
                entries.push((prop_key, SessionValue::Any(Any::String(shifted))));
            } else if matches!(prop_key.as_str(), "prop:text" | "prop:title") && pv.is_string() {
                let s = pv.as_str().unwrap_or("");
                entries.push((
                    prop_key,
                    SessionValue::Text(if s.is_empty() {
                        Vec::new()
                    } else {
                        vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text(s.to_string()),
                            format: None,
                        }]
                    }),
                ));
            } else if flavour == "affine:database" && prop_key == "prop:cells" {
                entries.push((prop_key, remap_database_cells(pv, id_map)));
            } else if flavour == "affine:surface-ref"
                && prop_key == "prop:reference"
                && let Some(orig) = pv.as_str()
                && let Some(mapped) = id_map.get(orig)
            {
                entries.push((prop_key, SessionValue::Any(Any::String(mapped.clone()))));
            } else if matches!(
                flavour,
                "affine:embed-linked-doc" | "affine:embed-synced-doc"
            ) && prop_key == "prop:pageId"
                && let Some(orig) = pv.as_str()
                && let Some(mapped) = id_map.get(orig)
            {
                entries.push((prop_key, SessionValue::Any(Any::String(mapped.clone()))));
            } else if flavour == "affine:frame" && prop_key == "prop:childElementIds" {
                entries.push((prop_key, remap_group_children(pv, id_map)));
            } else {
                entries.push((prop_key, block_json_to_session_value(pv, id_map)));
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

#[cfg(test)]
mod tests {
    use super::extract_from_html_snapshot;
    use blocksuite_playground_doc::read::BlockNode;

    #[test]
    fn html_snapshot_attribute_preserves_legacy_entity_like_url_parameters() {
        for html in [
            r#"<div data-blocksuite-snapshot='{"url":"https://example.com/?a=1&copy=2&notin=3"}'></div>"#,
            r#"<div data-blocksuite-snapshot="{&quot;url&quot;:&quot;https://example.com/?a=1&amp;copy=2&notin=3&quot;}"></div>"#,
        ] {
            let snapshot = extract_from_html_snapshot(html).expect("HTML snapshot");
            assert_eq!(snapshot["url"], "https://example.com/?a=1&copy=2&notin=3");
        }
    }

    #[test]
    fn edgeless_paste_shows_toast_on_partial_and_total_blob_budget_skips() {
        const MIB: usize = 1024 * 1024;
        let opts = crate::PlaygroundOptions {
            mode: crate::PlaygroundMode::Edgeless,
            ..Default::default()
        };
        let make_att =
            |block_id: &str, source_id: &str, size: usize| crate::clipboard::SliceBlock {
                kind: "block".into(),
                id: block_id.into(),
                flavour: "affine:attachment".into(),
                version: Some(1),
                props: serde_json::from_value(serde_json::json!({
                    "sourceId": source_id,
                    "type": "application/octet-stream",
                    "name": "big.bin",
                    "size": size,
                }))
                .unwrap(),
                children: Vec::new(),
            };

        // Case 1: body text + two valid 18 MiB attachments -> first stored, second skipped, toast shows 1 file.
        let id1 = crate::overlays::sha256_base64url(&vec![b'A'; 18 * MIB]);
        let id2 = crate::overlays::sha256_base64url(&vec![b'B'; 18 * MIB]);
        let mut partial_slice =
            crate::clipboard::Slice::from_html("<p>Edgeless partial body</p>").unwrap();
        partial_slice
            .content
            .push(make_att("att-1", &id1, 18 * MIB));
        partial_slice
            .content
            .push(make_att("att-2", &id2, 18 * MIB));
        let partial_item = ui::ClipboardItem::new_string_with_json_metadata(
            "plain fallback".into(),
            serde_json::json!({
                "blocksuite/x-c+w": serde_json::json!({
                    "snapshot": partial_slice,
                    "blobs": {
                        (id1.clone()): {"name": "a.bin", "type": "application/octet-stream", "content": "QUFB".repeat(6 * MIB)},
                        (id2.clone()): {"name": "b.bin", "type": "application/octet-stream", "content": "QkJC".repeat(6 * MIB)},
                    }
                }).to_string()
            }),
        );
        let session = crate::tests::open(1000, 700, opts.clone());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    assert!(view.paste_edgeless_clipboard_item(&partial_item, window, cx));
                    let snap = view.page_snapshot().unwrap();
                    assert!(snap.root.iter().flat_map(BlockNode::walk).any(|b| {
                        crate::editor_session::text_content(b)
                            .is_some_and(|t| t.contains("Edgeless partial body"))
                    }));
                    assert!(view.state.blobs.contains_key(&id1));
                    assert!(!view.state.blobs.contains_key(&id2));
                    assert_eq!(
                        view.overlays.context_toast_message(),
                        Some("Pasted. Skipped 1 file due to clipboard size limits.")
                    );
                })
                .unwrap();
        });

        // Case 2: body text + two oversized 33 MiB attachments -> blobs map empty, text preserved, toast shows 2 files.
        let mut all_over_slice =
            crate::clipboard::Slice::from_html("<p>Edgeless overflow body</p>").unwrap();
        all_over_slice
            .content
            .push(make_att("over-1", "big-1", 33 * MIB));
        all_over_slice
            .content
            .push(make_att("over-2", "big-2", 33 * MIB));
        let all_over_item = ui::ClipboardItem::new_string_with_json_metadata(
            "plain fallback".into(),
            serde_json::json!({
                "blocksuite/x-c+w": serde_json::json!({
                    "snapshot": all_over_slice,
                    "blobs": {
                        "big-1": {"name": "o1.bin", "type": "application/octet-stream", "content": "QUFB".repeat(11 * MIB)},
                        "big-2": {"name": "o2.bin", "type": "application/octet-stream", "content": "QkJC".repeat(11 * MIB)},
                    }
                }).to_string()
            }),
        );
        let session2 = crate::tests::open(1000, 700, opts);
        session2.frame();
        session2.app.update(|cx| {
            session2
                .window
                .update(cx, |view, window, cx| {
                    assert!(view.paste_edgeless_clipboard_item(&all_over_item, window, cx));
                    let snap = view.page_snapshot().unwrap();
                    assert!(snap.root.iter().flat_map(BlockNode::walk).any(|b| {
                        crate::editor_session::text_content(b)
                            .is_some_and(|t| t.contains("Edgeless overflow body"))
                    }));
                    assert!(!view.state.blobs.contains_key("big-1"));
                    assert!(!view.state.blobs.contains_key("big-2"));
                    assert_eq!(
                        view.overlays.context_toast_message(),
                        Some("Pasted. Skipped 2 files due to clipboard size limits.")
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn edgeless_paste_preserves_audio_transcription_and_rejects_invalid_hierarchy() {
        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, TranscriptionQuality, TranscriptionSourceAudio,
        };

        let make_audio_attachment = || {
            serde_json::json!({
                "type": "block",
                "id": "att-1",
                "flavour": "affine:attachment",
                "version": 1,
                "props": {
                    "name": "Meeting.opus",
                    "size": 4096,
                    "type": "audio/opus",
                    "sourceId": "blob-audio-1",
                    "caption": "Recording",
                    "embed": true
                },
                "children": [{
                    "type": "block",
                    "id": "tr-1",
                    "flavour": "affine:transcription",
                    "version": 1,
                    "props": {
                        "jobId": "job-42",
                        "createdBy": "user-1",
                        "transcription": {
                            "sourceAudio": {
                                "channels": 2,
                                "durationMs": 12000,
                                "mimeType": "audio/opus",
                                "sampleRate": 48000
                            },
                            "quality": {
                                "degraded": false,
                                "overflowCount": 0
                            }
                        }
                    },
                    "children": [{
                        "type": "block",
                        "id": "co-1",
                        "flavour": "affine:callout",
                        "version": 1,
                        "props": {
                            "icon": { "type": "emoji", "unicode": "💬" },
                            "backgroundColorName": "grey"
                        },
                        "children": [
                            {
                                "type": "block",
                                "id": "h6-1",
                                "flavour": "affine:paragraph",
                                "version": 1,
                                "props": { "type": "h6", "text": "Transcript", "collapsed": true },
                                "children": []
                            },
                            {
                                "type": "block",
                                "id": "seg-1",
                                "flavour": "affine:paragraph",
                                "version": 1,
                                "props": { "type": "text", "text": "00:00:01 Speaker 1: hi" },
                                "children": []
                            }
                        ]
                    }]
                }]
            })
        };

        let opts = crate::PlaygroundOptions {
            mode: crate::PlaygroundMode::Edgeless,
            ..Default::default()
        };

        // 1. Valid paste paths: inside a pasted Edgeless Note, and as a loose audio attachment.
        let note_payload = serde_json::json!({
            "blocks": [{
                "type": "block",
                "id": "note-1",
                "flavour": "affine:note",
                "version": 1,
                "props": { "xywh": "[100,100,448,160]", "displayMode": "both" },
                "children": [make_audio_attachment()]
            }]
        });
        let loose_payload = serde_json::json!({
            "blocks": [make_audio_attachment()]
        });
        for (label, payload) in [
            ("edgeless note with audio transcription", note_payload),
            ("loose audio attachment with transcription", loose_payload),
        ] {
            let item = ui::ClipboardItem::new_string_with_json_metadata(
                "Recording".into(),
                serde_json::json!({ "BLOCKSUITE/SNAPSHOT": payload }),
            );
            let session = crate::tests::open(1000, 700, opts.clone());
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        assert!(
                            view.paste_edgeless_clipboard_item(&item, window, cx),
                            "{label} must paste"
                        );
                        let snap = view.page_snapshot().unwrap();
                        let tr = snap
                            .root
                            .iter()
                            .flat_map(BlockNode::walk)
                            .find(|b| matches!(b.content, BlockContent::Transcription(_)))
                            .expect("pasted transcription block must exist");
                        assert!(
                            !matches!(tr.content, BlockContent::Unknown(_)),
                            "{label} must not degrade to Unknown"
                        );
                        if let BlockContent::Transcription(data) = &tr.content {
                            assert_eq!(data.job_id.as_deref(), Some("job-42"), "{label}");
                            assert_eq!(data.created_by.as_deref(), Some("user-1"), "{label}");
                            assert_eq!(
                                data.source_audio,
                                Some(TranscriptionSourceAudio {
                                    channels: Some(2),
                                    duration_ms: Some(12_000),
                                    mime_type: Some("audio/opus".into()),
                                    sample_rate: Some(48_000),
                                }),
                                "{label}"
                            );
                            assert_eq!(
                                data.quality,
                                Some(TranscriptionQuality {
                                    degraded: Some(false),
                                    overflow_count: Some(0),
                                }),
                                "{label}"
                            );
                        }
                        assert_eq!(tr.children.len(), 1, "{label}");
                        assert_eq!(tr.children[0].flavour, "affine:callout", "{label}");
                        assert_eq!(tr.children[0].children.len(), 2, "{label}");
                    })
                    .unwrap();
            });
        }

        // 2. Reject invalid hierarchies without changing the document.
        let invalid_cases = [
            (
                "bare transcription directly under note",
                serde_json::json!({
                    "blocks": [{
                        "type": "block",
                        "id": "n1",
                        "flavour": "affine:note",
                        "props": { "xywh": "[0,0,448,120]" },
                        "children": [{
                            "type": "block",
                            "id": "tr-bare",
                            "flavour": "affine:transcription",
                            "props": {},
                            "children": []
                        }]
                    }]
                }),
            ),
            (
                "paragraph child directly under transcription",
                serde_json::json!({
                    "blocks": [{
                        "type": "block",
                        "id": "n2",
                        "flavour": "affine:note",
                        "props": { "xywh": "[0,0,448,120]" },
                        "children": [{
                            "type": "block",
                            "id": "a2",
                            "flavour": "affine:attachment",
                            "props": { "name": "a.opus", "type": "audio/opus", "embed": true },
                            "children": [{
                                "type": "block",
                                "id": "tr2",
                                "flavour": "affine:transcription",
                                "props": {},
                                "children": [{
                                    "type": "block",
                                    "id": "p2",
                                    "flavour": "affine:paragraph",
                                    "props": { "type": "text", "text": "illegal" },
                                    "children": []
                                }]
                            }]
                        }]
                    }]
                }),
            ),
            (
                "paragraph child directly under attachment",
                serde_json::json!({
                    "blocks": [{
                        "type": "block",
                        "id": "n3",
                        "flavour": "affine:note",
                        "props": { "xywh": "[0,0,448,120]" },
                        "children": [{
                            "type": "block",
                            "id": "a3",
                            "flavour": "affine:attachment",
                            "props": { "name": "a.opus", "type": "audio/opus", "embed": true },
                            "children": [{
                                "type": "block",
                                "id": "p3",
                                "flavour": "affine:paragraph",
                                "props": { "type": "text", "text": "illegal" },
                                "children": []
                            }]
                        }]
                    }]
                }),
            ),
        ];
        for (label, payload) in invalid_cases {
            let item = ui::ClipboardItem::new_string_with_json_metadata(
                String::new(),
                serde_json::json!({ "BLOCKSUITE/SNAPSHOT": payload }),
            );
            let session = crate::tests::open(1000, 700, opts.clone());
            session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, window, cx| {
                        assert!(
                            !view.paste_edgeless_clipboard_item(&item, window, cx),
                            "{label} must be rejected"
                        );
                    })
                    .unwrap();
            });
        }
    }
}
