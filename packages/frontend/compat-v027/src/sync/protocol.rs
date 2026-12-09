use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_CLIENT_VERSION: &str = "0.27.5";
pub const SPACE_JOIN_BATCH_LIMIT: usize = 100;

// Client -> Server events (frozen v0.27.5 contract)
pub const SPACE_JOIN_BATCH: &str = "space:join-batch";
pub const SPACE_LEAVE_BATCH: &str = "space:leave-batch";
pub const SPACE_LOAD_DOC: &str = "space:load-doc";
pub const SPACE_PUSH_DOC_UPDATE: &str = "space:push-doc-update";
pub const SPACE_LOAD_DOC_TIMESTAMPS: &str = "space:load-doc-timestamps";
pub const SPACE_LOAD_WORKSPACE_STATE: &str = "space:load-workspace-state";
pub const SPACE_DELETE_DOC: &str = "space:delete-doc";
pub const SPACE_DOC_LIFECYCLE: &str = "space:doc-lifecycle";

// Server -> Client events (frozen v0.27.5 contract)
pub const SPACE_BROADCAST_DOC_UPDATES: &str = "space:broadcast-doc-updates";
pub const SPACE_BROADCAST_DOC_INVALIDATION: &str = "space:broadcast-doc-invalidation";

pub use affine_store::SpaceType;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinSpaceBatchEntry {
    pub space_type: SpaceType,
    pub space_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinSpaceBatchMessage {
    pub spaces: Vec<JoinSpaceBatchEntry>,
    pub client_version: String,
    pub protocol_version: u8,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinSpaceBatchResponse {
    pub client_id: String,
    pub success: bool,
    pub protocol_version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveSpaceBatchMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushDocIntent {
    Create,
    Update,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushDocUpdateMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_id: String,
    pub update: String,
    pub intent: PushDocIntent,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushDocUpdateResponse {
    pub accepted: bool,
    pub timestamp: i64,
    #[serde(default)]
    pub created: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadDocMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_vector: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadDocResponse {
    pub missing: String,
    pub state: String,
    pub timestamp: i64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadDocTimestampsMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
}

pub type LoadDocTimestampsResponse = BTreeMap<String, i64>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteDocMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocLifecycleAction {
    Trash,
    Restore,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocLifecycleMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_id: String,
    pub lifecycle: DocLifecycleAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_doc_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocLifecycleResponse {
    pub timestamp: i64,
    #[serde(default)]
    pub deleted_doc_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastDocUpdatesMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    pub doc_id: String,
    pub updates: Vec<String>,
    pub timestamp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastDocInvalidationMessage {
    pub space_type: SpaceType,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_changed: Option<bool>,
}

/// Account rejection codes that ask for a new sign-in when they refuse a connection.
const CONNECT_AUTH_CODES: [&str; 6] = [
    "AUTHENTICATION_REQUIRED",
    "ACCESS_TOKEN_EXPIRED",
    "ACCESS_TOKEN_INVALID",
    "AUTH_SESSION_EXPIRED",
    "AUTH_SESSION_REVOKED",
    "UNAUTHENTICATED",
];

/// Space rejection codes that pause one space when they refuse a connection, each with the
/// pause code that it gives. The specific codes come first, because a server can send a
/// specific `name` with a generic `type` or `code`.
const CONNECT_DENIAL_CODES: [(&str, &str); 6] = [
    ("SPACE_ACCESS_DENIED", "SPACE_ACCESS_DENIED"),
    ("UNSUPPORTED_CLIENT_VERSION", "UNSUPPORTED_CLIENT_VERSION"),
    ("ACCESS_DENIED", "ACCESS_DENIED"),
    ("NO_PERMISSION", "FORBIDDEN"),
    ("ACTION_FORBIDDEN", "FORBIDDEN"),
    ("FORBIDDEN", "FORBIDDEN"),
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsocketErrorBody {
    #[serde(default)]
    pub status: Option<u16>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default, rename = "type")]
    pub error_type: Option<String>,
    pub name: String,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl WebsocketErrorBody {
    pub fn canonical_code(&self) -> &str {
        self.code.as_deref().unwrap_or(&self.name)
    }

    pub fn is_auth_required(&self) -> bool {
        self.status == Some(401) || self.canonical_code() == "AUTHENTICATION_REQUIRED"
    }

    pub(super) fn failure_reason(&self) -> affine_store::PeerFailureReason {
        use affine_store::PeerFailureReason::*;

        match self.canonical_code() {
            "QUOTA_EXCEEDED" | "BLOB_QUOTA_EXCEEDED" | "STORAGE_QUOTA_EXCEEDED" => QuotaExceeded,
            "READ_ONLY" | "DOC_UPDATE_BLOCKED" => ReadOnly,
            "RATE_LIMITED" | "TOO_MANY_REQUESTS" | "TOO_MANY_CONCURRENT_WRITINGS" => RateLimited {
                retry_after_ms: self.retry_after_ms(),
            },
            _ => match self.status {
                Some(429) => RateLimited {
                    retry_after_ms: self.retry_after_ms(),
                },
                Some(500..=599) => TransientNetwork,
                _ => Protocol,
            },
        }
    }

    pub(super) fn rate_limit_delay_ms(&self) -> Option<u64> {
        match self.failure_reason() {
            affine_store::PeerFailureReason::RateLimited { retry_after_ms } => retry_after_ms,
            _ => None,
        }
    }

    fn retry_after_ms(&self) -> Option<u64> {
        self.data.as_ref()?.get("retryAfterMs")?.as_u64()
    }

    pub(super) fn auth_or_permission_code(&self) -> &str {
        if self.is_auth_required() {
            "AUTHENTICATION_REQUIRED"
        } else {
            self.canonical_code()
        }
    }

    /// Reads the structured fields of a Socket.IO `CONNECT_ERROR` payload. Each of `status`,
    /// `code`, `type`, and `name` comes from the top level, or from the `data` object when the
    /// top level has no value for it. A generic `Error` name counts as no value. The free-text
    /// `message` never selects a class.
    pub(super) fn from_connect_error(payload: &Value) -> Self {
        let data = payload.get("data").filter(|data| data.is_object());
        let field = |key: &str| {
            let present = |value: &&Value| {
                !value.is_null() && (key != "name" || value.as_str() != Some("Error"))
            };
            payload
                .get(key)
                .filter(present)
                .or_else(|| data.and_then(|data| data.get(key)).filter(present))
        };
        let text = |key: &str| field(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            status: field("status")
                .and_then(Value::as_u64)
                .and_then(|status| u16::try_from(status).ok()),
            code: text("code"),
            error_type: text("type"),
            name: text("name").unwrap_or_default(),
            message: payload
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| payload.as_str())
                .unwrap_or_default()
                .to_owned(),
            data: None,
        }
    }

    /// Returns the pause code of a connection refusal: `AUTHENTICATION_REQUIRED` for an
    /// explicit account rejection, or a space rejection code. A `5xx` status and every refusal
    /// without a known code or a `401` or `403` status are transient (`None`). Codes match
    /// without regard to case, so the lowercase codes of the server errors match too.
    pub(super) fn connect_pause_code(&self) -> Option<&'static str> {
        if matches!(self.status, Some(500..=599)) {
            return None;
        }
        let codes = [
            self.code.as_deref(),
            self.error_type.as_deref(),
            Some(self.name.as_str()),
        ];
        let has = |code: &str| {
            codes
                .iter()
                .flatten()
                .any(|value| value.eq_ignore_ascii_case(code))
        };
        if self.status == Some(401) || CONNECT_AUTH_CODES.into_iter().any(has) {
            return Some("AUTHENTICATION_REQUIRED");
        }
        CONNECT_DENIAL_CODES
            .into_iter()
            .find(|&(code, _)| has(code))
            .map(|(_, pause)| pause)
            .or((self.status == Some(403)).then_some("FORBIDDEN"))
    }

    pub fn is_permission_revoked(&self) -> bool {
        self.is_auth_required()
            || matches!(
                self.canonical_code(),
                "SPACE_ACCESS_DENIED"
                    | "DOC_ACTION_DENIED"
                    | "ACCESS_DENIED"
                    | "FORBIDDEN"
                    | "AUTHENTICATION_REQUIRED"
                    | "UNSUPPORTED_CLIENT_VERSION"
            )
    }

    pub fn is_doc_not_found(&self) -> bool {
        self.canonical_code() == "DOC_NOT_FOUND" || self.name == "DOC_NOT_FOUND"
    }

    pub fn is_not_in_space(&self) -> bool {
        self.canonical_code() == "NOT_IN_SPACE" || self.name == "NOT_IN_SPACE"
    }

    pub(super) fn is_permission_generation_changed(&self) -> bool {
        self.status == Some(503)
            && (self.canonical_code() == "SYNC_PERMISSION_GENERATION_CHANGED"
                || self.name == "SYNC_PERMISSION_GENERATION_CHANGED")
    }

    pub fn is_terminal_lifecycle_error(&self) -> bool {
        matches!(
            self.canonical_code(),
            "DOC_ACTION_DENIED" | "SPACE_ACCESS_DENIED" | "ACCESS_DENIED" | "BAD_REQUEST"
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WebsocketResponse<T> {
    Ok { data: T },
    Err { error: WebsocketErrorBody },
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn event_names_match_frozen_oracle_contracts() {
        let oracle_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/oracle-contracts/v0.27.5/socketio-events.json");
        let raw = std::fs::read_to_string(&oracle_path)
            .expect("tests/oracle-contracts/v0.27.5/socketio-events.json must exist");
        let json: Value = serde_json::from_str(&raw).unwrap();

        let incoming: BTreeSet<String> = json["incoming"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["event"].as_str().map(str::to_string))
            .collect();
        let outgoing: BTreeSet<String> = json["outgoing"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["event"].as_str().map(str::to_string))
            .collect();

        for client_event in [
            SPACE_JOIN_BATCH,
            SPACE_LEAVE_BATCH,
            SPACE_LOAD_DOC,
            SPACE_PUSH_DOC_UPDATE,
            SPACE_LOAD_DOC_TIMESTAMPS,
            SPACE_LOAD_WORKSPACE_STATE,
            SPACE_DELETE_DOC,
            SPACE_DOC_LIFECYCLE,
        ] {
            assert!(
                incoming.contains(client_event),
                "missing client event `{client_event}` in frozen oracle contract"
            );
        }

        for server_event in [
            SPACE_BROADCAST_DOC_UPDATES,
            SPACE_BROADCAST_DOC_INVALIDATION,
        ] {
            assert!(
                outgoing.contains(server_event),
                "missing server event `{server_event}` in frozen oracle contract"
            );
        }
    }
}
