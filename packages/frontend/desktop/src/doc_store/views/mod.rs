//! Revision-keyed derived views of the active workspace: ordered document lists, sidebar
//! counts, the sidebar folder tree, and the Quick Search index with its recent results.
//!
//! Every view is built at most once per metadata revision. Ordinary frames that read the same
//! revision reuse the cached views and do no sorting, grouping, or index building.

mod folder_tree;
mod search;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    ops::Deref,
    sync::{Arc, Mutex, OnceLock, TryLockError, Weak},
};

use affine_client::{
    FolderForest, FolderForestState,
    domain::{CompiledCollection, FilterScope},
};
use affine_store::workspace_db::{FavoriteRef, WorkspaceDb, WorkspaceTag};
use ui_tokens::ThemeTokens;

pub(crate) use folder_tree::{FolderChild, SidebarFolderTree};
pub(crate) use search::QUICK_SEARCH_DOC_LIMIT;
use search::SearchCache;

use super::{
    DesktopDocMeta, DesktopDocStore,
    navigation::{created_dates, resolve_tag_dot_color},
    stored_ms,
};

/// Deterministic counts of derived work done by a [`DesktopDocStore`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DerivedWork {
    /// Builds of the ordered document lists, counts, and sidebar folder tree.
    pub view_builds: u64,
    /// Builds of the Quick Search document index.
    pub search_index_builds: u64,
    /// Search runs that missed the result cache.
    pub search_runs: u64,
    /// Documents whose outbound link edges were replaced in the link graph.
    pub link_index_updates: u64,
}

/// Ordered document lists and sidebar counts of one metadata revision.
#[derive(Debug, Default)]
pub(crate) struct DocViews {
    /// Favorites that the sidebar shows, in favorite order.
    pub(crate) favorites: Vec<FavoriteRef>,
    data: Arc<DocViewData>,
}

impl Deref for DocViews {
    type Target = DocViewData;

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

#[derive(Debug, Default)]
pub(crate) struct DocViewData {
    /// All documents outside Trash, including journals without an update time.
    pub(crate) visible: Arc<[String]>,
    /// Documents that the explorer and document pickers show.
    pub(crate) explorer: Arc<[String]>,
    pub(crate) trashed: Arc<[String]>,
    pub(crate) journals: Arc<[String]>,
    pub(crate) tags: Vec<VisibleTag>,
    tag_indices: HashMap<String, usize>,
    /// Matching visible document count of each collection, in `DesktopDocStore::collections` order.
    collection_counts: Vec<OnceLock<usize>>,
    collection_ids: Vec<OnceLock<Arc<[String]>>>,
    /// Whether a saved collection filters by a custom property.
    uses_property_filters: bool,
    pub(crate) folders: SidebarFolderTree,
    filter_scope: OnceLock<Arc<FilterScope>>,
    dated_filter_scope: Mutex<Option<(u64, Arc<FilterScope>)>>,
}

#[derive(Debug)]
pub(crate) struct VisibleTag {
    pub(crate) definition: WorkspaceTag,
    /// The members available to the sidebar tree.
    pub(crate) docs: Vec<String>,
    /// Positions in `docs` that the explorer hides.
    hidden: Vec<usize>,
    explorer_ids: OnceLock<Arc<[String]>>,
}

impl VisibleTag {
    fn add_doc(&mut self, doc: &DesktopDocMeta, empty_journal: bool) {
        if self.docs.last() != Some(&doc.id) {
            if empty_journal {
                self.hidden.push(self.docs.len());
            }
            self.docs.push(doc.id.clone());
        }
    }

    pub(crate) fn explorer_ids(&self) -> Arc<[String]> {
        Arc::clone(
            self.explorer_ids
                .get_or_init(|| self.explorer_docs().cloned().collect()),
        )
    }

    pub(crate) fn explorer_docs(&self) -> impl Iterator<Item = &String> {
        let mut hidden = self.hidden.iter().copied().peekable();
        self.docs
            .iter()
            .enumerate()
            .filter_map(move |(index, id)| hidden.next_if_eq(&index).is_none().then_some(id))
    }

