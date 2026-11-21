//! Canonical `0.27.5`-compatible ShareExtension / `ACTION_SEND` ingestion coordinator shared by
//! iOS and Android thin hosts (`ImportClipperService.importShareToWorkspace`, `import.ts:94-379`).
//!
//! Persists SHA-256 content-addressed attachment blobs (`blobs`), incremental CRDT updates
//! (`updates` + `clocks` for `<docId>`, `<workspaceId>`, and `db$docProperties`), destination
//! tags & collection membership (`meta.pages[doc].tags` + `setting.collections[id].allowList`),
//! the `0.27.5` `affine:share-import-receipt-v1` property, and `share_ingest_receipts` inside a
//! single `BEGIN IMMEDIATE ... COMMIT` SQLite transaction.

#[cfg(not(target_family = "wasm"))]
mod author_blocks;
#[cfg(not(target_family = "wasm"))]
mod receipts;
#[cfg(not(target_family = "wasm"))]
mod sqlite_exec;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{StoreError, StoreResult};

#[cfg(not(target_family = "wasm"))]
pub use receipts::is_share_durably_committed;
#[cfg(not(target_family = "wasm"))]
pub use sqlite_exec::ingest_share_item_into_sqlite;

/// Canonical App Group identifier shared between the iOS app and ShareExtension.
pub const IOS_APP_GROUP_ID: &str = "group.app.affine.pro";

/// Maximum per-attachment and per-item total attachment payload size (`64 MiB`),
/// matching `0.27.5` `maxShareAttachmentBytes` (`import.ts:46`).
pub const MAX_SHARE_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;

/// Custom doc-property key written by `0.27.5` `ImportClipperService` (`share-import-receipt.ts:1`).
pub const SHARE_IMPORT_RECEIPT_PROPERTY_ID: &str = "affine:share-import-receipt-v1";

/// Supported share payload kinds matching `ShareInboxContentKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharePayloadKind {
    Url,
    Text,
    Image,
    Pdf,
}

/// Metadata for one attachment slice inside the contiguous `blob_bytes` buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareIngestAttachmentSpec {
    #[serde(default)]
    pub blob_key: String,
    pub file_name: String,
    pub mime_type: String,
    pub byte_offset: usize,
    pub byte_len: usize,
}

/// Request payload passed to `ingest_share_item_into_sqlite`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareIngestRequest {
    pub share_id: String,
    #[serde(default)]
    pub import_attempt_id: String,
    pub doc_id: String,
    pub kind: SharePayloadKind,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text_or_url: String,
    #[serde(default)]
    pub secondary_text: String,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default)]
    pub collection_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<ShareIngestAttachmentSpec>,
    #[serde(default)]
    pub client_id: u64,
    pub now_ms: i64,
}

/// Result returned from the atomic SQLite share-ingest transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareIngestOutcome {
    pub already_committed: bool,
    pub doc_id: String,
    pub inserted_text: String,
    pub blob_keys: Vec<String>,
}

