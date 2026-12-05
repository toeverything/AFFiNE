//! Shell events for the document peers of the cloud runtime.
//!
//! Each `PeerSyncEvent` becomes one `peerEvent` JSON object with the origin, the user ID, and
//! the workspace ID of its peer, so the shell can tell an invalidation or a remote update from
//! a heartbeat. Binary payloads are standard base64.

use affine_store::{DocAddress, PeerFailureReason, PeerOperation, PeerSyncEvent};
use serde_json::{Value, json};

use super::transport::PeerKey;

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(
                    BASE64[((triple >> (18 - 6 * i)) & 0x3F) as usize],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}
fn doc_id(key: &PeerKey, address: &DocAddress) -> Value {
    address
        .workspace_storage_key(&key.scope, &key.workspace_id)
        .map_or(Value::Null, Value::String)
}

fn doc_ids(key: &PeerKey, addresses: &[DocAddress]) -> Value {
    Value::Array(
        addresses
            .iter()
            .map(|address| doc_id(key, address))
            .collect(),
    )
}

fn optional_doc_id(key: &PeerKey, address: Option<&DocAddress>) -> Value {
    address.map_or(Value::Null, |address| doc_id(key, address))
}

fn operation_name(operation: &PeerOperation) -> &'static str {
    match operation {
        PeerOperation::Connect => "connect",
        PeerOperation::Load => "load",
        PeerOperation::Subscribe => "subscribe",
        PeerOperation::InspectInventory => "inspectInventory",
        PeerOperation::Push => "push",
        PeerOperation::Delete => "delete",
    }
}

fn failure(reason: &PeerFailureReason) -> (&'static str, Value) {
    match reason {
        PeerFailureReason::TransientNetwork => ("transientNetwork", Value::Null),
        PeerFailureReason::RateLimited { retry_after_ms } => ("rateLimited", json!(retry_after_ms)),
        PeerFailureReason::QuotaExceeded => ("quotaExceeded", Value::Null),
        PeerFailureReason::ReadOnly => ("readOnly", Value::Null),
        PeerFailureReason::Protocol => ("protocol", Value::Null),
    }
}

