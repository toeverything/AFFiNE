//! Tag and collection mutations, legacy seeding, and collection rule projection.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_client::{
    ClientError, ClientResult,
    domain::{CollectionRule, FilterParams, FilterRule, FilterScope, tag_color::default_tag_color},
};
use affine_store::{
    StoreResult,
    workspace_db::{
        CollectionFilter, NavigationEdit, WorkspaceCollection, WorkspaceRootDoc, WorkspaceTag,
    },
};
use blocksuite_playground_doc::try_random_client_id;
use ui_tokens::LIGHT_THEME;

use super::{
    DesktopCollection, DesktopDocStore, NavigationSnapshot, resolve_tag_dot_color, single_tag,
};

impl DesktopDocStore {
    /// The stored form of a collection, as the collection editor edits it.
    pub(crate) fn collection_record(&self, id: &str) -> Option<WorkspaceCollection> {
        self.collections
            .iter()
            .find(|collection| collection.id == id)
            .map(store_collection)
    }

    /// Replace the name, documents, and filters of a collection.
    pub(crate) fn update_collection(&mut self, collection: WorkspaceCollection) -> bool {
        self.edit_navigation(NavigationEdit::UpdateCollection(collection))
    }

    /// Add a document to a collection. Return `Ok(false)` if the collection no longer exists.
    pub(crate) fn add_doc_to_collection(
        &mut self,
        collection_id: &str,
        doc_id: &str,
    ) -> ClientResult<bool> {
        if self.is_readonly_sqlite() {
            return Err(ClientError::Store("The workspace is read-only.".into()));
        }
        let edit = NavigationEdit::AddDocToCollection {
            collection_id: collection_id.to_owned(),
            doc_id: doc_id.to_owned(),
        };
        let included = |root: &WorkspaceRootDoc| match root.collection_allow_list(collection_id)? {
            Some(ids) if ids.iter().any(|id| id == doc_id) => Ok(true),
            Some(_) => Err(ClientError::Store(
                "The collection did not accept the document.".into(),
            )),
            None => Ok(false),
        };
        let now = self.writer_now();
        let accepted = match self.with_session_mirroring(now, |session| {
            if session.edit_workspace_navigation(&edit, now)? {
                return Ok(true);
            }
            let directory = session.directory().lock_directory();
            included(directory.db().root())
        }) {
            Some(result) => {
                let (accepted, mirrors) = result?;
                if accepted {
                    self.apply_directory_mirrors_with_full_fallback(mirrors, now);
                }
                accepted
            }
            None => {
                let db = self.directory.db_mut();
                if db.root().has_navigation_collections() {
                    db.edit_navigation(&edit, now)?.is_some() || included(db.root())?
                } else {
                    self.collections.iter().any(|slot| slot.id == collection_id)
                }
            }
        };
        if accepted {
            self.touch_collection_member(collection_id, doc_id);
        }
        Ok(accepted)
    }

    fn touch_collection_member(&mut self, collection_id: &str, doc_id: &str) {
        let Some(collection) = self
            .collections
            .iter_mut()
            .find(|slot| slot.id == collection_id)
        else {
            return;
        };
        if let Some(members) = collection.rules.iter_mut().find_map(|rule| match rule {
            CollectionRule::IncludeDocIds(members) => Some(members),
            _ => None,
        }) {
            if members.iter().any(|id| id == doc_id) {
                return;
            }
            members.push(doc_id.to_owned());
        } else {
            collection
                .rules
                .push(CollectionRule::IncludeDocIds(vec![doc_id.to_owned()]));
        }
        self.touch_meta();
    }

