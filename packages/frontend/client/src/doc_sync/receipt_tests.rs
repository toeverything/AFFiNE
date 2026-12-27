use super::*;

#[test]
fn exact_receipt_never_proves_another_document_or_crosses_a_gap() {
    let mut coordinator = DocSyncCoordinator::new();
    let first = coordinator.mark_local_write("a");
    let independent = coordinator.mark_local_write("b");
    let last = coordinator.mark_local_write("a");

    // Sequence numbers are per document, so a receipt names a push only with its document.
    for (doc, seq) in [
        ("unknown", first),
        ("a", last + 1),
        ("a", last),
        ("a", last),
    ] {
        coordinator.on_doc_update_pushed(doc, seq, 100);
    }
    for seq in [first, last] {
        assert!(!coordinator.is_push_acked("a", seq));
    }
    assert!(!coordinator.is_push_acked("b", independent));
    coordinator.on_doc_update_pushed("a", first, 110);
    assert!(coordinator.is_push_acked("a", first));
    assert!(coordinator.is_push_acked("a", last));
    assert!(!coordinator.is_push_acked("b", independent));
}

#[test]
fn each_document_numbers_its_pushes_densely_from_one_across_reopens() {
    let mut coordinator = DocSyncCoordinator::new();
    let writes: Vec<_> = ["a", "b", "a", "b"]
        .into_iter()
        .map(|doc| (doc, coordinator.mark_local_write(doc)))
        .collect();
    assert_eq!(writes, vec![("a", 1), ("b", 1), ("a", 2), ("b", 2)]);

    // Receipts out of order never move a document past a gap.
    coordinator.on_doc_update_pushed("a", 2, 100);
    coordinator.on_doc_update_pushed("b", 2, 100);
    let acked = |c: &DocSyncCoordinator, doc: &str| c.entry(doc).and_then(|e| e.acked_push_seq);
    assert_eq!(
        (acked(&coordinator, "a"), acked(&coordinator, "b")),
        (None, None)
    );
    coordinator.on_doc_update_pushed("a", 1, 101);
    assert_eq!(
        (acked(&coordinator, "a"), acked(&coordinator, "b")),
        (Some(2), None)
    );
    coordinator.on_doc_update_pushed("b", 1, 102);
    assert_eq!(acked(&coordinator, "b"), Some(2));

    // A reopened session continues after the highest sequence that storage recorded.
    let mut reopened = DocSyncCoordinator::new();
    reopened.seed_doc_local_seq("a", 2);
    reopened.seed_doc_local_seq("a", 1);
    assert_eq!(reopened.mark_local_write("a"), 3);
    assert_eq!(reopened.mark_local_write("b"), 1);
}

#[test]
fn abandoned_writes_need_a_reconciliation_receipt_or_a_clean_load() {
    for revoked in [false, true] {
        for clean_load in [false, true] {
            let mut coordinator = DocSyncCoordinator::new();
            coordinator.restore_doc_pushes("doc", Some(1), &[], &[]);
            if revoked {
                assert_eq!(coordinator.mark_local_write("doc"), 2);
                coordinator.on_doc_permission_revoked("doc");
                assert!(!coordinator.has_pending_push("doc"));
            } else {
                coordinator.seed_doc_local_seq("doc", 2);
                coordinator.seed_unpushed_docs(["doc".into()]);
            }
            assert_eq!(coordinator.mark_local_write("doc"), 3);
            coordinator.on_disconnected();
            coordinator.on_doc_update_pushed("doc", 3, 300);
            assert!(coordinator.is_push_acked("doc", 1));
            assert!(coordinator.is_push_abandoned("doc", 2));
            assert!(!coordinator.is_push_acked("doc", 3));
            assert!(coordinator.needs_reconcile_push("doc"));

            coordinator.on_doc_loaded("doc", 300);
            if clean_load {
                coordinator.mark_push_clean_after_load("doc");
            } else {
                coordinator.record_reconcile_push_dispatched("doc");
                assert!(!coordinator.is_push_acked("doc", 3));
                coordinator.on_doc_update_pushed("doc", 4, 400);
                assert!(coordinator.is_push_acked("doc", 4));
            }
            assert_eq!(coordinator.entry("doc").unwrap().abandoned_push_seq, None);
            assert!(coordinator.is_push_acked("doc", 2));
            assert!(coordinator.is_push_acked("doc", 3));
            assert!(!coordinator.has_pending_push("doc"));
        }
    }
}

#[test]
fn a_reopen_counts_early_receipts_outside_the_pending_list() {
    // Storage lists 3 only as an early receipt, not as a pending push.
    let mut reopened = DocSyncCoordinator::new();
    reopened.restore_doc_pushes("a", Some(1), &[2], &[3]);
    assert_eq!(reopened.mark_local_write("a"), 4);
    reopened.on_doc_update_pushed("a", 2, 100);
    let acked = reopened.entry("a").and_then(|e| e.acked_push_seq);
    assert_eq!(acked, Some(3));
    assert!(!reopened.is_push_acked("a", 4));
}

#[test]
fn a_reopen_continues_after_the_highest_sequence_and_keeps_early_receipts() {
    // Pushes 1, 2, and 3 went out. 1 and 3 have receipts, so storage proves only 1.
    let mut reopened = DocSyncCoordinator::new();
    reopened.restore_doc_pushes("a", Some(1), &[2, 3], &[3]);
    let acked = |c: &DocSyncCoordinator| c.entry("a").and_then(|e| e.acked_push_seq);
    assert_eq!(acked(&reopened), Some(1));
    assert_eq!(reopened.mark_local_write("a"), 4);
    reopened.on_doc_update_pushed("a", 2, 100);
    assert_eq!(acked(&reopened), Some(3));
    assert!(!reopened.is_push_acked("a", 4));
    reopened.on_doc_update_pushed("a", 4, 101);
    assert_eq!(acked(&reopened), Some(4));
    assert!(
        reopened
            .entry("a")
            .is_some_and(|e| e.in_flight_pushes.is_empty())
    );
}
