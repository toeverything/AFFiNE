//! `threshold: 0` exact substring weighted search engine with UTF-16 highlight spans.

use std::{cmp::Ordering, collections::BinaryHeap};

use blocksuite_editor::{
    Utf16HighlightSpan,
    directory::{PreparedQuery, QueryScratch},
};
use serde::{Deserialize, Serialize};

/// Field weights applied when combining exact substring match scores.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchWeights {
    pub title: f64,
    pub tags: f64,
    pub body: f64,
}

impl Default for SearchWeights {
    fn default() -> Self {
        Self {
            title: 3.0,
            tags: 2.0,
            body: 1.0,
        }
    }
}

/// Indexable document input for [`WeightedSearchEngine`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchDocument {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub body_preview: String,
    pub updated_at_ms: i64,
}

/// Borrowed view of a [`SearchDocument`], so callers can search their own records without
/// cloning them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SearchDocumentRef<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub tags: &'a [String],
    pub body_preview: &'a str,
    pub updated_at_ms: i64,
}

impl<'a> From<&'a SearchDocument> for SearchDocumentRef<'a> {
    fn from(doc: &'a SearchDocument) -> Self {
        Self {
            id: &doc.id,
            title: &doc.title,
            tags: &doc.tags,
            body_preview: &doc.body_preview,
            updated_at_ms: doc.updated_at_ms,
        }
    }
}

/// Ranked search result from [`WeightedSearchEngine::search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub doc_id: String,
    pub title: String,
    /// Higher score ranks first (`title` > `tags` > `body` exact substring matches).
    pub score: f64,
    pub title_highlights: Vec<Utf16HighlightSpan>,
    pub matched_tags: Vec<String>,
    pub body_highlights: Vec<Utf16HighlightSpan>,
    pub updated_at_ms: i64,
}

/// Exact substring (`threshold: 0`, zero fuzzy typos) weighted document search engine.
#[derive(Clone, Debug)]
pub struct WeightedSearchEngine {
    weights: SearchWeights,
}

impl Default for WeightedSearchEngine {
    fn default() -> Self {
        Self::new(SearchWeights::default())
    }
}

impl WeightedSearchEngine {
    pub fn new(weights: SearchWeights) -> Self {
        Self { weights }
    }

    pub fn search(&self, docs: &[SearchDocument], query: &str, limit: usize) -> Vec<SearchHit> {
        self.search_refs(docs.iter().map(SearchDocumentRef::from), query, limit)
    }

    /// Ranks borrowed documents by the same rules as [`Self::search`].
    ///
    /// With a `limit`, the first pass only scores the documents without allocations, and a
    /// bounded heap keeps the best `limit` of them. Highlights, matched tags, and owned
    /// strings are built for those documents only. Without a limit, each document is matched
    /// once.
    pub fn search_refs<'a>(
        &self,
        docs: impl IntoIterator<Item = SearchDocumentRef<'a>>,
        query: &str,
        limit: usize,
    ) -> Vec<SearchHit> {
        let prepared = PreparedQuery::new(query);
        let mut scratch = QueryScratch::default();

        if limit == 0 {
            let mut hits: Vec<SearchHit> = if query.is_empty() {
                docs.into_iter().map(|doc| empty_hit(doc, 0.0)).collect()
            } else {
                docs.into_iter()
                    .filter_map(|doc| self.matched_hit(&prepared, doc, &mut scratch))
                    .collect()
            };
            hits.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                    .then_with(|| a.doc_id.cmp(&b.doc_id))
            });
            return hits;
        }

        let mut heap = BinaryHeap::with_capacity(limit.min(256));
        for (seq, doc) in docs.into_iter().enumerate() {
            let Some(score) = self.score(&prepared, query, doc, &mut scratch) else {
                continue;
            };
            let candidate = Candidate { score, seq, doc };
            if heap.len() < limit {
                heap.push(candidate);
            } else if let Some(mut worst) = heap.peek_mut()
                && candidate < *worst
            {
                *worst = candidate;
            }
        }
        heap.into_sorted_vec()
            .into_iter()
            .filter_map(|Candidate { score, doc, .. }| {
                if query.is_empty() {
                    Some(empty_hit(doc, score))
                } else {
                    self.matched_hit(&prepared, doc, &mut scratch)
                }
            })
            .collect()
    }

    /// Matches every field of `doc` once against a non-empty query and builds its hit, or
    /// returns `None` when no field matches.
    fn matched_hit(
        &self,
        prepared: &PreparedQuery,
        doc: SearchDocumentRef<'_>,
        scratch: &mut QueryScratch,
    ) -> Option<SearchHit> {
        let mut score = 0.0;
        let mut matched = false;
        let mut title_highlights = Vec::new();
        let mut matched_tags = Vec::new();
        let mut body_highlights = Vec::new();
        if let Some((dist, spans)) = prepared.match_utf16_with_scratch(doc.title, scratch) {
            matched = true;
            score += self.weights.title * (1.0 - dist);
            title_highlights = spans;
        }
        for tag in doc.tags {
            if let Some(dist) = prepared.score_with_scratch(tag, scratch) {
                matched = true;
                score += self.weights.tags * (1.0 - dist);
                matched_tags.push(tag.clone());
            }
        }
        if let Some((dist, spans)) = prepared.match_utf16_with_scratch(doc.body_preview, scratch) {
            matched = true;
            score += self.weights.body * (1.0 - dist);
            body_highlights = spans;
        }
        matched.then(|| SearchHit {
            title_highlights,
            matched_tags,
            body_highlights,
            ..empty_hit(doc, score)
        })
    }

    /// Returns the weighted score of `doc`, or `None` when no field matches. An empty query
    /// matches every document with score 0.
    fn score(
        &self,
        prepared: &PreparedQuery,
        query: &str,
        doc: SearchDocumentRef<'_>,
        scratch: &mut QueryScratch,
    ) -> Option<f64> {
        if query.is_empty() {
            return Some(0.0);
        }
        let mut total_score = 0.0;
        let mut matched = false;
        let mut add = |weight: f64, text: &str, scratch: &mut QueryScratch| {
            if let Some(dist) = prepared.score_with_scratch(text, scratch) {
                matched = true;
                total_score += weight * (1.0 - dist);
            }
        };
        add(self.weights.title, doc.title, scratch);
        for tag in doc.tags {
            add(self.weights.tags, tag, scratch);
        }
        add(self.weights.body, doc.body_preview, scratch);
        matched.then_some(total_score)
    }
}

