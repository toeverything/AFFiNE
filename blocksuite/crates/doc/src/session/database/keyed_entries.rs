//! Shared array entries identified by a column ID or lane key.

use std::collections::BTreeMap;

use y_octo::{Any, SessionReadValue, SessionValue, TypeTarget};

use crate::{
    DocResult,
    read::{DatabaseView, DatabaseViewColumn},
    session::{PageDocSession, any_to_normalized_json},
};

fn copy_value(page: &PageDocSession, value: SessionReadValue) -> DocResult<SessionValue> {
    let copy_items = |id| {
        page.inner()
            .read_array(&TypeTarget::Identity(id))?
            .into_iter()
            .map(|value| copy_value(page, value))
            .collect::<DocResult<_>>()
    };
    let copy_fields = |id| {
        page.inner()
            .read_map(&TypeTarget::Identity(id))?
            .into_iter()
            .map(|(key, value)| Ok((key, copy_value(page, value)?)))
            .collect::<DocResult<_>>()
    };
    match value {
        SessionReadValue::Any(any) => Ok(SessionValue::Any(any)),
        SessionReadValue::Map(id) => copy_fields(id).map(SessionValue::Map),
        SessionReadValue::Array(id) => copy_items(id).map(SessionValue::Array),
        SessionReadValue::Text(id) => Ok(SessionValue::Text(
            page.inner().read_text_delta(&TypeTarget::Identity(id))?,
        )),
        SessionReadValue::Doc { guid, gc } => Ok(SessionValue::Doc { guid, gc }),
        SessionReadValue::XmlElement { tag, identity } => Ok(SessionValue::XmlElement {
            tag,
            attrs: page
                .inner()
                .xml_attrs(&TypeTarget::Identity(identity.clone()))?,
            children: copy_items(identity)?,
        }),
        SessionReadValue::XmlFragment(id) => copy_items(id).map(SessionValue::XmlFragment),
        SessionReadValue::XmlText(id) => Ok(SessionValue::XmlText(
            page.inner().read_text_delta(&TypeTarget::Identity(id))?,
        )),
        SessionReadValue::XmlHook { name, identity } => Ok(SessionValue::XmlHook {
            name,
            entries: copy_fields(identity)?,
        }),
    }
}

pub(super) fn entry_key(
    page: &PageDocSession,
    item: &SessionReadValue,
    field: &str,
) -> DocResult<Option<String>> {
    Ok(match item {
        SessionReadValue::Map(id) => match page
            .inner()
            .get_map_value(&TypeTarget::Identity(id.clone()), field)?
        {
            Some(SessionReadValue::Any(Any::String(key))) => Some(key),
            _ => None,
        },
        SessionReadValue::Any(Any::Object(fields)) => match fields.get(field) {
            Some(Any::String(key)) => Some(key.clone()),
            _ => None,
        },
        _ => None,
    })
}

pub(super) fn array_items(
    page: &PageDocSession,
    value: SessionReadValue,
) -> DocResult<Option<Vec<SessionReadValue>>> {
    match value {
        SessionReadValue::Array(id) => page
            .inner()
            .read_array(&TypeTarget::Identity(id))
            .map(Some)
            .map_err(Into::into),
        SessionReadValue::Any(Any::Array(items)) => {
            Ok(Some(items.into_iter().map(SessionReadValue::Any).collect()))
        }
        _ => Ok(None),
    }
}

pub(super) fn card_id(value: SessionReadValue) -> Option<String> {
    match value {
        SessionReadValue::Any(Any::String(id)) if DatabaseView::nonempty_text(&id) => Some(id),
        _ => None,
    }
}

pub(super) fn entry_field(
    page: &PageDocSession,
    item: &SessionReadValue,
    field: &str,
) -> DocResult<Option<SessionReadValue>> {
    Ok(match item {
        SessionReadValue::Map(id) => page
            .inner()
            .get_map_value(&TypeTarget::Identity(id.clone()), field)?,
        SessionReadValue::Any(Any::Object(fields)) => {
            fields.get(field).cloned().map(SessionReadValue::Any)
        }
        _ => None,
    })
}

