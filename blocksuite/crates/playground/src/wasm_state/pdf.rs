//! Main-thread state of the WebAssembly (`wasm32`) PDF worker (`WasmPdfPageProvider`).
//!
//! The PDF worker keeps each opened document parsed under a `doc_id` that this state assigns.
//! This state is the only owner of what is open there:
//! - A session opens a document version (`pdf_key`) once. Page requests name its `doc_id`, so
//!   the bytes cross to the worker once per open, not once per page.
//! - At most `MAX_OPEN_PDF_DOCS` sessions and `MAX_OPEN_PDF_BYTES` source bytes are open. The
//!   least recently used sessions with no unanswered worker request close first, and only when
//!   closing them makes the new document fit. Otherwise the new document waits for the next
//!   delivery. An empty document or one larger than `MAX_OPEN_PDF_BYTES` is `Invalid` and never
//!   goes to the worker.
//! - A session closes when the last view scope that requested its pages is cleared, or when a
//!   scope is cleared before any page request claimed the session.
//! - `doc_id` values increase and are never reused while the worker runs. Before they run out,
//!   the state drops every session and the caller restarts the worker.
//!
//! Per-view `scope_id` requests stay isolated:
//! - Closing view A (`clear_scope(scope_a)`) cancels A's pending entries without dropping B's;
//! - A single-page worker error affects only scopes still waiting on that exact
//!   `(pdf_key, page_index, scale_bits)` request and never invalidates a valid document count;
//! - An open failure marks the document `Invalid` independently of page requests.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::block_flow::{
    PdfPageCount, PdfPreviewPage, PdfStagingMailbox, downsample_rgba_2x_until_cap,
    rgba_pixels_to_render_image,
};

pub(crate) type PdfPageKey = (u64, String, usize, u32);

const MAX_OPEN_PDF_DOCS: usize = 8;
const MAX_OPEN_PDF_BYTES: usize = 256 * 1024 * 1024;

/// What the caller sends to the worker bridge after a state change, outside the state lock.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkerPlan {
    /// Terminate the worker first, because every `doc_id` was used.
    pub(crate) restart: bool,
    /// Sessions that this change closed.
    pub(crate) close: Vec<u32>,
    /// The session is new: open it with the request bytes.
    pub(crate) open: bool,
}

/// Outcome of a page count query.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CountStep {
    Known(PdfPageCount),
    /// Send the plan, which opens the new session `doc_id`.
    Open {
        doc_id: u32,
        plan: WorkerPlan,
    },
}

/// Outcome of a page request.
pub(crate) enum PageStep {
    Staged(Result<PdfPreviewPage, ()>),
    /// An identical request is on its way, or the open budget waits for a delivery.
    Pending,
    /// Send the plan, open `doc_id` when the plan says so or the restarted worker lost it, then
    /// request the page.
    Render {
        doc_id: u32,
        plan: WorkerPlan,
    },
}

struct PdfSession {
    doc_id: u32,
    source_bytes: usize,
    last_used: u64,
    scopes: HashSet<u64>,
    /// Worker requests (opens and renders) not answered yet.
    unanswered: u32,
    /// The last scope that could claim this session was cleared while its open was on the way.
    /// The session closes when the open is answered, unless a page request claims it first.
    close_if_unclaimed: bool,
}

pub(crate) struct WasmPdfState {
    counts: HashMap<String, PdfPageCount>,
    sessions: HashMap<String, PdfSession>,
    session_keys: HashMap<u32, String>,
    next_doc_id: u32,
    clock: u64,
    admission_waiting: bool,
    pages: PdfStagingMailbox<PdfPageKey>,
    in_flight: HashSet<PdfPageKey>,
    cap_bytes: usize,
}

impl WasmPdfState {
    pub(crate) fn new(cap_bytes: usize) -> Self {
        Self {
            counts: HashMap::new(),
            sessions: HashMap::new(),
            session_keys: HashMap::new(),
            next_doc_id: 1,
            clock: 0,
            admission_waiting: false,
            pages: PdfStagingMailbox::with_cap(cap_bytes),
            in_flight: HashSet::new(),
            cap_bytes,
        }
    }