    pub(crate) fn explorer_count(&self) -> usize {
        self.docs.len() - self.hidden.len()
    }

    pub(crate) fn color(&self, theme: &ThemeTokens) -> u32 {
        resolve_tag_dot_color(&self.definition.color, theme)
    }
}

fn visible_tags(
    store: &DesktopDocStore,
    visible: &[&DesktopDocMeta],
) -> (Vec<VisibleTag>, HashMap<String, usize>) {
    let navigation = store.derived.navigation.get(&store.active_workspace().id);
    let definitions = navigation.and_then(|navigation| navigation.tags.as_ref());
    if let Some(definitions) = definitions {
        let mut tags = Vec::with_capacity(definitions.len());
        let mut indices = HashMap::with_capacity(definitions.len());
        for tag in definitions {
            indices.insert(tag.id.clone(), tags.len());
            tags.push(VisibleTag {
                definition: tag.clone(),
                docs: Vec::new(),
                hidden: Vec::new(),
                explorer_ids: OnceLock::new(),
            });
        }
        for doc in visible {
            let empty_journal = doc.is_empty_journal();
            for id in &doc.tags {
                let Some(&index) = indices.get(id.as_str()) else {
                    continue;
                };
                tags[index].add_doc(doc, empty_journal);
            }
        }
        return (tags, indices);
    }

    if store.active_workspace().kind == super::WorkspaceKind::Cloud {
        return (Vec::new(), HashMap::new());
    }

    let local_color = |id: &str| {
        navigation?
            .local_tag_colors
            .get(id)
            .map(|(_, color)| color.clone())
    };
    let mut tags: BTreeMap<&str, VisibleTag> = store
        .tag_colors
        .iter()
        .map(|(id, rgb)| {
            (
                id.as_str(),
                VisibleTag {
                    definition: WorkspaceTag {
                        id: id.clone(),
                        name: id.clone(),
                        color: local_color(id).unwrap_or_else(|| format!("#{rgb:06x}")),
                    },
                    docs: Vec::new(),
                    hidden: Vec::new(),
                    explorer_ids: OnceLock::new(),
                },
            )
        })
        .collect();
    for doc in visible {
        let empty_journal = doc.is_empty_journal();
        for id in &doc.tags {
            let tag = tags.entry(id.as_str()).or_insert_with(|| VisibleTag {
                definition: WorkspaceTag {
                    id: id.clone(),
                    name: id.clone(),
                    color: local_color(id).unwrap_or_default(),
                },
                docs: Vec::new(),
                hidden: Vec::new(),
                explorer_ids: OnceLock::new(),
            });
            tag.add_doc(doc, empty_journal);
        }
    }
    let tags: Vec<VisibleTag> = tags.into_values().collect();
    let indices = tags
        .iter()
        .enumerate()
        .map(|(index, tag)| (tag.definition.id.clone(), index))
        .collect();
    (tags, indices)
}

impl DocViews {
    fn build(store: &DesktopDocStore) -> Self {
        let ids = |metas: Vec<&DesktopDocMeta>| -> Arc<[String]> {
            metas.into_iter().map(|m| m.id.clone()).collect()
        };
        let mut visible: Vec<&DesktopDocMeta> = store
            .docs
            .values()
            .filter(|e| !e.meta.trashed)
            .map(|e| &e.meta)
            .collect();
        let sort_ms =
            |doc: &DesktopDocMeta| stored_ms(doc.updated_at_ms).unwrap_or(doc.updated_at_ms);
        affine_client::sort_slice_by(&mut visible, |a, b| {
            sort_ms(b).cmp(&sort_ms(a)).then_with(|| a.id.cmp(&b.id))
        });
        let mut trashed: Vec<&DesktopDocMeta> = store
            .docs
            .values()
            .filter(|e| e.meta.trashed)
            .map(|e| &e.meta)
            .collect();
        affine_client::sort_slice_by(&mut trashed, |a, b| sort_ms(b).cmp(&sort_ms(a)));
        let (tags, tag_indices) = visible_tags(store, &visible);
        let folders = SidebarFolderTree::build(store.folder_forest().as_deref(), store, &tags);
        let favorites = Self::visible_favorites(store, &folders, &tags);
        let mut journals = Vec::new();
        let mut visible_ids = Vec::with_capacity(visible.len());
        let mut explorer = None;
        for doc in visible {
            if doc.journal_date.is_some() {
                journals.push(doc);
            }
            if doc.is_empty_journal() {
                explorer.get_or_insert_with(|| visible_ids.clone());
            } else if let Some(explorer) = &mut explorer {
                explorer.push(doc.id.clone());
            }
            visible_ids.push(doc.id.clone());
        }
        affine_client::sort_slice_by(&mut journals, |a, b| {
            b.journal_date.cmp(&a.journal_date).then(a.id.cmp(&b.id))
        });

        let visible = Arc::from(visible_ids);
        let explorer = explorer.map_or_else(|| Arc::clone(&visible), Arc::from);
        Self {
            favorites,
            data: Arc::new(DocViewData {
                folders,
                visible,
                explorer,
                trashed: ids(trashed),
                journals: ids(journals),
                tags,
                tag_indices,
                collection_counts: store.collections.iter().map(|_| OnceLock::new()).collect(),
                collection_ids: store.collections.iter().map(|_| OnceLock::new()).collect(),
                uses_property_filters: store.saved_property_filters(),
                filter_scope: OnceLock::new(),
                dated_filter_scope: Mutex::new(None),
            }),
        }
    }