fn stored_column_field_matches(
    current: Option<&SessionReadValue>,
    field: &str,
    value: &Any,
) -> bool {
    use SessionReadValue::Any as Scalar;
    match (field, current, value) {
        ("hide", None | Some(Scalar(Any::Null | Any::Undefined)), Any::False) => true,
        ("statCalcType", None | Some(Scalar(Any::Null | Any::Undefined)), Any::String(calc)) => {
            calc == "none"
        }
        ("statCalcType", Some(Scalar(Any::String(current))), Any::String(calc)) => {
            current == calc || (current.is_empty() && calc == "none")
        }
        ("width", Some(Scalar(current)), Any::Float64(width)) => {
            any_to_normalized_json(current).as_f64() == Some(width.0)
        }
        (_, Some(Scalar(current)), value) => current == value,
        _ => false,
    }
}

fn field_matches(
    page: &PageDocSession,
    current: Option<SessionReadValue>,
    value: &SessionValue,
) -> DocResult<bool> {
    Ok(match (current, value) {
        (Some(SessionReadValue::Any(current)), SessionValue::Any(value)) => current == *value,
        (Some(current), SessionValue::Array(values)) => {
            array_items(page, current)?.is_some_and(|items| {
                items.len() == values.len() && items.iter().zip(values).all(|(item, value)| {
                matches!((item, value), (SessionReadValue::Any(a), SessionValue::Any(b)) if a == b)
            })
            })
        }
        _ => false,
    })
}

/// Update one field on every stored entry for this key.
pub(super) fn update_keyed_field(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    (key_field, key): (&str, &str),
    (field, value): (&str, &SessionValue),
) -> DocResult<bool> {
    let mut found = false;
    for (index, item) in page.inner().read_array(arr)?.into_iter().enumerate() {
        if entry_key(page, &item, key_field)?.as_deref() != Some(key) {
            continue;
        }
        found = true;
        let current = entry_field(page, &item, field)?;
        let same = if let ("id", SessionValue::Any(value)) = (key_field, value) {
            stored_column_field_matches(current.as_ref(), field, value)
        } else {
            field_matches(page, current, value)?
        };
        if same {
            continue;
        }
        match item {
            SessionReadValue::Map(id) => {
                page.inner_mut()
                    .map_set(&TypeTarget::Identity(id), field.into(), value.clone())?;
            }
            SessionReadValue::Any(Any::Object(mut fields)) => {
                fields.remove(field);
                let mut fields: Vec<_> = fields
                    .into_iter()
                    .map(|(name, value)| (name, SessionValue::Any(value)))
                    .collect();
                fields.push((field.into(), value.clone()));
                page.inner_mut().array_remove(arr, index as u64, 1)?;
                page.inner_mut().array_insert(
                    arr,
                    index as u64,
                    vec![SessionValue::Map(fields)],
                )?;
            }
            _ => unreachable!("Only map entries have a key"),
        }
    }
    Ok(found)
}

pub(super) fn upsert_keyed_field(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    (key_field, key): (&str, &str),
    (field, value): (&str, SessionValue),
) -> DocResult<()> {
    if !update_keyed_field(page, arr, (key_field, key), (field, &value))? {
        page.inner_mut().array_push(
            arr,
            vec![SessionValue::Map(vec![
                (key_field.into(), SessionValue::Any(Any::String(key.into()))),
                (field.into(), value),
            ])],
        )?;
    }
    Ok(())
}

fn field_priority(
    page: &PageDocSession,
    key_field: &str,
    field: &str,
    value: &SessionReadValue,
) -> DocResult<u8> {
    use SessionReadValue::Any as Scalar;
    Ok(match (key_field, field, value) {
        (_, "hide", Scalar(Any::True)) => 2,
        (_, "hide", Scalar(Any::False)) => 1,
        (_, "hide", _) => 0,
        ("id", "width", Scalar(value)) => u8::from(
            any_to_normalized_json(value)
                .as_f64()
                .is_some_and(DatabaseViewColumn::valid_width),
        ),
        ("id", "width", _) => 0,
        ("id", "statCalcType", value) | ("key", "backgroundColor", value) => u8::from(
            matches!(value, Scalar(Any::String(text)) if DatabaseView::nonempty_text(text)),
        ),
        ("key", "manuallyCardSort", value) => u8::from(
            array_items(page, value.clone())?
                .is_some_and(|items| items.into_iter().any(|item| card_id(item).is_some())),
        ),
        (_, _, Scalar(Any::Null | Any::Undefined)) => 0,
        _ => 1,
    })
}

