use std::collections::BTreeSet;

use y_octo::{Any, DocSession, SessionReadValue, SessionValue, TypePath, TypeTarget, YTypeKind};

use super::{
    CollectionFilter, WorkspaceCollection, WorkspaceTag, array_values, as_string, field, y_error,
};
use crate::error::StoreResult;

pub(super) fn object<const N: usize>(entries: [(&str, Any); N]) -> Any {
    Any::Object(Box::new(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    ))
}

pub(super) fn tag_record(tag: &WorkspaceTag, now_ms: i64) -> SessionValue {
    shared_record(
        [
            ("id", Any::String(tag.id.clone())),
            ("value", Any::String(tag.name.clone())),
            ("color", Any::String(tag.color.clone())),
            ("createDate", Any::Float64((now_ms as f64).into())),
            ("updateDate", Any::Float64((now_ms as f64).into())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect(),
    )
}

/// The `rules.filters` array of a collection, with the `FilterParams` fields of `0.27.5`.
fn filters_value(filters: &[CollectionFilter]) -> Any {
    Any::Array(
        filters
            .iter()
            .map(|filter| {
                let mut fields = y_octo::AHashMap::from_iter([
                    ("type".into(), Any::String(filter.kind.clone())),
                    ("key".into(), Any::String(filter.key.clone())),
                    ("method".into(), Any::String(filter.method.clone())),
                ]);
                if let Some(value) = &filter.value {
                    fields.insert("value".into(), Any::String(value.clone()));
                }
                Any::Object(Box::new(fields))
            })
            .collect(),
    )
}

fn allow_list_value(ids: &[String]) -> Any {
    Any::Array(ids.iter().cloned().map(Any::String).collect())
}

pub(super) fn collection_record(collection: &WorkspaceCollection) -> SessionValue {
    SessionValue::Any(object([
        ("id", Any::String(collection.id.clone())),
        ("name", Any::String(collection.name.clone())),
        (
            "rules",
            object([("filters", filters_value(&collection.filters))]),
        ),
        ("allowList", allow_list_value(&collection.allow_list)),
    ]))
}

/// A change that replaces the merged record of a collection.
pub(super) enum CollectionChange<'a> {
    Rename(&'a str),
    /// Replace `name`, `allowList` and `rules.filters`, and keep all other fields.
    Update(&'a WorkspaceCollection),
}

pub(super) struct MergedCollection<'a> {
    pub(super) winner: &'a SessionReadValue,
    pub(super) update_date: Option<i64>,
    pub(super) allow_list: Vec<String>,
}

pub(super) fn merge_collection<'a>(
    root: &DocSession<()>,
    items: impl IntoIterator<Item = &'a SessionReadValue>,
) -> Option<MergedCollection<'a>> {
    let mut items = items.into_iter();
    let first = items.next()?;
    let mut merged = MergedCollection {
        winner: first,
        update_date: None,
        allow_list: Vec::new(),
    };
    let mut seen = BTreeSet::new();
    for item in std::iter::once(first).chain(items) {
        let date = match field(root, item, "updateDate") {
            Some(SessionReadValue::Any(Any::Integer(n))) => Some(i64::from(n)),
            Some(SessionReadValue::Any(Any::BigInt64(n))) => Some(n),
            Some(SessionReadValue::Any(Any::Float64(n))) => Some(n.0 as i64),
            Some(SessionReadValue::Any(Any::Float32(n))) => Some(n.0 as i64),
            _ => None,
        };
        // For equal dates, keep the first entry in the shared array order.
        if date > merged.update_date {
            merged.winner = item;
            merged.update_date = date;
        }
        if let Some(values) = field(root, item, "allowList")
            .and_then(|value| array_values(root, value).ok().flatten())
        {
            merged.allow_list.extend(
                values
                    .into_iter()
                    .filter_map(as_string)
                    .filter(|id| seen.insert(id.clone())),
            );
        }
    }
    Some(merged)
}

impl MergedCollection<'_> {
    pub(super) fn into_value(
        self,
        root: &DocSession<()>,
        change: Option<(CollectionChange<'_>, i64)>,
    ) -> StoreResult<SessionValue> {
        let Any::Object(mut fields) =
            plain_value(root, self.winner.clone(), Any::DEFAULT_MAX_DEPTH)?
        else {
            return Err(y_error("collection is not an object"));
        };
        fields.insert("allowList".into(), allow_list_value(&self.allow_list));
        if let Some((change, date)) = change {
            let name = match change {
                CollectionChange::Rename(name) => name,
                CollectionChange::Update(collection) => {
                    fields.insert("allowList".into(), allow_list_value(&collection.allow_list));
                    let mut rules = match fields.remove("rules") {
                        Some(Any::Object(rules)) => *rules,
                        _ => Default::default(),
                    };
                    rules.insert("filters".into(), filters_value(&collection.filters));
                    fields.insert("rules".into(), Any::Object(Box::new(rules)));
                    &collection.name
                }
            };
            fields.insert("name".into(), Any::String(name.into()));
            fields.insert("updateDate".into(), Any::Float64((date as f64).into()));
        }
        Ok(SessionValue::Any(Any::Object(fields)))
    }
}

