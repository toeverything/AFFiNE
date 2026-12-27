//! Revision-keyed caches derived from one workspace slice (search hits and
//! Explorer lists) with deterministic work counters.

use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use std::collections::{BTreeMap, BTreeSet, HashMap};

use affine_client::{SearchHit, WorkspaceBreadcrumbSnapshot, search::SearchDocumentRef};

use super::MobileAppState;
use crate::{Locale, explorer_model::ExplorerModel, home_model::HomeModel};

/// Most search hits the shell shows.
pub(crate) const SEARCH_HIT_LIMIT: usize = 20;

/// Index document tag IDs by their order in the workspace's tag options.
#[derive(Debug, Default)]
pub(crate) struct WorkspaceTagOrder(HashMap<String, usize>);

impl WorkspaceTagOrder {
    pub(crate) fn new(tags: &[(String, String)]) -> Self {
        let mut positions = HashMap::with_capacity(tags.len());
        for (index, (id, _)) in tags.iter().enumerate() {
            positions.entry(id.clone()).or_insert(index);
        }
        Self(positions)
    }

    pub(crate) fn positions<'a>(&'a self, ids: &'a [String]) -> impl Iterator<Item = usize> + 'a {
        ids.iter().filter_map(|id| self.0.get(id).copied())
    }

    pub(crate) fn ordered(&self, ids: &[String]) -> Vec<usize> {
        let mut positions: Vec<_> = self.positions(ids).collect();
        positions.sort_unstable();
        positions.dedup();
        positions
    }
}

/// Deterministic counts of the derived work done for one workspace slice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkStats {
    /// Document `id -> index` table builds.
    pub index_builds: u64,
    /// Search result builds.
    pub search_builds: u64,
    /// Explorer list builds.
    pub explorer_builds: u64,
    /// Home list builds.
    pub home_builds: u64,
    /// Breadcrumb snapshot builds.
    pub breadcrumb_builds: u64,
    /// Live document clock table builds for backlink lookups.
    pub live_clocks_builds: u64,
    /// Backlink lookups requested by document details.
    pub backlinks_builds: u64,
    /// List rows that the last Explorer frame built.
    pub explorer_mounted_rows: u64,
    /// Document rows that the last Home frame built.
    pub home_mounted_rows: u64,
    /// Stored pages decoded for card summaries.
    pub stored_preview_decodes: u64,
    /// Store reads for card summaries.
    pub stored_preview_reads: u64,
}

struct SearchKey {
    query: String,
    docs_rev: u64,
    tags: Vec<(String, String)>,
    // The search engine borrows one slice of tag names for each document. The
    // projection stays warm across query changes.
    tag_names: Vec<Vec<String>>,
}

struct BreadcrumbKey {
    locale: Locale,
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

type Slot<K, V> = Mutex<Option<(K, Arc<V>)>>;

#[derive(Default)]
pub(crate) struct DerivedCache {
    search: Slot<SearchKey, Vec<SearchHit>>,
    pub(crate) explorer: Slot<crate::explorer_model::ExplorerKey, ExplorerModel>,
    pub(crate) home: Slot<crate::home_model::HomeKey, HomeModel>,
    breadcrumb: Slot<BreadcrumbKey, WorkspaceBreadcrumbSnapshot>,
    live_clocks: Slot<u64, BTreeMap<String, u64>>,
    index_builds: AtomicU64,
    breadcrumb_builds: AtomicU64,
    live_clocks_builds: AtomicU64,
    pub(crate) backlinks_builds: AtomicU64,
    search_builds: AtomicU64,
    explorer_builds: AtomicU64,
    home_builds: AtomicU64,
    explorer_mounted_rows: AtomicU64,
    home_mounted_rows: AtomicU64,
    /// Documents whose cards showed without a current summary since the shell last read them.
    preview_wants: Mutex<BTreeSet<String>>,
    stored_preview_decodes: AtomicU64,
    stored_preview_reads: AtomicU64,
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
            explorer_builds: self.explorer_builds.load(Ordering::Relaxed),
            home_builds: self.home_builds.load(Ordering::Relaxed),
            breadcrumb_builds: self.breadcrumb_builds.load(Ordering::Relaxed),
            backlinks_builds: self.backlinks_builds.load(Ordering::Relaxed),
            live_clocks_builds: self.live_clocks_builds.load(Ordering::Relaxed),
            explorer_mounted_rows: self.explorer_mounted_rows.load(Ordering::Relaxed),
            home_mounted_rows: self.home_mounted_rows.load(Ordering::Relaxed),
            stored_preview_decodes: self.stored_preview_decodes.load(Ordering::Relaxed),
            stored_preview_reads: self.stored_preview_reads.load(Ordering::Relaxed),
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

    pub(crate) fn want_preview(&self, doc_id: &str) {
        let mut wants = self.preview_wants.lock().unwrap_or_else(|e| e.into_inner());
        if !wants.contains(doc_id) {
            wants.insert(doc_id.to_owned());
        }
    }

