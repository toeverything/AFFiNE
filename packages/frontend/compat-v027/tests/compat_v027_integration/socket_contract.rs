use affine_client::{
    auth::ConnectionAuth,
    remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate},
};
use affine_compat_v027::peer::{LegacyDocumentPeer, SyncProtocol};
use affine_store::{
    AccountScope, DocAddress, DocRoute, IdConverter, LocalSeq, PeerFailureReason, PeerOperation,
    PeerSyncEvent, PeerSyncState, PushIntent, SpaceKind, UserspaceResource, WorkspaceResource,
};
use serde_json::{Value, json};

fn scope() -> AccountScope {
    AccountScope {
        origin: "https://example.com".parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn page(resource: WorkspaceResource) -> DocAddress {
    DocAddress {
        scope: scope(),
        route: DocRoute::Workspace {
            id: "ws".into(),
            resource,
        },
    }
}

fn frames(peer: &mut LegacyDocumentPeer) -> Vec<String> {
    let mut frames = Vec::new();
    while let Some(action) = peer.next_transport_action() {
        if let PeerTransportAction::SendText(frame) = action {
            frames.push(frame);
        }
    }
    frames
}

fn request(frame: &str) -> (u64, Value) {
    let index = frame.find('[').unwrap();
    assert_eq!(&frame[..2], "42");
    (
        frame[2..index].parse().unwrap(),
        serde_json::from_str(&frame[index..]).unwrap(),
    )
}

fn ack(peer: &mut LegacyDocumentPeer, epoch: u64, id: u64, data: Value, now_ms: i64) {
    let frame = format!("43{id}{}", json!([{ "data": data }]));
    peer.on_connection_input(epoch, PeerInput::Text(&frame), now_ms)
        .unwrap();
}

fn join(peer: &mut LegacyDocumentPeer, version: u8, now_ms: i64) -> (u64, Value) {
    let mut opened = false;
    while let Some(action) = peer.next_transport_action() {
        opened |= matches!(action, PeerTransportAction::Open { .. });
    }
    assert!(opened);
    let epoch = peer.connection_epoch();
    for input in [
        PeerInput::Opened,
        PeerInput::Text(
            r#"0{"sid":"engine","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#,
        ),
        PeerInput::Text(r#"40{"sid":"socket"}"#),
    ] {
        peer.on_connection_input(epoch, input, now_ms).unwrap();
    }
    let join = frames(peer)
        .into_iter()
        .find(|f| f.contains("space:join-batch"))
        .unwrap();
    let (id, data) = request(&join);
    assert_eq!(data[0], "space:join-batch");
    assert_eq!(data[1]["protocolVersion"], version);
    ack(
        peer,
        epoch,
        id,
        json!({"clientId":"socket","protocolVersion":version,"success":true}),
        now_ms,
    );
    assert!(
        peer.drain_events()
            .iter()
            .any(|event| matches!(event, PeerSyncEvent::Ready))
    );
    (epoch, data)
}

#[test]
fn both_socket_protocols_batch_subscriptions_and_route_private_tables() {
    for (version, protocol) in [(1, SyncProtocol::V1), (2, SyncProtocol::V2)] {
        let mut peer = LegacyDocumentPeer::with_protocol(
            scope(),
            SpaceKind::Workspace("ws".into()),
            IdConverter::new("ws"),
            protocol,
        );
        peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
            .unwrap();
        join(&mut peer, version, 1);
        let mut docs: Vec<_> = (0..200)
            .map(|i| page(WorkspaceResource::Page(format!("page-{i:03}"))))
            .collect();
        docs.push(page(WorkspaceResource::UserFavorite));
        peer.subscribe(&docs, 10).unwrap();
        let mut counts = Vec::new();
        let mut favorite_found = false;
        for frame in frames(&mut peer) {
            let (_, data) = request(&frame);
            assert_eq!(data[0], "space:join-batch");
            assert_eq!(data[1]["protocolVersion"], version);
            let entries = data[1]["spaces"].as_array().unwrap();
            counts.push(entries.len());
            for entry in entries {
                assert_eq!(entry["spaceType"], "workspace");
                assert_eq!(entry["spaceId"], "ws");
                favorite_found |= entry["docId"] == "userdata$alice$ws$favorite";
            }
        }
        assert_eq!(counts, [100, 100, 1]);
        assert!(favorite_found);

        let mut personal = LegacyDocumentPeer::with_protocol(
            scope(),
            SpaceKind::Userspace("alice".into()),
            IdConverter::new("alice"),
            protocol,
        );
        personal
            .on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
            .unwrap();
        let (_, initial) = join(&mut personal, version, 1);
        assert_eq!(initial[1]["spaces"][0]["spaceType"], "userspace");
        personal
            .subscribe(
                &[DocAddress {
                    scope: scope(),
                    route: DocRoute::Userspace {
                        id: "alice".into(),
                        resource: UserspaceResource::EditorSetting,
                    },
                }],
                10,
            )
            .unwrap();
        let frame = frames(&mut personal).pop().unwrap();
        let (_, data) = request(&frame);
        assert_eq!(
            data[1]["spaces"][0],
            json!({
                "spaceId":"alice", "spaceType":"userspace", "docId":"editorSetting",
            })
        );
    }
}

#[test]
fn stale_connection_callbacks_cannot_close_or_acknowledge_the_new_connection() {
    for (version, protocol) in [(1, SyncProtocol::V1), (2, SyncProtocol::V2)] {
        let mut peer = LegacyDocumentPeer::with_protocol(
            scope(),
            SpaceKind::Workspace("ws".into()),
            IdConverter::new("ws"),
            protocol,
        );
        peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
            .unwrap();
        let (old_epoch, _) = join(&mut peer, version, 1);
        let root = page(WorkspaceResource::Root);
        let push = |seq| PushUpdate {
            address: root.clone(),
            seq: LocalSeq(seq),
            update_v1: vec![0, 0],
            intent: PushIntent::Update,
        };
        peer.push(push(1), 10).unwrap();
        let original = frames(&mut peer).pop().unwrap();
        let (old_ack, _) = request(&original);
        peer.on_connection_input(old_epoch, PeerInput::TransportLost("test disconnect"), 20)
            .unwrap();
        peer.on_input(PeerInput::TransportLost("duplicate disconnect"), 200)
            .unwrap();
        assert_eq!(
            peer.state(),
            PeerSyncState::ReconnectScheduled {
                next_attempt_at_ms: 1020
            }
        );
        peer.on_input(PeerInput::Tick, 1020).unwrap();
        let (new_epoch, _) = join(&mut peer, version, 1021);
        assert_ne!(new_epoch, old_epoch);
        let replay = frames(&mut peer).pop().unwrap();
        let (new_ack, _) = request(&replay);
        assert_ne!(old_ack, new_ack);
        let accepted = || json!({"accepted":true,"timestamp":1023,"created":false});
        peer.on_connection_input(old_epoch, PeerInput::TransportLost("stale close"), 1022)
            .unwrap();
        assert_eq!(peer.state(), PeerSyncState::Ready);
        ack(&mut peer, old_epoch, new_ack, accepted(), 1022);
        ack(&mut peer, new_epoch, old_ack, accepted(), 1022);
        assert!(peer.drain_events().is_empty());
        ack(&mut peer, new_epoch, new_ack, accepted(), 1023);
        let events = peer.drain_events();
        assert!(
            matches!(&events[..], [PeerSyncEvent::Committed { receipt, .. }]
            if receipt.address == root && receipt.seq == LocalSeq(1))
        );
    }
}

#[test]
fn v2_lifecycle_acknowledges_deleted_documents_and_invalidates_after_trash() {
    use affine_compat_v027::sync::DocLifecycleAction;
    let mut peer = LegacyDocumentPeer::with_protocol(
        scope(),
        SpaceKind::Workspace("ws".into()),
        IdConverter::new("ws"),
        SyncProtocol::V2,
    );
    peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
        .unwrap();
    let (epoch, _) = join(&mut peer, 2, 1);
    let a = page(WorkspaceResource::Page("a".into()));
    let b = page(WorkspaceResource::Page("b".into()));
    peer.apply_lifecycle(&a, DocLifecycleAction::Trash, 10)
        .unwrap();
    let (id, request_body) = request(&frames(&mut peer)[0]);
    assert_eq!(request_body[0], "space:doc-lifecycle");
    assert_eq!(request_body[1]["lifecycle"], "trash");
    ack(&mut peer, epoch, id, json!({"timestamp":10}), 11);
    assert!(matches!(
        &peer.drain_events()[..],
        [PeerSyncEvent::Invalidated {
            inventory_changed: true
        }]
    ));
    peer.delete(a.clone(), 12).unwrap();
    let (id, request_body) = request(&frames(&mut peer)[0]);
    assert_eq!(request_body[0], "space:doc-lifecycle");
    assert_eq!(request_body[1]["lifecycle"], "delete");
    ack(
        &mut peer,
        epoch,
        id,
        json!({"timestamp":12,"deletedDocIds":["b"]}),
        13,
    );
    assert!(
        matches!(&peer.drain_events()[..], [PeerSyncEvent::Deleted { addresses }]
        if addresses == &[a, b])
    );
}

#[test]
fn deletion_cancels_unacknowledged_edits_without_canceling_other_retries() {
    for (version, protocol) in [(1, SyncProtocol::V1), (2, SyncProtocol::V2)] {
        for defer_deleted_push in [false, true]
            .into_iter()
            .filter(|defer| !defer || version == 2)
        {
            let mut ids = IdConverter::new("ws");
            ids.register_page_mapping("deleted", "old-deleted");
            let mut peer = LegacyDocumentPeer::with_protocol(
                scope(),
                SpaceKind::Workspace("ws".into()),
                ids,
                protocol,
            );
            peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
                .unwrap();
            let (epoch, _) = join(&mut peer, version, 1);
            let a = page(WorkspaceResource::Page("deleted".into()));
            let b = page(WorkspaceResource::Root);
            if !defer_deleted_push {
                peer.subscribe(std::slice::from_ref(&a), 5).unwrap();
                let (id, _) = request(&frames(&mut peer)[0]);
                ack(
                    &mut peer,
                    epoch,
                    id,
                    json!({"clientId":"socket","protocolVersion":version,"success":true}),
                    6,
                );
            }
            for (address, n) in [(a.clone(), 1), (b.clone(), 2)] {
                peer.push(
                    PushUpdate {
                        address,
                        seq: LocalSeq(n),
                        update_v1: vec![0, 0],
                        intent: PushIntent::Update,
                    },
                    10,
                )
                .unwrap();
            }
            let sent = frames(&mut peer);
            let (old_a_id, old_a) = request(&sent[0]);
            assert_eq!(
                old_a[0],
                if defer_deleted_push {
                    "space:join-batch"
                } else {
                    "space:push-doc-update"
                }
            );
            assert_eq!(request(&sent[1]).1[1]["docId"], "ws");
            peer.delete(a.clone(), 20).unwrap();
            let delete = frames(&mut peer)
                .into_iter()
                .find(|frame| {
                    frame.contains(if version == 1 {
                        "space:delete-doc"
                    } else {
                        "space:doc-lifecycle"
                    })
                })
                .unwrap();
            let (id, _) = request(&delete);
            assert_eq!(peer.pending_pushes(), 2, "version {version}");
            ack(
                &mut peer,
                epoch,
                id,
                json!({"success":true,"timestamp":24}),
                24,
            );
            assert!(peer.drain_events().iter().any(
                |event| matches!(event, PeerSyncEvent::Deleted { addresses } if addresses == std::slice::from_ref(&a))
            ));
            assert_eq!(peer.pending_pushes(), 1, "version {version}");
            let old_data = if defer_deleted_push {
                json!({"clientId":"socket","protocolVersion":version,"success":true})
            } else {
                json!({"accepted":true,"timestamp":25})
            };
            ack(&mut peer, epoch, old_a_id, old_data, 25);
            assert!(peer.drain_events().is_empty());
            frames(&mut peer);

            peer.on_input(PeerInput::Tick, 15_011).unwrap();
            let retried = frames(&mut peer);
            let [retry] = retried.as_slice() else {
                panic!("expected one retry, got {retried:?}")
            };
            let (_, message) = request(retry);
            assert_eq!(message[0], "space:push-doc-update");
            assert_eq!(message[1]["docId"], "ws");
            assert!(!peer.engine().joined_wire_doc_ids().contains("old-deleted"));
        }
    }
}

#[test]
fn timed_out_subscriptions_retry_only_still_desired_unjoined_documents() {
    let mut peer = LegacyDocumentPeer::new(
        scope(),
        SpaceKind::Workspace("ws".into()),
        IdConverter::new("ws"),
    );
    peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
        .unwrap();
    let (epoch, _) = join(&mut peer, 1, 1);
    let a = page(WorkspaceResource::Page("keep".into()));
    let b = page(WorkspaceResource::Page("cancel".into()));
    let c = page(WorkspaceResource::Page("new".into()));
    peer.subscribe(&[a.clone(), b.clone()], 10).unwrap();
    let sent = frames(&mut peer);
    assert_eq!(sent.len(), 1);
    peer.on_input(PeerInput::Tick, 15_010).unwrap();
    assert!(frames(&mut peer).is_empty());
    peer.unsubscribe(&[b], 15_020).unwrap();
    peer.on_input(PeerInput::Tick, 16_009).unwrap();
    assert!(frames(&mut peer).is_empty());
    peer.on_input(PeerInput::Tick, 16_010).unwrap();
    let sent = frames(&mut peer);
    let [retry] = sent.as_slice() else {
        panic!("expected one retry, got {sent:?}")
    };
    let (retry_id, message) = request(retry);
    assert_eq!(message[0], "space:join-batch");
    assert_eq!(message[1]["spaces"].as_array().unwrap().len(), 1);
    assert_eq!(message[1]["spaces"][0]["docId"], "keep");
    peer.subscribe(&[a.clone(), c.clone()], 16_011).unwrap();
    let sent = frames(&mut peer);
    let [request_c] = sent.as_slice() else {
        panic!("expected one new subscription, got {sent:?}")
    };
    let (id, message) = request(request_c);
    assert_eq!(message[1]["spaces"].as_array().unwrap().len(), 1);
    assert_eq!(message[1]["spaces"][0]["docId"], "new");
    let join_ok = json!({"clientId":"socket","protocolVersion":1,"success":true});
    ack(&mut peer, epoch, id, join_ok.clone(), 16_013);
    assert!(peer.drain_events().iter().any(
        |event| matches!(event, PeerSyncEvent::Subscribed { addresses } if addresses == std::slice::from_ref(&c))
    ));
    peer.on_input(PeerInput::Tick, 16_014).unwrap();
    assert!(frames(&mut peer).is_empty());
    ack(&mut peer, epoch, retry_id, join_ok, 16_020);
    assert!(peer.drain_events().iter().any(
        |event| matches!(event, PeerSyncEvent::Subscribed { addresses } if addresses == std::slice::from_ref(&a))
    ));
    peer.on_input(PeerInput::Tick, 17_050).unwrap();
    assert!(frames(&mut peer).is_empty());
}

fn raw_ack(peer: &mut LegacyDocumentPeer, epoch: u64, id: u64, payload: Value, now_ms: i64) {
    let frame = format!("43{id}{}", json!([payload]));
    peer.on_connection_input(epoch, PeerInput::Text(&frame), now_ms)
        .unwrap();
}

fn requests(peer: &mut LegacyDocumentPeer, op: &str) -> Vec<(u64, Value)> {
    frames(peer)
        .iter()
        .filter(|frame| frame.starts_with("42") && !frame.starts_with("42["))
        .map(|frame| request(frame))
        .filter(|(_, body)| body[0] == op)
        .collect()
}

#[test]
fn rejected_delete_restores_edits_in_sequence_and_rejoins_on_same_or_next_connection() {
    let cases = [
        Some((
            json!({"error":{"status":500,"name":"INTERNAL","message":"Retry"}}),
            PeerFailureReason::TransientNetwork,
        )),
        Some((
            json!({"error":{"status":429,"name":"RATE_LIMITED","message":"Retry","data":{"retryAfterMs":1000}}}),
            PeerFailureReason::RateLimited {
                retry_after_ms: Some(1000),
            },
        )),
        Some((
            json!({"error":{"status":403,"name":"READ_ONLY","message":"Read only"}}),
            PeerFailureReason::ReadOnly,
        )),
        Some((
            json!({"error":{"status":403,"name":"FORBIDDEN","message":"Forbidden"}}),
            PeerFailureReason::Protocol,
        )),
        None,
    ];
    for (version, protocol) in [(1, SyncProtocol::V1), (2, SyncProtocol::V2)] {
        for failure in &cases {
            let mut peer = LegacyDocumentPeer::with_protocol(
                scope(),
                SpaceKind::Workspace("ws".into()),
                IdConverter::new("ws"),
                protocol,
            );
            let join_ok = json!({"clientId":"socket","protocolVersion":version,"success":true});
            let doc = page(WorkspaceResource::Page("a".into()));
            let push = |seq: u64| PushUpdate {
                address: doc.clone(),
                seq: LocalSeq(seq),
                update_v1: vec![0, seq as u8],
                intent: PushIntent::Update,
            };
            peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
                .unwrap();
            let (epoch, _) = join(&mut peer, version, 1);
            peer.subscribe(std::slice::from_ref(&doc), 5).unwrap();
            let subscribed = requests(&mut peer, "space:join-batch");
            assert_eq!(subscribed.len(), 1);
            ack(&mut peer, epoch, subscribed[0].0, join_ok.clone(), 6);
            peer.drain_events();
            peer.push(push(1), 7).unwrap();
            let first = requests(&mut peer, "space:push-doc-update");
            assert_eq!(first.len(), 1);
            let delete_op = if version == 1 {
                "space:delete-doc"
            } else {
                "space:doc-lifecycle"
            };
            peer.delete(doc.clone(), 10).unwrap();
            let delete = requests(&mut peer, delete_op);
            assert_eq!(delete.len(), 1);
            peer.push(push(2), 11).unwrap();
            peer.subscribe(std::slice::from_ref(&doc), 12).unwrap();
            assert!(frames(&mut peer).is_empty());
            assert_eq!(peer.pending_pushes(), 2);
            let snapshot = peer.engine().snapshot();
            assert!(snapshot.offline_queue.is_empty());
            assert_eq!(snapshot.pending_deletes.len(), 1);
            assert_eq!(snapshot.pending_deletes[0].updates.len(), 2);
            assert!(!peer.engine().joined_wire_doc_ids().contains("a"));
            ack(
                &mut peer,
                epoch,
                first[0].0,
                json!({"accepted":true,"timestamp":13}),
                13,
            );
            assert!(peer.drain_events().is_empty());

            let (next_epoch, now) = if let Some((payload, reason)) = failure {
                raw_ack(&mut peer, epoch, delete[0].0, payload.clone(), 20);
                assert!(matches!(
                    peer.drain_events().as_slice(),
                    [PeerSyncEvent::RequestFailed { operation: PeerOperation::Delete, address: Some(address), reason: actual }]
                    if address == &doc && actual == reason
                ));
                (epoch, 20)
            } else {
                peer.on_connection_input(epoch, PeerInput::TransportLost("disconnect"), 20)
                    .unwrap();
                peer.on_input(PeerInput::Tick, 1020).unwrap();
                let next_epoch = join(&mut peer, version, 1021).0;
                let resent = requests(&mut peer, delete_op);
                assert_eq!(resent.len(), 1);
                raw_ack(
                    &mut peer,
                    next_epoch,
                    resent[0].0,
                    json!({"error":{"status":500,"name":"INTERNAL","message":"Retry"}}),
                    1021,
                );
                assert!(matches!(
                    peer.drain_events().as_slice(),
                    [PeerSyncEvent::RequestFailed { operation: PeerOperation::Delete, address: Some(address), .. }]
                    if address == &doc
                ));
                (next_epoch, 1021)
            };
            let mut pushed = Vec::new();
            let mut joined = false;
            for frame in frames(&mut peer)
                .into_iter()
                .filter(|frame| frame.starts_with("42"))
            {
                let (id, data) = request(&frame);
                match data[0].as_str() {
                    Some("space:join-batch") => {
                        assert_eq!(data[1]["spaces"][0]["docId"], "a");
                        joined = true;
                        ack(&mut peer, next_epoch, id, join_ok.clone(), now + 1);
                    }
                    Some("space:push-doc-update") => pushed.push((id, data)),
                    other => panic!("unexpected operation {other:?}"),
                }
            }
            pushed.extend(requests(&mut peer, "space:push-doc-update"));
            assert!(joined);
            assert_eq!(
                pushed
                    .iter()
                    .map(|(_, body)| body[1]["update"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["AAE=", "AAI="],
            );
            for (id, _) in pushed {
                ack(
                    &mut peer,
                    next_epoch,
                    id,
                    json!({"accepted":true,"timestamp":now + 2}),
                    now + 2,
                );
            }
            let seqs: Vec<_> = peer
                .drain_events()
                .into_iter()
                .filter_map(|event| match event {
                    PeerSyncEvent::Committed { receipt, .. } => Some(receipt.seq),
                    _ => None,
                })
                .collect();
            assert_eq!(seqs, [LocalSeq(1), LocalSeq(2)]);
            assert_eq!(peer.pending_pushes(), 0);
        }
    }
}

#[test]
fn subscription_errors_obey_backoff_and_unsubscribe() {
    let cases = [
        (
            json!({"error":{"status":429,"name":"RATE_LIMITED","message":"Retry","data":{"retryAfterMs":1000}}}),
            1100,
        ),
        (
            json!({"error":{"status":429,"name":"RATE_LIMITED","message":"Retry","data":{"retryAfterMs":1400}}}),
            1500,
        ),
        (
            json!({"error":{"status":500,"name":"INTERNAL","message":"Retry"}}),
            1100,
        ),
        (json!({"other":true}), 1100),
    ];
    for (payload, deadline) in cases {
        for unsubscribe in [false, true] {
            let mut peer = LegacyDocumentPeer::new(
                scope(),
                SpaceKind::Workspace("ws".into()),
                IdConverter::new("ws"),
            );
            peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
                .unwrap();
            let (epoch, _) = join(&mut peer, 1, 1);
            let a = page(WorkspaceResource::Page("page-1".into()));
            let b = page(WorkspaceResource::Page("page-2".into()));
            peer.subscribe(std::slice::from_ref(&a), 10).unwrap();
            let req = requests(&mut peer, "space:join-batch");
            assert_eq!(req.len(), 1);
            raw_ack(&mut peer, epoch, req[0].0, payload.clone(), 100);
            peer.subscribe(&[b], deadline - 1).unwrap();
            let next = requests(&mut peer, "space:join-batch");
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].1[1]["spaces"][0]["docId"], "page-2");
            assert_eq!(next[0].1[1]["spaces"].as_array().unwrap().len(), 1);
            peer.on_input(PeerInput::Tick, deadline - 1).unwrap();
            assert!(frames(&mut peer).is_empty());
            if unsubscribe {
                peer.unsubscribe(&[a], deadline - 1).unwrap();
            }
            peer.on_input(PeerInput::Tick, deadline).unwrap();
            let retried = requests(&mut peer, "space:join-batch");
            if unsubscribe {
                assert!(retried.is_empty());
            } else {
                assert_eq!(retried.len(), 1);
                assert_eq!(retried[0].1[1]["spaces"][0]["docId"], "page-1");
            }
        }
    }
}

#[test]
fn terminal_missing_doc_drops_shelved_edits_and_never_rejoins() {
    for (version, protocol, delete_op) in [
        (1, SyncProtocol::V1, "space:delete-doc"),
        (2, SyncProtocol::V2, "space:doc-lifecycle"),
    ] {
        let mut peer = LegacyDocumentPeer::with_protocol(
            scope(),
            SpaceKind::Workspace("ws".into()),
            IdConverter::new("ws"),
            protocol,
        );
        peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
            .unwrap();
        let (epoch, _) = join(&mut peer, version, 1);
        let doc = page(WorkspaceResource::Page("page-1".into()));
        peer.delete(doc.clone(), 10).unwrap();
        let delete = requests(&mut peer, delete_op);
        peer.subscribe(std::slice::from_ref(&doc), 11).unwrap();
        peer.push(
            PushUpdate {
                address: doc.clone(),
                seq: LocalSeq(1),
                update_v1: vec![0, 0],
                intent: PushIntent::Update,
            },
            12,
        )
        .unwrap();
        assert!(frames(&mut peer).is_empty());
        raw_ack(
            &mut peer,
            epoch,
            delete[0].0,
            json!({"error":{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"Missing"}}),
            13,
        );
        assert_eq!(
            peer.drain_events(),
            [PeerSyncEvent::Deleted {
                addresses: vec![doc]
            }]
        );
        assert_eq!(peer.pending_pushes(), 0);
        assert!(peer.engine().snapshot().offline_queue.is_empty());
        peer.on_input(PeerInput::Tick, 15_010).unwrap();
        assert!(frames(&mut peer).is_empty());
    }
}

fn begin_delete_with_shelved_update(
    version: u8,
    protocol: SyncProtocol,
) -> (LegacyDocumentPeer, u64, DocAddress, u64) {
    let mut peer = LegacyDocumentPeer::with_protocol(
        scope(),
        SpaceKind::Workspace("ws".into()),
        IdConverter::new("ws"),
        protocol,
    );
    peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
        .unwrap();
    let (epoch, _) = join(&mut peer, version, 1);
    let doc = page(WorkspaceResource::Page("page-1".into()));
    peer.subscribe(std::slice::from_ref(&doc), 5).unwrap();
    let subscription = requests(&mut peer, "space:join-batch")[0].0;
    ack(
        &mut peer,
        epoch,
        subscription,
        json!({"clientId":"socket","protocolVersion":version,"success":true}),
        6,
    );
    peer.drain_events();
    peer.delete(doc.clone(), 10).unwrap();
    let delete_op = match protocol {
        SyncProtocol::V1 => "space:delete-doc",
        SyncProtocol::V2 => "space:doc-lifecycle",
    };
    let delete = requests(&mut peer, delete_op)[0].0;
    peer.push(
        PushUpdate {
            address: doc.clone(),
            seq: LocalSeq(1),
            update_v1: vec![0, 0],
            intent: PushIntent::Update,
        },
        11,
    )
    .unwrap();
    assert!(frames(&mut peer).is_empty());
    (peer, epoch, doc, delete)
}

#[test]
fn v1_delete_requires_explicit_success_and_preserves_state_on_invalid_ack() {
    let cases = [
        (json!({"success":true}), Some(true)),
        (json!({"success":false}), Some(false)),
        (json!({}), None),
        (json!({"success":null}), None),
        (json!({"success":"invalid"}), None),
    ];
    for (body, success) in cases {
        for disconnect in [false, true]
            .into_iter()
            .filter(|disconnect| !disconnect || success.is_none())
        {
            let (mut peer, epoch, doc, delete) =
                begin_delete_with_shelved_update(1, SyncProtocol::V1);
            ack(&mut peer, epoch, delete, body.clone(), 13);
            if success == Some(true) {
                assert_eq!(
                    peer.drain_events(),
                    [PeerSyncEvent::Deleted {
                        addresses: vec![doc]
                    }]
                );
                assert_eq!(peer.pending_pushes(), 0);
                assert!(peer.engine().snapshot().offline_queue.is_empty());
                assert!(!peer.engine().joined_wire_doc_ids().contains("page-1"));
                assert!(requests(&mut peer, "space:push-doc-update").is_empty());
                continue;
            }
            assert!(matches!(peer.drain_events().as_slice(),
                [PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Delete, address: Some(address),
                    reason: PeerFailureReason::Protocol,
                }] if address == &doc
            ));
            assert_eq!(peer.pending_pushes(), 1);
            let snapshot = peer.engine().snapshot();
            if success == Some(false) {
                assert_eq!(snapshot.offline_queue.len(), 1);
                assert!(snapshot.pending_deletes.is_empty());
            } else {
                assert!(snapshot.offline_queue.is_empty());
                assert_eq!(snapshot.pending_deletes[0].updates.len(), 1);
            }
            assert!(!peer.engine().joined_wire_doc_ids().contains("page-1"));

            let epoch = if success == Some(false) {
                epoch
            } else {
                assert!(frames(&mut peer).is_empty());
                if disconnect {
                    peer.on_connection_input(epoch, PeerInput::TransportLost("disconnect"), 14)
                        .unwrap();
                    peer.on_input(PeerInput::Tick, 1014).unwrap();
                    let epoch = join(&mut peer, 1, 1015).0;
                    let resent = requests(&mut peer, "space:delete-doc");
                    assert_eq!(resent.len(), 1);
                    ack(
                        &mut peer,
                        epoch,
                        resent[0].0,
                        json!({"success":false}),
                        1015,
                    );
                    assert!(matches!(
                        peer.drain_events().as_slice(),
                        [PeerSyncEvent::RequestFailed {
                            operation: PeerOperation::Delete,
                            ..
                        }]
                    ));
                    epoch
                } else {
                    peer.delete(doc.clone(), 14).unwrap();
                    let retry = requests(&mut peer, "space:delete-doc")[0].0;
                    assert_ne!(retry, delete);
                    ack(&mut peer, epoch, retry, json!({"success":false}), 15);
                    assert!(matches!(
                        peer.drain_events().as_slice(),
                        [PeerSyncEvent::RequestFailed {
                            operation: PeerOperation::Delete,
                            ..
                        }]
                    ));
                    epoch
                }
            };
            let sent = frames(&mut peer);
            assert_eq!(sent.len(), 2);
            let (subscription, join_body) = request(&sent[0]);
            assert_eq!(join_body[0], "space:join-batch");
            assert_eq!(join_body[1]["spaces"][0]["docId"], "page-1");
            assert_eq!(request(&sent[1]).1[0], "space:push-doc-update");
            assert_eq!(request(&sent[1]).1[1]["docId"], "page-1");
            ack(
                &mut peer,
                epoch,
                subscription,
                json!({"clientId":"socket","protocolVersion":1,"success":true}),
                1016,
            );
            assert!(peer.engine().joined_wire_doc_ids().contains("page-1"));
        }
    }
}

#[test]
fn timed_out_delete_waits_for_confirmation_from_original_or_retry() {
    for (version, protocol, op, result) in [
        (
            1,
            SyncProtocol::V1,
            "space:delete-doc",
            json!({"data":{"success":true}}),
        ),
        (
            2,
            SyncProtocol::V2,
            "space:doc-lifecycle",
            json!({"data":{"timestamp":15011}}),
        ),
        (
            2,
            SyncProtocol::V2,
            "space:doc-lifecycle",
            json!({"error":{
                "status":404,"name":"DOC_NOT_FOUND","message":"Missing"
            }}),
        ),
    ] {
        for retry in [false, true] {
            let (mut peer, epoch, doc, original) =
                begin_delete_with_shelved_update(version, protocol);
            peer.on_input(PeerInput::Tick, 15_010).unwrap();
            assert!(matches!(
                peer.drain_events().as_slice(),
                [PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Delete,
                    reason: PeerFailureReason::TransientNetwork,
                    ..
                }]
            ));
            assert_eq!(peer.pending_pushes(), 1);
            assert!(frames(&mut peer).is_empty());
            assert!(!peer.engine().joined_wire_doc_ids().contains("page-1"));

            let confirmed = if retry {
                peer.delete(doc.clone(), 15_011).unwrap();
                peer.delete(doc.clone(), 15_011).unwrap();
                let sent = frames(&mut peer);
                assert_eq!(sent.len(), 1);
                let (new_ack, message) = request(&sent[0]);
                assert_eq!(message[0], op);
                assert_ne!(new_ack, original);
                assert_eq!(peer.pending_pushes(), 1);
                new_ack
            } else {
                original
            };
            raw_ack(&mut peer, epoch, confirmed, result.clone(), 15_011);
            assert_eq!(
                peer.drain_events(),
                [PeerSyncEvent::Deleted {
                    addresses: vec![doc]
                }]
            );
            assert_eq!(peer.pending_pushes(), 0);
            assert!(peer.engine().snapshot().offline_queue.is_empty());
            assert!(requests(&mut peer, "space:push-doc-update").is_empty());
            raw_ack(&mut peer, epoch, original, result.clone(), 15_012);
            assert!(peer.drain_events().is_empty());
        }
    }
}

#[test]
fn late_delete_rejection_replays_writes_only_when_other_attempts_are_resolved() {
    for retry in [false, true] {
        let (mut peer, epoch, doc, original) =
            begin_delete_with_shelved_update(1, SyncProtocol::V1);
        peer.unsubscribe(std::slice::from_ref(&doc), 12).unwrap();
        frames(&mut peer);
        peer.on_input(PeerInput::Tick, 15_010).unwrap();
        peer.drain_events();
        assert!(frames(&mut peer).is_empty());
        if retry {
            peer.delete(doc.clone(), 15_011).unwrap();
            let newer = requests(&mut peer, "space:delete-doc")[0].0;
            ack(&mut peer, epoch, newer, json!({"success":false}), 15_011);
            assert!(frames(&mut peer).is_empty());
            assert_eq!(peer.pending_pushes(), 1);
            peer.drain_events();
        }
        raw_ack(
            &mut peer,
            epoch,
            original,
            json!({"error":{"status":500,"name":"INTERNAL","message":"Retry"}}),
            15_012,
        );
        assert!(matches!(
            peer.drain_events().as_slice(),
            [PeerSyncEvent::RequestFailed {
                operation: PeerOperation::Delete,
                ..
            }]
        ));
        assert!(!peer.engine().joined_wire_doc_ids().contains("page-1"));
        let sent = frames(&mut peer);
        assert_eq!(sent.len(), 1);
        let (push, message) = request(&sent[0]);
        assert_eq!(message[0], "space:push-doc-update");
        assert_eq!(message[1]["docId"], "page-1");
        ack(
            &mut peer,
            epoch,
            push,
            json!({"accepted":true,"timestamp":15013}),
            15_013,
        );
        assert!(matches!(peer.drain_events().as_slice(),
            [PeerSyncEvent::Committed { receipt, .. }] if receipt.address == doc && receipt.seq == LocalSeq(1)
        ));
    }
}

#[test]
fn unconfirmed_delete_survives_reconnect_and_is_sent_before_other_edits() {
    let rejected = json!({"data":{"success":false}});
    let cases = [
        (false, None),
        (true, Some(json!({"data":{"success":true}}))),
        (
            true,
            Some(json!({"error":{
                "status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"Missing"
            }})),
        ),
        (true, Some(rejected.clone())),
    ];
    for (lose_reply, resent_result) in cases {
        let mut peer = LegacyDocumentPeer::new(
            scope(),
            SpaceKind::Workspace("ws".into()),
            IdConverter::new("ws"),
        );
        peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
            .unwrap();
        let (epoch, _) = join(&mut peer, 1, 1);
        let removed = page(WorkspaceResource::Page("removed".into()));
        let kept = page(WorkspaceResource::Page("kept".into()));
        for (seq, doc) in [(1, &removed), (2, &kept)] {
            peer.push(
                PushUpdate {
                    address: doc.clone(),
                    seq: LocalSeq(seq),
                    update_v1: vec![0, seq as u8],
                    intent: PushIntent::Update,
                },
                5,
            )
            .unwrap();
        }
        assert_eq!(requests(&mut peer, "space:push-doc-update").len(), 2);
        peer.delete(removed.clone(), 10).unwrap();
        let delete = requests(&mut peer, "space:delete-doc");
        assert_eq!(delete.len(), 1);
        if !lose_reply {
            ack(&mut peer, epoch, delete[0].0, json!({"success":true}), 11);
            assert_eq!(
                peer.drain_events(),
                [PeerSyncEvent::Deleted {
                    addresses: vec![removed.clone()]
                }]
            );
        }
        peer.on_connection_input(epoch, PeerInput::TransportLost("disconnect"), 20)
            .unwrap();
        peer.drain_events();
        peer.on_input(PeerInput::Tick, 1020).unwrap();
        let epoch = join(&mut peer, 1, 1021).0;
        let sent: Vec<_> = frames(&mut peer)
            .iter()
            .filter(|frame| frame.starts_with("42") && !frame.starts_with("42["))
            .map(|frame| request(frame))
            .collect();
        let operations: Vec<_> = sent
            .iter()
            .map(|(_, body)| {
                (
                    body[0].as_str().unwrap().to_owned(),
                    body[1]["docId"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let pushed = ("space:push-doc-update".to_owned(), "kept".to_owned());
        let resent = ("space:delete-doc".to_owned(), "removed".to_owned());
        if lose_reply {
            assert_eq!(operations, [resent, pushed]);
        } else {
            assert_eq!(operations, [pushed]);
        }
        let Some(result) = resent_result else {
            continue;
        };
        raw_ack(&mut peer, epoch, sent[0].0, result.clone(), 1022);
        let pushes = requests(&mut peer, "space:push-doc-update");
        if result == rejected {
            assert!(matches!(
                peer.drain_events().as_slice(),
                [PeerSyncEvent::RequestFailed { operation: PeerOperation::Delete, address: Some(address), .. }]
                if address == &removed
            ));
            assert_eq!(pushes.len(), 1);
            assert_eq!(pushes[0].1[1]["docId"], "removed");
            assert_eq!(pushes[0].1[1]["update"], "AAE=");
            assert_eq!(peer.pending_pushes(), 2);
        } else {
            assert_eq!(
                peer.drain_events(),
                [PeerSyncEvent::Deleted {
                    addresses: vec![removed.clone()]
                }]
            );
            assert!(pushes.is_empty());
            assert_eq!(peer.pending_pushes(), 1);
            assert!(peer.engine().snapshot().pending_deletes.is_empty());
        }
    }
}

#[test]
fn permission_generation_change_rejoins_and_replays_original_push() {
    let mut peer = LegacyDocumentPeer::with_protocol(
        scope(),
        SpaceKind::Workspace("ws".into()),
        IdConverter::new("ws"),
        SyncProtocol::V2,
    );
    peer.on_input(PeerInput::Connect(ConnectionAuth::Browser), 0)
        .unwrap();
    let (epoch, _) = join(&mut peer, 2, 1);
    let address = page(WorkspaceResource::Root);
    peer.push(
        PushUpdate {
            address: address.clone(),
            seq: LocalSeq(17),
            update_v1: vec![0, 0],
            intent: PushIntent::Update,
        },
        10,
    )
    .unwrap();
    let (id, original) = request(&frames(&mut peer)[0]);
    let stale = |id| {
        format!(
            "43{id}{}",
            json!([{"error":{
                "status":503, "name":"SYNC_PERMISSION_GENERATION_CHANGED",
                "code":"SERVICE_UNAVAILABLE", "message":"Permission generation changed",
            }}])
        )
    };
    peer.on_connection_input(epoch, PeerInput::Text(&stale(id)), 11)
        .unwrap();
    let sent = frames(&mut peer);
    assert_eq!(sent.len(), 1);
    let (rejoin, join_payload) = request(&sent[0]);
    assert_eq!(join_payload[0], "space:join-batch");
    assert_eq!(
        join_payload[1]["spaces"],
        json!([{"spaceId":"ws", "spaceType":"workspace", "docId":"ws"}])
    );
    assert!(peer.drain_events().is_empty());
    assert_eq!(peer.pending_pushes(), 1);
    let joined = || json!({"clientId":"socket","protocolVersion":2,"success":true});
    ack(&mut peer, epoch, rejoin, joined(), 12);
    let (replay, sent) = request(&frames(&mut peer)[0]);
    assert_eq!(sent, original);

    peer.on_connection_input(epoch, PeerInput::Text(&stale(replay)), 13)
        .unwrap();
    assert!(frames(&mut peer).is_empty());
    assert_eq!(peer.pending_pushes(), 1);
    peer.on_input(PeerInput::Tick, 1_013).unwrap();
    let (rejoin, sent) = request(&frames(&mut peer)[0]);
    assert_eq!(sent, join_payload);
    ack(&mut peer, epoch, rejoin, joined(), 1_014);
    let (id, sent) = request(&frames(&mut peer)[0]);
    assert_eq!(sent, original);
    ack(
        &mut peer,
        epoch,
        id,
        json!({"accepted":true,"timestamp":1015}),
        1_015,
    );
    let receipts: Vec<_> = peer
        .drain_events()
        .into_iter()
        .filter_map(|event| match event {
            PeerSyncEvent::Committed { receipt, .. } => Some(receipt),
            _ => None,
        })
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].seq, LocalSeq(17));
    assert_eq!(receipts[0].address, address);
    assert_eq!(peer.pending_pushes(), 0);
}
