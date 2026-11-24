//! One-time import of `0.27.5` DataStore sessions into the credential vault.
//!
//! `0.27.5` kept one `auth-token:<legacy endpoint key>` entry for each server in the auth
//! DataStore, a `v1:` Keystore envelope around JSON with 1970 Unix millisecond timestamps, and
//! an `auth-refresh-attempt:<endpoint>` entry (`<SHA-256 of the refresh token>|<attempt ID>`)
//! for a refresh that had no committed result. The import reads those entries and never
//! writes or deletes them, so a rollback still finds them. A persisted attempt of the same
//! refresh token becomes the `PendingRefresh` of the record, so `AuthCoordinator` retries it
//! with the same attempt ID.
//!
//! The entries carry no user ID, so the import asks `GET /api/auth/session` with the stored
//! access token. A rejected token leaves the entry in place and the person signs in again; the
//! import never refreshes a token, because `AuthCoordinator` owns every refresh.

use affine_client::auth::{
    AccountCredentials, CredentialVault, PendingRefreshRecord, VaultError, VaultResult,
};
use affine_compat_v027::{
    api_client::{ApiRequestContext, AuthSessionResponse, build_get_auth_session_request},
    auth::legacy_storage_endpoint_key,
    client_auth::StoredAuthTokenPair,
    http::{CredentialsMode, RawHttpRequest, RawHttpTransport},
    migration::migrate_android_session,
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    transport::AndroidHttpTransport,
    vault::{AndroidCredentialVault, origin_known},
};
use crate::datastore::{AUTH_TOKEN_KEY_PREFIX, canonical_endpoint};

/// The DataStore key prefix of a persisted `0.27.5` refresh attempt.
pub const LEGACY_REFRESH_ATTEMPT_PREFIX: &str = "auth-refresh-attempt:";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LegacyImport {
    Imported(AccountScope),
    /// The server rejected the stored token. The person signs in to this server again.
    NeedsSignIn(CanonicalOrigin),
}

/// The origin of a legacy endpoint key. The key drops the brackets of an IPv6 host, so the
/// origin is the candidate whose key is the same text again.
pub(crate) fn origin_for_legacy_key(key: &str) -> Option<CanonicalOrigin> {
    let (scheme, rest) = key.split_once("://")?;
    // A trailing `:<digits>` reads as a port before it reads as a part of the IPv6 host.
    let mut candidates = vec![key.to_owned()];
    if rest.matches(':').count() >= 2 {
        if let Some((host, port)) = rest.rsplit_once(':')
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            candidates.push(format!("{scheme}://[{host}]:{port}"));
        }
        candidates.push(format!("{scheme}://[{rest}]"));
    }
    candidates.iter().find_map(|candidate| {
        CanonicalOrigin::parse(candidate)
            .ok()
            .filter(|origin| legacy_storage_endpoint_key(origin.as_str()) == key)
    })
}

/// The user ID behind `access_token`. `Ok(None)` when the server rejects the token.
async fn probe_user(
    transport: &mut AndroidHttpTransport,
    origin: &CanonicalOrigin,
    access_token: &str,
) -> Result<Option<String>, ()> {
    let request =
        build_get_auth_session_request(&ApiRequestContext::native(Some(access_token.to_owned())));
    let response = transport
        .send(RawHttpRequest {
            method: request.method,
            url: format!("{origin}{}", request.path),
            headers: request.headers,
            body: request.body,
            credentials_mode: CredentialsMode::Omit,
        })
        .await
        .map_err(|_| ())?;
    match response.status {
        200..=299 => Ok(
            serde_json::from_slice::<AuthSessionResponse>(&response.body)
                .map_err(|_| ())?
                .user
                .map(|user| user.id)
                .filter(|id| !id.is_empty()),
        ),
        401 | 403 => Ok(None),
        _ => Err(()),
    }
}

