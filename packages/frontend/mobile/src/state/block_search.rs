//! Block hits of the `Search` route.
//!
//! The native hosts give the shell a block search source for each workspace that their
//! `HostSyncBridge` mounts. Without a source (Web, previews, the showcase) the route shows the
//! title hits only.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    ops::Deref,
    pin::Pin,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use affine_client::{
    ClientResult,
    search::{BlockSearchHit, SnippetPart},
};

use super::{MobileAppState, workspace::next_revision};

/// The answer of a [`BlockSearch`].
pub type BlockSearchFuture = Pin<Box<dyn Future<Output = ClientResult<Vec<BlockSearchHit>>>>>;

/// Searches the blocks of the workspace that the source belongs to.
pub type BlockSearch = Rc<dyn Fn(String) -> BlockSearchFuture>;

#[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
type BlockDiscard = Rc<dyn Fn(&str, &str)>;

/// The most block hits that the route shows.
pub const BLOCK_HIT_LIMIT: usize = 20;

static NEXT_STATE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockRowsKey {
    answered_rev: u64,
    doc_list_rev: u64,
    workspace_id: String,
    query_active: bool,
    untitled: String,
}

/// The block search of the shown workspace and the hits of its last answer.
pub struct BlockSearchState {
    state_id: u64,
    pub(crate) source: Option<BlockSearch>,
    /// The workspace and the query of the last search sent.
    pub(crate) sent: Option<(String, String)>,
    /// Monotonic generation of the last dispatched query in `Search`.
    pub(crate) sent_gen: u64,
    /// The workspace and the query that `hits` answer.
    pub(crate) answered: Option<(String, String)>,
    pub(crate) hits: Vec<BlockSearchHit>,
    answered_rev: u64,
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    on_discard: Option<BlockDiscard>,
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    pending_discards: Vec<(String, String)>,
    cached_rows: RefCell<Option<(BlockRowsKey, Rc<[BlockRow]>)>>,
    row_builds: Cell<u64>,
}

impl Default for BlockSearchState {
    fn default() -> Self {
        Self {
            state_id: NEXT_STATE_ID.fetch_add(1, Ordering::Relaxed),
            source: None,
            sent: None,
            sent_gen: 0,
            answered: None,
            hits: Vec::new(),
            answered_rev: next_revision(),
            #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
            on_discard: None,
            #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
            pending_discards: Vec::new(),
            cached_rows: RefCell::new(None),
            row_builds: Cell::new(0),
        }
    }
}

impl BlockSearchState {
    /// Replace the source. The hits of the old source leave.
    pub fn set_source(&mut self, source: Option<BlockSearch>) {
        self.source = source;
        self.sent = None;
        self.sent_gen = self.sent_gen.wrapping_add(1);
        self.answered = None;
        self.hits.clear();
        self.answered_rev = next_revision();
        *self.cached_rows.borrow_mut() = None;
    }

    /// Forget the last query and its answer. A search that waits or runs shows no answer.
    pub(crate) fn clear_answer(&mut self) {
        self.sent = None;
        self.sent_gen = self.sent_gen.wrapping_add(1);
        if self.answered.take().is_some() || !self.hits.is_empty() {
            self.hits.clear();
            self.answered_rev = next_revision();
            *self.cached_rows.borrow_mut() = None;
        }
    }