    /// Returns the page count of `pdf_key`, or opens a session for it.
    pub(crate) fn query_or_open(&mut self, pdf_key: &str, source_bytes: usize) -> CountStep {
        if !Self::fits_worker(source_bytes) {
            return CountStep::Known(PdfPageCount::Invalid);
        }
        if let Some(&status) = self.counts.get(pdf_key) {
            self.touch(pdf_key);
            return CountStep::Known(status);
        }
        if self.sessions.contains_key(pdf_key) {
            self.touch(pdf_key);
            return CountStep::Known(PdfPageCount::Pending);
        }
        match self.admit(pdf_key, source_bytes) {
            Some((doc_id, plan)) => CountStep::Open { doc_id, plan },
            None => CountStep::Known(PdfPageCount::Pending),
        }
    }

    /// Consumes a staged page result if present. Otherwise registers `(scope_id, pdf_key,
    /// page_index, scale_bits)` in `in_flight` and decides whether a worker request goes out.
    pub(crate) fn take_staged_or_begin_page(
        &mut self,
        scope_id: u64,
        pdf_key: &str,
        source_bytes: usize,
        page_index: usize,
        scale: f32,
    ) -> PageStep {
        let scale_bits = scale.to_bits();
        let key: PdfPageKey = (scope_id, pdf_key.to_string(), page_index, scale_bits);
        if let Some(staged) = self.pages.take(&key) {
            return PageStep::Staged(staged);
        }
        if !Self::fits_worker(source_bytes) {
            return PageStep::Staged(Err(()));
        }
        let already_in_flight = self
            .in_flight
            .iter()
            .any(|(_, k, p, s)| k == pdf_key && *p == page_index && *s == scale_bits);
        let step = if already_in_flight {
            PageStep::Pending
        } else if let Some(session) = self.sessions.get(pdf_key) {
            let doc_id = session.doc_id;
            self.touch(pdf_key);
            PageStep::Render {
                doc_id,
                plan: WorkerPlan::default(),
            }
        } else {
            match self.admit(pdf_key, source_bytes) {
                Some((doc_id, plan)) => PageStep::Render { doc_id, plan },
                None => return PageStep::Pending,
            }
        };
        self.in_flight.insert(key);
        if let Some(session) = self.sessions.get_mut(pdf_key) {
            session.scopes.insert(scope_id);
            session.close_if_unclaimed = false;
            if matches!(step, PageStep::Render { .. }) {
                session.unanswered += 1;
            }
        }
        step
    }

    /// Records an open that the caller sent for a session whose worker restarted.
    pub(crate) fn note_reopen(&mut self, doc_id: u32) {
        if let Some(session) = self.session_by_id(doc_id) {
            session.unanswered += 1;
        }
    }

    /// Withdraws a request that the bridge could not send.
    pub(crate) fn cancel_page_request(
        &mut self,
        scope_id: u64,
        pdf_key: &str,
        page_index: usize,
        scale: f32,
    ) {
        let key: PdfPageKey = (scope_id, pdf_key.to_string(), page_index, scale.to_bits());
        self.in_flight.remove(&key);
        if let Some(session) = self.sessions.get_mut(pdf_key) {
            session.unanswered = session.unanswered.saturating_sub(1);
        }
    }

    /// Withdraws a session whose open the bridge could not send.
    pub(crate) fn cancel_open(&mut self, doc_id: u32) {
        if let Some(pdf_key) = self.session_keys.remove(&doc_id) {
            self.sessions.remove(&pdf_key);
            self.in_flight.retain(|(_, k, _, _)| k != &pdf_key);
        }
    }

