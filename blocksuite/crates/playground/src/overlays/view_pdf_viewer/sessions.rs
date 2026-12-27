//! Content identity of PDF payloads, the view's single LRU table of opened documents, and page
//! sharing between the embedded cards and the `CenterPeek` viewer of one view.

use std::{
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::Arc,
};

use crate::{
    PlaygroundView,
    block_flow::{
        EmbeddedPdfDocument, PdfAsyncPageResult, PdfParseResult, PdfPreviewPage,
        clamp_pdf_raster_scale, fast_pdf_content_hash, parse_pdf_document_scoped,
        request_pdf_page_for_ui,
    },
};

use super::PDF_DEFAULT_PAGE_PT;

/// Most documents one view keeps open at a time.
const MAX_CACHED_PDF_DOCS: usize = 8;
/// Raster scale of embedded cards. The viewer at 100% uses the same scale.
pub(super) const PDF_CARD_RASTER_SCALE: f32 = 1.5;
pub(super) const PDF_THUMB_RASTER_SCALE: f32 = 0.35;

/// Delivered pages of this view by (content hash, byte length, page, effective scale bits).
pub(super) type PdfDelivered = HashMap<(u64, usize, usize, u32), (PdfContent, PdfPreviewPage)>;

/// One immutable PDF payload. `is` is exact because this value keeps the allocation alive.
#[derive(Clone)]
pub(crate) struct PdfContent {
    bytes: Arc<Vec<u8>>,
    /// Sampled hash, computed once. A map key, never proof of equality.
    hash: u64,
}

impl PdfContent {
    pub(super) fn new(bytes: &Arc<Vec<u8>>) -> Self {
        Self {
            bytes: Arc::clone(bytes),
            hash: fast_pdf_content_hash(bytes),
        }
    }

    pub(super) fn hash(&self) -> u64 {
        self.hash
    }

    /// Whether `bytes` is this payload's allocation.
    pub(super) fn is(&self, bytes: &Arc<Vec<u8>>) -> bool {
        Arc::ptr_eq(&self.bytes, bytes)
    }

    /// Whether `bytes` holds this payload. Compares every byte when the allocation differs.
    pub(super) fn same_bytes(&self, bytes: &Arc<Vec<u8>>) -> bool {
        self.is(bytes) || self.bytes.as_slice() == bytes.as_slice()
    }

    /// Takes over `bytes` when it holds this payload, so later checks are pointer checks.
    pub(super) fn adopt(&mut self, bytes: &Arc<Vec<u8>>) -> bool {
        if self.is(bytes) {
            return true;
        }
        if self.same_bytes(bytes) {
            self.bytes = Arc::clone(bytes);
            return true;
        }
        false
    }

    fn page_key(&self, page_index: usize, scale_bits: u32) -> (u64, usize, usize, u32) {
        (self.hash, self.bytes.len(), page_index, scale_bits)
    }
}

enum Slot {
    /// The provider parses the document in the background.
    Opening,
    Open(Rc<EmbeddedPdfDocument>),
}

struct Session {
    content: PdfContent,
    slot: Slot,
}

/// What [`PdfSessions::lookup`] found for a source.
enum Found {
    Open(Rc<EmbeddedPdfDocument>),
    Opening(PdfContent),
    /// The source has no session, or its session held other bytes and is gone now.
    Missing {
        replaced: bool,
    },
}

/// The view's only cache of opened documents (`MAX_CACHED_PDF_DOCS`, least recently used first),
/// and the content each embedded card shows.
#[derive(Default)]
pub(crate) struct PdfSessions {
    order: VecDeque<String>,
    map: HashMap<String, Session>,
    /// Content of the current preview of each card, by block id.
    pub(super) cards: HashMap<String, PdfContent>,
    /// Content that did not open, by source id. Other bytes of the same source open again.
    pub(super) failed: HashMap<String, PdfContent>,
    /// Set when a document could not open because every session was in use.
    blocked: bool,
}

impl PdfSessions {
    fn touch(&mut self, source_id: &str) {
        if self.order.back().map(String::as_str) != Some(source_id) {
            self.order.retain(|s| s != source_id);
            self.order.push_back(source_id.to_string());
        }
    }

    fn lookup(&mut self, source_id: &str, bytes: &Arc<Vec<u8>>) -> Found {
        let Some(session) = self.map.get_mut(source_id) else {
            return Found::Missing { replaced: false };
        };
        if !session.content.adopt(bytes) {
            self.remove(source_id);
            return Found::Missing { replaced: true };
        }
        let found = match &session.slot {
            Slot::Open(doc) => Found::Open(Rc::clone(doc)),
            Slot::Opening => Found::Opening(session.content.clone()),
        };
        self.touch(source_id);
        found
    }

