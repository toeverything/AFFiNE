//! Wire encodings of numeric enums and the comparison of wire JSON values.

use serde_json::Value;

/// Serde adapters that keep a numeric BlockSuite enum as the read side's enum. Integer and
/// float wire numbers both decode; any other value fails, so a lenient patch keeps the
/// previous value.
macro_rules! numeric_enum {
    ($module:ident, $ty:ty, $($wire:literal => $variant:expr),+ $(,)?) => {
        pub(super) mod $module {
            use serde::{Deserialize, Deserializer, Serializer, de::Error};

            pub fn serialize<S: Serializer>(value: &$ty, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u8(*value as u8)
            }

            pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<$ty, D::Error> {
                let raw = f64::deserialize(deserializer)?;
                $(if raw == $wire as f64 {
                    return Ok($variant);
                })+
                Err(D::Error::custom(format!("unknown value {raw}")))
            }
        }
    };
}

numeric_enum!(
    connector_mode,
    blocksuite_playground_doc::read::ConnectorMode,
    0 => blocksuite_playground_doc::read::ConnectorMode::Straight,
    1 => blocksuite_playground_doc::read::ConnectorMode::Orthogonal,
    2 => blocksuite_playground_doc::read::ConnectorMode::Curve,
);
numeric_enum!(
    mindmap_layout,
    blocksuite_playground_doc::read::MindmapLayoutType,
    0 => blocksuite_playground_doc::read::MindmapLayoutType::Right,
    1 => blocksuite_playground_doc::read::MindmapLayoutType::Left,
    2 => blocksuite_playground_doc::read::MindmapLayoutType::Balance,
);
numeric_enum!(
    mindmap_style,
    blocksuite_playground_doc::read::MindmapStyle,
    1 => blocksuite_playground_doc::read::MindmapStyle::One,
    2 => blocksuite_playground_doc::read::MindmapStyle::Two,
    3 => blocksuite_playground_doc::read::MindmapStyle::Three,
    4 => blocksuite_playground_doc::read::MindmapStyle::Four,
);

/// Whether `value` is a whole BlockSuite `Color` object (`{ dark, light }` or `{ normal }`),
/// which merges and compares as one leaf.
pub(super) fn is_color_object(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        (map.contains_key("dark") && map.contains_key("light")) || map.contains_key("normal")
    })
}

fn color_pair(value: &Value) -> Option<(&str, &str)> {
    match value {
        Value::String(s) => Some((s.as_str(), s.as_str())),
        Value::Object(map) => {
            if let (Some(dark), Some(light)) = (
                map.get("dark").and_then(Value::as_str),
                map.get("light").and_then(Value::as_str),
            ) {
                Some((dark, light))
            } else {
                let normal = map.get("normal").and_then(Value::as_str)?;
                Some((normal, normal))
            }
        }
        _ => None,
    }
}

fn is_css_color_string(s: &str) -> bool {
    if s.eq_ignore_ascii_case("transparent") {
        return true;
    }
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Equal as wire values: numbers compare by value (`2 == 2.0`), and color leaves compare
/// semantically by case-insensitive `(dark, light)` pair or CSS hex/`transparent` string so
/// a single string equals an identical `{ dark, light }` pair or differently cased hex color.
pub(super) fn same(a: &Value, b: &Value) -> bool {
    if (is_color_object(a) || is_color_object(b))
        && let (Some((ad, al)), Some((bd, bl))) = (color_pair(a), color_pair(b))
    {
        return ad.eq_ignore_ascii_case(bd) && al.eq_ignore_ascii_case(bl);
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => {
            if is_css_color_string(x) && is_css_color_string(y) {
                x.eq_ignore_ascii_case(y)
            } else {
                x == y
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|other| same(v, other)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, other)| same(v, other))
        }
        _ => a == b,
    }
}

/// Collect the leaves of `value` that differ from `base`. With `nested`, plain objects are
/// compared field by field; otherwise each top-level value is one leaf. A `null` leaf is an
/// unset optional field and is never written.
pub(super) fn diff(
    value: &Value,
    base: &Value,
    nested: bool,
    path: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, Value)>,
) {
    let Some(map) = value.as_object() else {
        return;
    };
    for (key, leaf) in map {
        let base_leaf = base.get(key).unwrap_or(&Value::Null);
        path.push(key.clone());
        if nested && leaf.is_object() && !is_color_object(leaf) {
            diff(leaf, base_leaf, nested, path, out);
        } else if !leaf.is_null() && !same(leaf, base_leaf) {
            out.push((path.clone(), leaf.clone()));
        }
        path.pop();
    }
}

/// Recursively collect only the leaves of `value` that differ from `base`, treating
/// BlockSuite color objects (`{ dark, light }` / `{ normal }`) as atomic leaves.
pub(super) fn diff_object(value: &Value, base: &Value) -> Option<Value> {
    if let Value::Object(map) = value
        && !is_color_object(value)
    {
        let mut out = serde_json::Map::new();
        for (key, leaf) in map {
            let base_leaf = base.get(key).unwrap_or(&Value::Null);
            if let Some(changed) = diff_object(leaf, base_leaf) {
                out.insert(key.clone(), changed);
            }
        }
        return (!out.is_empty()).then_some(Value::Object(out));
    }
    (!value.is_null() && !same(value, base)).then(|| value.clone())
}