/// Encodes a 32-byte SHA-256 digest as 44-character padded base64url (`[A-Za-z0-9_-]{43}=`),
/// matching BlockSuite `0.27.5` `sha()` / `blobSync.set` (`import.ts:212`).
pub fn sha256_base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(44);
    let mut i = 0usize;
    while i + 3 <= 32 {
        let n = ((digest[i] as u32) << 16) | ((digest[i + 1] as u32) << 8) | (digest[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = ((digest[30] as u32) << 16) | ((digest[31] as u32) << 8);
    out.push(TABLE[((rem >> 18) & 0x3f) as usize] as char);
    out.push(TABLE[((rem >> 12) & 0x3f) as usize] as char);
    out.push(TABLE[((rem >> 6) & 0x3f) as usize] as char);
    out.push('=');
    out
}

/// Reconcile `(rootTitle, pageTitle, importTitle)` 1:1 with `0.27.5` `reconcileShareTitles`
/// (`share-block-plan.ts:53-70`): empty titles remain `""`, never falling back to `doc_id`.
pub fn reconcile_share_titles(
    root_title: &str,
    page_title: &str,
    import_title: &str,
) -> (String, String) {
    let root = root_title.trim();
    let page = page_title.trim();
    if !root.is_empty() && !page.is_empty() {
        return (root_title.to_string(), page_title.to_string());
    }
    let chosen = if !root.is_empty() {
        root
    } else if !page.is_empty() {
        page
    } else {
        import_title.trim()
    };
    (
        if !root.is_empty() {
            root_title.to_string()
        } else {
            chosen.to_string()
        },
        if !page.is_empty() {
            page_title.to_string()
        } else {
            chosen.to_string()
        },
    )
}

/// Fallback bookmark title matching `0.27.5` `shareUrlTitle(url)` (`share-block-plan.ts:31-37`).
pub fn share_url_title(raw_url: &str) -> String {
    url::Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| raw_url.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsShareReceiptState {
    Preparing,
    Committed,
}

/// Parse `affine:share-import-receipt-v1` strictly matching `parseShareImportReceipt`
/// (`share-import-receipt.ts:17-41`).
pub fn parse_js_share_receipt(raw: &str) -> Option<(String, JsShareReceiptState)> {
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = parsed.as_object()?;
    if obj.len() != 3 {
        return None;
    }
    if obj.get("version")?.as_i64() != Some(1) {
        return None;
    }
    let attempt_id = obj.get("attemptId")?.as_str()?;
    if attempt_id.is_empty() {
        return None;
    }
    let state = match obj.get("state")?.as_str()? {
        "preparing" => JsShareReceiptState::Preparing,
        "committed" => JsShareReceiptState::Committed,
        _ => return None,
    };
    Some((attempt_id.to_string(), state))
}

pub fn serialize_js_share_receipt(attempt_id: &str, state: JsShareReceiptState) -> String {
    let state_str = match state {
        JsShareReceiptState::Preparing => "preparing",
        JsShareReceiptState::Committed => "committed",
    };
    serde_json::json!({
        "version": 1,
        "attemptId": attempt_id,
        "state": state_str,
    })
    .to_string()
}

pub fn effective_attempt_id(req: &ShareIngestRequest) -> &str {
    let attempt = req.import_attempt_id.trim();
    if attempt.is_empty() {
        req.share_id.trim()
    } else {
        attempt
    }
}

pub fn validate_share_request<'a>(
    req: &'a ShareIngestRequest,
    blob_bytes: &'a [u8],
) -> StoreResult<Vec<(&'a ShareIngestAttachmentSpec, &'a [u8], String)>> {
    if req.share_id.trim().is_empty() {
        return Err(StoreError::InvalidProtocol(
            "share_id must be non-empty".into(),
        ));
    }
    if req.doc_id.trim().is_empty()
        || req.doc_id.starts_with("db$")
        || req.doc_id.starts_with("userdata$")
    {
        return Err(StoreError::InvalidProtocol(
            "doc_id must be a valid canonical document ID".into(),
        ));
    }
    if blob_bytes.len() > MAX_SHARE_ATTACHMENT_BYTES {
        return Err(StoreError::InvalidProtocol(
            "total attachment bytes exceed 64 MiB limit".into(),
        ));
    }

    let mut total_slice_bytes = 0usize;
    let mut slices = Vec::with_capacity(req.attachments.len());
    for att in &req.attachments {
        if att.byte_len == 0 || att.byte_len > MAX_SHARE_ATTACHMENT_BYTES {
            return Err(StoreError::InvalidProtocol(
                "attachment byte_len empty or exceeds 64 MiB limit".into(),
            ));
        }
        total_slice_bytes = total_slice_bytes
            .checked_add(att.byte_len)
            .ok_or_else(|| StoreError::InvalidProtocol("attachment byte total overflow".into()))?;
        if total_slice_bytes > MAX_SHARE_ATTACHMENT_BYTES {
            return Err(StoreError::InvalidProtocol(
                "cumulative attachment bytes exceed 64 MiB limit".into(),
            ));
        }
        let end = att
            .byte_offset
            .checked_add(att.byte_len)
            .ok_or_else(|| StoreError::InvalidProtocol("attachment slice overflow".into()))?;
        if end > blob_bytes.len() {
            return Err(StoreError::InvalidProtocol(
                "attachment byte slice out of bounds".into(),
            ));
        }
        let data = &blob_bytes[att.byte_offset..end];
        let content_key = sha256_base64url(data);
        slices.push((att, data, content_key));
    }

    match req.kind {
        SharePayloadKind::Url => {
            let url = req.text_or_url.trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(StoreError::InvalidProtocol(
                    "share url must use http(s) scheme".into(),
                ));
            }
        }
        SharePayloadKind::Text => {
            if req.text_or_url.trim().is_empty() {
                return Err(StoreError::InvalidProtocol(
                    "share text must be non-empty".into(),
                ));
            }
        }
        SharePayloadKind::Image | SharePayloadKind::Pdf => {
            if slices.is_empty() {
                return Err(StoreError::InvalidProtocol(
                    "image/pdf share item requires at least one attachment blob".into(),
                ));
            }
        }
    }

    Ok(slices)
}