    /// Stores the page count of an opened session. Returns whether a view should refresh.
    /// Closes zero-page sessions immediately when idle, or when no page request claimed them.
    pub(crate) fn deliver_open(&mut self, doc_id: u32, page_count: usize) -> (bool, Option<u32>) {
        self.admission_waiting = false;
        let Some(pdf_key) = self.answer(doc_id) else {
            return (true, None);
        };
        let status = if page_count > 0 {
            PdfPageCount::Ready(page_count)
        } else {
            PdfPageCount::Invalid
        };
        self.counts.insert(pdf_key.clone(), status);
        let closed = if page_count == 0
            && self
                .sessions
                .get(&pdf_key)
                .is_some_and(|s| s.unanswered == 0)
        {
            self.close(&pdf_key)
        } else {
            self.close_unclaimed(&pdf_key)
        };
        (true, closed)
    }

    /// Marks a document `Invalid` after the worker failed to open it. A document that opened
    /// before keeps its page count: then the failure comes from a worker that stopped, not from
    /// the document. Later unknown `doc_id` errors for its pages stay single-page failures.
    /// Closes first-open failures immediately when idle, or unclaimed sessions on reopen errors.
    pub(crate) fn deliver_open_error(&mut self, doc_id: u32) -> (bool, Option<u32>) {
        self.admission_waiting = false;
        let Some(pdf_key) = self.answer(doc_id) else {
            return (true, None);
        };
        let had_ready = matches!(self.counts.get(&pdf_key), Some(PdfPageCount::Ready(_)));
        if !had_ready {
            self.counts.insert(pdf_key.clone(), PdfPageCount::Invalid);
        }
        let closed = if !had_ready
            && self
                .sessions
                .get(&pdf_key)
                .is_some_and(|s| s.unanswered == 0)
        {
            self.close(&pdf_key)
        } else {
            self.close_unclaimed(&pdf_key)
        };
        (true, closed)
    }

