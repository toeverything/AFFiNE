//! Cached collection and tag matching for the mobile `Search` tab.

use std::collections::BTreeMap;

use crate::state::{MobileAppState, WorkspaceTagOrder};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NavSearchItem {
    pub(super) id: ui::SharedString,
    pub(super) name: ui::SharedString,
    pub(super) row_id: ui::SharedString,
    pub(super) color: Option<ui::SharedString>,
}

#[derive(Default)]
pub(in crate::views) struct SearchFilterCache {
    populated: bool,
    workspace_id: String,
    docs_rev: u64,
    navigation_rev: u64,
    collections: Vec<crate::state::MobileCollection>,
    tags: Vec<(String, String)>,
    tag_order: WorkspaceTagOrder,
    tag_colors: BTreeMap<String, String>,
    query: String,
    pub(super) trimmed_empty: bool,
    pub(super) matched_collections: Vec<NavSearchItem>,
    pub(super) matched_tags: Vec<NavSearchItem>,
    pub(super) doc_tag_positions: Vec<Vec<usize>>,
    pub(super) has_exact_title_hit: bool,
    #[cfg(test)]
    builds: u64,
}

impl SearchFilterCache {
    pub(super) fn resolve(&mut self, state: &MobileAppState, hits: &[affine_client::SearchHit]) {
        let ws = state.active_workspace();
        let docs_rev = ws.docs_revision();
        if self.populated
            && self.workspace_id == ws.scope.workspace_id
            && self.docs_rev == docs_rev
            && self.navigation_rev == ws.navigation_revision
            && self.query == state.search_query
            && self.collections == ws.collections
            && self.tags == ws.tags
            && self.tag_colors == ws.tag_colors
        {
            return;
        }
        #[cfg(test)]
        {
            self.builds += 1;
        }
        self.populated = true;
        self.workspace_id.clone_from(&ws.scope.workspace_id);
        self.docs_rev = docs_rev;
        self.navigation_rev = ws.navigation_revision;
        self.collections.clone_from(&ws.collections);
        if self.tags != ws.tags {
            self.tags.clone_from(&ws.tags);
            self.tag_order = WorkspaceTagOrder::new(&ws.tags);
        }
        self.tag_colors.clone_from(&ws.tag_colors);
        self.query.clone_from(&state.search_query);
        let trimmed = state.search_query.trim();
        self.trimmed_empty = trimmed.is_empty();
        self.doc_tag_positions.clear();
        if !self.trimmed_empty {
            self.doc_tag_positions.extend(
                hits.iter()
                    .map(|hit| self.tag_order.ordered(&hit.matched_tags)),
            );
        }
        let (collections, tags) = search_nav_matches(ws, trimmed);
        self.matched_collections = collections
            .into_iter()
            .map(|(id, name)| NavSearchItem {
                row_id: ui::SharedString::from(format!("mobile.search.collection.{id}")),
                id: ui::SharedString::from(id),
                name: ui::SharedString::from(name),
                color: None,
            })
            .collect();
        self.matched_tags = tags
            .into_iter()
            .map(|(id, name)| NavSearchItem {
                row_id: ui::SharedString::from(format!("mobile.search.tag.{id}")),
                id: ui::SharedString::from(id),
                name: ui::SharedString::from(name),
                color: ws.tag_colors.get(id).cloned().map(ui::SharedString::from),
            })
            .collect();
        if trimmed.is_empty() {
            self.has_exact_title_hit = false;
            return;
        }
        self.has_exact_title_hit = crate::a11y::search_has_exact_title_hit(hits, trimmed);
    }
}