/// Import each legacy entry whose origin has no vault entry yet. A signed-out account keeps a
/// vault tombstone, so a sign-out is never undone by the import. An imported or rejected entry
/// leaves a marker for its origin, so a later launch sends no probe for it again.
pub(crate) async fn import_legacy_sessions(
    vault: &mut AndroidCredentialVault,
    transport: &mut AndroidHttpTransport,
    session_epoch: impl Fn() -> u64,
) -> VaultResult<Vec<LegacyImport>> {
    let store = vault.datastore()?;
    let legacy: Vec<(CanonicalOrigin, String, Option<String>)> = store
        .keys()
        .filter_map(|key| {
            let origin = origin_for_legacy_key(key.strip_prefix(AUTH_TOKEN_KEY_PREFIX)?)?;
            if origin_known(&store, &origin) {
                return None;
            }
            let envelope = store.get_string(key)?.to_owned();
            let attempt_key = format!(
                "{LEGACY_REFRESH_ATTEMPT_PREFIX}{}",
                canonical_endpoint(origin.as_str())
            );
            let attempt = store.get_string(&attempt_key).map(str::to_owned);
            Some((origin, envelope, attempt))
        })
        .collect();
    let mut imported = Vec::new();
    for (origin, envelope, attempt) in legacy {
        let plaintext = match vault.open(origin.as_str(), &envelope).await {
            Ok(plaintext) => plaintext,
            Err(VaultError::TemporarilyUnavailable) => {
                return Err(VaultError::TemporarilyUnavailable);
            }
            Err(_) => continue,
        };
        let Ok(pair) = StoredAuthTokenPair::from_android_datastore_json(&plaintext) else {
            continue;
        };
        let user_id = match probe_user(transport, &origin, &pair.access_token).await {
            Ok(Some(user_id)) => user_id,
            Ok(None) => {
                vault.mark_legacy_imported(&origin)?;
                imported.push(LegacyImport::NeedsSignIn(origin));
                continue;
            }
            Err(()) => continue,
        };
        let scope = AccountScope { origin, user_id };
        let Ok(migration) = migrate_android_session(scope.clone(), &plaintext, attempt.as_deref())
        else {
            continue;
        };
        let session_epoch = session_epoch();
        let record = AccountCredentials {
            scope: scope.clone(),
            generation: 1,
            session_epoch,
            session: migration.grant.session,
            credential: migration.grant.credentials.into(),
            pending_refresh: migration
                .pending_refresh_attempt_id
                .map(|refresh_attempt_id| PendingRefreshRecord {
                    expected_generation: 1,
                    session_epoch,
                    refresh_attempt_id,
                }),
            session_expired: false,
        };
        match vault.compare_and_swap(None, record).await {
            Ok(()) => {
                vault.mark_legacy_imported(&scope.origin)?;
                imported.push(LegacyImport::Imported(scope));
            }
            Err(VaultError::GenerationConflict { .. }) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use affine_store::blob::compute_sha256_hex;

    use super::*;
    use crate::{
        cloud::{
            host_calls::{HostCallKind, HostCalls, HostReply},
            vault::tests::{FakeKeystore, drive, temp_files_dir},
        },
        datastore::{auth_datastore_path, update_file_string},
    };

    const ATTEMPT: &str = "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d";

    fn legacy_json(access: &str) -> String {
        format!(
            r#"{{"version":1,"tokenType":"Bearer","accessToken":"{access}","accessExpiresAt":1700000300000,"refreshToken":"refresh-{access}","refreshExpiresAt":"2027-01-01T00:00:00.000Z","session":{{"id":"sess","absoluteExpiresAt":"2027-05-01T00:00:00.000Z"}}}}"#
        )
    }

    #[test]
    fn legacy_keys_map_back_to_origins() {
        for (key, origin) in [
            ("https://app.affine.pro", Some("https://app.affine.pro")),
            ("https://::1:8443", Some("https://[::1]:8443")),
            ("https://::1", Some("https://[::1]")),
            ("http://192.168.1.5:3010", Some("http://192.168.1.5:3010")),
            ("not-a-url", None),
        ] {
            assert_eq!(
                origin_for_legacy_key(key).map(|o| o.as_str().to_owned()),
                origin.map(str::to_owned),
                "{key}"
            );
        }
    }

    #[test]
    fn import_reads_legacy_entries_once_keeps_them_and_carries_the_pending_refresh_attempt() {
        let files = temp_files_dir("legacy");
        let path = auth_datastore_path(&files);
        for (endpoint, access) in [
            ("https://app.affine.pro", "live"),
            ("https://[::1]:8443", "rejected"),
            ("https://flaky.example.com", "flaky"),
        ] {
            let key = format!(
                "{AUTH_TOKEN_KEY_PREFIX}{}",
                legacy_storage_endpoint_key(endpoint)
            );
            let envelope = FakeKeystore::seal(endpoint, legacy_json(access).as_bytes());
            update_file_string(&path, &key, &envelope).expect("seed");
        }
        let attempt = format!("{}|{ATTEMPT}", compute_sha256_hex(b"refresh-live"));
        update_file_string(
            &path,
            "auth-refresh-attempt:https://app.affine.pro",
            &attempt,
        )
        .expect("seed attempt");
        let host = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(host.clone(), &files);
        let mut transport = AndroidHttpTransport::new(host.clone());
        let mut keystore = FakeKeystore::default();
        let legacy_before = std::fs::read(&path).expect("datastore");

        let probes = std::cell::RefCell::new(Vec::new());
        let mut run = |keystore: &FakeKeystore| {
            drive(
                &host,
                import_legacy_sessions(&mut vault, &mut transport, || 42),
                |kind| {
                    if let HostCallKind::Http { headers, .. } = kind {
                        let bearer = headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                            .map(|(_, v)| v.as_str());
                        let (status, body) = match bearer {
                            Some("Bearer live") => (200, r#"{"user":{"id":"u1"}}"#),
                            Some("Bearer rejected") => (401, "{}"),
                            _ => (503, "{}"),
                        };
                        probes
                            .borrow_mut()
                            .push(bearer.unwrap_or_default().to_owned());
                        return Some(HostReply {
                            status,
                            headers: Vec::new(),
                            body: body.as_bytes().to_vec(),
                        });
                    }
                    keystore.answer(kind)
                },
            )
        };
        keystore.locked = true;
        assert_eq!(run(&keystore), Err(VaultError::TemporarilyUnavailable));
        assert_eq!(std::fs::read(&path).expect("datastore"), legacy_before);
        keystore.locked = false;

        let first = run(&keystore).expect("import");
        let cloud = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
            user_id: "u1".into(),
        };
        // The host lists the items in key order: `https://::1:8443` sorts first.
        assert_eq!(
            first,
            vec![
                LegacyImport::NeedsSignIn(
                    CanonicalOrigin::parse("https://[::1]:8443").expect("origin")
                ),
                LegacyImport::Imported(cloud.clone()),
            ]
        );
        probes.borrow_mut().clear();
        assert_eq!(
            (run(&keystore).expect("second"), probes.take()),
            (Vec::new(), vec!["Bearer flaky".to_owned()]),
            "a second launch probes only the entry that failed in transit"
        );
        let store = vault.datastore().expect("store");
        assert_eq!(
            store.get_string("auth-refresh-attempt:https://app.affine.pro"),
            Some(attempt.as_str()),
            "the legacy refresh attempt stays"
        );
        assert_eq!(
            store
                .keys()
                .filter(|key| key.starts_with(AUTH_TOKEN_KEY_PREFIX))
                .count(),
            3,
            "every legacy entry stays"
        );
        let record =
            drive(&host, vault.load(&cloud), |kind| keystore.answer(kind)).expect("record");
        assert_eq!((record.generation, record.session_epoch), (1, 42));
        assert_eq!(
            record.pending_refresh,
            Some(PendingRefreshRecord {
                expected_generation: 1,
                session_epoch: 42,
                refresh_attempt_id: ATTEMPT.into(),
            })
        );
        let _ = std::fs::remove_dir_all(&files);
    }
}
