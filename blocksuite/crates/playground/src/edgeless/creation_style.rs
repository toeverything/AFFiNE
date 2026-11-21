//! Default properties of new Edgeless elements: writing them into the document, and
//! remembering the properties that canvas edits change.

use std::collections::{BTreeSet, HashMap};

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
};
use serde_json::{Map, Value};
use y_octo::SessionValue;

use crate::PlaygroundView;

use super::{EdgelessDefaults, EdgelessPropsKey, paste_convert::json_to_any};

/// Write the properties of `key` that differ from what the surface element spec writes, in
/// the open transaction. Fields in `skip` are already set by the spec.
pub(super) fn style_surface_element(
    page: &mut PageDocSession,
    defaults: &EdgelessDefaults,
    key: EdgelessPropsKey,
    skip: &[&str],
    (surface_id, id): (&str, &str),
    now_ms: u64,
) -> DocResult {
    for (path, value) in defaults.creation_overrides(key, skip) {
        if let [field] = path.as_slice() {
            page.set_surface_element_field(
                surface_id,
                id,
                field.as_str(),
                SessionValue::Any(json_to_any(&value)),
                now_ms,
            )?;
        }
    }
    Ok(())
}

/// Write the `prop:*` values of `key` that differ from what the block spec writes, in the
/// open transaction. A note's `edgeless.style` fields go into its nested `Y.Map`.
pub(super) fn style_block(
    page: &mut PageDocSession,
    defaults: &EdgelessDefaults,
    key: EdgelessPropsKey,
    id: &str,
    now_ms: u64,
) -> DocResult {
    for (path, value) in defaults.creation_overrides(key, &[]) {
        match path.as_slice() {
            [field] => {
                page.set_block_prop(id, format!("prop:{field}"), block_value(&value), now_ms)?;
            }
            [first, rest @ ..] if first == "edgeless" => {
                let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
                page.set_note_edgeless_prop(id, &rest, block_value(&value), now_ms)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// A block property value as BlockSuite `native2Y` stores it: objects become `Y.Map`s.
fn block_value(value: &Value) -> SessionValue {
    match value {
        Value::Object(map) => SessionValue::Map(
            map.iter()
                .map(|(key, value)| (key.clone(), block_value(value)))
                .collect(),
        ),
        other => SessionValue::Any(json_to_any(other)),
    }
}

/// Collect `(model, props)` for every id in `ids` in one O(N) pass over `snapshot`.
fn collect_model_props(
    snapshot: &PageSnapshot,
    ids: &BTreeSet<String>,
) -> HashMap<String, (String, Map<String, Value>)> {
    let mut index = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return index;
    }
    for node in snapshot.root.iter().flat_map(|root| root.walk()) {
        if ids.contains(&node.id) {
            let props = node
                .props
                .iter()
                .filter_map(|(k, v)| Some((k.strip_prefix("prop:")?.to_owned(), v.clone())))
                .collect();
            index.insert(node.id.clone(), (node.flavour.clone(), props));
        }
        if let BlockContent::Surface { elements, .. } = &node.content {
            for element in elements {
                if ids.contains(&element.id)
                    && let Some(model) = element.props.get("type").and_then(Value::as_str)
                {
                    let props = element
                        .props
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    index.insert(element.id.clone(), (model.to_owned(), props));
                }
            }
        }
    }
    index
}

fn merge_patch_object(target: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (key, value) in patch {
        match (target.get_mut(&key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming))
                if !(incoming.contains_key("dark") && incoming.contains_key("light"))
                    && !incoming.contains_key("normal") =>
            {
                merge_patch_object(existing, incoming);
            }
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

/// The leaves of `new` that differ from `old`. Plain objects (a note's `edgeless`) compare
/// field by field; a `{ dark, light }` color is one leaf.
fn changed(old: Option<&Value>, new: &Value) -> Option<Value> {
    match (old, new) {
        (Some(Value::Object(old)), Value::Object(fields))
            if !(fields.contains_key("dark") && fields.contains_key("light")) =>
        {
            let leaves: Map<String, Value> = fields
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), changed(old.get(key), value)?)))
                .collect();
            (!leaves.is_empty()).then_some(Value::Object(leaves))
        }
        (old, new) => (old != Some(new)).then(|| new.clone()),
    }
}

/// The style properties that changed on `ids` between two snapshots, deduplicated by props
/// key (at most 13 groups), like `crud.updateElement` hands them to `recordLastProps`.
fn changed_props(
    before: &PageSnapshot,
    after: &PageSnapshot,
    ids: &BTreeSet<String>,
    defaults: &EdgelessDefaults,
) -> Vec<(EdgelessPropsKey, Value)> {
    let before_map = collect_model_props(before, ids);
    let after_map = collect_model_props(after, ids);
    let mut group_cache: Vec<(EdgelessPropsKey, Map<String, Value>)> = Vec::new();
    let mut grouped: Vec<(EdgelessPropsKey, Map<String, Value>)> = Vec::new();
    for id in ids {
        let (Some((_, old)), Some((model, new))) = (before_map.get(id), after_map.get(id)) else {
            continue;
        };
        let radius = new.get("radius").and_then(Value::as_f64).unwrap_or(0.0);
        let shape_type = new.get("shapeType").and_then(Value::as_str);
        let Some(key) = EdgelessPropsKey::for_model(model, shape_type, radius) else {
            continue;
        };
        let group = if let Some((_, cached)) = group_cache.iter().find(|(k, _)| *k == key) {
            cached
        } else {
            let Value::Object(map) = defaults.group_json(key) else {
                continue;
            };
            group_cache.push((key, map));
            &group_cache[group_cache.len() - 1].1
        };
        let optional: &[&str] = match key {
            EdgelessPropsKey::Shape(_) => &["textHorizontalAlign", "textVerticalAlign"],
            _ => &[],
        };
        let patch: Map<String, Value> = group
            .keys()
            .map(String::as_str)
            .chain(optional.iter().copied())
            .filter_map(|field| Some((field.to_owned(), changed(old.get(field), new.get(field)?)?)))
            .collect();
        if !patch.is_empty() {
            if let Some((_, existing)) = grouped.iter_mut().find(|(k, _)| *k == key) {
                merge_patch_object(existing, patch);
            } else {
                grouped.push((key, patch));
            }
        }
    }
    grouped
        .into_iter()
        .map(|(key, patch)| (key, Value::Object(patch)))
        .collect()
}

impl PlaygroundView {
    /// Replace the persisted default properties of new Edgeless elements. Properties changed
    /// on the canvas in this session keep precedence; the settings are never written back.
    pub fn set_edgeless_defaults(
        &mut self,
        defaults: EdgelessDefaults,
        cx: &mut ui::Context<Self>,
    ) {
        if self.edgeless.authoring.props.settings() == &defaults {
            return;
        }
        self.edgeless.authoring.props.set_settings(defaults);
        cx.notify();
    }

    /// The persisted default properties of new Edgeless elements.
    pub fn edgeless_defaults(&self) -> &EdgelessDefaults {
        self.edgeless.authoring.props.settings()
    }

    /// Remember in this session the style properties that an edit of the selected elements
    /// changed since `before`.
    pub(super) fn record_edgeless_style_edit(&mut self, before: Option<&PageSnapshot>) {
        let (Some(before), Some(after)) = (before, self.snapshot.clone()) else {
            return;
        };
        let changes = changed_props(
            before,
            &after,
            &self.edgeless.authoring.selection,
            self.edgeless.authoring.props.resolved(),
        );
        for (key, patch) in changes {
            self.edgeless.authoring.props.record(key, patch);
        }
    }
}
