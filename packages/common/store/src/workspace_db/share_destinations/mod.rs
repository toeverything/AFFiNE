//! `0.27.5` `ImportClipperService` destination metadata support (`meta.properties.tags.options`,
//! `meta.pages[doc].tags`, and `setting.collections[id].allowList`) for [`WorkspaceRootDoc`].

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use y_octo::{Any, DocSession, SessionReadValue, SessionValue, TypePath, TypeTarget};

mod collection_members;
mod records;

use self::collection_members::collection_with_added_member;
use self::records::{
    CollectionChange, ListEdit, ListInit, collection_record, edit_list, merge_collection,
    prepare_list_init, tag_record,
};
#[cfg(test)]
use super::PageIdSource;
use super::WorkspaceRootDoc;
use crate::error::{StoreError, StoreResult};

/// A tag in the workspace root's tag options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceTag {
    pub id: String,
    pub name: String,
    pub color: String,
}

/// A supported field of a workspace collection's filter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectionFilter {
    pub kind: String,
    pub key: String,
    pub method: String,
    pub value: Option<String>,
}

/// A collection in `setting.collections`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceCollection {
    pub id: String,
    pub name: String,
    pub allow_list: Vec<String>,
    pub filters: Vec<CollectionFilter>,
}

/// A local edit to workspace tag or collection metadata.
pub enum NavigationEdit {
    CreateTag(WorkspaceTag),
    RenameTag {
        id: String,
        name: String,
    },
    DeleteTag(String),
    CreateCollection(WorkspaceCollection),
    RenameCollection {
        id: String,
        name: String,
    },
    /// Replace the name, `allowList` and `rules.filters` of the collection with the same ID.
    UpdateCollection(WorkspaceCollection),
    AddDocToCollection {
        collection_id: String,
        doc_id: String,
    },
    DeleteCollection(String),
}

const TAGS: &[&str] = &["properties", "tags", "options"];
const COLLECTIONS: &[&str] = &["collections"];

thread_local! {
    static NAVIGATION_COLLECTIONS_CALLS: Cell<usize> = const { Cell::new(0) };
}

impl WorkspaceRootDoc {
    /// Convert legacy navigation lists to shared arrays and return their V1 update.
    ///
    /// Use one writer and sync its update before replicas edit these lists offline.
    /// Returns `Ok(None)` when both lists are already shared.
    pub fn migrate_navigation_lists(&mut self) -> StoreResult<Option<Vec<u8>>> {
        let lists = self.prepare_navigation_lists()?;
        if lists.is_empty() {
            return Ok(None);
        }
        self.with_tx(|root| {
            for init in lists {
                init.apply(root)?;
            }
            Ok(())
        })
    }

    pub(super) fn prepare_navigation_lists(&mut self) -> StoreResult<Vec<ListInit>> {
        let mut lists = Vec::new();
        for (name, path) in [("meta", TAGS), ("setting", COLLECTIONS)] {
            if let Some(init) = prepare_list_init(&mut self.root, name, path)? {
                lists.push(init);
            }
        }
        Ok(lists)
    }

    /// Return whether `meta.properties.tags.options` is a shared or plain array.
    pub fn has_navigation_tags(&self) -> bool {
        self.has_navigation_list("meta", TAGS)
    }

    /// Return whether `setting.collections` is a shared or plain array.
    pub fn has_navigation_collections(&self) -> bool {
        self.has_navigation_list("setting", COLLECTIONS)
    }

    fn has_navigation_list(&self, name: &str, path: &[&str]) -> bool {
        matches!(
            find_list(&self.root, name, path),
            Some(SessionReadValue::Array(_) | SessionReadValue::Any(Any::Array(_)))
        )
    }

    /// Read tag definitions without writing back to the root.
    pub fn navigation_tags(&self) -> StoreResult<Option<Vec<WorkspaceTag>>> {
        self.read_navigation("meta", TAGS, read_tag)
    }

    /// Read tags with their update date, or creation date when they have no update date.
    pub fn navigation_tags_with_sort_dates(
        &self,
    ) -> StoreResult<Option<Vec<(WorkspaceTag, Option<i64>)>>> {
        self.read_navigation("meta", TAGS, |root, item| {
            let tag = read_tag(root, item)?;
            let date = |key| match field(root, item, key)? {
                SessionReadValue::Any(Any::Integer(n)) => Some(i64::from(n)),
                SessionReadValue::Any(Any::BigInt64(n)) => Some(n),
                SessionReadValue::Any(Any::Float32(n)) if n.0.is_finite() => Some(n.0 as i64),
                SessionReadValue::Any(Any::Float64(n)) if n.0.is_finite() => Some(n.0 as i64),
                _ => None,
            };
            Some((tag, date("updateDate").or_else(|| date("createDate"))))
        })
    }