    /// Delivers a single-page render failure strictly to scopes still waiting on
    /// `(pdf_key, page_index, scale.to_bits())`, leaving document `counts` and other pages intact.
    pub(crate) fn deliver_page_error(
        &mut self,
        doc_id: u32,
        page_index: usize,
        scale: f32,
    ) -> bool {
        let wake = std::mem::take(&mut self.admission_waiting);
        let Some(pdf_key) = self.answer(doc_id) else {
            return wake;
        };
        let scopes = self.take_waiting_scopes(&pdf_key, page_index, scale.to_bits());
        for sc in &scopes {
            self.pages
                .stage_failed((*sc, pdf_key.clone(), page_index, scale.to_bits()));
        }
        wake || !scopes.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver_page_ready(
        &mut self,
        doc_id: u32,
        page_index: usize,
        page_count: usize,
        scale: f32,
        width_px: u32,
        height_px: u32,
        rgba: &[u8],
    ) -> bool {
        let wake = std::mem::take(&mut self.admission_waiting);
        let Some(pdf_key) = self.answer(doc_id) else {
            return wake;
        };
        let s_bits = scale.to_bits();
        let scopes = self.take_waiting_scopes(&pdf_key, page_index, s_bits);
        if scopes.is_empty() {
            return wake;
        }
        let safe_scale = scale.max(f32::EPSILON);
        let orig_w_pt = ((width_px as f32) / safe_scale).max(1.0);
        let orig_h_pt = ((height_px as f32) / safe_scale).max(1.0);
        let (eff_w, eff_h, eff_rgba) =
            downsample_rgba_2x_until_cap(width_px, height_px, rgba, self.cap_bytes);
        if let Some(image) = rgba_pixels_to_render_image(eff_w, eff_h, &eff_rgba) {
            self.counts
                .insert(pdf_key.clone(), PdfPageCount::Ready(page_count));
            for sc in scopes {
                let page = PdfPreviewPage {
                    page_index,
                    page_count,
                    image: Arc::clone(&image),
                    width_pt: orig_w_pt,
                    height_pt: orig_h_pt,
                };
                let _ = self.pages.stage_ready(
                    (sc, pdf_key.clone(), page_index, s_bits),
                    page,
                    eff_rgba.len(),
                );
            }
        } else {
            for sc in scopes {
                self.pages
                    .stage_failed((sc, pdf_key.clone(), page_index, s_bits));
            }
        }
        true
    }

    pub(crate) fn prune_source(
        &mut self,
        scope_id: u64,
        source_id: &str,
        keep_keys: &HashSet<(usize, u32)>,
    ) -> Vec<Arc<ui::RenderImage>> {
        let prefix = format!("{source_id}:");
        let matches_src = |k: &str| k == source_id || k.starts_with(&prefix);
        self.in_flight.retain(|(sc, k, p, s)| {
            *sc != scope_id || !matches_src(k) || keep_keys.contains(&(*p, *s))
        });
        self.pages.drain_matching(|(sc, k, p, s)| {
            *sc == scope_id && matches_src(k) && !keep_keys.contains(&(*p, *s))
        })
    }

    /// Drops the pending requests and staged pages of `scope_id`, and closes the sessions that
    /// no other scope requested pages from. Returns the retired images and the closed `doc_id`s.
    pub(crate) fn clear_scope(&mut self, scope_id: u64) -> (Vec<Arc<ui::RenderImage>>, Vec<u32>) {
        self.in_flight.retain(|(sc, _, _, _)| *sc != scope_id);
        let mut released = Vec::new();
        for (pdf_key, session) in &mut self.sessions {
            let was_claimed = session.scopes.remove(&scope_id);
            if !session.scopes.is_empty() {
                continue;
            }
            if was_claimed || session.unanswered == 0 {
                released.push(pdf_key.clone());
            } else {
                session.close_if_unclaimed = true;
            }
        }
        let closed = released
            .into_iter()
            .filter_map(|pdf_key| self.close(&pdf_key))
            .collect();
        (
            self.pages.drain_matching(|(sc, _, _, _)| *sc == scope_id),
            closed,
        )
    }

    /// Opens a session for `pdf_key`, closing least recently used idle sessions to fit the
    /// budget. Closes nothing and returns `None` when closing every idle session would still
    /// not make the new document fit.
    fn admit(&mut self, pdf_key: &str, source_bytes: usize) -> Option<(u32, WorkerPlan)> {
        let mut plan = WorkerPlan::default();
        if self.next_doc_id == u32::MAX {
            self.restart_worker();
            plan.restart = true;
        }
        let mut idle: Vec<(u64, &String, usize)> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.unanswered == 0)
            .map(|(k, s)| (s.last_used, k, s.source_bytes))
            .collect();
        idle.sort_unstable_by_key(|(last_used, _, _)| *last_used);
        let mut open_docs = self.sessions.len();
        let mut open_bytes: usize = self.sessions.values().map(|s| s.source_bytes).sum();
        let mut victims = Vec::new();
        let mut idle = idle.into_iter();
        while open_docs >= MAX_OPEN_PDF_DOCS || open_bytes + source_bytes > MAX_OPEN_PDF_BYTES {
            let Some((_, key, bytes)) = idle.next() else {
                self.admission_waiting = true;
                return None;
            };
            open_docs -= 1;
            open_bytes -= bytes;
            victims.push(key.clone());
        }
        for key in victims {
            plan.close.extend(self.close(&key));
        }
        let doc_id = self.next_doc_id;
        self.next_doc_id += 1;
        self.clock += 1;
        plan.close.extend(self.close(pdf_key));
        self.sessions.insert(
            pdf_key.to_string(),
            PdfSession {
                doc_id,
                source_bytes,
                last_used: self.clock,
                scopes: HashSet::new(),
                unanswered: 1,
                close_if_unclaimed: false,
            },
        );
        self.session_keys.insert(doc_id, pdf_key.to_string());
        plan.open = true;
        Some((doc_id, plan))
    }

    /// Forgets every session and `doc_id` and drops the pending page requests. The views send
    /// their requests again on the next refresh.
    fn restart_worker(&mut self) {
        self.sessions.clear();
        self.session_keys.clear();
        self.in_flight.clear();
        self.next_doc_id = 1;
    }

