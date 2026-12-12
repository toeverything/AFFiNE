//! Shell events for the document peers of the cloud runtime.
//!
//! Each event carries the origin, user ID, and workspace ID of its peer.
//! Binary payloads use padded standard base64.

use affine_store::{DocAddress, PeerFailureReason, PeerOperation, PeerSyncEvent};
use base64::{Engine, engine::general_purpose::STANDARD};
use indexmap::IndexMap;
use serde::{Serialize, Serializer, ser::SerializeSeq};
use serde_json::Value;

use super::PeerKey;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PeerEvent<'a> {
    #[serde(flatten)]
    detail: Detail<'a>,
    #[serde(rename = "type")]
    kind: &'static str,
    event: &'static str,
    origin: &'a str,
    user_id: &'a str,
    workspace_id: &'a str,
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Detail<'a> {
    Empty {},
    Document {
        doc_id: Option<String>,
    },
    Documents {
        doc_ids: Vec<Option<String>>,
    },
    Loaded {
        doc_id: Option<String>,
        state_vector: Base64<'a>,
        update: Base64<'a>,
        timestamp_ms: i64,
    },
    Committed {
        doc_id: Option<String>,
        seq: u64,
        timestamp_ms: i64,
    },
    Inventory {
        timestamps: IndexMap<String, i64>,
    },
    Updated {
        doc_id: Option<String>,
        updates: Base64List<'a>,
        timestamp_ms: i64,
    },
    Invalidated {
        inventory_changed: bool,
    },
    Awareness {
        doc_id: Option<String>,
        update: Base64<'a>,
    },
    RequestFailed {
        operation: &'static str,
        doc_id: Option<String>,
        reason: &'static str,
        retry_after_ms: Option<u64>,
    },
}

struct Base64<'a>(&'a [u8]);

impl Serialize for Base64<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(self.0))
    }
}

struct Base64List<'a>(&'a [Vec<u8>]);

impl Serialize for Base64List<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for update in self.0 {
            seq.serialize_element(&Base64(update))?;
        }
        seq.end()
    }
}

fn doc_id(key: &PeerKey, address: &DocAddress) -> Option<String> {
    address.workspace_storage_key(&key.scope, &key.workspace_id)
}

