use super::*;

#[test]
fn rejects_collaborative_workspace_db_paths_for_physical_isolation() {
    for forbidden in [
        "/tmp/affine/ws-123.db",
        "ws-abc.db",
        "/Users/me/workspaces/ws-1/storage.db",
        "relative/path/space.db/drafts",
        "   ",
    ] {
        let err = ComposerDraftStore::in_memory(forbidden)
            .err()
            .expect("must reject collaborative workspace DB path");
        assert!(matches!(err, DraftStoreError::WorkspaceDbCollision(_)));
    }

    let ok = ComposerDraftStore::in_memory("local://composer-drafts-isolated")
        .expect("isolated namespace allowed");
    assert_eq!(ok.namespace(), "local://composer-drafts-isolated");
}

#[test]
fn sha256_attachment_dedup_and_refcount_gc_lifecycle() {
    let mut store = ComposerDraftStore::in_memory("local://drafts").unwrap();
    store
        .upsert_draft("d1", "ws-1", Some("doc-1".into()), "Draft 1", "Body 1", 100)
        .unwrap();
    store
        .upsert_draft("d2", "ws-1", Some("doc-2".into()), "Draft 2", "Body 2", 200)
        .unwrap();

    let payload = b"identical-image-payload-bytes";
    let (h1, dedup1) = store
        .attach_bytes("d1", "a.png", "image/png", payload, 110)
        .unwrap();
    let (h2, dedup2) = store
        .attach_bytes("d2", "b.png", "image/png", payload, 210)
        .unwrap();

    assert_eq!(h1, h2);
    assert!(!dedup1);
    assert!(dedup2);
    assert_eq!(store.attachment_count(), 1);
    assert_eq!(store.backend().blob_count(), 1);
    assert_eq!(store.attachment_meta(&h1).unwrap().ref_count, 2);
    assert_eq!(store.read_attachment(&h1).unwrap(), payload);

    // Deleting d1 decrements refcount to 1, blob survives.
    let reclaimed1 = store.delete_draft("d1").unwrap();
    assert_eq!(reclaimed1, 0);
    assert_eq!(store.attachment_meta(&h1).unwrap().ref_count, 1);
    assert_eq!(store.backend().blob_count(), 1);

    // Deleting d2 drops refcount to 0 and GC reclaims the blob.
    let reclaimed2 = store.delete_draft("d2").unwrap();
    assert_eq!(reclaimed2, 1);
    assert_eq!(store.attachment_count(), 0);
    assert_eq!(store.backend().blob_count(), 0);
}

