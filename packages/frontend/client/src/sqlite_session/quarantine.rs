//! Scoped receipt application and revoked-account offline quarantine helpers for
//! [`SqliteWorkspaceStore`].

use std::collections::HashSet;

use affine_store::{
    AccountScope, CommitReceipt,
    sqlite::{QuarantineCipher, QuarantineSummary, ReceiptAdvanceOutcome, RestoreSummary},
    workspace_db::PendingDocUpdate,
};

#[cfg(feature = "cloud-sync")]
use crate::session_ops::RowProof;

use super::SqliteWorkspaceStore;
use crate::{
    ClientError, ClientResult,
    doc_directory::StoreBackedDocDirectory,
    doc_sync::DocSyncCoordinator,
    session::{UnhydratedDeltaOrigin, WorkspaceSession},
};

fn retain_docs_without_pending_updates<T>(
    candidates: &mut Vec<(&str, T)>,
    updates: &[PendingDocUpdate],
) {
    if updates.is_empty() {
        return;
    }
    if candidates.len() == 1 {
        candidates.retain(|(id, _)| !updates.iter().any(|u| u.doc_id == *id));
    } else {
        let pending: HashSet<_> = updates.iter().map(|u| u.doc_id.as_str()).collect();
        candidates.retain(|(id, _)| !pending.contains(id));
    }
}

async fn settle_clock_covered_docs<T>(
    directory: &StoreBackedDocDirectory,
    doc_sync: &mut DocSyncCoordinator,
    mut candidates: Vec<(&str, T)>,
    mut clock_covers: impl AsyncFnMut(&str, T) -> ClientResult<bool>,
) -> ClientResult<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    {
        let dir = directory.lock_directory();
        retain_docs_without_pending_updates(&mut candidates, dir.db().pending_updates());
    }

    let mut clock_covered = Vec::new();
    for (id, clock) in candidates {
        if clock_covers(id, clock).await? {
            clock_covered.push((id, ()));
        }
    }
    if !clock_covered.is_empty() {
        // Other directory holders can queue writes while the clock reads run.
        let dir = directory.lock_directory();
        retain_docs_without_pending_updates(&mut clock_covered, dir.db().pending_updates());
        for (id, ()) in clock_covered {
            doc_sync.mark_push_clean_after_load(id);
            doc_sync.clear_server_has_state(id);
        }
    }
    Ok(())
}

impl SqliteWorkspaceStore {
    /// Apply durable [`CommitReceipt`]s to the session's scoped `LocalSeq` watermark.
    pub async fn apply_commit_receipts(
        &self,
        session: &mut WorkspaceSession,
        receipts: &[CommitReceipt],
    ) -> ClientResult<ReceiptAdvanceOutcome> {
        let Some(scope) = Self::session_account_scope(session) else {
            return Ok(ReceiptAdvanceOutcome {
                ignored_receipts: receipts.len(),
                ..ReceiptAdvanceOutcome::default()
            });
        };
        let scoped: Vec<_> = receipts
            .iter()
            .filter_map(|receipt| {
                let doc_id = receipt
                    .address
                    .workspace_storage_key(&scope, &self.space_id)?;
                let ts = session
                    .clock_receipts
                    .push_timestamp_ms(&doc_id, receipt.seq.0);
                Some((receipt, doc_id, ts))
            })
            .collect();
        let verified = scoped
            .iter()
            .filter_map(|(receipt, _, ts)| ts.map(|ts| (*receipt, ts)));
        let mut outcome = self
            .storage
            .apply_verified_commit_receipts_atomic(&scope, &self.space_id, verified)
            .await?;
        outcome.ignored_receipts +=
            receipts.len() - scoped.iter().filter(|(_, _, ts)| ts.is_some()).count();
        let pending_persist = &session.pending_persist_updates;
        let doc_sync = &mut session.doc_sync;
        #[cfg(feature = "cloud-sync")]
        let mut queued_proofs: Option<HashSet<(&str, u64)>> = None;
        for (receipt, doc_id, ts) in scoped {
            if ts.is_some() {
                if !outcome
                    .accepted_receipt_seqs
                    .get(&doc_id)
                    .is_some_and(|seqs| seqs.contains(&receipt.seq))
                {
                    continue;
                }
                doc_sync.register_committed_push(&doc_id, receipt.seq.0);
            } else {
                #[cfg(feature = "cloud-sync")]
                let queued = if pending_persist.len() <= 4 {
                    pending_persist.iter().any(|(update, stamp)| {
                        update.doc_id == doc_id && stamp.proof == RowProof::Pushed(receipt.seq.0)
                    })
                } else {
                    queued_proofs
                        .get_or_insert_with(|| {
                            let mut proofs = HashSet::with_capacity(pending_persist.len());
                            proofs.extend(pending_persist.iter().filter_map(|(update, stamp)| {
                                match stamp.proof {
                                    RowProof::Pushed(seq) => Some((update.doc_id.as_str(), seq)),
                                    _ => None,
                                }
                            }));
                            proofs
                        })
                        .contains(&(doc_id.as_str(), receipt.seq.0))
                };
                #[cfg(not(feature = "cloud-sync"))]
                let queued = false;
                if !queued {
                    continue;
                }
            }
            doc_sync.on_doc_receipt_acknowledged(&doc_id, receipt.seq.0);
        }
        let mut pending_persist_docs: Option<HashSet<&str>> = None;
        let mut reconcile_candidates = Vec::new();
        for (doc_id, clock) in &outcome.covered_pushed_clocks {
            let doc_id = doc_id.as_str();
            // A reopened session keeps the old pushes for reconciliation. A durable receipt
            // can settle them when it also covers the current document and no new write waits.
            if doc_sync.entry(doc_id).is_some_and(|entry| {
                entry.in_flight_pushes.is_empty()
                    && entry.reconcile_barrier_seq.is_none()
                    && entry.abandoned_push_seq.is_some_and(|abandoned| {
                        outcome
                            .contiguous_acked_seqs
                            .get(doc_id)
                            .is_some_and(|acked| abandoned <= acked.0)
                    })
            }) && !pending_persist_docs
                .get_or_insert_with(|| {
                    pending_persist
                        .iter()
                        .map(|(update, _)| update.doc_id.as_str())
                        .collect()
                })
                .contains(doc_id)
                && !session.unhydrated_pending_deltas.contains_key(doc_id)
            {
                reconcile_candidates.push((doc_id, *clock));
            }
        }
        settle_clock_covered_docs(
            &session.directory,
            doc_sync,
            reconcile_candidates,
            async |doc_id, clock| {
                Ok(self
                    .storage
                    .get_doc_clock(doc_id)
                    .await?
                    .is_some_and(|local| local.timestamp <= clock))
            },
        )
        .await?;

        for (doc_id, clock) in &outcome.covered_pushed_clocks {
            // Keep the row clocks for later receipts while an old segment still needs proof.
            if doc_sync
                .entry(doc_id)
                .is_none_or(|entry| entry.abandoned_push_seq.is_none())
            {
                session
                    .clock_receipts
                    .settle(doc_id, doc_sync, |row| row.timestamp <= *clock);
            }
        }
        Ok(outcome)
    }

