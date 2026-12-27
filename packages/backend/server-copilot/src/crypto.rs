use std::collections::BTreeMap;

use aes_gcm::{
  Aes256Gcm, Nonce,
  aead::{Aead, KeyInit, Payload},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use server_types::DomainError;

const PREFIX_V1: &str = "byok:v1:";
const PREFIX_V2: &str = "byok:v2:";
const KEYRING_PREFIX: &str = "byokring:v2:";
const INFO_V1: &[u8] = b"AFFiNE/Copilot/BYOK/v1";
const INFO_V2_PREFIX: &[u8] = b"AFFiNE/Copilot/BYOK/v2:";
const DEFAULT_V2_KID: &str = "default";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

pub fn sanitize_byok_error(raw: &str, secret: Option<&str>) -> String {
  let mut cleaned = raw.to_string();
  if let Some(secret) = secret.filter(|s| !s.is_empty()) {
    cleaned = cleaned.replace(secret, "[REDACTED]");
  }
  cleaned = redact_prefixed_tokens(&cleaned, "bearer", true);
  cleaned = redact_prefixed_tokens(&cleaned, "x-api-key", true);
  cleaned = redact_prefixed_tokens(&cleaned, "x-goog-api-key", true);
  cleaned = redact_prefixed_tokens(&cleaned, "api_key", true);
  cleaned = redact_prefixed_tokens(&cleaned, "sk-", false);
  cleaned
}

fn redact_prefixed_tokens(input: &str, marker: &str, keep_marker: bool) -> String {
  let mut out = String::with_capacity(input.len());
  let lower = input.to_ascii_lowercase();
  let bytes = input.as_bytes();
  let mut cursor = 0;

  while cursor < input.len() {
    let Some(rel) = lower[cursor..].find(marker) else {
      out.push_str(&input[cursor..]);
      break;
    };
    let start = cursor + rel;
    let after_marker = start + marker.len();

    if keep_marker {
      let mut value_start = after_marker;
      while value_start < bytes.len() && matches!(bytes[value_start], b':' | b'=' | b' ' | b'\t' | b'"' | b'\'') {
        value_start += 1;
      }
      if value_start == after_marker || value_start >= bytes.len() {
        out.push_str(&input[cursor..after_marker]);
        cursor = after_marker;
        continue;
      }
      let value_end = token_end(input, value_start);
      if value_end == value_start {
        out.push_str(&input[cursor..value_start]);
        cursor = value_start;
        continue;
      }
      out.push_str(&input[cursor..value_start]);
      out.push_str("[REDACTED]");
      cursor = value_end;
    } else {
      let value_end = token_end(input, start);
      out.push_str(&input[cursor..start]);
      out.push_str("[REDACTED]");
      cursor = value_end;
    }
  }
  out
}

fn token_end(input: &str, start: usize) -> usize {
  input[start..]
    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '}' | ')' | ']'))
    .map(|off| start + off)
    .unwrap_or(input.len())
}

pub struct CredentialEnvelopeKey {
  legacy_v1: Option<Zeroizing<[u8; 32]>>,
  active_v2_kid: Option<String>,
  v2_keys: BTreeMap<String, Zeroizing<[u8; 32]>>,
}

