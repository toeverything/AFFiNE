//! Project the workspace root's tag and collection definitions into the desktop store.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, TryLockError, Weak},
};

use affine_client::{
    ClientError, ClientResult,
    domain::{
        CivilDate, CollectionRule, CompiledFilter, DocFacts, FilterParams, FilterRule, FilterScope,
        LocalCalendar, filters_match, property_table_revisions,
    },
};
use affine_store::{
    StoreResult,
    workspace_db::{
        CollectionFilter, NavigationEdit, WorkspaceCollection, WorkspaceRootDoc, WorkspaceTag,
    },
};
use blocksuite_playground_doc::try_random_client_id;
use ui_tokens::{LIGHT_THEME, ThemeTokens};

use super::{DesktopCollection, DesktopDocMeta, DesktopDocStore, PageWidth, stored_ms};

/// The workspace, writer, and table revisions of the last read of the custom properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PropertiesKey {
    workspace: usize,
    connected: bool,
    revisions: (Option<u64>, Option<u64>),
}

#[derive(Default)]
pub(super) struct NavigationProjection {
    pub(super) tags: Option<BTreeMap<String, WorkspaceTag>>,
    legacy_colors: BTreeMap<String, u32>,
    pub(super) local_tag_colors: HashMap<String, (String, String)>,
}

struct NavigationSnapshot {
    tags: StoreResult<Option<Vec<WorkspaceTag>>>,
    collections: Option<Vec<WorkspaceCollection>>,
    /// Creation dates of the pages, read only when a collection filters by them.
    created: BTreeMap<String, i64>,
}

impl NavigationSnapshot {
    fn read(root: &WorkspaceRootDoc) -> Self {
        let collections = root.navigation_collections().ok().flatten();
        let by_created = collections.iter().flatten().any(|collection| {
            collection
                .filters
                .iter()
                .any(|filter| filter.key == "createdAt" || filter.kind == "property")
        });
        Self {
            tags: root.navigation_tags(),
            collections,
            created: if by_created {
                created_dates(root)
            } else {
                BTreeMap::new()
            },
        }
    }
}

pub(super) fn created_dates(root: &WorkspaceRootDoc) -> BTreeMap<String, i64> {
    root.list_pages()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|page| Some((page.id, stored_ms(page.create_date_ms)?)))
        .collect()
}

impl DesktopDocStore {
    /// Creation timestamps of non-trashed canonical pages in the active workspace root, cached
    /// by `(workspace_id, root_revision)`.
    pub(crate) fn visible_created_dates(&self) -> Arc<HashMap<String, i64>> {
        let workspace_id = self.active_workspace().id.as_str();
        let root = self.directory.db().root();
        let revision = root.revision();
        if let Some(((cached_ws, cached_rev), dates)) = self.derived.created_dates.borrow().as_ref()
            && *cached_rev == revision
            && cached_ws == workspace_id
        {
            return Arc::clone(dates);
        }
        let dates: Arc<HashMap<String, i64>> = Arc::new(
            root.list_pages()
                .unwrap_or_default()
                .into_iter()
                .filter(|page| {
                    !page.trashed
                        && !page.id.is_empty()
                        && !page.id.starts_with("db$")
                        && !page.id.starts_with("userdata$")
                })
                .filter_map(|page| Some((page.id, stored_ms(page.create_date_ms)?)))
                .collect(),
        );
        *self.derived.created_dates.borrow_mut() =
            Some(((workspace_id.to_owned(), revision), Arc::clone(&dates)));
        dates
    }
}

impl DesktopDocStore {
    pub(crate) fn load_navigation(&mut self) {
        self.derived.properties_key.set(None);
        *self.derived.created_dates.get_mut() = None;
        self.project_navigation(NavigationSnapshot::read(self.directory.db().root()));
    }

    pub(super) fn load_connected_navigation(&mut self) {
        self.derived.properties_key.set(None);
        *self.derived.created_dates.get_mut() = None;
        let now = self.writer_now();
        self.derived.session_directory = self
            .with_session(now, |session| {
                Ok(Arc::downgrade(&session.directory().shared_directory()))
            })
            .and_then(Result::ok);
        if let Some(Ok(snapshot)) = self.with_session(now, |session| {
            let dir = session.directory().lock_directory();
            Ok(NavigationSnapshot::read(dir.db().root()))
        }) && self.project_navigation(snapshot)
        {
            self.touch_meta();
        }
    }

    /// Whether a saved collection of the active workspace filters by a custom property.
    pub(super) fn saved_property_filters(&self) -> bool {
        self.collections.iter().flat_map(|c| &c.rules).any(
            |rule| matches!(rule, CollectionRule::Filter(rule) if rule.params().kind == "property"),
        )
    }

    /// The workspace, writer, and table revisions of the last read of the custom properties.
    /// A cache of collection members keys on it together with the metadata revision.
    pub(crate) fn properties_cache_key(&self) -> Option<(usize, bool, Option<u64>, Option<u64>)> {
        self.derived.properties_key.get().map(|key| {
            let (info, values) = key.revisions;
            (key.workspace, key.connected, info, values)
        })
    }