    /// Take the documents whose cards want a summary.
    pub(crate) fn take_preview_wants(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.preview_wants.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub(crate) fn count_stored_preview_read(&self) {
        self.stored_preview_reads.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn count_stored_preview_decodes(&self, decodes: usize) {
        self.stored_preview_decodes
            .fetch_add(decodes as u64, Ordering::Relaxed);
    }
}

impl MobileAppState {
    /// Ordered search hits of the active workspace, shared by the view and accessibility tree.
    pub fn search_hits(&self) -> Arc<Vec<SearchHit>> {
        let ws = self.active_workspace();
        let docs_rev = ws.docs_revision();
        let mut slot = ws.derived.search.lock().unwrap_or_else(|e| e.into_inner());
        let current = slot
            .as_ref()
            .is_some_and(|(key, _)| key.docs_rev == docs_rev && key.tags == ws.tags);
        if current
            && let Some((key, hits)) = slot.as_ref()
            && key.query == self.search_query
        {
            return Arc::clone(hits);
        }

        let names: BTreeMap<_, _> = ws.tags.iter().map(|(id, name)| (id, name)).collect();
        let mut key = if current {
            slot.take().map(|(key, _)| key)
        } else {
            None
        }
        .unwrap_or_else(|| SearchKey {
            query: String::new(),
            docs_rev,
            tags: ws.tags.clone(),
            tag_names: ws
                .docs()
                .iter()
                .map(|doc| {
                    doc.tags
                        .iter()
                        .filter_map(|id| names.get(id).map(|name| (*name).clone()))
                        .collect()
                })
                .collect(),
        });

        let docs = ws
            .docs()
            .iter()
            .zip(&key.tag_names)
            .filter(|(doc, _)| !doc.trashed)
            .map(|(doc, tags)| SearchDocumentRef {
                id: &doc.id,
                title: &doc.title,
                tags,
                body_preview: &doc.body_preview,
                updated_at_ms: doc.updated_at_ms,
            });
        let mut hits = self
            .search_engine
            .search_refs(docs, &self.search_query, SEARCH_HIT_LIMIT);
        for hit in &mut hits {
            if !hit.matched_tags.is_empty() {
                hit.matched_tags = ws
                    .doc(&hit.doc_id)
                    .into_iter()
                    .flat_map(|doc| &doc.tags)
                    .filter(|id| {
                        names
                            .get(id)
                            .is_some_and(|name| hit.matched_tags.contains(name))
                    })
                    .cloned()
                    .collect();
            }
        }
        key.query.clone_from(&self.search_query);
        let hits = Arc::new(hits);
        *slot = Some((key, Arc::clone(&hits)));
        ws.derived.search_builds.fetch_add(1, Ordering::Relaxed);
        hits
    }

    pub(crate) fn search_route_hits(&self) -> Arc<Vec<SearchHit>> {
        if !self.search_query.trim().is_empty() {
            return self.search_hits();
        }
        let ws = self.active_workspace();
        Arc::new(
            ws.recent_doc_ids
                .iter()
                .filter_map(|id| ws.doc(id))
                .filter(|doc| !doc.trashed)
                .map(|doc| SearchHit {
                    doc_id: doc.id.clone(),
                    title: doc.title.clone(),
                    score: 0.0,
                    title_highlights: Vec::new(),
                    matched_tags: Vec::new(),
                    body_highlights: Vec::new(),
                    updated_at_ms: doc.updated_at_ms,
                })
                .collect(),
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

#[cfg(test)]
mod tests {
    use affine_client::SearchDocument;
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileDocRecord, seed_showcase_state};

    #[test]
    fn search_hits_borrow_live_docs_and_rebuild_once_per_query_change() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.tags.push(("SPEC".into(), "SPEC".into()));
        ws.docs_mut().extend((0..64).map(|i| MobileDocRecord {
            id: format!("doc-spec-{i:02}"),
            title: format!("Spec Document #{i:02}"),
            body_preview: format!("Body for spec {i}"),
            tags: vec!["SPEC".into()],
            updated_date_ms: Some(1_000 + i),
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
    fn search_matches_renamed_tag_labels_and_excludes_orphan_ids() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        let doc = ws.doc_mut("doc-sync").unwrap();
        doc.title = "Archive".into();
        doc.body_preview.clear();
        doc.tags.push("relabelled-orphan".into());

        state.search_query = "Relabelled".into();
        assert!(state.search_hits().is_empty());

        let ws = state.active_workspace_mut();
        let (_, name) = ws.tags.iter_mut().find(|(id, _)| id == "sync").unwrap();
        *name = "Relabelled".into();
        let hits = state.search_hits();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, "doc-sync");
        assert_eq!(hits[0].matched_tags, ["sync"]);

        state
            .active_workspace_mut()
            .tags
            .retain(|(id, _)| id != "sync");
        assert!(state.search_hits().is_empty());
        state.search_query = "Archive".into();
        let hits = state.search_hits();
        assert!(
            hits.iter()
                .any(|hit| hit.doc_id == "doc-sync" && hit.matched_tags.is_empty())
        );
    }

    #[test]
    fn live_doc_clocks_counter_is_isolated_from_breadcrumb_builds() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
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
                updated_date_ms: Some(1),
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