    /// Only documents the worker accepts in one request go to it.
    fn fits_worker(source_bytes: usize) -> bool {
        (1..=MAX_OPEN_PDF_BYTES).contains(&source_bytes)
    }

    fn close_unclaimed(&mut self, pdf_key: &str) -> Option<u32> {
        let session = self.sessions.get(pdf_key)?;
        if session.close_if_unclaimed && session.scopes.is_empty() && session.unanswered == 0 {
            self.close(pdf_key)
        } else {
            None
        }
    }

    fn close(&mut self, pdf_key: &str) -> Option<u32> {
        let session = self.sessions.remove(pdf_key)?;
        self.session_keys.remove(&session.doc_id);
        self.in_flight.retain(|(_, k, _, _)| k != pdf_key);
        Some(session.doc_id)
    }

    fn touch(&mut self, pdf_key: &str) {
        if let Some(session) = self.sessions.get_mut(pdf_key) {
            self.clock += 1;
            session.last_used = self.clock;
        }
    }

    fn session_by_id(&mut self, doc_id: u32) -> Option<&mut PdfSession> {
        let pdf_key = self.session_keys.get(&doc_id)?;
        self.sessions.get_mut(pdf_key)
    }

    /// Counts one answer for `doc_id` and returns its `pdf_key`, or `None` when the session is
    /// closed.
    fn answer(&mut self, doc_id: u32) -> Option<String> {
        let pdf_key = self.session_keys.get(&doc_id)?.clone();
        let session = self.sessions.get_mut(&pdf_key)?;
        if session.doc_id != doc_id {
            return None;
        }
        session.unanswered = session.unanswered.saturating_sub(1);
        Some(pdf_key)
    }

    fn take_waiting_scopes(&mut self, pdf_key: &str, page_index: usize, s_bits: u32) -> Vec<u64> {
        let mut scopes = Vec::new();
        self.in_flight.retain(|(sc, k, p, s)| {
            let hit = k == pdf_key && *p == page_index && *s == s_bits;
            if hit {
                scopes.push(*sc);
            }
            !hit
        });
        scopes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RGBA_4X4: [u8; 64] = [255; 64];

    fn render_doc(state: &mut WasmPdfState, scope: u64, key: &str, page: usize) -> u32 {
        match state.take_staged_or_begin_page(scope, key, 1024, page, 1.0) {
            PageStep::Render { doc_id, plan } => {
                assert!(
                    plan.close.is_empty() && !plan.restart,
                    "{key} closes nothing"
                );
                doc_id
            }
            _ => panic!("{key} page {page} must go to the worker"),
        }
    }

    fn open_doc(state: &mut WasmPdfState, key: &str) -> (u32, WorkerPlan) {
        match state.query_or_open(key, 1024) {
            CountStep::Open { doc_id, plan } => (doc_id, plan),
            other => panic!("{key} must open, got {other:?}"),
        }
    }

    #[test]
    fn page_errors_stay_per_scope_and_open_errors_mark_only_their_document() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        let (doc, plan) = open_doc(&mut state, "doc");
        assert!(plan.open && plan.close.is_empty() && !plan.restart);
        assert!(state.deliver_open(doc, 5).0);
        assert_eq!(
            state.query_or_open("doc", 1024),
            CountStep::Known(PdfPageCount::Ready(5))
        );

        // View A (scope 1) requests page 0; view B (scope 2) requests page 1 of the same PDF.
        assert_eq!(render_doc(&mut state, 1, "doc", 0), doc);
        assert_eq!(render_doc(&mut state, 2, "doc", 1), doc);
        // A second scope on the same page waits for the request on its way.
        assert!(matches!(
            state.take_staged_or_begin_page(2, "doc", 1024, 0, 1.0),
            PageStep::Pending
        ));

        // View A closes before page 0 finishes. The session stays open for view B.
        let (_, closed) = state.clear_scope(1);
        assert!(closed.is_empty());
        assert!(
            state.deliver_page_error(doc, 0, 1.0),
            "scope 2 still waits on page 0"
        );
        assert_eq!(
            state.query_or_open("doc", 1024),
            CountStep::Known(PdfPageCount::Ready(5)),
            "a page error never downgrades a valid count"
        );
        assert!(matches!(
            state.take_staged_or_begin_page(2, "doc", 1024, 0, 1.0),
            PageStep::Staged(Err(()))
        ));

        assert!(state.deliver_page_ready(doc, 1, 5, 1.0, 4, 4, &RGBA_4X4));
        match state.take_staged_or_begin_page(2, "doc", 1024, 1, 1.0) {
            PageStep::Staged(Ok(page)) => assert_eq!((page.page_index, page.page_count), (1, 5)),
            _ => panic!("page 1 must be staged for scope 2"),
        }

        // An open error marks its document invalid. Its pipelined page fails on its own.
        let (bad, _) = open_doc(&mut state, "corrupt");
        assert_eq!(render_doc(&mut state, 2, "corrupt", 0), bad);
        assert!(state.deliver_open_error(bad).0);
        assert!(state.deliver_page_error(bad, 0, 1.0));
        assert_eq!(
            state.query_or_open("corrupt", 1024),
            CountStep::Known(PdfPageCount::Invalid)
        );

        // Clearing the last scope closes both sessions. Late results are ignored.
        let (_, mut closed) = state.clear_scope(2);
        closed.sort_unstable();
        assert_eq!(closed, vec![doc, bad]);
        assert!(!state.deliver_page_ready(doc, 3, 5, 1.0, 4, 4, &RGBA_4X4));
        assert!(state.in_flight.is_empty() && state.sessions.is_empty());
    }