    pub(crate) fn next_default_tag_color(&self) -> &'static str {
        default_tag_color(self.views().tags.len())
    }

    pub(crate) fn create_tag(&mut self, name: &str) -> bool {
        let color = self.next_default_tag_color();
        self.create_tag_with_color(name, color).is_some()
    }

    pub(crate) fn create_tag_with_color(&mut self, name: &str, color: &str) -> Option<String> {
        let id = format!("tag-{:x}", try_random_client_id().ok()?);
        self.edit_navigation(NavigationEdit::CreateTag(WorkspaceTag {
            id: id.clone(),
            name: name.to_owned(),
            color: color.to_owned(),
        }))
        .then_some(id)
    }

    pub(crate) fn rename_tag(&mut self, id: &str, name: &str) -> bool {
        self.edit_navigation(NavigationEdit::RenameTag {
            id: id.into(),
            name: name.into(),
        })
    }

    /// Edit the name in the workspace root and retain the color locally until the root can edit it.
    pub(crate) fn edit_tag(&mut self, id: &str, name: &str, color: Option<&str>) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let views = self.views();
        let Some(tag) = views.tag(id) else {
            return false;
        };
        if tag.definition.name != name && !self.rename_tag(id, name) {
            return false;
        }
        if let Some(color) = color {
            let legacy_rgb = self.tag_colors.get(id).unwrap_or(&Self::FALLBACK_TAG_RGB);
            let ws_id = &self.workspaces[self.active_workspace_idx].id;
            let projection = if let Some(p) = self.derived.navigation.get_mut(ws_id.as_str()) {
                p
            } else {
                self.derived.navigation.entry(ws_id.clone()).or_default()
            };
            let projected = projection
                .tags
                .as_mut()
                .and_then(|tags| tags.iter_mut().find(|tag| tag.id == id));
            let (_, local) = projection
                .local_tag_colors
                .entry(id.into())
                .or_insert_with(|| {
                    let original = projected
                        .as_deref()
                        .map_or_else(|| format!("#{legacy_rgb:06x}"), |tag| tag.color.clone());
                    (original, String::new())
                });
            color.clone_into(local);
            if let Some(tag) = projected {
                color.clone_into(&mut tag.color);
                self.tag_colors
                    .insert(id.into(), resolve_tag_dot_color(color, &LIGHT_THEME));
            }
            self.touch_meta();
        }
        true
    }

    pub(crate) fn delete_tags(&mut self, ids: &[String]) -> bool {
        ids.iter()
            .fold(false, |changed, id| self.delete_tag(id) || changed)
    }

    pub(crate) fn delete_tag(&mut self, id: &str) -> bool {
        self.edit_navigation(NavigationEdit::DeleteTag(id.to_owned()))
    }

    pub(crate) fn create_collection(&mut self, name: &str) -> bool {
        self.create_collection_returning_id(name).is_some()
    }

    pub(crate) fn create_collection_returning_id(&mut self, name: &str) -> Option<String> {
        self.create_filtered_collection(name, Vec::new())
    }

    /// Create a collection with `filters` in one write and return its ID.
    fn create_filtered_collection(
        &mut self,
        name: &str,
        filters: Vec<CollectionFilter>,
    ) -> Option<String> {
        let id = format!("col-{:x}", try_random_client_id().ok()?);
        self.edit_navigation(NavigationEdit::CreateCollection(WorkspaceCollection {
            id: id.clone(),
            name: name.to_owned(),
            allow_list: Vec::new(),
            filters,
        }))
        .then_some(id)
    }

    /// `Save` of the `All Docs` filters: create the collection `name` with `filters` and pin it.
    /// A failed pin deletes the new collection again, so that a retry leaves one collection.
    /// Returns the ID of the pinned collection.
    pub(crate) fn save_filters_as_collection(
        &mut self,
        name: &str,
        filters: Vec<CollectionFilter>,
    ) -> Option<String> {
        let name = name.trim();
        if name.is_empty() || self.is_readonly_sqlite() {
            return None;
        }
        let id = self.create_filtered_collection(name, filters)?;
        if self.pin_collection_in_db(&id) {
            return Some(id);
        }
        self.delete_collection(&id);
        None
    }

    pub(crate) fn rename_collection(&mut self, id: &str, name: &str) -> bool {
        self.edit_navigation(NavigationEdit::RenameCollection {
            id: id.into(),
            name: name.into(),
        })
    }

    pub(crate) fn delete_collection(&mut self, id: &str) -> bool {
        self.edit_navigation(NavigationEdit::DeleteCollection(id.to_owned()))
    }

    pub(crate) fn delete_collections(&mut self, ids: &[String]) -> bool {
        ids.iter()
            .fold(false, |changed, id| self.delete_collection(id) || changed)
    }

    pub(super) fn edit_navigation(&mut self, edit: NavigationEdit) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let now = self.writer_now();
        let colors = self.tag_colors.clone();
        let collections = match &edit {
            NavigationEdit::CreateCollection(_)
            | NavigationEdit::RenameCollection { .. }
            | NavigationEdit::UpdateCollection(_)
            | NavigationEdit::DeleteCollection(_) => Some(std::mem::take(&mut self.collections)),
            _ => None,
        };
        let legacy_collections = collections.as_deref().unwrap_or_default();
        let result = match self.with_session_mirroring(now, |session| {
            let seeds = {
                let dir = session.directory().lock_directory();
                legacy_definitions(dir.db().root(), &edit, &colors, legacy_collections)?
            };
            let (seeded, updated) = apply_navigation_edits(&seeds, &edit, |edit| {
                session.edit_workspace_navigation(edit, now)
            });
            let snapshot = (seeded || updated).then(|| {
                let dir = session.directory().lock_directory();
                NavigationSnapshot::read(dir.db().root())
            });
            Ok((updated, snapshot))
        }) {
            Some(Ok(((updated, snapshot), mirrors))) => {
                if snapshot.is_some() {
                    self.apply_directory_mirrors_with_full_fallback(mirrors, now);
                }
                Some((updated, snapshot))
            }
            Some(Err(_)) => None,
            None => {
                let db = self.directory.db_mut();
                legacy_definitions(db.root(), &edit, &colors, legacy_collections)
                    .ok()
                    .map(|seeds| {
                        let (seeded, updated) = apply_navigation_edits(&seeds, &edit, |edit| {
                            db.edit_navigation(edit, now).map(|update| update.is_some())
                        });
                        let snapshot =
                            (seeded || updated).then(|| NavigationSnapshot::read(db.root()));
                        (updated, snapshot)
                    })
            }
        };
        if let Some(collections) = collections {
            self.collections = collections;
        }
        let Some((updated, Some(snapshot))) = result else {
            return false;
        };
        if updated && let NavigationEdit::DeleteTag(id) = edit {
            for doc in self.docs.values_mut() {
                doc.meta.tags.retain(|tag| tag != &id);
            }
        }
        self.project_navigation(snapshot);
        self.touch_meta();
        updated
    }
}