    /// Read collection definitions without writing back to the root.
    pub fn navigation_collections(&self) -> StoreResult<Option<Vec<WorkspaceCollection>>> {
        NAVIGATION_COLLECTIONS_CALLS.with(|calls| calls.set(calls.get().wrapping_add(1)));
        let root = &self.root;
        let Some(items) = find_list(root, "setting", COLLECTIONS)
            .map(|list| array_values(root, list))
            .transpose()?
            .flatten()
        else {
            return Ok(None);
        };
        let mut positions = BTreeMap::new();
        let mut groups: Vec<Vec<_>> = Vec::new();
        for item in &items {
            if let Some(id) = field_string(root, item, "id") {
                let position = positions.entry(id).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[*position].push(item);
            }
        }
        let collections = groups
            .into_iter()
            .filter_map(|group| merge_collection(root, group))
            .filter_map(|merged| read_collection(root, merged.winner, merged.allow_list));
        Ok(Some(collections.collect()))
    }

    #[doc(hidden)]
    pub fn navigation_collections_calls() -> usize {
        NAVIGATION_COLLECTIONS_CALLS.with(Cell::get)
    }

    fn read_navigation<T>(
        &self,
        name: &str,
        path: &[&str],
        project: impl Fn(&DocSession<()>, &SessionReadValue) -> Option<T>,
    ) -> StoreResult<Option<Vec<T>>> {
        let Some(value) = find_list(&self.root, name, path) else {
            return Ok(None);
        };
        let Some(values) = array_values(&self.root, value)? else {
            return Ok(None);
        };
        Ok(Some(
            values
                .iter()
                .filter_map(|value| project(&self.root, value))
                .collect(),
        ))
    }

    /// Return the set of tag IDs registered in the workspace.
    pub fn defined_tag_ids(&self) -> StoreResult<BTreeSet<String>> {
        let tags = find_list(&self.root, "meta", TAGS)
            .map(|list| array_values(&self.root, list))
            .transpose()?
            .flatten()
            .unwrap_or_default();
        Ok(tags
            .iter()
            .filter_map(|tag| field_string(&self.root, tag, "id"))
            .collect())
    }

    /// Return the explicitly included documents of an existing collection.
    pub fn collection_allow_list(&self, collection_id: &str) -> StoreResult<Option<Vec<String>>> {
        let Some(list) = find_list(&self.root, "setting", COLLECTIONS) else {
            return Ok(None);
        };
        let Some(items) = array_values(&self.root, list)? else {
            return Ok(None);
        };
        let matches = matching_items(&self.root, &items, collection_id);
        Ok(
            merge_collection(&self.root, matches.into_iter().map(|(_, item)| item))
                .map(|record| record.allow_list),
        )
    }

    pub(super) fn edit_workspace_navigation(
        &mut self,
        edit: &NavigationEdit,
        now_ms: i64,
    ) -> StoreResult<Option<Vec<u8>>> {
        let (name, path, id) = match edit {
            NavigationEdit::AddDocToCollection {
                collection_id,
                doc_id,
            } => {
                return self.add_doc_to_collection_allow_list(collection_id, doc_id);
            }
            NavigationEdit::CreateTag(tag) => ("meta", TAGS, &tag.id),
            NavigationEdit::RenameTag { id, .. } | NavigationEdit::DeleteTag(id) => {
                ("meta", TAGS, id)
            }
            NavigationEdit::CreateCollection(collection)
            | NavigationEdit::UpdateCollection(collection) => {
                ("setting", COLLECTIONS, &collection.id)
            }
            NavigationEdit::RenameCollection { id, .. } | NavigationEdit::DeleteCollection(id) => {
                ("setting", COLLECTIONS, id)
            }
        };
        let list = find_list(&self.root, name, path);
        let items = list
            .clone()
            .map(|item| array_values(&self.root, item))
            .transpose()?
            .flatten()
            .unwrap_or_default();
        let matches = matching_items(&self.root, &items, id);
        let operation = match edit {
            NavigationEdit::AddDocToCollection { .. } => return Ok(None),
            NavigationEdit::CreateTag(tag) => ListEdit::Insert(tag_record(tag, now_ms)),
            NavigationEdit::RenameTag { name, .. } => ListEdit::RenameTag(name, now_ms),
            NavigationEdit::CreateCollection(collection) => {
                ListEdit::Insert(collection_record(collection))
            }
            NavigationEdit::RenameCollection { name, .. } => {
                if let [(_, item)] = matches.as_slice()
                    && field_string(&self.root, item, "name").as_deref() == Some(name)
                {
                    return Ok(None);
                }
                let Some(value) =
                    self.replace_collection(&matches, CollectionChange::Rename(name), now_ms)?
                else {
                    return Ok(None);
                };
                ListEdit::Replace(value)
            }
            NavigationEdit::UpdateCollection(collection) => {
                if let [(_, item)] = matches.as_slice()
                    && let Some(merged) = merge_collection(&self.root, [*item])
                    && read_collection(&self.root, item, merged.allow_list).as_ref()
                        == Some(collection)
                {
                    return Ok(None);
                }
                let change = CollectionChange::Update(collection);
                let Some(value) = self.replace_collection(&matches, change, now_ms)? else {
                    return Ok(None);
                };
                ListEdit::Replace(value)
            }
            NavigationEdit::DeleteTag(_) | NavigationEdit::DeleteCollection(_) => ListEdit::Remove,
        };
        let pages = match edit {
            NavigationEdit::DeleteTag(id) => tag_memberships(&self.root, id)?,
            _ => Vec::new(),
        };
        let changed = match &operation {
            ListEdit::Insert(_) => matches.is_empty(),
            ListEdit::RenameTag(value, _) => matches.first().is_some_and(|(_, previous)| {
                field_string(&self.root, previous, "value").as_deref() != Some(value)
            }),
            ListEdit::Replace(_) | ListEdit::Remove => !matches.is_empty(),
        };
        if !changed && pages.is_empty() {
            return Ok(None);
        }
        self.with_tx(|root| {
            if changed {
                edit_list(root, name, path, list, &matches, operation)?;
            }
            for page in pages {
                page.apply(root)?;
            }
            Ok(())
        })
    }