    #[test]
    fn open_budget_closes_least_recently_used_idle_session_and_waits_when_all_are_busy() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        let ids: Vec<u32> = (0..MAX_OPEN_PDF_DOCS)
            .map(|i| open_doc(&mut state, &format!("doc{i}")).0)
            .collect();
        assert_eq!(ids, (1..=MAX_OPEN_PDF_DOCS as u32).collect::<Vec<_>>());

        // Every session waits for its open answer, so a ninth document waits too.
        assert_eq!(
            state.query_or_open("doc8", 1024),
            CountStep::Known(PdfPageCount::Pending)
        );
        assert!(matches!(
            state.take_staged_or_begin_page(1, "doc8", 1024, 0, 1.0),
            PageStep::Pending
        ));
        assert!(
            state.in_flight.is_empty(),
            "a waiting page holds no request"
        );

        // Any answer wakes the views. `doc0` is answered but used most recently afterwards.
        for &id in &ids {
            assert!(state.deliver_open(id, 1).0);
        }
        assert!(matches!(
            state.query_or_open("doc0", 1024),
            CountStep::Known(PdfPageCount::Ready(1))
        ));
        let (doc8, plan) = open_doc(&mut state, "doc8");
        assert_eq!(
            (doc8, plan.close),
            (MAX_OPEN_PDF_DOCS as u32 + 1, vec![ids[1]])
        );