#[inline]
fn contains_ascii_icase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The `(id, name)` of the collections and tags that `Search` lists for the trimmed query
/// `trimmed`: up to 20 of each whose name holds the query, or, for an empty query, the `Recent`
/// list of `0.27.5` (the first 3 collections and the 3 newest tags).
pub(crate) fn search_nav_matches<'a>(
    ws: &'a crate::state::WorkspaceData,
    trimmed: &str,
) -> (Vec<(&'a str, &'a str)>, Vec<(&'a str, &'a str)>) {
    let collections = ws
        .collections
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()));
    let tags = ws
        .tags
        .iter()
        .map(|(id, name)| (id.as_str(), name.as_str()));
    if trimmed.is_empty() {
        return (collections.take(3).collect(), tags.rev().take(3).collect());
    }
    let query_ascii = trimmed.is_ascii();
    let mut query_lower: Option<String> = None;
    let mut holds = |name: &str| -> bool {
        if query_ascii && name.is_ascii() {
            contains_ascii_icase(name, trimmed)
        } else {
            let needle = query_lower.get_or_insert_with(|| trimmed.to_lowercase());
            name.to_lowercase().contains(needle.as_str())
        }
    };
    (
        collections
            .filter(|(_, name)| holds(name))
            .take(20)
            .collect(),
        tags.filter(|(_, name)| holds(name)).take(20).collect(),
    )
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::SearchFilterCache;
    use crate::{
        Locale, MobileCollection, MobileDocRecord, seed_showcase_state,
        state::{DocMode, NavigationTargets},
    };

    #[test]
    fn search_filter_cache_invalidates_on_query_docs_collections_and_tags() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let mut cache = SearchFilterCache::default();

        state.search_query = "alpha".into();
        let hits = state.search_route_hits();
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 1);
        assert!(!cache.has_exact_title_hit);

        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 1);

        // Query change invalidates immediately.
        state.search_query = "core".into();
        let hits = state.search_route_hits();
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 2);
        assert_eq!(cache.matched_collections.len(), 1);

        // Collection mutation invalidates even without query change.
        let ws = state.active_workspace_mut();
        let mut targets = NavigationTargets {
            tags: ws.tags.clone(),
            tag_colors: ws.tag_colors.clone(),
            collections: ws.collections.clone(),
            collection_rules: ws.collection_rules.clone(),
            page_widths: ws.doc_page_widths.clone(),
            edgeless_themes: ws.doc_edgeless_themes.clone(),
            creators: ws.doc_creators.clone(),
            updaters: ws.doc_updaters.clone(),
            doc_properties: ws.doc_properties.clone(),
            tags_property_deleted: ws.tags_property_deleted,
            templates: ws.template_docs.clone(),
        };
        targets.collections.push(MobileCollection {
            id: "col-core-2".into(),
            name: "Core Followup".into(),
            doc_ids: Vec::new(),
        });
        ws.set_navigation_targets(targets);
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 3);
        assert_eq!(cache.matched_collections.len(), 2);

        // Tag mutation invalidates immediately (including direct Vec push).
        state
            .active_workspace_mut()
            .tags
            .push(("tag-core-extra".into(), "Core Tag".into()));
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 4);
        let tag_item = cache
            .matched_tags
            .iter()
            .find(|item| item.id.as_ref() == "tag-core-extra")
            .expect("matched tag present");
        assert_eq!(tag_item.color, None);

        // Tag color update invalidates cache and propagates resolved color token.
        state.active_workspace_mut().tag_colors.insert(
            "tag-core-extra".into(),
            "var(--affine-palette-line-green)".into(),
        );
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 5);
        assert_eq!(
            cache
                .matched_tags
                .iter()
                .find(|item| item.id.as_ref() == "tag-core-extra")
                .and_then(|item| item.color.as_deref()),
            Some("var(--affine-palette-line-green)")
        );

        // Document addition matching exact title invalidates `has_exact_title_hit`.
        state
            .active_workspace_mut()
            .docs_mut()
            .push(MobileDocRecord {
                id: "doc-core-exact".into(),
                title: "Core".into(),
                body_preview: String::new(),
                tags: Vec::new(),
                updated_date_ms: Some(1),
                updated_at_ms: 1,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            });
        let hits = state.search_route_hits();
        cache.resolve(&state, &hits);
        assert_eq!(cache.builds, 6);
        assert!(cache.has_exact_title_hit);
    }

    #[test]
    fn empty_query_lists_the_first_three_collections_and_the_three_newest_tags() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.collections = (0..5)
            .map(|i| MobileCollection {
                id: format!("col-{i}"),
                name: format!("Collection {i}"),
                doc_ids: Vec::new(),
            })
            .collect();
        ws.tags = (0..5)
            .map(|i| (format!("tag-{i}"), format!("Tag {i}")))
            .collect();
        let ws = state.active_workspace();
        for (query, collections, tags) in [
            (
                "",
                vec!["col-0", "col-1", "col-2"],
                vec!["tag-4", "tag-3", "tag-2"],
            ),
            (
                "  ",
                vec!["col-0", "col-1", "col-2"],
                vec!["tag-4", "tag-3", "tag-2"],
            ),
            ("collection 4", vec!["col-4"], vec![]),
            ("TAG 1", vec![], vec!["tag-1"]),
        ] {
            let (found_collections, found_tags) = super::search_nav_matches(ws, query.trim());
            assert_eq!(ids(found_collections), collections, "{query:?}");
            assert_eq!(ids(found_tags), tags, "{query:?}");
        }
        fn ids<'a>(rows: Vec<(&'a str, &'a str)>) -> Vec<&'a str> {
            rows.into_iter().map(|(id, _)| id).collect()
        }
    }

    #[test]
    fn search_nav_matches_matches_unicode_and_ascii_equivalently() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.collections = vec![
            MobileCollection {
                id: "c-ascii".into(),
                name: "Alpha Project".into(),
                doc_ids: Vec::new(),
            },
            MobileCollection {
                id: "c-cjk".into(),
                name: "设计文档库".into(),
                doc_ids: Vec::new(),
            },
            MobileCollection {
                id: "c-sharp-s".into(),
                name: "Straße Notes".into(),
                doc_ids: Vec::new(),
            },
        ];
        ws.tags = vec![
            ("t-ascii".into(), "Perf-Opt".into()),
            ("t-cjk".into(), "移动端".into()),
            ("t-cafe".into(), "Café".into()),
        ];
        let ws = state.active_workspace();
        assert!(super::contains_ascii_icase("anything", ""));
        assert!(super::contains_ascii_icase("", ""));
        for query in [
            "alpha", "ALPHA", "设计", "ss", "perf", "移动", "café", "CAFÉ",
        ] {
            let (cols, tags) = super::search_nav_matches(ws, query);
            let needle = query.to_lowercase();
            let expected_cols: Vec<_> = ws
                .collections
                .iter()
                .filter(|c| c.name.to_lowercase().contains(&needle))
                .take(20)
                .map(|c| (c.id.as_str(), c.name.as_str()))
                .collect();
            let expected_tags: Vec<_> = ws
                .tags
                .iter()
                .filter(|(_, name)| name.to_lowercase().contains(&needle))
                .take(20)
                .map(|(id, name)| (id.as_str(), name.as_str()))
                .collect();
            assert_eq!(cols, expected_cols, "collections mismatch for {query:?}");
            assert_eq!(tags, expected_tags, "tags mismatch for {query:?}");
        }
    }
}