    /// Atomically seal unpushed offline updates for a revoked account in a single SQLite
    /// transaction without writing in-memory updates to active plaintext tables, and clear
    /// in-memory plaintext queues only after the transaction commits.
    pub async fn quarantine_revoked_session_updates(
        &self,
        session: &mut WorkspaceSession,
        cipher: &dyn QuarantineCipher,
        nonce_seed: [u8; 24],
        now_ms: i64,
    ) -> ClientResult<QuarantineSummary> {
        let scope = Self::session_account_scope(session).ok_or_else(|| {
            ClientError::Store("cannot quarantine updates for an unscoped local session".into())
        })?;
        let mut in_memory_updates: Vec<PendingDocUpdate> = session
            .pending_persist_updates
            .iter()
            .map(|(u, _)| u.clone())
            .collect();
        for (doc_id, deltas) in &session.unhydrated_pending_deltas {
            for delta in deltas {
                if delta.origin == UnhydratedDeltaOrigin::Local {
                    in_memory_updates.push(PendingDocUpdate {
                        doc_id: doc_id.clone(),
                        update: delta.update.clone(),
                    });
                }
            }
        }
        let summary = self
            .storage
            .quarantine_unpushed_updates_for_revoked_scope(
                &scope,
                &self.space_id,
                &in_memory_updates,
                cipher,
                nonce_seed,
                now_ms,
            )
            .await?;
        session.pending_persist_updates.clear();
        session.unopened_unpushed_docs.clear();
        session.unhydrated_pending_deltas.retain(|_, deltas| {
            deltas.retain(|d| d.origin != UnhydratedDeltaOrigin::Local);
            !deltas.is_empty()
        });
        for doc_id in &summary.quarantined_doc_ids {
            session.clock_receipts.forget(doc_id);
        }
        Ok(summary)
    }

    /// Decrypt and restore quarantined updates for a re-authorized account scope.
    pub async fn restore_quarantined_session_updates(
        &self,
        scope: &AccountScope,
        cipher: &dyn QuarantineCipher,
        now_ms: i64,
    ) -> ClientResult<RestoreSummary> {
        Ok(self
            .storage
            .restore_quarantined_updates_for_scope(scope, &self.space_id, cipher, now_ms)
            .await?)
    }