    fn collection_matches<'a>(
        &'a self,
        store: &'a DesktopDocStore,
        collection: &'a super::DesktopCollection,
    ) -> impl Iterator<Item = &'a String> {
        let compiled = CompiledCollection::new(&collection.rules);
        let mut scratch = String::new();
        self.explorer.iter().filter(move |id| {
            store
                .get_doc(id)
                .is_some_and(|doc| compiled.matches(&doc.meta.collection_facts(), &mut scratch))
        })
    }

    /// Matching visible document IDs of collection `index`, computed at most once per revision.
    pub(crate) fn collection_ids(&self, store: &DesktopDocStore, index: usize) -> Arc<[String]> {
        let Some(collection) = store.collections.get(index) else {
            return Arc::default();
        };
        let load = || {
            self.collection_matches(store, collection)
                .cloned()
                .collect()
        };
        let ids = self
            .collection_ids
            .get(index)
            .map_or_else(load, |cell| Arc::clone(cell.get_or_init(load)));
        if let Some(count) = self.collection_counts.get(index) {
            let _ = count.set(ids.len());
        }
        ids
    }

    /// Matching visible document count of collection `index`, reusing cached IDs when present.
    pub(crate) fn collection_count(&self, store: &DesktopDocStore, index: usize) -> usize {
        if let Some(&count) = self.collection_counts.get(index).and_then(OnceLock::get) {
            return count;
        }
        let Some(collection) = store.collections.get(index) else {
            return 0;
        };
        let count = || {
            self.collection_ids
                .get(index)
                .and_then(OnceLock::get)
                .map_or_else(
                    || self.collection_matches(store, collection).count(),
                    |ids| ids.len(),
                )
        };
        self.collection_counts
            .get(index)
            .map_or_else(count, |cell| *cell.get_or_init(count))
    }

    pub(super) fn filter_scope(
        &self,
        store: &DesktopDocStore,
        by_created: bool,
    ) -> Arc<FilterScope> {
        if !by_created {
            return Arc::clone(
                self.filter_scope
                    .get_or_init(|| store.filter_scope(BTreeMap::new())),
            );
        }
        let root = store.directory.db().root();
        let revision = root.revision();
        let mut cached = self
            .dated_filter_scope
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((cached_revision, scope)) = cached.as_ref()
            && *cached_revision == revision
        {
            return Arc::clone(scope);
        }
        let scope = store.filter_scope(created_dates(root));
        *cached = Some((revision, Arc::clone(&scope)));
        scope
    }

    pub(crate) fn tag(&self, id: &str) -> Option<&VisibleTag> {
        let &index = self.tag_indices.get(id)?;
        self.tags.get(index)
    }

    /// Return the document's tags that exist in the workspace tag list, ordered by that
    /// definition list and deduplicated.
    pub(crate) fn defined_doc_tags<'a>(&'a self, doc_tag_ids: &[String]) -> Vec<&'a VisibleTag> {
        if doc_tag_ids.is_empty() {
            return Vec::new();
        }
        let mut matched: Vec<(usize, &'a VisibleTag)> = doc_tag_ids
            .iter()
            .filter_map(|id| {
                let &index = self.tag_indices.get(id.as_str())?;
                Some((index, self.tags.get(index)?))
            })
            .collect();
        if matched.len() > 1 {
            affine_client::sort_slice_by(&mut matched, |a, b| a.0.cmp(&b.0));
            matched.dedup_by_key(|(index, _)| *index);
        }
        matched.into_iter().map(|(_, tag)| tag).collect()
    }

    /// The name of tag `id`, or `id` when no visible tag has that ID.
    pub(crate) fn tag_label<'a>(&'a self, id: &'a str) -> &'a str {
        self.tag(id).map_or(id, |tag| tag.definition.name.as_str())
    }
}

