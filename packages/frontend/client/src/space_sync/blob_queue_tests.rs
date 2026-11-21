use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
};

use affine_store::{AccountScope, DocAddress, DocRoute, WorkspaceResource};

use super::{BlobPassReport, BlobSyncAccess, BlobSyncQueue, LocalBlobReader, tests::cloud_session};
use crate::{
    ClientError, EditorDocMode,
    blob_ingest::{BlobUploadState, PickedMediaInput, prepare_ingested_blob},
    remote::{AuthorizedBlobSource, BlobPort, BlobReceipt, RemoteError, RemoteFuture},
    session::{WorkspaceSession, WorkspaceSyncStatus},
    test_ports::{MemoryBlobs, RecordingPeer, block_on, scope},
};

const RETRY_BASE_MS: i64 = 500;

/// A blob port over shared in-memory blobs, so a test reads them after a pass. While `hold`
/// is set, each request waits.
#[derive(Clone, Default)]
struct Shared {
    blobs: Rc<RefCell<MemoryBlobs>>,
    downloads: Rc<Cell<usize>>,
    download_error: Rc<RefCell<Option<RemoteError>>>,
    hold: Rc<Cell<bool>>,
}

struct Held<T>(Rc<Cell<bool>>, Option<T>);

impl<T: Unpin> Future for Held<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<T> {
        if self.0.get() {
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(self.1.take().expect("polled once after ready"))
    }
}

impl BlobPort for Shared {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let hold = self.hold.clone();
        let blobs = self.blobs.clone();
        let (scope, workspace_id, key, mime) = (
            scope.clone(),
            workspace_id.to_owned(),
            key.to_owned(),
            mime.to_owned(),
        );
        Box::pin(async move {
            Held(hold, Some(())).await;
            block_on(
                blobs
                    .borrow_mut()
                    .upload(&scope, &workspace_id, &key, &mime, bytes),
            )
        })
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        self.downloads.set(self.downloads.get() + 1);
        let result = match self.download_error.borrow_mut().take() {
            Some(error) => Err(error),
            None => block_on(self.blobs.borrow_mut().download(source, key)),
        };
        Box::pin(async move { result })
    }

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let result = block_on(self.blobs.borrow_mut().delete(scope, workspace_id, key));
        Box::pin(async move { result })
    }
}

/// The local blob store of a replica in memory.
#[derive(Clone, Default)]
struct Store(Rc<RefCell<BTreeMap<String, Vec<u8>>>>);

impl LocalBlobReader for Store {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        let bytes = self.0.borrow().get(key).cloned();
        Box::pin(async move { bytes })
    }
}

fn pass(
    queue: &mut BlobSyncQueue,
    session: &Mutex<WorkspaceSession>,
    port: &Shared,
    store: &Store,
    now_ms: i64,
) -> BlobPassReport {
    poll(
        queue,
        session,
        port,
        store,
        BlobSyncAccess::ReadWrite,
        now_ms,
    )
}

fn poll(
    queue: &mut BlobSyncQueue,
    session: &Mutex<WorkspaceSession>,
    port: &Shared,
    store: &Store,
    access: BlobSyncAccess,
    now_ms: i64,
) -> BlobPassReport {
    let (port, store) = (port.clone(), store.clone());
    queue
        .poll(
            session,
            access,
            move || (Box::new(port), Box::new(store)),
            Waker::noop(),
            now_ms,
        )
        .unwrap()
        .unwrap_or_default()
}

fn add_blob(session: &Mutex<WorkspaceSession>, bytes: &[u8], corrupt: bool) -> String {
    let input = PickedMediaInput {
        filename: "a.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: bytes.to_vec(),
        dimensions: None,
        caption: String::new(),
    };
    let record = prepare_ingested_blob(&input, 0).unwrap();
    let key = record.key.clone();
    let stored = if corrupt {
        b"tampered".to_vec()
    } else {
        bytes.to_vec()
    };
    session
        .lock()
        .unwrap()
        .blobs
        .insert(key.clone(), (record, Arc::new(stored)));
    key
}

fn state(session: &Mutex<WorkspaceSession>, key: &str) -> Option<BlobUploadState> {
    session
        .lock()
        .unwrap()
        .blob_record(key)
        .map(|r| r.upload_state)
}

fn cloud(peer: &RecordingPeer) -> Mutex<WorkspaceSession> {
    Mutex::new(cloud_session(peer))
}

#[test]
fn uploads_retry_with_backoff_and_keep_the_workspace_syncing_until_done() {
    let peer = RecordingPeer::default();
    let session = cloud(&peer);
    let mut keys: Vec<String> = [b"one".as_slice(), b"two"]
        .into_iter()
        .map(|bytes| add_blob(&session, bytes, false))
        .collect();
    keys.sort();
    let corrupt = add_blob(&session, b"three", true);
    let (port, store) = (Shared::default(), Store::default());
    let mut queue = BlobSyncQueue::new();

    // The first upload fails and stops the pass. The hash check runs before any request.
    port.blobs
        .borrow_mut()
        .errors
        .push_back(RemoteError::TransientNetwork);
    let report = pass(&mut queue, &session, &port, &store, 0);
    assert_eq!(report.stopped, Some(RemoteError::TransientNetwork));
    assert_eq!(report.corrupt.as_slice(), std::slice::from_ref(&corrupt));
    assert!(report.uploaded.is_empty());
    assert_eq!(
        session.lock().unwrap().sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 3 }
    );

    // The failed blob and the corrupt one wait; the blob that the stop left goes up at once.
    let report = pass(&mut queue, &session, &port, &store, 100);
    assert_eq!(report.deferred, 2);
    assert!(report.corrupt.is_empty());
    assert_eq!(report.uploaded.len(), 1);

    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS);
    assert_eq!(report.uploaded.len(), 1);
    assert_eq!(report.corrupt.as_slice(), std::slice::from_ref(&corrupt));
    for key in &keys {
        assert_eq!(state(&session, key), Some(BlobUploadState::Uploaded));
        assert!(
            port.blobs
                .borrow()
                .stored
                .contains_key(&("ws-1".to_string(), key.clone()))
        );
    }
    // A blob whose bytes do not match its hash never leaves the device.
    assert!(
        !port
            .blobs
            .borrow()
            .stored
            .keys()
            .any(|(_, key)| key == &corrupt)
    );
    let mut session = session.lock().unwrap();
    assert_eq!(
        session.sync_status(),
        WorkspaceSyncStatus::Syncing { pending_updates: 1 }
    );
    // Each receipt waits for the local store to record it.
    let receipts: Vec<_> = session
        .take_unrecorded_blob_receipts()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(receipts, keys);
}

