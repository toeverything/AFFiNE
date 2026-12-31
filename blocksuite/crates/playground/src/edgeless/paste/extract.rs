//! Clipboard payload extraction, HTML snapshot decoding, schema validation, and item collection
//! for Edgeless paste.

use std::collections::BTreeSet;

use blocksuite_playground_doc::session::PasteParent;
use serde_json::{Map, Value};

use super::{SurfaceCardRegistry, parse_xywh};

pub(super) fn extract_edgeless_payload_from_item(item: &ui::ClipboardItem) -> Option<Value> {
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

pub(super) fn validate_registered_surface_card_block(
    obj: &Map<String, Value>,
    surface_cards: &SurfaceCardRegistry,
) -> bool {
    let Some(flavour) = obj.get("flavour").and_then(Value::as_str) else {
        return false;
    };
    if !surface_cards.contains(flavour) {
        return false;
    }
    if let Some(children_val) = obj.get("children") {
        let Some(arr) = children_val.as_array() else {
            return false;
        };
        if !arr.is_empty() {
            return false;
        }
    }
    let Some(props) = obj.get("props").and_then(Value::as_object) else {
        return false;
    };
    let mut normalized_keys = BTreeSet::new();
    for key in props.keys() {
        if key.starts_with("sys:") {
            return false;
        }
        let norm = key.strip_prefix("prop:").unwrap_or(key.as_str());
        if !normalized_keys.insert(norm) {
            return false;
        }
    }
    let Some(rect) = props
        .get("xywh")
        .or_else(|| props.get("prop:xywh"))
        .and_then(Value::as_str)
        .and_then(parse_xywh)
    else {
        return false;
    };
    if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 0.0 || rect.h <= 0.0 {
        return false;
    }
    if let Some(scale) = props.get("scale").or_else(|| props.get("prop:scale"))
        && !scale.is_null()
        && !scale.as_f64().is_some_and(|s| s.is_finite() && s > 0.0)
    {
        return false;
    }
    true
}

pub(super) fn validate_note_block_tree(
    obj: &Map<String, Value>,
    is_top_spatial: bool,
    depth: usize,
) -> bool {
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
            && !xywh.as_str().is_some_and(|s| parse_xywh(s).is_some())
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

pub(super) fn validate_surface_element(elem: &Map<String, Value>) -> bool {
    let Some(ty) = elem.get("type").and_then(Value::as_str) else {
        return false;
    };
    let valid_xywh = |v: &Value| v.as_str().is_some_and(|s| parse_xywh(s).is_some());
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

pub(super) fn extract_from_html_snapshot(raw: &str) -> Option<Value> {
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

pub(super) fn extract_edgeless_fallback_blocks(
    item: &ui::ClipboardItem,
) -> Option<Vec<Map<String, Value>>> {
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

pub(super) fn wrap_blocks_in_note(
    children: Vec<Map<String, Value>>,
    xywh: String,
) -> Map<String, Value> {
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

pub(super) fn collect_edgeless_items(
    root: &Value,
    surface_cards: &SurfaceCardRegistry,
    surface_out: &mut Vec<Map<String, Value>>,
    notes_out: &mut Vec<(Map<String, Value>, PasteParent)>,
    loose_out: &mut Vec<Map<String, Value>>,
) -> bool {
    collect_edgeless_items_inner(
        root,
        surface_cards,
        None,
        None,
        surface_out,
        notes_out,
        loose_out,
    )
}

fn collect_edgeless_items_inner(
    root: &Value,
    surface_cards: &SurfaceCardRegistry,
    declared_surface_ids: Option<&BTreeSet<String>>,
    mut matched_surface_ids: Option<&mut BTreeSet<String>>,
    surface_out: &mut Vec<Map<String, Value>>,
    notes_out: &mut Vec<(Map<String, Value>, PasteParent)>,
    loose_out: &mut Vec<Map<String, Value>>,
) -> bool {
    match root {
        Value::Array(items) => {
            for item in items {
                if !collect_edgeless_items_inner(
                    item,
                    surface_cards,
                    declared_surface_ids,
                    matched_surface_ids.as_deref_mut(),
                    surface_out,
                    notes_out,
                    loose_out,
                ) {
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
                    if !collect_edgeless_items_inner(
                        &parsed,
                        surface_cards,
                        None,
                        None,
                        surface_out,
                        notes_out,
                        loose_out,
                    ) {
                        return false;
                    }
                }
            }
            if let Some(inner) = obj.get("blocksuite/surface")
                && let Some(parsed) = parse_json_or_lz_value(inner)
                && !collect_edgeless_items_inner(
                    &parsed,
                    surface_cards,
                    None,
                    None,
                    surface_out,
                    notes_out,
                    loose_out,
                )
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
                if let Some(declared) = declared_surface_ids
                    && let Some(id) = obj.get("id").and_then(Value::as_str)
                    && declared.contains(id)
                {
                    if !validate_registered_surface_card_block(obj, surface_cards) {
                        return false;
                    }
                    if let Some(matched) = matched_surface_ids
                        && !matched.insert(id.to_string())
                    {
                        return false;
                    }
                    notes_out.push((obj.clone(), PasteParent::Surface));
                    return true;
                }
                if matches!(
                    flavour,
                    "affine:note" | "affine:frame" | "affine:edgeless-text"
                ) {
                    notes_out.push((obj.clone(), PasteParent::AutoBySchema));
                    return true;
                }
                if is_allowed_note_child_flavour(flavour) {
                    loose_out.push(obj.clone());
                    return true;
                }
                return false;
            }

            let envelope_surface_ids = if let Some(raw_ids) = obj.get("surfaceBlockIds") {
                let Some(arr) = raw_ids.as_array() else {
                    return false;
                };
                let mut set = BTreeSet::new();
                for v in arr {
                    let Some(s) = v.as_str().filter(|s| !s.is_empty()) else {
                        return false;
                    };
                    if !set.insert(s.to_string()) {
                        return false;
                    }
                }
                Some(set)
            } else {
                None
            };

            if let Some(elems) = obj.get("surfaceElements").or_else(|| obj.get("elements"))
                && !push_surface_elements_collection(elems, surface_out)
            {
                return false;
            }
            let mut matched = BTreeSet::new();
            for list_key in ["blocks", "content", "children"] {
                if let Some(arr) = obj.get(list_key).and_then(Value::as_array) {
                    let mut seen_ids = BTreeSet::new();
                    let list_declared = if list_key == "blocks" {
                        envelope_surface_ids.as_ref()
                    } else {
                        None
                    };
                    for item in arr {
                        if list_declared.is_some()
                            && let Some(id) = item
                                .as_object()
                                .and_then(|m| m.get("id"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            && !seen_ids.insert(id.to_string())
                        {
                            return false;
                        }
                        if !collect_edgeless_items_inner(
                            item,
                            surface_cards,
                            list_declared,
                            list_declared.map(|_| &mut matched),
                            surface_out,
                            notes_out,
                            loose_out,
                        ) {
                            return false;
                        }
                    }
                }
            }
            if let Some(declared) = envelope_surface_ids.as_ref()
                && matched.len() != declared.len()
            {
                return false;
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