type ViewsKey = (u64, Option<super::navigation::PropertiesKey>);

/// Revision counter and lazily built caches of the derived views.
#[derive(Default)]
pub(crate) struct DerivedCache {
    pub(crate) active_workspace_avatar_key: Option<String>,
    pub(crate) workspace_avatar_generation: u64,
    pub(crate) workspace_visit: u64,
    pub(super) member_labels: BTreeMap<String, String>,
    /// The cloud workspace whose published documents the server listed, and their IDs.
    pub(super) shared_docs: Option<(String, std::collections::BTreeSet<String>)>,
    pub(super) navigation: BTreeMap<String, super::navigation::NavigationProjection>,
    /// The date that relative collection date filters count from.
    pub(super) today: Option<affine_client::domain::CivilDate>,
    /// The zone that turns document times into local dates for collection date filters.
    pub(super) calendar: affine_client::domain::LocalCalendar,
    /// The custom properties of the active workspace, shared by every collection filter.
    pub(super) properties: Arc<affine_client::domain::PropertySource>,
    /// The workspace, writer, and table revisions of the last read of `properties`.
    pub(super) properties_key: Cell<Option<super::navigation::PropertiesKey>>,
    /// The session owns the directory that holds its property tables.
    pub(super) session_directory: Option<Weak<Mutex<affine_store::directory::WorkspaceDirectory>>>,
    /// Advances on every change to document metadata, membership, or folder placement.
    pub(crate) meta_rev: u64,
    /// Advances on every change to folder rows; keys the sanitized folder forest.
    folder_rev: u64,
    pub(super) favorite_session_revision: Option<super::favorites::FavoriteRevision>,
    pub(super) favorite_local_revision:
        Option<(String, Option<super::favorites::FavoriteRevision>)>,
    views: RefCell<Option<(ViewsKey, Arc<DocViews>)>>,
    pub(super) created_dates: RefCell<Option<((String, u64), Arc<HashMap<String, i64>>)>>,
    search: RefCell<SearchCache>,
    work: Cell<DerivedWork>,
}

impl DerivedCache {
    fn count(&self, f: impl FnOnce(&mut DerivedWork)) {
        let mut work = self.work.get();
        f(&mut work);
        self.work.set(work);
    }

    pub(crate) fn count_link_update(&self) {
        self.count(|w| w.link_index_updates += 1);
    }
}

impl DesktopDocStore {
    /// Deterministic counts of derived work since this store was created.
    pub fn derived_work(&self) -> DerivedWork {
        self.derived.work.get()
    }

