use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Mutex,
    task::Waker,
};

use affine_store::{AccountScope, blob::compute_blob_key};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

use super::{
    BlobPrefetchPolicy, BlobSyncAccess, BlobSyncQueue, DESKTOP_PREFETCH_DISK_BUDGET_BYTES,
    LocalBlobReader, MOBILE_PREFETCH_DISK_BUDGET_BYTES, MOBILE_WEB_RECENT_DOC_LIMIT,
    NetworkMetering, WEB_PREFETCH_DISK_BUDGET_BYTES, tests::cloud_session,
};
use crate::{
    EditorDocMode,
    remote::{
        AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, RemoteError, RemoteFuture,
    },
    test_ports::RecordingPeer,
};

#[derive(Clone, Default)]
struct ScriptedBlobPort {
    downloads: Rc<Cell<usize>>,
    responses: Rc<RefCell<BTreeMap<String, VecDeque<Result<Vec<u8>, RemoteError>>>>>,
    pending_keys: Rc<RefCell<Vec<String>>>,
    hang_keys: Rc<RefCell<Vec<String>>>,
}

impl ScriptedBlobPort {
    fn respond_ok(&self, key: &str, bytes: Vec<u8>) {
        self.responses
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .push_back(Ok(bytes));
    }

    fn respond_err(&self, key: &str, err: RemoteError) {
        self.responses
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .push_back(Err(err));
    }

    fn hang(&self, key: &str) {
        self.hang_keys.borrow_mut().push(key.to_owned());
    }
}

impl BlobPort for ScriptedBlobPort {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        _: &'a str,
        _: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let receipt = BlobReceipt {
            scope: scope.clone(),
            workspace_id: workspace_id.to_owned(),
            key: key.to_owned(),
            kind: BlobReceiptKind::Uploaded,
        };
        Box::pin(async move { Ok(receipt) })
    }

    fn download<'a>(
        &'a mut self,
        _: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        self.downloads.set(self.downloads.get() + 1);
        self.pending_keys.borrow_mut().push(key.to_owned());
        if self.hang_keys.borrow().iter().any(|k| k == key) {
            return Box::pin(std::future::pending());
        }
        let next = self
            .responses
            .borrow_mut()
            .get_mut(key)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Err(RemoteError::Protocol("missing scripted blob".into())));
        Box::pin(async move { next })
    }

    fn delete<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
}

#[derive(Clone, Default)]
struct CountingLocalReader {
    reads: Rc<Cell<usize>>,
}

impl LocalBlobReader for CountingLocalReader {
    fn read_blob<'a>(
        &'a mut self,
        _: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        self.reads.set(self.reads.get() + 1);
        Box::pin(async { None })
    }
}

fn make_image_blob(tag: u8, len: usize) -> (String, Vec<u8>) {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.resize(len.max(16), tag);
    let key = compute_blob_key(&bytes);
    (key, bytes)
}

fn page_with_image(doc_id: &str, key: &str) -> PageDocSession {
    let mut page = PageDocSession::new(doc_id, 11).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: doc_id.into(),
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
        2,
    )
    .unwrap();
    page.add_block(
        "img",
        BlockSpec::Image {
            source_id: key.into(),
            caption: String::new(),
            width: 100.0,
            height: 80.0,
            xywh: None,
        },
        Some("note"),
        None,
        3,
    )
    .unwrap();
    page
}

