//! Quick Search document index, tag search, and subsequence fallback.

use std::{cell::RefMut, collections::BTreeSet, sync::Arc};

use affine_client::{SearchDocument, SearchHit};
use blocksuite_editor::match_exact_substring_utf16;

use super::{DesktopDocMeta, DesktopDocStore, DocViews};

/// Most recent distinct Quick Search queries kept per revision.
const SEARCH_RESULT_SLOTS: usize = 16;
pub(crate) const QUICK_SEARCH_DOC_LIMIT: usize = 8;

#[derive(Default)]
pub(super) struct SearchCache {
    pub(super) key: Option<(usize, u64)>,
    docs: Option<Vec<SearchDocument>>,
    results: Vec<(String, usize, Vec<SearchHit>)>,
    pub(super) tag_results: Vec<(String, usize, Arc<[TagSearchHit]>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TagSearchHit {
    pub(crate) doc_id: String,
    pub(crate) matched_tags: Vec<String>,
}

impl DesktopDocStore {
    /// Search visible documents using `WeightedSearchEngine`. When weighted search finds no
    /// hit, falls back to a case-insensitive subsequence match on titles and summaries.
    pub fn search_docs(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let mut cache = self.search_cache();
        if let Some((_, _, hits)) = cache
            .results
            .iter()
            .find(|(q, l, _)| q == query && *l == limit)
        {
            return hits.clone();
        }
        let docs = cache.docs.get_or_insert_with(|| {
            let views = self.views();
            self.derived.count(|w| w.search_index_builds += 1);
            self.metas(&views.visible)
                .into_iter()
                .map(|doc| index_search_doc(doc, &views))
                .collect()
        });
        let hits = run_search(self, docs, query, limit);
        self.derived.count(|w| w.search_runs += 1);
        if cache.results.len() == SEARCH_RESULT_SLOTS {
            cache.results.remove(0);
        }
        cache.results.push((query.to_owned(), limit, hits.clone()));
        hits
    }

    pub(crate) fn search_tag_docs(&self, query: &str, limit: usize) -> Arc<[TagSearchHit]> {
        let limit = limit.min(QUICK_SEARCH_DOC_LIMIT);
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Arc::from([]);
        }
        let mut cache = self.search_cache();
        if trimmed.is_ascii()
            && let Some((_, _, hits)) = cache
                .tag_results
                .iter()
                .find(|(q, l, _)| *l == limit && q.eq_ignore_ascii_case(trimmed))
        {
            return Arc::clone(hits);
        }
        let query = trimmed.to_lowercase();
        if !trimmed.is_ascii()
            && let Some((_, _, hits)) = cache
                .tag_results
                .iter()
                .find(|(q, l, _)| *q == query && *l == limit)
        {
            return Arc::clone(hits);
        }
        let views = self.views();
        let candidates: BTreeSet<&str> = views
            .tags
            .iter()
            .filter(|tag| match_exact_substring_utf16(&tag.definition.name, &query).is_some())
            .flat_map(|tag| tag.docs.iter().map(String::as_str))
            .collect();
        let docs: Vec<_> = candidates
            .into_iter()
            .filter_map(|id| self.get_doc(id))
            .map(|entry| index_search_doc(&entry.meta, &views))
            .collect();
        let hits: Arc<_> = self
            .search_engine
            .search(&docs, &query, limit)
            .into_iter()
            .map(|hit| {
                let mut matched_tags = hit.matched_tags;
                if matched_tags.len() > 1 {
                    let all_unique = {
                        let mut seen = BTreeSet::new();
                        matched_tags.iter().all(|name| seen.insert(name.as_str()))
                    };
                    if !all_unique {
                        let mut seen = BTreeSet::new();
                        let keep: Vec<bool> = matched_tags
                            .iter()
                            .map(|name| seen.insert(name.as_str()))
                            .collect();
                        drop(seen);
                        let mut keep = keep.into_iter();
                        matched_tags.retain(|_| keep.next().unwrap_or(false));
                    }
                }
                TagSearchHit {
                    doc_id: hit.doc_id,
                    matched_tags,
                }
            })
            .collect();
        self.derived.count(|w| w.search_runs += 1);
        if cache.tag_results.len() == SEARCH_RESULT_SLOTS {
            cache.tag_results.remove(0);
        }
        cache.tag_results.push((query, limit, Arc::clone(&hits)));
        hits
    }

    fn search_cache(&self) -> RefMut<'_, SearchCache> {
        let key = (self.active_workspace_idx, self.derived.meta_rev);
        let mut cache = self.derived.search.borrow_mut();
        if cache.key != Some(key) {
            *cache = SearchCache {
                key: Some(key),
                ..SearchCache::default()
            };
        }
        cache
    }
}

fn index_search_doc(doc: &DesktopDocMeta, views: &DocViews) -> SearchDocument {
    SearchDocument {
        id: doc.id.clone(),
        title: doc.title.clone(),
        tags: doc
            .tags
            .iter()
            .filter_map(|id| views.tag(id))
            .map(|tag| tag.definition.name.clone())
            .collect(),
        body_preview: doc.summary.clone(),
        updated_at_ms: doc.updated_at_ms,
    }
}

pub(super) fn run_search(
    store: &DesktopDocStore,
    docs: &[SearchDocument],
    query: &str,
    limit: usize,
) -> Vec<SearchHit> {
    let mut hits = store.search_engine.search(docs, query, limit);
    if hits.is_empty() {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return hits;
        }
        for d in docs {
            if is_subsequence(q, &d.title) || is_subsequence(q, &d.body_preview) {
                hits.push(SearchHit {
                    doc_id: d.id.clone(),
                    title: d.title.clone(),
                    score: 0.5,
                    title_highlights: Vec::new(),
                    matched_tags: Vec::new(),
                    body_highlights: Vec::new(),
                    updated_at_ms: d.updated_at_ms,
                });
                if hits.len() == limit {
                    break;
                }
            }
        }
    }
    hits
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let mut current = match chars.next() {
        Some(c) => c,
        None => return true,
    };
    for h in haystack.chars() {
        if h.eq_ignore_ascii_case(&current) {
            match chars.next() {
                Some(next) => current = next,
                None => return true,
            }
        }
    }
    false
}
