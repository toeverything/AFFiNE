use std::{
    borrow::Borrow,
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    ops::Deref,
    rc::Rc,
    sync::Arc,
};

use affine_client::domain::BuiltinPropertySnapshot;
use affine_i18n::Key;
use affine_store::workspace_db::FavoriteKind;
use ui::{App, SharedString};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Controls, Destination, DocRowKey, display_time,
    grouping::{ExplorerGroup, build_grouped_row_keys, group_display_order, group_docs},
    normalize_timestamp,
    ordering::order_explorer_docs,
    overview::OverviewRow,
    rows::doc_title,
};
use crate::doc_store::{
    DesktopDocMeta, DesktopDocStore, DocViews, ExplorerGroupBy, ExplorerOrder,
    ExplorerPropertySnapshot,
};

thread_local! {
    static NEXT_REV: Cell<u64> = const { Cell::new(0) };
}

fn next_rev() -> u64 {
    NEXT_REV.with(|next| {
        let rev = next.get();
        next.set(rev + 1);
        rev
    })
}

/// A shared set of strings with a revision. A clone shares the set, and a change copies the set
/// only while a clone holds it. Each change takes a new revision from one counter, so two
/// different contents never have the same revision, also after a drop puts a new set at the
/// same address.
#[derive(Clone)]
pub(super) struct RevSet {
    set: Rc<BTreeSet<String>>,
    rev: u64,
}

impl Default for RevSet {
    fn default() -> Self {
        Self {
            set: Rc::default(),
            rev: next_rev(),
        }
    }
}

impl Deref for RevSet {
    type Target = BTreeSet<String>;

    fn deref(&self) -> &BTreeSet<String> {
        &self.set
    }
}

impl RevSet {
    pub(super) fn rev(&self) -> u64 {
        self.rev
    }

    pub(super) fn insert(&mut self, value: String) -> bool {
        if self.set.contains(&value) {
            return false;
        }
        self.rev = next_rev();
        Rc::make_mut(&mut self.set).insert(value)
    }

    pub(super) fn remove<Q: Ord + ?Sized>(&mut self, value: &Q) -> bool
    where
        String: Borrow<Q>,
    {
        if !self.set.contains(value) {
            return false;
        }
        self.rev = next_rev();
        Rc::make_mut(&mut self.set).remove(value)
    }

    pub(super) fn clear(&mut self) {
        if !self.set.is_empty() {
            self.replace(BTreeSet::new());
        }
    }

    pub(super) fn replace(&mut self, set: BTreeSet<String>) {
        self.set = Rc::new(set);
        self.rev = next_rev();
    }
}

pub(super) struct CachedRowDisplay {
    pub(super) doc_id: SharedString,
    pub(super) title: SharedString,
    pub(super) summary: SharedString,
    pub(super) created_label: Option<SharedString>,
    pub(super) updated_label: Option<SharedString>,
    pub(super) created_by: Option<SharedString>,
    pub(super) updated_by: Option<SharedString>,
    pub(super) tag_chips: Rc<[(SharedString, u32)]>,
}

type RowDisplayCache = RefCell<HashMap<SharedString, Rc<CachedRowDisplay>>>;

pub(super) struct CachedExplorerOrder {
    pub(super) order_ids: Rc<Vec<String>>,
    pub(super) row_keys: Rc<Vec<DocRowKey>>,
    pub(super) groups: Rc<Vec<ExplorerGroup>>,
    group_indices: Rc<HashMap<String, usize>>,
    pub(super) props: Rc<ExplorerPropertySnapshot>,
    pub(super) builtin_props: BuiltinPropertySnapshot,
    /// Monotonic generation that advances only when document order, grouping, or collapsed groups
    /// change (unchanged across scroll, selection, and theme switches).
    pub(super) layout_gen: u64,
    /// The number of rows in `order_ids` that the selection holds. It is 0 when no selection runs.
    pub(super) selected_count: usize,
    row_display: Rc<RowDisplayCache>,
}

impl CachedExplorerOrder {
    pub(super) fn group_by_key(&self, key: &str) -> Option<&ExplorerGroup> {
        let &idx = self.group_indices.get(key)?;
        self.groups.get(idx)
    }

    pub(super) fn row_display(
        &self,
        doc: &DesktopDocMeta,
        store: &DesktopDocStore,
        theme: ThemeMode,
        locale: Locale,
    ) -> Rc<CachedRowDisplay> {
        let mut rows = self.row_display.borrow_mut();
        if let Some(row) = rows.get(doc.id.as_str()) {
            return Rc::clone(row);
        }
        let views = store.views();
        let tokens = crate::theme_tokens_for(theme);
        let is_local = store.active_workspace().kind == crate::doc_store::WorkspaceKind::Local;
        let resolve_member = |user_id: Option<&str>| -> Option<SharedString> {
            if is_local {
                return None;
            }
            let id = user_id.filter(|id| !id.is_empty())?;
            Some(match store.member_display_name(id) {
                Some(name) => SharedString::from(name.to_owned()),
                None => SharedString::new_static(Key::CollabDiscussionUnknownUser.t(locale)),
            })
        };
        let builtin = self.builtin_props.doc(&doc.id);
        let row = Rc::new(CachedRowDisplay {
            doc_id: SharedString::from(&doc.id),
            title: doc_title(doc, Key::ShellWorkbenchUntitled.t(locale)),
            summary: SharedString::from(&doc.summary),
            created_label: self
                .props
                .created_at_ms
                .get(&doc.id)
                .map(|&created| display_time(Some(created)).into()),
            updated_label: doc
                .updated_date_ms
                .and_then(normalize_timestamp)
                .map(|updated| display_time(Some(updated)).into()),
            created_by: resolve_member(builtin.created_by),
            updated_by: resolve_member(builtin.updated_by),
            tag_chips: views
                .defined_doc_tags(&doc.tags)
                .into_iter()
                .map(|tag| {
                    (
                        SharedString::from(tag.definition.name.clone()),
                        tag.color(tokens),
                    )
                })
                .collect(),
        });
        rows.insert(row.doc_id.clone(), Rc::clone(&row));
        row
    }
}