#[test]
fn prefetch_50mb_20_images_never_pollutes_fetched_blobs_or_reads_local_disk() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());

    let rev_before = session.fetched_blob_revision();
    let (doc, _) = session
        .create_document("Gallery", EditorDocMode::Page, None, 100)
        .unwrap();
    // Simulate a persisted, unopened cold document whose image refs came from cold pull / scan.
    session.open_docs.remove(doc.id.as_str());
    let port = ScriptedBlobPort::default();
    let local = CountingLocalReader::default();

    // 20 images * 2.5 MiB = 50 MiB total.
    let img_len = 2_621_440;
    let mut keys = Vec::new();
    for i in 0..20u8 {
        let (key, bytes) = make_image_blob(i.wrapping_add(1), img_len);
        port.respond_ok(&key, bytes);
        keys.push(key);
    }
    session.set_doc_image_blob_refs(doc.id.as_str(), keys.clone());

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();
    let mut total_prefetched = 0usize;
    let mut now_ms = 1_000;
    for _ in 0..25 {
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(local.clone())),
                Waker::noop(),
                now_ms,
            )
            .unwrap();
        now_ms += 10;
        let mut guard = session.lock().unwrap();
        if let Some(r) = report {
            total_prefetched += r.prefetched.len();
        }
        // Drain staging through two-phase persist (simulating SQLite/IDB durable write).
        let batch = guard.begin_blob_writes();
        if !batch.is_empty() {
            assert!(batch.fetched_blobs.is_empty());
            guard.confirm_blob_writes(&batch);
        }
        // Staging must never grow linearly across 50 MiB and FetchedBlobs must stay untouched.
        assert_eq!(guard.fetched_blobs().count(), 0);
        assert_eq!(guard.fetched_blob_bytes(), 0);
        assert_eq!(guard.fetched_blob_revision(), rev_before);
        assert_eq!(guard.prefetch_staging_bytes(), 0);
        if total_prefetched == 20 {
            break;
        }
    }

    let guard = session.lock().unwrap();
    assert_eq!(total_prefetched, 20);
    assert_eq!(guard.local_blob_catalog_bytes(), (20 * img_len) as u64);
    assert_eq!(
        local.reads.get(),
        0,
        "Tier-3 prefetch must set read_local=false"
    );
    assert_eq!(guard.fetched_blobs().count(), 0);
    assert_eq!(guard.fetched_blob_bytes(), 0);
    assert_eq!(guard.fetched_blob_revision(), rev_before);
}

#[test]
fn foreground_arrival_preempts_in_flight_tier3_in_same_tick() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());

    let (bg_doc, _) = session
        .create_document("Background", EditorDocMode::Page, None, 100)
        .unwrap();
    session.open_docs.remove(bg_doc.id.as_str());
    let (fg_doc, _) = session
        .create_document("Foreground", EditorDocMode::Page, None, 200)
        .unwrap();
    session.open_docs.remove(fg_doc.id.as_str());

    let (prefetch_key, _) = make_image_blob(1, 64);
    let (fg_key, fg_bytes) = make_image_blob(2, 64);
    session.set_doc_image_blob_refs(bg_doc.id.as_str(), vec![prefetch_key.clone()]);

    let port = ScriptedBlobPort::default();
    port.hang(&prefetch_key);
    port.respond_ok(&fg_key, fg_bytes.clone());

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();
    let _ = queue
        .poll_concurrent(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_000,
        )
        .unwrap();
    assert_eq!(queue.active_transfer_count(), 1);
    assert_eq!(
        port.pending_keys.borrow().as_slice(),
        [prefetch_key.as_str()]
    );

    // Foreground doc opens: Tier-3 must be preempted immediately and fg_key dispatched in same tick.
    session.lock().unwrap().register_loaded_doc(
        fg_doc.id.as_str(),
        page_with_image(fg_doc.id.as_str(), &fg_key),
    );
    let report = queue
        .poll_concurrent(
            &session,
            BlobSyncAccess::ReadWrite,
            Some(fg_doc.id.as_str()),
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_010,
        )
        .unwrap()
        .unwrap();
    assert_eq!(report.fetched, vec![fg_key.clone()]);
    assert_eq!(
        session
            .lock()
            .unwrap()
            .displayable_blob(&fg_key)
            .as_deref()
            .map(Vec::as_slice),
        Some(fg_bytes.as_slice())
    );
}

#[test]
fn mobile_home_fail_closed_unknown_unmetered_metered_transitions() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::mobile());
    session.seed_local_blob_catalog(std::iter::empty());

    let (doc, _) = session
        .create_document("HomeDoc", EditorDocMode::Page, None, 100)
        .unwrap();
    session.open_docs.remove(doc.id.as_str());
    let (key_hang, _) = make_image_blob(9, 64);
    session.set_doc_image_blob_refs(doc.id.as_str(), vec![key_hang.clone()]);

    let port = ScriptedBlobPort::default();
    port.hang(&key_hang);

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();

    // Default Unknown on Mobile => Fail-Closed (0 downloads on Home `visible == None`).
    let _ = queue
        .poll_visible(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_000,
        )
        .unwrap();
    assert_eq!(port.downloads.get(), 0);
    assert_eq!(queue.active_transfer_count(), 0);

    // Transition to Unmetered => Mobile Home (`visible == None`) dispatches Tier-3 prefetch.
    session
        .lock()
        .unwrap()
        .set_network_metering(NetworkMetering::Unmetered);
    let _ = queue
        .poll_visible(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_010,
        )
        .unwrap();
    assert_eq!(port.downloads.get(), 1);
    assert_eq!(queue.active_transfer_count(), 1);

    // Transition to Metered => active Tier-3 is cancelled in the same tick.
    session
        .lock()
        .unwrap()
        .set_network_metering(NetworkMetering::Metered);
    let _ = queue
        .poll_visible(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_020,
        )
        .unwrap();
    assert_eq!(queue.active_transfer_count(), 0);
}