#[test]
fn a_corrupt_blob_waits_for_its_retry_and_a_removed_blob_drops_its_wait() {
    let peer = RecordingPeer::default();
    let session = cloud(&peer);
    let key = add_blob(&session, b"one", true);
    let (port, store) = (Shared::default(), Store::default());
    let mut queue = BlobSyncQueue::new();

    // The hash is checked once per retry time, not on each pass.
    let report = pass(&mut queue, &session, &port, &store, 0);
    assert_eq!(report.corrupt.as_slice(), std::slice::from_ref(&key));
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS - 1);
    assert_eq!((report.corrupt.len(), report.deferred), (0, 1));
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS);
    assert_eq!(report.corrupt.as_slice(), std::slice::from_ref(&key));
    // The second failure doubles the wait.
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS * 3 - 1);
    assert_eq!(report.deferred, 1);

    // Repaired bytes go up at the retry time.
    session.lock().unwrap().blobs.get_mut(&key).unwrap().1 = Arc::new(b"one".to_vec());
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS * 3);
    assert_eq!(report.uploaded.as_slice(), std::slice::from_ref(&key));

    // A blob removed while it waits loses its wait and goes up at once when it returns.
    let other = add_blob(&session, b"two", true);
    pass(&mut queue, &session, &port, &store, 0);
    let (record, _) = session.lock().unwrap().blobs.remove(&other).unwrap();
    pass(&mut queue, &session, &port, &store, 1);
    session
        .lock()
        .unwrap()
        .blobs
        .insert(other.clone(), (record, Arc::new(b"two".to_vec())));
    let report = pass(&mut queue, &session, &port, &store, 2);
    assert_eq!(report.uploaded, vec![other]);
}

#[test]
fn a_receipt_for_another_blob_does_not_complete_the_upload() {
    let peer = RecordingPeer::default();
    let session = cloud(&peer);
    let key = add_blob(&session, b"one", false);
    let (port, store) = (Shared::default(), Store::default());
    port.blobs.borrow_mut().wrong_receipt = true;
    let mut queue = BlobSyncQueue::new();
    let report = pass(&mut queue, &session, &port, &store, 0);
    assert!(report.uploaded.is_empty());
    assert_eq!(state(&session, &key), Some(BlobUploadState::Failed));
    port.blobs.borrow_mut().wrong_receipt = false;
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS);
    assert_eq!(report.uploaded, vec![key]);
    assert_eq!(
        session.lock().unwrap().sync_status(),
        WorkspaceSyncStatus::Synced
    );
}

#[test]
fn a_stop_or_a_new_account_drops_the_pass_and_sends_nothing_more() {
    // (case, what happens while the upload waits)
    type Interrupt = fn(&mut BlobSyncQueue, &Mutex<WorkspaceSession>, &Shared, &Store) -> bool;
    let cases: [(&str, Interrupt); 3] = [
        ("stop", |queue, session, _, _| {
            queue.stop(Some(&mut session.lock().unwrap()));
            true
        }),
        ("no more sends", |queue, session, port, store| {
            let (port, store) = (port.clone(), store.clone());
            let report = queue
                .poll(
                    session,
                    BlobSyncAccess::Paused,
                    move || (Box::new(port), Box::new(store)),
                    Waker::noop(),
                    1,
                )
                .unwrap();
            report.is_none()
        }),
        ("another account", |_, session, _, _| {
            session.lock().unwrap().sync_scope = Some(scope("bob"));
            false
        }),
    ];
    for (case, interrupt) in cases {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let key = add_blob(&session, b"one", false);
        let (port, store) = (Shared::default(), Store::default());
        let mut queue = BlobSyncQueue::new();
        port.hold.set(true);
        pass(&mut queue, &session, &port, &store, 0);
        assert!(queue.is_running(), "{case}");
        assert_eq!(state(&session, &key), Some(BlobUploadState::Uploading));
        let stopped = interrupt(&mut queue, &session, &port, &store);
        port.hold.set(false);
        if !stopped {
            // The answer of the earlier account changes nothing.
            let report = pass(&mut queue, &session, &port, &store, 1);
            assert!(report.uploaded.is_empty(), "{case}");
            assert_eq!(state(&session, &key), Some(BlobUploadState::Uploading));
            continue;
        }
        assert!(!queue.is_running(), "{case}");
        assert_eq!(port.blobs.borrow().uploads, 0, "{case}");
        assert_eq!(
            state(&session, &key),
            Some(BlobUploadState::Queued),
            "{case}"
        );
        // A stopped queue sends nothing while sends stay off.
        let (p, s) = (port.clone(), store.clone());
        queue
            .poll(
                &session,
                BlobSyncAccess::Paused,
                move || (Box::new(p), Box::new(s)),
                Waker::noop(),
                2,
            )
            .unwrap();
        assert_eq!(port.blobs.borrow().uploads, 0, "{case}");
    }
}

fn open_image(session: &Mutex<WorkspaceSession>, bytes: &[u8]) -> (String, String) {
    let mut session = session.lock().unwrap();
    let (doc, _) = session
        .create_document("Doc", EditorDocMode::Page, None, 1)
        .unwrap();
    let input = PickedMediaInput {
        filename: "a.png".into(),
        mime_type: "image/png".into(),
        bytes: bytes.to_vec(),
        dimensions: Some((1, 1)),
        caption: String::new(),
    };
    let inserted = session
        .ingest_picked_media(doc.id.as_str(), "note-1", None, &input, 2)
        .unwrap();
    // The document came from another device. This session has only its reference.
    let key = inserted.blob.key;
    session.blobs.remove(&key);
    session.unpersisted_blobs.remove(&key);
    (doc.id.to_string(), key)
}

fn open_attachment(session: &Mutex<WorkspaceSession>, bytes: &[u8]) -> (String, String) {
    let mut session = session.lock().unwrap();
    let (doc, _) = session
        .create_document("Doc", EditorDocMode::Page, None, 1)
        .unwrap();
    let input = PickedMediaInput {
        filename: "a.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: bytes.to_vec(),
        dimensions: None,
        caption: String::new(),
    };
    let inserted = session
        .ingest_picked_media(doc.id.as_str(), "note-1", None, &input, 2)
        .unwrap();
    // The document came from another device. This session has only its reference.
    let key = inserted.blob.key;
    session.blobs.remove(&key);
    session.unpersisted_blobs.remove(&key);
    (doc.id.to_string(), key)
}

#[test]
fn a_read_only_tab_reads_its_open_document_from_idb_and_the_server_without_uploading() {
    let peer = RecordingPeer::default();
    let leader = cloud(&peer);
    let follower = cloud(&peer);
    let local = b"from IndexedDB";
    let remote = b"from the server";
    let (port, store) = (Shared::default(), Store::default());
    let (_, cached) = open_image(&follower, local);
    let (_, missing) = open_image(&follower, remote);
    let pending = add_blob(&follower, b"waiting for the write lease", false);
    let leader_upload = add_blob(&leader, b"leader's edit", false);
    store.0.borrow_mut().insert(cached.clone(), local.to_vec());
    port.blobs
        .borrow_mut()
        .stored
        .insert(("ws-1".into(), missing.clone()), remote.to_vec());

    let leader_report = pass(&mut BlobSyncQueue::new(), &leader, &port, &store, 0);
    assert_eq!(leader_report.uploaded, [leader_upload]);
    assert_eq!(port.downloads.get(), 0);

    let mut queue = BlobSyncQueue::new();
    let report = poll(
        &mut queue,
        &follower,
        &port,
        &store,
        BlobSyncAccess::ReadOnly,
        0,
    );
    assert_eq!(report.fetched.len(), 2);
    assert!(report.uploaded.is_empty());
    {
        let session = follower.lock().unwrap();
        assert_eq!(session.displayable_blob(&cached).unwrap().as_slice(), local);
        assert_eq!(
            session.displayable_blob(&missing).unwrap().as_slice(),
            remote
        );
        assert!(session.blob_record(&missing).is_none());
    }
    assert_eq!(state(&follower, &pending), Some(BlobUploadState::Queued));
    let report = poll(
        &mut queue,
        &follower,
        &port,
        &store,
        BlobSyncAccess::ReadOnly,
        1,
    );
    assert_eq!(report, BlobPassReport::default());
    assert_eq!(port.downloads.get(), 1);
    assert_eq!(port.blobs.borrow().uploads, 1);
}