#[test]
fn one_way_web_and_electron_importers_are_idempotent() {
    let mut store = ComposerDraftStore::in_memory("local://drafts").unwrap();
    let shared_blob = b"shared-diagram-png".to_vec();

    let web_importer = WebDesktopLegacyDraftImporter::new(
        "https://app.affine.pro",
        vec![LegacyDraftRecord {
            source_key: "web-1".into(),
            workspace_id: "ws-1".into(),
            target_doc_id: None,
            title: "Web Draft".into(),
            body_markdown: "Hello from web".into(),
            created_at_ms: 1000,
            updated_at_ms: 1200,
            attachments: vec![LegacyDraftAttachment {
                filename: "arch.png".into(),
                mime_type: "image/png".into(),
                bytes: shared_blob.clone(),
            }],
        }],
    );

    let r1 = store.import_one_way(&web_importer).unwrap();
    assert_eq!(r1.imported_drafts, 1);
    assert_eq!(r1.stored_attachments, 1);
    assert_eq!(r1.skipped_already_imported, 0);

    // Re-running web importer is a strict no-op.
    let r2 = store.import_one_way(&web_importer).unwrap();
    assert_eq!(r2.imported_drafts, 0);
    assert_eq!(r2.skipped_already_imported, 1);
    assert_eq!(store.draft_count(), 1);

    // Electron dual-source merges primary + secondary (keeping newer updated_at_ms) and dedups blob.
    let electron_importer = ElectronDualSourceDraftImporter::new(
        "default",
        vec![LegacyDraftRecord {
            source_key: "elec-1".into(),
            workspace_id: "ws-1".into(),
            target_doc_id: Some("doc-arch".into()),
            title: "Older Title".into(),
            body_markdown: "Old".into(),
            created_at_ms: 2000,
            updated_at_ms: 2100,
            attachments: vec![],
        }],
        vec![LegacyDraftRecord {
            source_key: "elec-1".into(),
            workspace_id: "ws-1".into(),
            target_doc_id: Some("doc-arch".into()),
            title: "Newer Electron Draft".into(),
            body_markdown: "Updated body".into(),
            created_at_ms: 2000,
            updated_at_ms: 2500,
            attachments: vec![LegacyDraftAttachment {
                filename: "arch-copy.png".into(),
                mime_type: "image/png".into(),
                bytes: shared_blob.clone(),
            }],
        }],
    );

    let r3 = store.import_one_way(&electron_importer).unwrap();
    assert_eq!(r3.imported_drafts, 1);
    assert_eq!(r3.deduplicated_attachments, 1);
    assert_eq!(r3.stored_attachments, 0);
    assert_eq!(store.draft_count(), 2);
    assert_eq!(store.attachment_count(), 1);
    let hash = ContentHash::of_bytes(&shared_blob);
    assert_eq!(store.attachment_meta(&hash).unwrap().ref_count, 2);

    // Re-running Electron importer is also strictly idempotent.
    let r4 = store.import_one_way(&electron_importer).unwrap();
    assert_eq!(r4.imported_drafts, 0);
    assert_eq!(r4.skipped_already_imported, 1);
    assert_eq!(store.attachment_meta(&hash).unwrap().ref_count, 2);
}

#[test]
fn rejects_path_traversal_hashes_and_all_collaborative_db_suffixes() {
    for bad in [
        "../../etc/passwd",
        "../blobs/secret",
        "a/b",
        "a\\b",
        "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
        "short",
        "",
    ] {
        assert!(
            ContentHash::parse(bad).is_err(),
            "expected ContentHash::parse to reject `{bad}`"
        );
        let json = format!("\"{}\"", bad.replace('\\', "\\\\"));
        assert!(
            serde_json::from_str::<ContentHash>(&json).is_err(),
            "expected serde Deserialize to reject `{bad}`"
        );
    }

    let valid = ContentHash::of_bytes(b"safe-payload");
    assert!(ContentHash::parse(valid.as_str()).is_ok());

    for bad_ns in [
        "/tmp/space.db",
        "/tmp/space.affine",
        "/tmp/space.sqlite",
        "/tmp/space.sqlite3",
        "/tmp/space.db-wal",
        "/tmp/space.db-shm",
        "/tmp/space.affine/drafts",
        "/tmp/space.sqlite3\\drafts",
    ] {
        assert!(
            validate_isolated_namespace(bad_ns).is_err(),
            "expected validate_isolated_namespace to reject `{bad_ns}`"
        );
    }
    assert!(validate_isolated_namespace("local://affine-desktop-composer-drafts").is_ok());
}