fn valid_kid(kid: &str) -> bool {
  !kid.is_empty()
    && kid.len() <= 64
    && kid
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn derive_v1_key(secret: &[u8]) -> Result<Zeroizing<[u8; 32]>, DomainError> {
  if secret.is_empty() {
    return Err(DomainError::Internal("derive BYOK envelope key failed".to_string()));
  }
  let mut key = Zeroizing::new([0_u8; 32]);
  Hkdf::<Sha256>::new(None, secret)
    .expand(INFO_V1, key.as_mut())
    .map_err(|_| DomainError::Internal("derive BYOK envelope key failed".to_string()))?;
  Ok(key)
}

fn derive_v2_key(secret: &[u8], kid: &str) -> Result<Zeroizing<[u8; 32]>, DomainError> {
  if secret.is_empty() || !valid_kid(kid) {
    return Err(DomainError::Internal("derive BYOK envelope key failed".to_string()));
  }
  let mut info = Vec::with_capacity(INFO_V2_PREFIX.len() + kid.len());
  info.extend_from_slice(INFO_V2_PREFIX);
  info.extend_from_slice(kid.as_bytes());
  let mut key = Zeroizing::new([0_u8; 32]);
  Hkdf::<Sha256>::new(None, secret)
    .expand(&info, key.as_mut())
    .map_err(|_| DomainError::Internal("derive BYOK envelope key failed".to_string()))?;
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
  #[cfg(test)]
  pub(super) fn derive(root_secret: &[u8]) -> Result<Self, DomainError> {
    Self::derive_with_keyring(root_secret, None)
  }

  pub(super) fn derive_with_keyring(
    instance_private_key: &[u8],
    keyring_override: Option<&str>,
  ) -> Result<Self, DomainError> {
    if let Some(raw_keyring) = keyring_override.map(str::trim).filter(|s| !s.is_empty()) {
      let spec = raw_keyring
        .strip_prefix(KEYRING_PREFIX)
        .ok_or_else(|| DomainError::Validation("copilot BYOK keyring must start with byokring:v2:".to_string()))?;
      let mut key = Self::parse_keyring(spec)?;
      if key.legacy_v1.is_none() && !instance_private_key.is_empty() {
        key.legacy_v1 = Some(derive_v1_key(instance_private_key)?);
      }
      return Ok(key);
    }
    if instance_private_key.is_empty() {
      return Err(DomainError::Internal("derive BYOK envelope key failed".to_string()));
    }
    if let Ok(text) = std::str::from_utf8(instance_private_key)
      && let Some(spec) = text.trim().strip_prefix(KEYRING_PREFIX)
    {
      return Self::parse_keyring(spec);
    }
    let legacy_v1 = derive_v1_key(instance_private_key)?;
    let default_v2 = derive_v2_key(instance_private_key, DEFAULT_V2_KID)?;
    let mut v2_keys = BTreeMap::new();
    v2_keys.insert(DEFAULT_V2_KID.to_string(), default_v2);
    Ok(Self {
      legacy_v1: Some(legacy_v1),
      active_v2_kid: None,
      v2_keys,
    })
  }

  fn parse_keyring(spec: &str) -> Result<Self, DomainError> {
    let err = || DomainError::Internal("derive BYOK envelope key failed".to_string());
    let (header, entries) = spec.split_once(';').ok_or_else(err)?;
    let mut active_kid: Option<String> = None;
    let mut legacy_kid: Option<String> = None;
    for attr in header.split(',').filter(|s| !s.is_empty()) {
      if let Some(kid) = attr.strip_prefix("active=") {
        if !valid_kid(kid) {
          return Err(err());
        }
        active_kid = Some(kid.to_string());
      } else if let Some(kid) = attr.strip_prefix("legacy=") {
        if !valid_kid(kid) {
          return Err(err());
        }
        legacy_kid = Some(kid.to_string());
      } else {
        return Err(err());
      }
    }
    let active_v2_kid = active_kid.ok_or_else(err)?;
    let mut v2_keys = BTreeMap::new();
    let mut legacy_v1 = None;
    for pair in entries.split(',').filter(|s| !s.is_empty()) {
      let (kid, secret_b64) = pair.split_once('=').ok_or_else(err)?;
      if !valid_kid(kid) || v2_keys.contains_key(kid) {
        return Err(err());
      }
      let secret = Zeroizing::new(URL_SAFE_NO_PAD.decode(secret_b64).map_err(|_| err())?);
      if secret.is_empty() {
        return Err(err());
      }
      if legacy_kid.as_deref() == Some(kid) {
        legacy_v1 = Some(derive_v1_key(&secret)?);
      }
      v2_keys.insert(kid.to_string(), derive_v2_key(&secret, kid)?);
    }
    if !v2_keys.contains_key(&active_v2_kid) {
      return Err(err());
    }
    if legacy_kid.is_some() && legacy_v1.is_none() {
      return Err(err());
    }
    Ok(Self {
      legacy_v1,
      active_v2_kid: Some(active_v2_kid),
      v2_keys,
    })
  }

  pub(super) fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<String, DomainError> {
    if let Some(kid) = self.active_v2_kid.as_deref() {
      return self.encrypt_v2(kid, plaintext, aad);
    }
    let key = self
      .legacy_v1
      .as_ref()
      .ok_or_else(|| DomainError::Internal("encrypt BYOK credential failed".to_string()))?;
    seal_payload(key.as_slice(), PREFIX_V1, plaintext, aad)
  }

  pub(super) fn encrypt_v2(&self, kid: &str, plaintext: &[u8], aad: &[u8]) -> Result<String, DomainError> {
    if !valid_kid(kid) {
      return Err(DomainError::Internal("encrypt BYOK credential failed".to_string()));
    }
    let key = self
      .v2_keys
      .get(kid)
      .ok_or_else(|| DomainError::Internal("encrypt BYOK credential failed".to_string()))?;
    let bound_aad = v2_aad(kid, aad);
    let prefix = format!("{PREFIX_V2}{kid}:");
    seal_payload(key.as_slice(), &prefix, plaintext, &bound_aad)
  }

  pub(super) fn decrypt(&self, envelope: &str, aad: &[u8]) -> Result<Vec<u8>, DomainError> {
    let auth_err = || DomainError::Unauthorized("BYOK credential decryption failed".to_string());
    if let Some(rest) = envelope.strip_prefix(PREFIX_V2) {
      let (kid, encoded) = rest.split_once(':').ok_or_else(auth_err)?;
      if !valid_kid(kid) {
        return Err(auth_err());
      }
      let key = self.v2_keys.get(kid).ok_or_else(auth_err)?;
      let bound_aad = v2_aad(kid, aad);
      return open_payload(key.as_slice(), encoded, &bound_aad);
    }
    let encoded = envelope.strip_prefix(PREFIX_V1).ok_or_else(auth_err)?;
    let key = self.legacy_v1.as_ref().ok_or_else(auth_err)?;
    open_payload(key.as_slice(), encoded, aad)
  }
}

fn seal_payload(raw_key: &[u8], prefix: &str, plaintext: &[u8], aad: &[u8]) -> Result<String, DomainError> {
  let cipher = Aes256Gcm::new_from_slice(raw_key)
    .map_err(|_| DomainError::Internal("initialize BYOK envelope cipher failed".to_string()))?;
  let mut nonce = [0_u8; NONCE_LEN];
  rand::rng().fill_bytes(&mut nonce);
  let ciphertext = cipher
    .encrypt(&Nonce::from(nonce), Payload { msg: plaintext, aad })
    .map_err(|_| DomainError::Internal("encrypt BYOK credential failed".to_string()))?;
  let mut body = Vec::with_capacity(NONCE_LEN + ciphertext.len());
  body.extend_from_slice(&nonce);
  body.extend_from_slice(&ciphertext);
  let encoded = URL_SAFE_NO_PAD.encode(&body);
  body.zeroize();
  Ok(format!("{prefix}{encoded}"))
}

fn open_payload(raw_key: &[u8], encoded: &str, aad: &[u8]) -> Result<Vec<u8>, DomainError> {
  let auth_err = || DomainError::Unauthorized("BYOK credential decryption failed".to_string());
  let mut body = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| auth_err())?;
  if body.len() < NONCE_LEN + TAG_LEN {
    body.zeroize();
    return Err(auth_err());
  }
  let (nonce, ciphertext) = body.split_first_chunk::<NONCE_LEN>().ok_or_else(auth_err)?;
  let cipher = Aes256Gcm::new_from_slice(raw_key)
    .map_err(|_| DomainError::Internal("initialize BYOK envelope cipher failed".to_string()))?;
  let result = cipher
    .decrypt(&Nonce::from(*nonce), Payload { msg: ciphertext, aad })
    .map_err(|_| auth_err());
  body.zeroize();
  result
}