#[test]
fn a_rate_limited_download_stops_the_pass_and_waits_for_retry_after() {
    for (retry_after_ms, delay) in [(None, RETRY_BASE_MS), (Some(4_000), 4_000)] {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let mut images = [b"one", b"two"].map(|bytes| {
            let (doc, key) = open_image(&session, bytes);
            (key, doc, bytes.to_vec())
        });
        images.sort_by(|a, b| a.0.cmp(&b.0));
        let [(first, _, bytes), (_, following_doc, _)] = images;
        let (port, store) = (Shared::default(), Store::default());
        let mut queue = BlobSyncQueue::new();
        let limited = RemoteError::RateLimited { retry_after_ms };
        *port.download_error.borrow_mut() = Some(limited.clone());
        let report = pass(&mut queue, &session, &port, &store, 0);
        assert_eq!(report.stopped, Some(limited));
        assert_eq!(port.downloads.get(), 1);

        session.lock().unwrap().open_docs.remove(&following_doc);
        port.blobs
            .borrow_mut()
            .stored
            .insert(("ws-1".into(), first.clone()), bytes);
        assert_eq!(
            pass(&mut queue, &session, &port, &store, delay - 1).deferred,
            1
        );
        assert_eq!(port.downloads.get(), 1);
        assert_eq!(
            pass(&mut queue, &session, &port, &store, delay).fetched,
            [first]
        );
        assert_eq!(port.downloads.get(), 2);
    }
}

#[test]
fn a_missing_blob_comes_from_the_store_or_once_from_the_server() {
    let peer = RecordingPeer::default();
    let session = cloud(&peer);
    let image = b"\x89PNG\r\n\x1a\n other device".to_vec();
    let (_, key) = open_image(&session, &image);
    let (port, store) = (Shared::default(), Store::default());
    let mut queue = BlobSyncQueue::new();

    // The server does not have it yet: the read waits for its retry time.
    let report = pass(&mut queue, &session, &port, &store, 0);
    assert!(report.fetched.is_empty());
    assert_eq!(port.downloads.get(), 1);
    assert_eq!(pass(&mut queue, &session, &port, &store, 1).deferred, 1);

    port.blobs
        .borrow_mut()
        .stored
        .insert(("ws-1".into(), key.clone()), image.clone());
    let report = pass(&mut queue, &session, &port, &store, RETRY_BASE_MS);
    assert_eq!(report.fetched.as_slice(), std::slice::from_ref(&key));
    assert_eq!(port.downloads.get(), 2);
    {
        let mut session = session.lock().unwrap();
        assert_eq!(session.displayable_blob(&key).as_deref(), Some(&image));
        assert_eq!(session.fetched_blob_revision(), 1);
        let written = session.take_unpersisted_fetched_blobs();
        assert_eq!(written.len(), 1);
        store
            .0
            .borrow_mut()
            .insert(key.clone(), written[0].1.to_vec());
        // A fetched blob never goes up again.
        assert!(session.blob_record(&key).is_none());
    }
    // A later pass asks for nothing.
    assert_eq!(
        pass(&mut queue, &session, &port, &store, 10_000),
        BlobPassReport::default()
    );
    assert_eq!(port.downloads.get(), 2);

    // A restarted replica holds no fetched blob in memory and reads it from its store.
    session.lock().unwrap().fetched_blobs = Default::default();
    let report = pass(&mut BlobSyncQueue::new(), &session, &port, &store, 0);
    assert_eq!(report.fetched.as_slice(), std::slice::from_ref(&key));
    assert_eq!(port.downloads.get(), 2);
    assert!(
        session
            .lock()
            .unwrap()
            .take_unpersisted_fetched_blobs()
            .is_empty()
    );
}

#[test]
fn downloads_check_the_account_and_the_content_hash() {
    let alice = scope("alice");
    let key = affine_store::blob::compute_blob_key(b"image");
    let mut port = MemoryBlobs::default();
    port.stored
        .insert(("ws-1".into(), key.clone()), b"image".to_vec());
    port.stored
        .insert(("ws-1".into(), "bad".into()), b"image".to_vec());
    let source = |user: &str| {
        AuthorizedBlobSource::Current(DocAddress {
            scope: scope(user),
            route: DocRoute::Workspace {
                id: "ws-1".into(),
                resource: WorkspaceResource::Page("p1".into()),
            },
        })
    };
    let fetch = |port: &mut MemoryBlobs, user: &str, key: &str| {
        block_on(BlobSyncQueue::download_verified(
            port,
            &alice,
            &source(user),
            key,
        ))
    };
    assert_eq!(fetch(&mut port, "alice", &key), Ok(b"image".to_vec()));
    assert_eq!(
        fetch(&mut port, "bob", &key),
        Err(ClientError::SyncOriginMismatch)
    );
    assert!(matches!(
        fetch(&mut port, "alice", "bad"),
        Err(ClientError::Remote(RemoteError::Protocol(_)))
    ));
}

