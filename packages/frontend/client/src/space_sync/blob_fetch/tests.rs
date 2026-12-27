use std::{collections::BTreeMap, sync::Arc};

use super::*;
use crate::{
    blob_ingest::{BlobUploadState, IngestedBlobRecord},
    session::WorkspaceSession,
};
use crate::{
    blob_ingest::{PickedMediaInput, prepare_ingested_blob},
    space_sync::blob_prewarm::{BlobPrewarmBudget, LocalBlobBatchOutcome, LocalBlobBatchReader},
};

fn record(key: &str, state: BlobUploadState) -> (IngestedBlobRecord, Arc<Vec<u8>>) {
    let input = PickedMediaInput {
        filename: "a.bin".into(),
        mime_type: "application/octet-stream".into(),
        bytes: key.as_bytes().to_vec(),
        dimensions: None,
        caption: String::new(),
    };
    let mut record = prepare_ingested_blob(&input, 0).unwrap();
    record.key = key.into();
    record.upload_state = state;
    (record, Arc::new(key.as_bytes().to_vec()))
}

#[test]
fn the_two_sources_derive_uploads_and_downloads_without_overwriting_each_other() {
    let local: BTreeMap<_, _> = [
        ("mine-queued", BlobUploadState::Queued),
        ("mine-failed", BlobUploadState::Failed),
        ("mine-done", BlobUploadState::Uploaded),
    ]
    .into_iter()
    .map(|(key, state)| (key.to_owned(), record(key, state)))
    .collect();
    let fetched: BTreeMap<_, _> = [("theirs".to_owned(), Arc::new(vec![1]))].into();
    let refs: BTreeMap<_, _> = [
        (
            "doc-b".to_owned(),
            (
                1,
                ["missing", "mine-done", "theirs"].map(String::from).into(),
            ),
        ),
        (
            "doc-a".to_owned(),
            (1, ["missing", "other"].map(String::from).into()),
        ),
    ]
    .into();
    assert_eq!(blobs_to_upload(&local), ["mine-failed", "mine-queued"]);
    assert_eq!(
        blobs_to_download(&refs, &local, &fetched),
        BTreeMap::from([
            ("missing".to_owned(), "doc-a".to_owned()),
            ("other".to_owned(), "doc-a".to_owned()),
        ])
    );
}

#[test]
fn lru_evicts_only_clean_unpinned_entries_bumps_revision_and_never_marks_failed() {
    use affine_store::blob::compute_blob_key;

    use crate::{HostKind, test_ports::RecordingPeer};

    let peer = RecordingPeer::default();
    let mut session = WorkspaceSession::new(
        "ws-1",
        "alice",
        7,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        0,
    )
    .unwrap();
    session.bind_document_peer(Box::new(peer.handle())).unwrap();

    let make = |tag: u8, len: usize| {
        let bytes = vec![tag; len];
        let key = compute_blob_key(&bytes);
        (key, bytes)
    };
    let (clean_old, bytes_old) = make(1, 64);
    let (clean_new, bytes_new) = make(2, 64);
    let (pinned, bytes_pinned) = make(3, 64);
    let (unpersisted, bytes_unpersisted) = make(4, 64);
    let (upload_src, bytes_upload) = make(5, 64);

    session.set_fetched_blob_budget(1024);
    assert!(session.store_fetched_blob(&clean_old, bytes_old, false));
    assert!(session.store_fetched_blob(&clean_new, bytes_new, false));
    assert!(session.store_fetched_blob(&pinned, bytes_pinned, false));
    assert!(session.store_fetched_blob(&unpersisted, bytes_unpersisted, true));
    session
        .queue_editor_blob(
            &upload_src,
            Arc::new(bytes_upload),
            "application/octet-stream",
            10,
        )
        .unwrap();
    session.set_pinned_blob_keys([pinned.clone()]);

    // Budget of 192 bytes: pinned (64) + unpersisted (64) + clean_new (64) = 192;
    // clean_old must be evicted first, protected entries stay untouched.
    let rev_before = session.fetched_blob_revision();
    let evicted = session.set_fetched_blob_budget(192);
    assert_eq!(evicted, vec![clean_old.clone()]);
    assert!(session.fetched_blob_revision() > rev_before);
    assert!(session.displayable_blob(&clean_old).is_none());
    assert!(session.displayable_blob(&clean_new).is_some());
    assert!(session.displayable_blob(&pinned).is_some());
    assert!(session.displayable_blob(&unpersisted).is_some());
    assert!(session.displayable_blob(&upload_src).is_some());
    assert!(!session.failed_blobs().contains(&clean_old));
}