pub(super) fn derive_cipher_with_keyring(
  instance_private_key: &[u8],
  keyring_override: Option<&str>,
) -> Result<CredentialEnvelopeKey, DomainError> {
  CredentialEnvelopeKey::derive_with_keyring(instance_private_key, keyring_override)
}

pub(super) fn encrypt_secret(
  cipher: &CredentialEnvelopeKey,
  plaintext: &[u8],
  aad: &[u8],
) -> Result<String, DomainError> {
  cipher.encrypt(plaintext, aad)
}

pub(super) fn decrypt_secret(
  cipher: &CredentialEnvelopeKey,
  encoded: &str,
  aad: &[u8],
) -> Result<Vec<u8>, DomainError> {
  cipher.decrypt(encoded, aad)
}

pub fn server_aad(workspace_id: &str, profile_id: &str, provider: &str, endpoint_identity: &str) -> Vec<u8> {
  ["server", workspace_id, profile_id, provider, endpoint_identity]
    .join("\0")
    .into_bytes()
}

pub(super) fn local_aad(
  workspace_id: &str,
  user_id: &str,
  lease_id: &str,
  index: usize,
  provider: &str,
  endpoint_identity: &str,
) -> Vec<u8> {
  let idx = index.to_string();
  [
    "local",
    workspace_id,
    user_id,
    lease_id,
    &idx,
    provider,
    endpoint_identity,
  ]
  .join("\0")
  .into_bytes()
}

pub fn token_hash(value: &str) -> String {
  hex::encode(Sha256::digest(value.as_bytes()))
}