    /// Opened document of `source_id` without changing the LRU order.
    pub(super) fn doc(&self, source_id: &str) -> Option<&Rc<EmbeddedPdfDocument>> {
        match &self.map.get(source_id)?.slot {
            Slot::Open(doc) => Some(doc),
            Slot::Opening => None,
        }
    }

    /// Content of the session of `source_id`.
    pub(super) fn content(&self, source_id: &str) -> Option<&PdfContent> {
        self.map.get(source_id).map(|s| &s.content)
    }

    /// The least recently used open document that is not `in_use`. Opening documents stay.
    fn evictable(&self, in_use: &[String]) -> Option<&String> {
        self.order.iter().find(|source_id| {
            !in_use.contains(source_id)
                && self
                    .map
                    .get(source_id.as_str())
                    .is_some_and(|s| matches!(s.slot, Slot::Open(_)))
        })
    }

    fn has_room(&self, in_use: &[String]) -> bool {
        self.map.len() < MAX_CACHED_PDF_DOCS || self.evictable(in_use).is_some()
    }

    /// Frees a slot for a new document when the table is full.
    fn make_room(&mut self, in_use: &[String]) -> bool {
        if self.map.len() < MAX_CACHED_PDF_DOCS {
            return true;
        }
        match self.evictable(in_use).cloned() {
            Some(source_id) => {
                self.remove(&source_id);
                true
            }
            None => false,
        }
    }

    fn insert(&mut self, source_id: &str, content: PdfContent, slot: Slot) {
        self.map
            .insert(source_id.to_string(), Session { content, slot });
        self.touch(source_id);
    }

    fn remove(&mut self, source_id: &str) {
        self.map.remove(source_id);
        self.order.retain(|s| s != source_id);
    }

    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.map.clear();
        self.cards.clear();
        self.failed.clear();
        self.blocked = false;
    }

    /// Drops the sessions still opening for a source that nothing shows any more, and returns
    /// those sources. Otherwise they would hold their slots forever.
    pub(super) fn drop_abandoned_opening(&mut self, in_use: impl Fn(&str) -> bool) -> Vec<String> {
        let abandoned: Vec<String> = self
            .map
            .iter()
            .filter(|(source_id, s)| matches!(s.slot, Slot::Opening) && !in_use(source_id))
            .map(|(source_id, _)| source_id.clone())
            .collect();
        for source_id in &abandoned {
            self.remove(source_id);
        }
        abandoned
    }

    /// Clears and returns whether a document had to wait for a free session.
    pub(super) fn take_blocked(&mut self) -> bool {
        std::mem::take(&mut self.blocked)
    }

    #[cfg(test)]
    pub(super) fn lru_order(&self) -> Vec<String> {
        self.order.iter().cloned().collect()
    }
}

pub(super) enum SharedPdfLookup {
    Ready(Rc<EmbeddedPdfDocument>),
    Pending,
    Invalid,
    MissingBlob,
}

impl PlaygroundView {
    /// Sources whose sessions must stay: the viewer's document and the documents that cards
    /// still wait on.
    fn pdf_sources_in_use(&self) -> Vec<String> {
        let viewer = self.pdf_viewer.state.as_ref().map(|s| s.source_id.clone());
        let waiting = self
            .pdf_viewer
            .pending_previews
            .iter()
            .map(|(_, source_id, _, _)| source_id.clone());
        viewer.into_iter().chain(waiting).collect()
    }

    /// Whether the cards must be refreshed again in the same pass: a card waited for a session
    /// and one is free now.
    pub(super) fn retry_blocked_pdf_cards(&mut self) -> bool {
        let retry = self.pdf_viewer.doc_sessions.blocked
            && self
                .pdf_viewer
                .doc_sessions
                .has_room(&self.pdf_sources_in_use());
        if retry {
            self.pdf_viewer.doc_sessions.blocked = false;
        }
        retry
    }