    /// Record a change to document metadata, membership, or ordering.
    pub(crate) fn touch_meta(&mut self) {
        self.derived.meta_rev += 1;
    }

    /// Local calendar date (`today`) used by collection filters and journal link icons.
    pub(crate) fn today(&self) -> Option<affine_client::domain::CivilDate> {
        self.derived.today
    }

    /// Publish the new favorite order through the sidebar revision and keep the other views.
    pub(super) fn favorites_changed(&mut self, membership_changed: bool, written: bool) {
        if membership_changed {
            self.touch_meta();
            return;
        }
        let previous = self.derived.meta_rev;
        let cached = self.derived.views.get_mut().take();
        if let Some(((revision, properties), views)) = cached
            && revision == previous
        {
            let favorites = DocViews::visible_favorites(self, &views.folders, &views.tags);
            if !written && favorites == views.favorites {
                *self.derived.views.get_mut() = Some(((previous, properties), views));
                return;
            }
            let views = Arc::new(DocViews {
                favorites,
                data: Arc::clone(&views.data),
            });
            *self.derived.views.get_mut() = Some(((previous + 1, properties), views));
        }
        self.touch_meta();
        let search = self.derived.search.get_mut();
        if search.key == Some((self.active_workspace_idx, previous)) {
            search.key = Some((self.active_workspace_idx, self.derived.meta_rev));
        }
    }

    /// Record a change to folder rows. The folder forest is resolved again on next read.
    pub(crate) fn folders_changed(&mut self) {
        self.touch_meta();
        self.derived.folder_rev += 1;
        *self.derived.created_dates.get_mut() = None;
    }

    /// The sanitized folder forest of the current folder rows, built once per folder revision.
    fn folder_forest(&self) -> Option<Arc<FolderForest>> {
        match self.folder_cache.borrow_mut().resolve(
            true,
            self.derived.folder_rev,
            &self.folder_rows,
        ) {
            FolderForestState::Ready(forest) => Some(forest),
            FolderForestState::Unresolved => None,
        }
    }

    /// Refresh the property columns for filters in an unsaved collection.
    pub(crate) fn sync_property_tables(&self) {
        self.sync_custom_properties(true);
    }

    /// Read the connected workspace tables without waiting for its writer.
    /// Use the local tables when there is no active session directory.
    pub(crate) fn try_read_connected_property_db<T>(
        &self,
        read: impl FnOnce(&WorkspaceDb) -> T,
    ) -> Option<T> {
        let Some(directory) = self
            .derived
            .session_directory
            .as_ref()
            .filter(|_| self.saves_active_workspace())
            .and_then(Weak::upgrade)
        else {
            return Some(read(self.directory.db()));
        };
        let guard = match directory.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(read(guard.db()))
    }

    /// The derived views of the current metadata and custom property revisions. A change to
    /// the custom property tables builds the views again even when no store command made it.
    pub(crate) fn views(&self) -> Arc<DocViews> {
        if let Some(((meta_rev, _), views)) = self.derived.views.borrow().as_ref()
            && *meta_rev == self.derived.meta_rev
            && !views.uses_property_filters
        {
            return Arc::clone(views);
        }
        self.sync_custom_properties(false);
        let rev = (self.derived.meta_rev, self.derived.properties_key.get());
        if let Some((cached_rev, views)) = self.derived.views.borrow().as_ref()
            && *cached_rev == rev
        {
            return Arc::clone(views);
        }
        let views = Arc::new(DocViews::build(self));
        self.derived.count(|w| w.view_builds += 1);
        *self.derived.views.borrow_mut() = Some((rev, Arc::clone(&views)));
        views
    }

