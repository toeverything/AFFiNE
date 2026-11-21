//! Native background image decode admission, batched UI completion drain, and capture preflight.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use blocksuite_playground_doc::read::BlockContent;
use tokio::sync::oneshot;
use ui::{BackgroundExecutor, Context, Global, RenderImage, Task};

use crate::{FormFactor, PlaygroundMode, PlaygroundView, block_flow::ImageSlot};

/// App-wide concurrency gate for native document image decoding.
#[derive(Default)]
pub(crate) struct NativeImageDecodeGate(Arc<Mutex<DecodeAdmissionState>>);

impl Global for NativeImageDecodeGate {}

pub(crate) fn decode_concurrency_limit(form_factor: FormFactor) -> usize {
    match form_factor {
        FormFactor::Desktop => 2,
        FormFactor::Phone | FormFactor::Tablet => 1,
    }
}

#[cfg(test)]
pub(crate) struct TestDecodeHooks {
    pub(crate) started: std::sync::atomic::AtomicUsize,
    pub(crate) active: std::sync::atomic::AtomicUsize,
    pub(crate) peak_active: std::sync::atomic::AtomicUsize,
    pub(crate) gates: Mutex<VecDeque<oneshot::Receiver<()>>>,
}

#[cfg(test)]
impl Default for TestDecodeHooks {
    fn default() -> Self {
        Self {
            started: std::sync::atomic::AtomicUsize::new(0),
            active: std::sync::atomic::AtomicUsize::new(0),
            peak_active: std::sync::atomic::AtomicUsize::new(0),
            gates: Mutex::new(VecDeque::new()),
        }
    }
}

#[cfg(test)]
impl TestDecodeHooks {
    pub(crate) fn push_gate(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.gates.lock().unwrap().push_back(rx);
        tx
    }
}

pub(crate) struct CompletedDecode {
    pub(crate) scope: u64,
    pub(crate) source_id: String,
    pub(crate) token: u64,
    pub(crate) result: Option<Arc<RenderImage>>,
}

#[derive(Default)]
pub(crate) struct CompletedDecodeQueue {
    items: Vec<CompletedDecode>,
}

impl CompletedDecodeQueue {
    pub(crate) fn take_all(&mut self) -> Vec<CompletedDecode> {
        std::mem::take(&mut self.items)
    }
}

struct DecodeTicket {
    scope: u64,
    source_id: String,
    token: u64,
    bytes: Arc<Vec<u8>>,
    cancelled: Arc<AtomicBool>,
    limit: usize,
    executor: BackgroundExecutor,
    wakeup_tx: async_channel::Sender<()>,
    completed: Arc<Mutex<CompletedDecodeQueue>>,
    #[cfg(test)]
    hooks: Option<Arc<TestDecodeHooks>>,
}

#[derive(Default)]
struct DecodeAdmissionState {
    in_flight: usize,
    pending: VecDeque<DecodeTicket>,
}

struct PermitGuard {
    gate: Arc<Mutex<DecodeAdmissionState>>,
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        release_and_pump(&self.gate);
    }
}

fn enqueue_ticket(gate: &Arc<Mutex<DecodeAdmissionState>>, ticket: DecodeTicket) {
    let launch_now = {
        let mut state = gate.lock().unwrap_or_else(|e| e.into_inner());
        if state.in_flight < ticket.limit {
            state.in_flight += 1;
            Some(ticket)
        } else {
            state.pending.push_back(ticket);
            None
        }
    };
    if let Some(ticket) = launch_now {
        dispatch_ticket(Arc::clone(gate), ticket);
    }
}

fn purge_cancelled_tickets(gate: &Arc<Mutex<DecodeAdmissionState>>) {
    let mut state = gate.lock().unwrap_or_else(|e| e.into_inner());
    state
        .pending
        .retain(|ticket| !ticket.cancelled.load(Ordering::Acquire));
}

fn release_and_pump(gate: &Arc<Mutex<DecodeAdmissionState>>) {
    let mut to_launch = Vec::new();
    {
        let mut state = gate.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        while let Some(front) = state.pending.front() {
            if front.cancelled.load(Ordering::Acquire) {
                state.pending.pop_front();
                continue;
            }
            if state.in_flight < front.limit {
                if let Some(ticket) = state.pending.pop_front() {
                    state.in_flight += 1;
                    to_launch.push(ticket);
                }
            } else {
                break;
            }
        }
    }
    for ticket in to_launch {
        dispatch_ticket(Arc::clone(gate), ticket);
    }
}

