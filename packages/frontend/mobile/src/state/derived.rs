//! Revision-keyed caches derived from one workspace slice (search hits, drawer sections, and
//! Explorer lists) with deterministic work counters.

use std::{
    cmp::Reverse,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use std::collections::BTreeMap;

use affine_client::{SearchHit, WorkspaceBreadcrumbSnapshot, search::SearchDocumentRef};

use super::MobileAppState;
use crate::{explorer_model::ExplorerModel, home_model::HomeModel, strings::MobileLocale};

/// Most search hits the shell shows.
pub(crate) const SEARCH_HIT_LIMIT: usize = 20;
/// Favorites, recent, and all-docs rows the workspace drawer can show at most.
pub(crate) const DRAWER_FAVORITES: usize = 2;
pub(crate) const DRAWER_RECENT: usize = 3;
pub(crate) const DRAWER_ALL_DOCS: usize = 6;

/// Deterministic counts of the derived work done for one workspace slice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkStats {
    /// Document `id -> index` table builds.
    pub index_builds: u64,
    /// Search result builds.
    pub search_builds: u64,
    /// Workspace drawer section builds.
    pub drawer_builds: u64,
    /// Explorer list builds.
    pub explorer_builds: u64,
    /// Home list builds.
    pub home_builds: u64,
    /// Breadcrumb snapshot builds.
    pub breadcrumb_builds: u64,
    /// Live document clock table builds for backlink lookups.
    pub live_clocks_builds: u64,
    /// List rows that the last Explorer frame built.
    pub explorer_mounted_rows: u64,
    /// Document rows that the last Home frame built.
    pub home_mounted_rows: u64,
}

/// `(favorites, recent, all docs)` drawer rows of `(doc_id, display title)`, capped at the
/// counts the drawer can show.
#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct DrawerSections {
    pub favorites: Vec<(String, String)>,
    pub recent: Vec<(String, String)>,
    pub all_docs: Vec<(String, String)>,
}

struct SearchKey {
    query: String,
    docs_rev: u64,
}

struct BreadcrumbKey {
    locale: MobileLocale,
    docs_rev: u64,
    folders_resolved: bool,
    folder_revision: u64,
    collections: Vec<super::MobileCollection>,
    tags: Vec<(String, String)>,
}

impl BreadcrumbKey {
    fn matches(&self, state: &MobileAppState) -> bool {
        let ws = state.active_workspace();
        self.docs_rev == ws.docs_revision()
            && self.folder_revision == ws.folder_revision
            && self.folders_resolved == ws.folders_resolved
            && self.locale == state.locale()
            && self.collections == ws.collections
            && self.tags == ws.tags
    }
}

struct DrawerKey {
    filter: String,
    locale: MobileLocale,
    docs_rev: u64,
}

type Slot<K, V> = Mutex<Option<(K, Arc<V>)>>;

#[derive(Default)]
pub(crate) struct DerivedCache {
    search: Slot<SearchKey, Vec<SearchHit>>,
    drawer: Slot<DrawerKey, DrawerSections>,
    pub(crate) explorer: Slot<crate::explorer_model::ExplorerKey, ExplorerModel>,
    pub(crate) home: Slot<crate::home_model::HomeKey, HomeModel>,
    breadcrumb: Slot<BreadcrumbKey, WorkspaceBreadcrumbSnapshot>,
    live_clocks: Slot<u64, BTreeMap<String, u64>>,
    index_builds: AtomicU64,
    breadcrumb_builds: AtomicU64,
    live_clocks_builds: AtomicU64,
    search_builds: AtomicU64,
    drawer_builds: AtomicU64,
    explorer_builds: AtomicU64,
    home_builds: AtomicU64,
    explorer_mounted_rows: AtomicU64,
    home_mounted_rows: AtomicU64,
}

/// A cloned slice starts with empty caches and zero counters.
impl Clone for DerivedCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl fmt::Debug for DerivedCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DerivedCache")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

/// Return the cached value of `slot` when `is_current` accepts its key, or build, count, and
/// store a new one.
pub(crate) fn cached<K, V>(
    slot: &Slot<K, V>,
    counter: &AtomicU64,
    is_current: impl FnOnce(&K) -> bool,
    build: impl FnOnce() -> (K, V),
) -> Arc<V> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((key, value)) = guard.as_ref()
        && is_current(key)
    {
        return Arc::clone(value);
    }
    counter.fetch_add(1, Ordering::Relaxed);
    let (key, value) = build();
    let value = Arc::new(value);
    *guard = Some((key, Arc::clone(&value)));
    value
}

