#![cfg(not(target_family = "wasm"))]

use affine_store::{
    AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocRoute, LocalSeq, StoreError,
    WorkspaceResource,
    sqlite::{
        PeerProof, QuarantineCipher, Sha256HmacCipher, SqliteDocStorage, UpdateStamp,
        naive_utc_to_millis, quarantine_peer_key, scoped_peer_key,
    },
    workspace_db::{
        DocPropertiesRow, FavoriteKind, FavoritePosition, FavoriteRef, FolderRow, PendingDocUpdate,
        SettingsRow, UserdataTableName, WorkspaceDb, WorkspaceDbTableName, YjsTableDoc,
        rotate_doc_session_client_if_required,
    },
};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

fn temp_db_path(tag: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!(
        "affine-store-scoped-receipts-{}-{tag}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ws.db").to_string_lossy().into_owned();
    (dir, path)
}

fn make_text_update(client_id: u64, doc_id: &str, text_val: &str) -> Vec<u8> {
    let doc = y_octo::DocOptions::from_identity(client_id, doc_id.to_string()).build();
    let mut text = doc.get_or_create_text("content").unwrap();
    text.insert(0, text_val).unwrap();
    doc.encode_update_v1().unwrap()
}

#[tokio::test]
async fn multi_account_and_origin_watermarks_stay_strictly_isolated() {
    let (dir, path) = temp_db_path("multi-account");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-iso").await.unwrap();

    let alice_cloud = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let bob_cloud = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "bob@example.com".into(),
    };
    let alice_self_host = AccountScope {
        origin: CanonicalOrigin::parse("https://self-host.example.com:8443").unwrap(),
        user_id: "alice@example.com".into(),
    };

    let t1 = storage
        .push_update("doc-1", make_text_update(1, "doc-1", "hello"), 10_000)
        .await
        .unwrap();

    // Legacy bare server_id watermark must never mark any scoped account as pushed.
    storage
        .set_peer_pushed_clock("affine-cloud", "doc-1", t1)
        .await
        .unwrap();
    assert_eq!(
        storage
            .list_unpushed_doc_clocks_for_scope(&alice_cloud)
            .await
            .unwrap()
            .len(),
        1
    );

    // Advance Alice on cloud: Alice is caught up, but Bob (same origin) and Alice (different
    // self-hosted origin) still see doc-1 as unpushed.
    storage
        .set_scoped_pushed_clock(&alice_cloud, "doc-1", t1)
        .await
        .unwrap();
    assert!(
        storage
            .list_unpushed_doc_clocks_for_scope(&alice_cloud)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        storage
            .list_unpushed_doc_clocks_for_scope(&bob_cloud)
            .await
            .unwrap(),
        vec![("doc-1".to_string(), 10_000)]
    );
    assert_eq!(
        storage
            .list_unpushed_doc_clocks_for_scope(&alice_self_host)
            .await
            .unwrap(),
        vec![("doc-1".to_string(), 10_000)]
    );

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn out_of_order_held_flush_cannot_bypass_seq_gap_and_restart_wraps_cleanly() {
    let (dir, path) = temp_db_path("single-path-and-restart");
    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let doc_id = "page-gap-restart";
    let doc_addr = DocAddress {
        scope: alice.clone(),
        route: DocRoute::Workspace {
            id: "ws-gap".into(),
            resource: WorkspaceResource::Page(doc_id.into()),
        },
    };

    // Session 1: flush seq=1 (unacked), then flush seq=2 with held_by_peer=true.
    // Because seq=1 is unacked, pushed_clock must NOT advance on seq=2.
    {
        let storage = SqliteDocStorage::new(&path);
        storage.connect().await.unwrap();
        storage.set_space_id("ws-gap").await.unwrap();

        let proof = PeerProof {
            peer: &alice_peer,
            held_rows: &[],
            held_doc_ids: &[],
            acked_seq_prefixes: &[],
        };
        storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: make_text_update(1, doc_id, "v1"),
                }],
                &[UpdateStamp {
                    event_ms: Some(1_000),
                    held_by_peer: false,
                    local_seq: Some(LocalSeq(1)),
                }],
                None,
                Some(proof),
                1_000,
            )
            .await
            .unwrap();
        storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: make_text_update(2, doc_id, "v2"),
                }],
                &[UpdateStamp {
                    event_ms: Some(1_010),
                    held_by_peer: true,
                    local_seq: Some(LocalSeq(2)),
                }],
                None,
                Some(proof),
                1_010,
            )
            .await
            .unwrap();
        assert!(
            storage
                .get_scoped_pushed_clock(&alice, doc_id)
                .await
                .unwrap()
                .is_none(),
            "out-of-order held seq=2 must not bypass missing seq=1"
        );

        // Once seq=1 receipt arrives, pushed_clock advances contiguously through seq=2.
        let settled = storage
            .apply_commit_receipts_atomic(
                &alice,
                "ws-gap",
                &[CommitReceipt {
                    address: doc_addr.clone(),
                    seq: LocalSeq(1),
                }],
            )
            .await
            .unwrap();
        assert_eq!(
            settled.contiguous_acked_seqs.get(doc_id),
            Some(&LocalSeq(2))
        );
        assert_eq!(
            settled
                .advanced_pushed_clocks
                .get(doc_id)
                .map(|ts| naive_utc_to_millis(*ts)),
            Some(1_010)
        );
        let all_wm = storage
            .list_contiguous_seq_watermarks(&alice)
            .await
            .unwrap();
        assert_eq!(all_wm.len(), 1);
        assert_eq!(all_wm[doc_id].contiguous_acked_seq, Some(2));
        assert!(all_wm[doc_id].pending_commits.is_empty());

        let receipt = CommitReceipt {
            address: doc_addr.clone(),
            seq: LocalSeq(1),
        };
        for (timestamp, accepted) in [(1_000, true), (1_011, false)] {
            let replay = storage
                .apply_verified_commit_receipts_atomic(&alice, "ws-gap", [(&receipt, timestamp)])
                .await
                .unwrap();
            assert_eq!(replay.ignored_receipts, usize::from(!accepted));
            assert_eq!(
                replay
                    .accepted_receipt_seqs
                    .get(doc_id)
                    .is_some_and(|seqs| seqs.contains(&LocalSeq(1))),
                accepted
            );
            assert!(replay.advanced_pushed_clocks.is_empty());
            assert_eq!(
                replay
                    .covered_pushed_clocks
                    .get(doc_id)
                    .copied()
                    .map(naive_utc_to_millis),
                accepted.then_some(1_010)
            );
        }
        assert_eq!(
            storage
                .list_contiguous_seq_watermarks(&alice)
                .await
                .unwrap(),
            all_wm
        );
        storage.close().await;
    }

    // Session 2 (process restart): caller continues monotonically at LocalSeq(3) after
    // restoring the persisted watermark (reusing already-acked LocalSeq(1) is ignored).
    {
        let storage = SqliteDocStorage::new(&path);
        storage.connect().await.unwrap();
        let proof = PeerProof {
            peer: &alice_peer,
            held_rows: &[],
            held_doc_ids: &[],
            acked_seq_prefixes: &[],
        };
        storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: make_text_update(3, doc_id, "v3-after-restart"),
                }],
                &[UpdateStamp {
                    event_ms: Some(2_000),
                    held_by_peer: false,
                    local_seq: Some(LocalSeq(3)),
                }],
                None,
                Some(proof),
                2_000,
            )
            .await
            .unwrap();
        let stale = storage
            .apply_commit_receipts_atomic(
                &alice,
                "ws-gap",
                &[CommitReceipt {
                    address: doc_addr.clone(),
                    seq: LocalSeq(1),
                }],
            )
            .await
            .unwrap();
        assert_eq!(stale.ignored_receipts, 1);
        assert!(stale.advanced_pushed_clocks.is_empty());

        let after_restart = storage
            .apply_commit_receipts_atomic(
                &alice,
                "ws-gap",
                &[CommitReceipt {
                    address: doc_addr,
                    seq: LocalSeq(3),
                }],
            )
            .await
            .unwrap();
        assert_eq!(
            after_restart
                .advanced_pushed_clocks
                .get(doc_id)
                .map(|ts| naive_utc_to_millis(*ts)),
            Some(2_000)
        );
        assert_eq!(
            after_restart.contiguous_acked_seqs.get(doc_id),
            Some(&LocalSeq(3))
        );
        assert!(
            storage
                .list_unpushed_doc_clocks_for_scope(&alice)
                .await
                .unwrap()
                .is_empty()
        );
        storage.close().await;
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn quarantine_compacted_snapshot_leaves_no_orphan_clock_and_restores_losslessly() {
    let (dir, path) = temp_db_path("quarantine-compacted");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-q-comp").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let cipher = Sha256HmacCipher::new([0xc3u8; 32]);

    // Seed baseline, mark pushed & pulled at 1_000, append offline edit at 1_500, and compact
    // into `snapshots` so `updates` is empty while `snapshots.updated_at == 1_500 > 1_000`.
    let base_ts = storage
        .push_update("doc-comp", make_text_update(1, "doc-comp", "base"), 1_000)
        .await
        .unwrap();
    storage
        .set_scoped_pushed_clock(&alice, "doc-comp", base_ts)
        .await
        .unwrap();
    storage
        .set_peer_remote_clock(&alice_peer, "doc-comp", base_ts)
        .await
        .unwrap();
    storage
        .set_peer_pulled_remote_clock(&alice_peer, "doc-comp", base_ts)
        .await
        .unwrap();
    storage
        .push_update(
            "doc-comp",
            make_text_update(2, "doc-comp", "-offline"),
            1_500,
        )
        .await
        .unwrap();
    let compacted = storage.get_doc("doc-comp").await.unwrap().unwrap();
    assert_eq!(naive_utc_to_millis(compacted.timestamp), 1_500);
    assert!(
        storage
            .get_doc_updates("doc-comp")
            .await
            .unwrap()
            .is_empty()
    );

    // Revoke & quarantine: snapshot is sealed and removed -> zero orphan clock row may remain,
    // and pulled/remote clocks reset to 0 so a re-authorized client pulls a clean baseline.
    let q = storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-q-comp",
            &[],
            &cipher,
            [0x77u8; 24],
            2_000,
        )
        .await
        .unwrap();
    assert_eq!(q.quarantined_doc_ids, vec!["doc-comp".to_string()]);
    assert!(storage.get_doc("doc-comp").await.unwrap().is_none());
    assert!(
        storage.get_doc_clock("doc-comp").await.unwrap().is_none(),
        "clocks table must not retain an orphan row when snapshots and updates are empty"
    );
    let pulled = storage
        .get_peer_pulled_remote_clock(&alice_peer, "doc-comp")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(naive_utc_to_millis(pulled.timestamp), 0);

    // Restore for Alice: full compacted content (baseline + offline edit) returns losslessly.
    let restored = storage
        .restore_quarantined_updates_for_scope(&alice, "ws-q-comp", &cipher, 3_000)
        .await
        .unwrap();
    assert_eq!(restored.restored_doc_ids, vec!["doc-comp".to_string()]);
    let doc_after = storage.get_doc("doc-comp").await.unwrap().unwrap();
    let mut verify = y_octo::DocOptions::from_identity(99, "doc-comp".into()).build();
    verify.apply_update_from_binary_v1(&doc_after.bin).unwrap();
    let content = verify.get_or_create_text("content").unwrap().to_string();
    assert!(
        content.contains("base") && content.contains("-offline"),
        "{content}"
    );

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn contiguous_local_seq_receipts_survive_crash_reopen_and_block_on_gaps() {
    let (dir, path) = temp_db_path("seq-receipts");
    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let bob = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "bob@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let doc_id = "page-seq-1";
    let addr = |scope: &AccountScope, ws: &str| DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: ws.into(),
            resource: WorkspaceResource::Page(doc_id.into()),
        },
    };

    {
        let storage = SqliteDocStorage::new(&path);
        storage.connect().await.unwrap();
        storage.set_space_id("ws-seq").await.unwrap();

        let updates = [
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: make_text_update(10, doc_id, "one"),
            },
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: make_text_update(11, doc_id, "two"),
            },
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: make_text_update(12, doc_id, "three"),
            },
        ];
        let stamps = [
            UpdateStamp {
                event_ms: Some(1_000),
                held_by_peer: false,
                local_seq: Some(LocalSeq(1)),
            },
            UpdateStamp {
                event_ms: Some(1_010),
                held_by_peer: false,
                local_seq: Some(LocalSeq(2)),
            },
            UpdateStamp {
                event_ms: Some(1_020),
                held_by_peer: false,
                local_seq: Some(LocalSeq(3)),
            },
        ];
        let proof = PeerProof {
            peer: &alice_peer,
            held_rows: &[],
            held_doc_ids: &[],
            acked_seq_prefixes: &[],
        };
        let commit = storage
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &updates,
                &stamps,
                None,
                Some(proof),
                1_000,
            )
            .await
            .unwrap();
        assert_eq!(commit.committed_row_count(), 3);

        // Out-of-order receipts for seq 2 and 3 arrive while seq 1 is still missing.
        let out_of_order = storage
            .apply_commit_receipts_atomic(
                &alice,
                "ws-seq",
                &[
                    CommitReceipt {
                        address: addr(&alice, "ws-seq"),
                        seq: LocalSeq(3),
                    },
                    CommitReceipt {
                        address: addr(&alice, "ws-seq"),
                        seq: LocalSeq(2),
                    },
                    // Cross-account and cross-workspace receipts must be ignored.
                    CommitReceipt {
                        address: addr(&bob, "ws-seq"),
                        seq: LocalSeq(1),
                    },
                    CommitReceipt {
                        address: addr(&alice, "ws-other"),
                        seq: LocalSeq(1),
                    },
                ],
            )
            .await
            .unwrap();
        assert!(out_of_order.advanced_pushed_clocks.is_empty());
        assert_eq!(out_of_order.ignored_receipts, 2);
        assert!(
            storage
                .get_scoped_pushed_clock(&alice, doc_id)
                .await
                .unwrap()
                .is_none()
        );
        // Simulate abrupt process crash (drop without checkpoint).
    }

    // Reopen after crash: doc is still 100% unpushed because seq 1 had no durable receipt.
    let reopened = SqliteDocStorage::new(&path);
    reopened.connect().await.unwrap();
    assert_eq!(
        reopened
            .list_unpushed_doc_clocks_for_scope(&alice)
            .await
            .unwrap(),
        vec![(doc_id.to_string(), 1_020)]
    );
    let wm = reopened
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm.contiguous_acked_seq, None);
    assert!(wm.out_of_order_acked_seqs.contains(&2));
    assert!(wm.out_of_order_acked_seqs.contains(&3));

    // Once seq 1 arrives, the contiguous prefix advances atomically across 1 -> 2 -> 3.
    let settled = reopened
        .apply_commit_receipts_atomic(
            &alice,
            "ws-seq",
            &[CommitReceipt {
                address: addr(&alice, "ws-seq"),
                seq: LocalSeq(1),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        settled.contiguous_acked_seqs.get(doc_id),
        Some(&LocalSeq(3))
    );
    assert_eq!(
        settled
            .advanced_pushed_clocks
            .get(doc_id)
            .map(|ts| naive_utc_to_millis(*ts)),
        Some(1_020)
    );
    assert!(
        reopened
            .list_unpushed_doc_clocks_for_scope(&alice)
            .await
            .unwrap()
            .is_empty()
    );

    reopened.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn all_four_document_classes_rotate_colliding_client_id_across_sqlite_reopen() {
    let (dir, path) = temp_db_path("client-id-rotation");
    const COLLIDING_ID: u64 = 42;
    let space_id = "ws-rot";
    let user_id = "alice@example.com";
    let page_id = "page-rot-1";
    let props_id = WorkspaceDbTableName::DocProperties.local_doc_id();
    let folders_id = WorkspaceDbTableName::Folders.local_doc_id();
    let fav_id = UserdataTableName::Favorite.local_doc_id(user_id);
    let settings_id = UserdataTableName::Settings.local_doc_id(user_id);

    // Phase 1: Seed all 4 document classes (Root, Page, db$*, userdata$*) authored by client 42.
    {
        let storage = SqliteDocStorage::new(&path);
        storage.connect().await.unwrap();
        storage.set_space_id(space_id).await.unwrap();

        let mut db = WorkspaceDb::new(space_id, user_id, COLLIDING_ID);
        db.initialize_meta().unwrap();
        db.create_page(
            affine_store::workspace_db::PageIdSource::Explicit(page_id),
            "Initial",
            1_000,
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &DocPropertiesRow {
                id: page_id.into(),
                primary_mode: Some("edgeless".into()),
                edgeless_color_theme: None,
                journal: None,
                page_width: None,
                is_template: None,
                integration_type: None,
                created_by: None,
                updated_by: None,
                custom_fields: Default::default(),
            },
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::Folders,
            &FolderRow {
                id: "f-1".into(),
                parent_id: None,
                data: "Inbox".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
        )
        .unwrap();
        db.place_favorite(
            &FavoriteRef::new(FavoriteKind::Doc, page_id),
            FavoritePosition::First,
        )
        .unwrap();
        let initial_updates = db.drain_pending_updates();
        storage
            .push_updates_batch(&initial_updates, None, 1_000)
            .await
            .unwrap();

        let mut page = PageDocSession::new(page_id, COLLIDING_ID).unwrap();
        let sv = page.encode_state_vector_v1().unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Initial".into(),
            },
            None,
            None,
            1_000,
        )
        .unwrap();
        let page_bin = page.encode_diff_v1(&sv).unwrap();
        storage
            .push_update(page_id, &page_bin, 1_000)
            .await
            .unwrap();

        let mut settings = YjsTableDoc::new(
            &settings_id,
            UserdataTableName::Settings.primary_key_field(),
            UserdataTableName::Settings.known_fields(),
            COLLIDING_ID,
        );
        let settings_bin = settings
            .upsert_row(&SettingsRow {
                key: "theme".into(),
                value: serde_json::json!("dark"),
            })
            .unwrap();
        storage
            .push_update(&settings_id, &settings_bin, 1_000)
            .await
            .unwrap();
        storage.close().await;
    }

    // Phase 2: Cold reopen with the SAME colliding client_id (42) + inject concurrent remote
    // colliding client_id frames, then make new local writes on all 4 document classes.
    {
        let storage = SqliteDocStorage::new(&path);
        storage.connect().await.unwrap();

        let root_rec = storage.get_doc(space_id).await.unwrap().unwrap();
        let props_rec = storage.get_doc(&props_id).await.unwrap().unwrap();
        let folders_rec = storage.get_doc(&folders_id).await.unwrap().unwrap();
        let fav_rec = storage.get_doc(&fav_id).await.unwrap().unwrap();
        let settings_rec = storage.get_doc(&settings_id).await.unwrap().unwrap();
        let page_rec = storage.get_doc(page_id).await.unwrap().unwrap();

        let mut db = WorkspaceDb::from_root_update_v1(
            space_id,
            user_id,
            COLLIDING_ID,
            &root_rec.bin,
            &[
                (WorkspaceDbTableName::DocProperties, &props_rec.bin),
                (WorkspaceDbTableName::Folders, &folders_rec.bin),
            ],
        )
        .unwrap();
        db.load_favorite_table(&fav_id, &fav_rec.bin).unwrap();

        // Inject concurrent remote updates from another peer also using COLLIDING_ID on Root & tables.
        let mut remote_db = WorkspaceDb::from_root_update_v1(
            space_id,
            user_id,
            COLLIDING_ID,
            &root_rec.bin,
            &[
                (WorkspaceDbTableName::DocProperties, &props_rec.bin),
                (WorkspaceDbTableName::Folders, &folders_rec.bin),
            ],
        )
        .unwrap();
        remote_db
            .load_favorite_table(&fav_id, &fav_rec.bin)
            .unwrap();
        remote_db
            .create_page(
                affine_store::workspace_db::PageIdSource::Explicit("page-remote"),
                "Remote Page",
                1_500,
            )
            .unwrap();
        remote_db
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: "page-remote".into(),
                    primary_mode: Some("page".into()),
                    edgeless_color_theme: None,
                    journal: None,
                    page_width: None,
                    is_template: None,
                    integration_type: None,
                    created_by: None,
                    updated_by: None,
                    custom_fields: Default::default(),
                },
            )
            .unwrap();
        remote_db
            .upsert_db_row(
                WorkspaceDbTableName::Folders,
                &FolderRow {
                    id: "f-remote".into(),
                    parent_id: None,
                    data: "Remote Folder".into(),
                    folder_type: "folder".into(),
                    index: "a1".into(),
                },
            )
            .unwrap();
        remote_db
            .place_favorite(
                &FavoriteRef::new(FavoriteKind::Folder, "f-remote"),
                FavoritePosition::Last,
            )
            .unwrap();
        let remote_updates = remote_db.drain_pending_updates();
        for u in &remote_updates {
            if u.doc_id == space_id {
                db.apply_remote_root_update(&u.update).unwrap();
            } else if u.doc_id == props_id {
                db.load_db_table(WorkspaceDbTableName::DocProperties, &u.update)
                    .unwrap();
            } else if u.doc_id == folders_id {
                db.load_db_table(WorkspaceDbTableName::Folders, &u.update)
                    .unwrap();
            } else if u.doc_id == fav_id {
                db.load_userdata_table(UserdataTableName::Favorite, &u.update)
                    .unwrap();
            }
        }
        storage
            .push_updates_batch(&remote_updates, None, 1_500)
            .await
            .unwrap();

        // Local writes after collision rotation must not silently drop.
        db.create_page(
            affine_store::workspace_db::PageIdSource::Explicit("page-local-after"),
            "Local After",
            2_000,
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &DocPropertiesRow {
                id: "page-local-after".into(),
                primary_mode: Some("edgeless".into()),
                edgeless_color_theme: None,
                journal: None,
                page_width: None,
                is_template: None,
                integration_type: None,
                created_by: None,
                updated_by: None,
                custom_fields: Default::default(),
            },
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::Folders,
            &FolderRow {
                id: "f-local".into(),
                parent_id: None,
                data: "Local Folder".into(),
                folder_type: "folder".into(),
                index: "a2".into(),
            },
        )
        .unwrap();
        db.place_favorite(
            &FavoriteRef::new(FavoriteKind::Doc, "page-local-after"),
            FavoritePosition::Last,
        )
        .unwrap();
        let post_updates = db.drain_pending_updates();
        storage
            .push_updates_batch(&post_updates, None, 2_000)
            .await
            .unwrap();

        // PageDocSession cold reopen + colliding remote frame + local edit.
        let mut page = PageDocSession::new(page_id, COLLIDING_ID).unwrap();
        page.apply_remote_update_v1(&page_rec.bin).unwrap();
        rotate_doc_session_client_if_required(page.inner_mut()).unwrap();
        let sv_before = page.encode_state_vector_v1().unwrap();
        let root_block_id = page.read_page_snapshot().unwrap().root.unwrap().id;
        page.insert_text(&root_block_id, "prop:title", 0, "Local-", 2_000)
            .unwrap();
        let page_delta = page.encode_diff_v1(&sv_before).unwrap();
        let page_ts = storage
            .push_update(page_id, &page_delta, 2_000)
            .await
            .unwrap();
        assert!(page_ts > page_rec.timestamp);

        // userdata$<uid>$settings cold reopen + colliding remote frame + local write.
        let mut settings = YjsTableDoc::from_update_v1(
            &settings_id,
            UserdataTableName::Settings.primary_key_field(),
            UserdataTableName::Settings.known_fields(),
            COLLIDING_ID,
            &settings_rec.bin,
        )
        .unwrap();
        let mut remote_settings = YjsTableDoc::from_update_v1(
            &settings_id,
            UserdataTableName::Settings.primary_key_field(),
            UserdataTableName::Settings.known_fields(),
            COLLIDING_ID,
            &settings_rec.bin,
        )
        .unwrap();
        let remote_setting_delta = remote_settings
            .upsert_row(&SettingsRow {
                key: "font".into(),
                value: serde_json::json!("mono"),
            })
            .unwrap();
        settings.apply_update_v1(&remote_setting_delta).unwrap();
        let local_setting_delta = settings
            .upsert_row(&SettingsRow {
                key: "density".into(),
                value: serde_json::json!("compact"),
            })
            .unwrap();
        let s_ts1 = storage
            .push_update(&settings_id, &remote_setting_delta, 1_500)
            .await
            .unwrap();
        let s_ts2 = storage
            .push_update(&settings_id, &local_setting_delta, 1_500)
            .await
            .unwrap();
        assert!(s_ts1 > settings_rec.timestamp);
        assert!(s_ts2 > s_ts1, "monotonic clock must never move backwards");

        storage.close().await;
    }

    // Phase 3: Final cold reopen verifies zero silent write loss across all 4 document classes.
    let verify = SqliteDocStorage::new(&path);
    verify.connect().await.unwrap();
    let root_rec = verify.get_doc(space_id).await.unwrap().unwrap();
    let props_rec = verify.get_doc(&props_id).await.unwrap().unwrap();
    let folders_rec = verify.get_doc(&folders_id).await.unwrap().unwrap();
    let fav_rec = verify.get_doc(&fav_id).await.unwrap().unwrap();
    let settings_rec = verify.get_doc(&settings_id).await.unwrap().unwrap();
    let page_rec = verify.get_doc(page_id).await.unwrap().unwrap();

    let mut verified_db = WorkspaceDb::from_root_update_v1(
        space_id,
        user_id,
        99,
        &root_rec.bin,
        &[
            (WorkspaceDbTableName::DocProperties, &props_rec.bin),
            (WorkspaceDbTableName::Folders, &folders_rec.bin),
        ],
    )
    .unwrap();
    verified_db
        .load_favorite_table(&fav_id, &fav_rec.bin)
        .unwrap();
    let page_ids: Vec<String> = verified_db
        .root()
        .list_pages()
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(page_ids.contains(&page_id.to_string()));
    assert!(page_ids.contains(&"page-remote".to_string()));
    assert!(page_ids.contains(&"page-local-after".to_string()));
    assert_eq!(
        verified_db
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .get_row::<DocPropertiesRow>("page-local-after")
            .unwrap()
            .unwrap()
            .primary_mode
            .as_deref(),
        Some("edgeless")
    );
    let folders_tbl = verified_db.db_table(WorkspaceDbTableName::Folders).unwrap();
    for fid in ["f-1", "f-remote", "f-local"] {
        assert!(
            folders_tbl.get_row::<FolderRow>(fid).unwrap().is_some(),
            "missing folder {fid}"
        );
    }
    let fav_keys: Vec<String> = verified_db
        .favorites()
        .into_iter()
        .map(|f| f.target.key())
        .collect();
    assert!(fav_keys.contains(&format!("doc:{page_id}")));
    assert!(fav_keys.contains(&"folder:f-remote".to_string()));
    assert!(fav_keys.contains(&"doc:page-local-after".to_string()));

    let mut verify_page = PageDocSession::new(page_id, 99).unwrap();
    verify_page.apply_remote_update_v1(&page_rec.bin).unwrap();
    let snap = format!("{:?}", verify_page.read_page_snapshot().unwrap());
    assert!(snap.contains("Local-Initial"), "{snap}");

    let verify_settings = YjsTableDoc::from_update_v1(
        &settings_id,
        UserdataTableName::Settings.primary_key_field(),
        UserdataTableName::Settings.known_fields(),
        99,
        &settings_rec.bin,
    )
    .unwrap();
    assert_eq!(
        verify_settings
            .get_row::<SettingsRow>("theme")
            .unwrap()
            .unwrap()
            .value,
        serde_json::json!("dark")
    );
    assert_eq!(
        verify_settings
            .get_row::<SettingsRow>("font")
            .unwrap()
            .unwrap()
            .value,
        serde_json::json!("mono")
    );
    assert_eq!(
        verify_settings
            .get_row::<SettingsRow>("density")
            .unwrap()
            .unwrap()
            .value,
        serde_json::json!("compact")
    );

    verify.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn permission_revoked_quarantine_isolates_plaintext_restores_and_purges() {
    let (dir, path) = temp_db_path("quarantine");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-q").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let bob = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "bob@example.com".into(),
    };
    let cipher_alice = Sha256HmacCipher::new([0xa1u8; 32]);
    let cipher_wrong = Sha256HmacCipher::new([0xb2u8; 32]);

    // 1. Fully pushed doc.
    let synced_ts = storage
        .push_update(
            "doc-synced",
            make_text_update(1, "doc-synced", "synced"),
            1_000,
        )
        .await
        .unwrap();
    storage
        .set_scoped_pushed_clock(&alice, "doc-synced", synced_ts)
        .await
        .unwrap();

    // 2. Previously synced doc with a new unpushed offline edit.
    let base_ts = storage
        .push_update("doc-mod", make_text_update(2, "doc-mod", "base"), 1_000)
        .await
        .unwrap();
    storage
        .set_scoped_pushed_clock(&alice, "doc-mod", base_ts)
        .await
        .unwrap();
    storage
        .push_update("doc-mod", make_text_update(3, "doc-mod", "-offline"), 2_000)
        .await
        .unwrap();

    // 3. Brand-new offline-only doc never pushed.
    storage
        .push_update(
            "doc-offline-new",
            make_text_update(4, "doc-offline-new", "classified-draft"),
            2_500,
        )
        .await
        .unwrap();

    // Server revokes Alice's access -> atomically seal & scrub unpushed plaintext.
    let summary = storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-q",
            &[],
            &cipher_alice,
            [0x33u8; 24],
            3_000,
        )
        .await
        .unwrap();
    assert_eq!(
        summary.quarantined_doc_ids,
        vec!["doc-mod".to_string(), "doc-offline-new".to_string()]
    );
    assert_eq!(summary.quarantined_update_rows, 2);

    // Active tables hold zero unpushed plaintext for Alice's revoked docs.
    assert!(storage.get_doc("doc-offline-new").await.unwrap().is_none());
    let mod_after = storage.get_doc("doc-mod").await.unwrap().unwrap();
    assert_eq!(mod_after.timestamp, base_ts);
    let mut check_mod = y_octo::DocOptions::from_identity(99, "doc-mod".into()).build();
    check_mod
        .apply_update_from_binary_v1(&mod_after.bin)
        .unwrap();
    assert_eq!(
        check_mod.get_or_create_text("content").unwrap().to_string(),
        "base"
    );

    // Bob signing in on the same device sees zero unpushed updates from Alice's offline draft.
    let bob_unpushed = storage
        .list_unpushed_doc_clocks_for_scope(&bob)
        .await
        .unwrap();
    assert!(!bob_unpushed.iter().any(|(id, _)| id == "doc-offline-new"));
    assert!(
        storage
            .list_quarantined_docs_for_scope(&bob)
            .await
            .unwrap()
            .is_empty()
    );

    // Wrong key or wrong workspace AAD must fail authentication without mutating active tables.
    let wrong_key_err = storage
        .restore_quarantined_updates_for_scope(&alice, "ws-q", &cipher_wrong, 4_000)
        .await
        .unwrap_err();
    assert!(matches!(
        wrong_key_err,
        StoreError::PermissionRevoked { ref code, .. } if code == "QUARANTINE_AUTH_FAILED"
    ));
    let wrong_ws_err = storage
        .restore_quarantined_updates_for_scope(&alice, "ws-other", &cipher_alice, 4_000)
        .await
        .unwrap_err();
    assert!(matches!(
        wrong_ws_err,
        StoreError::PermissionRevoked { ref code, .. } if code == "QUARANTINE_AUTH_FAILED"
    ));

    // Direct cipher unit check: tampering with 1 bit fails authentication.
    let ct = cipher_alice.seal(b"aad", &[7u8; 24], b"secret").unwrap();
    let mut tampered = ct.clone();
    tampered[0] ^= 0x01;
    assert!(cipher_alice.open(b"aad", &[7u8; 24], &tampered).is_err());

    // Alice regains access -> lossless decryption and restoration into active tables.
    let restored = storage
        .restore_quarantined_updates_for_scope(&alice, "ws-q", &cipher_alice, 5_000)
        .await
        .unwrap();
    assert_eq!(
        restored.restored_doc_ids,
        vec!["doc-mod".to_string(), "doc-offline-new".to_string()]
    );
    assert!(
        storage
            .list_quarantined_docs_for_scope(&alice)
            .await
            .unwrap()
            .is_empty()
    );
    let restored_new = storage.get_doc("doc-offline-new").await.unwrap().unwrap();
    let mut check_new = y_octo::DocOptions::from_identity(100, "doc-offline-new".into()).build();
    check_new
        .apply_update_from_binary_v1(&restored_new.bin)
        .unwrap();
    assert_eq!(
        check_new.get_or_create_text("content").unwrap().to_string(),
        "classified-draft"
    );

    // Re-quarantine and test explicit managed organization purge.
    storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-q",
            &[],
            &cipher_alice,
            [0x55u8; 24],
            6_000,
        )
        .await
        .unwrap();
    assert_eq!(
        storage
            .list_quarantined_docs_for_scope(&alice)
            .await
            .unwrap()
            .len(),
        2
    );
    let purged = storage
        .purge_quarantined_updates_for_scope(&alice)
        .await
        .unwrap();
    assert_eq!(purged, 2);
    assert!(
        storage
            .list_quarantined_docs_for_scope(&alice)
            .await
            .unwrap()
            .is_empty()
    );

    // Verify frozen 5-step schema remains strictly intact and quarantine peer rows are gone.
    assert!(storage.validate_required_tables().await.unwrap());
    let q_peer = quarantine_peer_key(&alice);
    let q_rows = storage
        .list_quarantined_docs_for_scope(&alice)
        .await
        .unwrap();
    assert!(q_rows.is_empty());
    assert!(q_peer.starts_with("quarantine:v1:acct:v1:"));

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn drain_contiguous_advance_unblocks_after_state_checked_pushed_clock_advance() {
    let (dir, path) = temp_db_path("state-checked-unblock");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-chk").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let doc_id = "doc-chk";
    let u1 = make_text_update(1, doc_id, "part1");
    let u2 = make_text_update(2, doc_id, "part2");
    let proof = PeerProof {
        peer: &alice_peer,
        held_rows: &[],
        held_doc_ids: &[],
        acked_seq_prefixes: &[],
    };
    storage
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &[
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: u1.clone(),
                },
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: u2,
                },
            ],
            &[
                UpdateStamp {
                    event_ms: Some(1_000),
                    held_by_peer: false,
                    local_seq: Some(LocalSeq(1)),
                },
                UpdateStamp {
                    event_ms: Some(1_010),
                    held_by_peer: false,
                    local_seq: Some(LocalSeq(2)),
                },
            ],
            None,
            Some(proof),
            1_000,
        )
        .await
        .unwrap();

    // Advance pushed_clock over seq=1 via deferred state check without sending CommitReceipt(1).
    let checked = storage
        .advance_pushed_clock_with_state(&alice_peer, doc_id, &u1)
        .await
        .unwrap();
    assert!(matches!(
        checked,
        affine_store::sqlite::CheckedAdvance::Advanced(ts) if naive_utc_to_millis(ts) == 1_000
    ));

    // Applying CommitReceipt(2) must now advance cleanly across seq=2 to 1_010.
    let addr = DocAddress {
        scope: alice.clone(),
        route: DocRoute::Workspace {
            id: "ws-chk".into(),
            resource: WorkspaceResource::Page(doc_id.into()),
        },
    };
    let outcome = storage
        .apply_commit_receipts_atomic(
            &alice,
            "ws-chk",
            &[CommitReceipt {
                address: addr,
                seq: LocalSeq(2),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        outcome.contiguous_acked_seqs.get(doc_id),
        Some(&LocalSeq(2))
    );
    assert_eq!(
        outcome
            .advanced_pushed_clocks
            .get(doc_id)
            .map(|ts| naive_utc_to_millis(*ts)),
        Some(1_010)
    );
    let wm = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm.contiguous_acked_seq, Some(2));
    assert!(wm.pending_commits.is_empty());

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn dense_contiguity_blocks_advancing_across_unregistered_seq_hole() {
    let (dir, path) = temp_db_path("dense-seq-hole");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-hole").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let doc_id = "doc-hole";
    let proof = PeerProof {
        peer: &alice_peer,
        held_rows: &[],
        held_doc_ids: &[],
        acked_seq_prefixes: &[],
    };

    // Register and ack LocalSeq(1, ts=101) and LocalSeq(3, ts=103) while LocalSeq(2) is absent.
    storage
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &[
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: make_text_update(1, doc_id, "s1"),
                },
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: make_text_update(3, doc_id, "s3"),
                },
            ],
            &[
                UpdateStamp {
                    event_ms: Some(101),
                    held_by_peer: true,
                    local_seq: Some(LocalSeq(1)),
                },
                UpdateStamp {
                    event_ms: Some(103),
                    held_by_peer: true,
                    local_seq: Some(LocalSeq(3)),
                },
            ],
            None,
            Some(proof),
            101,
        )
        .await
        .unwrap();

    // Watermark must stop at LocalSeq(1) and pushed_clock must NOT jump to 103.
    let wm_mid = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm_mid.contiguous_acked_seq, Some(1));
    assert!(wm_mid.pending_commits.contains_key(&3));
    let pushed_mid = storage
        .get_scoped_pushed_clock(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(naive_utc_to_millis(pushed_mid.timestamp), 101);

    // Once missing LocalSeq(2) is registered and acked, watermark advances across 2 -> 3.
    storage
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &[PendingDocUpdate {
                doc_id: doc_id.into(),
                update: make_text_update(2, doc_id, "s2"),
            }],
            &[UpdateStamp {
                event_ms: Some(102),
                held_by_peer: true,
                local_seq: Some(LocalSeq(2)),
            }],
            None,
            Some(proof),
            102,
        )
        .await
        .unwrap();

    let wm_final = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm_final.contiguous_acked_seq, Some(3));
    assert!(wm_final.pending_commits.is_empty());
    let pushed_final = storage
        .get_scoped_pushed_clock(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(naive_utc_to_millis(pushed_final.timestamp), 104);

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shared_db_revocation_preserves_other_active_account_baseline_rows() {
    let (dir, path) = temp_db_path("shared-db-multi-account-quarantine");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-shared").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let bob = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "bob@example.com".into(),
    };
    let cipher = Sha256HmacCipher::new([0x5au8; 32]);

    let t1 = storage
        .push_update("doc-shared", make_text_update(1, "doc-shared", "v1"), 1_000)
        .await
        .unwrap();
    let t2 = storage
        .push_update(
            "doc-shared",
            make_text_update(2, "doc-shared", "-v2-bob"),
            1_500,
        )
        .await
        .unwrap();
    storage
        .push_update(
            "doc-shared",
            make_text_update(3, "doc-shared", "-v3-alice"),
            2_000,
        )
        .await
        .unwrap();

    storage
        .set_scoped_pushed_clock(&alice, "doc-shared", t1)
        .await
        .unwrap();
    storage
        .set_scoped_pushed_clock(&bob, "doc-shared", t2)
        .await
        .unwrap();

    // Revoke Alice: row at 2_000 is scrubbed, but row at 1_500 (Bob's pushed baseline) stays intact.
    let summary = storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-shared",
            &[],
            &cipher,
            [0x44u8; 24],
            3_000,
        )
        .await
        .unwrap();
    assert_eq!(summary.quarantined_doc_ids, vec!["doc-shared".to_string()]);

    let remaining = storage.get_doc("doc-shared").await.unwrap().unwrap();
    assert_eq!(remaining.timestamp, t2);
    let mut verify = y_octo::DocOptions::from_identity(99, "doc-shared".into()).build();
    verify.apply_update_from_binary_v1(&remaining.bin).unwrap();
    let content = verify.get_or_create_text("content").unwrap().to_string();
    assert!(
        content.contains("v1") && content.contains("-v2-bob"),
        "{content}"
    );
    assert!(!content.contains("-v3-alice"), "{content}");

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn second_quarantine_merges_losslessly_and_wrong_key_never_overwrites() {
    let (dir, path) = temp_db_path("double-quarantine-merge");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-merge").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let cipher_alice = Sha256HmacCipher::new([0x71u8; 32]);
    let cipher_wrong = Sha256HmacCipher::new([0x82u8; 32]);

    // First offline batch quarantined for (alice, doc-merge).
    storage
        .push_update(
            "doc-merge",
            make_text_update(1, "doc-merge", "batch1"),
            1_000,
        )
        .await
        .unwrap();
    storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-merge",
            &[],
            &cipher_alice,
            [0x10u8; 24],
            1_500,
        )
        .await
        .unwrap();

    // Second offline batch arrives while first envelope is still in quarantine.
    let batch2_update = PendingDocUpdate {
        doc_id: "doc-merge".into(),
        update: make_text_update(2, "doc-merge", "-batch2"),
    };

    // Wrong key must abort without overwriting batch 1.
    let err = storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-merge",
            std::slice::from_ref(&batch2_update),
            &cipher_wrong,
            [0x20u8; 24],
            2_000,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        StoreError::PermissionRevoked { ref code, .. } if code == "QUARANTINE_AUTH_FAILED"
    ));

    // Correct key merges batch 1 + batch 2 losslessly and reseals under a fresh nonce.
    let q2 = storage
        .quarantine_unpushed_updates_for_revoked_scope(
            &alice,
            "ws-merge",
            &[batch2_update],
            &cipher_alice,
            [0x20u8; 24],
            2_100,
        )
        .await
        .unwrap();
    assert_eq!(q2.quarantined_doc_ids, vec!["doc-merge".to_string()]);

    // Restore must recover BOTH batch1 and -batch2.
    storage
        .restore_quarantined_updates_for_scope(&alice, "ws-merge", &cipher_alice, 3_000)
        .await
        .unwrap();
    let rec = storage.get_doc("doc-merge").await.unwrap().unwrap();
    let mut verify = y_octo::DocOptions::from_identity(99, "doc-merge".into()).build();
    verify.apply_update_from_binary_v1(&rec.bin).unwrap();
    let content = verify.get_or_create_text("content").unwrap().to_string();
    assert!(
        content.contains("batch1") && content.contains("-batch2"),
        "{content}"
    );

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn state_checked_pushed_clock_advance_does_not_skip_unregistered_seq_hole() {
    let (dir, path) = temp_db_path("state-checked-seq-hole");
    let storage = SqliteDocStorage::new(&path);
    storage.connect().await.unwrap();
    storage.set_space_id("ws-chk-hole").await.unwrap();

    let alice = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice@example.com".into(),
    };
    let alice_peer = scoped_peer_key(&alice);
    let doc_id = "doc-chk-hole";
    let u1 = make_text_update(1, doc_id, "s1");
    let u3 = make_text_update(3, doc_id, "s3");
    let u2 = make_text_update(2, doc_id, "s2");
    let proof = PeerProof {
        peer: &alice_peer,
        held_rows: &[],
        held_doc_ids: &[],
        acked_seq_prefixes: &[],
    };

    // Register & ack seq=1 (ts=101), plus register unacked seq=3 (ts=103) while seq=2 is missing.
    storage
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &[
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: u1.clone(),
                },
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: u3.clone(),
                },
            ],
            &[
                UpdateStamp {
                    event_ms: Some(101),
                    held_by_peer: true,
                    local_seq: Some(LocalSeq(1)),
                },
                UpdateStamp {
                    event_ms: Some(103),
                    held_by_peer: false,
                    local_seq: Some(LocalSeq(3)),
                },
            ],
            None,
            Some(proof),
            101,
        )
        .await
        .unwrap();

    // Deferred content check advances pushed_clock to 103 covering seq=3, but seq=2 is still
    // missing: contiguous_acked_seq must remain Some(1) while seq=3 stays marked covered.
    let combined_13 = {
        let mut doc = y_octo::DocOptions::from_identity(99, doc_id.into()).build();
        doc.apply_update_from_binary_v1(&u1).unwrap();
        doc.apply_update_from_binary_v1(&u3).unwrap();
        doc.encode_update_v1().unwrap()
    };
    let checked = storage
        .advance_pushed_clock_with_state(&alice_peer, doc_id, &combined_13)
        .await
        .unwrap();
    assert!(matches!(
        checked,
        affine_store::sqlite::CheckedAdvance::Advanced(ts) if naive_utc_to_millis(ts) == 103
    ));
    let wm_after_check = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm_after_check.contiguous_acked_seq, Some(1));
    assert!(wm_after_check.pending_commits.contains_key(&3));
    assert!(wm_after_check.out_of_order_acked_seqs.contains(&3));

    // Late seq=2 arrives at ts=104 (unacked): must be registered (not dropped!) and pushed_clock
    // must remain at 103 until seq=2 receives its receipt.
    storage
        .apply_session_mutations_atomic(
            &[],
            &[],
            &[],
            &[PendingDocUpdate {
                doc_id: doc_id.into(),
                update: u2,
            }],
            &[UpdateStamp {
                event_ms: Some(104),
                held_by_peer: false,
                local_seq: Some(LocalSeq(2)),
            }],
            None,
            Some(proof),
            104,
        )
        .await
        .unwrap();
    let wm_with_seq2 = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm_with_seq2.contiguous_acked_seq, Some(1));
    assert!(wm_with_seq2.pending_commits.contains_key(&2));
    assert_eq!(
        naive_utc_to_millis(
            storage
                .get_scoped_pushed_clock(&alice, doc_id)
                .await
                .unwrap()
                .unwrap()
                .timestamp
        ),
        103
    );

    // Once CommitReceipt(2) arrives, watermark advances contiguously across 2 -> 3 and pushed_clock
    // advances to 104.
    let addr = DocAddress {
        scope: alice.clone(),
        route: DocRoute::Workspace {
            id: "ws-chk-hole".into(),
            resource: WorkspaceResource::Page(doc_id.into()),
        },
    };
    let settled = storage
        .apply_commit_receipts_atomic(
            &alice,
            "ws-chk-hole",
            &[CommitReceipt {
                address: addr,
                seq: LocalSeq(2),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        settled.contiguous_acked_seqs.get(doc_id),
        Some(&LocalSeq(3))
    );
    assert_eq!(
        settled
            .advanced_pushed_clocks
            .get(doc_id)
            .map(|ts| naive_utc_to_millis(*ts)),
        Some(104)
    );
    let wm_final = storage
        .get_contiguous_seq_watermark(&alice, doc_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(wm_final.contiguous_acked_seq, Some(3));
    assert!(wm_final.pending_commits.is_empty());
    assert!(wm_final.out_of_order_acked_seqs.is_empty());

    storage.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}
