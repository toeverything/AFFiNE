//! Disk backend tests: commit log size, compaction, single-file snapshots, I/O failure,
//! torn writes, and workspace isolation.

use super::*;

fn fresh_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("affine-draft-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn file_len(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

#[test]
fn disk_edit_appends_one_draft_record_and_compaction_keeps_every_draft() {
    let dir = fresh_dir("append-compact");
    let mut store = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    let body = "x".repeat(1024);
    for idx in 0..1_000 {
        store
            .upsert_draft(format!("d{idx}"), "ws-1", None, "Title", body.as_str(), idx)
            .unwrap();
    }
    let snapshot_path = dir.join("composer-drafts.json");
    let log_path = dir.join("composer-drafts.log");
    assert!(
        file_len(&snapshot_path) > 0,
        "the log must have compacted into a snapshot"
    );

    // One edit appends one line in the size of one draft and leaves the snapshot unchanged.
    let snapshot_before = std::fs::read(&snapshot_path).unwrap();
    let log_before = file_len(&log_path);
    store
        .upsert_draft("d500", "ws-1", None, "Edited", body.as_str(), 5_000)
        .unwrap();
    let appended = file_len(&log_path) - log_before;
    assert!(
        (1_024..2_048).contains(&appended),
        "appended {appended} B for one 1 KiB draft"
    );
    assert_eq!(std::fs::read(&snapshot_path).unwrap(), snapshot_before);

    // Enough edits to pass the snapshot size compact the log, and no draft is lost.
    for round in 0..1_500 {
        store
            .upsert_draft(
                format!("d{}", round % 1_000),
                "ws-1",
                None,
                "Round",
                body.as_str(),
                6_000 + round,
            )
            .unwrap();
    }
    assert!(file_len(&log_path) <= file_len(&snapshot_path));
    let reopened = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(reopened.draft_count(), 1_000);
    assert_eq!(reopened.state, store.state);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_backend_reads_single_file_snapshot_and_keeps_it_through_edits() {
    let dir = fresh_dir("single-file");
    std::fs::create_dir_all(dir.join("blobs")).unwrap();
    let payload = b"legacy-attachment".to_vec();
    let hash = ContentHash::of_bytes(&payload);
    std::fs::write(dir.join("blobs").join(hash.as_str()), &payload).unwrap();
    let draft = |id: &str, hashes: Vec<ContentHash>| ComposerDraft {
        draft_id: id.into(),
        workspace_id: "ws-1".into(),
        target_doc_id: Some("doc-1".into()),
        title: format!("Title {id}"),
        body_markdown: format!("Body {id}"),
        attachment_hashes: hashes,
        created_at_ms: 10,
        updated_at_ms: 20,
        imported_from: None,
    };
    let legacy = DraftStoreSnapshot {
        namespace: dir.to_string_lossy().into_owned(),
        drafts: [
            ("a".to_string(), draft("a", vec![hash.clone()])),
            ("b".to_string(), draft("b", vec![hash.clone()])),
        ]
        .into(),
        attachments: [(
            hash.clone(),
            AttachmentMeta {
                hash: hash.clone(),
                mime_type: "image/png".into(),
                filename: "legacy.png".into(),
                byte_len: payload.len(),
                ref_count: 2,
            },
        )]
        .into(),
        imported_sources: ["web-desktop:origin::k1".to_string()].into(),
    };
    std::fs::write(
        dir.join("composer-drafts.json"),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();

    let mut store = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(store.state, legacy);
    store
        .upsert_draft("a", "ws-1", None, "Edited", "Edited body", 30)
        .unwrap();
    assert_eq!(store.delete_draft("b").unwrap(), 0);

    let reopened = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(reopened.state, store.state);
    assert_eq!(reopened.get_draft("a").unwrap().title, "Edited");
    assert_eq!(
        reopened.get_draft("a").unwrap().attachment_hashes,
        vec![hash.clone()]
    );
    assert!(reopened.get_draft("b").is_none());
    assert_eq!(reopened.attachment_meta(&hash).unwrap().ref_count, 1);
    assert_eq!(reopened.read_attachment(&hash).unwrap(), payload);
    assert!(
        reopened
            .state
            .imported_sources
            .contains("web-desktop:origin::k1")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_log_io_failure_and_torn_tail_never_diverge_from_memory() {
    let dir = fresh_dir("io-failure");
    let mut store = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    store
        .upsert_draft("d1", "ws-1", None, "Draft 1", "Body 1", 100)
        .unwrap();
    let payload = b"only-d1";
    let (hash, _) = store
        .attach_bytes("d1", "a.png", "image/png", payload, 110)
        .unwrap();
    let before = store.state.clone();

    // A directory in place of the log makes every append fail with an I/O error.
    let log_path = dir.join("composer-drafts.log");
    let log_bytes = std::fs::read(&log_path).unwrap();
    std::fs::remove_file(&log_path).unwrap();
    std::fs::create_dir(&log_path).unwrap();
    assert!(
        store
            .upsert_draft("d1", "ws-1", None, "Lost", "Lost", 200)
            .is_err()
    );
    assert!(store.delete_draft("d1").is_err());
    assert_eq!(store.state, before);
    assert_eq!(store.read_attachment(&hash).unwrap(), payload);
    std::fs::remove_dir(&log_path).unwrap();
    std::fs::write(&log_path, &log_bytes).unwrap();
    let reopened = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(reopened.state, before);

    // A torn line from an interrupted append is skipped, and later commits still load.
    let mut torn = log_bytes;
    torn.extend_from_slice(b"\n{\"drafts\":{\"d1\":{\"draftId\":\"d1\",\"title\":\"Tor");
    std::fs::write(&log_path, &torn).unwrap();
    let mut store = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(store.state, before);
    store
        .upsert_draft("d2", "ws-1", None, "Draft 2", "Body 2", 300)
        .unwrap();
    let reopened = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(reopened.state, store.state);
    assert_eq!(reopened.draft_count(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_workspace_namespaces_never_share_drafts_or_attachments() {
    let root = fresh_dir("namespaces");
    let open = |ws: &str| {
        validate_workspace_segment(ws).unwrap();
        ComposerDraftStore::open(DiskDraftBackend::open(root.join(ws)).unwrap()).unwrap()
    };
    let mut ws_a = open("ws-a");
    let mut ws_b = open("ws-b");
    let payload = b"same-bytes-in-both";
    for (store, title) in [(&mut ws_a, "A"), (&mut ws_b, "B")] {
        store
            .upsert_draft("shared-id", "ws", None, title, title, 100)
            .unwrap();
        store
            .attach_bytes("shared-id", "f.png", "image/png", payload, 110)
            .unwrap();
    }
    let hash = ContentHash::of_bytes(payload);
    assert_eq!(ws_a.delete_draft("shared-id").unwrap(), 1);

    let ws_a = open("ws-a");
    let ws_b = open("ws-b");
    assert_eq!(ws_a.draft_count(), 0);
    assert!(ws_a.read_attachment(&hash).is_err());
    assert_eq!(ws_b.get_draft("shared-id").unwrap().title, "B");
    assert_eq!(ws_b.attachment_meta(&hash).unwrap().ref_count, 1);
    assert_eq!(ws_b.read_attachment(&hash).unwrap(), payload);

    let _ = std::fs::remove_dir_all(&root);
}
