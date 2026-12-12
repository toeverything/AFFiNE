//! Quick Search result assembly, block-hit merging, and zero-allocation caching.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use affine_client::{Scope, SearchHit};

use crate::{
    Locale, ThemePreference,
    doc_store::{DesktopDocStore, DocViews, PageWidth, QUICK_SEARCH_DOC_LIMIT},
    split_view::{DocViewMode, SplitLayout},
    state::NavigationScope,
};

use super::{
    BlockQuery, QuickCommandId, QuickSearchItem, QuickSearchItems, QuickSearchState, RECENT_COUNT,
    RESULT_ROW, SECTION_HEADER, ShellCommand,
};

/// Single-entry cache slot ignored by `PartialEq` and cleared on `Clone`.
#[derive(Default)]
pub(super) struct QuickSearchCacheSlot(RefCell<Option<CachedQuickSearchResults>>);

impl QuickSearchCacheSlot {
    pub(super) fn clear(&self) {
        *self.0.borrow_mut() = None;
    }
}

impl Clone for QuickSearchCacheSlot {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for QuickSearchCacheSlot {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for QuickSearchCacheSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QuickSearchCacheSlot(..)")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheScalarKey {
    readonly: bool,
    page_width: Option<PageWidth>,
    tag_filter_mode: bool,
    color_mode: ThemePreference,
    locale: Locale,
    sidebar_open: bool,
    account_settings_available: bool,
    block_generation: u64,
    block_results_rev: u64,
    recent_len: usize,
}

struct CachedQuickSearchResults {
    scope: Scope,
    /// Strong handle prevents address reuse ABA across `DocViews` rebuilds.
    views: Arc<DocViews>,
    scalar: CacheScalarKey,
    query: String,
    recent: [String; RECENT_COUNT],
    output: QuickSearchItems,
}

impl CachedQuickSearchResults {
    fn matches(
        &self,
        scope: NavigationScope<'_>,
        views: &Arc<DocViews>,
        scalar: CacheScalarKey,
        query: &str,
        recent: &[&str],
    ) -> bool {
        Arc::ptr_eq(&self.views, views)
            && self.scalar == scalar
            && scope.matches(&self.scope)
            && self.query == query
            && self
                .recent
                .iter()
                .take(self.scalar.recent_len)
                .zip(recent.iter())
                .all(|(cached_id, &current_id)| cached_id == current_id)
    }
}

fn page_width_for_split(store: &DesktopDocStore, split: &SplitLayout) -> Option<PageWidth> {
    let active = split.active();
    active
        .active_route()
        .doc_id()
        .filter(|_| active.active_mode() == DocViewMode::Page && !store.is_readonly_sqlite())
        .filter(|id| store.get_doc(id).is_some_and(|entry| !entry.meta.trashed))
        .map(|id| {
            if store.effective_page_full_width(id) {
                PageWidth::Standard
            } else {
                PageWidth::Full
            }
        })
}

fn collect_recent_refs<'a>(
    store: &'a DesktopDocStore,
    split: &'a SplitLayout,
    scope: NavigationScope<'_>,
) -> ([&'a str; RECENT_COUNT], usize) {
    let active = split.active();
    let active_doc = active
        .active_route()
        .doc_id()
        .filter(|_| {
            active
                .history
                .current()
                .is_none_or(|entry| scope.matches(&entry.scope))
        })
        .filter(|&id| store.get_doc(id).is_some_and(|entry| !entry.meta.trashed));

    let mut ids = [""; RECENT_COUNT];
    let mut len = 0usize;
    if let Some(id) = active_doc {
        ids[0] = id;
        len = 1;
    }
    let needed = RECENT_COUNT - len;
    let mut top = [((std::cmp::Reverse(0u64), usize::MAX), ""); RECENT_COUNT];
    let mut top_len = 0usize;

    for (iter_idx, entry) in split.history_entries().enumerate() {
        if !scope.matches(&entry.scope) {
            continue;
        }
        let Some(id) = entry.target.doc_id().filter(|&id| active_doc != Some(id)) else {
            continue;
        };
        let rank = (std::cmp::Reverse(entry.visit_seq()), iter_idx);
        if let Some(pos) = top[..top_len].iter().position(|&(_, cur)| cur == id) {
            if rank < top[pos].0 {
                top[pos].0 = rank;
                top[..top_len].sort_unstable_by_key(|&(r, _)| r);
            }
            continue;
        }
        if top_len == needed && rank >= top[top_len - 1].0 {
            continue;
        }
        if !store.get_doc(id).is_some_and(|entry| !entry.meta.trashed) {
            continue;
        }
        if top_len < needed {
            top_len += 1;
        }
        top[top_len - 1] = (rank, id);
        top[..top_len].sort_unstable_by_key(|&(r, _)| r);
    }

    for &(_, id) in &top[..top_len] {
        ids[len] = id;
        len += 1;
    }
    (ids, len)
}

impl QuickSearchState {
    /// Compute ordered document matches + matching quick commands.
    pub fn items(&self, store: &DesktopDocStore) -> Vec<QuickSearchItem> {
        self.cached_items_with_recent(
            store,
            NavigationScope::local(&store.active_workspace().id),
            &[],
            None,
        )
        .to_vec()
    }

    #[cfg(test)]
    pub(crate) fn items_with_split(
        &self,
        store: &DesktopDocStore,
        split: &SplitLayout,
    ) -> QuickSearchItems {
        self.scoped_items(
            store,
            split,
            NavigationScope::local(&store.active_workspace().id),
        )
    }

    pub(crate) fn scoped_items(
        &self,
        store: &DesktopDocStore,
        split: &SplitLayout,
        scope: NavigationScope<'_>,
    ) -> QuickSearchItems {
        let page_width = page_width_for_split(store, split);
        let (recent_ids, recent_len) = if self.tag_filter_mode || self.has_query() {
            ([""; RECENT_COUNT], 0)
        } else {
            collect_recent_refs(store, split, scope)
        };
        self.cached_items_with_recent(store, scope, &recent_ids[..recent_len], page_width)
    }

    fn cached_items_with_recent(
        &self,
        store: &DesktopDocStore,
        scope: NavigationScope<'_>,
        recent: &[&str],
        page_width: Option<PageWidth>,
    ) -> QuickSearchItems {
        let views = store.views();
        let readonly = store.is_readonly_sqlite();
        let sidebar_open = self.sidebar_open.get();
        let scalar = CacheScalarKey {
            readonly,
            page_width,
            tag_filter_mode: self.tag_filter_mode,
            color_mode: self.color_mode,
            locale: self.locale,
            sidebar_open,
            account_settings_available: self.account_settings_available,
            block_generation: self.block_query.generation,
            block_results_rev: self.block_query.results_rev,
            recent_len: recent.len().min(RECENT_COUNT),
        };
        if let Some(cached) = self.results_cache.0.borrow().as_ref()
            && cached.matches(scope, &views, scalar, &self.query, recent)
        {
            return cached.output.clone();
        }

        let built = build_items_with_recent(self, store, &views, recent, scalar, scope);
        let ends = row_ends(&built, self.has_query());
        let output = QuickSearchItems::new(built.into(), ends.into());
        let recent_owned = std::array::from_fn(|idx| {
            recent
                .get(idx)
                .copied()
                .map(str::to_owned)
                .unwrap_or_default()
        });
        *self.results_cache.0.borrow_mut() = Some(CachedQuickSearchResults {
            scope: scope.owned(),
            views,
            scalar,
            query: self.query.clone(),
            recent: recent_owned,
            output: output.clone(),
        });
        output
    }
}

fn build_items_with_recent(
    qs: &QuickSearchState,
    store: &DesktopDocStore,
    views: &DocViews,
    recent: &[&str],
    key: CacheScalarKey,
    scope: NavigationScope<'_>,
) -> Vec<QuickSearchItem> {
    let query = qs.query.trim();
    let tag_query = qs
        .tag_filter_mode
        .then(|| query.strip_prefix('#').unwrap_or(query).trim());
    let (collections, tags) = group_matches(store, views, query, tag_query);
    let (text_hits, tag_hits) = if let Some(name) = tag_query {
        (
            Vec::new(),
            store.search_tag_docs(name, QUICK_SEARCH_DOC_LIMIT),
        )
    } else {
        let limit = if query.is_empty() {
            16
        } else {
            QUICK_SEARCH_DOC_LIMIT
        };
        (store.search_docs(query, limit), Default::default())
    };
    let visited = recent.iter().map(|&id| (id, &[][..], true));
    let matched = text_hits
        .iter()
        .map(|hit| (hit.doc_id.as_str(), hit.matched_tags.as_slice()))
        .chain(
            tag_hits
                .iter()
                .map(|hit| (hit.doc_id.as_str(), hit.matched_tags.as_slice())),
        )
        .filter(|(id, _)| !recent.contains(id))
        .map(|(id, tags)| (id, tags, false));
    let tagged_docs = if tag_query == Some("") {
        let tagged: HashSet<_> = views.tags.iter().flat_map(|tag| &tag.docs).collect();
        views
            .visible
            .iter()
            .filter(|id| tagged.contains(id))
            .take(QUICK_SEARCH_DOC_LIMIT)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let docs = visited
        .chain(matched)
        .chain(tagged_docs.iter().map(|id| (id.as_str(), &[][..], false)))
        .filter_map(|(doc_id, tags, recent)| {
            let entry = store.get_doc(doc_id)?;
            let summary = if tags.is_empty() {
                entry.meta.summary.clone()
            } else {
                tags.iter()
                    .map(|name| format!("#{name}"))
                    .collect::<Vec<_>>()
                    .join("  ")
            };
            Some(QuickSearchItem::Doc {
                doc_id: entry.meta.id.clone(),
                title: entry.meta.title.clone(),
                summary,
                recent,
            })
        })
        .take(QUICK_SEARCH_DOC_LIMIT);
    let mut out = Vec::new();
    if tag_query.is_some() {
        out.extend(tags);
        out.extend(docs);
        return out;
    }
    out.extend(docs);
    if qs
        .block_query
        .scope
        .as_ref()
        .is_some_and(|result| scope.matches(result))
    {
        merge_block_hits(&mut out, store, &qs.block_query, &text_hits);
    }
    out.extend(collections);
    out.extend(tags);
    let q = query.to_lowercase();
    for cmd in QuickCommandId::available(qs.color_mode, key.page_width) {
        if !q.is_empty() && matches!(cmd, QuickCommandId::NewPage | QuickCommandId::NewEdgeless) {
            continue;
        }
        let en_label = if cmd == QuickCommandId::ToggleSidebar {
            cmd.label_for_sidebar(Locale::En, key.sidebar_open)
        } else {
            cmd.label()
        };
        if q.is_empty()
            || en_label.to_lowercase().contains(&q)
            || cmd
                .label_for_sidebar(qs.locale, key.sidebar_open)
                .to_lowercase()
                .contains(&q)
        {
            out.push(QuickSearchItem::Command(cmd));
        }
    }
    for cmd in ShellCommand::ALL {
        if (cmd != ShellCommand::AccountSettings || qs.account_settings_available)
            && (q.is_empty()
                || cmd.label(Locale::En).to_lowercase().contains(&q)
                || cmd.label(qs.locale).to_lowercase().contains(&q))
        {
            out.push(QuickSearchItem::ShellCommand(cmd));
        }
    }
    if !query.is_empty() && !key.readonly {
        out.push(QuickSearchItem::Command(QuickCommandId::NewPage));
        out.push(QuickSearchItem::Command(QuickCommandId::NewEdgeless));
    }
    out
}

fn merge_block_hits(
    out: &mut Vec<QuickSearchItem>,
    store: &DesktopDocStore,
    block_query: &BlockQuery,
    text_hits: &[SearchHit],
) {
    if block_query.hits.is_empty() {
        return;
    }
    let body_only: HashSet<&str> = text_hits
        .iter()
        .filter(|doc| doc.title_highlights.is_empty() && doc.matched_tags.is_empty())
        .map(|doc| doc.doc_id.as_str())
        .collect();
    let mut doc_slots: HashMap<&str, Option<usize>> =
        HashMap::with_capacity(out.len() + block_query.hits.len());
    for (index, item) in out.iter().enumerate() {
        if let QuickSearchItem::Doc { doc_id, .. } = item
            && let Some(entry) = store.get_doc(doc_id)
        {
            let id = entry.meta.id.as_str();
            doc_slots
                .entry(id)
                .or_insert_with(|| body_only.contains(id).then_some(index));
        }
    }
    for hit in &block_query.hits {
        let Some(entry) = store
            .get_doc(&hit.doc_id)
            .filter(|entry| !entry.meta.trashed)
        else {
            continue;
        };
        let id = entry.meta.id.as_str();
        match doc_slots.get_mut(id) {
            None => {
                out.push(QuickSearchItem::Block {
                    hit: hit.clone(),
                    title: entry.meta.title.clone(),
                    updated_at_ms: entry.meta.updated_at_ms,
                });
                doc_slots.insert(id, None);
            }
            Some(slot @ Some(_)) => {
                if let Some(index) = slot.take()
                    && let Some(item) = out.get_mut(index)
                {
                    *item = QuickSearchItem::Block {
                        hit: hit.clone(),
                        title: entry.meta.title.clone(),
                        updated_at_ms: entry.meta.updated_at_ms,
                    };
                }
            }
            Some(None) => {}
        }
    }
}

fn group_matches(
    store: &DesktopDocStore,
    views: &DocViews,
    query: &str,
    tag_query: Option<&str>,
) -> (Vec<QuickSearchItem>, Vec<QuickSearchItem>) {
    if tag_query.is_none() && query.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let query = tag_query.unwrap_or(query).to_lowercase();
    let rank = |name: &str| {
        let name = name.to_lowercase();
        name.find(&query).map(|offset| (offset != 0, name))
    };
    let mut collections = Vec::new();
    if tag_query.is_none() {
        collections.extend(store.collections.iter().enumerate().filter_map(
            |(index, collection)| {
                Some((
                    rank(&collection.name)?,
                    QuickSearchItem::Collection {
                        collection_id: collection.id.clone(),
                        name: collection.name.clone(),
                        doc_count: views.collection_count(store, index),
                    },
                ))
            },
        ));
        collections.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let mut tags: Vec<_> = views
        .tags
        .iter()
        .filter_map(|tag| {
            Some((
                rank(&tag.definition.name)?,
                QuickSearchItem::Tag {
                    tag_name: tag.definition.id.clone(),
                    doc_count: tag.explorer_count(),
                },
            ))
        })
        .collect();
    tags.sort_by(|a, b| a.0.cmp(&b.0));
    (
        collections.into_iter().map(|(_, item)| item).collect(),
        tags.into_iter().map(|(_, item)| item).collect(),
    )
}

fn row_ends(items: &[QuickSearchItem], has_query: bool) -> Vec<f32> {
    let mut end = 0.0;
    let mut previous = "";
    items
        .iter()
        .map(|item| {
            let group = item.group_for_query(has_query);
            if group != previous {
                end += SECTION_HEADER;
                previous = group;
            }
            end += RESULT_ROW;
            end
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    #[test]
    fn shell_commands_match_the_display_language_and_english_and_check_availability() {
        let store = DesktopDocStore::seed_showcase("2026-12-02");
        let mut search = QuickSearchState {
            locale: Locale::parse("zh-Hans"),
            account_settings_available: true,
            ..Default::default()
        };
        for command in ShellCommand::ALL {
            for locale in [Locale::En, search.locale] {
                search.set_query(command.label(locale).to_uppercase());
                assert!(
                    search
                        .items(&store)
                        .contains(&QuickSearchItem::ShellCommand(command))
                );
            }
        }
        search.set_query("");
        search.account_settings_available = false;
        assert!(
            !search
                .items(&store)
                .contains(&QuickSearchItem::ShellCommand(
                    ShellCommand::AccountSettings
                ))
        );
    }

    use std::rc::Rc;

    use affine_client::search::BlockSearchHit;
    use ui::{point, px};

    use crate::split_view::DesktopRoute;

    use super::*;

    fn test_scope(store: &DesktopDocStore) -> Scope {
        Scope::new(
            affine_store::LOCAL_USER_ID,
            "https://app.affine.pro",
            &store.active_workspace().id,
        )
    }

    #[test]
    fn result_cache_rejects_block_hits_from_another_navigation_scope() {
        let store = DesktopDocStore::seed_showcase("2026-12-09");
        let id = &store.active_workspace().id;
        let first = Scope::new("lin", "https://first.example.com", id);
        let split = SplitLayout::single(first.clone(), DesktopRoute::AllDocs, DocViewMode::Page);
        let mut search = QuickSearchState::default();
        search.open();
        search.set_query("scope needle");
        search.apply_scoped_block_hits(
            &store,
            &split,
            NavigationScope::from(&first),
            vec![BlockSearchHit {
                doc_id: "doc-arch".into(),
                block_id: "match".into(),
                snippet: Vec::new(),
            }],
        );
        let (cached, _) = search
            .scoped_items(&store, &split, NavigationScope::from(&first))
            .into_parts();
        assert!(
            cached
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Block { .. }))
        );
        for other in [
            Scope::new("lin", "https://second.example.com", id),
            Scope::new("sam", "https://first.example.com", id),
            NavigationScope::local(id).owned(),
        ] {
            let (items, _) = search
                .scoped_items(&store, &split, NavigationScope::from(&other))
                .into_parts();
            assert!(!Rc::ptr_eq(&cached, &items));
            assert!(
                !items
                    .iter()
                    .any(|item| matches!(item, QuickSearchItem::Block { .. }))
            );
        }
    }

    #[test]
    fn steady_state_interactions_reuse_cached_items_and_row_ends_by_ptr() {
        let store = DesktopDocStore::seed_showcase("2026-12-09");
        let scope = test_scope(&store);
        let split = SplitLayout::single(
            scope,
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        let mut qs = QuickSearchState::default();
        qs.open();

        let first = qs.items_with_split(&store, &split);
        let (first_items, first_ends) = first.clone().into_parts();
        let total = first.len();

        // Simulate cursor blink, arrow-key selection moves, scrolling, and pointer hovers.
        for step in 0..12 {
            qs.move_selection(if step % 2 == 0 { 1 } else { -1 }, total);
            qs.scroll_y = (step as f32) * 10.0;
            qs.last_pointer_pos = Some(point(px(100.0), px(50.0 + step as f32)));
            let (next_items, next_ends) = qs.items_with_split(&store, &split).into_parts();
            assert!(
                Rc::ptr_eq(&first_items, &next_items),
                "step {step} rebuilt items"
            );
            assert!(
                Rc::ptr_eq(&first_ends, &next_ends),
                "step {step} rebuilt row_ends"
            );
        }

        // Cache slot stays transparent to Clone and PartialEq, and clears on close.
        let cloned = qs.clone();
        assert_eq!(qs, cloned);
        assert!(cloned.results_cache.0.borrow().is_none());
        qs.close();
        assert!(qs.results_cache.0.borrow().is_none());
    }

    #[test]
    fn apply_block_hits_invalidates_cache_without_bumping_generation() {
        let store = DesktopDocStore::seed_showcase("2026-12-09");
        let scope = test_scope(&store);
        let split = SplitLayout::single(
            scope,
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        let mut qs = QuickSearchState::default();
        qs.open();
        qs.set_query("quasar");
        let gen_before = qs.block_query.generation;

        let (before, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(
            !before
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Block { .. }))
        );

        let ws_id = store.active_workspace().id.clone();
        qs.apply_block_hits(
            &store,
            &split,
            &ws_id,
            vec![BlockSearchHit {
                doc_id: "doc-arch".into(),
                block_id: "blk-1".into(),
                snippet: Vec::new(),
            }],
        );
        assert_eq!(qs.block_query.generation, gen_before);
        let (after, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&before, &after));
        assert!(after.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. } if hit.doc_id == "doc-arch" && hit.block_id == "blk-1"
        )));

        // A second apply_block_hits for the same workspace still invalidates via results_rev.
        qs.apply_block_hits(
            &store,
            &split,
            &ws_id,
            vec![BlockSearchHit {
                doc_id: "doc-sync".into(),
                block_id: "blk-2".into(),
                snippet: Vec::new(),
            }],
        );
        let (updated, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&after, &updated));
        assert!(updated.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. } if hit.doc_id == "doc-sync" && hit.block_id == "blk-2"
        )));
    }

    #[test]
    fn cache_invalidates_on_every_store_split_locale_and_mode_change() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let scope = test_scope(&store);
        let mut split = SplitLayout::single(
            scope.clone(),
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        let mut qs = QuickSearchState::default();
        qs.open();

        // 1. Document title change.
        let (base, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(store.rename_doc("doc-arch", "Renamed Cache Probe", 1_764_400_000_000));
        let (after_rename, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&base, &after_rename));
        assert!(after_rename.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { doc_id, title, .. }
                if doc_id == "doc-arch" && title == "Renamed Cache Probe"
        )));

        // 2. Favorite toggle.
        let fav_before = store
            .get_doc("doc-arch")
            .expect("doc-arch")
            .meta
            .is_favorite;
        assert_eq!(store.toggle_favorite("doc-arch"), !fav_before);
        let (after_fav, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&after_rename, &after_fav));

        // 3. Trash document.
        assert!(store.trash_doc("doc-sync", 1_764_400_000_001));
        let (after_trash, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&after_fav, &after_trash));
        assert!(!after_trash.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { doc_id, .. } if doc_id == "doc-sync"
        )));

        // 4. Tag rename (query mode).
        qs.set_query("architecture");
        let (before_tag, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(store.rename_tag("architecture", "System Design"));
        let (after_tag, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&before_tag, &after_tag));
        assert!(!after_tag.iter().any(|item| matches!(
            item,
            QuickSearchItem::Tag { tag_name, .. } if tag_name == "architecture"
        )));

        // 5. Readonly toggle (`set_workspace_frozen` does not rebuild DocViews).
        let ws_id = store.active_workspace().id.clone();
        assert!(after_tag.contains(&QuickSearchItem::Command(QuickCommandId::NewPage)));
        store.set_workspace_frozen(Some(ws_id));
        let (after_readonly, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&after_tag, &after_readonly));
        assert!(!after_readonly.contains(&QuickSearchItem::Command(QuickCommandId::NewPage)));
        store.set_workspace_frozen(None);

        // 6. `default_full_width` toggle (does not rebuild DocViews).
        qs.set_query("");
        let (before_width, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(
            before_width.contains(&QuickSearchItem::Command(QuickCommandId::SetPageWidth(
                PageWidth::Full
            )))
        );
        store.default_full_width = true;
        let (after_width, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&before_width, &after_width));
        assert!(
            after_width.contains(&QuickSearchItem::Command(QuickCommandId::SetPageWidth(
                PageWidth::Standard
            )))
        );
        store.default_full_width = false;

        // 7. Split active document and history order change.
        let (before_nav, _) = qs.items_with_split(&store, &split).into_parts();
        split
            .active_mut()
            .navigate(scope, DesktopRoute::Doc("doc-board".into()), None);
        let (after_nav, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&before_nav, &after_nav));
        assert!(matches!(
            after_nav.first(),
            Some(QuickSearchItem::Doc { doc_id, recent: true, .. }) if doc_id == "doc-board"
        ));

        // 8. Locale change.
        qs.set_query(QuickCommandId::ToggleSidebar.label_for_sidebar(Locale::ZhHans, true));
        qs.locale = Locale::En;
        let (en_items, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!en_items.contains(&QuickSearchItem::Command(QuickCommandId::ToggleSidebar)));
        qs.locale = Locale::ZhHans;
        let (zh_items, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&en_items, &zh_items));
        assert!(zh_items.contains(&QuickSearchItem::Command(QuickCommandId::ToggleSidebar)));

        // 8b. Sidebar open/collapsed state change invalidates cache and swaps Collapse/Expand match.
        qs.set_sidebar_open(false);
        let (zh_collapsed_items, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&zh_items, &zh_collapsed_items));
        assert!(
            !zh_collapsed_items.contains(&QuickSearchItem::Command(QuickCommandId::ToggleSidebar))
        );
        qs.set_query(QuickCommandId::ToggleSidebar.label_for_sidebar(Locale::ZhHans, false));
        let (zh_expand_items, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(zh_expand_items.contains(&QuickSearchItem::Command(QuickCommandId::ToggleSidebar)));
        qs.set_sidebar_open(true);

        // 9. Tag filter mode toggle.
        qs.enter_tag_filter_mode();
        let (in_tag_mode, _) = qs.items_with_split(&store, &split).into_parts();
        assert!(!Rc::ptr_eq(&zh_items, &in_tag_mode));
        assert!(
            !in_tag_mode
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Command(_)))
        );
    }

    #[test]
    fn block_hit_merge_replaces_body_only_docs_dedups_and_keeps_title_matches() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let title_doc = store.create_doc("Nebula Spec", DocMode::Page, None, 2_000);
        let body_doc = store.create_doc("Field Notes", DocMode::Page, None, 1_900);
        if let Some(entry) = store.docs.get_mut(&body_doc) {
            entry.meta.summary = "Mentions nebula calibration".into();
        }
        let extra_doc = store.create_doc("Unrelated Archive", DocMode::Page, None, 1_800);
        store.reindex_all();

        let scope = test_scope(&store);
        let split = SplitLayout::single(scope, DesktopRoute::AllDocs, DocViewMode::Page);
        let mut qs = QuickSearchState::default();
        qs.open();
        qs.set_query("nebula");

        let ws_id = store.active_workspace().id.clone();
        qs.apply_block_hits(
            &store,
            &split,
            &ws_id,
            vec![
                BlockSearchHit {
                    doc_id: title_doc.clone(),
                    block_id: "blk-title".into(),
                    snippet: Vec::new(),
                },
                BlockSearchHit {
                    doc_id: body_doc.clone(),
                    block_id: "blk-body-first".into(),
                    snippet: Vec::new(),
                },
                BlockSearchHit {
                    doc_id: body_doc.clone(),
                    block_id: "blk-body-dup".into(),
                    snippet: Vec::new(),
                },
                BlockSearchHit {
                    doc_id: extra_doc.clone(),
                    block_id: "blk-extra-first".into(),
                    snippet: Vec::new(),
                },
                BlockSearchHit {
                    doc_id: extra_doc.clone(),
                    block_id: "blk-extra-dup".into(),
                    snippet: Vec::new(),
                },
            ],
        );

        let items = qs.items_with_split(&store, &split);
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { doc_id, .. } if *doc_id == title_doc
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. } if hit.doc_id == title_doc
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Doc { doc_id, .. } if *doc_id == body_doc
        )));
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. }
                if hit.doc_id == body_doc && hit.block_id == "blk-body-first"
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. } if hit.block_id == "blk-body-dup"
        )));
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. }
                if hit.doc_id == extra_doc && hit.block_id == "blk-extra-first"
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block { hit, .. } if hit.block_id == "blk-extra-dup"
        )));
    }

    #[test]
    fn block_hits_keep_document_timestamps_and_creation_stays_in_its_own_section() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        let edgeless_doc =
            store.create_doc("Canvas Spec", DocMode::Edgeless, None, 1_764_500_000_000);
        let journal_doc = store.create_doc(
            "2026-12-09",
            DocMode::Page,
            Some("2026-12-09".into()),
            1_764_600_000_000,
        );
        store.reindex_all();

        let scope = test_scope(&store);
        let split = SplitLayout::single(scope, DesktopRoute::AllDocs, DocViewMode::Page);
        let mut qs = QuickSearchState::default();
        qs.open();
        qs.set_query("sidebar");
        let ws_id = store.active_workspace().id.clone();
        qs.apply_block_hits(
            &store,
            &split,
            &ws_id,
            vec![
                BlockSearchHit {
                    doc_id: edgeless_doc.clone(),
                    block_id: "blk-e".into(),
                    snippet: Vec::new(),
                },
                BlockSearchHit {
                    doc_id: journal_doc.clone(),
                    block_id: "blk-j".into(),
                    snippet: Vec::new(),
                },
            ],
        );

        let result = qs.items_with_split(&store, &split);
        let ends = result.row_ends();
        assert!(result.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block {
                hit,
                updated_at_ms: 1_764_500_000_000,
                ..
            } if hit.doc_id == edgeless_doc
        )));
        assert!(result.iter().any(|item| matches!(
            item,
            QuickSearchItem::Block {
                hit,
                updated_at_ms: 1_764_600_000_000,
                ..
            } if hit.doc_id == journal_doc
        )));
        // `ToggleSidebar` is in `Actions` and `NewPage`/`NewEdgeless` sit in their own `Creation` group.
        let toggle_idx = result
            .iter()
            .position(|item| *item == QuickSearchItem::Command(QuickCommandId::ToggleSidebar))
            .expect("ToggleSidebar");
        let new_page_idx = result
            .iter()
            .position(|item| *item == QuickSearchItem::Command(QuickCommandId::NewPage))
            .expect("NewPage");
        assert_eq!(new_page_idx, toggle_idx + 1);
        assert_eq!(
            ends[new_page_idx] - ends[toggle_idx],
            SECTION_HEADER + RESULT_ROW
        );
    }

    #[test]
    fn quick_search_filters_collection_names_before_reading_lazy_counts() {
        use affine_store::workspace_db::{NavigationEdit, WorkspaceCollection};

        let mut store = DesktopDocStore::seed_showcase("2026-12-09");
        store.switch_workspace(1);
        store.docs.clear();
        store.collections.clear();
        let doc_a = store.create_doc("Doc A", DocMode::Page, None, 100);
        let doc_b = store.create_doc("Doc B", DocMode::Page, None, 200);
        for (i, (id, name, allow_list)) in [
            ("col-alpha", "Alpha Archive", vec![doc_a.clone()]),
            (
                "col-beta",
                "Beta Roadmap",
                vec![doc_a.clone(), doc_b.clone()],
            ),
            ("col-gamma", "Gamma Notes", vec![doc_b]),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                store
                    .directory
                    .db_mut()
                    .edit_navigation(
                        &NavigationEdit::CreateCollection(WorkspaceCollection {
                            id: id.into(),
                            name: name.into(),
                            allow_list,
                            filters: Vec::new(),
                        }),
                        i as i64 + 1,
                    )
                    .unwrap()
                    .is_some()
            );
        }
        store.load_navigation();
        store.reindex_all();

        let views = store.views();
        let mut qs = QuickSearchState::default();
        qs.open();
        qs.set_query("beta");
        let items = qs.items(&store);
        assert!(items.iter().any(|item| matches!(
            item,
            QuickSearchItem::Collection {
                collection_id,
                doc_count,
                ..
            } if collection_id == "col-beta" && *doc_count == 2
        )));
        assert_eq!(views.cached_collection_count(0), None);
        assert_eq!(views.cached_collection_count(1), Some(2));
        assert_eq!(views.cached_collection_count(2), None);
    }
}