    /// Looks up or opens the shared `EmbeddedPdfDocument` of `source_id`. Each content is opened
    /// once per session, and the blob's `Arc<Vec<u8>>` is shared without a copy.
    pub(super) fn resolve_shared_pdf_doc(&mut self, source_id: &str) -> SharedPdfLookup {
        let Some(bytes) = self.state.blobs.get(source_id).cloned() else {
            return SharedPdfLookup::MissingBlob;
        };
        let content = match self.pdf_viewer.doc_sessions.lookup(source_id, &bytes) {
            Found::Open(doc) => return SharedPdfLookup::Ready(doc),
            Found::Opening(content) => content,
            Found::Missing { replaced } => {
                if replaced
                    && self
                        .pdf_viewer
                        .state
                        .as_ref()
                        .is_some_and(|s| s.source_id == source_id)
                {
                    self.drop_pdf_viewer_rasters();
                }
                let sessions = &mut self.pdf_viewer.doc_sessions;
                match sessions.failed.get(source_id) {
                    Some(failed) if failed.same_bytes(&bytes) => return SharedPdfLookup::Invalid,
                    Some(_) => {
                        sessions.failed.remove(source_id);
                    }
                    None => {}
                }
                let in_use = self.pdf_sources_in_use();
                let sessions = &mut self.pdf_viewer.doc_sessions;
                if !sessions.has_room(&in_use) {
                    sessions.blocked = true;
                    return SharedPdfLookup::Pending;
                }
                let content = PdfContent::new(&bytes);
                sessions.make_room(&in_use);
                sessions.insert(source_id, content.clone(), Slot::Opening);
                content
            }
        };
        let parsed = parse_pdf_document_scoped(self.pdf_viewer.scope_id, source_id, bytes);
        let sessions = &mut self.pdf_viewer.doc_sessions;
        match parsed {
            PdfParseResult::Ready(doc) if doc.page_count() > 0 => {
                let doc = Rc::new(doc);
                sessions.insert(source_id, content, Slot::Open(Rc::clone(&doc)));
                SharedPdfLookup::Ready(doc)
            }
            PdfParseResult::Pending => SharedPdfLookup::Pending,
            PdfParseResult::Ready(_) | PdfParseResult::Invalid => {
                sessions.remove(source_id);
                sessions.failed.insert(source_id.to_string(), content);
                SharedPdfLookup::Invalid
            }
        }
    }

    /// Retires the viewer's pages and thumbnails after the shown document changed its bytes.
    fn drop_pdf_viewer_rasters(&mut self) {
        let pages: Vec<_> = self.pdf_viewer.pages.drain().map(|(_, (p, _))| p).collect();
        let thumbs: Vec<_> = self.pdf_viewer.thumbs.drain().map(|(_, p)| p).collect();
        self.pdf_viewer.total_page_bytes = 0;
        self.pdf_viewer.failed_pages.clear();
        self.pdf_viewer.page_sizes.clear();
        for page in pages.into_iter().chain(thumbs) {
            self.retire_pdf_image_if_unreferenced(page.image);
        }
    }

    /// Pages that the cards and the viewer of this view already show, keyed for sharing.
    fn delivered_pdf_pages(&self) -> PdfDelivered {
        let sessions = &self.pdf_viewer.doc_sessions;
        let entry = |content: &PdfContent, page: &PdfPreviewPage, scale: f32| {
            let eff = clamp_pdf_raster_scale(page.width_pt, page.height_pt, scale);
            (
                content.page_key(page.page_index, eff.to_bits()),
                (content.clone(), page.clone()),
            )
        };
        let mut delivered: PdfDelivered = self
            .pdf_previews
            .iter()
            .filter(|(_, page)| page.page_count > 0)
            .filter_map(|(block_id, page)| {
                let content = sessions.cards.get(block_id)?;
                Some(entry(content, page, PDF_CARD_RASTER_SCALE))
            })
            .collect();
        if let Some(content) = self
            .pdf_viewer
            .state
            .as_ref()
            .and_then(|s| sessions.content(&s.source_id))
        {
            for ((_, tier), (page, _)) in &self.pdf_viewer.pages {
                let (key, value) = entry(content, page, f32::from(*tier) / 4.0);
                delivered.insert(key, value);
            }
            for page in self.pdf_viewer.thumbs.values() {
                let (key, value) = entry(content, page, PDF_THUMB_RASTER_SCALE);
                delivered.insert(key, value);
            }
        }
        delivered
    }

