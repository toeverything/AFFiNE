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
    pub(super) updated_label: SharedString,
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
            updated_label: display_time(Some(doc.updated_at_ms)).into(),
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

pub(super) struct ExplorerOrderCache {
    views: Arc<DocViews>,
    properties_key: Option<(usize, bool, Option<u64>, Option<u64>)>,
    props: Rc<ExplorerPropertySnapshot>,
    builtin_props: BuiltinPropertySnapshot,
    input_ids: Arc<[String]>,
    order: ExplorerOrder,
    ascending: bool,
    group_by: Option<ExplorerGroupBy>,
    collapsed_rev: Option<u64>,
    selected_rev: Option<u64>,
    /// The selection revision and the selected rows of `order_ids` that it counted.
    selected_count: Option<(u64, usize)>,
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve(
        slot: &RefCell<Option<Self>>,
        store: &mut DesktopDocStore,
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
        let order = order.into();
        store.sync_property_tables();
        let views = store.views();
        let properties_key = store.properties_cache_key();
        let selecting_grouped = group_by.is_some() && selecting;
        // Revisions key the cache, so a frame compares two integers and copies no set.
        let selected_rev = selecting_grouped.then(|| selected.rev());
        let collapsed_rev = group_by.is_some().then(|| collapsed.rev());
        let mut cached_props: Option<Rc<ExplorerPropertySnapshot>> = None;
        let mut preserved_layout_gen: Option<u64> = None;
        if let Some(cached) = slot.borrow_mut().as_mut()
            && Arc::ptr_eq(&cached.views, &views)
            && cached.properties_key == properties_key
        {
            let layout_same = cached.order == order
                && cached.ascending == ascending
                && cached.group_by == group_by
                && cached.collapsed_rev == collapsed_rev
                && cached.today_date == today_date
                && (Arc::ptr_eq(&cached.input_ids, &input_ids)
                    || cached.input_ids.as_ref() == input_ids.as_ref());
            if layout_same
                && cached.selected_rev == selected_rev
                && cached.theme == theme
                && cached.locale == locale
                && cached.display_language == display_language
            {
                cached.input_ids = input_ids;
                let selected_count = cached.count_selected(selecting, selected);
                return CachedExplorerOrder {
                    order_ids: Rc::clone(&cached.order_ids),
                    row_keys: Rc::clone(&cached.row_keys),
                    groups: Rc::clone(&cached.groups),
                    group_indices: Rc::clone(&cached.group_indices),
                    props: Rc::clone(&cached.props),
                    builtin_props: cached.builtin_props.clone(),
                    layout_gen: cached.layout_gen,
                    selected_count,
                    row_display: Rc::clone(&cached.row_display),
                };
            }
            if layout_same {
                preserved_layout_gen = Some(cached.layout_gen);
            }
            cached_props = Some(Rc::clone(&cached.props));
        }

        let props = cached_props.unwrap_or_else(|| Rc::new(store.explorer_property_snapshot()));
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
        let mut fresh = Self {
            views,
            properties_key,
            props: Rc::clone(&props),
            builtin_props: builtin_props.clone(),
            input_ids,
            order,
            ascending,
            group_by,
            collapsed_rev,
            selected_rev,
            selected_count: None,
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
        };
        let selected_count = fresh.count_selected(selecting, selected);
        *slot.borrow_mut() = Some(fresh);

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

    /// Counts the selected rows of `order_ids` once for each order and selection revision.
    fn count_selected(&mut self, selecting: bool, selected: &RevSet) -> usize {
        if !selecting {
            return 0;
        }
        if let Some((rev, count)) = self.selected_count
            && rev == selected.rev()
        {
            return count;
        }
        let count = self
            .order_ids
            .iter()
            .filter(|id| selected.contains(*id))
            .count();
        self.selected_count = Some((selected.rev(), count));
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
        rows.sort_by(|a, b| {
            let name = a.title.as_ref().cmp(b.title.as_ref());
            (if ascending { name } else { name.reverse() })
                .then_with(|| a.id.as_ref().cmp(b.id.as_ref()))
        });
    } else if destination == Destination::Tags
        && let Some(dates) = store.tag_sort_dates()
    {
        // Keep the root order for equal dates and for tags without a date.
        rows.sort_by_cached_key(|row| std::cmp::Reverse(dates.get(row.id.as_ref()).copied()));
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
    use std::{cell::RefCell, rc::Rc};

    use affine_store::directory::DocMode;

    use super::*;
    use crate::{doc_store::DesktopDocStore, views_extra::doc_order::DocOrder};

    fn resolve_visible(
        slot: &RefCell<Option<ExplorerOrderCache>>,
        store: &mut DesktopDocStore,
        order: DocOrder,
        ascending: bool,
    ) -> CachedExplorerOrder {
        let ids = Arc::clone(&store.views().visible);
        resolve_ids(slot, store, ids, order, ascending)
    }

    fn resolve_ids(
        slot: &RefCell<Option<ExplorerOrderCache>>,
        store: &mut DesktopDocStore,
        ids: Arc<[String]>,
        order: DocOrder,
        ascending: bool,
    ) -> CachedExplorerOrder {
        let empty_set = RevSet::default();
        ExplorerOrderCache::resolve(
            slot,
            store,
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
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let slot = RefCell::new(None);
        let visible = Arc::clone(&store.views().visible);
        let initial = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(Arc::ptr_eq(
            &slot.borrow().as_ref().expect("order cache").input_ids,
            &visible,
        ));

        let equal: Arc<[String]> = visible.as_ref().into();
        assert!(!Arc::ptr_eq(&visible, &equal));
        for _ in 0..2 {
            let hit = resolve_ids(
                &slot,
                &mut store,
                Arc::clone(&equal),
                DocOrder::Updated,
                false,
            );
            assert!(Rc::ptr_eq(&initial.order_ids, &hit.order_ids));
            assert!(Rc::ptr_eq(&initial.row_keys, &hit.row_keys));
            assert!(Arc::ptr_eq(
                &slot.borrow().as_ref().expect("order cache").input_ids,
                &equal,
            ));
        }
    }

    #[test]
    fn explorer_order_cache_hits_on_unchanged_views_and_invalidates_on_every_input_change() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let b = store.create_doc("Beta Board", DocMode::Edgeless, None, 2_000_000_000_200);
        let slot = RefCell::new(None);

        let cold = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert_eq!(cold.order_ids[0], b);
        assert_eq!(cold.order_ids[1], a);

        // Repeated read at identical metadata revision hits via Rc::ptr_eq.
        let hit = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(Rc::ptr_eq(&cold.order_ids, &hit.order_ids));
        assert!(Rc::ptr_eq(&cold.row_keys, &hit.row_keys));

        // Sort order and direction each invalidate cleanly.
        let by_title = resolve_visible(&slot, &mut store, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&hit.order_ids, &by_title.order_ids));
        assert!(
            by_title.order_ids.iter().position(|id| id == &a)
                < by_title.order_ids.iter().position(|id| id == &b)
        );

        let by_title_desc = resolve_visible(&slot, &mut store, DocOrder::Title, false);
        assert!(!Rc::ptr_eq(&by_title.order_ids, &by_title_desc.order_ids));
        assert!(
            by_title_desc.order_ids.iter().position(|id| id == &b)
                < by_title_desc.order_ids.iter().position(|id| id == &a)
        );

        let by_created = resolve_visible(&slot, &mut store, DocOrder::Created, true);
        assert!(!Rc::ptr_eq(&by_title_desc.order_ids, &by_created.order_ids));

        // Re-establish Updated descending baseline before store mutations.
        let base = resolve_visible(&slot, &mut store, DocOrder::Updated, false);

        // Renaming a doc bumps meta_rev and reorders immediately.
        assert!(store.rename_doc(&a, "Zeta Note", 2_000_000_000_500));
        let after_rename = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&base.order_ids, &after_rename.order_ids));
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
        let after_tag_add = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&after_rename.row_keys, &after_tag_add.row_keys));
        let key_before_tag_rename = after_tag_add
            .row_keys
            .iter()
            .find(|k| k.id == b)
            .expect("key b")
            .clone();

        // Renaming a workspace tag invalidates row keys via Arc<DocViews> pointer inequality.
        assert!(store.rename_tag("architecture", "Architecture v2"));
        let after_tag_rename = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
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
        let after_create = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(
            &after_tag_rename.order_ids,
            &after_create.order_ids
        ));
        assert_eq!(after_create.order_ids[0], c);

        assert!(store.trash_doc(&c, 2_000_000_000_950));
        let after_trash = resolve_visible(&slot, &mut store, DocOrder::Updated, false);
        assert!(!Rc::ptr_eq(&after_create.order_ids, &after_trash.order_ids));
        assert!(!after_trash.order_ids.contains(&c));

        // Changing input_ids without mutating store invalidates via input_ids check.
        let subset = resolve_ids(
            &slot,
            &mut store,
            Arc::from([a.clone(), b.clone()]),
            DocOrder::Updated,
            false,
        );
        assert!(!Rc::ptr_eq(&after_trash.order_ids, &subset.order_ids));
        assert_eq!(subset.order_ids.as_slice(), &[a, b]);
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

        let slot = RefCell::new(None);
        let empty = RevSet::default();
        let resolve = |store: &mut DesktopDocStore, date, theme, language| {
            let ids = Arc::clone(&store.views().visible);
            ExplorerOrderCache::resolve(
                &slot,
                store,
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
        let initial = resolve(&mut store, date, light, "en");
        assert!(initial.row_keys.len() > 1);
        assert!(initial.row_display.as_ref().borrow().is_empty());
        let row = display(&initial, &store, light, "en");
        assert_eq!(row.title, Key::ShellWorkbenchUntitled.t(Locale::En));
        assert_eq!(row.tag_chips.as_ref(), &[("Topic".into(), 0x4f90ff)]);
        assert_eq!(initial.row_display.as_ref().borrow().len(), 1);
        let hit = resolve(&mut store, date, light, "en");
        assert!(Rc::ptr_eq(&row, &display(&hit, &store, light, "en")));

        let mut previous = row;
        for (date, theme, language, color) in [
            ("2026-12-04", light, "en", 0x4f90ff),
            ("2026-12-04", dark, "en", 0x4f90ff),
            ("2026-12-04", dark, "en-US", 0x4f90ff),
            ("2026-12-04", dark, "de", 0x4f90ff),
        ] {
            let cached = resolve(&mut store, date, theme, language);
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
        let renamed = resolve(&mut store, date, dark, "de");
        assert!(renamed.row_display.as_ref().borrow().is_empty());
        let renamed = display(&renamed, &store, dark, "de");
        assert_eq!(renamed.title, "New title");
        assert_ne!(renamed.updated_label, previous.updated_label);

        assert!(store.rename_tag("topic", "New tag"));
        let retagged = resolve(&mut store, date, dark, "de");
        assert!(retagged.row_display.as_ref().borrow().is_empty());
        let retagged = display(&retagged, &store, dark, "de");
        assert_eq!(retagged.tag_chips.as_ref(), &[("New tag".into(), 0x4f90ff)]);
    }

    #[test]
    fn selected_count_follows_selection_revisions_order_changes_and_reused_sets() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let a = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let b = store.create_doc("Beta Board", DocMode::Edgeless, None, 2_000_000_000_200);
        let slot = RefCell::new(None);
        let collapsed = RevSet::default();
        let count = |store: &mut DesktopDocStore,
                     ids: Arc<[String]>,
                     selecting: bool,
                     selected: &RevSet| {
            ExplorerOrderCache::resolve(
                &slot,
                store,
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
        let cached_count = || slot.borrow().as_ref().expect("order cache").selected_count;

        let mut selected = RevSet::default();
        let all = visible(&store);
        assert_eq!(count(&mut store, Arc::clone(&all), true, &selected), 0);
        let empty_rev = selected.rev();
        assert!(selected.insert(a.clone()));
        let one_rev = selected.rev();
        assert!(one_rev > empty_rev);
        assert!(!selected.insert(a.clone()));
        assert!(!selected.remove("missing"));
        assert_eq!(selected.rev(), one_rev);
        assert!(selected.insert(b.clone()));
        assert_eq!(count(&mut store, Arc::clone(&all), true, &selected), 2);
        assert_eq!(cached_count(), Some((selected.rev(), 2)));
        assert_eq!(count(&mut store, all, false, &selected), 0);

        // An input subset change builds a new order and counts it again.
        let subset: Arc<[String]> = Arc::from([b.clone()]);
        assert_eq!(count(&mut store, Arc::clone(&subset), true, &selected), 1);
        assert!(selected.remove(&b));
        assert_eq!(count(&mut store, subset, true, &selected), 0);

        // A trashed document leaves the order and the count.
        assert!(selected.insert(b.clone()));
        assert!(store.trash_doc(&a, 2_000_000_000_300));
        let remaining = visible(&store);
        assert_eq!(
            count(&mut store, Arc::clone(&remaining), true, &selected),
            1
        );

        // A new set never takes the revision of a dropped one, also at the same address.
        let dropped_rev = selected.rev();
        drop(selected);
        let mut reused = RevSet::default();
        reused.replace(BTreeSet::from(["missing".to_owned()]));
        assert_ne!(reused.rev(), dropped_rev);
        assert_eq!(count(&mut store, Arc::clone(&remaining), true, &reused), 0);

        // A change to a shared set copies it and leaves the clone as it was.
        let shared = reused.clone();
        assert!(reused.insert(b.clone()));
        assert_ne!(shared.rev(), reused.rev());
        assert!(!shared.contains(&b));
        assert_eq!(count(&mut store, Arc::clone(&remaining), true, &reused), 1);
        assert_eq!(count(&mut store, Arc::clone(&remaining), true, &shared), 0);
        reused.clear();
        assert_eq!(count(&mut store, remaining, true, &reused), 0);
    }

    #[test]
    fn favorite_change_adopts_equal_row_keys_for_the_next_frame() {
        use crate::views_extra::scroll::{RowGeometry, RowLayout, RowStyle};
        use ui::px;

        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let id = store.create_doc("Alpha Note", DocMode::Page, None, 2_000_000_000_100);
        let slot = RefCell::new(None);
        let geometry = || RowGeometry {
            width: px(700.0),
            rem: px(16.0),
            scale: 1.0,
            text: Default::default(),
            style: RowStyle::List { selecting: false },
        };
        let mut layout = RowLayout::default();
        let initial = resolve_visible(&slot, &mut store, DocOrder::Title, true);
        layout.configure(Rc::clone(&initial.row_keys), geometry());

        assert!(store.toggle_favorite(&id));
        let changed = resolve_visible(&slot, &mut store, DocOrder::Title, true);
        assert!(!Rc::ptr_eq(&initial.row_keys, &changed.row_keys));
        assert!(initial.row_keys == changed.row_keys);
        layout.configure(Rc::clone(&changed.row_keys), geometry());
        assert!(layout.shares_documents(&changed.row_keys));

        let next = resolve_visible(&slot, &mut store, DocOrder::Title, true);
        assert!(layout.shares_documents(&next.row_keys));
        layout.configure(Rc::clone(&next.row_keys), geometry());
        assert!(layout.shares_documents(&next.row_keys));
    }
}