/// Remove the entries for the moved key and return one map with their field values.
pub(super) fn take_keyed_entry(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    (key_field, key): (&str, &str),
) -> DocResult<Option<SessionValue>> {
    let mut indices = Vec::new();
    let mut fields = BTreeMap::new();
    for (index, item) in page.inner().read_array(arr)?.into_iter().enumerate() {
        if entry_key(page, &item, key_field)?.as_deref() != Some(key) {
            continue;
        }
        indices.push(index as u64);
        let entries = match item {
            SessionReadValue::Map(id) => page.inner().read_map(&TypeTarget::Identity(id))?,
            SessionReadValue::Any(Any::Object(fields)) => fields
                .into_iter()
                .map(|(name, value)| (name, SessionReadValue::Any(value)))
                .collect(),
            _ => unreachable!("Only map entries have a key"),
        };
        for (field, value) in entries {
            let priority = field_priority(page, key_field, &field, &value)?;
            if priority > 0 && fields.get(&field).is_none_or(|(prev, _)| priority > *prev) {
                fields.insert(field, (priority, value));
            }
        }
    }
    if indices.is_empty() {
        return Ok(None);
    }
    let merged = fields
        .into_iter()
        .map(|(field, (_, value))| Ok((field, copy_value(page, value)?)))
        .collect::<DocResult<_>>()?;
    for index in indices.into_iter().rev() {
        page.inner_mut().array_remove(arr, index, 1)?;
    }
    Ok(Some(SessionValue::Map(merged)))
}

#[cfg(test)]
#[path = "../../../tests/support/yjs.rs"]
mod yjs;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;
    use y_octo::TypePath;

    use super::*;

    #[test]
    #[ignore = "Requires Node.js and the repository's Yjs dependency"]
    fn js_map_array_fields_survive_keyed_entry_move_and_patch() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cases = yjs::array_cases();
        let update = yjs::seed(
            &project,
            r#"
            import { readFileSync } from 'node:fs';
            import * as Y from 'yjs';
            const cases = JSON.parse(readFileSync(0, 'utf8'));
            const doc = new Y.Doc();
            const rows = new Y.Array();
            doc.getMap('test').set('rows', rows);
            const fields = Object.fromEntries(cases.map((value, index) => [String(index), value]));
            rows.push([new Y.Map(Object.entries({ id: 'move', ...fields })), { id: 'patch', ...fields }]);
            process.stdout.write(JSON.stringify(Array.from(Y.encodeStateAsUpdate(doc))));
            "#,
            &json!(cases),
        );
        for operation in ["move", "patch"] {
            let mut page = PageDocSession::new("keyed", 5).unwrap();
            page.apply_remote_update_v1(&update).unwrap();
            let array = TypePath::root("test").key("rows").into();
            page.structural_edit(1, |page| {
                if operation == "move" {
                    let value = take_keyed_entry(page, &array, ("id", "move"))?.unwrap();
                    page.inner_mut().array_push(&array, vec![value])?;
                } else {
                    assert!(update_keyed_field(
                        page,
                        &array,
                        ("id", "patch"),
                        ("name", &SessionValue::Any(Any::String("Patched".into()))),
                    )?);
                }
                Ok(())
            })
            .unwrap();
            let checks = json!(
                cases
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        json!([["test", "rows", 1, index.to_string()], value])
                    })
                    .collect::<Vec<_>>()
            );
            yjs::assert_native_map_arrays(page.inner(), &checks);
            yjs::assert_map_arrays(&project, &page.encode_update_v1().unwrap(), &checks);
        }
    }
}