/// Builds the hit of `doc` with `score` and no highlights or matched tags.
fn empty_hit(doc: SearchDocumentRef<'_>, score: f64) -> SearchHit {
    SearchHit {
        doc_id: doc.id.to_owned(),
        title: doc.title.to_owned(),
        score,
        title_highlights: Vec::new(),
        matched_tags: Vec::new(),
        body_highlights: Vec::new(),
        updated_at_ms: doc.updated_at_ms,
    }
}

/// Scored document in rank order: higher score, then newer `updated_at_ms`, then `doc_id`,
/// then input order, so a bounded heap keeps the same documents as a stable full sort.
struct Candidate<'a> {
    score: f64,
    seq: usize,
    doc: SearchDocumentRef<'a>,
}

impl Ord for Candidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| other.doc.updated_at_ms.cmp(&self.doc.updated_at_ms))
            .then_with(|| self.doc.id.cmp(other.doc.id))
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

impl PartialOrd for Candidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Candidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Candidate<'_> {}

pub const BLOCK_SEARCH_LIMIT: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSearchHit {
    pub doc_id: String,
    pub block_id: String,
    pub snippet: Vec<SnippetPart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetPart {
    pub text: String,
    pub matched: bool,
}

pub fn searchable_blocks(
    page: &blocksuite_playground_doc::session::PageDocSession,
) -> crate::ClientResult<Vec<(String, String)>> {
    use blocksuite_playground_doc::read::{BlockContent, BlockNode};

    let snapshot = page
        .read_page_snapshot()
        .map_err(|error| crate::ClientError::Store(error.to_string()))?;
    let blocks = snapshot
        .root
        .iter()
        .flat_map(BlockNode::walk)
        .filter_map(|block| {
            let text = match &block.content {
                BlockContent::Paragraph { text, .. }
                | BlockContent::List { text, .. }
                | BlockContent::Callout { text, .. } => text.plain.clone(),
                BlockContent::Code { text, .. } => text.clone(),
                BlockContent::Table(table) => {
                    use std::collections::HashSet;

                    let rows: HashSet<_> = table.rows.iter().map(|row| &row.row_id).collect();
                    let columns: HashSet<_> = table
                        .columns
                        .iter()
                        .map(|column| &column.column_id)
                        .collect();
                    table
                        .cells
                        .iter()
                        .filter(|((row, column), _)| rows.contains(row) && columns.contains(column))
                        .map(|(_, cell)| cell.text.plain.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                _ => return None,
            };
            (!text.trim().is_empty()).then(|| (block.id.clone(), text))
        })
        .collect();
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_search_extracts_plain_text_from_supported_body_blocks() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ListType, ParagraphType},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("doc", 1).unwrap();
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        let blocks = [
            (
                "paragraph",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Paragraph text".into(),
                },
                "Paragraph text",
            ),
            (
                "heading",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H1,
                    text: "Heading text".into(),
                },
                "Heading text",
            ),
            (
                "quote",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Quote,
                    text: "Quoted text".into(),
                },
                "Quoted text",
            ),
            (
                "list",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "List text".into(),
                    checked: false,
                    order: None,
                },
                "List text",
            ),
            (
                "code",
                BlockSpec::Code {
                    text: "Code text".into(),
                    language: Some("rust".into()),
                    caption: "Caption".into(),
                },
                "Code text",
            ),
            (
                "table",
                BlockSpec::Table {
                    rows: vec![vec!["Cell text".into()]],
                },
                "Cell text",
            ),
        ];
        let expected: Vec<_> = blocks
            .iter()
            .map(|(id, _, text)| (id.to_string(), text.to_string()))
            .collect();
        for (index, (id, spec, _)) in blocks.into_iter().enumerate() {
            page.add_block(id, spec, Some("note"), None, 3 + index as u64)
                .unwrap();
        }
        assert_eq!(searchable_blocks(&page).unwrap(), expected);
    }

    #[test]
    fn weighted_search_preserves_unicode_field_scores_and_highlights() {
        let docs = [SearchDocument {
            id: "unicode".into(),
            title: "🚀猫".into(),
            tags: vec!["猫🚀猫".into(), "猫".into()],
            body_preview: "前🚀猫后".into(),
            updated_at_ms: 100,
        }];
        let hits = WeightedSearchEngine::default().search(&docs, "🚀猫", 10);
        let [hit] = hits.as_slice() else {
            panic!("Expected one search hit.");
        };
        assert_eq!(
            hit.title_highlights,
            [Utf16HighlightSpan { start: 0, end: 3 }]
        );
        assert_eq!(hit.matched_tags, ["猫🚀猫"]);
        assert_eq!(
            hit.body_highlights,
            [Utf16HighlightSpan { start: 1, end: 4 }]
        );
        let expected = 3.0 + 2.0 * (1.0 - (1.0 - 2.0 / 3.0) * 0.5) + 0.75;
        assert_eq!(hit.score, expected);
    }

    #[test]
    fn borrowed_search_ranks_like_owned_search_with_top_k_prefixes() {
        let doc =
            |id: &str, title: &str, tags: &[&str], body: &str, updated_at_ms| SearchDocument {
                id: id.into(),
                title: title.into(),
                tags: tags.iter().map(|t| (*t).into()).collect(),
                body_preview: body.into(),
                updated_at_ms,
            };
        let docs = [
            doc("a", "Spec", &["spec"], "spec spec", 10),
            doc("b", "Spec Document", &[], "aa", 20),
            doc("c", "Notes", &["SPEC"], "Spec body", 20),
            doc("d", "İstanbul", &["ıi"], "Straße ﬁle", 5),
            doc("e", "\u{212A}elvin ΟΣ", &["ΟΣΑ"], "猫 spec", 5),
            doc("f", "😀a", &["🚀"], "前🚀猫后", 30),
            doc("g", "abab", &[], "", 30),
        ];
        let engine = WeightedSearchEngine::default();
        let queries = [
            "", "spec", "Spe", "a", "ab", "i", "İ", "ss", "ß", "fi", "k", "ος", "σ", "猫", "😀",
            "🚀猫",
        ];
        for query in queries {
            let owned = engine.search(&docs, query, 0);
            let borrowed = engine.search_refs(docs.iter().map(SearchDocumentRef::from), query, 0);
            assert_eq!(borrowed, owned, "query={query:?}");
            for limit in 1..=docs.len() {
                let top =
                    engine.search_refs(docs.iter().map(SearchDocumentRef::from), query, limit);
                assert_eq!(
                    top,
                    owned[..limit.min(owned.len())],
                    "query={query:?} limit={limit}"
                );
            }
        }
    }

    /// Builds a hit for every matching document and sorts them all, as the engine did
    /// before it selected the top `limit` from scores only.
    fn reference_search(docs: &[SearchDocument], query: &str, limit: usize) -> Vec<SearchHit> {
        let weights = SearchWeights::default();
        let prepared = PreparedQuery::new(query);
        let mut hits = Vec::new();
        for doc in docs {
            let mut hit = SearchHit {
                doc_id: doc.id.clone(),
                title: doc.title.clone(),
                score: 0.0,
                title_highlights: Vec::new(),
                matched_tags: Vec::new(),
                body_highlights: Vec::new(),
                updated_at_ms: doc.updated_at_ms,
            };
            if !query.is_empty() {
                let mut matched = false;
                if let Some((dist, spans)) = prepared.match_utf16(&doc.title) {
                    matched = true;
                    hit.score += weights.title * (1.0 - dist);
                    hit.title_highlights = spans;
                }
                for tag in &doc.tags {
                    if let Some((dist, _)) = prepared.match_utf16(tag) {
                        matched = true;
                        hit.score += weights.tags * (1.0 - dist);
                        hit.matched_tags.push(tag.clone());
                    }
                }
                if let Some((dist, spans)) = prepared.match_utf16(&doc.body_preview) {
                    matched = true;
                    hit.score += weights.body * (1.0 - dist);
                    hit.body_highlights = spans;
                }
                if !matched {
                    continue;
                }
            }
            hits.push(hit);
        }
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        if limit > 0 {
            hits.truncate(limit);
        }
        hits
    }

    #[test]
    fn top_k_search_equals_full_sort_for_all_limits_and_ties() {
        let doc =
            |id: String, title: &str, tags: &[&str], body: &str, updated_at_ms| SearchDocument {
                id,
                title: title.into(),
                tags: tags.iter().map(|t| (*t).into()).collect(),
                body_preview: body.into(),
                updated_at_ms,
            };
        // Equal titles and timestamps put many equal ranks around every cut-off, and a
        // repeated ID keeps the input order among fully equal documents.
        let mut docs: Vec<SearchDocument> = (0..40)
            .map(|i| {
                doc(
                    format!("d{:02}", (i * 7) % 40),
                    ["Spec", "Spec notes", "Notes", "abab"][i % 4],
                    &[["spec"], ["SPEC"], ["猫"], ["ΟΣΑ"]][i % 4],
                    ["spec spec", "مرحبا Spec", "שלום spec", "前🚀猫后"][i % 3],
                    (i % 3) as i64,
                )
            })
            .collect();
        docs.extend([
            doc("dup".into(), "Spec", &[], "", 1),
            doc("dup".into(), "Spec", &["x"], "", 1),
            doc("i".into(), "İstanbul", &["ıi"], "Straße ﬁle", 5),
            doc("k".into(), "\u{212A}elvin ΟΣ", &["ΟΣΑ"], "猫 spec", 5),
            doc("e".into(), "😀a", &["🚀"], "👨‍👩‍👧‍👦 Family", 30),
        ]);
        let engine = WeightedSearchEngine::default();
        let n = docs.len();
        let queries = [
            "",
            "spec",
            "e",
            "ab",
            "i",
            "İ",
            "ος",
            "猫",
            "🚀猫",
            "مرحبا",
            "שלום",
            "missing",
        ];
        for query in queries {
            for limit in [0, 1, 2, 3, 20, n - 1, n, n + 10] {
                let expected = reference_search(&docs, query, limit);
                assert_eq!(
                    engine.search(&docs, query, limit),
                    expected,
                    "query={query:?} limit={limit}"
                );
                assert_eq!(
                    engine.search_refs(docs.iter().map(SearchDocumentRef::from), query, limit),
                    expected,
                    "query={query:?} limit={limit}"
                );
            }
        }
    }

    #[test]
    fn exact_substring_weighted_search_rejects_typos_and_ranks_title_above_body() {
        let engine = WeightedSearchEngine::default();
        let docs = vec![
            SearchDocument {
                id: "d-body".into(),
                title: "Notes".into(),
                tags: vec![],
                body_preview: "Contains sync protocol spec".into(),
                updated_at_ms: 200,
            },
            SearchDocument {
                id: "d-tag".into(),
                title: "Misc".into(),
                tags: vec!["sync".into()],
                body_preview: "Unrelated".into(),
                updated_at_ms: 150,
            },
            SearchDocument {
                id: "d-title".into(),
                title: "Sync".into(),
                tags: vec![],
                body_preview: "".into(),
                updated_at_ms: 100,
            },
        ];

        // threshold: 0 -> fuzzy typo "snyc" matches zero documents.
        assert!(engine.search(&docs, "snyc", 10).is_empty());

        let hits = engine.search(&docs, "sync", 10);
        let ids: Vec<&str> = hits.iter().map(|h| h.doc_id.as_str()).collect();
        assert_eq!(ids, vec!["d-title", "d-tag", "d-body"]);
        assert_eq!(hits[0].title_highlights.len(), 1);
    }
}