fn plain_value(root: &DocSession<()>, value: SessionReadValue, depth: usize) -> StoreResult<Any> {
    let Some(depth) = depth.checked_sub(1) else {
        return Err(y_error("collection exceeds the object depth limit"));
    };
    match value {
        SessionReadValue::Any(value) => Ok(value),
        SessionReadValue::Map(id) => root
            .read_map(&TypeTarget::Identity(id))
            .map_err(y_error)?
            .into_iter()
            .map(|(key, value)| plain_value(root, value, depth).map(|value| (key, value)))
            .collect::<StoreResult<_>>()
            .map(|fields| Any::Object(Box::new(fields))),
        SessionReadValue::Array(id) => root
            .read_array(&TypeTarget::Identity(id))
            .map_err(y_error)?
            .into_iter()
            .map(|value| plain_value(root, value, depth))
            .collect::<StoreResult<_>>()
            .map(Any::Array),
        _ => Err(y_error("unsupported value in collection")),
    }
}

pub(super) enum ListEdit<'a> {
    Insert(SessionValue),
    RenameTag(&'a str, i64),
    Replace(SessionValue),
    Remove,
}

pub(super) fn edit_list(
    root: &mut DocSession<()>,
    name: &str,
    path: &[&str],
    list: Option<SessionReadValue>,
    matches: &[(usize, &SessionReadValue)],
    edit: ListEdit<'_>,
) -> StoreResult<()> {
    let target = if let Some(SessionReadValue::Array(id)) = list {
        TypeTarget::Identity(id)
    } else {
        if let Some(init) = prepare_list_init(root, name, path)? {
            init.apply(root)?;
        }
        TypeTarget::Path(
            path.iter()
                .fold(TypePath::root(name), |path, key| path.key(*key)),
        )
    };
    match edit {
        ListEdit::Insert(item) => {
            root.array_push(&target, vec![item]).map_err(y_error)?;
        }
        ListEdit::RenameTag(label, now) => match matches.first() {
            Some((_, SessionReadValue::Map(id))) => {
                let map = TypeTarget::Identity(id.clone());
                root.map_set(
                    &map,
                    "value".into(),
                    SessionValue::Any(Any::String(label.into())),
                )
                .map_err(y_error)?;
                root.map_set(
                    &map,
                    "updateDate".into(),
                    SessionValue::Any(Any::Float64((now as f64).into())),
                )
                .map_err(y_error)?;
            }
            Some((index, SessionReadValue::Any(Any::Object(item)))) => {
                let mut next = item.clone();
                next.insert("value".into(), Any::String(label.into()));
                next.insert("updateDate".into(), Any::Float64((now as f64).into()));
                replace_legacy_record(root, &target, *index as u64, *next)?;
            }
            _ => {}
        },
        ListEdit::Replace(_) | ListEdit::Remove => {
            for (index, _) in matches.iter().rev() {
                root.array_remove(&target, *index as u64, 1)
                    .map_err(y_error)?;
            }
            if let ListEdit::Replace(item) = edit
                && let Some((index, _)) = matches.first()
            {
                root.array_insert(&target, *index as u64, vec![item])
                    .map_err(y_error)?;
            }
        }
    }
    Ok(())
}

fn replace_legacy_record(
    root: &mut DocSession<()>,
    array: &TypeTarget,
    index: u64,
    fields: y_octo::AHashMap<String, Any>,
) -> StoreResult<()> {
    root.array_remove(array, index, 1).map_err(y_error)?;
    root.array_insert(array, index, vec![shared_record(fields)])
        .map(drop)
        .map_err(y_error)
}

fn shared_record(fields: y_octo::AHashMap<String, Any>) -> SessionValue {
    let mut fields: Vec<_> = fields.into_iter().collect();
    fields.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    SessionValue::Map(
        fields
            .into_iter()
            .map(|(key, value)| {
                let value = match (key.as_str(), value) {
                    ("allowList", Any::Array(values)) => {
                        SessionValue::Array(values.into_iter().map(SessionValue::Any).collect())
                    }
                    (_, value) => SessionValue::Any(value),
                };
                (key, value)
            })
            .collect(),
    )
}

pub(in crate::workspace_db) struct ListInit {
    parent: TypeTarget,
    key: String,
    value: SessionValue,
}