    /// Read the custom properties of the active workspace again when their tables changed.
    /// Without `force`, only a saved collection that filters by a custom property reads them,
    /// so other workspaces read no property table. While another thread holds the directory of
    /// the connected session, the current properties stay until the next read.
    pub(super) fn sync_custom_properties(&self, force: bool) {
        if !force && !self.saved_property_filters() {
            return;
        }
        let connected = self.saves_active_workspace();
        let session = self
            .derived
            .session_directory
            .as_ref()
            .filter(|_| connected)
            .and_then(Weak::upgrade);
        let guard = match session.as_ref().map(|directory| directory.try_lock()) {
            None => None,
            Some(Ok(guard)) => Some(guard),
            Some(Err(TryLockError::Poisoned(error))) => Some(error.into_inner()),
            Some(Err(TryLockError::WouldBlock)) => return,
        };
        let db = guard
            .as_ref()
            .map_or(self.directory.db(), |guard| guard.db());
        let key = PropertiesKey {
            workspace: self.active_workspace_idx,
            connected,
            revisions: property_table_revisions(db),
        };
        if self.derived.properties_key.get() != Some(key) {
            self.derived.properties.replace_workspace(db);
            self.derived.properties_key.set(Some(key));
        }
    }

    fn project_navigation(&mut self, snapshot: NavigationSnapshot) -> bool {
        let workspace = self.active_workspace().id.clone();
        let projection = self.derived.navigation.entry(workspace).or_default();
        let mut changed = false;
        if let Ok(tags) = snapshot.tags {
            let tags = tags.map(|tags| {
                tags.into_iter()
                    .map(|mut tag| {
                        if let Some((original, local)) = projection.local_tag_colors.get(&tag.id) {
                            if tag.color == *original {
                                tag.color.clone_from(local);
                            } else {
                                projection.local_tag_colors.remove(&tag.id);
                            }
                        }
                        (tag.id.clone(), tag)
                    })
                    .collect::<BTreeMap<_, _>>()
            });
            if let Some(tags) = &tags {
                projection
                    .local_tag_colors
                    .retain(|id, _| tags.contains_key(id));
            }
            if projection.tags != tags {
                if projection.tags.is_none() {
                    projection.legacy_colors = std::mem::take(&mut self.tag_colors);
                }
                self.tag_colors = tags.as_ref().map_or_else(
                    || std::mem::take(&mut projection.legacy_colors),
                    |tags: &BTreeMap<String, WorkspaceTag>| {
                        tags.iter()
                            .map(|(id, tag)| {
                                (id.clone(), resolve_tag_color(&tag.color, &LIGHT_THEME))
                            })
                            .collect()
                    },
                );
                projection.tags = tags;
                changed = true;
            }
        }
        if let Some(collections) = snapshot.collections {
            let scope = self.filter_scope(snapshot.created);
            self.collections = collections
                .into_iter()
                .map(|collection| project_collection(collection, &scope))
                .collect();
            changed = true;
        }
        changed
    }

    /// Set the local date that relative collection date filters count from and the zone that
    /// turns document times into local dates, and project the collections of the workspace
    /// root again.
    pub(crate) fn set_calendar(&mut self, today: &str, calendar: LocalCalendar) {
        self.derived.today = CivilDate::parse(today);
        self.derived.calendar = calendar;
        self.load_navigation();
        self.touch_meta();
    }

    pub(super) fn filter_scope(&self, created: BTreeMap<String, i64>) -> Arc<FilterScope> {
        let tags = self
            .derived
            .navigation
            .get(&self.active_workspace().id)
            .and_then(|projection| projection.tags.as_ref());
        Arc::new(FilterScope {
            today: self.derived.today,
            calendar: self.derived.calendar.clone(),
            tags: tags.map(|tags| tags.keys().cloned().collect()),
            created,
            properties: Some(Arc::clone(&self.derived.properties)),
        })
    }