#[test]
fn delete_draft_snapshot_failure_rolls_back_state_and_preserves_blobs() {
    #[derive(Clone, Debug)]
    struct FaultySnapshotBackend {
        inner: MemoryDraftBackend,
        fail_next_save: bool,
    }

    impl DraftStorageBackend for FaultySnapshotBackend {
        fn namespace(&self) -> &str {
            self.inner.namespace()
        }

        fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            self.inner.load_snapshot()
        }

        fn commit(
            &mut self,
            delta: &DraftStoreDelta,
        ) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            if self.fail_next_save {
                self.fail_next_save = false;
                return Err(DraftStoreError::Backend("simulated disk full".into()));
            }
            self.inner.commit(delta)
        }

        fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
            self.inner.put_blob(hash, bytes)
        }

        fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
            self.inner.get_blob(hash)
        }

        fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
            self.inner.delete_blob(hash)
        }
    }

    let backend = FaultySnapshotBackend {
        inner: MemoryDraftBackend::new("local://fault-test-drafts").unwrap(),
        fail_next_save: false,
    };
    let mut store = ComposerDraftStore::open(backend).unwrap();
    store
        .upsert_draft("d1", "ws-1", None, "Draft 1", "Body 1", 100)
        .unwrap();
    store
        .upsert_draft("d2", "ws-1", None, "Draft 2", "Body 2", 200)
        .unwrap();

    let only_d1_bytes = b"exclusive-to-d1";
    let shared_bytes = b"shared-between-d1-and-d2";
    let (h_only, _) = store
        .attach_bytes("d1", "only.png", "image/png", only_d1_bytes, 110)
        .unwrap();
    let (h_shared, _) = store
        .attach_bytes("d1", "shared.png", "image/png", shared_bytes, 120)
        .unwrap();
    store
        .attach_bytes("d2", "shared.png", "image/png", shared_bytes, 210)
        .unwrap();

    store.backend.fail_next_save = true;
    let err = store.delete_draft("d1").unwrap_err();
    assert!(matches!(err, DraftStoreError::Backend(_)));

    // In-memory state and underlying blobs must remain completely intact!
    assert!(store.get_draft("d1").is_some());
    assert_eq!(store.attachment_meta(&h_only).unwrap().ref_count, 1);
    assert_eq!(store.attachment_meta(&h_shared).unwrap().ref_count, 2);
    assert_eq!(store.read_attachment(&h_only).unwrap(), only_d1_bytes);
    assert_eq!(store.read_attachment(&h_shared).unwrap(), shared_bytes);

    // Reopening from persisted backend snapshot also retains d1 and both blobs!
    let reopened = ComposerDraftStore::open(store.backend.clone()).unwrap();
    assert!(reopened.get_draft("d1").is_some());
    assert_eq!(reopened.read_attachment(&h_only).unwrap(), only_d1_bytes);
    assert_eq!(reopened.read_attachment(&h_shared).unwrap(), shared_bytes);

    // Subsequent healthy delete succeeds and reclaims only h_only while preserving h_shared.
    let reclaimed = store.delete_draft("d1").unwrap();
    assert_eq!(reclaimed, 1);
    assert!(store.get_draft("d1").is_none());
    assert!(store.attachment_meta(&h_only).is_none());
    assert_eq!(store.read_attachment(&h_shared).unwrap(), shared_bytes);
}