impl ListInit {
    pub(in crate::workspace_db) fn apply(self, root: &mut DocSession<()>) -> StoreResult<()> {
        root.map_set(&self.parent, self.key, self.value)
            .map(drop)
            .map_err(y_error)
    }
}

pub(super) fn prepare_list_init(
    root: &mut DocSession<()>,
    name: &str,
    path: &[&str],
) -> StoreResult<Option<ListInit>> {
    let map = TypeTarget::from(root.ensure_root(name, YTypeKind::Map).map_err(y_error)?);
    prepare_at(root, map, path)
}

fn prepare_at(
    root: &DocSession<()>,
    parent: TypeTarget,
    path: &[&str],
) -> StoreResult<Option<ListInit>> {
    let Some((key, rest)) = path.split_first() else {
        return Ok(None);
    };
    let current = match root.get_map_value(&parent, key).map_err(y_error)? {
        Some(SessionReadValue::Map(id)) if !rest.is_empty() => {
            return prepare_at(root, TypeTarget::Identity(id), rest);
        }
        Some(SessionReadValue::Array(_)) if rest.is_empty() => return Ok(None),
        Some(SessionReadValue::Any(value)) => Some(value),
        None => None,
        _ => return Err(y_error(format!("invalid navigation field {key}"))),
    };
    Ok(Some(ListInit {
        parent,
        key: (*key).into(),
        value: lift_list_path(current, rest)?,
    }))
}