    /// Requests a page of `doc` (the session of `source_id`). A page that a card or the viewer of
    /// this view already shows at the same effective scale is shared instead of rendered again.
    /// `delivered` is built on first use and collects the pages that become ready.
    pub(super) fn request_shared_pdf_page(
        &mut self,
        doc: &EmbeddedPdfDocument,
        source_id: &str,
        page_idx: usize,
        scale: f32,
        delivered: &mut Option<PdfDelivered>,
    ) -> PdfAsyncPageResult {
        let Some(content) = self.pdf_viewer.doc_sessions.content(source_id).cloned() else {
            return request_pdf_page_for_ui(doc, page_idx, scale);
        };
        let actual = page_idx.min(doc.page_count().saturating_sub(1));
        let (w_pt, h_pt) = doc
            .page_sizes()
            .get(actual)
            .copied()
            .unwrap_or(PDF_DEFAULT_PAGE_PT);
        let key = content.page_key(actual, clamp_pdf_raster_scale(w_pt, h_pt, scale).to_bits());
        let delivered = delivered.get_or_insert_with(|| self.delivered_pdf_pages());
        if let Some((shown, page)) = delivered.get(&key)
            && shown.same_bytes(&content.bytes)
        {
            return PdfAsyncPageResult::Ready(page.clone());
        }
        let result = request_pdf_page_for_ui(doc, page_idx, scale);
        if let PdfAsyncPageResult::Ready(page) = &result {
            delivered.insert(key, (content, page.clone()));
        }
        result
    }

    /// Runs another preview refresh when a document waited for a free session, because closing
    /// the viewer frees one without any page arriving.
    pub(super) fn resume_blocked_pdf_previews(&mut self) {
        if self.pdf_viewer.doc_sessions.take_blocked() {
            let attachments = self.active_pdf_attachments();
            self.refresh_pdf_previews(&attachments);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_sessions_evict_least_recent_open_document_not_in_use() {
        let _lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::block_flow::register_pdf_page_provider(None);
        let fixture =
            Arc::new(crate::overlays::tests_pdf_viewer_mobile::build_multi_page_valid_pdf(1));
        let doc = || {
            let PdfParseResult::Ready(doc) =
                crate::block_flow::parse_pdf_document_arc("", Arc::clone(&fixture))
            else {
                panic!("the fixture parses on the calling thread without a provider");
            };
            Rc::new(doc)
        };
        let payload = |b: u8| Arc::new(vec![b; 4]);
        let mut sessions = PdfSessions::default();
        for i in 0..MAX_CACHED_PDF_DOCS as u8 {
            let slot = if i == 1 {
                Slot::Opening
            } else {
                Slot::Open(doc())
            };
            sessions.insert(&format!("s{i}"), PdfContent::new(&payload(i)), slot);
        }
        let _ = sessions.lookup("s0", &payload(0));
        let cases: [(&[&str], Option<&str>); 3] = [
            (&[], Some("s2")),
            (&["s3", "s4"], Some("s5")),
            (&["s0", "s3", "s4", "s6", "s7", "new-s2", "new-s5"], None),
        ];
        for (in_use, evicted) in cases {
            let before = sessions.lru_order();
            let in_use: Vec<String> = in_use.iter().map(|s| s.to_string()).collect();
            let freed = sessions.make_room(&in_use);
            let gone: Vec<_> = before
                .iter()
                .filter(|s| !sessions.lru_order().contains(s))
                .cloned()
                .collect();
            assert_eq!(freed, evicted.is_some(), "in use {in_use:?}");
            assert_eq!(
                gone,
                evicted.map(String::from).into_iter().collect::<Vec<_>>()
            );
            if freed {
                let source = format!("new-{}", evicted.unwrap_or_default());
                sessions.insert(&source, PdfContent::new(&payload(9)), Slot::Open(doc()));
            }
        }
        assert!(
            sessions.lru_order().contains(&"s1".to_string()),
            "an opening document is never evicted"
        );
        crate::block_flow::restore_native_pdf_page_provider();
    }

    #[test]
    fn pdf_content_identity_uses_pointer_then_full_bytes_never_the_sampled_hash() {
        let original = Arc::new(vec![7u8; 200_000]);
        let mut changed = vec![7u8; 200_000];
        changed[30_000] = 8;
        let changed = Arc::new(changed);
        let copy = Arc::new(original.to_vec());
        assert_eq!(
            fast_pdf_content_hash(&original),
            fast_pdf_content_hash(&changed),
            "the sampled hash misses this change"
        );
        let mut content = PdfContent::new(&original);
        assert!(content.is(&original));
        assert!(!content.is(&copy) && content.same_bytes(&copy));
        assert!(!content.same_bytes(&changed));
        assert!(!content.adopt(&changed));
        assert!(content.adopt(&copy) && content.is(&copy));
    }
}