    /// Revision stamp of the current answered block hits.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn answered_revision(&self) -> u64 {
        self.answered_rev
    }

    /// Whether a host discard sink is already attached.
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    pub(crate) fn has_discard_sink(&self) -> bool {
        self.on_discard.is_some()
    }

    /// Attach the host discard sink and drain any pending workspace discards.
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    pub(crate) fn set_discard_sink(&mut self, sink: Option<BlockDiscard>) {
        self.on_discard = sink;
        self.drain_discards();
    }

    /// Flush queued workspace discards through the attached discard sink.
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    pub(crate) fn drain_discards(&mut self) {
        let Some(sink) = self.on_discard.as_ref() else {
            return;
        };
        for (peer_dir, space_id) in self.pending_discards.drain(..) {
            sink(&peer_dir, &space_id);
        }
    }

    /// Discard the search index of workspace `(peer_dir, space_id)` now, or queue it until the
    /// bridge attaches its sink.
    pub(crate) fn discard_workspace(&mut self, peer_dir: &str, space_id: &str) {
        #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
        if let Some(sink) = self.on_discard.as_ref() {
            sink(peer_dir, space_id);
        } else if !self
            .pending_discards
            .iter()
            .any(|(peer, space)| peer == peer_dir && space == space_id)
        {
            self.pending_discards
                .push((peer_dir.to_owned(), space_id.to_owned()));
        }
        #[cfg(not(all(not(target_family = "wasm"), feature = "block-search")))]
        let _ = (peer_dir, space_id);
    }

    /// Drain queued workspace discards when no sink was attached yet.
    #[cfg(all(not(target_family = "wasm"), feature = "block-search"))]
    pub(crate) fn take_pending_discards(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_discards)
    }

    /// The query to send to the source now: a non-empty query that differs from the last one
    /// sent for `workspace`.
    pub(crate) fn next_query(&self, workspace: &str, query: &str) -> Option<String> {
        let query = query.trim();
        let sent = self
            .sent
            .as_ref()
            .is_some_and(|(ws, q)| ws == workspace && q == query);
        (self.source.is_some() && !query.is_empty() && !sent).then(|| query.to_owned())
    }

    /// Show `hits` as the answer to `query` in `workspace`.
    pub fn apply_answer(&mut self, workspace: String, query: String, hits: Vec<BlockSearchHit>) {
        self.answered = Some((workspace, query));
        self.hits = hits;
        self.answered_rev = next_revision();
        *self.cached_rows.borrow_mut() = None;
    }

    /// The hits to show for `query` in `workspace`. An answer to an earlier query of the same
    /// workspace stays until its successor arrives, so the list does not flicker while typing.
    pub(crate) fn hits_for(&self, workspace: &str, query: &str) -> &[BlockSearchHit] {
        match &self.answered {
            Some((ws, _)) if ws == workspace && !query.trim().is_empty() => &self.hits,
            _ => &[],
        }
    }

    #[cfg(test)]
    pub(crate) fn row_builds(&self) -> u64 {
        self.row_builds.get()
    }
}

/// One block hit of a document that the workspace lists outside the trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BlockRow {
    /// Element and accessibility node ID.
    pub(crate) id: String,
    pub(crate) doc_id: String,
    pub(crate) block_id: String,
    /// Title of the document, or `untitled`.
    pub(crate) title: String,
    /// The snippet on one line.
    pub(crate) text: String,
    /// UTF-16 spans of the matched text in `text`.
    pub(crate) spans: Vec<(usize, usize)>,
    /// Cache key `(state_id, answered_rev, doc_list_rev, build_rev)` of the cached slice.
    pub(crate) cache_rev: (u64, u64, u64, u64),
}

/// Shared slice of [`BlockRow`]s keyed by `(answered_rev, doc_list_rev)`.
#[derive(Clone, Debug)]
pub(crate) struct BlockRows {
    pub(crate) rows: Rc<[BlockRow]>,
}

impl Deref for BlockRows {
    type Target = [BlockRow];

    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

impl AsRef<[BlockRow]> for BlockRows {
    fn as_ref(&self) -> &[BlockRow] {
        &self.rows
    }
}

pub(crate) struct BlockRowsIter {
    rows: Rc<[BlockRow]>,
    index: usize,
}

impl Iterator for BlockRowsIter {
    type Item = BlockRow;