    pub(crate) fn collection_doc_ids(&self, col_id: &str) -> Arc<[String]> {
        let Some(index) = self
            .collections
            .iter()
            .position(|collection| collection.id == col_id)
        else {
            return Arc::default();
        };
        self.views().collection_ids(self, index)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use affine_client::{SearchDocument, SearchHit};
    use affine_store::{
        directory::DocMode,
        workspace_db::{CollectionFilter, NavigationEdit, WorkspaceCollection},
    };

    use super::*;
    use crate::quick_search::{QuickSearchItem, QuickSearchState};

    impl DocViews {
        pub(crate) fn cached_collection_count(&self, index: usize) -> Option<usize> {
            self.collection_counts
                .get(index)
                .and_then(OnceLock::get)
                .copied()
        }

        pub(crate) fn has_cached_collection_ids(&self, index: usize) -> bool {
            self.collection_ids
                .get(index)
                .and_then(OnceLock::get)
                .is_some()
        }
    }

    #[test]
    fn lazy_collection_counts_skip_cold_scan_and_match_ids_for_rule_and_property_collections() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.switch_workspace(1);
        store.docs.clear();
        store.collections.clear();
        let now = 1_900_000_000_000;
        let alpha = store.create_doc("Alpha Spec", DocMode::Page, None, now + 1);
        let beta = store.create_doc("Beta Spec", DocMode::Edgeless, None, now + 2);
        let trashed = store.create_doc("Alpha Trashed", DocMode::Page, None, now + 3);
        store.docs.get_mut(&alpha).unwrap().meta.tags = vec!["rust".into()];
        store.docs.get_mut(&beta).unwrap().meta.tags = vec!["rust".into()];
        store.docs.get_mut(&trashed).unwrap().meta.tags = vec!["rust".into()];
        assert!(store.trash_doc(&trashed, now + 4));

        let status = store
            .create_custom_property(&alpha, "Status", "text")
            .unwrap();
        assert!(store.set_custom_property_value(&alpha, &status, "done"));
        assert!(store.set_custom_property_value(&beta, &status, "wip"));

        let collections = [
            WorkspaceCollection {
                id: "col-tag".into(),
                name: "Rust Tagged".into(),
                allow_list: Vec::new(),
                filters: vec![CollectionFilter {
                    kind: "system".into(),
                    key: "tags".into(),
                    method: "include-all".into(),
                    value: Some("rust".into()),
                }],
            },
            WorkspaceCollection {
                id: "col-allow".into(),
                name: "Pinned Only".into(),
                allow_list: vec![beta.clone(), trashed.clone()],
                filters: Vec::new(),
            },
            WorkspaceCollection {
                id: "col-prop".into(),
                name: "Done Property".into(),
                allow_list: Vec::new(),
                filters: vec![CollectionFilter {
                    kind: "property".into(),
                    key: status.clone(),
                    method: "is".into(),
                    value: Some("done".into()),
                }],
            },
        ];
        for (i, col) in collections.iter().enumerate() {
            assert!(
                store
                    .directory
                    .db_mut()
                    .edit_navigation(&NavigationEdit::CreateCollection(col.clone()), i as i64 + 1)
                    .unwrap()
                    .is_some()
            );
        }
        store.load_navigation();
        store.reindex_all();

        let views = store.views();
        for idx in 0..store.collections.len() {
            assert_eq!(views.cached_collection_count(idx), None);
            assert!(!views.has_cached_collection_ids(idx));
        }

        // Reading only the count for collection 0 leaves all other slots and its IDs uninitialized.
        assert_eq!(views.collection_count(&store, 0), 2);
        assert_eq!(views.cached_collection_count(0), Some(2));
        assert!(!views.has_cached_collection_ids(0));
        assert_eq!(views.cached_collection_count(1), None);
        assert_eq!(views.cached_collection_count(2), None);

        // Reading IDs for collection 1 seeds its count cache too.
        let ids_1 = views.collection_ids(&store, 1);
        assert_eq!(&*ids_1, std::slice::from_ref(&beta));
        assert_eq!(views.cached_collection_count(1), Some(1));
        assert_eq!(views.collection_count(&store, 1), ids_1.len());
        assert_eq!(views.cached_collection_count(2), None);

        // Custom property collection count matches IDs and updates after a property mutation.
        assert_eq!(views.collection_count(&store, 2), 1);
        assert_eq!(
            &*views.collection_ids(&store, 2),
            std::slice::from_ref(&alpha)
        );
        assert_eq!(views.collection_count(&store, 99), 0);
        assert!(views.collection_ids(&store, 99).is_empty());

        assert!(store.set_custom_property_value(&beta, &status, "done"));
        let next_views = store.views();
        assert!(!Arc::ptr_eq(&views, &next_views));
        for idx in 0..store.collections.len() {
            assert_eq!(next_views.cached_collection_count(idx), None);
            assert!(!next_views.has_cached_collection_ids(idx));
        }
        assert_eq!(next_views.collection_count(&store, 2), 2);
        assert_eq!(
            &*next_views.collection_ids(&store, 2),
            &[beta.clone(), alpha.clone()]
        );
    }