const MAX_EXPLORER_ORDER_SLOTS: usize = 4;
/// Row budget across shell-retained historical LRU slots, counted by each slot's
/// `order_ids.len()` (deduplicated documents). A single oversized MRU slot is still kept,
/// while visible split panes hold their own active `Rc<ExplorerOrderCache>` only while mounted.
pub(crate) const MAX_TOTAL_CACHED_ROWS: usize = 20_000;

struct SharedPropertySnapshot {
    views: Arc<DocViews>,
    properties_key: Option<(usize, bool, Option<u64>, Option<u64>)>,
    props: Rc<ExplorerPropertySnapshot>,
}

/// Shell-scoped 4-slot MRU cache of resolved document explorer orders for the active workspace.
pub(crate) struct ExplorerOrderLru {
    workspace_id: String,
    shared_props: Option<SharedPropertySnapshot>,
    slots: Vec<Rc<ExplorerOrderCache>>,
    max_total_rows: usize,
}

impl Default for ExplorerOrderLru {
    fn default() -> Self {
        Self {
            workspace_id: String::new(),
            shared_props: None,
            slots: Vec::new(),
            max_total_rows: MAX_TOTAL_CACHED_ROWS,
        }
    }
}

impl ExplorerOrderLru {
    pub(crate) fn clear(&mut self) {
        self.workspace_id.clear();
        self.shared_props = None;
        self.slots.clear();
    }

    pub(crate) fn retain_workspace(&mut self, workspace_id: &str) {
        if !self.workspace_id.is_empty() && self.workspace_id != workspace_id {
            self.clear();
        }
    }

    pub(crate) fn total_cached_rows(&self) -> usize {
        self.slots.iter().map(|slot| slot.order_ids.len()).sum()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve(
        &mut self,
        store: &DesktopDocStore,
        pane_slot: Option<&RefCell<Option<Rc<ExplorerOrderCache>>>>,
        input_ids: Arc<[String]>,
        order: impl Into<ExplorerOrder>,
        ascending: bool,
        group_by: Option<ExplorerGroupBy>,
        collapsed: &RevSet,
        selecting: bool,
        selected: &RevSet,
        today_date: &str,
        theme: ThemeMode,
        locale: Locale,
        display_language: &str,
    ) -> CachedExplorerOrder {
        let active_workspace_id = store.active_workspace().id.as_str();
        if self.workspace_id != active_workspace_id {
            self.clear();
            self.workspace_id = active_workspace_id.to_owned();
        }

        let order = order.into();
        store.sync_property_tables();
        let views = store.views();
        let properties_key = store.properties_cache_key();
        let selecting_grouped = group_by.is_some() && selecting;
        // Revisions key the cache, so a frame compares two integers and copies no set.
        // Empty sets share a canonical key (`None`) so a freshly reconstructed `ExplorerState`
        // after returning from another route still hits the shell-scoped LRU.
        let selected_rev =
            selecting_grouped.then(|| (!selected.is_empty()).then(|| selected.rev()));
        let collapsed_rev = (group_by.is_some() && !collapsed.is_empty()).then(|| collapsed.rev());

        if self.shared_props.as_ref().is_some_and(|shared| {
            !Arc::ptr_eq(&shared.views, &views) || shared.properties_key != properties_key
        }) {
            self.shared_props = None;
        }
        let slot_generation_valid = |slot: &ExplorerOrderCache| {
            slot.workspace_id == active_workspace_id
                && Arc::ptr_eq(&slot.views, &views)
                && slot.properties_key == properties_key
        };
        self.slots.retain(|slot| slot_generation_valid(slot));

        let pane_cached = pane_slot.and_then(|pane| {
            let mut slot = pane.borrow_mut();
            if slot.as_deref().is_some_and(|c| !slot_generation_valid(c)) {
                *slot = None;
            }
            slot.as_ref().map(Rc::clone)
        });

        let layout_matches = |cached: &ExplorerOrderCache| {
            cached.order == order
                && cached.ascending == ascending
                && cached.group_by == group_by
                && cached.collapsed_rev == collapsed_rev
                && cached.today_date == today_date
                && {
                    let cached_ids = cached.input_ids.borrow();
                    Arc::ptr_eq(&cached_ids, &input_ids)
                        || cached_ids.as_ref() == input_ids.as_ref()
                }
        };
        let full_matches = |cached: &ExplorerOrderCache| {
            layout_matches(cached)
                && cached.selected_rev == selected_rev
                && cached.theme == theme
                && cached.locale == locale
                && cached.display_language == display_language
        };

        if let Some(hit_idx) = self.slots.iter().position(|cached| full_matches(cached)) {
            if hit_idx > 0 {
                self.slots[..=hit_idx].rotate_right(1);
            }
            let cached = &self.slots[0];
            *cached.input_ids.borrow_mut() = input_ids;
            if let Some(pane) = pane_slot {
                *pane.borrow_mut() = Some(Rc::clone(cached));
            }
            return cached.to_cached(selecting, selected);
        }

        if let Some(cached) = pane_cached.as_ref().filter(|cached| full_matches(cached)) {
            *cached.input_ids.borrow_mut() = input_ids;
            return cached.to_cached(selecting, selected);
        }

        let preserved_layout_gen = self
            .slots
            .iter()
            .find(|cached| layout_matches(cached))
            .map(|cached| cached.layout_gen)
            .or_else(|| {
                pane_cached
                    .as_deref()
                    .filter(|cached| layout_matches(cached))
                    .map(|cached| cached.layout_gen)
            });

        // Drop slots whose shell-global date, theme, or locale no longer match.
        self.slots.retain(|cached| {
            cached.today_date == today_date
                && cached.theme == theme
                && cached.locale == locale
                && cached.display_language == display_language
        });

        let props = if let Some(shared) = &self.shared_props {
            Rc::clone(&shared.props)
        } else {
            let props = Rc::new(store.explorer_property_snapshot());
            self.shared_props = Some(SharedPropertySnapshot {
                views: Arc::clone(&views),
                properties_key,
                props: Rc::clone(&props),
            });
            props
        };
        let builtin_props = store.builtin_property_snapshot();
        let available: Vec<&DesktopDocMeta> = input_ids
            .iter()
            .filter_map(|id| store.get_doc(id).map(|entry| &entry.meta))
            .collect();
        let docs =
            order_explorer_docs(&props, &views, &builtin_props, available, &order, ascending);

        let (groups, group_indices, order_ids, row_keys) = if let Some(ref group_by) = group_by {
            let docs_by_id: HashMap<&str, &DesktopDocMeta> =
                docs.iter().map(|doc| (doc.id.as_str(), *doc)).collect();
            let groups = Rc::new(group_docs(
                group_by,
                &docs,
                store,
                (&props, &builtin_props),
                today_date,
                theme,
                locale,
            ));
            let group_indices = Rc::new(
                groups
                    .iter()
                    .enumerate()
                    .map(|(idx, group)| (group.key.clone(), idx))
                    .collect::<HashMap<_, _>>(),
            );
            let order_ids = group_display_order(&groups);
            let row_keys = Rc::new(build_grouped_row_keys(
                &groups,
                &docs_by_id,
                &views,
                collapsed,
                (selecting_grouped, &**selected),
            ));
            (groups, group_indices, order_ids, row_keys)
        } else {
            let order_ids = Rc::new(docs.iter().map(|doc| doc.id.clone()).collect::<Vec<_>>());
            let row_keys = Rc::new(
                docs.into_iter()
                    .map(|doc| DocRowKey::explorer(doc, &views))
                    .collect(),
            );
            (
                Rc::new(Vec::new()),
                Rc::new(HashMap::new()),
                order_ids,
                row_keys,
            )
        };

        let layout_gen = preserved_layout_gen.unwrap_or_else(next_rev);
        let row_display = Rc::default();
        let fresh = Rc::new(ExplorerOrderCache {
            workspace_id: active_workspace_id.to_owned(),
            views,
            properties_key,
            props: Rc::clone(&props),
            builtin_props: builtin_props.clone(),
            input_ids: RefCell::new(input_ids),
            order,
            ascending,
            group_by,
            collapsed_rev,
            selected_rev,
            selected_count: Cell::new(None),
            today_date: today_date.to_owned(),
            theme,
            locale,
            display_language: display_language.to_owned(),
            row_display: Rc::clone(&row_display),
            layout_gen,
            order_ids: Rc::clone(&order_ids),
            row_keys: Rc::clone(&row_keys),
            groups: Rc::clone(&groups),
            group_indices: Rc::clone(&group_indices),
        });
        let selected_count = fresh.count_selected(selecting, selected);
        if let Some(pane) = pane_slot {
            *pane.borrow_mut() = Some(Rc::clone(&fresh));
        }
        self.slots.insert(0, fresh);
        self.slots.truncate(MAX_EXPLORER_ORDER_SLOTS);
        while self.slots.len() > 1 && self.total_cached_rows() > self.max_total_rows {
            self.slots.pop();
        }

        CachedExplorerOrder {
            order_ids,
            row_keys,
            groups,
            group_indices,
            props,
            builtin_props,
            layout_gen,
            selected_count,
            row_display,
        }
    }
}

pub(super) struct ExplorerOrderCache {
    workspace_id: String,
    views: Arc<DocViews>,
    properties_key: Option<(usize, bool, Option<u64>, Option<u64>)>,
    props: Rc<ExplorerPropertySnapshot>,
    builtin_props: BuiltinPropertySnapshot,
    input_ids: RefCell<Arc<[String]>>,
    order: ExplorerOrder,
    ascending: bool,
    group_by: Option<ExplorerGroupBy>,
    collapsed_rev: Option<u64>,
    selected_rev: Option<Option<u64>>,
    /// The selection revision and the selected rows of `order_ids` that it counted.
    selected_count: Cell<Option<(u64, usize)>>,
    today_date: String,
    theme: ThemeMode,
    locale: Locale,
    display_language: String,
    row_display: Rc<RowDisplayCache>,
    layout_gen: u64,
    order_ids: Rc<Vec<String>>,
    row_keys: Rc<Vec<DocRowKey>>,
    groups: Rc<Vec<ExplorerGroup>>,
    group_indices: Rc<HashMap<String, usize>>,
}

impl ExplorerOrderCache {
    fn to_cached(&self, selecting: bool, selected: &RevSet) -> CachedExplorerOrder {
        let selected_count = self.count_selected(selecting, selected);
        CachedExplorerOrder {
            order_ids: Rc::clone(&self.order_ids),
            row_keys: Rc::clone(&self.row_keys),
            groups: Rc::clone(&self.groups),
            group_indices: Rc::clone(&self.group_indices),
            props: Rc::clone(&self.props),
            builtin_props: self.builtin_props.clone(),
            layout_gen: self.layout_gen,
            selected_count,
            row_display: Rc::clone(&self.row_display),
        }
    }