    /// Merge the records of one collection into one record with `change` and a newer
    /// `updateDate`, so that a concurrent replica keeps the newest change.
    fn replace_collection(
        &self,
        matches: &[(usize, &SessionReadValue)],
        change: CollectionChange<'_>,
        now_ms: i64,
    ) -> StoreResult<Option<SessionValue>> {
        let Some(record) = merge_collection(&self.root, matches.iter().map(|(_, item)| *item))
        else {
            return Ok(None);
        };
        let next_date = now_ms.max(record.update_date.map_or(1, |date| date.saturating_add(1)));
        record
            .into_value(&self.root, Some((change, next_date)))
            .map(Some)
    }

    /// Validate and apply `tag_ids` (`meta.pages[doc].tags`) and `collection_id`
    /// (`setting.collections[id].allowList`) atomically in a single transaction, matching
    /// `0.27.5` `ImportClipperService` (`import.ts:173-193, 339-355`).
    ///
    /// When `require_destinations_exist` is `true`, returns `Err(StoreError::InvalidProtocol)`
    /// without mutating the document if any requested tag ID or `collection_id` is absent.
    pub fn apply_share_destinations(
        &mut self,
        page_id: &str,
        tag_ids: &[String],
        collection_id: Option<&str>,
        require_destinations_exist: bool,
    ) -> StoreResult<Option<Vec<u8>>> {
        let dedup_tags: Vec<String> = {
            let mut seen = BTreeSet::new();
            tag_ids
                .iter()
                .map(|t| t.trim())
                .filter(|t| !t.is_empty() && seen.insert((*t).to_string()))
                .map(str::to_string)
                .collect()
        };
        let clean_col = collection_id.map(str::trim).filter(|c| !c.is_empty());
        if dedup_tags.is_empty() && clean_col.is_none() {
            return Ok(None);
        }

        let defined_tags = if dedup_tags.is_empty() {
            BTreeSet::new()
        } else {
            self.defined_tag_ids()?
        };
        if require_destinations_exist {
            for tag_id in &dedup_tags {
                if !defined_tags.contains(tag_id) {
                    return Err(StoreError::InvalidProtocol(format!(
                        "destination-not-found: missing tag {tag_id:?}"
                    )));
                }
            }
        }

        let list = clean_col.and_then(|_| find_list(&self.root, "setting", COLLECTIONS));
        let items = list
            .clone()
            .map(|list| array_values(&self.root, list))
            .transpose()?
            .flatten()
            .unwrap_or_default();
        let matches = clean_col.map_or_else(Vec::new, |id| matching_items(&self.root, &items, id));
        if let Some(col_id) = clean_col
            && matches.is_empty()
            && require_destinations_exist
        {
            return Err(StoreError::InvalidProtocol(format!(
                "destination-not-found: missing collection {col_id:?}"
            )));
        }
        let col_mutation = collection_with_added_member(&self.root, &matches, page_id)?;

        let Some(page_target) = self
            .find_page_map_target(page_id)?
            .filter(|_| !page_id.is_empty())
        else {
            return Err(StoreError::DocNotFound(page_id.to_string()));
        };
        let stored_tags = if dedup_tags.is_empty() {
            None
        } else {
            self.root
                .get_map_value(&page_target, "tags")
                .map_err(y_error)?
        };
        let shared_tags = match &stored_tags {
            Some(SessionReadValue::Array(id)) => {
                self.read_page_tags(SessionReadValue::Array(id.clone()))?
            }
            _ => Vec::new(),
        };
        let mut existing_tags: BTreeSet<_> = shared_tags.iter().map(String::as_str).collect();
        if let Some(SessionReadValue::Any(Any::Array(values))) = &stored_tags {
            existing_tags.extend(values.iter().filter_map(|value| match value {
                Any::String(tag) => Some(tag.as_str()),
                _ => None,
            }));
        }
        let tags_to_append = dedup_tags
            .into_iter()
            .filter(|id| !existing_tags.contains(id.as_str()) && defined_tags.contains(id))
            .collect::<Vec<_>>();

        if tags_to_append.is_empty() && col_mutation.is_none() {
            return Ok(None);
        }

        self.with_tx(|root| {
            if !tags_to_append.is_empty() {
                let added = tags_to_append.into_iter().map(Any::String);
                match stored_tags {
                    Some(SessionReadValue::Array(id)) => root.array_push(
                        &TypeTarget::Identity(id),
                        added.map(SessionValue::Any).collect(),
                    ),
                    Some(SessionReadValue::Any(Any::Array(mut tags))) => {
                        tags.extend(added);
                        root.map_set(
                            &page_target,
                            "tags".into(),
                            SessionValue::Any(Any::Array(tags)),
                        )
                    }
                    _ => root.map_set(
                        &page_target,
                        "tags".into(),
                        SessionValue::Array(added.map(SessionValue::Any).collect()),
                    ),
                }
                .map_err(y_error)?;
            }
            if let Some(mutation) = col_mutation {
                edit_list(
                    root,
                    "setting",
                    COLLECTIONS,
                    list,
                    &matches,
                    ListEdit::Replace(mutation),
                )?;
            }
            Ok(())
        })
    }
}