#[test]
fn gc_second_snapshot_failure_reopen_reattaches_and_restores_missing_blob() {
    #[derive(Clone, Debug)]
    struct CountdownSaveFailBackend {
        inner: MemoryDraftBackend,
        fail_on_save_countdown: Option<usize>,
    }

    impl DraftStorageBackend for CountdownSaveFailBackend {
        fn namespace(&self) -> &str {
            self.inner.namespace()
        }

        fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            self.inner.load_snapshot()
        }

        fn commit(
            &mut self,
            delta: &DraftStoreDelta,
        ) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            if let Some(remaining) = self.fail_on_save_countdown.as_mut() {
                if *remaining == 0 {
                    self.fail_on_save_countdown = None;
                    return Err(DraftStoreError::Backend(
                        "simulated second snapshot failure after blob GC".into(),
                    ));
                }
                *remaining -= 1;
            }
            self.inner.commit(delta)
        }

        fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
            self.inner.put_blob(hash, bytes)
        }

        fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
            self.inner.get_blob(hash)
        }

        fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
            self.inner.delete_blob(hash)
        }
    }

    let backend = CountdownSaveFailBackend {
        inner: MemoryDraftBackend::new("local://gc-second-save-fault").unwrap(),
        fail_on_save_countdown: None,
    };
    let mut store = ComposerDraftStore::open(backend).unwrap();
    store
        .upsert_draft("d1", "ws-1", None, "Draft 1", "Body 1", 100)
        .unwrap();
    store
        .upsert_draft("d2", "ws-1", None, "Draft 2", "Body 2", 200)
        .unwrap();

    let payload = b"reattached-after-interrupted-gc";
    let (hash, first_dedup) = store
        .attach_bytes("d1", "doc.pdf", "application/pdf", payload, 110)
        .unwrap();
    assert!(!first_dedup);

    // Allow save_snapshot #1 (removing d1, setting ref_count = 0) to succeed,
    // let delete_blob(&hash) delete the blob, and fail save_snapshot #2 inside GC.
    store.backend.fail_on_save_countdown = Some(1);
    let err = store.delete_draft("d1").unwrap_err();
    assert!(matches!(err, DraftStoreError::Backend(_)));
    assert!(store.backend().get_blob(&hash).unwrap().is_none());

    // Reopen from persisted snapshot #1: stale metadata with ref_count == 0 is still present
    // while the underlying blob is absent.
    let mut reopened = ComposerDraftStore::open(store.backend().clone()).unwrap();
    assert_eq!(reopened.attachment_meta(&hash).unwrap().ref_count, 0);
    assert!(reopened.read_attachment(&hash).is_err());

    // Re-attaching the exact same bytes to another draft must restore the missing blob!
    let (reattached_hash, was_dedup) = reopened
        .attach_bytes("d2", "restored.pdf", "application/pdf", payload, 300)
        .unwrap();
    assert_eq!(reattached_hash, hash);
    assert!(!was_dedup);
    assert_eq!(reopened.attachment_meta(&hash).unwrap().ref_count, 1);
    assert_eq!(
        reopened.attachment_meta(&hash).unwrap().filename,
        "restored.pdf"
    );
    assert_eq!(reopened.read_attachment(&hash).unwrap(), payload);

    // Persisted snapshot + restored blob survive another clean reopen.
    let reopened_again = ComposerDraftStore::open(reopened.backend().clone()).unwrap();
    assert_eq!(reopened_again.attachment_meta(&hash).unwrap().ref_count, 1);
    assert_eq!(reopened_again.read_attachment(&hash).unwrap(), payload);
}