    /// Counts the selected rows of `order_ids` once for each order and selection revision.
    fn count_selected(&self, selecting: bool, selected: &RevSet) -> usize {
        if !selecting {
            return 0;
        }
        if let Some((rev, count)) = self.selected_count.get()
            && rev == selected.rev()
        {
            return count;
        }
        let count = self
            .order_ids
            .iter()
            .filter(|id| selected.contains(*id))
            .count();
        self.selected_count.set(Some((selected.rev(), count)));
        count
    }
}

pub(super) struct OverviewOrderCache {
    views: Arc<DocViews>,
    key: (Destination, Option<bool>, ThemeMode, bool, u64),
    rows: Rc<[OverviewRow]>,
    keys: Rc<Vec<DocRowKey>>,
    selected_count: usize,
}

pub(super) fn favorite_kind(destination: Destination) -> FavoriteKind {
    if destination == Destination::Collections {
        FavoriteKind::Collection
    } else {
        FavoriteKind::Tag
    }
}

pub(super) fn resolve_order(
    controls: &Controls,
    destination: Destination,
    theme: ThemeMode,
    writable: bool,
    app: &App,
) -> (Rc<[OverviewRow]>, Rc<Vec<DocRowKey>>, usize) {
    let store = &controls.shell.read(app).state.store;
    let views = store.views();
    let state = controls.state.read(app);
    let order = &state.navigation_list.order;
    let sort = state.navigation_list.sort[usize::from(destination == Destination::Tags)];
    let key = (
        destination,
        sort,
        theme,
        state.selecting && writable,
        state.selected.rev(),
    );
    if let Some(cached) = order.borrow().as_ref()
        && Arc::ptr_eq(&cached.views, &views)
        && cached.key == key
    {
        return (
            cached.rows.clone(),
            cached.keys.clone(),
            cached.selected_count,
        );
    }
    let kind = favorite_kind(destination);
    let favorites: HashSet<&str> = views
        .favorites
        .iter()
        .filter(|favorite| favorite.kind == kind)
        .map(|favorite| favorite.id.as_str())
        .collect();
    let make_row = |id: &str, title: &str, color| OverviewRow {
        id: id.into(),
        title: title.into(),
        color,
        favorite: favorites.contains(id),
        selected: key.3 && state.selected.contains(id),
    };
    let mut rows: Vec<_> = match destination {
        Destination::Collections => store
            .collections
            .iter()
            .map(|entry| make_row(&entry.id, &entry.name, None))
            .collect(),
        Destination::Tags => {
            let tokens = crate::theme_tokens_for(theme);
            views
                .tags
                .iter()
                .map(|visible| {
                    let tag = &visible.definition;
                    make_row(&tag.id, &tag.name, Some(visible.color(tokens)))
                })
                .collect()
        }
        Destination::Docs => Vec::new(),
    };
    if let Some(ascending) = sort {
        affine_client::sort_slice_by(&mut rows, |a, b| {
            let name = a.title.as_ref().cmp(b.title.as_ref());
            (if ascending { name } else { name.reverse() })
                .then_with(|| a.id.as_ref().cmp(b.id.as_ref()))
        });
    } else if destination == Destination::Tags
        && let Some(dates) = store.tag_sort_dates()
    {
        // Keep the root order for equal dates and for tags without a date.
        let mut keyed: Vec<(Option<i64>, OverviewRow)> = rows
            .into_iter()
            .map(|row| (dates.get(row.id.as_ref()).copied(), row))
            .collect();
        affine_client::sort_slice_by(&mut keyed, |a, b| b.0.cmp(&a.0));
        rows = keyed.into_iter().map(|(_, row)| row).collect();
    }
    let keys = Rc::new(
        std::iter::once(DocRowKey::overview_heading())
            .chain(
                rows.iter()
                    .enumerate()
                    .map(|(i, row)| DocRowKey::overview(row.id.to_string(), i)),
            )
            .collect(),
    );
    let selected_count = rows.iter().filter(|row| row.selected).count();
    let rows: Rc<[OverviewRow]> = rows.into();
    *order.borrow_mut() = Some(OverviewOrderCache {
        views,
        key,
        rows: rows.clone(),
        keys: Rc::clone(&keys),
        selected_count,
    });
    (rows, keys, selected_count)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use affine_store::directory::DocMode;

    use super::*;
    use crate::{doc_store::DesktopDocStore, views_extra::doc_order::DocOrder};

    impl ExplorerOrderLru {
        fn with_max_total_rows(max_total_rows: usize) -> Self {
            Self {
                max_total_rows,
                ..Self::default()
            }
        }

        fn slot_count(&self) -> usize {
            self.slots.len()
        }

        fn is_empty(&self) -> bool {
            self.slots.is_empty() && self.shared_props.is_none()
        }

        fn mru_order_ids(&self) -> Option<Rc<Vec<String>>> {
            self.slots.first().map(|slot| Rc::clone(&slot.order_ids))
        }
    }

    fn resolve_visible(
        lru: &mut ExplorerOrderLru,
        store: &DesktopDocStore,
        order: DocOrder,
        ascending: bool,
    ) -> CachedExplorerOrder {
        let ids = Arc::clone(&store.views().visible);
        resolve_ids(lru, store, ids, order, ascending)
    }

    fn resolve_ids(
        lru: &mut ExplorerOrderLru,
        store: &DesktopDocStore,
        ids: Arc<[String]>,
        order: DocOrder,
        ascending: bool,
    ) -> CachedExplorerOrder {
        resolve_ids_with_pane(lru, store, None, ids, order, ascending)
    }

    fn resolve_ids_with_pane(
        lru: &mut ExplorerOrderLru,
        store: &DesktopDocStore,
        pane_slot: Option<&RefCell<Option<Rc<ExplorerOrderCache>>>>,
        ids: Arc<[String]>,
        order: DocOrder,
        ascending: bool,
    ) -> CachedExplorerOrder {
        let empty_set = RevSet::default();
        lru.resolve(
            store,
            pane_slot,
            ids,
            order,
            ascending,
            None,
            &empty_set,
            false,
            &empty_set,
            "2026-12-03",
            ThemeMode::Light,
            Locale::En,
            "en",
        )
    }

    #[test]
    fn explorer_order_cache_adopts_equal_input_slices() {
        let store = DesktopDocStore::seed_showcase("2026-12-03");
        let mut lru = ExplorerOrderLru::default();
        let visible = Arc::clone(&store.views().visible);
        let initial = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(Arc::ptr_eq(&lru.slots[0].input_ids.borrow(), &visible));

        let equal: Arc<[String]> = visible.as_ref().into();
        assert!(!Arc::ptr_eq(&visible, &equal));
        for _ in 0..2 {
            let hit = resolve_ids(
                &mut lru,
                &store,
                Arc::clone(&equal),
                DocOrder::Updated,
                false,
            );
            assert!(Rc::ptr_eq(&initial.order_ids, &hit.order_ids));
            assert!(Rc::ptr_eq(&initial.row_keys, &hit.row_keys));
            assert!(Arc::ptr_eq(&lru.slots[0].input_ids.borrow(), &equal));
        }
    }

    #[test]
    fn explorer_order_cache_hits_on_unchanged_views_and_invalidates_on_every_input_change() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let b = store.create_doc("Beta Board", DocMode::Edgeless, None, 2_000_000_000_200);
        let mut lru = ExplorerOrderLru::default();

        let cold = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert_eq!(cold.order_ids[0], b);
        assert_eq!(cold.order_ids[1], a);

        // Repeated read at identical metadata revision hits via Rc::ptr_eq.
        let hit = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(Rc::ptr_eq(&cold.order_ids, &hit.order_ids));
        assert!(Rc::ptr_eq(&cold.row_keys, &hit.row_keys));

        // Sort order and direction each produce distinct slots while sharing props.
        let by_title = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&hit.order_ids, &by_title.order_ids));
        assert!(Rc::ptr_eq(&hit.props, &by_title.props));
        assert!(
            by_title.order_ids.iter().position(|id| id == &a)
                < by_title.order_ids.iter().position(|id| id == &b)
        );

        let by_title_desc = resolve_visible(&mut lru, &store, DocOrder::Title, false);
        assert!(!Rc::ptr_eq(&by_title.order_ids, &by_title_desc.order_ids));
        assert!(Rc::ptr_eq(&by_title.props, &by_title_desc.props));
        assert!(
            by_title_desc.order_ids.iter().position(|id| id == &b)
                < by_title_desc.order_ids.iter().position(|id| id == &a)
        );

        let by_created = resolve_visible(&mut lru, &store, DocOrder::Created, true);
        assert!(!Rc::ptr_eq(&by_title_desc.order_ids, &by_created.order_ids));
        assert_eq!(lru.slot_count(), MAX_EXPLORER_ORDER_SLOTS);

        // Returning to Updated descending hits the cached slot without rebuilding.
        let base = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(Rc::ptr_eq(&cold.order_ids, &base.order_ids));

        // Renaming a doc bumps meta_rev, drops stale generation slots, and reorders immediately.
        assert!(store.rename_doc(&a, "Zeta Note", 2_000_000_000_500));
        let after_rename = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&base.order_ids, &after_rename.order_ids));
        assert_eq!(lru.slot_count(), 1);
        assert_eq!(after_rename.order_ids[0], a);

        // Adding a tag to a doc invalidates row keys immediately.
        store
            .docs
            .get_mut(&b)
            .expect("doc b")
            .meta
            .tags
            .push("architecture".into());
        store.touch_meta();
        let after_tag_add = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&after_rename.row_keys, &after_tag_add.row_keys));
        let key_before_tag_rename = after_tag_add
            .row_keys
            .iter()
            .find(|k| k.id == b)
            .expect("key b")
            .clone();

        // Renaming a workspace tag invalidates row keys via Arc<DocViews> pointer inequality.
        assert!(store.rename_tag("architecture", "Architecture v2"));
        let after_tag_rename = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(
            &after_tag_add.row_keys,
            &after_tag_rename.row_keys
        ));
        let key_after_tag_rename = after_tag_rename
            .row_keys
            .iter()
            .find(|k| k.id == b)
            .expect("key b")
            .clone();
        assert!(key_before_tag_rename != key_after_tag_rename);

        // Creating and trashing a doc each invalidate immediately.
        let c = store.create_doc("Gamma Doc", DocMode::Page, None, 2_000_000_000_900);
        let after_create = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(
            &after_tag_rename.order_ids,
            &after_create.order_ids
        ));
        assert_eq!(after_create.order_ids[0], c);

        assert!(store.trash_doc(&c, 2_000_000_000_950));
        let after_trash = resolve_visible(&mut lru, &store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&after_create.order_ids, &after_trash.order_ids));
        assert!(!after_trash.order_ids.contains(&c));

        // Changing input_ids without mutating store builds a distinct slot while keeping the prior one.
        let subset = resolve_ids(
            &mut lru,
            &store,
            Arc::from([a.clone(), b.clone()]),
            DocOrder::Updated,
            false,
        );
        assert!(!Rc::ptr_eq(&after_trash.order_ids, &subset.order_ids));
        assert_eq!(subset.order_ids.as_slice(), &[a, b]);
        assert_eq!(lru.slot_count(), 2);
    }

    #[test]
    fn row_display_is_lazy_and_follows_metadata_date_theme_and_language() {
        use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};

        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let id = store.create_doc("", DocMode::Page, None, 2_000_000_000_100);
        store
            .directory
            .db_mut()
            .edit_navigation(
                &NavigationEdit::CreateTag(WorkspaceTag {
                    id: "topic".into(),
                    name: "Topic".into(),
                    color: "var(--affine-tag-blue)".into(),
                }),
                2_000_000_001,
            )
            .expect("create the tag");
        store.load_navigation();
        store.docs.get_mut(&id).expect("document").meta.tags = vec!["topic".into()];
        store.touch_meta();

        let mut lru = ExplorerOrderLru::default();
        let empty = RevSet::default();
        let mut resolve = |store: &DesktopDocStore, date, theme, language| {
            let ids = Arc::clone(&store.views().visible);
            lru.resolve(
                store,
                None,
                ids,
                DocOrder::Updated,
                false,
                None,
                &empty,
                false,
                &empty,
                date,
                theme,
                Locale::parse(language),
                language,
            )
        };
        let display = |cached: &CachedExplorerOrder, store: &DesktopDocStore, theme, language| {
            let meta = &store.get_doc(&id).expect("document").meta;
            cached.row_display(meta, store, theme, Locale::parse(language))
        };

        let date = "2026-12-03";
        let light = ThemeMode::Light;
        let dark = ThemeMode::Dark;
        let initial = resolve(&store, date, light, "en");
        assert!(initial.row_keys.len() > 1);
        assert!(initial.row_display.as_ref().borrow().is_empty());
        let row = display(&initial, &store, light, "en");
        assert_eq!(row.title, Key::ShellWorkbenchUntitled.t(Locale::En));
        assert_eq!(row.tag_chips.as_ref(), &[("Topic".into(), 0x4f90ff)]);
        assert_eq!(initial.row_display.as_ref().borrow().len(), 1);
        let hit = resolve(&store, date, light, "en");
        assert!(Rc::ptr_eq(&row, &display(&hit, &store, light, "en")));

        let mut previous = row;
        for (date, theme, language, color) in [
            ("2026-12-04", light, "en", 0x4f90ff),
            ("2026-12-04", dark, "en", 0x4f90ff),
            ("2026-12-04", dark, "en-US", 0x4f90ff),
            ("2026-12-04", dark, "de", 0x4f90ff),
        ] {
            let cached = resolve(&store, date, theme, language);
            assert!(cached.row_display.as_ref().borrow().is_empty());
            let row = display(&cached, &store, theme, language);
            assert!(!Rc::ptr_eq(&row, &previous));
            assert_eq!(
                row.title,
                Key::ShellWorkbenchUntitled.t(Locale::parse(language))
            );
            assert_eq!(row.tag_chips.as_ref(), &[("Topic".into(), color)]);
            previous = row;
        }

        let date = "2026-12-04";
        assert!(store.rename_doc(&id, "New title", 2_000_100_000_000));
        let renamed = resolve(&store, date, dark, "de");
        assert!(renamed.row_display.as_ref().borrow().is_empty());
        let renamed = display(&renamed, &store, dark, "de");
        assert_eq!(renamed.title, "New title");
        assert_ne!(renamed.updated_label, previous.updated_label);

        assert!(store.rename_tag("topic", "New tag"));
        let retagged = resolve(&store, date, dark, "de");
        assert!(retagged.row_display.as_ref().borrow().is_empty());
        let retagged = display(&retagged, &store, dark, "de");
        assert_eq!(retagged.tag_chips.as_ref(), &[("New tag".into(), 0x4f90ff)]);
    }

    #[test]
    fn selected_count_follows_selection_revisions_order_changes_and_reused_sets() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let b = store.create_doc("Beta Board", DocMode::Edgeless, None, 2_000_000_000_200);
        let lru = RefCell::new(ExplorerOrderLru::default());
        let collapsed = RevSet::default();
        let count =
            |store: &DesktopDocStore, ids: Arc<[String]>, selecting: bool, selected: &RevSet| {
                lru.borrow_mut()
                    .resolve(
                        store,
                        None,
                        ids,
                        DocOrder::Updated,
                        false,
                        None,
                        &collapsed,
                        selecting,
                        selected,
                        "2026-12-03",
                        ThemeMode::Light,
                        Locale::En,
                        "en",
                    )
                    .selected_count
            };
        let visible = |store: &DesktopDocStore| Arc::clone(&store.views().visible);
        let cached_count = || lru.borrow().slots[0].selected_count.get();

        let mut selected = RevSet::default();
        let all = visible(&store);
        assert_eq!(count(&store, Arc::clone(&all), true, &selected), 0);
        let empty_rev = selected.rev();
        assert!(selected.insert(a.clone()));
        let one_rev = selected.rev();
        assert!(one_rev > empty_rev);
        assert!(!selected.insert(a.clone()));
        assert!(!selected.remove("missing"));
        assert_eq!(selected.rev(), one_rev);
        assert!(selected.insert(b.clone()));
        assert_eq!(count(&store, Arc::clone(&all), true, &selected), 2);
        assert_eq!(cached_count(), Some((selected.rev(), 2)));
        assert_eq!(count(&store, all, false, &selected), 0);

        // An input subset change builds a new order and counts it again.
        let subset: Arc<[String]> = Arc::from([b.clone()]);
        assert_eq!(count(&store, Arc::clone(&subset), true, &selected), 1);
        assert!(selected.remove(&b));
        assert_eq!(count(&store, subset, true, &selected), 0);

        // A trashed document leaves the order and the count.
        assert!(selected.insert(b.clone()));
        assert!(store.trash_doc(&a, 2_000_000_000_300));
        let remaining = visible(&store);
        assert_eq!(count(&store, Arc::clone(&remaining), true, &selected), 1);

        // A new set never takes the revision of a dropped one, also at the same address.
        let dropped_rev = selected.rev();
        drop(selected);
        let mut reused = RevSet::default();
        reused.replace(BTreeSet::from(["missing".to_owned()]));
        assert_ne!(reused.rev(), dropped_rev);
        assert_eq!(count(&store, Arc::clone(&remaining), true, &reused), 0);

        // A change to a shared set copies it and leaves the clone as it was.
        let shared = reused.clone();
        assert!(reused.insert(b.clone()));
        assert_ne!(shared.rev(), reused.rev());
        assert!(!shared.contains(&b));
        assert_eq!(count(&store, Arc::clone(&remaining), true, &reused), 1);
        assert_eq!(count(&store, Arc::clone(&remaining), true, &shared), 0);
        reused.clear();
        assert_eq!(count(&store, remaining, true, &reused), 0);
    }

    #[test]
    fn favorite_change_adopts_equal_row_keys_for_the_next_frame() {
        use crate::views_extra::scroll::{RowGeometry, RowLayout, RowStyle};
        use ui::px;

        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let id = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let mut lru = ExplorerOrderLru::default();
        let geometry = || RowGeometry {
            width: px(700.0),
            rem: px(16.0),
            scale: 1.0,
            text: Default::default(),
            style: RowStyle::List { selecting: false },
        };
        let mut layout = RowLayout::default();
        let initial = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        layout.configure(Rc::clone(&initial.row_keys), geometry());

        assert!(store.toggle_favorite(&id));
        let changed = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&initial.row_keys, &changed.row_keys));
        assert!(initial.row_keys == changed.row_keys);
        layout.configure(Rc::clone(&changed.row_keys), geometry());
        assert!(layout.shares_documents(&changed.row_keys));

        let next = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        assert!(layout.shares_documents(&next.row_keys));
        layout.configure(Rc::clone(&next.row_keys), geometry());
        assert!(layout.shares_documents(&next.row_keys));
    }

    #[test]
    fn lru_split_panes_with_opposite_orders_hit_without_thrashing() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("AAA First", DocMode::Page, None, 2_000_000_000_100);
        let z = store.create_doc("ZZZ Last", DocMode::Page, None, 2_000_000_000_200);
        let mut lru = ExplorerOrderLru::default();

        let asc = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        let desc = resolve_visible(&mut lru, &store, DocOrder::Title, false);
        assert_eq!(lru.slot_count(), 2);
        assert!(Rc::ptr_eq(&asc.props, &desc.props));
        assert!(
            asc.order_ids.iter().position(|id| id == &a)
                < asc.order_ids.iter().position(|id| id == &z)
        );
        assert!(
            desc.order_ids.iter().position(|id| id == &z)
                < desc.order_ids.iter().position(|id| id == &a)
        );

        for _ in 0..4 {
            let asc_hit = resolve_visible(&mut lru, &store, DocOrder::Title, true);
            let desc_hit = resolve_visible(&mut lru, &store, DocOrder::Title, false);
            assert!(Rc::ptr_eq(&asc.order_ids, &asc_hit.order_ids));
            assert!(Rc::ptr_eq(&desc.order_ids, &desc_hit.order_ids));
            assert_eq!(lru.slot_count(), 2);
        }
    }

    #[test]
    fn lru_clears_on_workspace_switch_even_with_identical_doc_ids() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let ws0_id = store.active_workspace().id.clone();
        let mut lru = ExplorerOrderLru::default();

        let ws0_order = resolve_visible(&mut lru, &store, DocOrder::Title, true);
        assert_eq!(lru.slot_count(), 1);
        assert!(!ws0_order.order_ids.is_empty());
        let shared_doc_id = ws0_order.order_ids[0].clone();

        // Switch to workspace 1 and ensure a document with the exact same ID cannot hit ws0 cache.
        let ws1_idx = store.append_local_workspace("Second Workspace".into());
        store.switch_workspace(ws1_idx);
        assert_ne!(store.active_workspace().id, ws0_id);

        let same_ids: Arc<[String]> = Arc::from([shared_doc_id.clone()]);
        let ws1_order = resolve_ids(&mut lru, &store, same_ids, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&ws0_order.order_ids, &ws1_order.order_ids));
        assert!(!Rc::ptr_eq(&ws0_order.props, &ws1_order.props));
        assert_eq!(lru.slot_count(), 1);
        assert!(ws1_order.order_ids.is_empty());

        // Switching back via retain_workspace clears immediately before any resolve call.
        lru.retain_workspace(&ws0_id);
        assert!(lru.is_empty());
        assert_eq!(lru.slot_count(), 0);
    }

    #[test]
    fn lru_enforces_row_budget_keeping_mru_and_evicting_lru() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let ids: Vec<String> = (0..6)
            .map(|i| {
                store.create_doc(
                    format!("Budget Doc {i:02}"),
                    DocMode::Page,
                    None,
                    2_000_000_000_100 + i as i64,
                )
            })
            .collect();
        // Budget of 5 rows: two 3-row views exceed 5, so the older (LRU) slot is evicted.
        let mut lru = ExplorerOrderLru::with_max_total_rows(5);
        let set_a: Arc<[String]> = Arc::from(&ids[0..3]);
        let set_b: Arc<[String]> = Arc::from(&ids[3..6]);
        let set_small: Arc<[String]> = Arc::from(&ids[0..2]);

        let first = resolve_ids(&mut lru, &store, Arc::clone(&set_a), DocOrder::Title, true);
        assert_eq!(lru.slot_count(), 1);
        assert_eq!(lru.total_cached_rows(), 3);

        // 3 + 2 = 5 <= 5: both slots stay resident.
        let second = resolve_ids(
            &mut lru,
            &store,
            Arc::clone(&set_small),
            DocOrder::Title,
            true,
        );
        assert_eq!(lru.slot_count(), 2);
        assert_eq!(lru.total_cached_rows(), 5);
        assert!(Rc::ptr_eq(
            &first.order_ids,
            &resolve_ids(&mut lru, &store, Arc::clone(&set_a), DocOrder::Title, true).order_ids
        ));
        assert!(Rc::ptr_eq(
            &second.order_ids,
            &resolve_ids(
                &mut lru,
                &store,
                Arc::clone(&set_small),
                DocOrder::Title,
                true
            )
            .order_ids
        ));

        // Adding set_b (3 rows) brings total to 8 > 5: evicts LRU (set_a), keeping set_b + set_small (5).
        let third = resolve_ids(&mut lru, &store, Arc::clone(&set_b), DocOrder::Title, true);
        assert_eq!(lru.slot_count(), 2);
        assert_eq!(lru.total_cached_rows(), 5);
        assert!(Rc::ptr_eq(
            &third.order_ids,
            &resolve_ids(&mut lru, &store, set_b, DocOrder::Title, true).order_ids
        ));
        assert!(Rc::ptr_eq(
            &second.order_ids,
            &resolve_ids(&mut lru, &store, set_small, DocOrder::Title, true).order_ids
        ));
        // set_a was evicted, so resolving it builds a new Rc.
        let rebuilt_a = resolve_ids(&mut lru, &store, set_a, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&first.order_ids, &rebuilt_a.order_ids));

        // A single view exceeding the budget still keeps that MRU slot.
        let oversized = resolve_ids(&mut lru, &store, Arc::from(ids), DocOrder::Title, true);
        assert_eq!(lru.slot_count(), 1);
        assert_eq!(lru.total_cached_rows(), 6);
        assert!(Rc::ptr_eq(
            &oversized.order_ids,
            &lru.mru_order_ids().expect("mru slot")
        ));
    }

    #[test]
    fn lru_split_panes_exceeding_row_budget_hit_via_active_order_and_release_on_drop() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let ids: Vec<String> = (0..6)
            .map(|i| {
                store.create_doc(
                    format!("Split Budget Doc {i:02}"),
                    DocMode::Page,
                    None,
                    2_000_000_000_100 + i as i64,
                )
            })
            .collect();
        let left_ids: Arc<[String]> = Arc::from(&ids[0..3]);
        let right_ids: Arc<[String]> = Arc::from(&ids[3..6]);

        let mut lru = ExplorerOrderLru::with_max_total_rows(5);
        let left_pane = RefCell::new(None);
        let right_pane = RefCell::new(None);

        let left_first = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&left_pane),
            Arc::clone(&left_ids),
            DocOrder::Title,
            true,
        );
        let right_first = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&right_pane),
            Arc::clone(&right_ids),
            DocOrder::Title,
            true,
        );
        assert_eq!(lru.total_cached_rows(), 3);

        for _ in 0..4 {
            let left_hit = resolve_ids_with_pane(
                &mut lru,
                &store,
                Some(&left_pane),
                Arc::clone(&left_ids),
                DocOrder::Title,
                true,
            );
            let right_hit = resolve_ids_with_pane(
                &mut lru,
                &store,
                Some(&right_pane),
                Arc::clone(&right_ids),
                DocOrder::Title,
                true,
            );
            assert!(Rc::ptr_eq(&left_first.order_ids, &left_hit.order_ids));
            assert!(Rc::ptr_eq(&right_first.order_ids, &right_hit.order_ids));
            assert!(lru.total_cached_rows() <= 5);
        }

        drop(left_pane);
        drop(right_pane);
        assert!(lru.total_cached_rows() <= 5);
    }

    #[test]
    fn lru_oversized_split_panes_above_default_budget_do_not_thrash_and_clear_on_workspace_switch()
    {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("Heavy Left", DocMode::Page, None, 2_000_000_000_100);
        let b = store.create_doc("Heavy Right", DocMode::Page, None, 2_000_000_000_200);
        let left_ids: Arc<[String]> = Arc::from(vec![a.clone(); 10_001]);
        let right_ids: Arc<[String]> = Arc::from(vec![b.clone(); 10_000]);

        let mut lru = ExplorerOrderLru::default();
        let left_pane = RefCell::new(None);
        let right_pane = RefCell::new(None);

        let left_first = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&left_pane),
            Arc::clone(&left_ids),
            DocOrder::Title,
            true,
        );
        let right_first = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&right_pane),
            Arc::clone(&right_ids),
            DocOrder::Title,
            false,
        );
        assert_eq!(left_first.order_ids.len(), 10_001);
        assert_eq!(right_first.order_ids.len(), 10_000);
        assert!(lru.total_cached_rows() <= MAX_TOTAL_CACHED_ROWS);

        for _ in 0..3 {
            let left_hit = resolve_ids_with_pane(
                &mut lru,
                &store,
                Some(&left_pane),
                Arc::clone(&left_ids),
                DocOrder::Title,
                true,
            );
            let right_hit = resolve_ids_with_pane(
                &mut lru,
                &store,
                Some(&right_pane),
                Arc::clone(&right_ids),
                DocOrder::Title,
                false,
            );
            assert!(Rc::ptr_eq(&left_first.order_ids, &left_hit.order_ids));
            assert!(Rc::ptr_eq(&right_first.order_ids, &right_hit.order_ids));
            assert!(lru.total_cached_rows() <= MAX_TOTAL_CACHED_ROWS);
        }

        // Switching workspace must invalidate pane active_order immediately even for equal doc IDs.
        let ws1_idx = store.append_local_workspace("Second Workspace".into());
        store.switch_workspace(ws1_idx);
        let ws1_left = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&left_pane),
            left_ids,
            DocOrder::Title,
            true,
        );
        assert!(!Rc::ptr_eq(&left_first.order_ids, &ws1_left.order_ids));
        assert!(ws1_left.order_ids.is_empty());
        let ws1_right = resolve_ids_with_pane(
            &mut lru,
            &store,
            Some(&right_pane),
            right_ids,
            DocOrder::Title,
            false,
        );
        assert!(!Rc::ptr_eq(&right_first.order_ids, &ws1_right.order_ids));
        assert!(ws1_right.order_ids.is_empty());
    }

    #[test]
    fn shell_order_cache_persists_across_routes_and_clears_on_workspace_switch_or_delete() {
        use ui::{
            AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
            px, size,
        };

        use crate::{
            DesktopAppState, DesktopRoute, register_desktop_fonts, workbench::DesktopShellView,
        };

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let first_doc = state.store.views().visible[0].clone();
        state.navigate_active_pane(DesktopRoute::AllDocs);

        let platform = HeadlessPlatform::new(1280, 720, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let window = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(720.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });

        let headless_window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let render_frame = || {
            headless_window.request_frame();
        };

        // 1. Initial AllDocs render populates the shell-scoped LRU.
        render_frame();
        let initial_all_docs = app.update(|cx| {
            window
                .read_with(cx, |view, _| {
                    let cache = view.explorer_order_cache.as_ref().borrow();
                    assert_eq!(cache.slot_count(), 1);
                    cache.mru_order_ids().expect("all docs order")
                })
                .expect("read shell")
        });

        // 2. Navigate AllDocs -> Trash -> Editor -> Journals -> AllDocs: hits cached Rc::ptr_eq.
        for route in [
            DesktopRoute::Trash,
            DesktopRoute::Doc(first_doc.clone()),
            DesktopRoute::Journals,
            DesktopRoute::AllDocs,
        ] {
            app.update(|cx| {
                window
                    .update(cx, |view, _, cx| {
                        view.state.navigate_active_pane(route);
                        cx.notify();
                    })
                    .expect("navigate");
            });
            render_frame();
        }
        app.update(|cx| {
            window
                .read_with(cx, |view, _| {
                    let cache = view.explorer_order_cache.as_ref().borrow();
                    let returned = cache.mru_order_ids().expect("all docs order after return");
                    assert!(
                        Rc::ptr_eq(&initial_all_docs, &returned),
                        "returning from Trash/Editor/Journals to AllDocs must hit cached order_ids"
                    );
                })
                .expect("read shell");
        });

        // 3. Switching to a second workspace on a pure document route clears old slots on render.
        let ws1_idx = app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    let idx = view
                        .state
                        .store
                        .append_local_workspace("Second Workspace".into());
                    view.state.switch_workspace(idx);
                    let ws1_doc = view.state.store.create_doc(
                        "WS1 Only Doc",
                        DocMode::Page,
                        None,
                        2_000_000_000_100,
                    );
                    view.state.navigate_active_pane(DesktopRoute::Doc(ws1_doc));
                    cx.notify();
                    idx
                })
                .expect("switch workspace")
        });
        assert!(ws1_idx > 0);
        render_frame();
        app.update(|cx| {
            window
                .read_with(cx, |view, _| {
                    assert!(
                        view.explorer_order_cache.as_ref().borrow().is_empty(),
                        "switching to a pure document route in another workspace must drop stale cache"
                    );
                })
                .expect("read shell");
        });

        // 4. Populate cache in workspace 1, then delete active workspace -> cleared immediately.
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.state.navigate_active_pane(DesktopRoute::AllDocs);
                    cx.notify();
                })
                .expect("navigate all docs");
        });
        render_frame();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    assert_eq!(view.explorer_order_cache.as_ref().borrow().slot_count(), 1);
                    let active_id = view.state.store.active_workspace().id.clone();
                    assert!(view.finish_delete_workspace_by_id(&active_id, cx));
                    assert!(
                        view.explorer_order_cache.as_ref().borrow().is_empty(),
                        "deleting the active workspace must clear explorer_order_cache immediately"
                    );
                })
                .expect("delete workspace");
        });
    }
}
