//! Canonical, injective, collision-free `peer_clocks` / `peer_blob_sync` peer keys bound to an
//! [`AccountScope`] (`CanonicalOrigin` + `user_id`).
//!
//! All keys live inside the frozen `0.27.5` five-step SQLite schema without adding tables or
//! columns. Scoped keys are disjoint from legacy bare server IDs (`affine-cloud`, `local`) and
//! reserved tombstone sentinels (`__deleted_doc__`, `__pending_remote_delete__`).

use chrono::NaiveDateTime;

use super::{DocClock, PendingBlobUpload, SqliteDocStorage};
use crate::{AccountScope, CanonicalOrigin, error::StoreResult};

const ACCOUNT_SCOPE_PREFIX: &str = "acct:v1:";
const RECEIPT_LEDGER_PREFIX: &str = "receipt:v1:";
const QUARANTINE_PREFIX: &str = "quarantine:v1:";

/// Encode an [`AccountScope`] into a canonical, injective, collision-free SQLite `peer` key:
/// `acct:v1:<origin_byte_len>:<canonical_origin>:<user_id_byte_len>:<user_id>`.
///
/// Length-prefixing guarantees that no two distinct `(CanonicalOrigin, user_id)` pairs can
/// collide even when `user_id` contains colons, slashes, or arbitrary UTF-8 characters.
pub fn scoped_peer_key(scope: &AccountScope) -> String {
    let origin = scope.origin.as_str();
    let user = scope.user_id.as_str();
    format!(
        "{ACCOUNT_SCOPE_PREFIX}{}:{}:{}:{}",
        origin.len(),
        origin,
        user.len(),
        user
    )
}

/// Decode a key produced by [`scoped_peer_key`]. Returns `None` for legacy bare server IDs,
/// reserved sentinels, or malformed strings.
pub fn parse_scoped_peer_key(peer: &str) -> Option<AccountScope> {
    let rest = peer.strip_prefix(ACCOUNT_SCOPE_PREFIX)?;
    let (origin_len_str, rest) = rest.split_once(':')?;
    let origin_len: usize = origin_len_str.parse().ok()?;
    let origin_str = rest.get(..origin_len)?;
    let rest = rest.get(origin_len..)?.strip_prefix(':')?;
    let (user_len_str, rest) = rest.split_once(':')?;
    let user_len: usize = user_len_str.parse().ok()?;
    if rest.len() != user_len {
        return None;
    }
    let origin = CanonicalOrigin::parse(origin_str).ok()?;
    if origin.as_str() != origin_str {
        return None;
    }
    Some(AccountScope {
        origin,
        user_id: rest.to_string(),
    })
}

/// Derive the `peer_clocks.peer` key that stores the contiguous `LocalSeq` receipt ledger for
/// `scope`.
pub fn receipt_ledger_peer_key(scope: &AccountScope) -> String {
    format!("{RECEIPT_LEDGER_PREFIX}{}", scoped_peer_key(scope))
}

/// Derive the `peer_clocks.peer` key that stores encrypted revoked-account quarantine envelopes
/// for `scope`.
pub fn quarantine_peer_key(scope: &AccountScope) -> String {
    format!("{QUARANTINE_PREFIX}{}", scoped_peer_key(scope))
}

/// Resolve an [`AccountScope`] from session metadata when the session targets a non-local cloud
/// origin. Returns `None` for local workspaces, empty server IDs, or non-HTTP(S) base URLs.
pub fn resolve_account_scope(
    server_id: &str,
    base_url: &str,
    user_id: &str,
) -> Option<AccountScope> {
    let trimmed_server = server_id.trim();
    if trimmed_server.is_empty() || trimmed_server.eq_ignore_ascii_case("local") {
        return None;
    }
    let origin = CanonicalOrigin::parse(base_url).ok()?;
    Some(AccountScope {
        origin,
        user_id: user_id.to_string(),
    })
}

/// Resolve the SQLite `peer_clocks.peer` key for a session operation.
///
/// When `scope` is present:
/// - `explicit_peer == None` resolves to `scoped_peer_key(scope)`.
/// - `explicit_peer == Some(p)` where `p` is empty or equals `fallback_server_id` upgrades to
///   `scoped_peer_key(scope)` so bare legacy server IDs never alias across accounts.
/// - Any other explicit peer (for example an already-scoped key or test peer) is preserved.
pub fn resolve_peer_key(
    scope: Option<&AccountScope>,
    explicit_peer: Option<&str>,
    fallback_server_id: &str,
) -> String {
    match explicit_peer {
        Some(p) if !p.trim().is_empty() => {
            if let Some(s) = scope
                && p == fallback_server_id
            {
                scoped_peer_key(s)
            } else {
                p.to_string()
            }
        }
        _ => scope
            .map(scoped_peer_key)
            .unwrap_or_else(|| fallback_server_id.to_string()),
    }
}

