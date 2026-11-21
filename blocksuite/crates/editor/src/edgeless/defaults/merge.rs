//! Leaf-wise merging of partial property JSON, like `EditPropsStore`'s `mergeWith` with its
//! color customizer: a whole `Color` replaces the previous one, plain objects merge per field.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::wire::is_color_object;

/// Merge `patch` into `target` leaf by leaf.
pub(super) fn merge_into(target: &mut Value, patch: &Value) {
    let Some(fields) = patch.as_object().filter(|_| !is_color_object(patch)) else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(serde_json::Map::new());
    }
    if let Some(target) = target.as_object_mut() {
        for (key, leaf) in fields {
            merge_into(target.entry(key.clone()).or_insert(Value::Null), leaf);
        }
    }
}

fn collect_leaves(value: &Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, Value)>) {
    match value.as_object() {
        Some(map) if !is_color_object(value) => {
            for (key, leaf) in map {
                path.push(key.clone());
                collect_leaves(leaf, path, out);
                path.pop();
            }
        }
        _ => out.push((path.clone(), value.clone())),
    }
}

/// Set or insert the leaf at `path` when every parent step names an object in `root`.
fn set_leaf(root: &mut Value, path: &[String], leaf: Value) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut node = root;
    for key in parents {
        match node.get_mut(key) {
            Some(child) if child.is_object() => node = child,
            _ => return false,
        }
    }
    match node.as_object_mut() {
        Some(map) => {
            map.insert(last.clone(), leaf);
            true
        }
        None => false,
    }
}

/// `base` with each leaf of `patch` applied when the result still parses as `T`. Unknown
/// fields and values that fail the schema are skipped one by one.
pub(super) fn patch_leaves<T: Serialize + DeserializeOwned + Clone>(base: &T, patch: &Value) -> T {
    let Ok(mut current) = serde_json::to_value(base) else {
        return base.clone();
    };
    let mut leaves = Vec::new();
    collect_leaves(patch, &mut Vec::new(), &mut leaves);
    for (path, leaf) in leaves {
        let mut trial = current.clone();
        if set_leaf(&mut trial, &path, leaf)
            && let Ok(parsed) = serde_json::from_value::<T>(trial)
            && let Ok(normalized) = serde_json::to_value(&parsed)
        {
            current = normalized;
        }
    }
    serde_json::from_value(current).unwrap_or_else(|_| base.clone())
}