fn lift_list_path(current: Option<Any>, path: &[&str]) -> StoreResult<SessionValue> {
    let Some((key, rest)) = path.split_first() else {
        let values = match current {
            Some(Any::Array(values)) => values,
            None | Some(Any::Null | Any::Undefined) => Vec::new(),
            _ => return Err(y_error("navigation list is not an array")),
        };
        return Ok(SessionValue::Array(
            values.into_iter().map(SessionValue::Any).collect(),
        ));
    };
    let mut fields = match current {
        Some(Any::Object(fields)) => *fields,
        None | Some(Any::Null | Any::Undefined) => Default::default(),
        _ => {
            return Err(y_error(format!(
                "navigation parent of {key} is not an object"
            )));
        }
    };
    let child = lift_list_path(fields.remove(*key), rest)?;
    let mut values: Vec<_> = fields
        .into_iter()
        .map(|(key, value)| (key, SessionValue::Any(value)))
        .collect();
    values.push(((*key).into(), child));
    values.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    Ok(SessionValue::Map(values))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use crate::workspace_db::{NavigationEdit, WorkspaceRootDoc, yjs};

    fn seed(project: &Path, cases: &[serde_json::Value], shared_tags: bool) -> WorkspaceRootDoc {
        let seed = yjs::seed(
            project,
            r#"
            import { readFileSync } from 'node:fs';
            import * as Y from 'yjs';
            const { cases, sharedTags } = JSON.parse(readFileSync(0, 'utf8'));
            const doc = new Y.Doc();
            const meta = doc.getMap('meta');
            const pages = new Y.Array();
            meta.set('pages', pages);
            for (const tags of [['remove'], ['remove', 'keep-1'], ['keep-1', 'remove', 'keep-2']]) {
              pages.push([new Y.Map([['id', String(pages.length)], ['tags', tags]])]);
            }
            pages.push([new Y.Map([['id', 'mixed'], ['tags', ['remove', ...cases.slice(3)]]])]);
            const siblingFields = Object.fromEntries(cases.map((value, index) => [String(index), value]));
            const options = [
              {id: 'remove', value: 'Remove', color: '#111111', ...siblingFields},
              {id: 'rename', value: 'Rename', color: '#222222', ...siblingFields},
            ];
            if (sharedTags) {
              const array = new Y.Array();
              meta.set('properties', new Y.Map([['tags', new Y.Map([['options', array]])]]));
              array.push(options);
            } else {
              meta.set('properties', { ...siblingFields, tags: { options } });
            }
            process.stdout.write(JSON.stringify(Array.from(Y.encodeStateAsUpdate(doc))));
            "#,
            &json!({ "cases": cases, "sharedTags": shared_tags }),
        );

        WorkspaceRootDoc::from_update_v1("workspace", 1, &seed).unwrap()
    }

    #[test]
    #[ignore = "Requires Node.js and the repository's Yjs dependency"]
    fn js_map_array_tags_survive_delete() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cases = yjs::array_cases();
        let mut root = seed(&project, &cases, true);
        root.edit_workspace_navigation(&NavigationEdit::DeleteTag("remove".into()), 10)
            .unwrap()
            .unwrap();
        let checks = json!([
            [["meta", "pages", 0, "tags"], []],
            [["meta", "pages", 1, "tags"], ["keep-1"]],
            [["meta", "pages", 2, "tags"], ["keep-1", "keep-2"]],
            [["meta", "pages", 3, "tags"], cases[3..]],
        ]);
        let updated = root.encode_update_v1().unwrap();
        let reopened = WorkspaceRootDoc::from_update_v1("workspace", 2, &updated).unwrap();
        yjs::assert_native_map_arrays(&reopened.root, &checks);
        yjs::assert_map_arrays(&project, &updated, &checks);
        assert_eq!(
            reopened.get_page("2").unwrap().unwrap().tags,
            ["keep-1", "keep-2"]
        );
        assert_eq!(
            reopened.get_page("mixed").unwrap().unwrap().tags,
            Vec::<String>::new()
        );
    }

    #[test]
    #[ignore = "Requires Node.js and the repository's Yjs dependency"]
    fn js_map_array_tag_append_preserves_plain_and_legacy_members() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let original = json!(["a", "unknown", {"legacy": true}, "b"]);
        for legacy in [false, true] {
            let seed = yjs::seed(
                &project,
                r#"
                import assert from 'node:assert/strict';
                import { readFileSync } from 'node:fs';
                import * as Y from 'yjs';
                const { tags, legacy } = JSON.parse(readFileSync(0, 'utf8'));
                const doc = new Y.Doc();
                const meta = doc.getMap('meta');
                const pages = new Y.Array();
                const page = new Y.Map([['id', 'p']]);
                meta.set('pages', pages);
                pages.push([page]);
                meta.set('properties', { tags: {
                  options: ['a', 'b', 'c'].map(id => ({ id, value: id })),
                } });
                page.set('tags', tags);
                if (legacy) {
                  // The old writer encoded several ContentAny elements under one map key.
                  // Keep this item last so the longer content consumes no existing clocks.
                  const item = page._map.get('tags');
                  assert.equal(doc.store.clients.get(doc.clientID).at(-1), item);
                  item.content = new Y.ContentAny(tags);
                  item.length = tags.length;
                }
                const update = Y.encodeStateAsUpdate(doc);
                const replica = new Y.Doc();
                Y.applyUpdate(replica, update);
                assert.deepEqual(
                  replica.getMap('meta').get('pages').get(0).get('tags'),
                  legacy ? 'b' : tags,
                );
                process.stdout.write(JSON.stringify(Array.from(update)));
                "#,
                &json!({ "tags": original, "legacy": legacy }),
            );
            let mut root = WorkspaceRootDoc::from_update_v1("workspace", 1, &seed).unwrap();
            let append = ["a".into(), "c".into()];
            let before = root.encode_update_v1().unwrap();
            assert!(
                root.apply_share_destinations("p", &["a".into()], None, true)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(root.encode_update_v1().unwrap(), before);
            assert!(
                root.apply_share_destinations("p", &append, None, true)
                    .unwrap()
                    .is_some()
            );
            let updated = root.encode_update_v1().unwrap();
            assert!(
                root.apply_share_destinations("p", &append, None, true)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(root.encode_update_v1().unwrap(), updated);

            let checks = json!([
                [["meta", "pages", 0, "tags"], ["a", "unknown", { "legacy": true }, "b", "c"]]
            ]);
            let reopened = WorkspaceRootDoc::from_update_v1("workspace", 2, &updated).unwrap();
            yjs::assert_native_map_arrays(&reopened.root, &checks);
            yjs::assert_map_arrays(&project, &updated, &checks);
            assert_eq!(
                reopened.get_page("p").unwrap().unwrap().tags,
                ["a", "unknown", "b", "c"]
            );
        }
    }

    #[test]
    #[ignore = "Requires Node.js and the repository's Yjs dependency"]
    fn js_map_array_siblings_survive_tag_record_lift() {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cases = yjs::array_cases();
        let mut root = seed(&project, &cases, false);
        root.edit_workspace_navigation(
            &NavigationEdit::RenameTag {
                id: "rename".into(),
                name: "Renamed".into(),
            },
            11,
        )
        .unwrap()
        .unwrap();

        let mut checks = Vec::new();
        for (index, value) in cases.iter().enumerate() {
            let key = index.to_string();
            checks.push(json!([["meta", "properties", key], value]));
            checks.push(json!([
                ["meta", "properties", "tags", "options", 1, key],
                value
            ]));
        }
        let checks = json!(checks);
        let updated = root.encode_update_v1().unwrap();
        let reopened = WorkspaceRootDoc::from_update_v1("workspace", 2, &updated).unwrap();
        yjs::assert_native_map_arrays(&reopened.root, &checks);
        yjs::assert_map_arrays(&project, &updated, &checks);
    }
}