fn dispatch_ticket(gate: Arc<Mutex<DecodeAdmissionState>>, ticket: DecodeTicket) {
    let guard = PermitGuard { gate };
    let executor = ticket.executor.clone();
    executor
        .spawn(async move {
            let _guard = guard;
            if ticket.cancelled.load(Ordering::Acquire) {
                return;
            }
            #[cfg(test)]
            let active_hook = if let Some(hooks) = ticket.hooks.as_ref() {
                hooks.started.fetch_add(1, Ordering::AcqRel);
                let cur = hooks.active.fetch_add(1, Ordering::AcqRel) + 1;
                hooks.peak_active.fetch_max(cur, Ordering::AcqRel);
                let gate_rx = hooks.gates.lock().unwrap().pop_front();
                if let Some(rx) = gate_rx {
                    let _ = rx.await;
                }
                Some(Arc::clone(hooks))
            } else {
                None
            };

            let result = if ticket.cancelled.load(Ordering::Acquire) {
                None
            } else {
                crate::block_flow::decode_image(&ticket.bytes)
            };

            #[cfg(test)]
            if let Some(hooks) = active_hook {
                hooks.active.fetch_sub(1, Ordering::AcqRel);
            }

            if ticket.cancelled.load(Ordering::Acquire) {
                drop(result);
                return;
            }

            {
                let mut queue = ticket.completed.lock().unwrap_or_else(|e| e.into_inner());
                queue.items.push(CompletedDecode {
                    scope: ticket.scope,
                    source_id: ticket.source_id,
                    token: ticket.token,
                    result,
                });
            }
            let _ = ticket.wakeup_tx.try_send(());
        })
        .detach();
}

pub(crate) struct PreflightWaiter {
    scope: u64,
    pending: BTreeMap<String, u64>,
    tx: Option<oneshot::Sender<()>>,
}