    /// The documents that the filters of `record` match, without its allow list, in the
    /// order of the document list.
    pub(crate) fn filtered_doc_ids(&self, record: &WorkspaceCollection) -> Vec<String> {
        if record.filters.is_empty() {
            return Vec::new();
        }
        if record
            .filters
            .iter()
            .any(|filter| filter.kind == "property")
        {
            self.sync_custom_properties(true);
        }
        let views = self.views();
        let scope = views.filter_scope(
            self,
            record
                .filters
                .iter()
                .any(|filter| filter.key == "createdAt" || filter.kind == "property"),
        );
        let filters: Vec<_> = record
            .filters
            .iter()
            .map(|filter| {
                // Keep the seeded single-tag rule, which matches the raw tag ID.
                single_tag(filter).map_or_else(
                    || {
                        CompiledFilter::new(
                            &filter.kind,
                            &filter.key,
                            &filter.method,
                            filter.value.as_deref(),
                            &scope,
                        )
                    },
                    CompiledFilter::has_tag,
                )
            })
            .collect();
        let mut scratch = String::new();
        views
            .visible
            .iter()
            .filter_map(|id| self.get_doc(id))
            .filter(|entry| {
                let doc = entry.meta.collection_facts();
                !doc.trashed
                    && filters_match(filters.iter().map(|rule| rule.matches(&doc, &mut scratch)))
            })
            .map(|entry| entry.meta.id.clone())
            .collect()
    }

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
        let accepted = match self.with_session(now, |session| {
            if session.edit_workspace_navigation(&edit, now)? {
                return Ok(true);
            }
            let directory = session.directory().lock_directory();
            included(directory.db().root())
        }) {
            Some(result) => result?,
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

    pub(crate) fn tag_label(&self, id: &str) -> String {
        self.views().tag_label(id).to_owned()
    }

    pub(crate) fn create_tag(&mut self, name: &str) -> bool {
        self.create_tag_with_color(name, "var(--affine-palette-line-blue)")
            .is_some()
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
            let workspace = self.active_workspace().id.clone();
            let projection = self.derived.navigation.entry(workspace).or_default();
            let projected = projection.tags.as_mut().and_then(|tags| tags.get_mut(id));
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
                    .insert(id.into(), resolve_tag_color(color, &LIGHT_THEME));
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

    fn edit_navigation(&mut self, edit: NavigationEdit) -> bool {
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
        let result = match self.with_session(now, |session| {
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
            Some(result) => result.ok(),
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

impl DesktopDocStore {
    /// Dot color of a tag whose color does not resolve: a tag that a peer added before its
    /// definition arrived, or a color that no theme token names. Web `0.27.5` gives such a
    /// color to CSS as written and paints no dot. The shell paints the brand color
    /// (`--affine-brand-color`, the same in both themes) so that the tag stays visible.
    pub(crate) const FALLBACK_TAG_RGB: u32 = 0x1e96eb;
}

pub(super) fn resolve_tag_color(color: &str, theme: &ThemeTokens) -> u32 {
    let color = color.trim();
    if let Some(hex) = color.strip_prefix('#')
        && hex.len() == 6
        && let Ok(rgb) = u32::from_str_radix(hex, 16)
    {
        return rgb;
    }
    let name = color
        .strip_prefix("var(")
        .and_then(|name| name.strip_suffix(')'))
        .map_or(color, str::trim);
    theme
        .color(name)
        .map_or(DesktopDocStore::FALLBACK_TAG_RGB, |rgba| rgba.to_u32() >> 8)
}

impl DesktopDocMeta {
    pub(super) fn collection_facts(&self) -> DocFacts<'_> {
        DocFacts {
            id: &self.id,
            title: &self.title,
            tags: &self.tags,
            mode: self.default_mode.as_str(),
            page_width: self.page_width.map(PageWidth::as_wire),
            favorite: self.is_favorite,
            journal: self.journal_date.is_some(),
            trashed: self.trashed,
            created: None,
            updated: stored_ms(self.updated_at_ms),
        }
    }
}

fn single_tag(filter: &CollectionFilter) -> Option<&str> {
    let tag = filter.value.as_deref()?;
    (filter.kind == "system"
        && filter.key == "tags"
        && filter.method == "include-all"
        && !tag.contains(','))
    .then_some(tag)
}

fn project_collection(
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

#[cfg(test)]
pub(super) mod tests {
    use std::{cell::RefCell, rc::Rc};

    use affine_store::{
        directory::{DocMode, WorkspaceDirectory},
        workspace_db::WorkspaceDb,
    };
    use ui::{AppContext, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;
    use y_octo::{
        DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig, SessionValue,
        TypeTarget, YTypeKind,
    };

    use affine_client::WorkspaceSession;

    use super::*;
    use crate::{DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces};

    const SCRATCH_WORKSPACE_ID: &str = "ws-local-scratch";

    fn legacy_root_update_v1() -> Vec<u8> {
        let mut root = DocSession::<()>::with_config(
            DocOptions::from_identity(1, SCRATCH_WORKSPACE_ID.to_owned()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        let meta = TypeTarget::from(root.ensure_root("meta", YTypeKind::Map).unwrap());
        root.ensure_root("spaces", YTypeKind::Map).unwrap();
        root.begin_tx(SessionTxOrigin::Untracked).unwrap();
        root.map_set(&meta, "pages".into(), SessionValue::Array(Vec::new()))
            .unwrap();
        root.commit_tx().unwrap().unwrap().update
    }

    #[derive(Default)]
    pub(crate) struct LocalUpdates(pub(crate) RefCell<StoredWorkspaces>);

    impl LocalDocStore for LocalUpdates {
        fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
            self.0
                .borrow_mut()
                .entry(workspace.into())
                .or_default()
                .entry(doc.into())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, workspace: &str, doc: &str) {
            if let Some(documents) = self.0.borrow_mut().get_mut(workspace) {
                documents.remove(doc);
            }
        }

        fn set_route(&self, _: &str, _: Option<&str>) {}
    }

    fn open_with_local_writes<T>(
        storage: &Rc<LocalUpdates>,
        workspace: usize,
        edit: impl FnOnce(&mut DesktopDocStore) -> T,
    ) -> T {
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-02", 123)
                .expect("open persisted workspace");
        let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(|cx| DesktopShellView::new(state, cx));
            view.update(cx, |view, cx| {
                view.bind_local_workspaces(sessions, storage.clone(), 123, cx);
                view.state_mut().switch_workspace(workspace);
                view.save_local_workspaces();
                let output = edit(&mut view.state_mut().store);
                view.save_local_workspaces();
                output
            })
        })
    }

    #[test]
    fn unbind_writer_releases_the_session_directory() {
        use std::sync::Mutex;

        use affine_client::HostKind;

        use crate::doc_store::SessionWriter;

        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let workspace = store.active_workspace().id.clone();
        let session =
            WorkspaceSession::new(&workspace, "user", 1, HostKind::Native, "", "", 123).unwrap();
        let session = Arc::new(Mutex::new(session));
        store.bind_writer(SessionWriter::new(
            workspace,
            Arc::clone(&session),
            Default::default(),
            123,
        ));
        store.views();
        assert!(store.derived.session_directory.is_some());
        let probe = Arc::downgrade(&session.lock().unwrap().directory().shared_directory());
        assert!(probe.strong_count() > 0);

        store.unbind_writer();
        drop(session);
        assert_eq!(probe.strong_count(), 0);
    }

    #[test]
    fn tag_route_uses_live_label_in_tab_topbar_and_explorer() {
        use crate::{editor_host::tests::open_test_shell, split_view::DesktopRoute};

        let id = "tag-9f8a-internal";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        assert!(
            state
                .store
                .edit_navigation(NavigationEdit::CreateTag(WorkspaceTag {
                    id: id.into(),
                    name: "Design System".into(),
                    color: "#0b79d0".into(),
                }))
        );
        state
            .store
            .docs
            .get_mut("doc-arch")
            .unwrap()
            .meta
            .tags
            .push(id.into());
        state.store.touch_meta();
        state.navigate_active_pane(DesktopRoute::Tag(id.into()));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        for label in ["Design System", "Core UI"] {
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let elements = &window.frame_snapshot().elements;
                        for surface in [
                            "desktop.app_tabs.tab.0",
                            "desktop.workbench.topbar",
                            "desktop.explorer.heading",
                        ] {
                            assert_eq!(elements[surface].text.as_deref(), Some(label), "{surface}");
                        }
                        assert!(elements.contains_key("desktop.list.doc.doc-arch"));
                        assert!(
                            !elements
                                .values()
                                .any(|element| element.text.as_deref() == Some(id))
                        );
                        if label == "Design System" {
                            assert!(shell.state.store.rename_tag(id, "Core UI"));
                            cx.notify();
                        }
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn creation_filter_cache_follows_root_changes_and_workspace_switches() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.set_calendar("2026-12-02", LocalCalendar::default());
        let old_ms = 946_684_800_000;
        let doc = store.create_doc("First", DocMode::Page, None, old_ms);
        let record = WorkspaceCollection {
            id: "test".into(),
            name: "Test".into(),
            allow_list: Vec::new(),
            filters: vec![CollectionFilter {
                kind: "system".into(),
                key: "createdAt".into(),
                method: "before".into(),
                value: Some("2000-01-01".into()),
            }],
        };
        assert!(store.filtered_doc_ids(&record).contains(&doc));
        let views = store.views();
        let scope = views.filter_scope(&store, true);
        assert!(Arc::ptr_eq(&scope, &views.filter_scope(&store, true)));

        store.directory.db_mut().delete_page(&doc).unwrap();
        assert!(Arc::ptr_eq(&views, &store.views()));
        assert!(!store.filtered_doc_ids(&record).contains(&doc));

        let next = store.create_doc("Second", DocMode::Page, None, old_ms);
        assert!(store.filtered_doc_ids(&record).contains(&next));
        store.switch_workspace(1);
        assert!(!store.filtered_doc_ids(&record).contains(&next));
        store.switch_workspace(0);
        assert!(store.filtered_doc_ids(&record).contains(&next));
    }

    #[test]
    fn custom_property_collections_match_in_every_entry_point_and_rule_order() {
        let storage = Rc::new(LocalUpdates::default());
        for connected in [false, true] {
            let check = |store: &mut DesktopDocStore| {
                // A workspace without custom property filters reads no property table.
                store.touch_meta();
                store.views();
                assert!(store.derived.properties_key.get().is_none());
                let now = 1_900_000_000_000;
                let a = store.create_doc("Cross memo A", DocMode::Page, None, now);
                let b = store.create_doc("Cross memo B", DocMode::Page, None, now + 1);
                let state = store
                    .create_custom_property(&a, "Review state", "text")
                    .unwrap();
                assert!(store.set_custom_property_value(&a, &state, "ready"));
                assert!(store.set_custom_property_value(&b, &state, "draft"));
                store.views();
                assert!(store.derived.properties_key.get().is_none());
                let filter = |kind: &str, key: &str, method: &str, value: &str| CollectionFilter {
                    kind: kind.into(),
                    key: key.into(),
                    method: method.into(),
                    value: Some(value.into()),
                };
                let property = filter("property", &state, "is", "ready");
                let title = filter("system", "title", "match", "Cross memo");
                let records = [
                    ("only", vec![property.clone()]),
                    ("property-first", vec![property.clone(), title.clone()]),
                    ("title-first", vec![title, property]),
                ]
                .map(|(id, filters)| WorkspaceCollection {
                    id: id.into(),
                    name: id.into(),
                    allow_list: Vec::new(),
                    filters,
                });
                // The preview of a collection that is not saved reads the properties too.
                for record in &records {
                    assert_eq!(
                        store.filtered_doc_ids(record),
                        std::slice::from_ref(&a),
                        "draft {}",
                        record.id
                    );
                }
                for record in &records {
                    assert!(
                        store.edit_navigation(NavigationEdit::CreateCollection(record.clone()))
                    );
                }
                let assert_members =
                    |store: &DesktopDocStore, expected: [&[&String]; 3], step: &str| {
                        let views = store.views();
                        for (record, expected) in records.iter().zip(expected) {
                            let mut expected: Vec<_> =
                                expected.iter().map(|id| (*id).clone()).collect();
                            expected.sort();
                            let mut preview = store.filtered_doc_ids(record);
                            preview.sort();
                            let mut saved: Vec<_> = store
                                .docs_for_collection(&record.id)
                                .into_iter()
                                .map(|doc| doc.id.clone())
                                .collect();
                            saved.sort();
                            let index = store
                                .collections
                                .iter()
                                .position(|collection| collection.id == record.id)
                                .unwrap();
                            let context = format!("connected={connected} {step} {}", record.id);
                            assert_eq!(preview, expected, "preview {context}");
                            assert_eq!(saved, expected, "saved {context}");
                            assert_eq!(
                                views.collection_count(store, index),
                                expected.len(),
                                "{context}"
                            );
                            assert_eq!(
                                views.collection_ids(store, index).len(),
                                expected.len(),
                                "ids {context}"
                            );
                        }
                    };
                assert_members(store, [&[&a], &[&a], &[&a]], "initial");
                assert!(store.set_custom_property_value(&b, &state, "ready"));
                assert_members(store, [&[&a, &b], &[&a, &b], &[&a, &b]], "edit");
                assert!(store.set_custom_property_value(&a, &state, ""));
                assert_members(store, [&[&b], &[&b], &[&b]], "clear");

                // The expanded collection in the sidebar lists its members.
                let mut sidebar = crate::sidebar::SidebarState::default();
                sidebar
                    .expanded_groups
                    .insert(crate::sidebar_tree::TreeGroup::Collection("only".into()));
                let mut index = crate::sidebar_tree::SidebarRowIndex::default();
                let mut sidebar_rows = |store: &DesktopDocStore| {
                    index.sync(&sidebar, store, &store.views());
                    index.row_count()
                };
                let rows = sidebar_rows(store);
                // A table change that the store did not make shows in every entry point at once.
                let written = match store.with_session(now, |session| {
                    session.set_custom_property_value(&a, &state, "ready", now)
                }) {
                    Some(result) => result.unwrap(),
                    None => WorkspaceSession::set_custom_property_value_in(
                        store.directory.db_mut(),
                        &a,
                        &state,
                        "ready",
                    )
                    .unwrap()
                    .is_some(),
                };
                assert!(written);
                assert_members(store, [&[&a, &b], &[&a, &b], &[&a, &b]], "unseen write");
                assert_eq!(sidebar_rows(store), rows + 1, "connected={connected}");

                assert!(store.trash_doc(&b, now + 2));
                assert_members(store, [&[&a], &[&a], &[&a]], "trash");
                store.switch_workspace(1);
                store.switch_workspace(0);
                assert_members(store, [&[&a], &[&a], &[&a]], "workspace switch");

                // A deleted property is an error: as the first filter it matches nothing, and
                // after another filter the collection skips it.
                assert!(store.edit_custom_property(&a, &state, None, None, true));
                assert_members(store, [&[], &[], &[&a]], "deleted property");
            };
            if connected {
                open_with_local_writes(&storage, 0, check);
            } else {
                check(&mut DesktopDocStore::seed_showcase("2026-12-04"));
            }
        }
    }

    #[test]
    fn tag_colors_use_current_theme_keep_custom_rgb_and_fall_back_to_the_brand_color() {
        let fallback = DesktopDocStore::FALLBACK_TAG_RGB;
        for (color, light, dark) in [
            ("var(--affine-tag-blue)", 0xe1eeff, 0x084388),
            ("--affine-tag-blue", 0xe1eeff, 0x084388),
            ("var(--affine-palette-line-blue)", 0x4f90ff, 0x4f90ff),
            ("#17aC09", 0x17ac09, 0x17ac09),
            ("var(--affine-brand-color)", fallback, fallback),
            ("var(--unknown-color)", fallback, fallback),
            ("", fallback, fallback),
        ] {
            assert_eq!(resolve_tag_color(color, &LIGHT_THEME), light, "{color}");
            assert_eq!(
                resolve_tag_color(color, &ui_tokens::DARK_THEME),
                dark,
                "{color}"
            );
        }
    }

    #[test]
    fn legacy_tag_color_only_edit_keeps_the_theme_token_through_the_first_tag_table() {
        let storage = Rc::new(LocalUpdates::default());
        storage.push_update(
            SCRATCH_WORKSPACE_ID,
            SCRATCH_WORKSPACE_ID,
            legacy_root_update_v1(),
        );
        open_with_local_writes(&storage, 1, |store| {
            let id = "legacy";
            let doc = store.create_doc(id, DocMode::Page, None, 1_000);
            let tags = vec![id.to_owned()];
            store
                .with_session(1_000, |session| {
                    session.set_document_tags(&doc, &tags, 1_000)
                })
                .expect("bound writer")
                .expect("write tags");
            store.docs.get_mut(&doc).expect("document").meta.tags = tags;
            store.touch_meta();

            let token = "var(--affine-tag-blue)";
            assert!(store.edit_tag(id, id, Some(token)));
            let check = |store: &DesktopDocStore| {
                let views = store.views();
                let tag = views.tag(id).expect("legacy tag");
                assert_eq!(tag.definition.name, id);
                assert_eq!(tag.definition.color, token);
                assert_eq!(tag.color(&LIGHT_THEME), 0xe1eeff);
                assert_eq!(tag.color(&ui_tokens::DARK_THEME), 0x084388);
            };
            assert!(
                store.derived.navigation[SCRATCH_WORKSPACE_ID]
                    .tags
                    .is_none()
            );
            check(store);
            store.load_connected_navigation();
            check(store);
            assert!(store.create_tag("Fresh"));
            assert!(
                store.derived.navigation[SCRATCH_WORKSPACE_ID]
                    .tags
                    .is_some()
            );
            check(store);
        });
    }

    #[test]
    fn tag_projection_distinguishes_read_failure_empty_and_missing_table() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.switch_workspace(1);
        let db = WorkspaceDb::from_root_update_v1(
            SCRATCH_WORKSPACE_ID,
            "local-user",
            2,
            &legacy_root_update_v1(),
            &[],
        )
        .unwrap();
        store.directory = WorkspaceDirectory::new(db);
        assert!(store.directory.db().root().is_meta_initialized());
        store.tag_colors.insert("legacy".into(), 0x7c5cfa);
        let doc = store.create_doc("Legacy", DocMode::Page, None, 1);
        store.docs.get_mut(&doc).unwrap().meta.tags = vec!["legacy".into()];
        store.touch_meta();
        let legacy = vec![("legacy".to_owned(), 0x7c5cfa, 1)];
        assert_eq!(store.all_tags_with_counts(), legacy);
        let definition = WorkspaceTag {
            id: "defined".into(),
            name: "Defined".into(),
            color: "--affine-tag-blue".into(),
        };
        let apply = |store: &mut DesktopDocStore, tags| {
            if store.project_navigation(NavigationSnapshot {
                tags,
                collections: None,
                created: BTreeMap::new(),
            }) {
                store.touch_meta();
            }
        };
        apply(&mut store, Ok(Some(vec![definition])));
        let expected = vec![("defined".to_owned(), 0xe1eeff, 0)];
        assert_eq!(store.all_tags_with_counts(), expected);
        assert!(store.docs_for_tag("legacy").is_empty());
        apply(
            &mut store,
            Err(affine_store::StoreError::InvalidBinary("test".into())),
        );
        assert_eq!(store.all_tags_with_counts(), expected);

        store.switch_workspace(0);
        assert_ne!(store.all_tags_with_counts(), expected);
        store.switch_workspace(1);
        assert_eq!(store.all_tags_with_counts(), expected);

        apply(&mut store, Ok(Some(Vec::new())));
        assert!(store.all_tags_with_counts().is_empty());
        assert!(store.docs_for_tag("legacy").is_empty());
        store.load_navigation();
        store.touch_meta();
        assert_eq!(store.all_tags_with_counts(), legacy);
    }

    #[test]
    fn first_tag_table_keeps_legacy_tags_of_visible_and_trashed_docs_across_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        storage.push_update(
            SCRATCH_WORKSPACE_ID,
            SCRATCH_WORKSPACE_ID,
            legacy_root_update_v1(),
        );
        let (visible, trashed, fresh) = open_with_local_writes(&storage, 1, |store| {
            let tagged = ["legacy-visible", "legacy-trashed"].map(|tag| {
                let doc = store.create_doc(tag, DocMode::Page, None, 1_000);
                let tags = vec![tag.to_owned()];
                store
                    .with_session(1_000, |session| {
                        session.set_document_tags(&doc, &tags, 1_000)
                    })
                    .expect("bound writer")
                    .expect("write tags");
                store.docs.get_mut(&doc).unwrap().meta.tags = tags;
                doc
            });
            assert!(store.trash_doc(&tagged[1], 1_001));
            store.tag_colors.insert("legacy-visible".into(), 0x7c5cfa);
            assert_eq!(
                store.all_tags_with_counts(),
                [("legacy-visible".to_owned(), 0x7c5cfa, 1)]
            );
            assert!(store.create_tag("Fresh"));
            let fresh = store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == "Fresh")
                .expect("new tag definition")
                .definition
                .id
                .clone();
            let [visible, trashed] = tagged;
            (visible, trashed, fresh)
        });
        let expected = |restored: usize| {
            let mut tags = vec![
                (
                    "legacy-trashed".to_owned(),
                    DesktopDocStore::FALLBACK_TAG_RGB,
                    restored,
                ),
                ("legacy-visible".to_owned(), 0x7c5cfa, 1),
                (fresh.clone(), 0x4f90ff, 0),
            ];
            tags.sort();
            tags
        };
        open_with_local_writes(&storage, 1, |store| {
            assert_eq!(store.all_tags_with_counts(), expected(0));
            assert!(store.restore_doc(&trashed, 1_002));
            assert_eq!(store.all_tags_with_counts(), expected(1));
            assert_eq!(store.docs_for_tag("legacy-visible")[0].id, visible);
        });
        open_with_local_writes(&storage, 1, |store| {
            assert_eq!(store.all_tags_with_counts(), expected(1));
        });
    }

    #[test]
    fn first_tag_edit_uses_remote_root_state_before_projection_refresh() {
        const NOW: i64 = 1_000;
        let tags = ["peer-member".to_owned()];
        for operation in ["add-member", "delete-definition"] {
            let storage = Rc::new(LocalUpdates::default());
            storage.push_update(
                SCRATCH_WORKSPACE_ID,
                SCRATCH_WORKSPACE_ID,
                legacy_root_update_v1(),
            );
            let add_member = operation == "add-member";
            open_with_local_writes(&storage, 1, |store| {
                let page = store.create_doc("Peer tags", DocMode::Page, None, NOW);
                let peer_update = store
                    .with_session(NOW, |session| {
                        if !add_member {
                            assert!(session.set_document_tags(&page, &tags, NOW)?);
                        }
                        let mut dir = session.directory().lock_directory();
                        let db = dir.db_mut();
                        assert_eq!(db.root().navigation_tags()?, None);
                        let mut peer = WorkspaceDb::from_root_update_v1(
                            SCRATCH_WORKSPACE_ID,
                            "u-peer",
                            2,
                            &db.root().encode_update_v1()?,
                            &[],
                        )?;
                        if add_member {
                            assert!(peer.set_page_tags(&page, &tags)?.is_some());
                            assert_eq!(peer.root().navigation_tags()?, None);
                        } else {
                            assert!(
                                peer.edit_navigation(
                                    &NavigationEdit::CreateTag(WorkspaceTag {
                                        id: tags[0].clone(),
                                        name: tags[0].clone(),
                                        color: "#336699".into(),
                                    }),
                                    NOW
                                )?
                                .is_some()
                            );
                            assert!(
                                peer.edit_navigation(
                                    &NavigationEdit::DeleteTag(tags[0].clone()),
                                    NOW
                                )?
                                .is_some()
                            );
                            assert_eq!(peer.root().navigation_tags()?, Some(Vec::new()));
                        }
                        let update = peer.root().encode_update_v1()?;
                        db.apply_remote_root_update(&update)?;
                        Ok(update)
                    })
                    .expect("bound writer")
                    .expect("apply remote root update");
                storage.push_update(SCRATCH_WORKSPACE_ID, SCRATCH_WORKSPACE_ID, peer_update);

                if !add_member {
                    store.docs.get_mut(&page).unwrap().meta.tags = tags.to_vec();
                    store.touch_meta();
                }
                assert_eq!(
                    store.docs_for_tag("peer-member").len(),
                    usize::from(!add_member)
                );
                assert!(store.create_tag("unrelated"), "{operation}");
            });
            open_with_local_writes(&storage, 1, |store| {
                let defs = store
                    .directory
                    .db()
                    .root()
                    .navigation_tags()
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    defs.iter().any(|tag| tag.id == "peer-member"),
                    add_member,
                    "{operation}"
                );
                assert_eq!(
                    store.docs_for_tag("peer-member").len(),
                    usize::from(add_member),
                    "{operation}"
                );
                assert!(
                    defs.iter().any(|tag| tag.name == "unrelated"),
                    "{operation}"
                );
            });
        }
    }

    #[test]
    fn same_name_tag_rename_keeps_large_collections_and_metadata_revision() {
        let collection = WorkspaceCollection {
            id: "large".into(),
            name: "Large".into(),
            allow_list: (0..8_192).map(|id| format!("page-{id}")).collect(),
            filters: Vec::new(),
        };
        let storage = Rc::new(LocalUpdates::default());
        for connected in [false, true] {
            let check = |store: &mut DesktopDocStore| {
                let edit = NavigationEdit::CreateCollection(collection.clone());
                if connected {
                    assert!(
                        store
                            .with_session(123, |session| session
                                .edit_workspace_navigation(&edit, 123))
                            .unwrap()
                            .unwrap()
                    );
                    store.load_connected_navigation();
                } else {
                    assert!(
                        store
                            .directory
                            .db_mut()
                            .edit_navigation(&edit, 123)
                            .unwrap()
                            .is_some()
                    );
                    store.load_navigation();
                }
                let layout = store.collections.as_ptr();
                let revision = store.derived.meta_rev;
                let name = store.tag_label("architecture");
                assert!(
                    !store.rename_tag("architecture", &name),
                    "connected={connected}"
                );
                assert_eq!(store.derived.meta_rev, revision);
                assert_eq!(store.collections.as_ptr(), layout);
                assert_eq!(
                    store
                        .collections
                        .iter()
                        .find(|slot| slot.id == "large")
                        .unwrap()
                        .rules,
                    [CollectionRule::IncludeDocIds(collection.allow_list.clone())]
                );
            };
            if connected {
                open_with_local_writes(&storage, 0, check);
            } else {
                check(&mut DesktopDocStore::seed_showcase("2026-12-02"));
            }
        }
    }

    #[test]
    fn same_name_collection_rename_keeps_collection_allocations_and_metadata_revision()
    -> StoreResult<()> {
        for connected in [false, true] {
            with_collection_rename_fixture(connected, 8_192, |store| {
                let layout = store.collections.as_slice();
                let collections = (layout.as_ptr(), layout.len());
                let members = large_collection_members(layout);
                assert_eq!(members.len(), 8_192);
                let members = (members.as_ptr(), members.len());
                let revision = store.derived.meta_rev;

                let calls_before = WorkspaceRootDoc::navigation_collections_calls();
                assert!(!store.rename_collection("empty", "Empty"));
                assert_eq!(
                    WorkspaceRootDoc::navigation_collections_calls().wrapping_sub(calls_before),
                    0,
                    "connected={connected}"
                );

                let layout = store.collections.as_slice();
                assert_eq!((layout.as_ptr(), layout.len()), collections);
                let current_members = large_collection_members(layout);
                assert_eq!((current_members.as_ptr(), current_members.len()), members);
                assert_eq!(store.derived.meta_rev, revision);
            })?;
        }
        Ok(())
    }

    fn with_collection_rename_fixture(
        connected: bool,
        member_count: usize,
        run: impl FnOnce(&mut DesktopDocStore),
    ) -> StoreResult<()> {
        let check = |store: &mut DesktopDocStore| {
            for (id, name, count) in [("large", "Large", member_count), ("empty", "Empty", 0)] {
                let edit = NavigationEdit::CreateCollection(WorkspaceCollection {
                    id: id.into(),
                    name: name.into(),
                    allow_list: (0..count).map(|id| format!("page-{id}")).collect(),
                    filters: Vec::new(),
                });
                if connected {
                    let result = store
                        .with_session(123, |session| session.edit_workspace_navigation(&edit, 123));
                    assert!(matches!(result, Some(Ok(true))), "{result:?}");
                } else {
                    assert!(
                        store
                            .directory
                            .db_mut()
                            .edit_navigation(&edit, 123)?
                            .is_some()
                    );
                }
            }
            if connected {
                store.load_connected_navigation();
            } else {
                store.load_navigation();
            }
            assert!(store.collections.iter().any(|slot| {
                slot.id == "empty" && slot.name == "Empty" && slot.rules.is_empty()
            }));
            run(store);
            Ok(())
        };
        if connected {
            open_with_local_writes(&Rc::new(LocalUpdates::default()), 0, check)
        } else {
            check(&mut DesktopDocStore::seed_showcase("2026-12-02"))
        }
    }

    fn large_collection_members(collections: &[DesktopCollection]) -> &[String] {
        collections
            .iter()
            .find(|slot| slot.id == "large")
            .and_then(|slot| match slot.rules.as_slice() {
                [CollectionRule::IncludeDocIds(members)] => Some(members.as_slice()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn sidebar_tag_and_collection_crud_survives_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        let (tag, collection) = open_with_local_writes(&storage, 0, |store| {
            assert!(store.create_tag("To review"));
            assert!(store.create_collection("Work to review"));
            let tag = store
                .views()
                .tags
                .iter()
                .find(|tag| tag.definition.name == "To review")
                .expect("tag definition")
                .definition
                .id
                .clone();
            let collection = store
                .collections
                .iter()
                .find(|c| c.name == "Work to review")
                .expect("collection definition")
                .id
                .clone();
            assert!(store.rename_tag(&tag, "Reviewed"));
            assert!(store.rename_collection(&collection, "Reviewed work"));
            (tag, collection)
        });
        open_with_local_writes(&storage, 0, |store| {
            assert_eq!(store.tag_label(&tag), "Reviewed");
            assert!(store.tag_colors.contains_key(&tag));
            assert!(store.tag_colors.contains_key("architecture"));
            assert!(
                store
                    .collections
                    .iter()
                    .any(|c| c.id == collection && c.name == "Reviewed work")
            );
            assert!(store.collections.iter().any(|c| c.id == "col-rust-core"));
            assert!(
                store.docs.values().any(|doc| doc
                    .meta
                    .tags
                    .iter()
                    .any(|tag| tag == "architecture"))
            );
            assert!(store.delete_tag("architecture"));
            assert!(store.delete_tag(&tag));
            assert!(store.delete_collection(&collection));
        });
        open_with_local_writes(&storage, 0, |store| {
            assert!(!store.tag_colors.contains_key(&tag));
            assert!(!store.tag_colors.contains_key("architecture"));
            assert!(
                store.docs.values().all(|doc| doc
                    .meta
                    .tags
                    .iter()
                    .all(|tag| tag != "architecture"))
            );
            assert!(!store.collections.iter().any(|c| c.id == collection));
            assert!(store.collections.iter().any(|c| c.id == "col-rust-core"));
        });
    }
}