impl DerivedCache {
    pub(crate) fn stats(&self) -> WorkStats {
        WorkStats {
            index_builds: self.index_builds.load(Ordering::Relaxed),
            search_builds: self.search_builds.load(Ordering::Relaxed),
            drawer_builds: self.drawer_builds.load(Ordering::Relaxed),
            explorer_builds: self.explorer_builds.load(Ordering::Relaxed),
            home_builds: self.home_builds.load(Ordering::Relaxed),
            breadcrumb_builds: self.breadcrumb_builds.load(Ordering::Relaxed),
            live_clocks_builds: self.live_clocks_builds.load(Ordering::Relaxed),
            explorer_mounted_rows: self.explorer_mounted_rows.load(Ordering::Relaxed),
            home_mounted_rows: self.home_mounted_rows.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn count_index_build(&self) {
        self.index_builds.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn explorer_builds(&self) -> &AtomicU64 {
        &self.explorer_builds
    }

    pub(crate) fn home_builds(&self) -> &AtomicU64 {
        &self.home_builds
    }

    pub(crate) fn record_explorer_mounted_rows(&self, rows: usize) {
        self.explorer_mounted_rows
            .store(rows as u64, Ordering::Relaxed);
    }

    pub(crate) fn record_home_mounted_rows(&self, rows: usize) {
        self.home_mounted_rows.store(rows as u64, Ordering::Relaxed);
    }
}

impl MobileAppState {
    /// Ordered search hits of the active workspace for `search_query`, shared by the Search view
    /// and the accessibility tree until the query or a document changes.
    pub fn search_hits(&self) -> Arc<Vec<SearchHit>> {
        let ws = self.active_workspace();
        let docs_rev = ws.docs_revision();
        cached(
            &ws.derived.search,
            &ws.derived.search_builds,
            |key| key.docs_rev == docs_rev && key.query == self.search_query,
            || {
                let docs = ws
                    .docs()
                    .iter()
                    .filter(|d| !d.trashed)
                    .map(|d| SearchDocumentRef {
                        id: &d.id,
                        title: &d.title,
                        tags: &d.tags,
                        body_preview: &d.body_preview,
                        updated_at_ms: d.updated_at_ms,
                    });
                let hits =
                    self.search_engine
                        .search_refs(docs, &self.search_query, SEARCH_HIT_LIMIT);
                let key = SearchKey {
                    query: self.search_query.clone(),
                    docs_rev,
                };
                (key, hits)
            },
        )
    }

    /// Filtered, ordered drawer rows of the active workspace for `drawer_filter`.
    pub(crate) fn drawer_sections(&self) -> Arc<DrawerSections> {
        let ws = self.active_workspace();
        let docs_rev = ws.docs_revision();
        let locale = self.locale();
        cached(
            &ws.derived.drawer,
            &ws.derived.drawer_builds,
            |key| {
                key.docs_rev == docs_rev && key.locale == locale && key.filter == self.drawer_filter
            },
            || {
                let key = DrawerKey {
                    filter: self.drawer_filter.clone(),
                    locale,
                    docs_rev,
                };
                (key, build_drawer_sections(self))
            },
        )
    }

    /// Breadcrumb snapshot of the active workspace, rebuilt only when a document, folder,
    /// collection, tag, or the locale changes.
    pub(crate) fn cached_breadcrumb_snapshot(&mut self) -> Arc<WorkspaceBreadcrumbSnapshot> {
        {
            let derived = &self.active_workspace().derived;
            let slot = derived.breadcrumb.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((key, snapshot)) = slot.as_ref()
                && key.matches(self)
            {
                return Arc::clone(snapshot);
            }
        }
        let snapshot = Arc::new(self.breadcrumb_snapshot());
        let ws = self.active_workspace();
        let key = BreadcrumbKey {
            locale: self.locale(),
            docs_rev: ws.docs_revision(),
            folders_resolved: ws.folders_resolved,
            folder_revision: ws.folder_revision,
            collections: ws.collections.clone(),
            tags: ws.tags.clone(),
        };
        ws.derived.breadcrumb_builds.fetch_add(1, Ordering::Relaxed);
        *ws.derived
            .breadcrumb
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((key, Arc::clone(&snapshot)));
        snapshot
    }

    /// Clocks of the live (non-trashed) documents of the active workspace for backlink lookups.
    pub(crate) fn live_doc_clocks(&self) -> Arc<BTreeMap<String, u64>> {
        let ws = self.active_workspace();
        let docs_rev = ws.docs_revision();
        cached(
            &ws.derived.live_clocks,
            &ws.derived.live_clocks_builds,
            |rev| *rev == docs_rev,
            || {
                let clocks = ws
                    .docs()
                    .iter()
                    .filter(|d| !d.trashed)
                    .map(|d| (d.id.clone(), d.clock))
                    .collect();
                (docs_rev, clocks)
            },
        )
    }

    /// Deterministic derived-work counters of the active workspace.
    pub fn work_stats(&self) -> WorkStats {
        self.active_workspace().derived.stats()
    }
}

fn contains_ascii_case_insensitive(
    hay: &str,
    needle_ascii_lower: &str,
    scratch: &mut String,
) -> bool {
    scratch.clear();
    scratch.push_str(hay);
    scratch.make_ascii_lowercase();
    scratch.contains(needle_ascii_lower)
}

fn build_drawer_sections(state: &MobileAppState) -> DrawerSections {
    let locale = state.locale();
    let needle = state.drawer_filter.trim().to_ascii_lowercase();
    let row = |d: &super::MobileDocRecord| (d.id.clone(), d.display_title(locale));
    let mut sections = DrawerSections::default();
    // Top recent documents by `updated_at_ms`, ties in list order (a stable sort prefix).
    let mut recent: Vec<(Reverse<i64>, usize, &super::MobileDocRecord)> = Vec::new();
    let mut scratch = String::new();
    let active = state
        .active_workspace()
        .docs()
        .iter()
        .filter(|d| !d.trashed)
        .filter(|d| {
            needle.is_empty()
                || contains_ascii_case_insensitive(&d.title, &needle, &mut scratch)
                || contains_ascii_case_insensitive(&d.body_preview, &needle, &mut scratch)
                || d.tags
                    .iter()
                    .any(|t| contains_ascii_case_insensitive(t, &needle, &mut scratch))
        });
    for (pos, doc) in active.enumerate() {
        if doc.is_favorite && sections.favorites.len() < DRAWER_FAVORITES {
            sections.favorites.push(row(doc));
        }
        if sections.all_docs.len() < DRAWER_ALL_DOCS {
            sections.all_docs.push(row(doc));
        }
        let entry = (Reverse(doc.updated_at_ms), pos, doc);
        let at = recent.partition_point(|e| (e.0, e.1) <= (entry.0, entry.1));
        if at < DRAWER_RECENT {
            recent.insert(at, entry);
            recent.truncate(DRAWER_RECENT);
        }
    }
    sections.recent = recent.into_iter().map(|(_, _, d)| row(d)).collect();
    sections
}

#[cfg(test)]
mod tests {
    use affine_client::SearchDocument;
    use ui_tokens::ThemeMode;

    use crate::{MobileDocRecord, MobileLocale, seed_showcase_state};

    #[test]
    fn search_hits_borrow_live_docs_and_rebuild_once_per_query_change() {
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.docs_mut().extend((0..64).map(|i| MobileDocRecord {
            id: format!("doc-spec-{i:02}"),
            title: format!("Spec Document #{i:02}"),
            body_preview: format!("Body for spec {i}"),
            tags: vec!["SPEC".into()],
            updated_at_ms: 1_000 + i,
            is_favorite: false,
            trashed: i % 7 == 0,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        }));
        let owned: Vec<SearchDocument> = state
            .active_workspace()
            .docs()
            .iter()
            .filter(|d| !d.trashed)
            .map(|d| SearchDocument {
                id: d.id.clone(),
                title: d.title.clone(),
                tags: d.tags.clone(),
                body_preview: d.body_preview.clone(),
                updated_at_ms: d.updated_at_ms,
            })
            .collect();

        let builds = |s: &crate::MobileAppState| s.work_stats().search_builds;
        let start = builds(&state);
        for (step, query) in ["Spe", "Spec", "Spe", "Spec", "spec 6", "", "猫"]
            .into_iter()
            .enumerate()
        {
            state.search_query = query.into();
            let hits = state.search_hits();
            let expected = state
                .search_engine
                .search(&owned, query, super::SEARCH_HIT_LIMIT);
            assert_eq!(*hits, expected, "query={query:?}");
            assert!(std::sync::Arc::ptr_eq(&hits, &state.search_hits()));
            assert_eq!(builds(&state) - start, step as u64 + 1, "query={query:?}");
        }
    }

    #[test]
    fn drawer_sections_match_ascii_case_insensitive_filter_across_unicode_and_keep_order() {
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.docs_mut().extend([
            MobileDocRecord {
                id: "doc-uni-1".into(),
                title: "Alpha 🚀 笔记 مرحبا BETA".into(),
                body_preview: "Mixed ASCII Preview".into(),
                tags: vec!["TagOne".into()],
                updated_at_ms: 9_000_000_002,
                is_favorite: true,
                trashed: false,
                journal_date: None,
                primary_mode: crate::state::DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            },
            MobileDocRecord {
                id: "doc-uni-2".into(),
                title: "lowercase only title".into(),
                body_preview: "Body contains Café and CamelCaseToken".into(),
                tags: vec!["RUST-UI".into(), "中文标签".into()],
                updated_at_ms: 9_000_000_003,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: crate::state::DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            },
            MobileDocRecord {
                id: "doc-uni-trashed".into(),
                title: "ALPHA TRASHED".into(),
                body_preview: "beta".into(),
                tags: vec!["TAGONE".into()],
                updated_at_ms: 9_000_000_009,
                is_favorite: true,
                trashed: true,
                journal_date: None,
                primary_mode: crate::state::DocMode::Page,
                clock: 1,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            },
        ]);

        let expected_for = |s: &crate::MobileAppState, query: &str| {
            let locale = s.locale();
            let needle = query.trim().to_ascii_lowercase();
            let row = |d: &MobileDocRecord| (d.id.clone(), d.display_title(locale));
            let mut out = super::DrawerSections::default();
            let mut recent: Vec<(std::cmp::Reverse<i64>, usize, &MobileDocRecord)> = Vec::new();
            for (pos, doc) in s
                .active_workspace()
                .docs()
                .iter()
                .filter(|d| !d.trashed)
                .filter(|d| {
                    needle.is_empty()
                        || d.title.to_ascii_lowercase().contains(&needle)
                        || d.body_preview.to_ascii_lowercase().contains(&needle)
                        || d.tags
                            .iter()
                            .any(|t| t.to_ascii_lowercase().contains(&needle))
                })
                .enumerate()
            {
                if doc.is_favorite && out.favorites.len() < super::DRAWER_FAVORITES {
                    out.favorites.push(row(doc));
                }
                if out.all_docs.len() < super::DRAWER_ALL_DOCS {
                    out.all_docs.push(row(doc));
                }
                let entry = (std::cmp::Reverse(doc.updated_at_ms), pos, doc);
                let at = recent.partition_point(|e| (e.0, e.1) <= (entry.0, entry.1));
                if at < super::DRAWER_RECENT {
                    recent.insert(at, entry);
                    recent.truncate(super::DRAWER_RECENT);
                }
            }
            out.recent = recent.into_iter().map(|(_, _, d)| row(d)).collect();
            out
        };

        for query in [
            "",
            "   ",
            "ALPHA",
            "alpha",
            "BeTa",
            "camelcasetoken",
            "rust-ui",
            "中文标签",
            "笔记",
            "مرحبا",
            "🚀",
            "Café",
            "CAFÉ",
            "no-match-zzz",
        ] {
            state.drawer_filter = query.into();
            let actual = state.drawer_sections();
            let expected = expected_for(&state, query);
            assert_eq!(*actual, expected, "query={query:?}");
        }
    }

    #[test]
    fn live_doc_clocks_counter_is_isolated_from_breadcrumb_builds() {
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let before = state.work_stats();

        let clocks1 = state.live_doc_clocks();
        let clocks2 = state.live_doc_clocks();
        assert!(std::sync::Arc::ptr_eq(&clocks1, &clocks2));
        let after_clocks = state.work_stats();
        assert_eq!(after_clocks.breadcrumb_builds, before.breadcrumb_builds);
        assert_eq!(
            after_clocks.live_clocks_builds,
            before.live_clocks_builds + 1
        );

        state
            .active_workspace_mut()
            .docs_mut()
            .push(MobileDocRecord {
                id: "doc-clock-extra".into(),
                title: "Extra".into(),
                body_preview: String::new(),
                tags: Vec::new(),
                updated_at_ms: 1,
                is_favorite: false,
                trashed: false,
                journal_date: None,
                primary_mode: crate::state::DocMode::Page,
                clock: 7,
                outgoing_edges: Vec::new(),
                blocks: Vec::new(),
            });
        let clocks3 = state.live_doc_clocks();
        assert_eq!(clocks3.get("doc-clock-extra"), Some(&7));
        let after_bump = state.work_stats();
        assert_eq!(after_bump.breadcrumb_builds, before.breadcrumb_builds);
        assert_eq!(after_bump.live_clocks_builds, before.live_clocks_builds + 2);

        let _ = state.derive_breadcrumb();
        let _ = state.derive_breadcrumb();
        let after_breadcrumb = state.work_stats();
        assert_eq!(
            after_breadcrumb.breadcrumb_builds,
            before.breadcrumb_builds + 1
        );
        assert_eq!(
            after_breadcrumb.live_clocks_builds,
            before.live_clocks_builds + 2
        );
    }
}