impl PreflightWaiter {
    pub(crate) fn new(scope: u64, pending: BTreeMap<String, u64>) -> (Self, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                scope,
                pending,
                tx: Some(tx),
            },
            rx,
        )
    }

    pub(crate) fn notify_terminal(&mut self, scope: u64, source_id: &str, token: u64) -> bool {
        if self.scope != scope {
            self.wake();
            return true;
        }
        if self.pending.get(source_id) == Some(&token) {
            self.pending.remove(source_id);
        }
        if self.pending.is_empty() {
            self.wake();
            return true;
        }
        false
    }

    pub(crate) fn notify_cancelled(&mut self, source_id: &str) -> bool {
        if self.pending.remove(source_id).is_some() {
            self.wake();
            return true;
        }
        false
    }

    pub(crate) fn wake(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Runtime handles used by [`super::ImageStore`] to dispatch native background
/// decodes immediately on enqueue without waiting for `render`.
pub(crate) struct NativeDecodeRuntime {
    executor: BackgroundExecutor,
    gate: Arc<Mutex<DecodeAdmissionState>>,
    completed: Arc<Mutex<CompletedDecodeQueue>>,
    wakeup_tx: async_channel::Sender<()>,
    _drain_task: Task<()>,
    form_factor: FormFactor,
    #[cfg(test)]
    test_hooks: Option<Arc<TestDecodeHooks>>,
}

impl NativeDecodeRuntime {
    pub(crate) fn new(form_factor: FormFactor, cx: &mut Context<PlaygroundView>) -> Self {
        let gate = Arc::clone(&cx.default_global::<NativeImageDecodeGate>().0);
        let (wakeup_tx, wakeup_rx) = async_channel::bounded::<()>(1);
        let drain_task = cx.spawn(async move |view, cx| {
            while wakeup_rx.recv().await.is_ok() {
                if view
                    .update(cx, |view, cx| view.drain_completed_image_decodes(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            executor: cx.background_executor().clone(),
            gate,
            completed: Arc::new(Mutex::new(CompletedDecodeQueue::default())),
            wakeup_tx,
            _drain_task: drain_task,
            form_factor,
            #[cfg(test)]
            test_hooks: None,
        }
    }

    pub(crate) fn set_form_factor(&mut self, form_factor: FormFactor) {
        self.form_factor = form_factor;
    }

    pub(crate) fn enqueue(
        &self,
        scope: u64,
        source_id: String,
        token: u64,
        bytes: Arc<Vec<u8>>,
        cancelled: Arc<AtomicBool>,
    ) {
        enqueue_ticket(
            &self.gate,
            DecodeTicket {
                scope,
                source_id,
                token,
                bytes,
                cancelled,
                limit: decode_concurrency_limit(self.form_factor),
                executor: self.executor.clone(),
                wakeup_tx: self.wakeup_tx.clone(),
                completed: Arc::clone(&self.completed),
                #[cfg(test)]
                hooks: self.test_hooks.clone(),
            },
        );
    }

    pub(crate) fn purge_cancelled(&self) {
        purge_cancelled_tickets(&self.gate);
    }

    pub(crate) fn take_completed(&self) -> Vec<CompletedDecode> {
        self.completed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_all()
    }

    #[cfg(test)]
    pub(crate) fn set_test_hooks(&mut self, hooks: Option<Arc<TestDecodeHooks>>) {
        self.test_hooks = hooks;
    }
}

/// Snapshot of document identity and target local image byte versions taken when an export or
/// `Copy as image` action starts, rechecked in the same UI turn after async image preflight.
#[derive(Clone)]
pub struct CapturePreflightStamp {
    pub(crate) doc_epoch: u64,
    pub(crate) page_generation: u64,
    pub(crate) doc_rev: u64,
    pub(crate) mode: PlaygroundMode,
    pub(crate) keep_ids: Option<BTreeSet<String>>,
    pub(crate) target_versions: Vec<(String, Arc<Vec<u8>>)>,
}

impl PlaygroundView {
    /// Drain all completed native background decodes in one UI turn, capturing the reading
    /// anchor and notifying the view at most once per batch.
    pub(crate) fn drain_completed_image_decodes(&mut self, cx: &mut Context<Self>) {
        let completed = self.images.take_completed_native_decodes();
        let mut any_changed = false;
        let mut anchor_captured = false;
        for item in completed {
            if !self
                .images
                .matches_active_decode(item.scope, &item.source_id, item.token)
            {
                drop(item.result);
                continue;
            }
            if !anchor_captured {
                self.capture_reading_anchor();
                anchor_captured = true;
            }
            if self
                .images
                .finish_decode(item.scope, item.source_id, item.token, item.result)
            {
                any_changed = true;
            }
        }
        if any_changed {
            cx.notify();
        }
    }

    /// Collect every non-empty `affine:image` `source_id` that already has local bytes in the
    /// current snapshot, optionally restricted to blocks in `keep_ids` and their subtrees.
    pub(crate) fn collect_local_image_sources(
        &self,
        keep_ids: Option<&BTreeSet<String>>,
    ) -> BTreeSet<String> {
        let mut sources = BTreeSet::new();
        let Some(snapshot) = self.snapshot.as_ref() else {
            return sources;
        };
        let mut collect_subtree = |node: &blocksuite_playground_doc::read::BlockNode| {
            for descendant in node.walk() {
                if let BlockContent::Image { source_id, .. } = &descendant.content
                    && self.has_blob_bytes(source_id)
                {
                    sources.insert(source_id.clone());
                }
            }
        };
        match keep_ids {
            None => {
                if let Some(root) = snapshot.root.as_ref() {
                    collect_subtree(root);
                }
            }
            Some(ids) => {
                if let Some(root) = snapshot.root.as_ref() {
                    for node in root.walk() {
                        if ids.contains(&node.id) {
                            collect_subtree(node);
                        }
                    }
                }
            }
        }
        sources
    }

    /// True when any targeted local image still waits for its pixel decode.
    pub(crate) fn has_unready_local_images(&self, keep_ids: Option<&BTreeSet<String>>) -> bool {
        self.collect_local_image_sources(keep_ids)
            .into_iter()
            .any(|source_id| {
                self.images.has_pending_local_decode(&source_id)
                    || self.images.needs_decode(&source_id)
                    || matches!(self.images.get(&source_id), Some(ImageSlot::Loading(_)))
            })
    }

    /// Snapshot the current document and target local image byte versions, start any unstarted
    /// local decodes in the target set, and return a oneshot receiver if any target local image
    /// is still decoding.
    pub(crate) fn prepare_local_images_for_capture(
        &mut self,
        keep_ids: Option<&BTreeSet<String>>,
    ) -> (CapturePreflightStamp, Option<oneshot::Receiver<()>>) {
        let targets = self.collect_local_image_sources(keep_ids);
        let mut target_versions = Vec::with_capacity(targets.len());
        let mut pending = BTreeMap::new();
        for source_id in targets {
            let Some(bytes) = self.state.blobs.get(&source_id).cloned() else {
                continue;
            };
            if self.images.needs_decode(&source_id) {
                self.images.decode_into_slot(source_id.clone(), &bytes);
            }
            if let Some(token) = self.images.active_decode_token(&source_id) {
                pending.insert(source_id.clone(), token);
            }
            target_versions.push((source_id, bytes));
        }
        let stamp = CapturePreflightStamp {
            doc_epoch: self.doc_epoch,
            page_generation: self.page_generation(),
            doc_rev: self.doc_rev,
            mode: self.mode,
            keep_ids: keep_ids.cloned(),
            target_versions,
        };
        let waiter = (!pending.is_empty()).then(|| self.images.register_preflight_waiter(pending));
        (stamp, waiter)
    }

    /// Advance and return the monotonic request sequence for desktop visual export preflight.
    pub fn next_visual_capture_request_seq(&mut self) -> u64 {
        self.images.next_visual_capture_request_seq()
    }

    /// Latest desktop visual export preflight request sequence.
    pub fn visual_capture_request_seq(&self) -> u64 {
        self.images.visual_capture_request_seq()
    }

    /// Prepare all local images in the current document for full-document export capture.
    pub fn prepare_full_document_capture_images(
        &mut self,
    ) -> (CapturePreflightStamp, Option<oneshot::Receiver<()>>) {
        self.prepare_local_images_for_capture(None)
    }

    /// Recheck in the same UI turn after async preflight that the document, mode, and target
    /// local image byte versions are unchanged and every target image has reached a terminal slot.
    pub fn matches_capture_stamp(&self, stamp: &CapturePreflightStamp) -> bool {
        if self.doc_epoch != stamp.doc_epoch
            || self.page_generation() != stamp.page_generation
            || self.doc_rev != stamp.doc_rev
            || self.mode != stamp.mode
        {
            return false;
        }
        if self
            .collect_local_image_sources(stamp.keep_ids.as_ref())
            .len()
            != stamp.target_versions.len()
        {
            return false;
        }
        stamp.target_versions.iter().all(|(source_id, expected)| {
            let same_bytes = self.state.blobs.get(source_id).is_some_and(|current| {
                Arc::ptr_eq(current, expected)
                    || (current.len() == expected.len()
                        && current.as_slice() == expected.as_slice())
            });
            same_bytes
                && !self.images.has_pending_local_decode(source_id)
                && !self.images.needs_decode(source_id)
                && !matches!(self.images.get(source_id), Some(ImageSlot::Loading(_)))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        io::Cursor,
        rc::Rc,
        sync::{Arc, atomic::Ordering},
    };

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use image::{ImageFormat, Rgba, RgbaImage};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
        WindowOptions, point, px, size,
    };

    use super::*;
    use crate::{
        CaptureError, DocState, PlaygroundMode, PlaygroundOptions, PlaygroundView,
        theme::register_bundled_fonts,
    };

    fn test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, Rgba(rgba));
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("encode png");
        out
    }

    fn open_view(
        form_factor: FormFactor,
        mode: PlaygroundMode,
    ) -> (
        Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> = Rc::new(RefCell::new(None));
        let out = cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("register bundled fonts");
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(800.0), px(600.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut options = PlaygroundOptions::default();
                            options.form_factor = form_factor;
                            options.mode = mode;
                            PlaygroundView::with_options(options, cx)
                        })
                    },
                )
                .expect("open window");
            *out.borrow_mut() = Some(window);
        });
        let window = cell.borrow_mut().take().expect("window");
        let hw = platform.windows().into_iter().next().expect("headless win");
        (platform, app, window, hw)
    }

    fn doc_with_images(room: &str, sources: &[(&str, &str, Vec<u8>)]) -> DocState {
        let mut doc = DocState::new(room, 1).expect("doc");
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Images", 1)
            .expect("page");
        let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Images".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        for (block_id, source_id, bytes) in sources {
            page.add_block(
                *block_id,
                BlockSpec::Image {
                    source_id: (*source_id).into(),
                    caption: String::new(),
                    width: 0.0,
                    height: 0.0,
                    xywh: None,
                },
                Some("note"),
                None,
                1,
            )
            .unwrap();
            if !bytes.is_empty() {
                doc.blobs
                    .insert((*source_id).into(), Arc::new(bytes.clone()));
            }
        }
        doc
    }

    #[test]
    fn native_decode_dispatches_without_render_enforces_concurrency_and_recovers_on_cancel() {
        for (form_factor, expected_limit) in [(FormFactor::Phone, 1), (FormFactor::Desktop, 2)] {
            let (platform, app, window, _hw) = open_view(form_factor, PlaygroundMode::Page);
            platform.run_until_parked();
            let hooks = Arc::new(TestDecodeHooks::default());
            let g1 = hooks.push_gate();
            let g2 = hooks.push_gate();
            let g3 = hooks.push_gate();

            let b1 = Arc::new(test_png(32, 24, [10, 20, 30, 255]));
            let b2 = Arc::new(test_png(40, 20, [40, 50, 60, 255]));
            let b3 = Arc::new(test_png(24, 36, [70, 80, 90, 255]));

            app.update(|cx| {
                window
                    .update(cx, |view, _, _| {
                        view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                        view.images.decode_into_slot("img-1".into(), &b1);
                        view.images.decode_into_slot("img-2".into(), &b2);
                        view.images.decode_into_slot("img-3".into(), &b3);
                        assert!(matches!(
                            view.images.get("img-1"),
                            Some(ImageSlot::Loading(Some((32, 24))))
                        ));
                        // Duplicate enqueue while in-flight is idempotent.
                        assert!(!view.images.decode_into_slot("img-1".into(), &b1));
                    })
                    .unwrap();
            });

            // Never called request_frame() / render(): background decode still starts immediately.
            platform.run_until_parked();
            assert_eq!(hooks.peak_active.load(Ordering::Acquire), expected_limit);
            assert_eq!(hooks.started.load(Ordering::Acquire), expected_limit);

            // Cancel img-2 while img-1 is active: permits must still advance img-3 without failing.
            app.update(|cx| {
                window
                    .update(cx, |view, _, _| {
                        view.images.remove("img-2");
                    })
                    .unwrap();
            });
            let _ = g1.send(());
            let _ = g2.send(());
            let _ = g3.send(());
            platform.run_until_parked();

            app.update(|cx| {
                window
                    .update(cx, |view, _, _| {
                        assert!(matches!(
                            view.images.get("img-1"),
                            Some(ImageSlot::Ready(_))
                        ));
                        assert!(view.images.get("img-2").is_none());
                        assert!(matches!(
                            view.images.get("img-3"),
                            Some(ImageSlot::Ready(_))
                        ));
                        // Duplicate enqueue of identical settled bytes is idempotent.
                        let started_before = hooks.started.load(Ordering::Acquire);
                        assert!(!view.images.decode_into_slot("img-1".into(), &b1));
                        let b1_copy = Arc::new((*b1).clone());
                        assert!(!view.images.decode_into_slot("img-1".into(), &b1_copy));
                        assert_eq!(hooks.started.load(Ordering::Acquire), started_before);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn native_decode_batches_notifications_guards_aba_switch_and_preserves_ready_on_reload() {
        let (platform, app, window, _hw) = open_view(FormFactor::Desktop, PlaygroundMode::Page);
        platform.run_until_parked();

        let notifications = Rc::new(Cell::new(0usize));
        let notify_counter = notifications.clone();
        app.update(|cx| {
            let entity = window.entity(cx).unwrap();
            cx.observe(&entity, move |_, _| {
                notify_counter.set(notify_counter.get() + 1);
            })
            .detach();
        });

        let hooks = Arc::new(TestDecodeHooks::default());
        let g1 = hooks.push_gate();
        let g2 = hooks.push_gate();
        let b1 = Arc::new(test_png(20, 20, [200, 10, 10, 255]));
        let b2 = Arc::new(test_png(30, 15, [10, 200, 10, 255]));

        // Two concurrent decodes completing before UI drain coalesce into a single cx.notify().
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                    view.images.decode_into_slot("batch-1".into(), &b1);
                    view.images.decode_into_slot("batch-2".into(), &b2);
                })
                .unwrap();
        });
        platform.run_until_parked();
        notifications.set(0);
        let _ = g1.send(());
        let _ = g2.send(());
        platform.run_until_parked();
        assert_eq!(
            notifications.get(),
            1,
            "batched completion drain must emit a single cx.notify()"
        );

        // Reload keeps the old Ready image visible while decoding, then swaps and retires it.
        let reload_gate = hooks.push_gate();
        let old_id = app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    let old_id = match view.images.get("batch-1") {
                        Some(ImageSlot::Ready(img)) => img.id,
                        _ => panic!("expected ready batch-1"),
                    };
                    view.images.reload_from_bytes("batch-1".into(), &b1);
                    assert!(
                        matches!(view.images.get("batch-1"), Some(ImageSlot::Ready(img)) if img.id == old_id),
                        "reload must keep previous Ready image until replacement finishes"
                    );
                    old_id
                })
                .unwrap()
        });
        platform.run_until_parked();
        let _ = reload_gate.send(());
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    let new_id = match view.images.get("batch-1") {
                        Some(ImageSlot::Ready(img)) => img.id,
                        _ => panic!("expected refreshed batch-1"),
                    };
                    assert_ne!(new_id, old_id);
                    assert!(view.images.pending_dropped_contains(old_id));
                })
                .unwrap();
        });

        // A -> B -> A document switch: stale completion from old A must be dropped with 0 notify.
        let stale_gate = hooks.push_gate();
        let fresh_gate = hooks.push_gate();
        let doc_a1 = doc_with_images(
            "doc-a",
            &[("img-a", "same-src", test_png(16, 16, [1, 2, 3, 255]))],
        );
        let doc_b = doc_with_images("doc-b", &[]);
        let doc_a2 = doc_with_images(
            "doc-a",
            &[("img-a", "same-src", test_png(32, 32, [9, 8, 7, 255]))],
        );

        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.set_document(doc_a1, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.set_document(doc_b, cx);
                    view.set_document(doc_a2, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        notifications.set(0);

        // Finish stale old A first: must not overwrite new A or trigger notify.
        let _ = stale_gate.send(());
        platform.run_until_parked();
        assert_eq!(notifications.get(), 0, "stale A completion must not notify");
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    assert!(matches!(
                        view.images.get("same-src"),
                        Some(ImageSlot::Loading(Some((32, 32))))
                    ));
                })
                .unwrap();
        });

        // Finish new A: updates slot to 32x32 Ready image.
        let _ = fresh_gate.send(());
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, _, _| match view.images.get("same-src") {
                    Some(ImageSlot::Ready(img)) => {
                        let sz = img.size(0);
                        assert_eq!((sz.width.0, sz.height.0), (32, 32));
                    }
                    _ => panic!("expected fresh 32x32 Ready image"),
                })
                .unwrap();
        });
    }

    #[test]
    fn full_doc_capture_fails_closed_while_loading_and_succeeds_after_preflight() {
        let (platform, app, window, _hw) = open_view(FormFactor::Desktop, PlaygroundMode::Page);
        platform.run_until_parked();
        let hooks = Arc::new(TestDecodeHooks::default());
        let gate = hooks.push_gate();
        let doc = doc_with_images(
            "capture-doc",
            &[
                (
                    "img-local",
                    "local-src",
                    test_png(48, 32, [220, 40, 40, 255]),
                ),
                ("img-remote", "remote-missing", Vec::new()),
            ],
        );

        let entity = app.update(|cx| window.entity(cx).unwrap());
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                    view.set_document(doc, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();

        // Direct synchronous capture must fail closed while local bytes are still Loading.
        let err = app
            .update(|cx| {
                cx.update_window(window.into(), |_, win, cx| {
                    PlaygroundView::capture_full_document_rgba(&entity, win, cx)
                })
                .unwrap()
            })
            .expect_err("sync capture must refuse unready local image");
        assert!(matches!(err, CaptureError::ImagesStillLoading));

        // Preflight waits only for the local image (ignoring missing remote blob).
        let (stamp, waiter) = app
            .update(|cx| entity.update(cx, |view, _| view.prepare_full_document_capture_images()));
        let mut waiter = waiter.expect("expected preflight waiter for loading local image");
        assert!(waiter.try_recv().is_err());

        let _ = gate.send(());
        platform.run_until_parked();
        assert!(
            waiter.try_recv().is_ok(),
            "preflight must wake once local image settles"
        );

        app.update(|cx| {
            assert!(entity.read(cx).matches_capture_stamp(&stamp));
            let capture = cx
                .update_window(window.into(), |_, win, cx| {
                    PlaygroundView::capture_full_document_rgba(&entity, win, cx)
                })
                .unwrap()
                .expect("capture after preflight must succeed");
            assert!(capture.rgba().width() > 0 && capture.rgba().height() > 0);
        });
    }

    #[test]
    fn edgeless_copy_as_image_waits_for_target_and_cancels_when_selection_changes() {
        let (platform, app, window, hw) = open_view(FormFactor::Desktop, PlaygroundMode::Edgeless);
        platform.run_until_parked();
        let hooks = Arc::new(TestDecodeHooks::default());
        let gate_target = hooks.push_gate();
        let _gate_unrelated = hooks.push_gate();

        let mut doc = DocState::new("ed-copy", 2).expect("doc");
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Canvas", 1)
            .expect("page");
        {
            let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Canvas".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)
                .unwrap();
            page.add_block(
                "img-1",
                BlockSpec::Image {
                    source_id: "src-1".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some("[40,40,120,80]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "img-2",
                BlockSpec::Image {
                    source_id: "src-2".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some("[220,40,120,80]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note-other",
                BlockSpec::Note {
                    xywh: Some("[40,180,200,80]".into()),
                },
                Some("root"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "p-other",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Other".into(),
                },
                Some("note-other"),
                None,
                1,
            )
            .unwrap();
        }
        doc.blobs.insert(
            "src-1".into(),
            Arc::new(test_png(64, 48, [30, 140, 240, 255])),
        );
        doc.blobs.insert(
            "src-2".into(),
            Arc::new(test_png(64, 48, [240, 140, 30, 255])),
        );

        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                    view.set_document(doc, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        hw.request_frame();

        // Start copy_as_image on img-1 while src-1 is still decoding, then switch selection to note-other.
        app.update(|cx| {
            window
                .update(cx, |view, win, cx| {
                    view.edgeless_set_selection(["img-1".into()], cx);
                    view.edgeless_copy_as_image(win, cx);
                    view.edgeless_set_selection(["note-other".into()], cx);
                })
                .unwrap();
        });
        let _ = gate_target.send(());
        platform.run_until_parked();
        assert!(
            app.update(|cx| cx.read_from_clipboard()).is_none(),
            "changing selection during copy_as_image preflight must cancel without writing clipboard"
        );

        // Now trigger copy_as_image on img-1 again (src-1 is Ready, while src-2 is still gated!):
        // must succeed without waiting on unrelated src-2.
        app.update(|cx| {
            window
                .update(cx, |view, win, cx| {
                    view.edgeless_set_selection(["img-1".into()], cx);
                    view.edgeless_copy_as_image(win, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        assert!(
            app.update(|cx| cx.read_from_clipboard()).is_some(),
            "copy_as_image on ready img-1 must succeed without waiting for unrelated loading src-2"
        );
    }

    #[test]
    fn dropping_view_cancels_queued_decodes_wakes_waiter_and_unblocks_peer_window() {
        let platform = HeadlessPlatform::new(400, 600, 1.0);
        let views_cell: Rc<RefCell<Vec<ui::Entity<PlaygroundView>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let views_out = views_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("register bundled fonts");
            for _ in 0..2 {
                let entity = cx.new(|cx| {
                    let mut options = PlaygroundOptions::default();
                    options.form_factor = FormFactor::Phone;
                    options.mode = PlaygroundMode::Page;
                    PlaygroundView::with_options(options, cx)
                });
                views_out.borrow_mut().push(entity);
            }
        });
        platform.run_until_parked();
        let mut views = views_cell.borrow_mut();
        let view1 = views.remove(0);
        let view2 = views.remove(0);
        drop(views);
        let weak_view1 = view1.downgrade();

        let hooks1 = Arc::new(TestDecodeHooks::default());
        let gate1 = hooks1.push_gate();
        let doc1 = doc_with_images(
            "drop-w1",
            &[
                ("w1-i1", "w1-s1", test_png(24, 24, [10, 20, 30, 255])),
                ("w1-i2", "w1-s2", test_png(24, 24, [40, 50, 60, 255])),
                ("w1-i3", "w1-s3", test_png(24, 24, [70, 80, 90, 255])),
            ],
        );
        let doc2 = doc_with_images(
            "drop-w2",
            &[("w2-i1", "w2-s1", test_png(32, 16, [90, 120, 150, 255]))],
        );

        let mut waiter = app.update(|cx| {
            view1
                .update(cx, |view, cx| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks1)));
                    view.set_document(doc1, cx);
                    view.prepare_full_document_capture_images().1
                })
                .expect("expected preflight waiter on view 1")
        });
        app.update(|cx| {
            view2.update(cx, |view, cx| {
                view.set_document(doc2, cx);
            });
        });
        platform.run_until_parked();
        assert_eq!(hooks1.started.load(Ordering::Acquire), 1);
        assert!(waiter.try_recv().is_err());

        // Drop view 1 so its ImageStore drops while w1-s2/w1-s3 are still queued.
        drop(view1);
        app.update(|cx| view2.update(cx, |_, _| {}));
        platform.run_until_parked();
        assert!(
            weak_view1.upgrade().is_none(),
            "view 1 entity must be dropped"
        );
        assert!(
            waiter.try_recv().is_ok(),
            "dropping ImageStore must wake pending preflight waiters"
        );

        // Release the in-flight ticket from view 1: queued w1-s2/w1-s3 must never start, and
        // view 2 must acquire the shared Phone permit and decode to Ready.
        let _ = gate1.send(());
        platform.run_until_parked();
        assert_eq!(
            hooks1.started.load(Ordering::Acquire),
            1,
            "dropped view's queued tickets must not start"
        );
        app.update(|cx| {
            assert!(matches!(
                view2.read(cx).images.get("w2-s1"),
                Some(ImageSlot::Ready(_))
            ));
        });
    }

    #[test]
    fn edgeless_copy_as_image_cancels_when_pane_hidden_during_preflight() {
        let (platform, app, window, hw) = open_view(FormFactor::Desktop, PlaygroundMode::Edgeless);
        platform.run_until_parked();
        let hooks = Arc::new(TestDecodeHooks::default());
        let gate = hooks.push_gate();

        let mut doc = DocState::new("ed-hide", 3).expect("doc");
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Canvas", 1)
            .expect("page");
        {
            let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Canvas".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)
                .unwrap();
            page.add_block(
                "img-1",
                BlockSpec::Image {
                    source_id: "src-hide".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some("[40,40,120,80]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
        }
        doc.blobs.insert(
            "src-hide".into(),
            Arc::new(test_png(64, 48, [30, 140, 240, 255])),
        );

        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                    view.set_document(doc, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        hw.request_frame();

        app.update(|cx| {
            window
                .update(cx, |view, win, cx| {
                    view.edgeless_set_selection(["img-1".into()], cx);
                    view.edgeless_copy_as_image(win, cx);
                    // Simulate desktop host hiding this pane while preflight waits.
                    view.invalidate_download_feedback();
                })
                .unwrap();
        });
        let _ = gate.send(());
        platform.run_until_parked();
        assert!(
            app.update(|cx| cx.read_from_clipboard()).is_none(),
            "hiding pane during copy_as_image preflight must cancel without writing clipboard"
        );
    }

    #[test]
    fn preflight_rejects_newly_arrived_loading_local_image_without_doc_rev_bump() {
        use std::task::Poll;

        let (platform, app, window, hw) = open_view(FormFactor::Desktop, PlaygroundMode::Edgeless);
        platform.run_until_parked();
        let hooks = Arc::new(TestDecodeHooks::default());
        let gate_a = hooks.push_gate();
        let _gate_b = hooks.push_gate();

        let mut doc = DocState::new("ed-late-blob", 4).expect("doc");
        doc.workspace
            .create_page(crate::HOME_PAGE_ID, "Canvas", 1)
            .expect("page");
        {
            let page = doc.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Canvas".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)
                .unwrap();
            page.add_block(
                "img-a",
                BlockSpec::Image {
                    source_id: "src-a".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some("[40,40,120,80]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "img-b",
                BlockSpec::Image {
                    source_id: "src-b".into(),
                    caption: String::new(),
                    width: 120.0,
                    height: 80.0,
                    xywh: Some("[200,40,120,80]".into()),
                },
                Some("surf"),
                None,
                1,
            )
            .unwrap();
        }
        doc.blobs.insert(
            "src-a".into(),
            Arc::new(test_png(64, 48, [10, 120, 220, 255])),
        );

        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.images.set_test_decode_hooks(Some(Arc::clone(&hooks)));
                    view.set_document(doc, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        hw.request_frame();

        let (doc_rev_before, stamp) = app.update(|cx| {
            window
                .update(cx, |view, win, cx| {
                    view.edgeless_set_selection(["img-a".into(), "img-b".into()], cx);
                    let keep = BTreeSet::from(["img-a".to_string(), "img-b".to_string()]);
                    let (stamp, _) = view.prepare_local_images_for_capture(Some(&keep));
                    view.edgeless_copy_as_image(win, cx);
                    (view.doc_rev, stamp)
                })
                .unwrap()
        });

        // While img-a is still gated, img-b bytes arrive without bumping doc_rev and enter Loading.
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.set_embedded_image_blobs(
                        [(
                            "src-b".to_string(),
                            Poll::Ready(Some(test_png(64, 48, [220, 100, 20, 255]))),
                        )],
                        cx,
                    );
                    assert_eq!(view.doc_rev, doc_rev_before);
                })
                .unwrap();
        });
        platform.run_until_parked();

        // Release img-a while img-b is still gated in Loading: stamp must reject and clipboard stays empty.
        let _ = gate_a.send(());
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |view, _, _| {
                    assert!(
                        !view.matches_capture_stamp(&stamp),
                        "stamp must fail when another targeted blob arrives and enters Loading"
                    );
                })
                .unwrap();
            assert!(
                cx.read_from_clipboard().is_none(),
                "copy_as_image must not capture a Loading placeholder for newly arrived img-b"
            );
        });
    }
}