fn doc_ids(key: &PeerKey, addresses: &[DocAddress]) -> Vec<Option<String>> {
    addresses
        .iter()
        .map(|address| doc_id(key, address))
        .collect()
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

fn failure(reason: &PeerFailureReason) -> (&'static str, Option<u64>) {
    match reason {
        PeerFailureReason::TransientNetwork => ("transientNetwork", None),
        PeerFailureReason::RateLimited { retry_after_ms } => ("rateLimited", *retry_after_ms),
        PeerFailureReason::QuotaExceeded => ("quotaExceeded", None),
        PeerFailureReason::ReadOnly => ("readOnly", None),
        PeerFailureReason::Protocol => ("protocol", None),
    }
}

/// Build the shell event for a document peer.
pub fn peer_event(key: &PeerKey, event: &PeerSyncEvent) -> Value {
    serde_json::to_value(build_peer_event(key, event)).unwrap_or(Value::Null)
}

/// Encode the shell event for a document peer as JSON.
pub fn peer_event_json(key: &PeerKey, event: &PeerSyncEvent) -> String {
    match event {
        PeerSyncEvent::Updated { .. } | PeerSyncEvent::Loaded { .. } => {
            peer_event(key, event).to_string()
        }
        _ => serde_json::to_string(&build_peer_event(key, event)).unwrap_or_else(|_| "null".into()),
    }
}

fn build_peer_event<'a>(key: &'a PeerKey, event: &'a PeerSyncEvent) -> PeerEvent<'a> {
    let (event, detail) = match event {
        PeerSyncEvent::Ready => ("ready", Detail::Empty {}),
        PeerSyncEvent::Subscribed { addresses } => (
            "subscribed",
            Detail::Documents {
                doc_ids: doc_ids(key, addresses),
            },
        ),
        PeerSyncEvent::Unsubscribed { addresses } => (
            "unsubscribed",
            Detail::Documents {
                doc_ids: doc_ids(key, addresses),
            },
        ),
        PeerSyncEvent::Loaded {
            address,
            diff,
            timestamp_ms,
        } => (
            "docLoaded",
            Detail::Loaded {
                doc_id: doc_id(key, address),
                state_vector: Base64(&diff.state_vector_v1),
                update: Base64(&diff.update_v1),
                timestamp_ms: *timestamp_ms,
            },
        ),
        PeerSyncEvent::Missing { address } => (
            "docMissing",
            Detail::Document {
                doc_id: doc_id(key, address),
            },
        ),
        PeerSyncEvent::Committed {
            receipt,
            timestamp_ms,
        } => (
            "committed",
            Detail::Committed {
                doc_id: doc_id(key, &receipt.address),
                seq: receipt.seq.0,
                timestamp_ms: *timestamp_ms,
            },
        ),
        PeerSyncEvent::Inventory { timestamps } => (
            "inventory",
            Detail::Inventory {
                timestamps: timestamps
                    .iter()
                    .filter_map(|(address, ms)| doc_id(key, address).map(|id| (id, *ms)))
                    .collect(),
            },
        ),
        PeerSyncEvent::Deleted { addresses } => (
            "deleted",
            Detail::Documents {
                doc_ids: doc_ids(key, addresses),
            },
        ),
        PeerSyncEvent::Updated {
            address,
            updates_v1,
            timestamp_ms,
        } => (
            "remoteUpdate",
            Detail::Updated {
                doc_id: doc_id(key, address),
                updates: Base64List(updates_v1),
                timestamp_ms: *timestamp_ms,
            },
        ),
        PeerSyncEvent::Invalidated { inventory_changed } => (
            "invalidated",
            Detail::Invalidated {
                inventory_changed: *inventory_changed,
            },
        ),
        PeerSyncEvent::AwarenessRequested { address } => (
            "awarenessRequested",
            Detail::Document {
                doc_id: doc_id(key, address),
            },
        ),
        PeerSyncEvent::Awareness { address, update_v1 } => (
            "awareness",
            Detail::Awareness {
                doc_id: doc_id(key, address),
                update: Base64(update_v1),
            },
        ),
        PeerSyncEvent::AuthRequired { address } => (
            "authRequired",
            Detail::Document {
                doc_id: address.as_ref().and_then(|address| doc_id(key, address)),
            },
        ),
        PeerSyncEvent::PermissionRevoked { address } => (
            "permissionRevoked",
            Detail::Document {
                doc_id: address.as_ref().and_then(|address| doc_id(key, address)),
            },
        ),
        PeerSyncEvent::RequestFailed {
            operation,
            address,
            reason,
        } => {
            let (reason, retry_after_ms) = failure(reason);
            (
                "requestFailed",
                Detail::RequestFailed {
                    operation: operation_name(operation),
                    doc_id: address.as_ref().and_then(|address| doc_id(key, address)),
                    reason,
                    retry_after_ms,
                },
            )
        }
        PeerSyncEvent::Disconnected => ("disconnected", Detail::Empty {}),
    };
    PeerEvent {
        detail,
        kind: "peerEvent",
        event,
        origin: key.scope.origin.as_str(),
        user_id: &key.scope.user_id,
        workspace_id: &key.workspace_id,
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{
        AccountScope, CanonicalOrigin, CommitReceipt, DocDiff, DocRoute, LocalSeq,
        UserspaceResource, WorkspaceResource, WorkspaceTableKind,
        workspace_db::WorkspaceDbTableName,
    };

    use super::*;

    fn peer_key() -> PeerKey {
        PeerKey {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
                user_id: "user".into(),
            },
            workspace_id: "ws".into(),
        }
    }

    fn address(key: &PeerKey, resource: WorkspaceResource) -> DocAddress {
        DocAddress {
            scope: key.scope.clone(),
            route: DocRoute::Workspace {
                id: key.workspace_id.clone(),
                resource,
            },
        }
    }

    fn assert_wire(key: &PeerKey, event: PeerSyncEvent, detail: &str, name: &str) {
        let want = format!(
            r#"{{{detail}"type":"peerEvent","event":"{name}","origin":"https://example.com","userId":"user","workspaceId":"ws"}}"#
        );
        assert_json(key, &event, &want);
    }

    fn assert_json(key: &PeerKey, event: &PeerSyncEvent, want: &str) {
        assert_eq!(peer_event(key, event).to_string(), want);
        assert_eq!(peer_event_json(key, event), want);
    }

    #[test]
    fn peer_event_wire_format_for_every_variant() {
        let key = peer_key();
        let root = address(&key, WorkspaceResource::Root);
        let page = address(&key, WorkspaceResource::Page("page".into()));
        let mut other_account = root.clone();
        other_account.scope.user_id = "other".into();
        let cases = [
            (PeerSyncEvent::Ready, "", "ready"),
            (
                PeerSyncEvent::Subscribed {
                    addresses: vec![root.clone(), other_account.clone(), page.clone()],
                },
                r#""docIds":["ws",null,"page"],"#,
                "subscribed",
            ),
            (
                PeerSyncEvent::Unsubscribed {
                    addresses: vec![page.clone()],
                },
                r#""docIds":["page"],"#,
                "unsubscribed",
            ),
            (
                PeerSyncEvent::Loaded {
                    address: root.clone(),
                    diff: DocDiff {
                        state_vector_v1: vec![0],
                        update_v1: b"hello".to_vec(),
                    },
                    timestamp_ms: -7,
                },
                r#""docId":"ws","stateVector":"AA==","update":"aGVsbG8=","timestampMs":-7,"#,
                "docLoaded",
            ),
            (
                PeerSyncEvent::Missing {
                    address: other_account.clone(),
                },
                r#""docId":null,"#,
                "docMissing",
            ),
            (
                PeerSyncEvent::Committed {
                    receipt: CommitReceipt {
                        address: page.clone(),
                        seq: LocalSeq(u64::MAX),
                    },
                    timestamp_ms: 7,
                },
                r#""docId":"page","seq":18446744073709551615,"timestampMs":7,"#,
                "committed",
            ),
            (
                PeerSyncEvent::Inventory {
                    timestamps: [
                        (page.clone(), 1),
                        (root.clone(), 2),
                        (other_account.clone(), 3),
                    ]
                    .into(),
                },
                r#""timestamps":{"ws":2,"page":1},"#,
                "inventory",
            ),
            (
                PeerSyncEvent::Deleted {
                    addresses: vec![page.clone()],
                },
                r#""docIds":["page"],"#,
                "deleted",
            ),
            (
                PeerSyncEvent::Updated {
                    address: root.clone(),
                    updates_v1: vec![vec![], vec![255, 255], vec![251, 255, 255]],
                    timestamp_ms: 8,
                },
                r#""docId":"ws","updates":["","//8=","+///"],"timestampMs":8,"#,
                "remoteUpdate",
            ),
            (
                PeerSyncEvent::Invalidated {
                    inventory_changed: true,
                },
                r#""inventoryChanged":true,"#,
                "invalidated",
            ),
            (
                PeerSyncEvent::AwarenessRequested {
                    address: page.clone(),
                },
                r#""docId":"page","#,
                "awarenessRequested",
            ),
            (
                PeerSyncEvent::Awareness {
                    address: page.clone(),
                    update_v1: b"foo".to_vec(),
                },
                r#""docId":"page","update":"Zm9v","#,
                "awareness",
            ),
            (
                PeerSyncEvent::AuthRequired { address: None },
                r#""docId":null,"#,
                "authRequired",
            ),
            (
                PeerSyncEvent::AuthRequired {
                    address: Some(page.clone()),
                },
                r#""docId":"page","#,
                "authRequired",
            ),
            (
                PeerSyncEvent::PermissionRevoked { address: None },
                r#""docId":null,"#,
                "permissionRevoked",
            ),
            (
                PeerSyncEvent::PermissionRevoked {
                    address: Some(page),
                },
                r#""docId":"page","#,
                "permissionRevoked",
            ),
            (PeerSyncEvent::Disconnected, "", "disconnected"),
        ];
        for (event, detail, name) in cases {
            assert_wire(&key, event, detail, name);
        }
    }

    #[test]
    fn request_failed_wire_format_keeps_operation_reason_and_nulls() {
        let key = peer_key();
        let root = address(&key, WorkspaceResource::Root);
        let cases = [
            (
                PeerOperation::Connect,
                PeerFailureReason::TransientNetwork,
                None,
                r#""operation":"connect","docId":null,"reason":"transientNetwork","retryAfterMs":null,"#,
            ),
            (
                PeerOperation::Load,
                PeerFailureReason::RateLimited {
                    retry_after_ms: None,
                },
                Some(root.clone()),
                r#""operation":"load","docId":"ws","reason":"rateLimited","retryAfterMs":null,"#,
            ),
            (
                PeerOperation::Subscribe,
                PeerFailureReason::QuotaExceeded,
                None,
                r#""operation":"subscribe","docId":null,"reason":"quotaExceeded","retryAfterMs":null,"#,
            ),
            (
                PeerOperation::InspectInventory,
                PeerFailureReason::ReadOnly,
                None,
                r#""operation":"inspectInventory","docId":null,"reason":"readOnly","retryAfterMs":null,"#,
            ),
            (
                PeerOperation::Push,
                PeerFailureReason::RateLimited {
                    retry_after_ms: Some(60_000),
                },
                Some(root.clone()),
                r#""operation":"push","docId":"ws","reason":"rateLimited","retryAfterMs":60000,"#,
            ),
            (
                PeerOperation::Push,
                PeerFailureReason::RateLimited {
                    retry_after_ms: Some(u64::MAX),
                },
                Some(root),
                r#""operation":"push","docId":"ws","reason":"rateLimited","retryAfterMs":18446744073709551615,"#,
            ),
            (
                PeerOperation::Delete,
                PeerFailureReason::Protocol,
                None,
                r#""operation":"delete","docId":null,"reason":"protocol","retryAfterMs":null,"#,
            ),
        ];
        for (operation, reason, address, detail) in cases {
            assert_wire(
                &key,
                PeerSyncEvent::RequestFailed {
                    operation,
                    address,
                    reason,
                },
                detail,
                "requestFailed",
            );
        }
    }

    #[test]
    fn peer_event_wire_escapes_ids_and_keeps_cross_domain_nulls() {
        let mut key = peer_key();
        key.workspace_id = "文書\"\\\n\t\u{0001}".into();
        key.scope.user_id = "用户\u{0000}".into();
        let root = address(&key, WorkspaceResource::Root);
        let userspace = DocAddress {
            scope: key.scope.clone(),
            route: DocRoute::Userspace {
                id: key.scope.user_id.clone(),
                resource: UserspaceResource::EditorSetting,
            },
        };
        let mut other_key = key.clone();
        other_key.workspace_id = "other".into();
        let event = PeerSyncEvent::Subscribed {
            addresses: vec![
                root,
                userspace,
                address(&other_key, WorkspaceResource::Root),
            ],
        };
        assert_json(
            &key,
            &event,
            r#"{"docIds":["文書\"\\\n\t\u0001",null,null],"type":"peerEvent","event":"subscribed","origin":"https://example.com","userId":"用户\u0000","workspaceId":"文書\"\\\n\t\u0001"}"#,
        );
    }

    #[test]
    fn peer_event_inventory_keeps_first_position_and_last_value_for_one_storage_key() {
        let mut key = peer_key();
        key.workspace_id = "db$folders".into();
        let event = PeerSyncEvent::Inventory {
            timestamps: [
                (address(&key, WorkspaceResource::Root), 1),
                (address(&key, WorkspaceResource::Page("page".into())), 2),
                (
                    address(
                        &key,
                        WorkspaceResource::Table(WorkspaceTableKind::Database(
                            WorkspaceDbTableName::Folders,
                        )),
                    ),
                    3,
                ),
            ]
            .into(),
        };
        assert_json(
            &key,
            &event,
            r#"{"timestamps":{"db$folders":3,"page":2},"type":"peerEvent","event":"inventory","origin":"https://example.com","userId":"user","workspaceId":"db$folders"}"#,
        );
    }

    #[test]
    fn peer_event_base64_matches_the_old_ios_encoder() {
        let key = peer_key();
        let bytes: Vec<_> = (0..=u8::MAX).cycle().take(4 * 1024 * 1024).collect();
        for len in [0, 1, 2, 3, 767, 768, 769, bytes.len()] {
            let input = &bytes[..len];
            let event = PeerSyncEvent::Awareness {
                address: address(&key, WorkspaceResource::Root),
                update_v1: input.to_vec(),
            };
            let value = peer_event(&key, &event);
            assert_eq!(value["update"], legacy_ios_base64(input));
            let wire = value.to_string();
            assert!(peer_event_json(&key, &event) == wire, "length {len}");
        }
    }

    #[test]
    fn peer_event_updated_keeps_multiple_base64_payloads_in_order() {
        let key = peer_key();
        let updates: Vec<Vec<u8>> = [767, 768, 769, 1024 * 1024]
            .into_iter()
            .map(|len| (0..=u8::MAX).cycle().take(len).collect())
            .collect();
        let expected: Vec<_> = updates
            .iter()
            .map(|bytes| legacy_ios_base64(bytes))
            .collect();
        let event = PeerSyncEvent::Updated {
            address: address(&key, WorkspaceResource::Root),
            updates_v1: updates,
            timestamp_ms: i64::MIN,
        };
        let value = peer_event(&key, &event);
        assert_eq!(value["updates"], serde_json::json!(expected));
        let wire = value.to_string();
        assert!(peer_event_json(&key, &event) == wire);
    }

    fn legacy_ios_base64(bytes: &[u8]) -> String {
        const BASE64: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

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
}