    fn next(&mut self) -> Option<Self::Item> {
        let row = self.rows.get(self.index)?.clone();
        self.index += 1;
        Some(row)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.rows.len().saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl IntoIterator for BlockRows {
    type Item = BlockRow;
    type IntoIter = BlockRowsIter;

    fn into_iter(self) -> Self::IntoIter {
        BlockRowsIter {
            rows: self.rows,
            index: 0,
        }
    }
}

impl MobileAppState {
    /// The block rows for the query of the `Search` route, in the order of the source, cached by
    /// `(answered_rev, doc_list_rev)` and active workspace/query/locale key.
    pub(crate) fn search_block_rows(&self, untitled: &str) -> BlockRows {
        let ws = self.active_workspace();
        let workspace = &ws.scope.workspace_id;
        let answered_rev = self.block_search.answered_rev;
        let doc_list_rev = ws.docs_revision();
        let query_active = !self.search_query.trim().is_empty();
        if let Some((key, cached)) = self.block_search.cached_rows.borrow().as_ref()
            && key.answered_rev == answered_rev
            && key.doc_list_rev == doc_list_rev
            && key.query_active == query_active
            && key.workspace_id == *workspace
            && key.untitled == untitled
        {
            return BlockRows {
                rows: Rc::clone(cached),
            };
        }
        self.block_search
            .row_builds
            .set(self.block_search.row_builds.get().saturating_add(1));
        let build_rev = next_revision();
        let cache_rev = (
            self.block_search.state_id,
            answered_rev,
            doc_list_rev,
            build_rev,
        );
        let built: Rc<[BlockRow]> = self
            .block_search
            .hits_for(workspace, &self.search_query)
            .iter()
            .filter_map(|hit| {
                let doc = self.doc_by_id(&hit.doc_id).filter(|doc| !doc.trashed)?;
                let (text, spans) = snippet_text(&hit.snippet);
                let title = doc.title.trim();
                Some(BlockRow {
                    id: format!("mobile.search.block.{}.{}", hit.doc_id, hit.block_id),
                    doc_id: hit.doc_id.clone(),
                    block_id: hit.block_id.clone(),
                    title: if title.is_empty() { untitled } else { title }.to_owned(),
                    text,
                    spans,
                    cache_rev,
                })
            })
            .take(BLOCK_HIT_LIMIT)
            .collect::<Vec<_>>()
            .into();
        let key = BlockRowsKey {
            answered_rev,
            doc_list_rev,
            workspace_id: workspace.clone(),
            query_active,
            untitled: untitled.to_owned(),
        };
        *self.block_search.cached_rows.borrow_mut() = Some((key, Rc::clone(&built)));
        BlockRows { rows: built }
    }
}

/// The text of a snippet on one line and the UTF-16 spans of its matched parts.
fn snippet_text(parts: &[SnippetPart]) -> (String, Vec<(usize, usize)>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut at = 0;
    for part in parts {
        let piece = part.text.replace(['\n', '\r'], " ");
        let len = piece.encode_utf16().count();
        if part.matched && len > 0 {
            spans.push((at, at + len));
        }
        at += len;
        text.push_str(&piece);
    }
    (text, spans)
}

impl std::fmt::Debug for BlockSearchState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockSearchState")
            .field("source", &self.source.is_some())
            .field("sent", &self.sent)
            .field("answered", &self.answered)
            .field("hits", &self.hits.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{MobileLocale, showcase::seed_showcase_state};

    #[test]
    fn snippet_text_joins_parts_into_one_line_with_utf16_spans() {
        let part = |text: &str, matched| SnippetPart {
            text: text.into(),
            matched,
        };
        let cases: [(Vec<SnippetPart>, &str, Vec<(usize, usize)>); 3] = [
            (
                vec![part("violet ", false), part("quasar", true)],
                "violet quasar",
                vec![(7, 13)],
            ),
            (
                vec![part("看𝒳", false), part("星星", true), part("\nend", false)],
                "看𝒳星星 end",
                vec![(3, 5)],
            ),
            (vec![part("", true), part("plain", false)], "plain", vec![]),
        ];
        for (parts, text, spans) in cases {
            assert_eq!(snippet_text(&parts), (text.to_owned(), spans), "{text}");
        }
    }

    #[test]
    fn queries_go_once_per_change_and_rows_skip_trashed_documents() {
        let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let ws = s.active_workspace().scope.workspace_id.clone();
        let blocks = &mut s.block_search;
        // Without a source no query goes out.
        assert_eq!(blocks.next_query(&ws, "quasar"), None);
        let source: BlockSearch =
            Rc::new(|_| -> BlockSearchFuture { Box::pin(async { Ok(Vec::new()) }) });
        blocks.set_source(Some(source));
        assert_eq!(blocks.next_query(&ws, "  "), None);
        assert_eq!(blocks.next_query(&ws, " quasar "), Some("quasar".into()));
        blocks.sent = Some((ws.clone(), "quasar".into()));
        assert_eq!(blocks.next_query(&ws, "quasar"), None);
        assert_eq!(
            blocks.next_query("ws-other", "quasar"),
            Some("quasar".into())
        );

        let hit = |doc: &str| BlockSearchHit {
            doc_id: doc.into(),
            block_id: "b".into(),
            snippet: vec![SnippetPart {
                text: "quasar".into(),
                matched: true,
            }],
        };
        let hits = vec![hit("doc-arch"), hit("doc-trash"), hit("doc-missing")];
        blocks.apply_answer(ws.clone(), "quasar".into(), hits);
        s.search_query = "quasar".into();
        let rows = s.search_block_rows("Untitled");
        let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["mobile.search.block.doc-arch.b"]);
        assert_eq!(rows[0].spans, [(0, 6)]);
        // An empty query and another source show no block rows.
        s.search_query.clear();
        assert!(s.search_block_rows("Untitled").is_empty());
        s.search_query = "quasar".into();
        s.block_search.set_source(None);
        assert!(s.search_block_rows("Untitled").is_empty());
    }

    #[test]
    fn search_block_rows_reuses_cached_slice_on_steady_revisions_and_rebuilds_on_change() {
        let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let ws = s.active_workspace().scope.workspace_id.clone();
        let hit = |text: &str| BlockSearchHit {
            doc_id: "doc-arch".into(),
            block_id: "b1".into(),
            snippet: vec![SnippetPart {
                text: text.into(),
                matched: true,
            }],
        };
        s.search_query = "quasar".into();
        s.block_search
            .apply_answer(ws.clone(), "quasar".into(), vec![hit("quasar")]);

        let first = s.search_block_rows("Untitled");
        assert_eq!(s.block_search.row_builds(), 1);
        let second = s.search_block_rows("Untitled");
        assert_eq!(s.block_search.row_builds(), 1);
        assert!(Rc::ptr_eq(&first.rows, &second.rows));

        // Typing ahead before the next answer arrives reuses the cached slice.
        s.search_query = "quasars".into();
        let typing = s.search_block_rows("Untitled");
        assert_eq!(s.block_search.row_builds(), 1);
        assert!(Rc::ptr_eq(&first.rows, &typing.rows));

        // Empty query clears without bumping `answered_rev` repeatedly on subsequent empty frames.
        s.block_search.clear_answer();
        let empty_rev = s.block_search.answered_revision();
        s.block_search.clear_answer();
        assert_eq!(s.block_search.answered_revision(), empty_rev);

        // New answer invalidates `answered_rev`.
        s.search_query = "quasar".into();
        s.block_search
            .apply_answer(ws, "quasar".into(), vec![hit("quasar updated")]);
        let third = s.search_block_rows("Untitled");
        assert!(!Rc::ptr_eq(&first.rows, &third.rows));
        let builds_after_answer = s.block_search.row_builds();
        assert!(builds_after_answer >= 2);

        // Mutating the document list invalidates `doc_list_rev`.
        if let Some(doc) = s.active_workspace_mut().doc_mut("doc-arch") {
            doc.title = "Renamed Arch".into();
        }
        let fourth = s.search_block_rows("Untitled");
        assert_eq!(s.block_search.row_builds(), builds_after_answer + 1);
        assert_eq!(fourth[0].title, "Renamed Arch");
    }
}
