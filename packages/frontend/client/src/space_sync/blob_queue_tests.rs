use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::Waker,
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