        // A large document closes idle sessions until the byte budget fits.
        let big = MAX_OPEN_PDF_BYTES - 1024 * 6;
        let (_, plan) = match state.query_or_open("big", big) {
            CountStep::Open { doc_id, plan } => (doc_id, plan),
            other => panic!("big must open, got {other:?}"),
        };
        assert_eq!(plan.close, vec![ids[2], ids[3]]);
    }

    #[test]
    fn doc_ids_restart_with_the_worker_before_they_run_out() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        let old = render_doc(&mut state, 1, "doc", 0);
        state.next_doc_id = u32::MAX;
        let (doc_id, plan) = open_doc(&mut state, "other");
        assert!(plan.restart && plan.open);
        assert_eq!(doc_id, 1);
        assert!(state.in_flight.is_empty());
        assert!(!state.deliver_page_ready(old + 1000, 0, 1, 1.0, 4, 4, &RGBA_4X4));
        assert_eq!(
            render_doc(&mut state, 1, "doc", 0),
            2,
            "a dropped session opens again"
        );
    }

    #[test]
    fn bridge_failures_withdraw_requests_and_reopens_count_as_unanswered() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        // The bridge could not send a new session's open: nothing stays behind.
        let doc = render_doc(&mut state, 1, "doc", 0);
        state.cancel_page_request(1, "doc", 0, 1.0);
        state.cancel_open(doc);
        assert!(state.sessions.is_empty() && state.in_flight.is_empty());

        // A restarted worker lost the session: the reopen is one more unanswered request.
        let doc = render_doc(&mut state, 1, "doc", 0);
        state.note_reopen(doc);
        assert_eq!(state.sessions["doc"].unanswered, 3);
        assert!(state.deliver_open(doc, 2).0);
        assert!(state.deliver_open(doc, 2).0);
        assert!(state.deliver_page_ready(doc, 0, 2, 1.0, 4, 4, &RGBA_4X4));
        assert_eq!(state.sessions["doc"].unanswered, 0);

        // Pruning a source keeps the kept pages and drops the others of that scope only.
        let keep: HashSet<(usize, u32)> = [(1, 1.0f32.to_bits())].into_iter().collect();
        render_doc(&mut state, 1, "doc", 1);
        render_doc(&mut state, 1, "doc", 2);
        assert!(matches!(
            state.take_staged_or_begin_page(2, "doc", 1024, 2, 1.0),
            PageStep::Pending
        ));
        assert_eq!(
            state.prune_source(1, "doc", &keep).len(),
            1,
            "staged page 0 retires"
        );
        let mut left: Vec<(u64, usize)> = state.in_flight.iter().map(|k| (k.0, k.2)).collect();
        left.sort_unstable();
        assert_eq!(left, vec![(1, 1), (2, 2)]);
    }

    #[test]
    fn admission_closes_idle_sessions_only_when_the_new_document_then_fits() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        // One idle 1 KiB session and seven busy ones.
        let (idle, _) = open_doc(&mut state, "idle");
        assert!(state.deliver_open(idle, 1).0);
        for i in 0..MAX_OPEN_PDF_DOCS - 1 {
            open_doc(&mut state, &format!("busy{i}"));
        }
        // Closing the idle session frees a slot but not enough bytes: nothing closes.
        let big = MAX_OPEN_PDF_BYTES - 1024 * 3;
        assert_eq!(
            state.query_or_open("big", big),
            CountStep::Known(PdfPageCount::Pending)
        );
        assert!(
            state.sessions.contains_key("idle"),
            "the idle session stays open"
        );
        assert_eq!(state.sessions.len(), MAX_OPEN_PDF_DOCS);
        // A small document fits once the idle session closes.
        let (_, plan) = open_doc(&mut state, "small");
        assert_eq!(plan.close, vec![idle]);

        // Empty and oversized documents never go to the worker.
        for (key, bytes) in [("empty", 0), ("huge", MAX_OPEN_PDF_BYTES + 1)] {
            assert_eq!(
                state.query_or_open(key, bytes),
                CountStep::Known(PdfPageCount::Invalid)
            );
            assert!(matches!(
                state.take_staged_or_begin_page(1, key, bytes, 0, 1.0),
                PageStep::Staged(Err(()))
            ));
        }
        assert!(matches!(
            state.query_or_open("limit", MAX_OPEN_PDF_BYTES),
            CountStep::Known(PdfPageCount::Pending)
        ));
    }

    #[test]
    fn unclaimed_sessions_close_with_their_scope_and_reopen_failures_keep_counts() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);
        // Answered and never claimed: clearing a scope closes it at once.
        let (answered, _) = open_doc(&mut state, "answered");
        assert_eq!(state.deliver_open(answered, 2), (true, None));
        // Still waiting for its open: it closes when the answer comes.
        let (waiting, _) = open_doc(&mut state, "waiting");
        // Claimed by a page request before the answer: it stays open.
        let (claimed, _) = open_doc(&mut state, "claimed");
        assert_eq!(render_doc(&mut state, 2, "claimed", 0), claimed);

        let (_, closed) = state.clear_scope(1);
        assert_eq!(closed, vec![answered]);
        assert_eq!(state.deliver_open(waiting, 3), (true, Some(waiting)));
        assert_eq!(state.deliver_open(claimed, 4), (true, None));
        assert!(state.sessions.contains_key("claimed"));

        // A reopen that fails after a worker restart keeps the known page count.
        state.note_reopen(claimed);
        assert_eq!(state.deliver_open_error(claimed), (true, None));
        assert_eq!(
            state.query_or_open("claimed", 1024),
            CountStep::Known(PdfPageCount::Ready(4))
        );
    }

    #[test]
    fn close_clears_in_flight_invalid_opens_free_slots_and_bad_sizes_skip_counts() {
        let mut state = WasmPdfState::new(32 * 1024 * 1024);

        // 1. Out-of-range sizes return Invalid without accumulating entries in `counts`.
        for (key, bytes) in [("empty", 0), ("huge", MAX_OPEN_PDF_BYTES + 1)] {
            assert_eq!(
                state.query_or_open(key, bytes),
                CountStep::Known(PdfPageCount::Invalid)
            );
            assert!(!state.counts.contains_key(key));
        }

        // 2. Zero-page opens and first-open errors immediately close and free the 8-slot budget.
        let (zero_doc, _) = open_doc(&mut state, "zero");
        assert_eq!(state.deliver_open(zero_doc, 0), (true, Some(zero_doc)));
        assert!(!state.sessions.contains_key("zero"));
        assert_eq!(
            state.query_or_open("zero", 1024),
            CountStep::Known(PdfPageCount::Invalid)
        );

        let (err_doc, _) = open_doc(&mut state, "broken");
        assert_eq!(state.deliver_open_error(err_doc), (true, Some(err_doc)));
        assert!(!state.sessions.contains_key("broken"));
        assert_eq!(
            state.query_or_open("broken", 1024),
            CountStep::Known(PdfPageCount::Invalid)
        );

        // Reopen failure on a previously Ready document keeps Ready(3) and stays open when claimed.
        let (good_doc, _) = open_doc(&mut state, "good");
        assert_eq!(state.deliver_open(good_doc, 3), (true, None));
        assert_eq!(render_doc(&mut state, 1, "good", 0), good_doc);
        assert!(state.deliver_page_ready(good_doc, 0, 3, 1.0, 4, 4, &RGBA_4X4));
        state.note_reopen(good_doc);
        assert_eq!(state.deliver_open_error(good_doc), (true, None));
        assert_eq!(
            state.query_or_open("good", 1024),
            CountStep::Known(PdfPageCount::Ready(3))
        );
        assert!(state.sessions.contains_key("good"));

        // 3. Closing or cancelling a session clears its `in_flight` keys so re-requesting sends Render.
        let doc = render_doc(&mut state, 7, "evicted", 0);
        assert!(state.in_flight.iter().any(|(_, k, _, _)| k == "evicted"));
        assert_eq!(state.close("evicted"), Some(doc));
        assert!(!state.in_flight.iter().any(|(_, k, _, _)| k == "evicted"));
        assert!(matches!(
            state.take_staged_or_begin_page(7, "evicted", 1024, 0, 1.0),
            PageStep::Render { .. }
        ));

        let cancelled = render_doc(&mut state, 8, "cancelled", 0);
        state.cancel_open(cancelled);
        assert!(!state.in_flight.iter().any(|(_, k, _, _)| k == "cancelled"));
        assert!(matches!(
            state.take_staged_or_begin_page(8, "cancelled", 1024, 0, 1.0),
            PageStep::Render { .. }
        ));
    }
}