fn matching_items<'a>(
    root: &DocSession<()>,
    items: &'a [SessionReadValue],
    id: &str,
) -> Vec<(usize, &'a SessionReadValue)> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| field_string(root, item, "id").as_deref() == Some(id))
        .collect()
}

/// Project one collection record with its merged `allowList`.
fn read_collection(
    root: &DocSession<()>,
    item: &SessionReadValue,
    allow_list: Vec<String>,
) -> Option<WorkspaceCollection> {
    let filters = field(root, item, "rules")
        .and_then(|rules| field(root, &rules, "filters"))
        .and_then(|filters| array_values(root, filters).ok().flatten())
        .unwrap_or_default()
        .iter()
        .map(|filter| CollectionFilter {
            kind: field_string(root, filter, "type").unwrap_or_default(),
            key: field_string(root, filter, "key").unwrap_or_default(),
            method: field_string(root, filter, "method").unwrap_or_default(),
            value: field_string(root, filter, "value"),
        })
        .collect();
    Some(WorkspaceCollection {
        id: field_string(root, item, "id")?,
        name: field_string(root, item, "name")
            .or_else(|| field_string(root, item, "title"))
            .unwrap_or_default(),
        allow_list,
        filters,
    })
}

fn y_error(error: impl std::fmt::Display) -> StoreError {
    StoreError::YOcto(error.to_string())
}

fn field(root: &DocSession<()>, entry: &SessionReadValue, key: &str) -> Option<SessionReadValue> {
    match entry {
        SessionReadValue::Map(id) => root
            .get_map_value(&TypeTarget::Identity(id.clone()), key)
            .ok()
            .flatten(),
        SessionReadValue::Any(Any::Object(values)) => {
            values.get(key).cloned().map(SessionReadValue::Any)
        }
        _ => None,
    }
}

fn as_string(value: SessionReadValue) -> Option<String> {
    match value {
        SessionReadValue::Any(Any::String(value)) => Some(value),
        _ => None,
    }
}

fn field_string(root: &DocSession<()>, entry: &SessionReadValue, key: &str) -> Option<String> {
    as_string(field(root, entry, key)?)
}

fn read_tag(root: &DocSession<()>, item: &SessionReadValue) -> Option<WorkspaceTag> {
    Some(WorkspaceTag {
        id: field_string(root, item, "id")?,
        name: field_string(root, item, "value")?,
        color: field_string(root, item, "color").unwrap_or_default(),
    })
}

fn find_list(root: &DocSession<()>, name: &str, path: &[&str]) -> Option<SessionReadValue> {
    let (first, rest) = path.split_first()?;
    let mut value = root
        .get_map_value(&TypeTarget::Path(TypePath::root(name)), first)
        .ok()??;
    for child in rest {
        value = field(root, &value, child)?;
    }
    Some(value)
}

pub(super) fn array_values(
    root: &DocSession<()>,
    value: SessionReadValue,
) -> StoreResult<Option<Vec<SessionReadValue>>> {
    match value {
        SessionReadValue::Array(id) => root
            .read_array(&TypeTarget::Identity(id))
            .map(Some)
            .map_err(y_error),
        SessionReadValue::Any(Any::Array(values)) => Ok(Some(
            values.into_iter().map(SessionReadValue::Any).collect(),
        )),
        _ => Ok(None),
    }
}