fn apply_navigation_edits<E>(
    seeds: &[NavigationEdit],
    edit: &NavigationEdit,
    mut apply: impl FnMut(&NavigationEdit) -> Result<bool, E>,
) -> (bool, bool) {
    let mut seeded = false;
    for seed in seeds {
        match apply(seed) {
            Ok(changed) => seeded |= changed,
            Err(_) => return (seeded, false),
        }
    }
    (seeded, apply(edit).unwrap_or(false))
}

// Keep each tag that a page uses, including tags on trashed pages, before the first tag edit.
fn legacy_definitions(
    root: &WorkspaceRootDoc,
    edit: &NavigationEdit,
    colors: &BTreeMap<String, u32>,
    collections: &[DesktopCollection],
) -> StoreResult<Vec<NavigationEdit>> {
    match edit {
        NavigationEdit::CreateTag(_)
        | NavigationEdit::RenameTag { .. }
        | NavigationEdit::DeleteTag(_)
            if !root.has_navigation_tags() =>
        {
            let ids: BTreeSet<_> = root
                .list_pages()?
                .into_iter()
                .flat_map(|page| page.tags)
                .collect();
            Ok(ids
                .into_iter()
                .map(|id| {
                    let rgb = colors
                        .get(&id)
                        .copied()
                        .unwrap_or(DesktopDocStore::FALLBACK_TAG_RGB);
                    NavigationEdit::CreateTag(WorkspaceTag {
                        name: id.clone(),
                        id,
                        color: format!("#{rgb:06x}"),
                    })
                })
                .collect())
        }
        NavigationEdit::CreateCollection(_)
        | NavigationEdit::RenameCollection { .. }
        | NavigationEdit::UpdateCollection(_)
        | NavigationEdit::DeleteCollection(_)
            if !root.has_navigation_collections() =>
        {
            Ok(collections
                .iter()
                .map(|collection| NavigationEdit::CreateCollection(store_collection(collection)))
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

pub(super) fn project_collection(
    collection: WorkspaceCollection,
    scope: &Arc<FilterScope>,
) -> DesktopCollection {
    let mut rules: Vec<_> = collection
        .filters
        .into_iter()
        .map(|filter| {
            // Keep the raw tag rule and the mode rule that the desktop seeds.
            let simple = match (&*filter.kind, &*filter.key, &*filter.method, &filter.value) {
                ("system", "tags", "include-all", _) => {
                    single_tag(&filter).map(|tag| CollectionRule::HasTag(tag.to_owned()))
                }
                ("system", "docPrimaryMode", "is", Some(mode)) => {
                    Some(CollectionRule::ModeIs(mode.clone()))
                }
                _ => None,
            };
            simple.unwrap_or_else(|| {
                CollectionRule::Filter(FilterRule::new(
                    FilterParams {
                        kind: filter.kind,
                        key: filter.key,
                        method: filter.method,
                        value: filter.value,
                    },
                    Arc::clone(scope),
                ))
            })
        })
        .collect();
    if !collection.allow_list.is_empty() {
        rules.push(CollectionRule::IncludeDocIds(collection.allow_list));
    }
    DesktopCollection {
        id: collection.id,
        name: collection.name,
        rules,
    }
}

fn store_collection(collection: &DesktopCollection) -> WorkspaceCollection {
    let mut allow_list = Vec::new();
    let mut filters = Vec::new();
    for rule in &collection.rules {
        let (key, method, value) = match rule {
            CollectionRule::HasTag(tag) => ("tags", "include-all", tag),
            CollectionRule::ModeIs(mode) => ("docPrimaryMode", "is", mode),
            CollectionRule::TitleContains(title) => ("title", "match", title),
            CollectionRule::IncludeDocIds(ids) => {
                allow_list.extend(ids.iter().cloned());
                continue;
            }
            CollectionRule::Filter(rule) => {
                let params = rule.params().clone();
                filters.push(CollectionFilter {
                    kind: params.kind,
                    key: params.key,
                    method: params.method,
                    value: params.value,
                });
                continue;
            }
        };
        filters.push(CollectionFilter {
            kind: "system".into(),
            key: key.into(),
            method: method.into(),
            value: Some(value.clone()),
        });
    }
    WorkspaceCollection {
        id: collection.id.clone(),
        name: collection.name.clone(),
        allow_list,
        filters,
    }
}
