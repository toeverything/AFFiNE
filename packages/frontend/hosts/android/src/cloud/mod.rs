//! Cloud accounts of the Android host: the Keystore credential vault in the auth DataStore,
//! the `HttpURLConnection` HTTP and WebSocket transport, sign-in callbacks, and the runtime
//! that composes them with `affine-client` and the legacy adapters of `affine-compat-v027`.

mod collab;
mod collab_dispatch;
mod host_calls;
mod legacy;
mod runtime;
mod stream;
#[cfg(test)]
mod stream_tests;
mod transport;
mod vault;

pub use affine_mobile_cloud::{callback, events};
pub use callback::{AuthCallback, ParsedCallback, is_auth_callback, parse_auth_callback};
pub use collab::{
    AndroidCloudMobileHost, active_byte_stream_port, active_link_preview_port,
    active_mobile_cloud_host,
};
#[cfg(test)]
pub(crate) use collab_dispatch::active_cloud_test_guard;
pub use collab_dispatch::{active_opaque_events, active_public_doc_reader};
pub use host_calls::{HostCallKind, HostCalls, HostGone, HostReply};
pub use legacy::{LEGACY_REFRESH_ATTEMPT_PREFIX, LegacyImport};
pub use runtime::{CloudCommand, CloudConfig, CloudRuntime, SignInAction, shell_cloud_binder};
pub use stream::{PendingStream, STREAM_FLOW_CANCELLED, STREAM_FLOW_KEEP, STREAM_FLOW_PAUSE};
pub use transport::{AndroidHttpTransport, PeerKey, SOCKET_PATH, WsBridge, WsFrame};
pub use vault::{AndroidCredentialVault, VAULT_KEY_PREFIX};
#[cfg(test)]
pub(crate) use vault::{LEGACY_MARKER_PREFIX, tests as vault_tests};

/// Metadata in DataStore key order. Refresh generation and ciphertext are not identity.
#[cfg(any(target_os = "android", test, feature = "host-jni"))]
pub(crate) struct ShareSession {
    pub account: affine_store::AccountScope,
    pub epoch: Option<u64>,
    pub retired: Vec<u64>,
}

#[cfg(any(target_os = "android", test, feature = "host-jni"))]
pub(crate) fn share_sessions(
    store: &crate::datastore::PreferencesDataStore,
) -> Option<Vec<ShareSession>> {
    use crate::datastore::{
        AUTH_INSTALLATION_ID_KEY, AUTH_TOKEN_KEY_PREFIX, V1EncryptedEnvelope, auth_token_key,
    };

    // Accept the same fields as the vault, in any order. Keep unknown states pending.
    #[derive(serde::Deserialize)]
    struct Entry {
        #[serde(flatten)]
        meta: vault::EntryMeta,
        #[serde(flatten)]
        extra: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
    }

    // DataStore iterates in key order. Within each entry the vault appends each sign-out.
    let mut sessions = Vec::new();
    for key in store.keys().filter(|key| *key != AUTH_INSTALLATION_ID_KEY) {
        let raw = store.get_string(key)?;
        if let Some(account) = vault::scope_for(key) {
            let Entry { meta, extra } = serde_json::from_str(raw).ok()?;
            if !extra.is_empty() {
                return None;
            }
            match (meta.generation, meta.session_epoch, meta.sealed) {
                (Some(_), Some(epoch), Some(sealed)) if !meta.retired_epochs.contains(&epoch) => {
                    V1EncryptedEnvelope::parse(&sealed).ok()?;
                }
                (None, None, None) if !meta.retired_epochs.is_empty() => {}
                _ => return None,
            }
            sessions.push(ShareSession {
                account,
                epoch: meta.session_epoch,
                retired: meta.retired_epochs,
            });
        } else if let Some(endpoint) = key.strip_prefix(AUTH_TOKEN_KEY_PREFIX) {
            // The legacy importer keeps the envelope for rollback. Only a completed import
            // makes it safe to ignore. Never open it on the receiver thread.
            let origin = legacy::origin_for_legacy_key(endpoint)?;
            let marker = format!("{}{}", vault::LEGACY_MARKER_PREFIX, origin.as_str());
            if store.get_string(&marker)? != "1" {
                return None;
            }
            V1EncryptedEnvelope::parse(raw).ok()?;
        } else {
            let origin = if let Some(origin) = key.strip_prefix(vault::LEGACY_MARKER_PREFIX) {
                (raw == "1").then_some(origin)?
            } else {
                let origin = key.strip_prefix(LEGACY_REFRESH_ATTEMPT_PREFIX)?;
                let (digest, attempt) = raw.split_once('|')?;
                if digest.len() != 64
                    || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                    || !affine_compat_v027::api_client::is_valid_lowercase_uuid(attempt)
                {
                    return None;
                }
                origin
            };
            if affine_store::CanonicalOrigin::parse(origin).ok()?.as_str() != origin {
                return None;
            }
            store.get_string(&auth_token_key(origin))?;
        }
    }
    Some(sessions)
}