enum TagMembership {
    Array(TypeTarget, Vec<u64>),
    Plain(TypeTarget, Vec<Any>),
}

impl TagMembership {
    fn apply(self, root: &mut DocSession<()>) -> StoreResult<()> {
        match self {
            Self::Array(target, indexes) => {
                for index in indexes.into_iter().rev() {
                    root.array_remove(&target, index, 1).map_err(y_error)?;
                }
            }
            Self::Plain(page, tags) => {
                root.map_set(&page, "tags".into(), SessionValue::Any(Any::Array(tags)))
                    .map_err(y_error)?;
            }
        }
        Ok(())
    }
}

fn tag_memberships(root: &DocSession<()>, tag: &str) -> StoreResult<Vec<TagMembership>> {
    let Ok(pages) = root.read_array(&TypeTarget::Path(TypePath::root("meta").key("pages"))) else {
        return Ok(Vec::new());
    };
    let mut changes = Vec::new();
    for entry in pages {
        let SessionReadValue::Map(id) = entry else {
            continue;
        };
        let page = TypeTarget::Identity(id);
        match root.get_map_value(&page, "tags").map_err(y_error)? {
            Some(SessionReadValue::Array(id)) => {
                let target = TypeTarget::Identity(id);
                let values = root.read_array(&target).map_err(y_error)?;
                let indexes: Vec<_> = values
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, value)| {
                        (as_string(value).as_deref() == Some(tag)).then_some(i as u64)
                    })
                    .collect();
                if !indexes.is_empty() {
                    changes.push(TagMembership::Array(target, indexes));
                }
            }
            Some(SessionReadValue::Any(Any::Array(mut tags))) => {
                let len = tags.len();
                tags.retain(|value| !matches!(value, Any::String(id) if id == tag));
                if tags.len() != len {
                    changes.push(TagMembership::Plain(page, tags));
                }
            }
            _ => {}
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::{records::object, *};
    use crate::workspace_db::WorkspaceDb;

    #[test]
    fn navigation_list_presence_matches_reads_before_and_after_migration() -> StoreResult<()> {
        fn check(doc: &WorkspaceRootDoc, count: Option<usize>) -> StoreResult<()> {
            assert_eq!(doc.has_navigation_tags(), count.is_some());
            assert_eq!(doc.has_navigation_collections(), count.is_some());
            assert_eq!(doc.navigation_tags()?.map(|tags| tags.len()), count);
            assert_eq!(doc.navigation_collections()?.map(|rows| rows.len()), count);
            Ok(())
        }

        let row = object([
            ("id", Any::String("entry".into())),
            ("name", Any::String("Entry".into())),
            ("value", Any::String("Entry".into())),
        ]);
        let mut doc = WorkspaceRootDoc::new("ws", 1);
        check(&doc, None)?;
        for (value, count) in [
            (Any::True, None),
            (Any::Array(Vec::new()), Some(0)),
            (Any::Array(vec![row]), Some(1)),
        ] {
            doc.with_tx(|root| {
                let meta = TypeTarget::from(
                    root.ensure_root("meta", y_octo::YTypeKind::Map)
                        .map_err(y_error)?,
                );
                let setting = TypeTarget::from(
                    root.ensure_root("setting", y_octo::YTypeKind::Map)
                        .map_err(y_error)?,
                );
                let properties = object([("tags", object([("options", value.clone())]))]);
                root.map_set(&meta, "properties".into(), SessionValue::Any(properties))
                    .map_err(y_error)?;
                root.map_set(&setting, "collections".into(), SessionValue::Any(value))
                    .map_err(y_error)?;
                Ok(())
            })?;
            check(&doc, count)?;
        }

        assert!(doc.migrate_navigation_lists()?.is_some());
        check(&doc, Some(1))?;
        let mut peer = WorkspaceRootDoc::from_update_v1("ws", 2, &doc.encode_update_v1()?)?;
        for (name, path) in [
            (
                "meta",
                TypePath::root("meta")
                    .key("properties")
                    .key("tags")
                    .key("options"),
            ),
            ("setting", TypePath::root("setting").key("collections")),
        ] {
            let target = TypeTarget::Path(path);
            let update = peer
                .with_tx(|root| root.array_remove(&target, 0, 1).map(drop).map_err(y_error))?
                .ok_or_else(|| y_error(format!("no update for {name}")))?;
            doc.apply_remote_update(&update)?;
        }
        check(&doc, Some(0))
    }

    #[test]
    fn navigation_tag_sort_date_uses_update_then_creation_for_legacy_records() {
        let mut db = WorkspaceDb::new("space", "user", 1);
        db.initialize_meta().expect("workspace root");
        db.root
            .with_tx(|root| {
                let entries = [
                    ("updated", Any::Integer(70)),
                    ("created", Any::Null),
                    ("undated", Any::Null),
                ]
                .into_iter()
                .map(|(id, update)| {
                    object([
                        ("id", Any::String(id.into())),
                        ("value", Any::String(id.into())),
                        (
                            "createDate",
                            if id == "undated" {
                                Any::Null
                            } else {
                                Any::Integer(42)
                            },
                        ),
                        ("updateDate", update),
                    ])
                })
                .collect();
                let properties = object([("tags", object([("options", Any::Array(entries))]))]);
                root.map_set(
                    &TypeTarget::Path(TypePath::root("meta")),
                    "properties".into(),
                    SessionValue::Any(properties),
                )
                .map(drop)
                .map_err(y_error)
            })
            .expect("legacy tags");

        let dates: Vec<_> = db
            .root()
            .navigation_tags_with_sort_dates()
            .expect("read tags")
            .expect("tag list")
            .into_iter()
            .map(|(tag, date)| (tag.id, date))
            .collect();
        assert_eq!(
            dates,
            [
                ("updated".into(), Some(70)),
                ("created".into(), Some(42)),
                ("undated".into(), None)
            ]
        );
    }

    #[test]
    fn navigation_tag_edits_keep_legacy_options_and_unrelated_properties() {
        let mut db = WorkspaceDb::new("space", "user", 1);
        db.initialize_meta().expect("workspace root");
        let root = &mut db.root;
        root.with_tx(|root| {
            let meta = TypeTarget::Path(TypePath::root("meta"));
            let legacy_tag = object([
                ("id", Any::String("old".into())),
                ("value", Any::String("Existing".into())),
                ("color", Any::String("#aa3377".into())),
            ]);
            let props = object([
                ("legacySetting", Any::True),
                ("tags", object([("options", Any::Array(vec![legacy_tag]))])),
            ]);
            root.map_set(&meta, "properties".into(), SessionValue::Any(props))
                .map(drop)
                .map_err(y_error)
        })
        .expect("legacy properties");
        let added = NavigationEdit::CreateTag(WorkspaceTag {
            id: "new".into(),
            name: "New".into(),
            color: "#1e96eb".into(),
        });
        assert!(
            db.edit_navigation(&added, 10)
                .expect("create tag")
                .is_some()
        );
        assert_eq!(
            db.root().defined_tag_ids().expect("tag IDs"),
            BTreeSet::from(["new".into(), "old".into()])
        );
        assert!(
            db.edit_navigation(&NavigationEdit::DeleteTag("new".into()), 20)
                .expect("delete tag")
                .is_some()
        );
        let expected = db.root().navigation_tags().expect("read root tags");
        let stored = db.root().encode_update_v1().expect("encode root");
        let reopened = WorkspaceDb::from_root_update_v1("space", "user", 2, &stored, &[])
            .expect("open root from storage");
        assert_eq!(
            reopened
                .root()
                .navigation_tags()
                .expect("reopen definitions"),
            expected
        );
        let value = reopened
            .root()
            .root
            .get_map_value(&TypeTarget::Path(TypePath::root("meta")), "properties")
            .expect("read root properties")
            .expect("properties exist");
        assert!(matches!(
            field(&reopened.root().root, &value, "legacySetting"),
            Some(SessionReadValue::Any(Any::True))
        ));
        assert!(reopened.pending_updates().is_empty());
    }

    #[test]
    fn sharing_migrates_legacy_collections_without_losing_fields() {
        use crate::workspace_db::PageIdSource;

        for plain_list in [false, true] {
            let mut doc = WorkspaceRootDoc::new("legacy", 910);
            doc.initialize_meta().expect("initialize workspace");
            doc.create_page(PageIdSource::Explicit("page-one"), "First", 1)
                .expect("create document");
            doc.with_tx(|root| {
                let setting = TypeTarget::from(
                    root.ensure_root("setting", y_octo::YTypeKind::Map)
                        .map_err(y_error)?,
                );
                let entry = object([
                    ("id", Any::String("c".into())),
                    ("name", Any::String("Legacy".into())),
                    ("custom", Any::String("preserved".into())),
                    ("allowList", Any::Array(vec![Any::String("old".into())])),
                ]);
                let value = if plain_list {
                    SessionValue::Any(Any::Array(vec![entry, Any::Null]))
                } else {
                    SessionValue::Array(vec![SessionValue::Any(entry)])
                };
                root.map_set(&setting, "collections".into(), value)
                    .map(drop)
                    .map_err(y_error)
            })
            .expect("store legacy collection");

            assert!(
                doc.apply_share_destinations("page-one", &[], Some("c"), true)
                    .expect("share document")
                    .is_some()
            );
            let list = find_list(&doc.root, "setting", COLLECTIONS).expect("collection list");
            let rows = array_values(&doc.root, list)
                .expect("read list")
                .expect("array");
            assert!(matches!(
                rows.first(),
                Some(SessionReadValue::Any(Any::Object(_)))
            ));
            if plain_list {
                assert!(matches!(&rows[1..], [SessionReadValue::Any(Any::Null)]));
            } else {
                assert_eq!(rows.len(), 1);
            }
            let row = &rows[0];
            assert_eq!(
                field_string(&doc.root, row, "custom").as_deref(),
                Some("preserved")
            );
            assert!(matches!(
                field(&doc.root, row, "allowList"),
                Some(SessionReadValue::Any(Any::Array(_)))
            ));
            assert_eq!(
                doc.collection_allow_list("c").expect("allow list"),
                Some(vec!["old".into(), "page-one".into()])
            );
        }
    }

    fn assert_plain_collection_rows(doc: &WorkspaceRootDoc, dates: &[Option<i64>]) {
        let rows = doc
            .root
            .read_array(&TypeTarget::Path(
                TypePath::root("setting").key("collections"),
            ))
            .expect("read collection array");
        assert_eq!(rows.len(), dates.len());
        for (row, date) in rows.iter().zip(dates) {
            let SessionReadValue::Any(Any::Object(fields)) = row else {
                panic!("expected a plain collection object, got {row:?}");
            };
            assert_eq!(fields.get("id"), Some(&Any::String("c".into())));
            assert!(matches!(fields.get("name"), Some(Any::String(_))));
            assert!(matches!(fields.get("allowList"), Some(Any::Array(_))));
            assert!(matches!(fields.get("rules"), Some(Any::Object(rules))
                if matches!(rules.get("filters"), Some(Any::Array(_)))));
            assert_eq!(
                fields.get("updateDate").cloned(),
                date.map(|date| Any::Float64((date as f64).into()))
            );
        }
    }

    #[test]
    fn collection_create_rename_and_share_write_plain_objects() {
        use crate::workspace_db::PageIdSource;

        let mut doc = WorkspaceRootDoc::new("ws", 1);
        doc.initialize_meta().unwrap();
        doc.create_page(PageIdSource::Explicit("page-one"), "First", 1)
            .unwrap();
        doc.define_collection("c", "Original").unwrap();
        assert_plain_collection_rows(&doc, &[None]);

        for (name, update_date) in [("Renamed", 1), ("New name", 2)] {
            doc.edit_workspace_navigation(
                &NavigationEdit::RenameCollection {
                    id: "c".into(),
                    name: name.into(),
                },
                0,
            )
            .unwrap();
            assert_plain_collection_rows(&doc, &[Some(update_date)]);
        }

        doc.apply_share_destinations("page-one", &[], Some("c"), true)
            .unwrap();
        assert_plain_collection_rows(&doc, &[Some(2)]);
        assert_eq!(
            doc.collection_allow_list("c").unwrap(),
            Some(vec!["page-one".into()])
        );
    }

    #[test]
    fn collection_update_writes_javascript_rules_and_keeps_other_fields_after_reopen() {
        let mut doc = WorkspaceRootDoc::new("ws", 1);
        doc.initialize_meta().unwrap();
        // Use the object shape of the JavaScript CollectionStore with two extra fields.
        doc.with_tx(|root| {
            let setting = TypeTarget::from(
                root.ensure_root("setting", y_octo::YTypeKind::Map)
                    .map_err(y_error)?,
            );
            let entry = object([
                ("id", Any::String("c".into())),
                ("name", Any::String("Original".into())),
                ("custom", Any::String("kept".into())),
                (
                    "rules",
                    object([
                        ("filters", Any::Array(vec![])),
                        ("groupBy", Any::String("kept".into())),
                    ]),
                ),
                ("allowList", Any::Array(vec![Any::String("old".into())])),
            ]);
            root.map_set(
                &setting,
                "collections".into(),
                SessionValue::Array(vec![SessionValue::Any(entry)]),
            )
            .map(drop)
            .map_err(y_error)
        })
        .unwrap();
        let filter = |key: &str, method: &str, value: Option<&str>| CollectionFilter {
            kind: "system".into(),
            key: key.into(),
            method: method.into(),
            value: value.map(Into::into),
        };
        let updated = WorkspaceCollection {
            id: "c".into(),
            name: "Edited".into(),
            allow_list: vec!["page-two".into(), "page-one".into()],
            filters: vec![
                filter("tags", "include-any-of", Some("t1,t2")),
                filter("docPrimaryMode", "is", Some("edgeless")),
                filter("tags", "is-not-empty", None),
            ],
        };
        let edit = NavigationEdit::UpdateCollection(updated.clone());
        assert!(doc.edit_workspace_navigation(&edit, 5).unwrap().is_some());
        assert!(doc.edit_workspace_navigation(&edit, 6).unwrap().is_none());
        assert_plain_collection_rows(&doc, &[Some(5)]);

        let cold =
            WorkspaceRootDoc::from_update_v1("ws", 2, &doc.encode_update_v1().unwrap()).unwrap();
        assert_eq!(
            cold.navigation_collections().unwrap().unwrap(),
            std::slice::from_ref(&updated)
        );
        let rows = cold
            .root
            .read_array(&TypeTarget::Path(
                TypePath::root("setting").key("collections"),
            ))
            .unwrap();
        let [SessionReadValue::Any(Any::Object(fields))] = rows.as_slice() else {
            panic!("expected one plain collection object, got {rows:?}");
        };
        assert_eq!(fields.get("custom"), Some(&Any::String("kept".into())));
        let Some(Any::Object(rules)) = fields.get("rules") else {
            panic!("expected a rules object");
        };
        assert_eq!(rules.get("groupBy"), Some(&Any::String("kept".into())));
        let Some(Any::Array(filters)) = rules.get("filters") else {
            panic!("expected a filter array");
        };
        let keys: Vec<Vec<&str>> = filters
            .iter()
            .map(|filter| {
                let Any::Object(filter) = filter else {
                    panic!("expected a filter object");
                };
                let mut keys: Vec<_> = filter.keys().map(String::as_str).collect();
                keys.sort_unstable();
                keys
            })
            .collect();
        assert_eq!(
            keys,
            [
                vec!["key", "method", "type", "value"],
                vec!["key", "method", "type", "value"],
                vec!["key", "method", "type"],
            ]
        );
        // A removed member stays removed, because the update replaces `allowList`.
        assert_eq!(
            cold.collection_allow_list("c").unwrap(),
            Some(updated.allow_list)
        );
    }

    #[test]
    fn concurrent_collection_rename_and_share_merge_after_reopen() {
        use crate::workspace_db::PageIdSource;

        let mut seed = WorkspaceRootDoc::new("ws", 1);
        seed.initialize_meta().unwrap();
        seed.create_page(PageIdSource::Explicit("page-one"), "First", 1)
            .unwrap();
        // Use the object shape written by the JavaScript CollectionStore.
        seed.with_tx(|root| {
            let setting = TypeTarget::from(
                root.ensure_root("setting", y_octo::YTypeKind::Map)
                    .map_err(y_error)?,
            );
            let entry = object([
                ("id", Any::String("c".into())),
                ("name", Any::String("Original".into())),
                ("rules", object([("filters", Any::Array(vec![]))])),
                ("allowList", Any::Array(vec![])),
            ]);
            root.map_set(
                &setting,
                "collections".into(),
                SessionValue::Array(vec![SessionValue::Any(entry)]),
            )
            .map(drop)
            .map_err(y_error)
        })
        .unwrap();
        let initial = seed.encode_update_v1().unwrap();

        for (client_a, client_b) in [(2, 3), (3, 2)] {
            let mut a = WorkspaceRootDoc::from_update_v1("ws", client_a, &initial).unwrap();
            let mut b = WorkspaceRootDoc::from_update_v1("ws", client_b, &initial).unwrap();
            let rename = a
                .edit_workspace_navigation(
                    &NavigationEdit::RenameCollection {
                        id: "c".into(),
                        name: "Renamed".into(),
                    },
                    2,
                )
                .unwrap()
                .unwrap();
            let share = b
                .apply_share_destinations("page-one", &[], Some("c"), true)
                .unwrap()
                .unwrap();
            assert_plain_collection_rows(&a, &[Some(2)]);
            assert_plain_collection_rows(&b, &[None]);
            a.apply_remote_update(&share).unwrap();
            b.apply_remote_update(&rename).unwrap();

            let mut merged_order = None;
            for replica in [a, b] {
                let cold =
                    WorkspaceRootDoc::from_update_v1("ws", 4, &replica.encode_update_v1().unwrap())
                        .unwrap();
                assert_eq!(
                    cold.navigation_collections().unwrap().unwrap(),
                    [WorkspaceCollection {
                        id: "c".into(),
                        name: "Renamed".into(),
                        allow_list: vec!["page-one".into()],
                        filters: vec![],
                    }]
                );
                assert_eq!(
                    cold.collection_allow_list("c").unwrap(),
                    Some(vec!["page-one".into()])
                );

                let rows = cold
                    .root
                    .read_array(&TypeTarget::Path(
                        TypePath::root("setting").key("collections"),
                    ))
                    .unwrap();
                let dates = if field(&cold.root, &rows[0], "updateDate").is_some() {
                    [Some(2), None]
                } else {
                    [None, Some(2)]
                };
                assert_plain_collection_rows(&cold, &dates);
                assert_eq!(*merged_order.get_or_insert(dates), dates);
            }
        }
    }
}

#[cfg(test)]
mod concurrent_edit_tests;