#[test]
fn soft_disk_budget_stops_dispatch_for_desktop_512mib_and_web_mobile_128mib() {
    for (name, policy, cap) in [
        (
            "desktop-512mib",
            BlobPrefetchPolicy::desktop_native(),
            DESKTOP_PREFETCH_DISK_BUDGET_BYTES,
        ),
        (
            "web-128mib",
            BlobPrefetchPolicy::web_desktop(),
            WEB_PREFETCH_DISK_BUDGET_BYTES,
        ),
        (
            "mobile-128mib",
            BlobPrefetchPolicy::mobile(),
            MOBILE_PREFETCH_DISK_BUDGET_BYTES,
        ),
    ] {
        let peer = RecordingPeer::default();
        let mut session = cloud_session(&peer);
        session.set_blob_prefetch_policy(policy);
        session.set_network_metering(NetworkMetering::Unmetered);
        let (doc, _) = session
            .create_document("BudgetDoc", EditorDocMode::Page, None, 100)
            .unwrap();
        session.open_docs.remove(doc.id.as_str());
        let (key, _) = make_image_blob(7, 64);
        session.set_doc_image_blob_refs(doc.id.as_str(), vec![key]);

        session.seed_local_blob_catalog([("existing".to_owned(), cap - 1)]);
        assert!(
            !session.prefetch_candidates(1_000, 8).is_empty(),
            "{name} below cap"
        );
        session.record_local_blob_present("existing".to_owned(), cap);
        assert!(
            session.prefetch_candidates(1_000, 8).is_empty(),
            "{name} at cap"
        );
    }
}

#[test]
fn tier3_failures_never_mark_blob_fetch_failed_and_foreground_retries_cleanly() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());

    let (doc, _) = session
        .create_document("ErrDoc", EditorDocMode::Page, None, 100)
        .unwrap();
    session.open_docs.remove(doc.id.as_str());
    let (key, bytes) = make_image_blob(4, 64);
    session.set_doc_image_blob_refs(doc.id.as_str(), vec![key.clone()]);

    let port = ScriptedBlobPort::default();
    for _ in 0..5 {
        port.respond_err(&key, RemoteError::Protocol("404".into()));
    }
    port.respond_ok(&key, bytes.clone());

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();
    let mut now = 1_000;
    for _ in 0..5 {
        let _ = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || {
                    (
                        Box::new(port.clone()),
                        Box::new(CountingLocalReader::default()),
                    )
                },
                Waker::noop(),
                now,
            )
            .unwrap();
        now += 400_000;
    }
    assert!(
        session.lock().unwrap().failed_blobs().is_empty(),
        "Tier-3 failures must never pollute mark_blob_fetch_failed"
    );

    // Opening the doc retries foreground download cleanly without any stale failed mark.
    session
        .lock()
        .unwrap()
        .register_loaded_doc(doc.id.as_str(), page_with_image(doc.id.as_str(), &key));
    let report = queue
        .poll_concurrent(
            &session,
            BlobSyncAccess::ReadWrite,
            Some(doc.id.as_str()),
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            now,
        )
        .unwrap()
        .unwrap();
    assert_eq!(report.fetched, vec![key.clone()]);
    assert_eq!(
        session
            .lock()
            .unwrap()
            .displayable_blob(&key)
            .as_deref()
            .map(Vec::as_slice),
        Some(bytes.as_slice())
    );
}

#[test]
fn priority_ordering_puts_favorites_first_then_recent_20_and_skips_trashed() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::mobile());

    let mut ids = Vec::new();
    for i in 0..25 {
        let (doc, _) = session
            .create_document(&format!("Doc {i}"), EditorDocMode::Page, None, 1_000 + i)
            .unwrap();
        ids.push(doc.id.as_str().to_owned());
    }
    // Favorite the oldest doc (index 0) and trash the newest doc (index 24).
    session.set_doc_favorite(&ids[0], true, 2_000).unwrap();
    session.trash_document(&ids[24], 2_001).unwrap();

    let ordered = session.prioritized_prefetch_doc_ids();
    assert_eq!(ordered.first(), Some(&ids[0]));
    assert!(!ordered.contains(&ids[24]));
    assert_eq!(ordered.len(), 1 + MOBILE_WEB_RECENT_DOC_LIMIT);
    // Index 23 is the newest non-trashed non-favorite doc.
    assert_eq!(ordered.get(1), Some(&ids[23]));
}