    /// Permanently wipe quarantined envelopes for `scope` under managed organization policy.
    pub async fn purge_quarantined_session_updates(
        &self,
        scope: &AccountScope,
    ) -> ClientResult<usize> {
        Ok(self
            .storage
            .purge_quarantined_updates_for_scope(scope)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    #![cfg(feature = "cloud-sync")]

    use affine_store::{
        AccountScope, CanonicalOrigin, CommitReceipt, DocAddress, DocRoute, LocalSeq,
        WorkspaceResource,
        sqlite::{
            PeerProof, Sha256HmacCipher, UpdateStamp, naive_utc_to_millis,
            resolve_workspace_db_path, scoped_peer_key,
        },
        workspace_db::PendingDocUpdate,
    };

    use super::{SqliteWorkspaceStore, settle_clock_covered_docs};
    use crate::{
        EditorDocMode,
        doc_sync::DocSyncPhase,
        host::HostKind,
        session::{UnhydratedDelta, UnhydratedDeltaOrigin, WorkspaceSession},
        session_ops::{RowProof, RowStamp},
    };

    const SERVER: &str = "affine-cloud";

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "affine-sqlite-quarantine-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn scoped_watermarks_isolate_accounts_and_revocation_quarantine_roundtrips() {
        let dir = temp_dir("scoped-accounts");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-scoped")
            .await
            .unwrap();
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let alice = AccountScope {
            origin: origin.clone(),
            user_id: "alice@example.com".into(),
        };
        let bob = AccountScope {
            origin,
            user_id: "bob@example.com".into(),
        };

        let mut alice_session = store
            .load_workspace_session(
                &alice.user_id,
                41,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();
        let (doc, updates) = alice_session
            .create_document("Alice Note", EditorDocMode::Page, None, 1_100)
            .unwrap();
        alice_session.enqueue_pending_persist_updates(updates);
        store
            .flush_session_mutations(&mut alice_session, None, 1_200)
            .await
            .unwrap();
        let doc_clock = store
            .storage()
            .get_doc_clock(doc.id.as_str())
            .await
            .unwrap()
            .unwrap();
        let root_clock = store
            .storage()
            .get_doc_clock("ws-scoped")
            .await
            .unwrap()
            .unwrap();
        store
            .storage()
            .set_scoped_pushed_clock(&alice, doc.id.as_str(), doc_clock.timestamp)
            .await
            .unwrap();
        store
            .storage()
            .set_scoped_pushed_clock(&alice, "ws-scoped", root_clock.timestamp)
            .await
            .unwrap();

        let alice_reopen = store
            .load_workspace_session(
                &alice.user_id,
                42,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                2_000,
            )
            .await
            .unwrap();
        assert!(alice_reopen.pending_push_doc_ids().is_empty());

        let bob_session = store
            .load_workspace_session(
                &bob.user_id,
                43,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                2_100,
            )
            .await
            .unwrap();
        assert!(
            bob_session
                .pending_push_doc_ids()
                .contains(&doc.id.as_str().to_string())
        );

        let mut alice_offline = store
            .load_workspace_session(
                &alice.user_id,
                44,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                3_000,
            )
            .await
            .unwrap();
        let (secret_doc, secret_updates) = alice_offline
            .create_document("Alice Secret", EditorDocMode::Page, None, 3_100)
            .unwrap();
        alice_offline.enqueue_pending_persist_updates(secret_updates);
        let cipher_a = Sha256HmacCipher::new([0x4au8; 32]);
        let summary = store
            .quarantine_revoked_session_updates(&mut alice_offline, &cipher_a, [0x11u8; 24], 3_200)
            .await
            .unwrap();
        assert!(
            summary
                .quarantined_doc_ids
                .contains(&secret_doc.id.as_str().to_string())
        );
        assert!(
            store
                .storage()
                .get_doc(secret_doc.id.as_str())
                .await
                .unwrap()
                .is_none()
        );

        let bob_after = store
            .load_workspace_session(
                &bob.user_id,
                45,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                3_300,
            )
            .await
            .unwrap();
        assert!(
            !bob_after
                .pending_push_doc_ids()
                .contains(&secret_doc.id.as_str().to_string())
        );

        let forged_receipt = CommitReceipt {
            address: DocAddress {
                scope: bob.clone(),
                route: DocRoute::Workspace {
                    id: "ws-scoped".into(),
                    resource: WorkspaceResource::Page(doc.id.as_str().into()),
                },
            },
            seq: LocalSeq(1),
        };
        let applied = store
            .apply_commit_receipts(&mut alice_offline, &[forged_receipt])
            .await
            .unwrap();
        assert_eq!(applied.ignored_receipts, 1);
        assert!(applied.advanced_pushed_clocks.is_empty());

        let restored = store
            .restore_quarantined_session_updates(&alice, &cipher_a, 4_000)
            .await
            .unwrap();
        assert!(
            restored
                .restored_doc_ids
                .contains(&secret_doc.id.as_str().to_string())
        );
        let alice_restored = store
            .load_workspace_session(
                &alice.user_id,
                46,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                4_100,
            )
            .await
            .unwrap();
        assert!(
            alice_restored
                .pending_push_doc_ids()
                .contains(&secret_doc.id.as_str().to_string())
        );
        assert!(
            store
                .storage()
                .get_peer_pushed_clock(&scoped_peer_key(&alice), doc.id.as_str())
                .await
                .unwrap()
                .is_some()
        );

        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn queue_replay_test_row(session: &mut WorkspaceSession, doc_id: &str, seq: u64, ts: i64) {
        let doc = y_octo::DocOptions::from_identity(70 + seq, doc_id.into()).build();
        doc.get_or_create_text("content")
            .unwrap()
            .insert(0, "pending")
            .unwrap();
        assert_eq!(session.doc_sync.mark_local_write(doc_id), seq);
        session.push_stamped_persist_update(
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: doc.encode_update_v1().unwrap(),
            },
            RowStamp {
                event_ms: Some(ts),
                proof: RowProof::Pushed(seq),
            },
        );
    }

    #[tokio::test]
    async fn directory_write_during_clock_read_keeps_its_abandoned_push() {
        let dir = temp_dir("receipt-directory-race");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-race")
            .await
            .unwrap();
        let mut session = store
            .load_workspace_session(
                "alice@example.com",
                73,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                99,
            )
            .await
            .unwrap();
        for id in ["clear", "dirty", "already-queued"] {
            session.doc_sync.seed_doc_local_seq(id, 1);
            session.doc_sync.seed_unpushed_docs([id.into()]);
        }
        let directory = session.directory.shared_directory();
        let enqueue = |id: &str| {
            directory
                .lock()
                .unwrap()
                .enqueue_pending_update(PendingDocUpdate {
                    doc_id: id.into(),
                    update: vec![0, 0],
                });
        };
        enqueue("already-queued");
        let (checking, checking_rx) = tokio::sync::oneshot::channel();
        let (queued, queued_rx) = tokio::sync::oneshot::channel();
        let mut handshake = Some((checking, queued_rx));
        let reconcile = settle_clock_covered_docs(
            &session.directory,
            &mut session.doc_sync,
            vec![("clear", ()), ("dirty", ()), ("already-queued", ())],
            async |id, ()| {
                assert_ne!(id, "already-queued");
                if let Some((checking, queued_rx)) = handshake.take() {
                    checking.send(()).unwrap();
                    queued_rx.await.unwrap();
                }
                Ok(true)
            },
        );
        let add_write = async {
            checking_rx.await.unwrap();
            enqueue("dirty");
            queued.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(reconcile, add_write);
        result.unwrap();

        assert_eq!(
            session.doc_sync.entry("clear").unwrap().abandoned_push_seq,
            None
        );
        for id in ["dirty", "already-queued"] {
            assert_eq!(
                session.doc_sync.entry(id).unwrap().abandoned_push_seq,
                Some(1)
            );
            assert!(session.doc_sync.has_pending_push(id));
        }
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn receipt_batch_matches_exact_push_proofs_and_respects_pending_writes() {
        let dir = temp_dir("receipt-batch");
        let space_id = "ws-receipt-batch";
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
            .await
            .unwrap();
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let load = |client_id| {
            store.load_workspace_session(
                &scope.user_id,
                client_id,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                99,
            )
        };
        let receipt = |id: &str, seq| CommitReceipt {
            address: DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: space_id.into(),
                    resource: WorkspaceResource::Page(id.into()),
                },
            },
            seq: LocalSeq(seq),
        };

        let mut writer = load(71).await.unwrap();
        let durable = [
            ("durable-clear", true),
            ("durable-persist", false),
            ("durable-db", false),
        ];
        for (id, _) in durable {
            queue_replay_test_row(&mut writer, id, 1, 100);
        }
        store
            .flush_session_mutations(&mut writer, None, 100)
            .await
            .unwrap();
        let mut session = load(72).await.unwrap();

        let pending = |id: &str| PendingDocUpdate {
            doc_id: id.into(),
            update: vec![0, 0],
        };
        session.push_stamped_persist_update(pending("durable-persist"), RowStamp::UNPROVEN);
        session
            .directory
            .lock_directory()
            .db_mut()
            .enqueue_pending_update(pending("durable-db"));

        let unpersisted = [
            ("fresh-match-a", RowProof::Pushed(1), 1),
            ("fresh-match-b", RowProof::Pushed(1), 1),
            ("fresh-wrong-seq", RowProof::Pushed(2), 1),
            ("fresh-unproven", RowProof::Unproven, 1),
            ("fresh-remote", RowProof::Remote, 1),
        ];
        for (id, proof, _) in unpersisted {
            assert_eq!(session.doc_sync.mark_local_write(id), 1);
            session.push_stamped_persist_update(
                pending(id),
                RowStamp {
                    event_ms: None,
                    proof,
                },
            );
        }
        let mut receipts = Vec::new();
        for (id, _) in durable {
            assert_eq!(
                session.doc_sync.entry(id).unwrap().abandoned_push_seq,
                Some(1)
            );
            assert_eq!(session.clock_receipts.push_timestamp_ms(id, 1), Some(100));
            receipts.push(receipt(id, 1));
        }
        for (id, _, seq) in unpersisted {
            assert_eq!(session.clock_receipts.push_timestamp_ms(id, seq), None);
            receipts.push(receipt(id, seq));
        }
        let expected: Vec<_> = unpersisted
            .iter()
            .map(|(id, _, seq)| {
                session
                    .pending_persist_updates
                    .iter()
                    .any(|(update, stamp)| {
                        update.doc_id == *id && stamp.proof == RowProof::Pushed(*seq)
                    })
            })
            .collect();

        let outcome = store
            .apply_commit_receipts(&mut session, &receipts)
            .await
            .unwrap();
        assert_eq!(outcome.ignored_receipts, unpersisted.len());
        assert_eq!(outcome.covered_pushed_clocks.len(), durable.len());
        for ((id, _, seq), acked) in unpersisted.into_iter().zip(expected) {
            assert_eq!(session.doc_sync.is_push_acked(id, seq), acked, "{id}");
        }
        for (id, settled) in durable {
            assert_eq!(outcome.contiguous_acked_seqs.get(id), Some(&LocalSeq(1)));
            assert_eq!(
                session.doc_sync.entry(id).unwrap().abandoned_push_seq,
                (!settled).then_some(1),
                "{id}"
            );
            assert_eq!(
                session.clock_receipts.push_timestamp_ms(id, 1),
                (!settled).then_some(100),
                "{id}"
            );
        }
        assert_eq!(session.pending_persist_updates.len(), unpersisted.len() + 1);
        assert_eq!(
            session.directory.lock_directory().db().pending_updates()[0].doc_id,
            "durable-db"
        );
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn receipt_replay_settles_both_sessions_that_loaded_the_same_rows() {
        for order in [
            &[(1, Some(1))][..],
            &[(1, Some(1)), (2, Some(2))],
            &[(2, None), (1, Some(2))],
        ] {
            let last_seq = order.len() as u64;
            let dir = temp_dir("shared-receipt-replay");
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "alice@example.com".into(),
            };
            let space_id = "ws-replay";
            let doc_id = "page-replay";
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
                .await
                .unwrap();
            let load = |id| {
                store.load_workspace_session(
                    &scope.user_id,
                    id,
                    HostKind::Native,
                    SERVER,
                    "https://app.affine.pro",
                    99,
                )
            };
            let mut writer = load(61).await.unwrap();
            let timestamp = |seq| 100 + i64::try_from(seq).unwrap();
            for seq in 1..=last_seq {
                queue_replay_test_row(&mut writer, doc_id, seq, timestamp(seq));
            }
            store
                .flush_session_mutations(&mut writer, None, timestamp(last_seq))
                .await
                .unwrap();
            let mut a = load(62).await.unwrap();
            let mut b = load(63).await.unwrap();
            for &(seq, prefix) in order {
                let receipt = CommitReceipt {
                    address: DocAddress {
                        scope: scope.clone(),
                        route: DocRoute::Workspace {
                            id: space_id.into(),
                            resource: WorkspaceResource::Page(doc_id.into()),
                        },
                    },
                    seq: LocalSeq(seq),
                };
                for (session, first) in [(&mut a, true), (&mut b, false)] {
                    assert!(session.doc_sync.has_pending_push(doc_id));
                    assert_eq!(
                        session.clock_receipts.push_timestamp_ms(doc_id, seq),
                        Some(timestamp(seq))
                    );
                    let outcome = store
                        .apply_commit_receipts(session, std::slice::from_ref(&receipt))
                        .await
                        .unwrap();
                    assert_eq!(outcome.ignored_receipts, 0);
                    assert_eq!(
                        outcome.contiguous_acked_seqs.get(doc_id),
                        prefix.map(LocalSeq).as_ref()
                    );
                    assert!(outcome.accepted_receipt_seqs[doc_id].contains(&LocalSeq(seq)));
                    assert_eq!(
                        outcome.advanced_pushed_clocks.contains_key(doc_id),
                        first && prefix.is_some()
                    );
                    assert_eq!(
                        outcome
                            .covered_pushed_clocks
                            .get(doc_id)
                            .copied()
                            .map(naive_utc_to_millis),
                        prefix.map(timestamp)
                    );
                }
            }
            for session in [&a, &b] {
                let entry = session.doc_sync.entry(doc_id).unwrap();
                assert_eq!(entry.acked_push_seq, Some(last_seq));
                assert!(entry.in_flight_pushes.is_empty());
                assert_eq!(entry.abandoned_push_seq, None);
                assert!(session.doc_sync.pending_push_doc_ids().is_empty());
                assert!(!session.doc_sync.needs_reconcile_push(doc_id));
                assert_eq!(
                    session.clock_receipts.push_timestamp_ms(doc_id, last_seq),
                    None
                );
            }
            let watermark = store
                .storage()
                .get_contiguous_seq_watermark(&scope, doc_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(watermark.contiguous_acked_seq, Some(last_seq));
            assert!(watermark.pending_commits.is_empty());
            assert!(watermark.out_of_order_acked_seqs.is_empty());
            assert_eq!(
                store
                    .storage()
                    .get_scoped_pushed_clock(&scope, doc_id)
                    .await
                    .unwrap()
                    .map(|clock| naive_utc_to_millis(clock.timestamp)),
                Some(timestamp(last_seq))
            );
            store.close().await;
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn cold_open_settles_an_acknowledged_doc_only_while_it_is_unopened() {
        let dir = temp_dir("cold-open-acknowledged");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let space_id = "ws-cold-acknowledged";
        let doc_id = "page-cold-acknowledged";
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
            .await
            .unwrap();
        let load = |id| {
            store.load_workspace_session(
                &scope.user_id,
                id,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                99,
            )
        };
        let mut warm = load(71).await.unwrap();
        queue_replay_test_row(&mut warm, doc_id, 1, 101);
        store
            .flush_session_mutations(&mut warm, None, 101)
            .await
            .unwrap();
        let receipt = CommitReceipt {
            address: DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: space_id.into(),
                    resource: WorkspaceResource::Page(doc_id.into()),
                },
            },
            seq: LocalSeq(1),
        };
        let outcome = store
            .apply_commit_receipts(&mut warm, &[receipt])
            .await
            .unwrap();
        assert_eq!(outcome.ignored_receipts, 0);

        let cold = load(72).await.unwrap();
        assert_eq!(
            cold.doc_sync.entry(doc_id).map(|entry| &entry.phase),
            Some(&DocSyncPhase::Idle)
        );
        assert_eq!(
            cold.doc_sync.is_entry_settled_on_server(doc_id, false),
            Some(true)
        );
        assert_eq!(
            cold.doc_sync.is_entry_settled_on_server(doc_id, true),
            Some(false)
        );
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn old_receipt_replay_matches_cold_open_after_a_new_write() {
        for confirmed in [false, true] {
            let dir = temp_dir("old-replay-new-write");
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "alice@example.com".into(),
            };
            let space_id = "ws-new-write";
            let doc_id = "page-new-write";
            let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
                .await
                .unwrap();
            let load = |id| {
                store.load_workspace_session(
                    &scope.user_id,
                    id,
                    HostKind::Native,
                    SERVER,
                    "https://app.affine.pro",
                    99,
                )
            };
            let receipt = |seq| CommitReceipt {
                address: DocAddress {
                    scope: scope.clone(),
                    route: DocRoute::Workspace {
                        id: space_id.into(),
                        resource: WorkspaceResource::Page(doc_id.into()),
                    },
                },
                seq: LocalSeq(seq),
            };
            let mut a = load(61).await.unwrap();
            queue_replay_test_row(&mut a, doc_id, 1, 101);
            queue_replay_test_row(&mut a, doc_id, 2, 102);
            store
                .flush_session_mutations(&mut a, None, 102)
                .await
                .unwrap();
            let mut b = load(62).await.unwrap();
            assert_eq!(b.clock_receipts.push_timestamp_ms(doc_id, 1), Some(101));
            assert_eq!(
                b.doc_sync.entry(doc_id).unwrap().abandoned_push_seq,
                Some(2)
            );

            let initial = store
                .apply_commit_receipts(&mut a, &[receipt(2), receipt(1)])
                .await
                .unwrap();
            assert_eq!(initial.ignored_receipts, 0);
            queue_replay_test_row(&mut a, doc_id, 3, 202);
            store
                .flush_session_mutations(&mut a, None, 202)
                .await
                .unwrap();
            if confirmed {
                let new = store
                    .apply_commit_receipts(&mut a, &[receipt(3)])
                    .await
                    .unwrap();
                assert_eq!(new.ignored_receipts, 0);
            }

            let replay = store
                .apply_commit_receipts(&mut b, &[receipt(1)])
                .await
                .unwrap();
            assert_eq!(replay.ignored_receipts, 0);
            assert!(replay.advanced_pushed_clocks.is_empty());
            assert_eq!(
                replay
                    .covered_pushed_clocks
                    .get(doc_id)
                    .copied()
                    .map(naive_utc_to_millis),
                Some(if confirmed { 202 } else { 102 })
            );
            assert_eq!(
                replay.contiguous_acked_seqs.get(doc_id),
                Some(&LocalSeq(if confirmed { 3 } else { 2 }))
            );
            assert_eq!(
                store
                    .storage()
                    .get_scoped_pushed_clock(&scope, doc_id)
                    .await
                    .unwrap()
                    .map(|clock| naive_utc_to_millis(clock.timestamp)),
                Some(if confirmed { 202 } else { 102 })
            );
            assert_eq!(
                store
                    .storage()
                    .get_doc_clock(doc_id)
                    .await
                    .unwrap()
                    .map(|clock| naive_utc_to_millis(clock.timestamp)),
                Some(202)
            );
            let cold = load(63).await.unwrap();
            for session in [&b, &cold] {
                assert_eq!(session.doc_sync.has_pending_push(doc_id), !confirmed);
                assert_eq!(session.doc_sync.needs_reconcile_push(doc_id), !confirmed);
                assert_eq!(
                    session
                        .doc_sync
                        .entry(doc_id)
                        .unwrap()
                        .abandoned_push_seq
                        .is_none(),
                    confirmed
                );
            }
            store.close().await;
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn same_sequence_in_two_sessions_cannot_confirm_the_other_sessions_row() {
        let dir = temp_dir("same-sequence-two-writers");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let space_id = "ws-same-seq";
        let doc_id = "page-same-seq";
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
            .await
            .unwrap();
        let load = |id| {
            store.load_workspace_session(
                &scope.user_id,
                id,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                99,
            )
        };
        let mut first = load(51).await.unwrap();
        let mut second = load(52).await.unwrap();
        let mut unacked = load(53).await.unwrap();
        let write = |session: &mut crate::WorkspaceSession, id, text: &str, ts| {
            let doc = y_octo::DocOptions::from_identity(id, doc_id.into()).build();
            doc.get_or_create_text("content")
                .unwrap()
                .insert(0, text)
                .unwrap();
            let seq = session.doc_sync.mark_local_write(doc_id);
            assert_eq!(seq, 1);
            session.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: doc.encode_update_v1().unwrap(),
                },
                RowStamp {
                    event_ms: Some(ts),
                    proof: RowProof::Pushed(seq),
                },
            );
        };
        write(&mut first, 51, "first", 201);
        write(&mut second, 52, "second", 101);
        store
            .flush_session_mutations(&mut second, None, 101)
            .await
            .unwrap();
        let read_watermark = || async {
            store
                .storage()
                .get_contiguous_seq_watermark(&scope, doc_id)
                .await
                .unwrap()
                .unwrap()
        };
        let original = read_watermark().await;
        assert_eq!(original.pending_commits.get(&1).unwrap().timestamp_ms, 101);
        let receipt = CommitReceipt {
            address: DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: space_id.into(),
                    resource: WorkspaceResource::Page(doc_id.into()),
                },
            },
            seq: LocalSeq(1),
        };

        let unbound = store
            .apply_commit_receipts(&mut first, std::slice::from_ref(&receipt))
            .await
            .unwrap();
        assert_eq!(unbound.ignored_receipts, 1);
        assert!(first.doc_sync.is_push_acked(doc_id, 1));
        assert_eq!(read_watermark().await, original);

        // A colliding, already-acknowledged write must leave the old slot intact.
        first.doc_sync.seed_unpushed_docs([doc_id.into()]);
        store
            .flush_session_mutations(&mut first, None, 201)
            .await
            .unwrap();
        let mismatch = store
            .apply_commit_receipts(&mut first, std::slice::from_ref(&receipt))
            .await
            .unwrap();
        assert_eq!(mismatch.ignored_receipts, 1);
        assert_eq!(read_watermark().await, original);
        assert!(
            store
                .storage()
                .get_scoped_pushed_clock(&scope, doc_id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .storage()
                .list_unpushed_doc_clocks_for_scope(&scope)
                .await
                .unwrap()
                .iter()
                .any(|(id, _)| id == doc_id)
        );

        write(&mut unacked, 53, "unacked", 301);
        store
            .flush_session_mutations(&mut unacked, None, 301)
            .await
            .unwrap();
        let mismatch = store
            .apply_commit_receipts(&mut unacked, std::slice::from_ref(&receipt))
            .await
            .unwrap();
        assert_eq!(mismatch.ignored_receipts, 1);
        assert!(!unacked.doc_sync.is_push_acked(doc_id, 1));
        assert_eq!(read_watermark().await, original);

        let accepted = store
            .apply_commit_receipts(&mut second, std::slice::from_ref(&receipt))
            .await
            .unwrap();
        assert_eq!(accepted.ignored_receipts, 0);
        assert_eq!(
            accepted.contiguous_acked_seqs.get(doc_id),
            Some(&LocalSeq(1))
        );
        assert_eq!(
            accepted
                .advanced_pushed_clocks
                .get(doc_id)
                .copied()
                .map(naive_utc_to_millis),
            Some(101),
        );

        // The slot is gone, but its clock cannot cover the colliding write.
        let mismatch = store
            .apply_commit_receipts(&mut unacked, &[receipt])
            .await
            .unwrap();
        assert_eq!(mismatch.ignored_receipts, 1);
        assert!(!unacked.doc_sync.is_push_acked(doc_id, 1));
        assert!(unacked.doc_sync.has_pending_push(doc_id));
        assert_eq!(
            unacked.clock_receipts.push_timestamp_ms(doc_id, 1),
            Some(301)
        );
        let watermark = read_watermark().await;
        assert_eq!(watermark.contiguous_acked_seq, Some(1));
        assert!(watermark.pending_commits.is_empty());
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cross_restart_flush_preserves_unregistered_sequence_until_its_receipt() {
        let dir = temp_dir("cross-restart-unregistered-sequence");
        let alice = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let space_id = "ws-gap";
        let doc_id = "doc-gap";
        let make_update = |seq| {
            let doc = y_octo::DocOptions::from_identity(seq, doc_id.into()).build();
            doc.get_or_create_text("notes")
                .unwrap()
                .insert(0, "edit")
                .unwrap();
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: doc.encode_update_v1().unwrap(),
            }
        };
        let peer = scoped_peer_key(&alice);
        let proof = PeerProof {
            peer: &peer,
            held_rows: &[],
            held_doc_ids: &[],
            acked_seq_prefixes: &[],
        };
        let stamp = |seq, timestamp, held_by_peer| UpdateStamp {
            event_ms: Some(timestamp),
            held_by_peer,
            local_seq: Some(LocalSeq(seq)),
        };
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
            .await
            .unwrap();
        let [first, third] = [make_update(1), make_update(3)];
        let mut whole = y_octo::DocOptions::from_identity(99, doc_id.into()).build();
        for row in [&first, &third] {
            whole.apply_update_from_binary_v1(&row.update).unwrap();
        }
        store
            .storage()
            .apply_session_mutations_atomic(
                &[],
                &[],
                &[],
                &[first, third],
                &[stamp(1, 101, true), stamp(3, 104, false)],
                None,
                Some(proof),
                104,
            )
            .await
            .unwrap();
        let checked = store
            .storage()
            .advance_pushed_clock_with_state(&peer, doc_id, &whole.encode_update_v1().unwrap())
            .await
            .unwrap();
        assert!(matches!(
            checked,
            affine_store::sqlite::CheckedAdvance::Advanced(ts) if naive_utc_to_millis(ts) == 104
        ));
        store.close().await;

        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id)
            .await
            .unwrap();
        let mut session = store
            .load_workspace_session(
                &alice.user_id,
                62,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                200,
            )
            .await
            .unwrap();
        let memory_prefix = |session: &crate::WorkspaceSession| {
            session.doc_sync.entry(doc_id).unwrap().acked_push_seq
        };
        assert_eq!(memory_prefix(&session), Some(1));
        assert!(!session.doc_sync.is_push_acked(doc_id, 2));
        assert!(!session.doc_sync.is_push_acked(doc_id, 3));
        assert!(!session.doc_sync.has_pending_push(doc_id));
        assert_eq!(session.doc_sync.next_push_sequence(doc_id), 4);

        let seq = session.doc_sync.mark_local_write(doc_id);
        session.push_stamped_persist_update(
            make_update(seq),
            RowStamp {
                event_ms: Some(210),
                proof: RowProof::Pushed(seq),
            },
        );
        store
            .flush_session_mutations(&mut session, None, 210)
            .await
            .unwrap();
        let watermark = || async {
            store
                .storage()
                .get_contiguous_seq_watermark(&alice, doc_id)
                .await
                .unwrap()
                .unwrap()
        };
        let after_flush = watermark().await;
        assert_eq!(after_flush.contiguous_acked_seq, Some(1));
        assert_eq!(
            after_flush
                .pending_commits
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            [3, 4]
        );
        assert_eq!(
            after_flush
                .out_of_order_acked_seqs
                .into_iter()
                .collect::<Vec<_>>(),
            [3]
        );

        session.push_stamped_persist_update(
            make_update(2),
            RowStamp {
                event_ms: Some(220),
                proof: RowProof::Pushed(2),
            },
        );
        store
            .flush_session_mutations(&mut session, None, 220)
            .await
            .unwrap();
        let address = DocAddress {
            scope: alice.clone(),
            route: DocRoute::Workspace {
                id: space_id.into(),
                resource: WorkspaceResource::Page(doc_id.into()),
            },
        };
        // SQLite wrote row 4 before row 2. Both receipts prove the clock chain.
        for (seq, prefix) in [(4, 1), (2, 4)] {
            store
                .apply_commit_receipts(
                    &mut session,
                    &[CommitReceipt {
                        address: address.clone(),
                        seq: LocalSeq(seq),
                    }],
                )
                .await
                .unwrap();
            assert_eq!(memory_prefix(&session), Some(prefix));
            assert_eq!(watermark().await.contiguous_acked_seq, Some(prefix));
        }
        let settled = watermark().await;
        assert!(settled.pending_commits.is_empty());
        assert!(settled.out_of_order_acked_seqs.is_empty());
        assert!(!session.doc_sync.has_pending_push(doc_id));
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cross_restart_gap_receipt_advances_memory_and_sqlite() {
        let dir = temp_dir("cross-restart-gap-receipt");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let space_id = "ws-reopen";
        let doc_id = "doc-reopen";
        let open = || SqliteWorkspaceStore::open(&dir, "workspace", SERVER, space_id);
        let receipt = |seq| CommitReceipt {
            address: DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: space_id.into(),
                    resource: WorkspaceResource::Page(doc_id.into()),
                },
            },
            seq: LocalSeq(seq),
        };

        let store = open().await.unwrap();
        let mut writer = store
            .load_workspace_session(
                &scope.user_id,
                61,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();
        for (seq, timestamp) in [(1, 1_200), (2, 1_210), (3, 1_220)] {
            let doc = y_octo::DocOptions::from_identity(seq, doc_id.into()).build();
            doc.get_or_create_text("notes")
                .unwrap()
                .insert(0, "edit")
                .unwrap();
            assert_eq!(writer.doc_sync.mark_local_write(doc_id), seq);
            writer.push_stamped_persist_update(
                PendingDocUpdate {
                    doc_id: doc_id.into(),
                    update: doc.encode_update_v1().unwrap(),
                },
                RowStamp {
                    event_ms: Some(timestamp),
                    proof: RowProof::Pushed(seq),
                },
            );
        }
        store
            .flush_session_mutations(&mut writer, None, 1_220)
            .await
            .unwrap();
        let early = store
            .apply_commit_receipts(&mut writer, &[receipt(1), receipt(3)])
            .await
            .unwrap();
        assert_eq!(early.ignored_receipts, 0);
        assert_eq!(early.contiguous_acked_seqs.get(doc_id), Some(&LocalSeq(1)));
        drop(writer);
        store.close().await;

        let store = open().await.unwrap();
        let mut reopened = store
            .load_workspace_session(
                &scope.user_id,
                62,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                2_000,
            )
            .await
            .unwrap();
        let entry = reopened.doc_sync.entry(doc_id).unwrap();
        assert_eq!(entry.acked_push_seq, Some(1));
        assert_eq!(entry.in_flight_pushes, [2, 3]);
        assert_eq!(reopened.doc_sync.next_push_sequence(doc_id), 4);

        let gap = store
            .apply_commit_receipts(&mut reopened, &[receipt(2)])
            .await
            .unwrap();
        assert_eq!(gap.ignored_receipts, 0);
        assert_eq!(gap.contiguous_acked_seqs.get(doc_id), Some(&LocalSeq(3)));
        assert_eq!(
            gap.advanced_pushed_clocks
                .get(doc_id)
                .copied()
                .map(naive_utc_to_millis),
            Some(1_220)
        );
        let entry = reopened.doc_sync.entry(doc_id).unwrap();
        assert_eq!(entry.acked_push_seq, Some(3));
        assert!(entry.in_flight_pushes.is_empty());
        drop(reopened);
        store.close().await;

        let store = open().await.unwrap();
        let reopened = store
            .load_workspace_session(
                &scope.user_id,
                63,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                3_000,
            )
            .await
            .unwrap();
        assert_eq!(
            reopened.doc_sync.entry(doc_id).unwrap().acked_push_seq,
            Some(3)
        );
        assert!(reopened.doc_sync.pending_push_doc_ids().is_empty());
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn online_late_ack_flush_advances_pushed_clock_and_persisted_watermark_atomically() {
        let dir = temp_dir("online-late-ack");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-late-ack")
            .await
            .unwrap();
        let alice = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let mut session = store
            .load_workspace_session(
                &alice.user_id,
                81,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();
        let doc_id = "page-late-ack";
        let seq1 = session.doc_sync.mark_local_write(doc_id);
        assert_eq!(seq1, 1);
        let d = y_octo::DocOptions::from_identity(81, doc_id.into()).build();
        let mut t = d.get_or_create_text("content").unwrap();
        t.insert(0, "online-edit").unwrap();
        let bin = d.encode_update_v1().unwrap();
        session.pending_persist_updates.push((
            PendingDocUpdate {
                doc_id: doc_id.into(),
                update: bin,
            },
            RowStamp {
                event_ms: Some(2_000),
                proof: RowProof::Pushed(seq1),
            },
        ));

        // Flush BEFORE peer ACK arrives: pending watermark holds seq 1, pushed_clock stays None.
        store
            .flush_session_mutations(&mut session, None, 2_000)
            .await
            .unwrap();
        let wm_before = store
            .storage()
            .get_contiguous_seq_watermark(&alice, doc_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(wm_before.contiguous_acked_seq, None);
        assert!(wm_before.pending_commits.contains_key(&1));
        assert!(
            store
                .storage()
                .get_scoped_pushed_clock(&alice, doc_id)
                .await
                .unwrap()
                .is_none()
        );

        // Peer ACK arrives AFTER flush; next flush must advance BOTH pushed_clock and watermark.
        session.doc_sync.on_doc_update_pushed(doc_id, seq1, 2_000);
        store
            .flush_session_mutations(&mut session, None, 2_100)
            .await
            .unwrap();

        let pushed = store
            .storage()
            .get_scoped_pushed_clock(&alice, doc_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(naive_utc_to_millis(pushed.timestamp), 2_000);
        let watermarks = store
            .storage()
            .list_contiguous_seq_watermarks(&alice)
            .await
            .unwrap();
        let wm_after = watermarks.get(doc_id).unwrap();
        assert_eq!(wm_after.contiguous_acked_seq, Some(1));
        assert!(wm_after.pending_commits.is_empty());

        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn revoked_quarantine_seals_unhydrated_local_deltas_and_retries_after_failure() {
        let dir = temp_dir("quarantine-unhydrated-retry");
        let store = SqliteWorkspaceStore::open(&dir, "workspace", SERVER, "ws-q-retry")
            .await
            .unwrap();
        let db_path = resolve_workspace_db_path(&dir, "workspace", SERVER, "ws-q-retry").unwrap();
        let alice = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice@example.com".into(),
        };
        let mut session = store
            .load_workspace_session(
                &alice.user_id,
                91,
                HostKind::Native,
                SERVER,
                "https://app.affine.pro",
                1_000,
            )
            .await
            .unwrap();
        // Queue both a pending_persist_update and an unhydrated Local delta.
        let (doc_mem, updates_mem) = session
            .create_document("In-Memory Secret", EditorDocMode::Page, None, 1_100)
            .unwrap();
        session.enqueue_pending_persist_updates(updates_mem);

        let unhydrated_id = "doc-unhydrated-local";
        let d = y_octo::DocOptions::from_identity(92, unhydrated_id.into()).build();
        let mut text = d.get_or_create_text("content").unwrap();
        text.insert(0, "unhydrated-secret").unwrap();
        let unhydrated_bin = d.encode_update_v1().unwrap();
        session.unhydrated_pending_deltas.insert(
            unhydrated_id.into(),
            vec![UnhydratedDelta {
                update: unhydrated_bin,
                timestamp_ms: Some(1_150),
                origin: UnhydratedDeltaOrigin::Local,
            }],
        );

        // First attempt via a read-only handle fails: session memory queues must stay intact.
        let ro_store = SqliteWorkspaceStore::open_existing_file(&db_path)
            .await
            .unwrap();
        let cipher = Sha256HmacCipher::new([0x6bu8; 32]);
        assert!(
            ro_store
                .quarantine_revoked_session_updates(&mut session, &cipher, [0x22u8; 24], 1_200)
                .await
                .is_err()
        );
        assert!(!session.pending_persist_updates.is_empty());
        assert!(
            session
                .unhydrated_pending_deltas
                .contains_key(unhydrated_id)
        );
        ro_store.close().await;

        // Retry on the SAME session instance against the writable store succeeds atomically.
        let summary = store
            .quarantine_revoked_session_updates(&mut session, &cipher, [0x22u8; 24], 1_300)
            .await
            .unwrap();
        assert!(
            summary
                .quarantined_doc_ids
                .contains(&doc_mem.id.as_str().to_string())
        );
        assert!(
            summary
                .quarantined_doc_ids
                .contains(&unhydrated_id.to_string())
        );
        assert!(session.pending_persist_updates.is_empty());
        assert!(
            !session
                .unhydrated_pending_deltas
                .contains_key(unhydrated_id)
        );
        assert!(
            store
                .storage()
                .get_doc(doc_mem.id.as_str())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .storage()
                .get_doc(unhydrated_id)
                .await
                .unwrap()
                .is_none()
        );

        // Restore recovers both the in-memory page and the unhydrated local delta losslessly.
        let restored = store
            .restore_quarantined_session_updates(&alice, &cipher, 2_000)
            .await
            .unwrap();
        assert!(
            restored
                .restored_doc_ids
                .contains(&doc_mem.id.as_str().to_string())
        );
        assert!(
            restored
                .restored_doc_ids
                .contains(&unhydrated_id.to_string())
        );
        let rec = store
            .storage()
            .get_doc(unhydrated_id)
            .await
            .unwrap()
            .unwrap();
        let mut verify = y_octo::DocOptions::from_identity(99, unhydrated_id.into()).build();
        verify.apply_update_from_binary_v1(&rec.bin).unwrap();
        assert_eq!(
            verify.get_or_create_text("content").unwrap().to_string(),
            "unhydrated-secret"
        );

        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