#[test]
fn web_two_phase_blob_writes_protect_in_flight_and_recover_on_idb_failure() {
    use affine_store::blob::compute_blob_key;

    use crate::{HostKind, test_ports::RecordingPeer};

    let peer = RecordingPeer::default();
    let mut session = WorkspaceSession::new(
        "ws-1",
        "alice",
        7,
        HostKind::Web,
        "affine-cloud",
        "https://app.affine.pro",
        0,
    )
    .unwrap();
    session.bind_document_peer(Box::new(peer.handle())).unwrap();
    session.set_fetched_blob_budget(64);

    let local_bytes = vec![7u8; 48];
    let local_key = compute_blob_key(&local_bytes);
    session
        .queue_editor_blob(&local_key, Arc::new(local_bytes), "image/png", 1)
        .unwrap();
    session.record_blob_receipt(&local_key, 2);

    let fetched_bytes = vec![9u8; 80];
    let fetched_key = compute_blob_key(&fetched_bytes);
    assert!(session.store_fetched_blob(&fetched_key, fetched_bytes, true));

    let batch = session.begin_blob_writes();
    assert_eq!(batch.local_blobs.len(), 1);
    assert_eq!(batch.fetched_blobs.len(), 1);
    assert_eq!(batch.receipts.len(), 1);
    // Still protected while IDB commit is in flight, even over the 64-byte LRU budget.
    assert!(session.has_pending_blob_writes());
    assert!(session.set_fetched_blob_budget(32).is_empty());
    assert!(session.displayable_blob(&fetched_key).is_some());

    // Simulate IDB failure: rollback requeues every item cleanly for retry.
    session.rollback_blob_writes(&batch);
    assert!(session.has_pending_blob_writes());
    let retry = session.begin_blob_writes();
    assert_eq!(retry.local_blobs.len(), 1);
    assert_eq!(retry.fetched_blobs.len(), 1);
    assert_eq!(retry.receipts.len(), 1);

    // Simulate IDB commit success: protection clears and LRU can now evict.
    session.confirm_blob_writes(&retry);
    assert!(!session.has_pending_blob_writes());
    assert!(session.displayable_blob(&fetched_key).is_none());
    assert!(!session.failed_blobs().contains(&fetched_key));
}

#[test]
fn prewarm_local_blobs_dedups_by_scope_and_enforces_byte_and_timeout_guardrails() {
    use affine_store::blob::compute_blob_key;

    use crate::{HostKind, test_ports::RecordingPeer};

    struct FakeBatchReader {
        store: BTreeMap<String, Vec<u8>>,
        timed_out: bool,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl LocalBlobBatchReader for FakeBatchReader {
        fn read_blobs_batch(
            &self,
            keys: &[String],
            _budget: &BlobPrewarmBudget,
        ) -> LocalBlobBatchOutcome {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.timed_out {
                return LocalBlobBatchOutcome {
                    blobs: BTreeMap::new(),
                    timed_out: true,
                };
            }
            let blobs = keys
                .iter()
                .filter_map(|k| self.store.get(k).map(|v| (k.clone(), v.clone())))
                .collect();
            LocalBlobBatchOutcome {
                blobs,
                timed_out: false,
            }
        }
    }

    let peer = RecordingPeer::default();
    let mut session = WorkspaceSession::new(
        "ws-1",
        "alice",
        7,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        0,
    )
    .unwrap();
    session.bind_document_peer(Box::new(peer.handle())).unwrap();

    let small_a = vec![1u8; 32];
    let small_b = vec![2u8; 32];
    let large = vec![3u8; 128];
    let key_a = compute_blob_key(&small_a);
    let key_b = compute_blob_key(&small_b);
    let key_large = compute_blob_key(&large);
    let reader = Arc::new(FakeBatchReader {
        store: BTreeMap::from([
            (key_a.clone(), small_a.clone()),
            (key_b.clone(), small_b.clone()),
            (key_large.clone(), large.clone()),
        ]),
        timed_out: false,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    session.set_local_blob_batch_reader(reader.clone());

    // Wrong workspace returns nothing and performs 0 reads.
    let wrong_ws = session.prewarm_local_blobs_for_workspace(
        "ws-other",
        std::slice::from_ref(&key_a),
        &BlobPrewarmBudget::default(),
    );
    assert!(wrong_ws.loaded.is_empty());
    assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Tight budget loads small_a (32B), defers small_b (total>48B) and large (>64B), in 1 batch call.
    let budget = BlobPrewarmBudget {
        max_total_bytes: 48,
        max_single_blob_bytes: 64,
        max_items: 8,
        max_elapsed_ms: 16,
    };
    let keys = vec![
        key_a.clone(),
        key_a.clone(),
        key_large.clone(),
        key_b.clone(),
    ];
    let res = session.prewarm_local_blobs_for_workspace("ws-1", &keys, &budget);
    assert!(!res.timed_out);
    assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(res.loaded.contains_key(&key_a));
    assert!(!res.loaded.contains_key(&key_large));
    assert!(res.deferred.contains(&key_large));
    assert!(res.deferred.contains(&key_b));

    // Timed-out reader returns immediately without blocking and defers missing keys.
    let slow_reader = Arc::new(FakeBatchReader {
        store: BTreeMap::new(),
        timed_out: true,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    session.set_local_blob_batch_reader(slow_reader);
    let slow =
        session.prewarm_local_blobs_for_workspace("ws-1", std::slice::from_ref(&key_b), &budget);
    assert!(slow.timed_out);
    assert!(slow.loaded.is_empty());
    assert_eq!(slow.deferred, vec![key_b]);
}