impl SqliteDocStorage {
    /// List `(doc_id, local_clock_ms)` pairs whose local `clocks.timestamp` is strictly newer than
    /// `peer_clocks.pushed_clock` for `scope`.
    ///
    /// Legacy bare `server_id` rows are intentionally never treated as pushed for a newly bound
    /// [`AccountScope`], preventing cross-account watermark leaks while letting CRDT diff
    /// reconciliation advance the scoped watermark safely on first connect.
    pub async fn list_unpushed_doc_clocks_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<Vec<(String, i64)>> {
        let peer = scoped_peer_key(scope);
        self.list_unpushed_doc_clocks(&peer).await
    }

    /// Read `peer_clocks.pushed_clock` for `(scope, doc_id)`.
    pub async fn get_scoped_pushed_clock(
        &self,
        scope: &AccountScope,
        doc_id: &str,
    ) -> StoreResult<Option<DocClock>> {
        let peer = scoped_peer_key(scope);
        self.get_peer_pushed_clock(&peer, doc_id).await
    }

    /// Advance `peer_clocks.pushed_clock` for `(scope, doc_id)` monotonically.
    pub async fn set_scoped_pushed_clock(
        &self,
        scope: &AccountScope,
        doc_id: &str,
        clock: NaiveDateTime,
    ) -> StoreResult<()> {
        let peer = scoped_peer_key(scope);
        self.set_peer_pushed_clock(&peer, doc_id, clock).await
    }

    /// List blobs not yet uploaded for `scope`.
    pub async fn list_pending_blob_uploads_for_scope(
        &self,
        scope: &AccountScope,
    ) -> StoreResult<Vec<PendingBlobUpload>> {
        let peer = scoped_peer_key(scope);
        self.list_pending_blob_uploads(&peer).await
    }

    /// Record or clear `peer_blob_sync.uploaded_at` for `(scope, blob_id)`.
    pub async fn set_scoped_blob_uploaded_at(
        &self,
        scope: &AccountScope,
        blob_id: &str,
        uploaded_at: Option<NaiveDateTime>,
    ) -> StoreResult<()> {
        let peer = scoped_peer_key(scope);
        self.set_blob_uploaded_at(&peer, blob_id, uploaded_at).await
    }

    /// Read `peer_blob_sync.uploaded_at` for `(scope, blob_id)`.
    pub async fn get_scoped_blob_uploaded_at(
        &self,
        scope: &AccountScope,
        blob_id: &str,
    ) -> StoreResult<Option<NaiveDateTime>> {
        let peer = scoped_peer_key(scope);
        self.get_blob_uploaded_at(&peer, blob_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_peer_key_is_canonical_injective_and_roundtrips() {
        let cases = [
            ("https://app.affine.pro", "alice@example.com"),
            ("https://app.affine.pro", "bob@example.com"),
            ("https://self-host.example.com:8443", "alice@example.com"),
            ("http://127.0.0.1:3010", "user:with:colons:1:2"),
            ("https://app.affine.pro", "10:evil:user"),
            ("https://app.affine.pro", ""),
        ];
        let mut keys = std::collections::BTreeSet::new();
        for (origin_raw, user_id) in cases {
            let scope = AccountScope {
                origin: CanonicalOrigin::parse(origin_raw).unwrap(),
                user_id: user_id.to_string(),
            };
            let encoded = scoped_peer_key(&scope);
            assert!(keys.insert(encoded.clone()), "collision on {encoded}");
            assert_eq!(parse_scoped_peer_key(&encoded), Some(scope.clone()));
            assert_ne!(encoded, receipt_ledger_peer_key(&scope));
            assert_ne!(encoded, quarantine_peer_key(&scope));
            assert!(parse_scoped_peer_key(&receipt_ledger_peer_key(&scope)).is_none());
            assert!(parse_scoped_peer_key(&quarantine_peer_key(&scope)).is_none());
        }

        // Legacy bare server IDs and reserved sentinels must never decode as scoped keys.
        for non_scoped in [
            "affine-cloud",
            "local",
            "__deleted_doc__",
            "__pending_remote_delete__",
            "acct:v1:5:https:1:a",
            "acct:v1:22:HTTPS://APP.AFFINE.PRO:5:alice",
        ] {
            assert!(
                parse_scoped_peer_key(non_scoped).is_none(),
                "unexpectedly parsed {non_scoped}"
            );
        }
    }

    #[test]
    fn resolve_peer_key_isolates_cloud_scopes_and_preserves_local() {
        let scope = resolve_account_scope(
            "affine-cloud",
            "HTTPS://APP.AFFINE.PRO:443/workspace",
            "alice@example.com",
        )
        .unwrap();
        assert_eq!(scope.origin.as_str(), "https://app.affine.pro");
        let expected = scoped_peer_key(&scope);
        assert_eq!(
            resolve_peer_key(Some(&scope), None, "affine-cloud"),
            expected
        );
        assert_eq!(
            resolve_peer_key(Some(&scope), Some("affine-cloud"), "affine-cloud"),
            expected
        );
        assert_eq!(
            resolve_peer_key(Some(&scope), Some("custom-peer"), "affine-cloud"),
            "custom-peer"
        );
        assert!(resolve_account_scope("local", "https://app.affine.pro", "alice").is_none());
        assert!(resolve_account_scope("", "https://app.affine.pro", "alice").is_none());
    }
}
