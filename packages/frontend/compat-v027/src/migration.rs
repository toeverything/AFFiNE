use affine_client::remote::{RemoteResult, SessionGrant};
use affine_store::{AccountScope, blob::compute_sha256_hex};
use base64::{Engine, engine::general_purpose::STANDARD};

use crate::{
    api_client::is_valid_lowercase_uuid, client_auth::StoredAuthTokenPair, http::protocol,
    session_api::grant_from_pair,
};

/// Read the iOS Keychain JSON for an account selected by the host.
pub fn migrate_ios_session(scope: AccountScope, plaintext: &str) -> RemoteResult<SessionGrant> {
    let pair = StoredAuthTokenPair::from_ios_keychain_json(plaintext)
        .map_err(|_| protocol("Invalid Keychain session"))?;
    grant_from_pair(scope, pair, None)
}

/// Split an Android DataStore envelope for host AES-GCM decryption.
pub fn android_session_envelope(value: &str) -> RemoteResult<([u8; 12], Vec<u8>)> {
    let mut parts = value.split(':');
    let (Some("v1"), Some(iv), Some(ciphertext), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(protocol("Invalid DataStore envelope"));
    };
    let iv = STANDARD
        .decode(iv)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| protocol("Invalid DataStore IV"))?;
    let ciphertext = STANDARD
        .decode(ciphertext)
        .ok()
        .filter(|bytes| bytes.len() > 16)
        .ok_or_else(|| protocol("Invalid DataStore ciphertext"))?;
    Ok((iv, ciphertext))
}

pub struct AndroidSessionMigration {
    pub grant: SessionGrant,
    pub pending_refresh_attempt_id: Option<String>,
}

/// Read plaintext after the host decrypts it. Keep a retry ID only for the same token.
pub fn migrate_android_session(
    scope: AccountScope,
    plaintext: &str,
    persisted_attempt: Option<&str>,
) -> RemoteResult<AndroidSessionMigration> {
    let pair = StoredAuthTokenPair::from_android_datastore_json(plaintext)
        .map_err(|_| protocol("Invalid DataStore session"))?;
    let pending_refresh_attempt_id = persisted_attempt
        .and_then(|text| text.split_once('|'))
        .filter(|(digest, id)| {
            is_valid_lowercase_uuid(id)
                && *digest == compute_sha256_hex(pair.refresh_token.as_bytes())
        })
        .map(|(_, id)| id.to_owned());
    let grant = grant_from_pair(scope, pair, None)?;
    Ok(AndroidSessionMigration {
        grant,
        pending_refresh_attempt_id,
    })
}