#[test]
fn p0_root_or_table_remote_load_blocks_tier3_even_when_catalog_disabled() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::web_desktop());
    session.seed_local_blob_catalog(std::iter::empty());
    let (doc, _) = session
        .create_document("Cold", EditorDocMode::Page, None, 100)
        .unwrap();
    let doc_id = doc.id.as_str().to_owned();
    session.open_docs.remove(&doc_id);
    let (key, _) = make_image_blob(91, 64);
    session.set_doc_image_blob_refs(&doc_id, vec![key]);

    assert!(session.can_dispatch_prefetch_tier());
    let root_id = session.space_id().to_owned();
    let _ = session.doc_sync.begin_remote_load(&root_id);
    assert!(
        !session.can_dispatch_prefetch_tier(),
        "root LoadingRemote must block Tier-3 even when catalog is disabled (Web)"
    );
}

#[test]
fn exclusive_16mib_upload_preempts_in_flight_tier3_in_first_tick() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());
    let (doc, _) = session
        .create_document("Cold", EditorDocMode::Page, None, 100)
        .unwrap();
    let doc_id = doc.id.as_str().to_owned();
    session.open_docs.remove(&doc_id);
    let (bg_key, bg_bytes) = make_image_blob(92, 64);
    let port = ScriptedBlobPort::default();
    port.respond_ok(&bg_key, bg_bytes);
    port.hang(&bg_key);
    session.set_doc_image_blob_refs(&doc_id, vec![bg_key]);

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();
    queue
        .poll_concurrent(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_000,
        )
        .unwrap();
    assert_eq!(queue.active_transfer_count(), 1);

    let (up_key, up_bytes) = make_image_blob(93, 16 * 1024 * 1024);
    session
        .lock()
        .unwrap()
        .queue_blob_upload(&up_key, up_bytes, "image/png", 1_010)
        .unwrap();
    let report = queue
        .poll_concurrent(
            &session,
            BlobSyncAccess::ReadWrite,
            None,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            1_020,
        )
        .unwrap()
        .unwrap();
    assert_eq!(report.uploaded, vec![up_key]);
}

#[test]
fn malformed_local_doc_marked_checked_stops_cold_scan_loop_and_recovers_on_valid_commit() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());
    let (doc, _) = session
        .create_document("Corrupt", EditorDocMode::Page, None, 100)
        .unwrap();
    let doc_id = doc.id.as_str().to_owned();
    session.open_docs.remove(&doc_id);

    assert_eq!(session.unindexed_prefetch_doc_ids(16), vec![doc_id.clone()]);
    // Malformed local frame: mark checked without writing empty refs.
    session.mark_doc_local_missing_checked(&doc_id);
    assert!(session.unindexed_prefetch_doc_ids(16).is_empty());
    // Steady-state idle cache returns empty in O(1) without rescanning.
    assert!(session.unindexed_prefetch_doc_ids(16).is_empty());

    // Subsequent valid hot/cold commit overrides the checked mark and publishes real image refs.
    let (key, _) = make_image_blob(94, 64);
    session.set_doc_image_blob_refs(&doc_id, vec![key.clone()]);
    assert_eq!(session.doc_image_blob_refs(&doc_id), &[key]);
}

fn poll_once(
    queue: &mut BlobSyncQueue,
    session: &Mutex<crate::session::WorkspaceSession>,
    port: &ScriptedBlobPort,
    fg: Option<&str>,
    now_ms: i64,
) {
    let _ = queue
        .poll_concurrent(
            session,
            BlobSyncAccess::ReadWrite,
            fg,
            || {
                (
                    Box::new(port.clone()),
                    Box::new(CountingLocalReader::default()),
                )
            },
            Waker::noop(),
            now_ms,
        )
        .unwrap();
}