#[test]
fn import_one_way_rolls_back_on_second_blob_or_snapshot_failure_and_retries_cleanly() {
    #[derive(Clone, Debug)]
    struct ImportFaultBackend {
        inner: MemoryDraftBackend,
        fail_on_put_call: Option<usize>,
        fail_next_save: bool,
    }

    impl DraftStorageBackend for ImportFaultBackend {
        fn namespace(&self) -> &str {
            self.inner.namespace()
        }

        fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            self.inner.load_snapshot()
        }

        fn commit(
            &mut self,
            delta: &DraftStoreDelta,
        ) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
            if self.fail_next_save {
                self.fail_next_save = false;
                return Err(DraftStoreError::Backend(
                    "simulated final import snapshot failure".into(),
                ));
            }
            self.inner.commit(delta)
        }

        fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
            if let Some(remaining) = self.fail_on_put_call.as_mut() {
                if *remaining == 0 {
                    self.fail_on_put_call = None;
                    return Err(DraftStoreError::Backend(
                        "simulated second attachment put_blob failure".into(),
                    ));
                }
                *remaining -= 1;
            }
            self.inner.put_blob(hash, bytes)
        }

        fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
            self.inner.get_blob(hash)
        }

        fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
            self.inner.delete_blob(hash)
        }
    }

    struct StaticSource(Vec<LegacyDraftRecord>);

    impl DraftImportSource for StaticSource {
        fn origin_id(&self) -> &str {
            "web-origin:https://app.affine.pro"
        }

        fn collect_drafts(&self) -> DraftStoreResult<Vec<LegacyDraftRecord>> {
            Ok(self.0.clone())
        }
    }

    let bytes_a = b"attachment-alpha-bytes".to_vec();
    let bytes_b = b"attachment-bravo-bytes".to_vec();
    let hash_a = ContentHash::of_bytes(&bytes_a);
    let hash_b = ContentHash::of_bytes(&bytes_b);
    let source = StaticSource(vec![LegacyDraftRecord {
        source_key: "legacy-1".into(),
        workspace_id: "ws-1".into(),
        target_doc_id: None,
        title: "Imported Draft".into(),
        body_markdown: "Imported body".into(),
        created_at_ms: 100,
        updated_at_ms: 120,
        attachments: vec![
            importers::LegacyDraftAttachment {
                filename: "alpha.png".into(),
                mime_type: "image/png".into(),
                bytes: bytes_a.clone(),
            },
            importers::LegacyDraftAttachment {
                filename: "bravo.png".into(),
                mime_type: "image/png".into(),
                bytes: bytes_b.clone(),
            },
        ],
    }]);

    let backend = ImportFaultBackend {
        inner: MemoryDraftBackend::new("local://import-fault-test").unwrap(),
        fail_on_put_call: Some(1),
        fail_next_save: false,
    };
    let mut store = ComposerDraftStore::open(backend).unwrap();

    // 1. Fail on 2nd attachment (`bravo.png`): neither `alpha.png` ref_count nor draft state leaks.
    let err = store.import_one_way(&source).unwrap_err();
    assert!(matches!(err, DraftStoreError::Backend(_)));
    assert_eq!(store.draft_count(), 0);
    assert_eq!(store.attachment_count(), 0);
    assert!(store.state.imported_sources.is_empty());
    assert!(store.backend().get_blob(&hash_a).unwrap().is_none());

    // 2. Fail on final `save_snapshot`: in-memory state still retains zero committed drafts/fingerprints.
    store.backend.fail_next_save = true;
    let err2 = store.import_one_way(&source).unwrap_err();
    assert!(matches!(err2, DraftStoreError::Backend(_)));
    assert_eq!(store.draft_count(), 0);
    assert_eq!(store.attachment_count(), 0);
    assert!(store.state.imported_sources.is_empty());
    assert!(store.backend().get_blob(&hash_a).unwrap().is_none());
    assert!(store.backend().get_blob(&hash_b).unwrap().is_none());

    // 3. Retry on the exact same `store`: succeeds with ref_count == 1 for both A and B.
    let report = store.import_one_way(&source).unwrap();
    assert_eq!(report.imported_drafts, 1);
    assert_eq!(report.stored_attachments, 2);
    assert_eq!(report.deduplicated_attachments, 0);
    assert_eq!(store.attachment_meta(&hash_a).unwrap().ref_count, 1);
    assert_eq!(store.attachment_meta(&hash_b).unwrap().ref_count, 1);
    assert_eq!(store.read_attachment(&hash_a).unwrap(), bytes_a);
    assert_eq!(store.read_attachment(&hash_b).unwrap(), bytes_b);

    // 4. Deleting the imported draft reclaims BOTH blobs cleanly (zero leaked ref_count).
    let imported_id = store.list_drafts()[0].draft_id.clone();
    let reclaimed = store.delete_draft(&imported_id).unwrap();
    assert_eq!(reclaimed, 2);
    assert_eq!(store.attachment_count(), 0);
    assert!(store.backend().get_blob(&hash_a).unwrap().is_none());
    assert!(store.backend().get_blob(&hash_b).unwrap().is_none());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn disk_backend_atomic_sync_and_corrupt_blob_sha256_healing() {
    let dir = std::env::temp_dir().join(format!("affine-draft-disk-heal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let backend = DiskDraftBackend::open(&dir).unwrap();
    let mut store = ComposerDraftStore::open(backend).unwrap();
    store
        .upsert_draft("d1", "ws-1", None, "Draft", "Body", 100)
        .unwrap();
    let payload = b"verified-sha256-attachment-bytes";
    let (hash, _) = store
        .attach_bytes("d1", "spec.pdf", "application/pdf", payload, 110)
        .unwrap();
    assert_eq!(store.read_attachment(&hash).unwrap(), payload);

    // Corrupt the on-disk blob file: get_blob detects SHA-256 mismatch, quarantines/removes it,
    // and re-attaching heals the valid bytes atomically via .tmp + sync_all + rename.
    let blob_file = dir.join("blobs").join(hash.as_str());
    std::fs::write(&blob_file, b"truncated-corrupt-partial").unwrap();
    assert!(store.read_attachment(&hash).is_err());
    assert!(
        !blob_file.exists(),
        "corrupt blob must be evicted on SHA-256 mismatch"
    );

    let (_, dedup_after_corrupt) = store
        .attach_bytes("d1", "spec.pdf", "application/pdf", payload, 120)
        .unwrap();
    assert!(
        !dedup_after_corrupt,
        "evicted corrupt blob must be rewritten cleanly"
    );
    assert_eq!(store.read_attachment(&hash).unwrap(), payload);

    // Independent handles append to the same log.
    let handles: Vec<_> = (0..8)
        .map(|idx| {
            let dir_clone = dir.clone();
            std::thread::spawn(move || {
                let b = DiskDraftBackend::open(&dir_clone).unwrap();
                let mut s = ComposerDraftStore::open(b).unwrap();
                s.upsert_draft(
                    format!("concurrent-{idx}"),
                    "ws-1",
                    None,
                    format!("Title {idx}"),
                    "Body".repeat(64),
                    200 + idx,
                )
                .unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let reopened = ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    assert_eq!(reopened.draft_count(), 9);
    for idx in 0..8 {
        assert!(reopened.get_draft(&format!("concurrent-{idx}")).is_some());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn disk_compaction_preserves_peer_drafts_and_refreshes_the_writer() {
    let dir = std::env::temp_dir().join(format!("affine-draft-peer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = || ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
    let log_path = dir.join("composer-drafts.log");

    let mut writer = open();
    let mut peer = open();
    peer.upsert_draft("peer", "ws", None, "Peer", "Kept", 1)
        .unwrap();
    writer
        .upsert_draft("mine", "ws", None, "Mine", "Body", 2)
        .unwrap();
    let before = open();
    assert!(before.get_draft("peer").is_some());
    assert!(before.get_draft("mine").is_some());
    assert!(std::fs::metadata(&log_path).unwrap().len() > 0);

    // Leave a torn record before the write that compacts the log.
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log_path)
        .unwrap()
        .write_all(b"\n{\"drafts\":")
        .unwrap();
    writer
        .upsert_draft("mine", "ws", None, "Mine", "x".repeat(300_000), 3)
        .unwrap();
    assert!(writer.get_draft("peer").is_some());
    assert_eq!(writer.state, open().state);
    assert_eq!(std::fs::metadata(&log_path).unwrap().len(), 0);

    // The peer draft now comes from the snapshot. Add a peer draft to the log as well.
    peer.upsert_draft("new", "ws", None, "New", "Kept", 4)
        .unwrap();
    writer
        .upsert_draft("mine", "ws", None, "Mine", "y".repeat(400_000), 5)
        .unwrap();
    assert!(writer.get_draft("peer").is_some());
    assert!(writer.get_draft("new").is_some());
    assert_eq!(writer.state, open().state);
    assert_eq!(std::fs::metadata(&log_path).unwrap().len(), 0);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn disk_compaction_keeps_the_last_update_or_delete_for_the_same_key() {
    for delete_last in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "affine-draft-order-{delete_last}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || ComposerDraftStore::open(DiskDraftBackend::open(&dir).unwrap()).unwrap();
        let mut writer = open();
        writer
            .upsert_draft("shared", "ws", None, "Original", "Body", 1)
            .unwrap();
        let mut peer = open();
        let update = |store: &mut ComposerDraftStore<DiskDraftBackend>| {
            store
                .upsert_draft("shared", "ws", None, "Updated", "Body", 2)
                .unwrap();
        };
        if delete_last {
            update(&mut writer);
            peer.delete_draft("shared").unwrap();
        } else {
            writer.delete_draft("shared").unwrap();
            update(&mut peer);
        }
        let expected = if delete_last { None } else { Some("Updated") };
        let title = |store: &ComposerDraftStore<DiskDraftBackend>| {
            store.get_draft("shared").map(|draft| draft.title.clone())
        };
        assert_eq!(title(&open()).as_deref(), expected);
        writer
            .upsert_draft("trigger", "ws", None, "Trigger", "x".repeat(300_000), 3)
            .unwrap();
        assert_eq!(title(&writer).as_deref(), expected);
        assert_eq!(writer.state, open().state);
        assert_eq!(
            std::fs::metadata(dir.join("composer-drafts.log"))
                .unwrap()
                .len(),
            0
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Memory backend whose next commit fails, for rollback checks on every mutation.
#[derive(Clone, Debug)]
struct FailNextCommitBackend {
    inner: MemoryDraftBackend,
    fail_next_commit: bool,
}

impl DraftStorageBackend for FailNextCommitBackend {
    fn namespace(&self) -> &str {
        self.inner.namespace()
    }

    fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        self.inner.load_snapshot()
    }

    fn commit(&mut self, delta: &DraftStoreDelta) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        if std::mem::take(&mut self.fail_next_commit) {
            return Err(DraftStoreError::Backend("simulated commit failure".into()));
        }
        self.inner.commit(delta)
    }

    fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
        self.inner.put_blob(hash, bytes)
    }

    fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
        self.inner.get_blob(hash)
    }

    fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
        self.inner.delete_blob(hash)
    }
}

#[test]
fn failed_commit_restores_state_for_upsert_attach_delete_and_import() {
    type Op = fn(&mut ComposerDraftStore<FailNextCommitBackend>) -> DraftStoreResult<()>;
    let cases: [(&str, Op); 5] = [
        ("upsert existing", |s| {
            s.upsert_draft("d1", "ws-1", None, "Edited", "Edited body", 500)
                .map(drop)
        }),
        ("upsert new", |s| {
            s.upsert_draft("d9", "ws-1", None, "New", "New body", 500)
                .map(drop)
        }),
        ("attach new blob", |s| {
            s.attach_bytes("d2", "n.png", "image/png", b"new-bytes", 500)
                .map(drop)
        }),
        ("delete draft", |s| s.delete_draft("d1").map(drop)),
        ("import", |s| {
            let source = WebDesktopLegacyDraftImporter::new(
                "https://app.affine.pro",
                vec![LegacyDraftRecord {
                    source_key: "web-1".into(),
                    workspace_id: "ws-1".into(),
                    target_doc_id: None,
                    title: "Imported".into(),
                    body_markdown: "Imported body".into(),
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    attachments: vec![LegacyDraftAttachment {
                        filename: "s.png".into(),
                        mime_type: "image/png".into(),
                        bytes: b"shared".to_vec(),
                    }],
                }],
            );
            s.import_one_way(&source).map(drop)
        }),
    ];
    for (name, op) in cases {
        let backend = FailNextCommitBackend {
            inner: MemoryDraftBackend::new("local://rollback-drafts").unwrap(),
            fail_next_commit: false,
        };
        let mut store = ComposerDraftStore::open(backend).unwrap();
        store
            .upsert_draft("d1", "ws-1", None, "Draft 1", "Body 1", 100)
            .unwrap();
        store
            .upsert_draft("d2", "ws-1", None, "Draft 2", "Body 2", 200)
            .unwrap();
        store
            .attach_bytes("d1", "s.png", "image/png", b"shared", 110)
            .unwrap();
        let before = store.state.clone();
        let blobs_before = store.backend().inner.blob_count();

        store.backend.fail_next_commit = true;
        assert!(
            op(&mut store).is_err(),
            "{name}: commit failure must surface"
        );
        assert_eq!(store.state, before, "{name}: memory state must roll back");
        assert_eq!(
            store.backend().inner.blob_count(),
            blobs_before,
            "{name}: blobs written for the failed commit must be removed"
        );
        let reopened = ComposerDraftStore::open(store.backend().clone()).unwrap();
        assert_eq!(reopened.state, before, "{name}: persisted state must match");

        op(&mut store).unwrap();
        let reopened = ComposerDraftStore::open(store.backend().clone()).unwrap();
        assert_eq!(reopened.state, store.state, "{name}: retry must persist");
    }
}
