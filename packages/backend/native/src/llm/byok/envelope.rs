use std::collections::BTreeMap;

use aes_gcm::{
  Aes256Gcm, Nonce,
  aead::{Aead, KeyInit, Payload},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

const PREFIX_V1: &str = "byok:v1:";
const PREFIX_V2: &str = "byok:v2:";
const KEYRING_PREFIX: &str = "byokring:v2:";
const INFO_V1: &[u8] = b"AFFiNE/Copilot/BYOK/v1";
const INFO_V2_PREFIX: &[u8] = b"AFFiNE/Copilot/BYOK/v2:";
const DEFAULT_V2_KID: &str = "default";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

pub(crate) struct CredentialEnvelopeKey {
  legacy_v1: Option<Zeroizing<[u8; 32]>>,
  active_v2_kid: Option<String>,
  v2_keys: BTreeMap<String, Zeroizing<[u8; 32]>>,
}

pub(crate) struct SensitiveCredential(Zeroizing<Vec<u8>>);

impl SensitiveCredential {
  pub(crate) fn new(value: impl Into<Vec<u8>>) -> Self {
    Self(Zeroizing::new(value.into()))
  }

  pub(crate) fn expose(&self) -> &[u8] {
    self.0.as_slice()
  }
}

#[derive(Debug, Error)]
pub(crate) enum CredentialEnvelopeError {
  #[error("credential_unavailable")]
  Unavailable,
}

fn valid_kid(kid: &str) -> bool {
  !kid.is_empty()
    && kid.len() <= 64
    && kid
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn derive_v1_key(secret: &[u8]) -> Result<Zeroizing<[u8; 32]>, CredentialEnvelopeError> {
  if secret.is_empty() {
    return Err(CredentialEnvelopeError::Unavailable);
  }
  let mut key = Zeroizing::new([0_u8; 32]);
  Hkdf::<Sha256>::new(None, secret)
    .expand(INFO_V1, key.as_mut())
    .map_err(|_| CredentialEnvelopeError::Unavailable)?;
  Ok(key)
}

fn derive_v2_key(secret: &[u8], kid: &str) -> Result<Zeroizing<[u8; 32]>, CredentialEnvelopeError> {
  if secret.is_empty() || !valid_kid(kid) {
    return Err(CredentialEnvelopeError::Unavailable);
  }
  let mut info = Vec::with_capacity(INFO_V2_PREFIX.len() + kid.len());
  info.extend_from_slice(INFO_V2_PREFIX);
  info.extend_from_slice(kid.as_bytes());
  let mut key = Zeroizing::new([0_u8; 32]);
  Hkdf::<Sha256>::new(None, secret)
    .expand(&info, key.as_mut())
    .map_err(|_| CredentialEnvelopeError::Unavailable)?;
  Ok(key)
}

fn v2_aad(kid: &str, base_aad: &[u8]) -> Vec<u8> {
  let mut aad = Vec::with_capacity(9 + kid.len() + base_aad.len());
  aad.extend_from_slice(b"byok:v2\0");
  aad.extend_from_slice(kid.as_bytes());
  aad.push(0);
  aad.extend_from_slice(base_aad);
  aad
}

impl CredentialEnvelopeKey {
  pub(crate) fn derive(root_secret: &[u8]) -> Result<Self, CredentialEnvelopeError> {
    if root_secret.is_empty() {
      return Err(CredentialEnvelopeError::Unavailable);
    }
    if let Ok(text) = std::str::from_utf8(root_secret)
      && let Some(spec) = text.trim().strip_prefix(KEYRING_PREFIX)
    {
      return Self::parse_keyring(spec);
    }
    let legacy_v1 = derive_v1_key(root_secret)?;
    let default_v2 = derive_v2_key(root_secret, DEFAULT_V2_KID)?;
    let mut v2_keys = BTreeMap::new();
    v2_keys.insert(DEFAULT_V2_KID.to_string(), default_v2);
    Ok(Self {
      legacy_v1: Some(legacy_v1),
      active_v2_kid: None,
      v2_keys,
    })
  }

  pub(crate) fn derive_with_keyring(
    instance_private_key: &[u8],
    keyring_override: Option<&str>,
  ) -> Result<Self, CredentialEnvelopeError> {
    let Some(keyring) = keyring_override else {
      return Self::derive(instance_private_key);
    };
    let spec = keyring
      .trim()
      .strip_prefix(KEYRING_PREFIX)
      .ok_or(CredentialEnvelopeError::Unavailable)?;
    let mut key = Self::parse_keyring(spec)?;
    if key.legacy_v1.is_none() && !instance_private_key.is_empty() {
      key.legacy_v1 = Some(derive_v1_key(instance_private_key)?);
    }
    Ok(key)
  }

  fn parse_keyring(spec: &str) -> Result<Self, CredentialEnvelopeError> {
    let (header, entries) = spec.split_once(';').ok_or(CredentialEnvelopeError::Unavailable)?;
    let mut active_kid: Option<String> = None;
    let mut legacy_kid: Option<String> = None;
    for attr in header.split(',').filter(|s| !s.is_empty()) {
      if let Some(kid) = attr.strip_prefix("active=") {
        if !valid_kid(kid) {
          return Err(CredentialEnvelopeError::Unavailable);
        }
        active_kid = Some(kid.to_string());
      } else if let Some(kid) = attr.strip_prefix("legacy=") {
        if !valid_kid(kid) {
          return Err(CredentialEnvelopeError::Unavailable);
        }
        legacy_kid = Some(kid.to_string());
      } else {
        return Err(CredentialEnvelopeError::Unavailable);
      }
    }
    let active_v2_kid = active_kid.ok_or(CredentialEnvelopeError::Unavailable)?;
    let mut v2_keys = BTreeMap::new();
    let mut legacy_v1 = None;
    for pair in entries.split(',').filter(|s| !s.is_empty()) {
      let (kid, secret_b64) = pair.split_once('=').ok_or(CredentialEnvelopeError::Unavailable)?;
      if !valid_kid(kid) || v2_keys.contains_key(kid) {
        return Err(CredentialEnvelopeError::Unavailable);
      }
      let secret = Zeroizing::new(
        URL_SAFE_NO_PAD
          .decode(secret_b64)
          .map_err(|_| CredentialEnvelopeError::Unavailable)?,
      );
      if secret.is_empty() {
        return Err(CredentialEnvelopeError::Unavailable);
      }
      if legacy_kid.as_deref() == Some(kid) {
        legacy_v1 = Some(derive_v1_key(&secret)?);
      }
      v2_keys.insert(kid.to_string(), derive_v2_key(&secret, kid)?);
    }
    if !v2_keys.contains_key(&active_v2_kid) {
      return Err(CredentialEnvelopeError::Unavailable);
    }
    if legacy_kid.is_some() && legacy_v1.is_none() {
      return Err(CredentialEnvelopeError::Unavailable);
    }
    Ok(Self {
      legacy_v1,
      active_v2_kid: Some(active_v2_kid),
      v2_keys,
    })
  }

  pub(crate) fn encrypt(
    &self,
    credential: &SensitiveCredential,
    aad: &[u8],
  ) -> Result<String, CredentialEnvelopeError> {
    if let Some(kid) = self.active_v2_kid.as_deref() {
      return self.encrypt_v2(kid, credential, aad);
    }
    let key = self.legacy_v1.as_ref().ok_or(CredentialEnvelopeError::Unavailable)?;
    seal_payload(key.as_slice(), PREFIX_V1, credential.expose(), aad)
  }

  pub(crate) fn encrypt_v2(
    &self,
    kid: &str,
    credential: &SensitiveCredential,
    aad: &[u8],
  ) -> Result<String, CredentialEnvelopeError> {
    if !valid_kid(kid) {
      return Err(CredentialEnvelopeError::Unavailable);
    }
    let key = self.v2_keys.get(kid).ok_or(CredentialEnvelopeError::Unavailable)?;
    let bound_aad = v2_aad(kid, aad);
    let prefix = format!("{PREFIX_V2}{kid}:");
    seal_payload(key.as_slice(), &prefix, credential.expose(), &bound_aad)
  }

  pub(crate) fn decrypt(&self, envelope: &str, aad: &[u8]) -> Result<SensitiveCredential, CredentialEnvelopeError> {
    if let Some(rest) = envelope.strip_prefix(PREFIX_V2) {
      let (kid, encoded) = rest.split_once(':').ok_or(CredentialEnvelopeError::Unavailable)?;
      if !valid_kid(kid) {
        return Err(CredentialEnvelopeError::Unavailable);
      }
      let key = self.v2_keys.get(kid).ok_or(CredentialEnvelopeError::Unavailable)?;
      let bound_aad = v2_aad(kid, aad);
      return open_payload(key.as_slice(), encoded, &bound_aad);
    }
    let encoded = envelope
      .strip_prefix(PREFIX_V1)
      .ok_or(CredentialEnvelopeError::Unavailable)?;
    let key = self.legacy_v1.as_ref().ok_or(CredentialEnvelopeError::Unavailable)?;
    open_payload(key.as_slice(), encoded, aad)
  }
}

fn seal_payload(raw_key: &[u8], prefix: &str, plaintext: &[u8], aad: &[u8]) -> Result<String, CredentialEnvelopeError> {
  let cipher = Aes256Gcm::new_from_slice(raw_key).map_err(|_| CredentialEnvelopeError::Unavailable)?;
  let mut nonce = [0_u8; NONCE_LEN];
  rand::rng().fill_bytes(&mut nonce);
  let ciphertext = cipher
    .encrypt(Nonce::from_slice(&nonce), Payload { msg: plaintext, aad })
    .map_err(|_| CredentialEnvelopeError::Unavailable)?;
  let mut body = Vec::with_capacity(NONCE_LEN + ciphertext.len());
  body.extend_from_slice(&nonce);
  body.extend_from_slice(&ciphertext);
  let encoded = URL_SAFE_NO_PAD.encode(&body);
  body.zeroize();
  Ok(format!("{prefix}{encoded}"))
}

fn open_payload(raw_key: &[u8], encoded: &str, aad: &[u8]) -> Result<SensitiveCredential, CredentialEnvelopeError> {
  let mut body = URL_SAFE_NO_PAD
    .decode(encoded)
    .map_err(|_| CredentialEnvelopeError::Unavailable)?;
  if body.len() < NONCE_LEN + TAG_LEN {
    body.zeroize();
    return Err(CredentialEnvelopeError::Unavailable);
  }
  let (nonce, ciphertext) = body.split_at(NONCE_LEN);
  let cipher = Aes256Gcm::new_from_slice(raw_key).map_err(|_| CredentialEnvelopeError::Unavailable)?;
  let result = cipher
    .decrypt(Nonce::from_slice(nonce), Payload { msg: ciphertext, aad })
    .map(SensitiveCredential::new)
    .map_err(|_| CredentialEnvelopeError::Unavailable);
  body.zeroize();
  result
}

pub(crate) fn server_aad(workspace_id: &str, profile_id: &str, provider: &str, endpoint_identity: &str) -> Vec<u8> {
  ["server", workspace_id, profile_id, provider, endpoint_identity]
    .join("\0")
    .into_bytes()
}

pub(crate) fn local_aad(
  workspace_id: &str,
  user_id: &str,
  lease_id: &str,
  index: usize,
  provider: &str,
  endpoint_identity: &str,
) -> Vec<u8> {
  [
    "local".to_string(),
    workspace_id.to_string(),
    user_id.to_string(),
    lease_id.to_string(),
    index.to_string(),
    provider.to_string(),
    endpoint_identity.to_string(),
  ]
  .join("\0")
  .into_bytes()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn round_trips_with_random_nonce_and_rejects_tampering() {
    let key = CredentialEnvelopeKey::derive(b"stable-root").unwrap();
    let credential = SensitiveCredential::new(b"secret".to_vec());
    let aad = server_aad("workspace", "profile", "openai", "default");
    let first = key.encrypt(&credential, &aad).unwrap();
    let second = key.encrypt(&credential, &aad).unwrap();
    assert_ne!(first, second);
    assert_eq!(key.decrypt(&first, &aad).unwrap().expose(), b"secret");

    let mut tampered = first.into_bytes();
    let last = tampered.len() - 1;
    tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
    assert!(key.decrypt(std::str::from_utf8(&tampered).unwrap(), &aad).is_err());
  }

  #[test]
  fn v2_authenticated_kid_rotation_and_v1_compat() {
    let old_secret = URL_SAFE_NO_PAD.encode(b"master-secret-k1-0123456789abcdef");
    let new_secret = URL_SAFE_NO_PAD.encode(b"master-secret-k2-fedcba9876543210");
    let legacy_key = CredentialEnvelopeKey::derive(b"master-secret-k1-0123456789abcdef").unwrap();
    let aad = server_aad("workspace", "profile", "openai", "default");
    let cred = SensitiveCredential::new(b"sk-live-secret".to_vec());

    let v1_ct = legacy_key.encrypt(&cred, &aad).unwrap();
    assert!(v1_ct.starts_with("byok:v1:"));
    let v2_default_ct = legacy_key.encrypt_v2("default", &cred, &aad).unwrap();
    assert!(v2_default_ct.starts_with("byok:v2:default:"));
    assert_eq!(
      legacy_key.decrypt(&v2_default_ct, &aad).unwrap().expose(),
      b"sk-live-secret"
    );

    let keyring_spec = format!("byokring:v2:active=k2,legacy=k1;k1={old_secret},k2={new_secret}");
    let rotated = CredentialEnvelopeKey::derive(keyring_spec.as_bytes()).unwrap();
    assert_eq!(rotated.decrypt(&v1_ct, &aad).unwrap().expose(), b"sk-live-secret");

    let k1_only = CredentialEnvelopeKey::derive(format!("byokring:v2:active=k1;k1={old_secret}").as_bytes()).unwrap();
    let k1_ct = k1_only.encrypt(&cred, &aad).unwrap();
    assert!(k1_ct.starts_with("byok:v2:k1:"));
    assert_eq!(rotated.decrypt(&k1_ct, &aad).unwrap().expose(), b"sk-live-secret");

    let k2_ct = rotated.encrypt(&cred, &aad).unwrap();
    assert!(k2_ct.starts_with("byok:v2:k2:"));
    assert_eq!(rotated.decrypt(&k2_ct, &aad).unwrap().expose(), b"sk-live-secret");

    // Rewriting kid prefix fails authenticated AAD & HKDF separation
    let forged_kid = k1_ct.replacen("byok:v2:k1:", "byok:v2:k2:", 1);
    assert!(rotated.decrypt(&forged_kid, &aad).is_err());
    assert!(k1_only.decrypt(&k2_ct, &aad).is_err());
  }

  #[test]
  fn rejects_wrong_context_key_version_and_legacy_ciphertext() {
    let key = CredentialEnvelopeKey::derive(b"stable-root").unwrap();
    let credential = SensitiveCredential::new(b"secret".to_vec());
    let aad = server_aad("workspace", "profile", "openai", "default");
    let encrypted = key.encrypt(&credential, &aad).unwrap();
    assert!(
      key
        .decrypt(&encrypted, &server_aad("other", "profile", "openai", "default"))
        .is_err()
    );
    assert!(
      CredentialEnvelopeKey::derive(b"other")
        .unwrap()
        .decrypt(&encrypted, &aad)
        .is_err()
    );
    assert!(
      key
        .decrypt(&encrypted.replacen("byok:v1:", "byok:v2:", 1), &aad)
        .is_err()
    );
    assert!(
      key
        .decrypt(&encrypted.replacen("byok:v1:", "byok:v2:default:", 1), &aad)
        .is_err()
    );
    assert!(key.decrypt("bGVnYWN5", &aad).is_err());
  }

  #[test]
  fn requires_stable_root_secret() {
    assert!(CredentialEnvelopeKey::derive(b"").is_err());
  }
}