#[test]
fn web_prefetch_persist_outcomes_never_redownload_in_10ms_loop() {
    let mut counts = Vec::new();
    for mode in ["written", "quota", "skipped", "abort"] {
        let peer = RecordingPeer::default();
        let mut session = cloud_session(&peer);
        session.set_blob_prefetch_policy(BlobPrefetchPolicy::web_desktop());
        session.seed_local_blob_catalog(std::iter::empty());
        let (doc, _) = session
            .create_document("Recent", EditorDocMode::Page, None, 100)
            .unwrap();
        session.open_docs.remove(doc.id.as_str());
        let (key, data) = make_image_blob(95, 256);
        session.set_doc_image_blob_refs(doc.id.as_str(), vec![key.clone()]);
        let port = ScriptedBlobPort::default();
        for _ in 0..12 {
            port.respond_ok(&key, data.clone());
        }
        let session = Mutex::new(session);
        let mut queue = BlobSyncQueue::new();
        for t in 0..10 {
            poll_once(&mut queue, &session, &port, None, 1_000 + t * 10);
            let mut guard = session.lock().unwrap();
            assert!(
                guard
                    .begin_mandatory_blob_writes()
                    .prefetch_blobs
                    .is_empty()
            );
            let batch = guard.begin_prefetch_blob_persists();
            if batch.is_empty() {
                continue;
            }
            if mode == "written" {
                guard.confirm_prefetch_blob_persists(&batch);
            } else {
                guard.discard_prefetch_blob_persists(&batch);
                if mode == "skipped" {
                    guard.record_local_blob_deleted(&key);
                }
                if mode == "quota" {
                    guard.set_storage_quota_allows_prefetch(false);
                }
            }
            assert_eq!(guard.prefetch_staging_bytes(), 0);
        }
        counts.push(port.downloads.get());
    }
    assert_eq!(counts, vec![1, 1, 1, 1]);
}

#[test]
fn prefetch_staging_insert_preserves_byte_and_item_invariants_across_duplicates_and_in_flight() {
    let mut staging = super::PrefetchStaging::default();
    let payload_a = std::sync::Arc::new(vec![1u8; 4 * 1024 * 1024]);
    let payload_b = std::sync::Arc::new(vec![2u8; 6 * 1024 * 1024]);
    assert!(staging.insert("k1".into(), payload_a));
    assert_eq!((staging.total_bytes(), staging.item_count()), (4 << 20, 1));
    assert!(staging.insert("k1".into(), payload_b.clone()));
    assert_eq!((staging.total_bytes(), staging.item_count()), (6 << 20, 1));
    assert_eq!(staging.begin_persists().len(), 1);
    assert!(staging.insert("k1".into(), payload_b));
    assert_eq!((staging.total_bytes(), staging.item_count()), (6 << 20, 1));
}

#[test]
fn oversized_16mib_image_is_permanently_skipped_by_tier3_but_fetches_on_foreground_open() {
    let peer = RecordingPeer::default();
    let mut session = cloud_session(&peer);
    session.set_blob_prefetch_policy(BlobPrefetchPolicy::desktop_native());
    session.seed_local_blob_catalog(std::iter::empty());
    let (doc, _) = session
        .create_document("Huge", EditorDocMode::Page, None, 100)
        .unwrap();
    let doc_id = doc.id.as_str().to_owned();
    session.open_docs.remove(&doc_id);

    let (key, huge) = make_image_blob(96, super::PREFETCH_SINGLE_IMAGE_MAX_BYTES + 1);
    session.set_doc_image_blob_refs(&doc_id, vec![key.clone()]);
    let port = ScriptedBlobPort::default();
    port.respond_ok(&key, huge.clone());
    port.respond_ok(&key, huge);

    let session = Mutex::new(session);
    let mut queue = BlobSyncQueue::new();
    poll_once(&mut queue, &session, &port, None, 1_000);
    assert_eq!(port.downloads.get(), 1);
    assert_eq!(session.lock().unwrap().prefetch_staging_count(), 0);
    assert!(session.lock().unwrap().failed_blobs().is_empty());

    // Even far past max backoff (1 hour later), Tier-3 never re-downloads the > 16 MiB image.
    poll_once(&mut queue, &session, &port, None, 1_000 + 3_600_000);
    assert_eq!(port.downloads.get(), 1);

    // Opening the doc in the foreground still fetches and displays the > 16 MiB image normally.
    session
        .lock()
        .unwrap()
        .register_loaded_doc(&doc_id, page_with_image(&doc_id, &key));
    poll_once(&mut queue, &session, &port, Some(&doc_id), 3_601_100);
    assert_eq!(port.downloads.get(), 2);
    assert!(session.lock().unwrap().displayable_blob(&key).is_some());
}