/// The shell event of one peer event.
pub(crate) fn peer_event(key: &PeerKey, event: &PeerSyncEvent) -> Value {
    let (name, mut detail) = match event {
        PeerSyncEvent::Ready => ("ready", json!({})),
        PeerSyncEvent::Subscribed { addresses } => {
            ("subscribed", json!({ "docIds": doc_ids(key, addresses) }))
        }
        PeerSyncEvent::Loaded {
            address,
            diff,
            timestamp_ms,
        } => (
            "docLoaded",
            json!({
                "docId": doc_id(key, address),
                "stateVector": base64(&diff.state_vector_v1),
                "update": base64(&diff.update_v1),
                "timestampMs": timestamp_ms,
            }),
        ),
        PeerSyncEvent::Missing { address } => {
            ("docMissing", json!({ "docId": doc_id(key, address) }))
        }
        PeerSyncEvent::Committed {
            receipt,
            timestamp_ms,
        } => (
            "committed",
            json!({
                "docId": doc_id(key, &receipt.address),
                "seq": receipt.seq.0,
                "timestampMs": timestamp_ms,
            }),
        ),
        PeerSyncEvent::Inventory { timestamps } => {
            let timestamps: serde_json::Map<String, Value> = timestamps
                .iter()
                .filter_map(|(address, ms)| {
                    address
                        .workspace_storage_key(&key.scope, &key.workspace_id)
                        .map(|id| (id, json!(ms)))
                })
                .collect();
            ("inventory", json!({ "timestamps": timestamps }))
        }
        PeerSyncEvent::Deleted { addresses } => {
            ("deleted", json!({ "docIds": doc_ids(key, addresses) }))
        }
        PeerSyncEvent::Updated {
            address,
            updates_v1,
            timestamp_ms,
        } => (
            "remoteUpdate",
            json!({
                "docId": doc_id(key, address),
                "updates": updates_v1.iter().map(|update| base64(update)).collect::<Vec<_>>(),
                "timestampMs": timestamp_ms,
            }),
        ),
        PeerSyncEvent::Invalidated { inventory_changed } => (
            "invalidated",
            json!({ "inventoryChanged": inventory_changed }),
        ),
        PeerSyncEvent::AwarenessRequested { address } => (
            "awarenessRequested",
            json!({ "docId": doc_id(key, address) }),
        ),
        PeerSyncEvent::Awareness { address, update_v1 } => (
            "awareness",
            json!({ "docId": doc_id(key, address), "update": base64(update_v1) }),
        ),
        PeerSyncEvent::AuthRequired { address } => (
            "authRequired",
            json!({ "docId": optional_doc_id(key, address.as_ref()) }),
        ),
        PeerSyncEvent::PermissionRevoked { address } => (
            "permissionRevoked",
            json!({ "docId": optional_doc_id(key, address.as_ref()) }),
        ),
        PeerSyncEvent::RequestFailed {
            operation,
            address,
            reason,
        } => {
            let (reason, retry_after_ms) = failure(reason);
            (
                "requestFailed",
                json!({
                    "operation": operation_name(operation),
                    "docId": optional_doc_id(key, address.as_ref()),
                    "reason": reason,
                    "retryAfterMs": retry_after_ms,
                }),
            )
        }
        PeerSyncEvent::Disconnected => ("disconnected", json!({})),
    };
    detail["type"] = json!("peerEvent");
    detail["event"] = json!(name);
    detail["origin"] = json!(key.scope.origin.as_str());
    detail["userId"] = json!(key.scope.user_id);
    detail["workspaceId"] = json!(key.workspace_id);
    detail
}

#[cfg(test)]
mod tests {
    use affine_store::{AccountScope, CanonicalOrigin, DocDiff, DocRoute, WorkspaceResource};

    use super::*;

    #[test]
    fn peer_events_carry_their_scope_and_payloads() {
        let key = PeerKey {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
                user_id: "u1".into(),
            },
            workspace_id: "ws".into(),
        };
        let root = DocAddress {
            scope: key.scope.clone(),
            route: DocRoute::Workspace {
                id: "ws".into(),
                resource: WorkspaceResource::Root,
            },
        };
        let cases = [
            (
                PeerSyncEvent::Invalidated {
                    inventory_changed: true,
                },
                json!({"event": "invalidated", "inventoryChanged": true}),
            ),
            (
                PeerSyncEvent::Loaded {
                    address: root.clone(),
                    diff: DocDiff {
                        state_vector_v1: vec![0],
                        update_v1: b"hello".to_vec(),
                    },
                    timestamp_ms: 7,
                },
                json!({"event": "docLoaded", "docId": "ws", "stateVector": "AA==", "update": "aGVsbG8=", "timestampMs": 7}),
            ),
            (
                PeerSyncEvent::RequestFailed {
                    operation: PeerOperation::Push,
                    address: None,
                    reason: PeerFailureReason::RateLimited {
                        retry_after_ms: Some(60_000),
                    },
                },
                json!({"event": "requestFailed", "operation": "push", "docId": null, "reason": "rateLimited", "retryAfterMs": 60_000}),
            ),
        ];
        for (event, expected) in cases {
            let value = peer_event(&key, &event);
            for (field, want) in expected.as_object().expect("object") {
                assert_eq!(&value[field], want, "{field} of {event:?}");
            }
            assert_eq!(
                (
                    &value["type"],
                    &value["origin"],
                    &value["userId"],
                    &value["workspaceId"]
                ),
                (
                    &json!("peerEvent"),
                    &json!("https://app.affine.pro"),
                    &json!("u1"),
                    &json!("ws")
                )
            );
        }
    }
}
