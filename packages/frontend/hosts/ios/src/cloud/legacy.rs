//! One-time import of `0.27.5` Keychain sessions into the credential vault.
//!
//! `0.27.5` kept one item per server in Keychain service `app.affine.pro.auth-token`, keyed by
//! the legacy endpoint key and holding JSON with a 2001 reference epoch `accessExpiresAt`. The
//! import reads those items and never writes or deletes them, so a rollback still finds them.
//! The items carry no user ID, so the import asks `GET /api/auth/session` with the stored
//! access token. A rejected token leaves the item in place and the person signs in again; the
//! import never refreshes a token, because `AuthCoordinator` owns every refresh.

use affine_client::auth::{AccountCredentials, CredentialVault, VaultError, VaultResult};
use affine_compat_v027::{
    api_client::{ApiRequestContext, AuthSessionResponse, build_get_auth_session_request},
    auth::legacy_storage_endpoint_key,
    client_auth::StoredAuthTokenPair,
    http::{CredentialsMode, RawHttpRequest, RawHttpTransport},
    migration::migrate_ios_session,
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    transport::IosHttpTransport,
    vault::{IosCredentialVault, VAULT_SERVICE, origin_known},
};
use crate::auth::KEYCHAIN_TOKEN_SERVICE;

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
    transport: &mut IosHttpTransport,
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

/// Import each legacy item whose origin has no vault item yet. A signed-out account keeps a
/// vault tombstone, so a sign-out is never undone by the import. An imported or rejected item
/// leaves a marker for its origin, so a later launch sends no probe for it again.
pub(crate) async fn import_legacy_sessions(
    vault: &mut IosCredentialVault,
    transport: &mut IosHttpTransport,
    session_epoch: impl Fn() -> u64,
) -> VaultResult<Vec<LegacyImport>> {
    let mut imported = Vec::new();
    let legacy = vault.list_items(KEYCHAIN_TOKEN_SERVICE).await?;
    if legacy.is_empty() {
        return Ok(imported);
    }
    let known = vault.list_items(VAULT_SERVICE).await?;
    for key in legacy {
        let Some(origin) = origin_for_legacy_key(&key) else {
            continue;
        };
        if origin_known(&known, &origin) {
            continue;
        }
        let Some(bytes) = vault.read_item(KEYCHAIN_TOKEN_SERVICE, &key).await? else {
            continue;
        };
        let Ok(plaintext) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(pair) = StoredAuthTokenPair::from_ios_keychain_json(&plaintext) else {
            continue;
        };
        let user_id = match probe_user(transport, &origin, &pair.access_token).await {
            Ok(Some(user_id)) => user_id,
            Ok(None) => {
                vault.mark_legacy_imported(&origin).await?;
                imported.push(LegacyImport::NeedsSignIn(origin));
                continue;
            }
            Err(()) => continue,
        };
        let scope = AccountScope { origin, user_id };
        let Ok(grant) = migrate_ios_session(scope.clone(), &plaintext) else {
            continue;
        };
        let record = AccountCredentials {
            scope: scope.clone(),
            generation: 1,
            session_epoch: session_epoch(),
            session: grant.session,
            credential: grant.credentials.into(),
            pending_refresh: None,
            session_expired: false,
        };
        match vault.compare_and_swap(None, record).await {
            Ok(()) => {
                vault.mark_legacy_imported(&scope.origin).await?;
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

    use super::*;
    use crate::cloud::{
        host_calls::{HostCallKind, HostCalls, HostReply},
        vault::tests::{FakeKeychain, drive},
    };

    fn legacy_json(access: &str) -> Vec<u8> {
        format!(
            r#"{{"version":1,"tokenType":"Bearer","accessToken":"{access}","accessExpiresAt":817293600.0,"refreshToken":"refresh-{access}","refreshExpiresAt":"2027-01-01T00:00:00.000Z","session":{{"id":"sess","absoluteExpiresAt":"2027-05-01T00:00:00.000Z"}}}}"#
        )
        .into_bytes()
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
    fn import_reads_legacy_items_once_and_keeps_them() {
        let host = Arc::new(HostCalls::default());
        let mut vault = IosCredentialVault::new(host.clone());
        let mut transport = IosHttpTransport::new(host.clone());
        let mut keychain = FakeKeychain::default();
        for (key, access) in [
            ("https://app.affine.pro", "live"),
            ("https://::1:8443", "rejected"),
            ("https://flaky.example.com", "flaky"),
        ] {
            keychain.items.insert(
                (KEYCHAIN_TOKEN_SERVICE.into(), key.into()),
                legacy_json(access),
            );
        }
        let legacy_before: Vec<_> = keychain.items.clone().into_iter().collect();
        let probes = std::cell::RefCell::new(Vec::new());
        let mut run = |keychain: &mut FakeKeychain| {
            drive(
                &host,
                import_legacy_sessions(&mut vault, &mut transport, || 42),
                |kind| {
                    if let HostCallKind::Http { url, headers, .. } = kind {
                        let bearer = headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                            .map(|(_, v)| v.as_str());
                        let (status, body) = match bearer {
                            Some("Bearer live") => (200, r#"{"user":{"id":"u1"}}"#),
                            Some("Bearer rejected") => (401, "{}"),
                            _ => (503, "{}"),
                        };
                        assert!(url.ends_with("/api/auth/session"), "{url}");
                        probes
                            .borrow_mut()
                            .push(bearer.unwrap_or_default().to_owned());
                        return Some(HostReply {
                            status,
                            headers: Vec::new(),
                            body: body.as_bytes().to_vec(),
                        });
                    }
                    keychain.answer(kind)
                },
            )
        };
        let first = run(&mut keychain).expect("import");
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
        let second = run(&mut keychain).expect("second import");
        assert_eq!(
            (second, probes.take()),
            (Vec::new(), vec!["Bearer flaky".to_owned()]),
            "a second launch probes only the item that failed in transit"
        );
        for (key, value) in legacy_before {
            assert_eq!(
                keychain.items.get(&key),
                Some(&value),
                "legacy item {key:?} stays"
            );
        }
        keychain.locked = true;
        assert_eq!(run(&mut keychain), Err(VaultError::TemporarilyUnavailable));
        keychain.locked = false;
        let record =
            drive(&host, vault.load(&cloud), |kind| keychain.answer(kind)).expect("record");
        assert_eq!((record.generation, record.session_epoch), (1, 42));
        assert_eq!(record.credential.access_token(), Some("live"));
    }
}