    #[test]
    fn tag_search_filters_before_top_eight_and_bounds_cache_at_1000_docs() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        store.docs.clear();
        for i in 0..17 {
            let name = match i {
                0 | 16 => "Old name".into(),
                _ => format!("test-label-{i:02}"),
            };
            assert!(
                store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::CreateTag(WorkspaceTag {
                            id: format!("test-tag-{i:02}"),
                            name,
                            color: String::new(),
                        }),
                        1,
                    )
                    .unwrap()
                    .is_some()
            );
        }

        for i in 0..1000 {
            let title = if i < 40 && i > 2 { "Notes" } else { "New name" };
            let updated_at_ms = if i < 40 { i / 2 + 1 } else { 1000 };
            let id = store.create_doc(title, DocMode::Page, None, updated_at_ms);
            let meta = &mut store.docs.get_mut(&id).unwrap().meta;
            if i < 40 {
                meta.tags = (0..16).map(|i| format!("test-tag-{i:02}")).collect();
                if i == 0 {
                    meta.tags.push("test-tag-16".into());
                }
                if i < 3 {
                    meta.summary = "New name".into();
                }
            }
        }
        store.reindex_all();
        let mut qs = QuickSearchState::default();
        qs.enter_tag_filter_mode();
        qs.set_query("#Old name");
        assert!(qs.items(&store).iter().any(|item| matches!(item,
            QuickSearchItem::Doc { summary, .. } if summary == "#Old name"
        )));

        assert!(store.rename_tag("test-tag-00", "New name"));
        assert!(store.rename_tag("test-tag-16", "New name"));
        assert!(
            qs.items(&store)
                .iter()
                .all(|item| matches!(item, QuickSearchItem::Command(_)))
        );

        qs.set_query("#New name");
        let found: Vec<_> = qs
            .items(&store)
            .into_iter()
            .filter_map(|item| match item {
                QuickSearchItem::Doc {
                    doc_id, summary, ..
                } => {
                    assert_eq!(summary, "#New name");
                    Some(doc_id)
                }
                _ => None,
            })
            .collect();
        let full = store.search_docs("New name", 0);
        assert_eq!(full.len(), 1000);
        assert_eq!(
            full.iter()
                .take(8)
                .filter(|hit| !hit.matched_tags.is_empty())
                .count(),
            3
        );
        assert_eq!(
            full.iter()
                .filter(|hit| !hit.matched_tags.is_empty())
                .count(),
            40
        );
        let expected: Vec<_> = full
            .iter()
            .filter(|hit| !hit.matched_tags.is_empty())
            .take(8)
            .map(|hit| hit.doc_id.as_str())
            .collect();
        assert_eq!(found.len(), 8);
        assert_eq!(found, expected);
        assert_eq!(found.iter().collect::<BTreeSet<_>>().len(), 8);

        let cached = store.search_tag_docs("New name", 8);
        assert!(Arc::ptr_eq(
            &cached,
            &store.search_tag_docs(" NEW NAME ", 8)
        ));
        for i in 1..16 {
            qs.set_query(format!("#test-label-{i:02}"));
            assert_eq!(
                qs.items(&store)
                    .into_iter()
                    .filter(|item| matches!(item, QuickSearchItem::Doc { .. }))
                    .count(),
                8
            );
        }
        let cache = store.derived.search.borrow();
        assert_eq!(cache.tag_results.len(), 16);
        assert_eq!(
            cache
                .tag_results
                .iter()
                .map(|(_, _, hits)| hits.len())
                .sum::<usize>(),
            128
        );
    }

    #[test]
    fn run_search_subsequence_fallback_matches_mixed_case_and_limit_truncation() {
        fn legacy_is_subsequence(needle: &str, haystack: &str) -> bool {
            let mut chars = needle.chars();
            let mut current = match chars.next() {
                Some(c) => c,
                None => return true,
            };
            for h in haystack.chars() {
                if h == current {
                    match chars.next() {
                        Some(next) => current = next,
                        None => return true,
                    }
                }
            }
            false
        }

        fn legacy_run_search(
            store: &DesktopDocStore,
            docs: &[SearchDocument],
            query: &str,
            limit: usize,
        ) -> Vec<SearchHit> {
            let mut hits = store.search_engine.search(docs, query, limit);
            if hits.is_empty() && !query.trim().is_empty() {
                let q = query.trim().to_ascii_lowercase();
                for d in docs {
                    if legacy_is_subsequence(&q, &d.title.to_ascii_lowercase())
                        || legacy_is_subsequence(&q, &d.body_preview.to_ascii_lowercase())
                    {
                        hits.push(SearchHit {
                            doc_id: d.id.clone(),
                            title: d.title.clone(),
                            score: 0.5,
                            title_highlights: Vec::new(),
                            matched_tags: Vec::new(),
                            body_highlights: Vec::new(),
                            updated_at_ms: d.updated_at_ms,
                        });
                    }
                }
                hits.truncate(limit);
            }
            hits
        }

        let store = DesktopDocStore::seed_showcase("2026-12-09");
        let docs = vec![
            SearchDocument {
                id: "d1".into(),
                title: "Alpha xRay Beta".into(),
                tags: Vec::new(),
                body_preview: "first summary".into(),
                updated_at_ms: 10,
            },
            SearchDocument {
                id: "d2".into(),
                title: "Unrelated".into(),
                tags: Vec::new(),
                body_preview: "Another Xray Branch".into(),
                updated_at_ms: 20,
            },
            SearchDocument {
                id: "d3".into(),
                title: "a_X_b_c".into(),
                tags: Vec::new(),
                body_preview: "third".into(),
                updated_at_ms: 30,
            },
            SearchDocument {
                id: "d4".into(),
                title: "Élan Alpha".into(),
                tags: Vec::new(),
                body_preview: "other".into(),
                updated_at_ms: 40,
            },
        ];

        for (query, limit, expected_ids) in [
            ("aXb", 1, &["d1"][..]),
            ("  AxB  ", 2, &["d1", "d2"][..]),
            ("axb", 10, &["d1", "d2", "d3"][..]),
            ("axb", 0, &[][..]),
            ("   ", 5, &[][..]),
            ("Éa", 5, &["d4"][..]),
            ("éa", 5, &[][..]),
            ("Alpha", 0, &["d4", "d1"][..]),
        ] {
            let actual = search::run_search(&store, &docs, query, limit);
            let legacy = legacy_run_search(&store, &docs, query, limit);
            assert_eq!(actual, legacy, "query={query:?} limit={limit}");
            let actual_ids: Vec<&str> = actual.iter().map(|hit| hit.doc_id.as_str()).collect();
            assert_eq!(actual_ids, expected_ids, "query={query:?} limit={limit}");
        }

        assert!(store.search_tag_docs("", 8).is_empty());
        assert!(store.search_tag_docs("   ", 8).is_empty());
        assert!(store.search_tag_docs("architecture", 0).is_empty());
    }
}