#[test]
fn download_failures_mark_failed_after_three_misses_and_clear_on_recovery() {
    let peer = RecordingPeer::default();
    let session = cloud(&peer);
    let bytes = b"\x89PNG\r\n\x1a\n recovered-image".to_vec();
    let (_, key) = open_image(&session, &bytes);
    let (port, store) = (Shared::default(), Store::default());
    let mut queue = BlobSyncQueue::new();

    // First two misses keep the blob out of `failed_blobs` while retrying.
    pass(&mut queue, &session, &port, &store, 0);
    assert!(!session.lock().unwrap().failed_blobs().contains(&key));
    pass(&mut queue, &session, &port, &store, RETRY_BASE_MS);
    assert!(!session.lock().unwrap().failed_blobs().contains(&key));

    // Third miss records the blob as failed and bumps fetched_blob_revision.
    let rev_before = session.lock().unwrap().fetched_blob_revision();
    pass(&mut queue, &session, &port, &store, RETRY_BASE_MS * 3);
    assert!(session.lock().unwrap().failed_blobs().contains(&key));
    assert!(session.lock().unwrap().fetched_blob_revision() > rev_before);

    // Later recovery stores bytes and clears the failed marker.
    port.blobs
        .borrow_mut()
        .stored
        .insert(("ws-1".into(), key.clone()), bytes.clone());
    let report = pass(&mut queue, &session, &port, &store, 10_000);
    assert_eq!(report.fetched, vec![key.clone()]);
    let held = session.lock().unwrap();
    assert!(!held.failed_blobs().contains(&key));
    assert_eq!(held.displayable_blob(&key).as_deref(), Some(&bytes));
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use crate::space_sync::BlobSyncLimits;

    /// A blob port that can hold both uploads and downloads in flight to test bounded concurrency
    /// and cancellation deterministically without wall-clock sleeps.
    #[derive(Clone, Default)]
    struct HoldAllPort {
        inner: Shared,
        hold_downloads: Rc<Cell<bool>>,
    }

    impl BlobPort for HoldAllPort {
        fn upload<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            workspace_id: &'a str,
            key: &'a str,
            mime: &'a str,
            bytes: Vec<u8>,
        ) -> RemoteFuture<'a, BlobReceipt> {
            self.inner.upload(scope, workspace_id, key, mime, bytes)
        }

        fn download<'a>(
            &'a mut self,
            source: &'a AuthorizedBlobSource,
            key: &'a str,
        ) -> RemoteFuture<'a, Vec<u8>> {
            let hold = self.hold_downloads.clone();
            let inner = self.inner.clone();
            let (source, key) = (source.clone(), key.to_owned());
            Box::pin(async move {
                Held(hold, Some(())).await;
                let mut port = inner;
                port.download(&source, &key).await
            })
        }

        fn delete<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            workspace_id: &'a str,
            key: &'a str,
        ) -> RemoteFuture<'a, BlobReceipt> {
            self.inner.delete(scope, workspace_id, key)
        }
    }

    #[test]
    fn four_way_concurrency_reserves_upload_slot_under_download_flood_and_cancels_on_pause_or_switch()
     {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);

        // 5 known-size downloads (including 1 foreground) + 2 uploads.
        let (doc_fg, fg_key) = open_attachment(&session, b"fg-dl-bytes");
        let bg_keys: Vec<String> = [b"bg-1".as_slice(), b"bg-2", b"bg-3", b"bg-4"]
            .into_iter()
            .map(|b| open_attachment(&session, b).1)
            .collect();
        let up_keys: Vec<String> = [b"up-a".as_slice(), b"up-b"]
            .into_iter()
            .map(|b| add_blob(&session, b, false))
            .collect();

        let port = HoldAllPort::default();
        let store = Store::default();
        {
            let mut stored = port.inner.blobs.borrow_mut();
            stored
                .stored
                .insert(("ws-1".into(), fg_key.clone()), b"fg-dl-bytes".to_vec());
            for (key, bytes) in bg_keys
                .iter()
                .zip([b"bg-1".as_slice(), b"bg-2", b"bg-3", b"bg-4"])
            {
                stored
                    .stored
                    .insert(("ws-1".into(), key.clone()), bytes.to_vec());
            }
        }

        port.inner.hold.set(true);
        port.hold_downloads.set(true);

        let mut queue = BlobSyncQueue::with_limits(BlobSyncLimits {
            max_concurrent: 4,
            max_in_flight_bytes: 16 * 1024 * 1024,
        });
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        // Exactly 4 slots simultaneously active, and upload slot is reserved (no starvation).
        assert_eq!(queue.active_transfer_count(), 4);
        assert_eq!(
            state(&session, &up_keys[0]),
            Some(BlobUploadState::Uploading)
        );

        // Revoking write permission (ReadOnly) cancels active uploads immediately while keeping downloads.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadOnly,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap();
        assert_eq!(state(&session, &up_keys[0]), Some(BlobUploadState::Queued));

        // Paused cancels all remaining active slots.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::Paused,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                2,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 0);
        assert!(!queue.is_running());

        // Restart 4 in-flight slots, then switch workspace: late responses are rejected.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                3,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 4);

        let other_peer = RecordingPeer::default();
        let mut other_session = cloud_session(&other_peer);
        other_session.space_id = "ws-2".into();
        let other_session = Mutex::new(other_session);
        port.inner.hold.set(false);
        port.hold_downloads.set(false);
        let report = queue
            .poll_concurrent(
                &other_session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                4,
            )
            .unwrap();
        assert!(report.is_none());
        assert_eq!(queue.active_transfer_count(), 0);
        assert!(
            other_session
                .lock()
                .unwrap()
                .displayable_blob(&fg_key)
                .is_none()
        );
    }

    #[test]
    fn concurrent_slots_run_four_in_flight_reserve_upload_slot_and_dedup_duplicate_keys() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);

        // 4 distinct known-size downloads + 2 uploads; two docs reference the same key (single-flight dedup).
        let (doc_fg, dup_key) = open_attachment(&session, b"shared-image-bytes");
        {
            let mut s = session.lock().unwrap();
            let (doc_other, _) = s
                .create_document("DupDoc", EditorDocMode::Page, None, 3)
                .unwrap();
            let input = PickedMediaInput {
                filename: "dup.bin".into(),
                mime_type: "application/octet-stream".into(),
                bytes: b"shared-image-bytes".to_vec(),
                dimensions: None,
                caption: String::new(),
            };
            let inserted = s
                .ingest_picked_media(doc_other.id.as_str(), "note-1", None, &input, 4)
                .unwrap();
            s.blobs.remove(&inserted.blob.key);
            s.unpersisted_blobs.remove(&inserted.blob.key);
        }
        let dl_keys: Vec<String> = [b"dl-a".as_slice(), b"dl-b", b"dl-c", b"dl-d"]
            .into_iter()
            .map(|b| open_attachment(&session, b).1)
            .collect();
        let up_keys: Vec<String> = [b"up-1".as_slice(), b"up-2"]
            .into_iter()
            .map(|b| add_blob(&session, b, false))
            .collect();

        let (port, store) = (Shared::default(), Store::default());
        {
            let mut stored = port.blobs.borrow_mut();
            stored.stored.insert(
                ("ws-1".into(), dup_key.clone()),
                b"shared-image-bytes".to_vec(),
            );
            for (key, bytes) in dl_keys
                .iter()
                .zip([b"dl-a".as_slice(), b"dl-b", b"dl-c", b"dl-d"])
            {
                stored
                    .stored
                    .insert(("ws-1".into(), key.clone()), bytes.to_vec());
            }
        }

        // Hold uploads to observe concurrent slots with upload slot reserved.
        port.hold.set(true);
        let mut queue = BlobSyncQueue::with_limits(BlobSyncLimits {
            max_concurrent: 4,
            max_in_flight_bytes: 16 * 1024 * 1024,
        });
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap()
            .unwrap_or_default();
        assert!(queue.active_transfer_count() >= 1);
        assert_eq!(
            state(&session, &up_keys[0]),
            Some(BlobUploadState::Uploading)
        );
        assert!(report.fetched.contains(&dup_key));
        // Duplicate key across 2 docs triggered only 1 download (5 unique downloads total).
        assert_eq!(port.downloads.get(), 5);

        port.hold.set(false);
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_fg),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(report.uploaded.len(), 2);
        assert!(!queue.is_running());
    }

    #[test]
    fn lru_evicted_blob_recovers_from_local_store_with_zero_http_requests() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let payload_a = vec![11u8; 64];
        let payload_b = vec![22u8; 64];
        let (doc_a, key_a) = open_image(&session, &payload_a);
        let (_, key_b) = open_image(&session, &payload_b);

        let (port, store) = (Shared::default(), Store::default());
        store
            .0
            .borrow_mut()
            .insert(key_a.clone(), payload_a.clone());
        store
            .0
            .borrow_mut()
            .insert(key_b.clone(), payload_b.clone());

        let mut queue = BlobSyncQueue::new();
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(report.fetched.len(), 2);
        assert_eq!(port.downloads.get(), 0);

        // Shrink budget to 64 bytes -> evicts key_a without marking failed.
        let evicted = session.lock().unwrap().set_fetched_blob_budget(64);
        assert_eq!(evicted, vec![key_a.clone()]);
        assert!(!session.lock().unwrap().failed_blobs().contains(&key_a));

        // Reopening `doc_a` as foreground recovers `key_a` from local store with 0 HTTP.
        let recovered = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_a),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(recovered.fetched, vec![key_a.clone()]);
        assert_eq!(port.downloads.get(), 0);
        assert_eq!(
            session.lock().unwrap().displayable_blob(&key_a).as_deref(),
            Some(&payload_a)
        );
    }

    #[test]
    fn in_flight_byte_budget_caps_concurrent_uploads_without_deadlocking_large_blob() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let k1 = add_blob(&session, &[1u8; 100], false);
        let k2 = add_blob(&session, &[2u8; 100], false);
        let (port, store) = (Shared::default(), Store::default());
        port.hold.set(true);

        // Budget of 80 bytes: smaller than a single 100B blob, so exactly 1 runs at a time (no deadlock).
        let mut queue = BlobSyncQueue::with_limits(BlobSyncLimits {
            max_concurrent: 4,
            max_in_flight_bytes: 80,
        });
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 1);
        assert!(
            state(&session, &k1) == Some(BlobUploadState::Uploading)
                || state(&session, &k2) == Some(BlobUploadState::Uploading)
        );

        port.hold.set(false);
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(report.uploaded.len(), 2);
    }

    #[test]
    fn four_ready_uploads_with_one_transient_error_preserve_all_three_sibling_receipts() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let keys: Vec<String> = [b"up-0".as_slice(), b"up-1", b"up-2", b"up-3"]
            .into_iter()
            .map(|b| add_blob(&session, b, false))
            .collect();

        let port = Shared::default();
        port.hold.set(true);
        // Fail the first upload with a transient network error while the other 3 succeed.
        port.blobs
            .borrow_mut()
            .errors
            .push_back(RemoteError::TransientNetwork);
        let store = Store::default();
        let mut queue = BlobSyncQueue::new();

        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 4);

        // Release all 4 in the same poll turn.
        port.hold.set(false);
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap()
            .unwrap_or_default();

        assert_eq!(report.uploaded.len(), 3);
        assert_eq!(report.stopped, Some(RemoteError::TransientNetwork));
        for key in &keys {
            assert_ne!(state(&session, key), Some(BlobUploadState::Uploading));
        }
        let uploaded_count = keys
            .iter()
            .filter(|k| state(&session, k) == Some(BlobUploadState::Uploaded))
            .count();
        let queued_count = keys
            .iter()
            .filter(|k| state(&session, k) == Some(BlobUploadState::Queued))
            .count();
        assert_eq!(uploaded_count, 3);
        assert_eq!(queued_count, 1);
    }

    #[test]
    fn four_hanging_background_downloads_preempt_immediately_for_upload_and_foreground() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let mut bg_keys = Vec::new();
        for bytes in [b"bg-0".as_slice(), b"bg-1", b"bg-2", b"bg-3"] {
            let (_, key) = open_attachment(&session, bytes);
            bg_keys.push(key);
        }

        let port = HoldAllPort::default();
        port.hold_downloads.set(true);
        {
            let mut stored = port.inner.blobs.borrow_mut();
            for (i, key) in bg_keys.iter().enumerate() {
                stored
                    .stored
                    .insert(("ws-1".into(), key.clone()), format!("bg-{i}").into_bytes());
            }
        }
        let store = Store::default();
        let mut queue = BlobSyncQueue::new();

        // Fill all 4 slots with hanging background downloads.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 4);

        // Now an upload and a foreground download arrive while the 4 background downloads stay hung.
        let up_key = add_blob(&session, b"urgent-upload", false);
        let (fg_doc, fg_key) = open_attachment(&session, b"urgent-fg");
        port.inner
            .blobs
            .borrow_mut()
            .stored
            .insert(("ws-1".into(), fg_key.clone()), b"urgent-fg".to_vec());

        // Preemption frees slots immediately for both the upload and the foreground download.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&fg_doc),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap();
        assert_eq!(state(&session, &up_key), Some(BlobUploadState::Uploaded));
        // Release downloads: foreground download was started and completes immediately.
        port.hold_downloads.set(false);
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&fg_doc),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                2,
            )
            .unwrap()
            .unwrap_or_default();
        assert!(report.fetched.contains(&fg_key));
    }

    #[test]
    fn idle_polls_after_lru_eviction_do_zero_disk_reads_and_reopening_recovers_with_zero_http() {
        #[derive(Clone, Default)]
        struct CountingStore {
            blobs: Rc<RefCell<BTreeMap<String, Vec<u8>>>>,
            reads: Rc<RefCell<Vec<String>>>,
        }

        impl LocalBlobReader for CountingStore {
            fn read_blob<'a>(
                &'a mut self,
                key: &'a str,
            ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
                self.reads.borrow_mut().push(key.to_owned());
                let bytes = self.blobs.borrow().get(key).cloned();
                Box::pin(async move { bytes })
            }
        }

        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let bytes_a = vec![0xA1u8; 64];
        let bytes_b = vec![0xB2u8; 64];
        let (doc_a, key_a) = open_image(&session, &bytes_a);
        let (doc_b, key_b) = open_image(&session, &bytes_b);

        // Fixed 64-byte budget (never raised): only 1 of the two 64 B blobs fits in memory.
        {
            let mut s = session.lock().unwrap();
            s.set_fetched_blob_budget(64);
            s.set_pinned_blob_docs([doc_b.clone()]);
            assert!(s.store_fetched_blob(&key_a, bytes_a.clone(), false));
            assert!(s.store_fetched_blob(&key_b, bytes_b.clone(), false));
            // key_a was cleanly evicted by LRU while key_b stays pinned.
            assert!(s.displayable_blob(&key_a).is_none());
            assert!(s.displayable_blob(&key_b).is_some());
        }

        let port = Shared::default();
        let store = CountingStore::default();
        store
            .blobs
            .borrow_mut()
            .insert(key_a.clone(), bytes_a.clone());
        store
            .blobs
            .borrow_mut()
            .insert(key_b.clone(), bytes_b.clone());
        let mut queue = BlobSyncQueue::new();

        // 5 idle background polls must do 0 disk reads, 0 HTTP downloads, and return None.
        for t in 1..=5 {
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    t,
                )
                .unwrap();
            assert!(report.is_none());
        }
        assert!(store.reads.borrow().is_empty());
        assert_eq!(port.downloads.get(), 0);

        // Switching visibility back to doc_a recovers key_a from local disk with 0 HTTP.
        session
            .lock()
            .unwrap()
            .set_pinned_blob_docs([doc_a.clone()]);
        let report = queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_a),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                6,
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(report.fetched, vec![key_a.clone()]);
        assert_eq!(
            store.reads.borrow().as_slice(),
            std::slice::from_ref(&key_a)
        );
        assert_eq!(port.downloads.get(), 0);
        assert!(session.lock().unwrap().displayable_blob(&key_a).is_some());
    }

    #[test]
    fn poll_visible_recovers_oversized_blob_from_local_store_with_zero_http() {
        struct BoundedBatchReader(std::collections::BTreeMap<String, Vec<u8>>);
        impl super::super::LocalBlobBatchReader for BoundedBatchReader {
            fn read_blobs_batch(
                &self,
                keys: &[String],
                budget: &super::super::BlobPrewarmBudget,
            ) -> super::super::LocalBlobBatchOutcome {
                let mut blobs = std::collections::BTreeMap::new();
                for key in keys {
                    if let Some(data) = self.0.get(key)
                        && data.len() <= budget.max_single_blob_bytes
                    {
                        blobs.insert(key.clone(), data.clone());
                    }
                }
                super::super::LocalBlobBatchOutcome {
                    blobs,
                    timed_out: false,
                }
            }
        }

        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let big_bytes = vec![0x5Au8; 3 * 1024 * 1024];
        let (doc_id, key) = open_image(&session, &big_bytes);
        let mut batch_map = std::collections::BTreeMap::new();
        batch_map.insert(key.clone(), big_bytes.clone());
        let budget = super::super::BlobPrewarmBudget::default();
        let plan = {
            let mut s = session.lock().unwrap();
            s.set_local_blob_batch_reader(Arc::new(BoundedBatchReader(batch_map)));
            s.prepare_local_blob_prewarm(std::slice::from_ref(&key), &budget)
        };
        let outcome = plan.execute(&budget);
        assert!(outcome.blobs.is_empty(), "batch reader skips >2 MiB blob");
        let prewarmed = session
            .lock()
            .unwrap()
            .commit_local_blob_prewarm(plan, outcome, &budget);
        assert!(prewarmed.loaded.is_empty());

        let port = Shared::default();
        let store = Store::default();
        store.0.borrow_mut().insert(key.clone(), big_bytes.clone());
        let mut queue = BlobSyncQueue::new();

        let report = queue
            .poll_visible(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&doc_id),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap()
            .expect("poll_visible should recover >2 MiB blob asynchronously from local store");
        assert_eq!(report.fetched, vec![key.clone()]);
        assert_eq!(port.downloads.get(), 0);
        assert_eq!(
            session
                .lock()
                .unwrap()
                .displayable_blob(&key)
                .map(|b| b.len()),
            Some(3 * 1024 * 1024)
        );
    }

    #[test]
    fn large_upload_waiting_on_byte_budget_does_not_thrash_background_downloads_and_dispatches() {
        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let mut bg_keys = Vec::new();
        for i in 0..5u8 {
            let bytes = vec![0x30 + i; 64];
            let (_doc, key) = open_attachment(&session, &bytes);
            bg_keys.push((key, bytes));
        }

        // Start 4 hanging background downloads (1 background key stays queued).
        let gates: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));
        let download_starts = Arc::new(AtomicUsize::new(0));
        let upload_starts = Arc::new(AtomicUsize::new(0));
        #[derive(Clone)]
        struct GatedPort {
            gates: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
            download_starts: Arc<AtomicUsize>,
            upload_starts: Arc<AtomicUsize>,
            blobs: Arc<std::collections::BTreeMap<String, Vec<u8>>>,
        }
        impl BlobPort for GatedPort {
            fn upload<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                workspace_id: &'a str,
                key: &'a str,
                _mime: &'a str,
                _bytes: Vec<u8>,
            ) -> RemoteFuture<'a, BlobReceipt> {
                self.upload_starts.fetch_add(1, Ordering::SeqCst);
                let receipt = BlobReceipt {
                    scope: scope.clone(),
                    workspace_id: workspace_id.to_owned(),
                    key: key.to_owned(),
                    kind: crate::remote::BlobReceiptKind::Uploaded,
                };
                Box::pin(async move { Ok(receipt) })
            }
            fn download<'a>(
                &'a mut self,
                _: &'a AuthorizedBlobSource,
                key: &'a str,
            ) -> RemoteFuture<'a, Vec<u8>> {
                self.download_starts.fetch_add(1, Ordering::SeqCst);
                let gate = Arc::new(AtomicBool::new(false));
                self.gates.lock().unwrap().push(gate.clone());
                let bytes = self.blobs.get(key).cloned().unwrap_or_default();
                Box::pin(std::future::poll_fn(move |_| {
                    if gate.load(Ordering::SeqCst) {
                        Poll::Ready(Ok(bytes.clone()))
                    } else {
                        Poll::Pending
                    }
                }))
            }
            fn delete<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                workspace_id: &'a str,
                key: &'a str,
            ) -> RemoteFuture<'a, BlobReceipt> {
                let receipt = BlobReceipt {
                    scope: scope.clone(),
                    workspace_id: workspace_id.to_owned(),
                    key: key.to_owned(),
                    kind: crate::remote::BlobReceiptKind::Deleted,
                };
                Box::pin(async move { Ok(receipt) })
            }
        }

        let blobs_map: std::collections::BTreeMap<String, Vec<u8>> =
            bg_keys.iter().cloned().collect();
        let port = GatedPort {
            gates: gates.clone(),
            download_starts: download_starts.clone(),
            upload_starts: upload_starts.clone(),
            blobs: Arc::new(blobs_map),
        };
        let mut queue = BlobSyncQueue::new();
        assert!(
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(Store::default())),
                    Waker::noop(),
                    1,
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(download_starts.load(Ordering::SeqCst), 4);

        // Queue a 16 MiB upload: it cannot fit alongside 3 remaining background downloads.
        let big_upload = vec![0xABu8; super::super::MAX_IN_FLIGHT_BLOB_BYTES];
        let upload_key = add_blob(&session, &big_upload, false);

        // Repeated polls while the 4 background downloads are in flight must NOT thrash
        // (no cancel/re-dispatch of background downloads).
        for t in 3..=6 {
            assert!(
                queue
                    .poll_concurrent(
                        &session,
                        BlobSyncAccess::ReadWrite,
                        None,
                        || (Box::new(port.clone()), Box::new(Store::default())),
                        Waker::noop(),
                        t,
                    )
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(download_starts.load(Ordering::SeqCst), 4);
        assert_eq!(upload_starts.load(Ordering::SeqCst), 0);

        // Release background downloads one by one: the 5th background download must NOT backfill
        // while the 16 MiB upload is waiting for byte budget.
        let initial_gates = gates.lock().unwrap().clone();
        let mut uploaded = false;
        for (idx, gate) in initial_gates.iter().enumerate() {
            gate.store(true, Ordering::SeqCst);
            if let Some(report) = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(Store::default())),
                    Waker::noop(),
                    10 + idx as i64,
                )
                .unwrap()
                && report.uploaded.contains(&upload_key)
            {
                uploaded = true;
            }
            if idx < 3 {
                assert_eq!(
                    download_starts.load(Ordering::SeqCst),
                    4,
                    "5th background download must not backfill while 16 MiB upload waits"
                );
            }
        }
        // Once all 4 background downloads finish, the 16 MiB upload dispatches and completes.
        for t in 20..=25 {
            if uploaded {
                break;
            }
            if let Some(report) = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(Store::default())),
                    Waker::noop(),
                    t,
                )
                .unwrap()
                && report.uploaded.contains(&upload_key)
            {
                uploaded = true;
                break;
            }
        }
        assert!(
            uploaded,
            "16 MiB upload must dispatch once in-flight slots drain"
        );
        assert_eq!(upload_starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn same_turn_error_severity_prefers_terminal_and_rate_limit_over_transient_and_keeps_receipts()
    {
        for errors in [
            [
                RemoteError::TransientNetwork,
                RemoteError::PermissionRevoked,
            ],
            [
                RemoteError::PermissionRevoked,
                RemoteError::TransientNetwork,
            ],
        ] {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            for i in 0..4u8 {
                add_blob(&session, &[0x10 + i; 16], false);
            }
            let port = Shared::default();
            port.hold.set(true);
            for err in errors {
                port.blobs.borrow_mut().errors.push_back(err);
            }
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap();
            assert_eq!(queue.active_transfer_count(), 4);

            port.hold.set(false);
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    1,
                )
                .unwrap()
                .unwrap_or_default();
            assert_eq!(report.uploaded.len(), 2);
            assert_eq!(report.stopped, Some(RemoteError::PermissionRevoked));
        }

        // RateLimited overrides TransientNetwork, and two RateLimited errors keep the larger delay.
        for (errors, expected) in [
            (
                vec![
                    RemoteError::TransientNetwork,
                    RemoteError::RateLimited {
                        retry_after_ms: Some(1_000),
                    },
                ],
                RemoteError::RateLimited {
                    retry_after_ms: Some(1_000),
                },
            ),
            (
                vec![
                    RemoteError::RateLimited {
                        retry_after_ms: Some(1_000),
                    },
                    RemoteError::RateLimited {
                        retry_after_ms: Some(5_000),
                    },
                ],
                RemoteError::RateLimited {
                    retry_after_ms: Some(5_000),
                },
            ),
        ] {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            for i in 0..2u8 {
                add_blob(&session, &[0x40 + i; 16], false);
            }
            let port = Shared::default();
            port.hold.set(true);
            for err in errors {
                port.blobs.borrow_mut().errors.push_back(err);
            }
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap();
            port.hold.set(false);
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    1,
                )
                .unwrap()
                .unwrap_or_default();
            assert_eq!(report.stopped, Some(expected));
        }
    }

    #[test]
    fn unknown_size_downloads_reserve_half_budget_for_bg_fg_promotion_mixed_and_oversized() {
        let five_mib = 5 * 1024 * 1024;
        // (1) Background 4x5 MiB unknown-size Images -> at most 2 active (<= 16 MiB).
        {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            let port = HoldAllPort::default();
            port.hold_downloads.set(true);
            let mut docs = Vec::new();
            for i in 0..4u8 {
                let bytes = vec![0x20 + i; five_mib];
                let (doc, key) = open_image(&session, &bytes);
                port.inner
                    .blobs
                    .borrow_mut()
                    .stored
                    .insert(("ws-1".into(), key), bytes);
                docs.push(doc);
            }
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap();
            assert_eq!(queue.active_transfer_count(), 2);

            // (3) Promoting active unknown-size background downloads to foreground must NOT shrink
            // their 8 MiB reservation or launch a 3rd unknown-size download.
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    Some(&docs[0]),
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    1,
                )
                .unwrap();
            assert_eq!(queue.active_transfer_count(), 2);
        }

        // (2) Foreground 4x5 MiB unknown-size Images in one doc -> at most 2 active (<= 16 MiB).
        {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            let port = HoldAllPort::default();
            port.hold_downloads.set(true);
            let doc_id = {
                let mut s = session.lock().unwrap();
                let (doc, _) = s
                    .create_document("FgImages", EditorDocMode::Page, None, 1)
                    .unwrap();
                for i in 0..4u8 {
                    let bytes = vec![0x60 + i; five_mib];
                    let input = PickedMediaInput {
                        filename: format!("img-{i}.png"),
                        mime_type: "image/png".into(),
                        bytes: bytes.clone(),
                        dimensions: Some((1, 1)),
                        caption: String::new(),
                    };
                    let inserted = s
                        .ingest_picked_media(
                            doc.id.as_str(),
                            "note-1",
                            None,
                            &input,
                            2 + i64::from(i),
                        )
                        .unwrap();
                    let key = inserted.blob.key;
                    s.blobs.remove(&key);
                    s.unpersisted_blobs.remove(&key);
                    port.inner
                        .blobs
                        .borrow_mut()
                        .stored
                        .insert(("ws-1".into(), key), bytes);
                }
                doc.id.to_string()
            };
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    Some(&doc_id),
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap();
            assert_eq!(queue.active_transfer_count(), 2);
        }

        // (4) 12 MiB upload + 5 MiB unknown-size Image (8 MiB reservation) stay <= 16 MiB:
        // upload starts alone, download starts only after upload completes.
        {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            let up_key = add_blob(&session, &vec![0x77u8; 12 * 1024 * 1024], false);
            let img_bytes = vec![0x88u8; five_mib];
            let (fg_doc, img_key) = open_image(&session, &img_bytes);
            let port = HoldAllPort::default();
            port.inner.hold.set(true);
            port.hold_downloads.set(true);
            port.inner
                .blobs
                .borrow_mut()
                .stored
                .insert(("ws-1".into(), img_key.clone()), img_bytes);
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    Some(&fg_doc),
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap();
            assert_eq!(queue.active_transfer_count(), 1);
            assert_eq!(state(&session, &up_key), Some(BlobUploadState::Uploading));

            port.inner.hold.set(false);
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    Some(&fg_doc),
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    1,
                )
                .unwrap()
                .unwrap_or_default();
            assert_eq!(report.uploaded, vec![up_key]);
            assert_eq!(queue.active_transfer_count(), 1);
        }

        // (5) Single >16 MiB item runs exclusively when idle without deadlock.
        {
            let peer = RecordingPeer::default();
            let session = cloud(&peer);
            let big_key = add_blob(&session, &vec![0x99u8; 20 * 1024 * 1024], false);
            let port = Shared::default();
            let store = Store::default();
            let mut queue = BlobSyncQueue::new();
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(store.clone())),
                    Waker::noop(),
                    0,
                )
                .unwrap()
                .unwrap_or_default();
            assert_eq!(report.uploaded, vec![big_key]);
        }
    }

    #[test]
    fn two_priorities_preempt_and_start_in_one_turn() {
        #[derive(Clone, Default)]
        struct TrackingHoldPort {
            inner: HoldAllPort,
            started_downloads: Rc<RefCell<Vec<String>>>,
        }
        impl BlobPort for TrackingHoldPort {
            fn upload<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                workspace_id: &'a str,
                key: &'a str,
                mime: &'a str,
                bytes: Vec<u8>,
            ) -> RemoteFuture<'a, BlobReceipt> {
                self.inner.upload(scope, workspace_id, key, mime, bytes)
            }
            fn download<'a>(
                &'a mut self,
                source: &'a AuthorizedBlobSource,
                key: &'a str,
            ) -> RemoteFuture<'a, Vec<u8>> {
                self.started_downloads.borrow_mut().push(key.to_owned());
                self.inner.download(source, key)
            }
            fn delete<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                workspace_id: &'a str,
                key: &'a str,
            ) -> RemoteFuture<'a, BlobReceipt> {
                self.inner.delete(scope, workspace_id, key)
            }
        }

        let peer = RecordingPeer::default();
        let session = cloud(&peer);
        let port = TrackingHoldPort::default();
        port.inner.hold_downloads.set(true);
        for i in 0..4u8 {
            let bytes = vec![0xB0 + i; 64];
            let (_, key) = open_attachment(&session, &bytes);
            port.inner
                .inner
                .blobs
                .borrow_mut()
                .stored
                .insert(("ws-1".into(), key), bytes);
        }
        let store = Store::default();
        let mut queue = BlobSyncQueue::new();
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                None,
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 4);
        assert_eq!(port.started_downloads.borrow().len(), 4);

        // Enqueue both an urgent upload (held) and an urgent foreground download (held).
        port.inner.inner.hold.set(true);
        let up_key = add_blob(&session, b"one-turn-upload", false);
        let (fg_doc, fg_key) = open_attachment(&session, b"one-turn-fg");
        port.inner
            .inner
            .blobs
            .borrow_mut()
            .stored
            .insert(("ws-1".into(), fg_key.clone()), b"one-turn-fg".to_vec());

        // A single poll turn must preempt TWO background downloads and launch BOTH priority items.
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&fg_doc),
                || (Box::new(port.clone()), Box::new(store.clone())),
                Waker::noop(),
                1,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 4);
        assert_eq!(state(&session, &up_key), Some(BlobUploadState::Uploading));
        assert!(
            port.started_downloads.borrow().contains(&fg_key),
            "foreground download must start in the same turn as upload preemption"
        );
    }

    #[test]
    fn same_turn_error_severity_surfaces_revocation_and_account_deleted_over_other_errors() {
        for first in [
            RemoteError::TransientNetwork,
            RemoteError::RateLimited {
                retry_after_ms: Some(2_000),
            },
            RemoteError::QuotaExceeded,
            RemoteError::SessionExpired,
            RemoteError::ReadOnly,
        ] {
            for reverse in [false, true] {
                let session = cloud(&RecordingPeer::default());
                for i in 1..=4u8 {
                    add_blob(&session, &[i; 8], false);
                }
                let port = Shared::default();
                let mut errors = [first.clone(), RemoteError::PermissionRevoked];
                if reverse {
                    errors.reverse();
                }
                port.blobs.borrow_mut().errors.extend(errors);
                let mut queue = BlobSyncQueue::new();
                let report = queue
                    .poll_concurrent(
                        &session,
                        BlobSyncAccess::ReadWrite,
                        None,
                        || (Box::new(port.clone()), Box::new(Store::default())),
                        Waker::noop(),
                        1,
                    )
                    .unwrap()
                    .unwrap();
                let receipts = session.lock().unwrap().take_unrecorded_blob_receipts();
                assert_eq!(receipts.len(), 2);
                assert_eq!(report.stopped, Some(RemoteError::PermissionRevoked));
            }
        }

        // AccountDeleted (rank 5) outranks PermissionRevoked (rank 4) in both orders.
        for reverse in [false, true] {
            let session = cloud(&RecordingPeer::default());
            for i in 1..=4u8 {
                add_blob(&session, &[0x20 + i; 8], false);
            }
            let port = Shared::default();
            let mut errors = [RemoteError::PermissionRevoked, RemoteError::AccountDeleted];
            if reverse {
                errors.reverse();
            }
            port.blobs.borrow_mut().errors.extend(errors);
            let mut queue = BlobSyncQueue::new();
            let report = queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    None,
                    || (Box::new(port.clone()), Box::new(Store::default())),
                    Waker::noop(),
                    1,
                )
                .unwrap()
                .unwrap();
            let receipts = session.lock().unwrap().take_unrecorded_blob_receipts();
            assert_eq!(receipts.len(), 2);
            assert_eq!(report.stopped, Some(RemoteError::AccountDeleted));
        }
    }

    #[test]
    fn byte_and_slot_preemption_matrix_starts_priorities_in_one_turn_without_thrashing() {
        #[derive(Clone, Default)]
        struct Starts(Rc<RefCell<Vec<String>>>);
        impl LocalBlobReader for Starts {
            fn read_blob<'a>(
                &'a mut self,
                key: &'a str,
            ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
                self.0.borrow_mut().push(key.to_owned());
                Box::pin(async { None })
            }
        }

        for known in [true, false] {
            for (upload, foreground) in [(true, false), (false, true), (true, true)] {
                let session = cloud(&RecordingPeer::default());
                for i in 1..=4u8 {
                    if known {
                        open_attachment(&session, &[i; 8]);
                    } else {
                        open_image(&session, &[i; 8]);
                    }
                }
                let port = HoldAllPort::default();
                port.hold_downloads.set(true);
                port.inner.hold.set(true);
                let starts = Starts::default();
                let mut queue = BlobSyncQueue::new();
                let mut tick = |doc: Option<&str>, t| {
                    queue
                        .poll_concurrent(
                            &session,
                            BlobSyncAccess::ReadWrite,
                            doc,
                            || (Box::new(port.clone()), Box::new(starts.clone())),
                            Waker::noop(),
                            t,
                        )
                        .unwrap()
                };
                tick(None, 0);
                let initial = starts.0.borrow().len();
                assert_eq!(initial, if known { 4 } else { 2 });
                let up = upload.then(|| add_blob(&session, b"urgent-upload", false));
                let fg = foreground.then(|| open_image(&session, b"urgent-fg"));
                for t in 1..=3 {
                    tick(fg.as_ref().map(|(doc, _)| doc.as_str()), t);
                    if let Some(key) = &up {
                        assert_eq!(state(&session, key), Some(BlobUploadState::Uploading));
                    }
                    if let Some((_, key)) = &fg {
                        assert!(starts.0.borrow().contains(key));
                    }
                }
            }
        }

        // Anti-thrash: 1x8 MiB active foreground + 1x8 MiB active background + 15 MiB upload
        // cannot fit even after canceling the background download -> must cancel 0 items.
        let session = cloud(&RecordingPeer::default());
        let (fg_doc, _fg_key) = open_image(&session, b"active-fg-img");
        let (_bg_doc, _bg_key) = open_image(&session, b"active-bg-img");
        let port = HoldAllPort::default();
        port.hold_downloads.set(true);
        port.inner.hold.set(true);
        let starts = Starts::default();
        let mut queue = BlobSyncQueue::new();
        queue
            .poll_concurrent(
                &session,
                BlobSyncAccess::ReadWrite,
                Some(&fg_doc),
                || (Box::new(port.clone()), Box::new(starts.clone())),
                Waker::noop(),
                0,
            )
            .unwrap();
        assert_eq!(queue.active_transfer_count(), 2);
        assert_eq!(starts.0.borrow().len(), 2);

        let big_upload = vec![0xEEu8; 15 * 1024 * 1024];
        let up_key = add_blob(&session, &big_upload, false);
        for t in 1..=3 {
            queue
                .poll_concurrent(
                    &session,
                    BlobSyncAccess::ReadWrite,
                    Some(&fg_doc),
                    || (Box::new(port.clone()), Box::new(starts.clone())),
                    Waker::noop(),
                    t,
                )
                .unwrap();
        }
        assert_eq!(queue.active_transfer_count(), 2);
        assert_eq!(starts.0.borrow().len(), 2);
        assert_eq!(state(&session, &up_key), Some(BlobUploadState::Queued));
    }
}