#[cfg(any(target_os = "android", test, feature = "host-jni"))]
pub(crate) fn dispatch_shell_auth(
    origin: affine_store::CanonicalOrigin,
    action: affine_mobile::NativeAuthAction,
) -> Option<u64> {
    use affine_mobile::NativeAuthAction;
    let action = match action {
        NativeAuthAction::OAuth(provider) => {
            return collab_dispatch::current_dispatch()?.send_command_with_attempt(
                CloudCommand::StartOAuth { origin, provider },
                collab_dispatch::current_epoch_ms(),
            );
        }
        NativeAuthAction::Email {
            email,
            captcha_required: true,
        } => SignInAction::EmailWithCaptcha(email),
        NativeAuthAction::Email {
            email,
            captcha_required: false,
        } => SignInAction::Email(email),
        NativeAuthAction::Password(password) => SignInAction::Password(password),
        NativeAuthAction::Code(code) => SignInAction::Code(code),
        NativeAuthAction::Captcha(token) => SignInAction::Captcha(token),
        NativeAuthAction::RequestCode => SignInAction::RequestCode,
        NativeAuthAction::RequestMagicLink => SignInAction::RequestMagicLink,
        NativeAuthAction::Cancel => SignInAction::Cancel,
    };
    collab_dispatch::current_dispatch()?.send_command_with_attempt(
        CloudCommand::SignIn { origin, action },
        collab_dispatch::current_epoch_ms(),
    )
}

#[cfg(test)]
mod callback_tests {
    use super::{AuthCallback, is_auth_callback, parse_auth_callback};

    const MAX_URL_LEN: usize = 8 * 1024;

    #[test]
    fn only_well_formed_authentication_callbacks_pass() {
        let oauth = AuthCallback::OAuth {
            code: "c 1".into(),
            state: "s".into(),
            provider: Some("Google".into()),
        };
        let link = AuthCallback::MagicLink {
            email: "lin@example.com".into(),
            token: "t".into(),
        };
        let cases: &[(&str, Option<(AuthCallback, Option<&str>)>)] = &[
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c+1%22%2C%22state%22%3A%22s%22%2C%22provider%22%3A%22Google%22%7D",
                Some((oauth.clone(), None)),
            ),
            (
                "AFFINE://Authentication/?method=magic-link&payload=%7B%22email%22%3A%22lin%40example.com%22%2C%22token%22%3A%22t%22%7D&server=https%3A%2F%2FNotes.Example.com%3A443%2Fpath#frag",
                Some((link, Some("https://notes.example.com"))),
            ),
            ("affine://share-inbox?method=oauth&payload=%7B%7D", None),
            ("https://authentication?method=oauth&payload=%7B%7D", None),
            (
                "affine://authentication?method=oauth&method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=password&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D&server=ftp%3A%2F%2Fx",
                None,
            ),
            ("affine://authentication?method=oauth&payload=%ZZ", None),
            (
                "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%5Cn%22%2C%22state%22%3A%22s%22%7D",
                None,
            ),
        ];
        for (url, expected) in cases {
            let parsed = parse_auth_callback(url)
                .map(|p| (p.callback, p.server.map(|s| s.as_str().to_owned())));
            let expected = expected
                .clone()
                .map(|(callback, server)| (callback, server.map(str::to_owned)));
            assert_eq!(parsed, expected, "{url}");
        }
        assert!(is_auth_callback("affine://Authentication?x"));
        assert!(!is_auth_callback("affine://share-inbox"));
        assert!(
            parse_auth_callback(&format!(
                "affine://authentication?method=oauth&payload={}",
                "a".repeat(MAX_URL_LEN)
            ))
            .is_none()
        );
    }
}

#[cfg(test)]
mod event_tests {
    use affine_store::{AccountScope, CanonicalOrigin, DocDiff, DocRoute, WorkspaceResource};

    use affine_store::{DocAddress, PeerFailureReason, PeerOperation, PeerSyncEvent};
    use serde_json::json;

    use super::{PeerKey, events::peer_event};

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
