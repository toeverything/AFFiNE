use std::{collections::BTreeMap, sync::OnceLock};

use affine_core::access_control::{
  AccessContext, AccessDiagnostic, AccessGrant, Deployment as CoreDeployment, EntitlementFact, LicenseError,
  LicenseVerifier, Limits, Plan, Rights, VerifiedLicenseClaims, resolve_entitlements,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeZone, Utc};
use ml_dsa::{
  EncodedSignature, EncodedVerifyingKey, MlDsa87, Signature as MlSignature, VerifyingKey as MlVerifyingKey,
};
use p256::{
  ecdsa::{Signature as EsSignature, VerifyingKey as EsVerifyingKey, signature::Verifier},
  pkcs8::{DecodePublicKey, EncodePublicKey, LineEnding},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod bundled {
  include!(concat!(env!("OUT_DIR"), "/bundled_community.rs"));
}

pub const LICENSE_V2_ALG: &str = "es256+mldsa87";
pub const LICENSE_V2_DOMAIN_CTX: &[u8] = b"affine-license-v2";
pub const COMMUNITY_DEFAULT_KID: &str = "community-default-v1";
pub const PRO_V1_KID: &str = "pro-v1";
pub const COPILOT_PROMPT_KID: &str = "copilot-prompt-v1";

pub const COMMUNITY_MAX_SEATS: i32 = 10;
pub const COMMUNITY_MAX_STORAGE_BYTES: i64 = 100 * 1024 * 1024 * 1024;
pub const COMMUNITY_MAX_BLOB_BYTES: i64 = 100 * 1024 * 1024;

static UNMASKED_PRO_PUBLIC_KEY: OnceLock<Option<String>> = OnceLock::new();
static UNMASKED_COMMUNITY_PUBLIC_KEY: OnceLock<Option<String>> = OnceLock::new();
static UNMASKED_DEFAULT_SELFHOST_LICENSE: OnceLock<Vec<u8>> = OnceLock::new();
const MAX_SAFE_INT: i64 = (1_i64 << 53) - 1;

static DEFAULT_PRO_KEYRING: OnceLock<Result<HybridKeyring, LicenseV2Error>> = OnceLock::new();
static DEFAULT_SELFHOST_GRANT: OnceLock<AccessGrant> = OnceLock::new();

fn unmask_bytes(seed: &[u8; 32], domain: &[u8], masked: &[u8]) -> Vec<u8> {
  let mut out = Vec::with_capacity(masked.len());
  for (counter, chunk) in masked.chunks(32).enumerate() {
    let mut hasher = Sha256::new();
    hasher.update(b"affine-bundled-mask-v2:");
    hasher.update(domain);
    hasher.update(b":");
    hasher.update(seed);
    hasher.update((counter as u64).to_le_bytes());
    let stream = hasher.finalize();
    for (byte, mask) in chunk.iter().zip(stream.iter()) {
      out.push(byte ^ mask);
    }
  }
  out
}

pub fn affine_pro_public_key() -> Option<&'static str> {
  if bundled::BUNDLED_PRO_PRESENT {
    return UNMASKED_PRO_PUBLIC_KEY
      .get_or_init(|| {
        String::from_utf8(unmask_bytes(
          &bundled::BUNDLED_MASK_SEED,
          b"pro_pk",
          &bundled::MASKED_PRO_PUBLIC_KEY,
        ))
        .ok()
      })
      .as_deref();
  }
  #[cfg(any(test, debug_assertions))]
  return crate::DEBUG_AFFINE_PRO_PUBLIC_KEY;
  #[cfg(not(any(test, debug_assertions)))]
  None
}

pub(crate) fn community_default_public_key() -> Option<&'static str> {
  UNMASKED_COMMUNITY_PUBLIC_KEY
    .get_or_init(|| {
      if !bundled::BUNDLED_COMMUNITY_PRESENT || bundled::MASKED_COMMUNITY_PUBLIC_KEY.is_empty() {
        return None;
      }
      let bytes = unmask_bytes(
        &bundled::BUNDLED_MASK_SEED,
        b"pk",
        &bundled::MASKED_COMMUNITY_PUBLIC_KEY,
      );
      String::from_utf8(bytes)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    })
    .as_deref()
}

pub(crate) fn default_selfhost_license_bytes() -> &'static [u8] {
  UNMASKED_DEFAULT_SELFHOST_LICENSE
    .get_or_init(|| {
      unmask_bytes(
        &bundled::BUNDLED_MASK_SEED,
        b"lic",
        &bundled::MASKED_DEFAULT_SELFHOST_LICENSE,
      )
    })
    .as_slice()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyPurpose {
  CommunityDefault,
  CommercialLicense,
  CopilotPrompt,
}

pub struct HybridVerifyingKey {
  pub kid: String,
  pub purpose: KeyPurpose,
  pub alg: &'static str,
  pub es256: EsVerifyingKey,
  pub mldsa87: Box<MlVerifyingKey<MlDsa87>>,
}

#[derive(Default)]
pub struct HybridKeyring {
  keys: BTreeMap<String, HybridVerifyingKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PublicKeyJson {
  v: u32,
  alg: String,
  kid: String,
  es256: String,
  mldsa87: String,
}

pub fn parse_hybrid_verifying_key(raw: &str, purpose: KeyPurpose) -> Result<HybridVerifyingKey, LicenseV2Error> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Err(LicenseV2Error::PublicKeyMissing);
  }
  let (kid, es_b64, ml_b64) = if let Some(rest) = trimmed.strip_prefix("afpk2:") {
    let mut parts = rest.split(':');
    let kid = parts.next().ok_or(LicenseV2Error::InvalidPublicKey)?.to_string();
    let es = parts.next().ok_or(LicenseV2Error::InvalidPublicKey)?.to_string();
    let ml = parts.next().ok_or(LicenseV2Error::InvalidPublicKey)?.to_string();
    if parts.next().is_some() || kid.is_empty() {
      return Err(LicenseV2Error::InvalidPublicKey);
    }
    (kid, es, ml)
  } else if trimmed.starts_with('{') {
    let parsed: PublicKeyJson = serde_json::from_str(trimmed).map_err(|_| LicenseV2Error::InvalidPublicKey)?;
    if parsed.v != 2 || parsed.alg != LICENSE_V2_ALG || parsed.kid.trim().is_empty() {
      return Err(LicenseV2Error::InvalidPublicKey);
    }
    (parsed.kid, parsed.es256, parsed.mldsa87)
  } else {
    return Err(LicenseV2Error::InvalidPublicKey);
  };

  let purpose_matches_kid = match purpose {
    KeyPurpose::CommunityDefault => kid == COMMUNITY_DEFAULT_KID,
    KeyPurpose::CommercialLicense => kid == PRO_V1_KID,
    KeyPurpose::CopilotPrompt => kid == COPILOT_PROMPT_KID,
  };
  if !purpose_matches_kid {
    return Err(LicenseV2Error::InvalidPublicKey);
  }

  let es_der = URL_SAFE_NO_PAD
    .decode(&es_b64)
    .map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let es256 = EsVerifyingKey::from_public_key_der(&es_der).map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let ml_raw = URL_SAFE_NO_PAD
    .decode(&ml_b64)
    .map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let ml_enc =
    EncodedVerifyingKey::<MlDsa87>::try_from(ml_raw.as_slice()).map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let mldsa87 = Box::new(MlVerifyingKey::<MlDsa87>::decode(&ml_enc));

  Ok(HybridVerifyingKey {
    kid,
    purpose,
    alg: LICENSE_V2_ALG,
    es256,
    mldsa87,
  })
}

impl HybridKeyring {
  pub fn register(&mut self, purpose: KeyPurpose, raw_key: &str) -> Result<(), LicenseV2Error> {
    let key = parse_hybrid_verifying_key(raw_key, purpose)?;
    if self.keys.contains_key(&key.kid) {
      return Err(LicenseV2Error::InvalidPublicKey);
    }
    self.keys.insert(key.kid.clone(), key);
    Ok(())
  }

  pub fn verify(
    &self,
    expected_purpose: KeyPurpose,
    kid: &str,
    canonical_message: &[u8],
    domain_ctx: &[u8],
    signatures: &LicenseSignaturesV2,
  ) -> Result<(), LicenseV2Error> {
    let entry = self.keys.get(kid).ok_or(LicenseV2Error::InvalidPublicKey)?;
    if entry.purpose != expected_purpose || entry.alg != LICENSE_V2_ALG {
      return Err(LicenseV2Error::InvalidPublicKey);
    }
    let es_bytes = URL_SAFE_NO_PAD
      .decode(signatures.es256.trim())
      .map_err(|_| LicenseV2Error::InvalidSignature)?;
    let es_sig = EsSignature::from_der(&es_bytes).map_err(|_| LicenseV2Error::InvalidSignature)?;
    entry
      .es256
      .verify(canonical_message, &es_sig)
      .map_err(|_| LicenseV2Error::InvalidSignature)?;

    let ml_bytes = URL_SAFE_NO_PAD
      .decode(signatures.mldsa87.trim())
      .map_err(|_| LicenseV2Error::InvalidSignature)?;
    let ml_enc =
      EncodedSignature::<MlDsa87>::try_from(ml_bytes.as_slice()).map_err(|_| LicenseV2Error::InvalidSignature)?;
    let ml_sig = MlSignature::<MlDsa87>::decode(&ml_enc).ok_or(LicenseV2Error::InvalidSignature)?;
    if !entry
      .mldsa87
      .verify_with_context(canonical_message, domain_ctx, &ml_sig)
    {
      return Err(LicenseV2Error::InvalidSignature);
    }
    Ok(())
  }
}

pub(crate) fn pro_key_to_legacy_pem(pro_public_key: Option<&str>) -> Result<Option<String>, LicenseV2Error> {
  let Some(trimmed) = pro_public_key.map(str::trim).filter(|s| !s.is_empty()) else {
    return Ok(None);
  };
  let es_b64 = if let Some(rest) = trimmed.strip_prefix("afpk2:") {
    let mut parts = rest.split(':');
    let (Some(PRO_V1_KID), Some(es), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
      return Err(LicenseV2Error::InvalidPublicKey);
    };
    es.to_string()
  } else if trimmed.starts_with('{') {
    let parsed: PublicKeyJson = serde_json::from_str(trimmed).map_err(|_| LicenseV2Error::InvalidPublicKey)?;
    if parsed.v != 2 || parsed.alg != LICENSE_V2_ALG || parsed.kid != PRO_V1_KID {
      return Err(LicenseV2Error::InvalidPublicKey);
    }
    parsed.es256
  } else {
    return Ok(Some(trimmed.to_string()));
  };
  let es_der = URL_SAFE_NO_PAD
    .decode(es_b64)
    .map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let es_vk = EsVerifyingKey::from_public_key_der(&es_der).map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  let pem = es_vk
    .to_public_key_pem(LineEnding::LF)
    .map_err(|_| LicenseV2Error::InvalidPublicKey)?;
  Ok(Some(pem))
}

#[derive(Deserialize)]
struct EnvelopeProbe {
  #[serde(rename = "signatureVersion")]
  signature_version: Option<serde::de::IgnoredAny>,
  claims: Option<ClaimsVersionProbe>,
}

#[derive(Deserialize)]
struct ClaimsVersionProbe {
  #[serde(rename = "formatVersion")]
  format_version: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseScopeV2 {
  pub kind: String,
  pub workspace_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseLimitsV2 {
  pub blob_limit_bytes: i64,
  pub storage_quota_bytes: i64,
  pub seat_limit: i32,
  pub seat_quota_bytes: Option<i64>,
  pub history_period_seconds: i64,
  pub copilot_action_limit: Option<i32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseRightsV2 {
  pub commercial: bool,
  pub copilot_byok: bool,
  pub unlimited_copilot: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseClaimsV2 {
  pub format_version: u32,
  pub alg: String,
  pub kid: String,
  pub license_id: String,
  pub audience: String,
  pub scope: LicenseScopeV2,
  pub tier: String,
  pub limits: LicenseLimitsV2,
  pub rights: LicenseRightsV2,
  pub recurring: Option<String>,
  pub issued_at: String,
  pub not_before: String,
  pub expires_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseSignaturesV2 {
  pub es256: String,
  pub mldsa87: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LicenseEnvelopeV2 {
  pub claims: LicenseClaimsV2,
  pub signatures: LicenseSignaturesV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LicenseV2Error {
  #[error("license public key missing")]
  PublicKeyMissing,
  #[error("invalid license public key")]
  InvalidPublicKey,
  #[error("invalid license envelope")]
  InvalidEnvelope,
  #[error("invalid license signature")]
  InvalidSignature,
  #[error("invalid license claims")]
  InvalidClaims,
  #[error("license workspace mismatch")]
  WorkspaceMismatch,
  #[error("license not yet valid")]
  NotBefore,
  #[error("license expired")]
  Expired,
}

impl LicenseV2Error {
  pub fn code(self) -> &'static str {
    match self {
      Self::PublicKeyMissing => "public_key_missing",
      Self::InvalidPublicKey => "invalid_public_key",
      Self::InvalidEnvelope => "invalid_envelope",
      Self::InvalidSignature => "invalid_signature",
      Self::InvalidClaims => "invalid_claims",
      Self::WorkspaceMismatch => "workspace_mismatch",
      Self::NotBefore => "not_before",
      Self::Expired => "expired",
    }
  }

  pub fn is_server_config_error(self) -> bool {
    matches!(self, Self::PublicKeyMissing | Self::InvalidPublicKey)
  }

  pub fn to_core_license_error(self) -> LicenseError {
    match self {
      Self::PublicKeyMissing | Self::InvalidPublicKey => LicenseError::InvalidPublicKey,
      Self::InvalidEnvelope => LicenseError::InvalidEnvelope,
      Self::InvalidSignature => LicenseError::InvalidSignature,
      Self::InvalidClaims => LicenseError::InvalidClaims,
      Self::WorkspaceMismatch => LicenseError::WorkspaceMismatch,
      Self::NotBefore => LicenseError::NotBefore,
      Self::Expired => LicenseError::Expired,
    }
  }
}

impl From<LicenseError> for LicenseV2Error {
  fn from(error: LicenseError) -> Self {
    match error {
      LicenseError::InvalidPublicKey => Self::InvalidPublicKey,
      LicenseError::InvalidEnvelope => Self::InvalidEnvelope,
      LicenseError::InvalidSignature => Self::InvalidSignature,
      LicenseError::InvalidClaims => Self::InvalidClaims,
      LicenseError::WorkspaceMismatch => Self::WorkspaceMismatch,
      LicenseError::NotBefore => Self::NotBefore,
      LicenseError::Expired => Self::Expired,
      _ => Self::InvalidClaims,
    }
  }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedLicenseV2 {
  pub claims: LicenseClaimsV2,
  pub issued_at: DateTime<Utc>,
  pub not_before: DateTime<Utc>,
  pub expires_at: Option<DateTime<Utc>>,
}

impl VerifiedLicenseV2 {
  fn ensure_commercial(&self) -> Result<(), LicenseV2Error> {
    if self.claims.kid == COMMUNITY_DEFAULT_KID || !self.claims.rights.commercial {
      return Err(LicenseV2Error::InvalidClaims);
    }
    Ok(())
  }

  fn ensure_workspace_commercial(&self) -> Result<(), LicenseV2Error> {
    self.ensure_commercial()?;
    if self.claims.scope.kind != "workspace" {
      return Err(LicenseV2Error::WorkspaceMismatch);
    }
    Ok(())
  }

  pub fn to_access_grant(&self) -> AccessGrant {
    let is_community = self.claims.kid == COMMUNITY_DEFAULT_KID || !self.claims.rights.commercial;
    let plan = match self.claims.tier.as_str() {
      "selfhost_default" => Plan::SelfHostedFree,
      "selfhost_team" | "selfhost_enterprise" if !is_community => Plan::SelfHostedTeam,
      _ => Plan::SelfHostedFree,
    };
    let seat_limit = if is_community {
      self.claims.limits.seat_limit.min(COMMUNITY_MAX_SEATS)
    } else {
      self.claims.limits.seat_limit
    };
    let storage_quota = if is_community {
      self.claims.limits.storage_quota_bytes.min(COMMUNITY_MAX_STORAGE_BYTES)
    } else {
      self.claims.limits.storage_quota_bytes
    };
    let blob_limit = if is_community {
      self.claims.limits.blob_limit_bytes.min(COMMUNITY_MAX_BLOB_BYTES)
    } else {
      self.claims.limits.blob_limit_bytes
    };
    let quantity = (plan == Plan::SelfHostedTeam).then_some(seat_limit);
    AccessGrant {
      plan,
      quantity,
      expires_at: self.expires_at,
      limits: Limits {
        blob_limit,
        storage_quota,
        seat_limit,
        seat_quota: if is_community {
          None
        } else {
          self.claims.limits.seat_quota_bytes
        },
        history_period: self.claims.limits.history_period_seconds,
        copilot_action_limit: if is_community || self.claims.rights.unlimited_copilot {
          None
        } else {
          self.claims.limits.copilot_action_limit
        },
      },
      rights: Rights {
        commercial: !is_community && self.claims.rights.commercial,
        copilot_byok: self.claims.rights.copilot_byok,
        unlimited_copilot: !is_community && self.claims.rights.unlimited_copilot,
      },
      diagnostics: Vec::new(),
    }
  }
}

pub(crate) fn clamp_selfhost_community_grant(
  deployment: crate::runtime::Deployment,
  mut grant: AccessGrant,
) -> AccessGrant {
  if deployment == crate::runtime::Deployment::SelfHosted && !grant.rights.commercial {
    grant.limits.seat_limit = grant.limits.seat_limit.min(COMMUNITY_MAX_SEATS);
    grant.limits.storage_quota = grant.limits.storage_quota.min(COMMUNITY_MAX_STORAGE_BYTES);
    grant.limits.blob_limit = grant.limits.blob_limit.min(COMMUNITY_MAX_BLOB_BYTES);
    grant.limits.seat_quota = None;
    grant.rights.unlimited_copilot = false;
  }
  grant
}

#[derive(Clone, Debug)]
pub enum VerifiedAnyLicense {
  LegacyOrV1(VerifiedLicenseClaims),
  V2(Box<VerifiedLicenseV2>),
}

impl VerifiedAnyLicense {
  pub fn license_id(&self) -> &str {
    match self {
      Self::LegacyOrV1(claims) => claims.license_id(),
      Self::V2(claims) => &claims.claims.license_id,
    }
  }

  pub fn workspace_id(&self) -> Option<&str> {
    match self {
      Self::LegacyOrV1(claims) => Some(claims.workspace_id()),
      Self::V2(claims) => claims.claims.scope.workspace_id.as_deref(),
    }
  }

  pub fn plan_name(&self) -> &str {
    match self {
      Self::V2(verified) if verified.claims.tier == "selfhost_default" => "selfhost_free",
      _ => "selfhost_team",
    }
  }

  pub fn ensure_workspace_commercial(&self) -> Result<(), LicenseV2Error> {
    match self {
      Self::LegacyOrV1(_) => Ok(()),
      Self::V2(verified) => verified.ensure_workspace_commercial(),
    }
  }

  pub fn seat_quantity(&self) -> i32 {
    match self {
      Self::LegacyOrV1(claims) => claims.seat_quantity(),
      Self::V2(claims) => claims.claims.limits.seat_limit,
    }
  }

  pub fn issued_at(&self) -> DateTime<Utc> {
    match self {
      Self::LegacyOrV1(claims) => claims.issued_at(),
      Self::V2(claims) => claims.issued_at,
    }
  }

  pub fn expires_at(&self) -> Option<DateTime<Utc>> {
    match self {
      Self::LegacyOrV1(claims) => Some(claims.expires_at()),
      Self::V2(claims) => claims.expires_at,
    }
  }

  pub fn recurring(&self) -> Option<&str> {
    match self {
      Self::LegacyOrV1(claims) => claims.recurring(),
      Self::V2(claims) => claims.claims.recurring.as_deref(),
    }
  }

  pub fn audience(&self) -> &str {
    match self {
      Self::LegacyOrV1(claims) => claims.audience(),
      Self::V2(claims) => &claims.claims.audience,
    }
  }
}

pub fn is_license_v2(payload: &[u8]) -> bool {
  let Ok(probe) = serde_json::from_slice::<EnvelopeProbe>(payload) else {
    return false;
  };
  probe.signature_version.is_none() && probe.claims.and_then(|claims| claims.format_version) == Some(2)
}

pub fn verify_license_v2(
  payload: &[u8],
  pro_public_key: Option<&str>,
  expected_workspace_id: Option<&str>,
  now: DateTime<Utc>,
) -> Result<VerifiedLicenseV2, LicenseV2Error> {
  verify_license_v2_with_keys(
    payload,
    community_default_public_key(),
    pro_public_key,
    expected_workspace_id,
    now,
  )
}

pub(crate) fn verify_license_v2_with_keys(
  payload: &[u8],
  community_public_key: Option<&str>,
  pro_public_key: Option<&str>,
  expected_workspace_id: Option<&str>,
  now: DateTime<Utc>,
) -> Result<VerifiedLicenseV2, LicenseV2Error> {
  let envelope: LicenseEnvelopeV2 = serde_json::from_slice(payload).map_err(|_| LicenseV2Error::InvalidEnvelope)?;
  let claims = &envelope.claims;

  if claims.format_version != 2
    || claims.alg != LICENSE_V2_ALG
    || claims.license_id.trim().is_empty()
    || claims.audience != "affine-selfhost"
  {
    return Err(LicenseV2Error::InvalidClaims);
  }

  let (expected_purpose, raw_key) = match claims.kid.as_str() {
    COMMUNITY_DEFAULT_KID => {
      if claims.scope.kind != "instance_default"
        || claims.scope.workspace_id.is_some()
        || claims.tier != "selfhost_default"
        || claims.rights.commercial
        || claims.rights.unlimited_copilot
      {
        return Err(LicenseV2Error::InvalidClaims);
      }
      (KeyPurpose::CommunityDefault, community_public_key)
    }
    PRO_V1_KID => {
      let valid_scope = match claims.scope.kind.as_str() {
        "workspace" => claims
          .scope
          .workspace_id
          .as_deref()
          .is_some_and(|id| !id.trim().is_empty()),
        "instance_default" => claims.scope.workspace_id.is_none(),
        _ => false,
      };
      if !valid_scope
        || !claims.rights.commercial
        || !matches!(claims.tier.as_str(), "selfhost_team" | "selfhost_enterprise")
      {
        return Err(LicenseV2Error::InvalidClaims);
      }
      (KeyPurpose::CommercialLicense, pro_public_key)
    }
    _ => return Err(LicenseV2Error::InvalidClaims),
  };
  let raw_key = raw_key
    .map(str::trim)
    .filter(|key| !key.is_empty())
    .ok_or(LicenseV2Error::PublicKeyMissing)?;
  let parse_keyring = || {
    let mut keyring = HybridKeyring::default();
    keyring.register(expected_purpose, raw_key)?;
    Ok(keyring)
  };
  let parsed;
  let keyring = if expected_purpose == KeyPurpose::CommercialLicense && affine_pro_public_key() == Some(raw_key) {
    DEFAULT_PRO_KEYRING
      .get_or_init(parse_keyring)
      .as_ref()
      .map_err(|error| *error)?
  } else {
    parsed = parse_keyring()?;
    &parsed
  };

  let canonical = serde_json::to_vec(claims).map_err(|_| LicenseV2Error::InvalidEnvelope)?;
  keyring.verify(
    expected_purpose,
    &claims.kid,
    &canonical,
    LICENSE_V2_DOMAIN_CTX,
    &envelope.signatures,
  )?;

  if !(1..=100_000).contains(&claims.limits.seat_limit)
    || !(1..=MAX_SAFE_INT).contains(&claims.limits.blob_limit_bytes)
    || !(1..=MAX_SAFE_INT).contains(&claims.limits.storage_quota_bytes)
    || claims
      .limits
      .seat_quota_bytes
      .is_some_and(|quota| !(0..=MAX_SAFE_INT).contains(&quota))
    || !(0..=MAX_SAFE_INT).contains(&claims.limits.history_period_seconds)
    || claims.limits.copilot_action_limit.is_some_and(|limit| limit < 0)
  {
    return Err(LicenseV2Error::InvalidClaims);
  }

  if claims
    .recurring
    .as_deref()
    .is_some_and(|value| !matches!(value, "monthly" | "yearly" | "lifetime"))
  {
    return Err(LicenseV2Error::InvalidClaims);
  }

  let issued_at = parse_rfc3339(&claims.issued_at).ok_or(LicenseV2Error::InvalidClaims)?;
  let not_before = parse_rfc3339(&claims.not_before).ok_or(LicenseV2Error::InvalidClaims)?;
  if not_before > issued_at {
    return Err(LicenseV2Error::InvalidClaims);
  }
  let expires_at = claims
    .expires_at
    .as_deref()
    .map(|value| parse_rfc3339(value).ok_or(LicenseV2Error::InvalidClaims))
    .transpose()?;
  if let Some(exp) = expires_at
    && issued_at >= exp
  {
    return Err(LicenseV2Error::InvalidClaims);
  }

  if claims.scope.kind == "workspace" {
    let Some(scope_ws) = claims.scope.workspace_id.as_deref().filter(|id| !id.trim().is_empty()) else {
      return Err(LicenseV2Error::InvalidClaims);
    };
    match expected_workspace_id {
      Some(expected) if expected == scope_ws => {}
      _ => return Err(LicenseV2Error::WorkspaceMismatch),
    }
  } else if claims.scope.kind == "instance_default" {
    if claims.scope.workspace_id.is_some() {
      return Err(LicenseV2Error::InvalidClaims);
    }
  } else {
    return Err(LicenseV2Error::InvalidClaims);
  }

  if now < not_before {
    return Err(LicenseV2Error::NotBefore);
  }
  if let Some(exp) = expires_at
    && now >= exp
  {
    return Err(LicenseV2Error::Expired);
  }

  Ok(VerifiedLicenseV2 {
    claims: envelope.claims,
    issued_at,
    not_before,
    expires_at,
  })
}

pub fn verify_any_license(
  payload: &[u8],
  pro_public_key: Option<&str>,
  expected_workspace_id: Option<&str>,
  now: DateTime<Utc>,
) -> Result<VerifiedAnyLicense, LicenseV2Error> {
  let probe: EnvelopeProbe = serde_json::from_slice(payload).map_err(|_| LicenseV2Error::InvalidEnvelope)?;
  if probe.signature_version.is_none() && probe.claims.and_then(|claims| claims.format_version) == Some(2) {
    return verify_license_v2(payload, pro_public_key, expected_workspace_id, now)
      .map(|verified| VerifiedAnyLicense::V2(Box::new(verified)));
  }
  let legacy_pem = pro_key_to_legacy_pem(pro_public_key)?.ok_or(LicenseV2Error::PublicKeyMissing)?;
  LicenseVerifier::verify(payload, &legacy_pem, expected_workspace_id, now)
    .map(VerifiedAnyLicense::LegacyOrV1)
    .map_err(LicenseV2Error::from)
}

pub(crate) fn verify_workspace_commercial_license(
  payload: &[u8],
  pro_public_key: Option<&str>,
  workspace_id: &str,
  now: DateTime<Utc>,
) -> Result<VerifiedAnyLicense, LicenseV2Error> {
  let probe: EnvelopeProbe = serde_json::from_slice(payload).map_err(|_| LicenseV2Error::InvalidEnvelope)?;
  if probe.signature_version.is_none() && probe.claims.and_then(|claims| claims.format_version) == Some(2) {
    let envelope: LicenseEnvelopeV2 = serde_json::from_slice(payload).map_err(|_| LicenseV2Error::InvalidEnvelope)?;
    if envelope.claims.kid != PRO_V1_KID || !envelope.claims.rights.commercial {
      return Err(LicenseV2Error::InvalidClaims);
    }
    let verified = verify_license_v2_with_keys(payload, None, pro_public_key, Some(workspace_id), now)?;
    verified.ensure_workspace_commercial()?;
    return Ok(VerifiedAnyLicense::V2(Box::new(verified)));
  }
  let verified = verify_any_license(payload, pro_public_key, Some(workspace_id), now)?;
  verified.ensure_workspace_commercial()?;
  Ok(verified)
}

pub fn default_selfhost_access_grant() -> AccessGrant {
  DEFAULT_SELFHOST_GRANT
    .get_or_init(|| bundled_default_grant(default_selfhost_license_bytes()))
    .clone()
}

fn bundled_default_grant(payload: &[u8]) -> AccessGrant {
  bundled_default_grant_with_key(payload, community_default_public_key())
}

pub(crate) fn bundled_default_grant_with_key(payload: &[u8], community_public_key: Option<&str>) -> AccessGrant {
  let baseline_time = Utc
    .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
    .single()
    .unwrap_or(DateTime::UNIX_EPOCH);
  match verify_license_v2_with_keys(payload, community_public_key, None, None, baseline_time) {
    Ok(verified) => verified.to_access_grant(),
    Err(error) => AccessGrant {
      plan: Plan::SelfHostedFree,
      quantity: None,
      expires_at: None,
      limits: Limits {
        blob_limit: 0,
        storage_quota: 0,
        seat_limit: 0,
        seat_quota: None,
        history_period: 0,
        copilot_action_limit: Some(0),
      },
      rights: Rights {
        commercial: false,
        copilot_byok: false,
        unlimited_copilot: false,
      },
      diagnostics: vec![AccessDiagnostic::InvalidLicense(error.to_core_license_error())],
    },
  }
}

fn plan_rank(plan: &Plan) -> u8 {
  match plan {
    Plan::SelfHostedTeam | Plan::Team => 3,
    Plan::LifetimePro | Plan::Pro => 2,
    Plan::Ai => 1,
    Plan::SelfHostedFree | Plan::Free => 0,
  }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum ScopePriority {
  InstanceDefault,
  Workspace,
}

pub fn resolve_entitlements_with_v2(context: &AccessContext<'_>, facts: &[EntitlementFact<'_>]) -> AccessGrant {
  if context.deployment != CoreDeployment::SelfHosted {
    let legacy_pem = pro_key_to_legacy_pem(context.license_public_key).ok().flatten();
    let legacy_ctx = AccessContext {
      deployment: context.deployment,
      target_type: context.target_type,
      workspace_id: context.workspace_id,
      now: context.now,
      license_public_key: legacy_pem.as_deref().or(context.license_public_key),
    };
    return resolve_entitlements(&legacy_ctx, facts);
  }

  let legacy_pem = pro_key_to_legacy_pem(context.license_public_key).ok().flatten();
  let legacy_ctx = AccessContext {
    deployment: context.deployment,
    target_type: context.target_type,
    workspace_id: context.workspace_id,
    now: context.now,
    license_public_key: legacy_pem.as_deref().or(context.license_public_key),
  };

  let mut diagnostics = Vec::new();
  let fallback = default_selfhost_access_grant();
  let mut best_priority = (
    ScopePriority::InstanceDefault,
    0,
    false,
    plan_rank(&fallback.plan),
    fallback.limits.seat_limit,
    fallback.limits.storage_quota,
  );
  let mut best_payload: &[u8] = &[];
  let mut best = fallback;
  for fact in facts {
    let status_priority = match fact.status {
      "active" => 2,
      "grace" => 1,
      _ => 0,
    };
    let (scope, rank, grant) = if fact.source == "selfhost_license"
      && let Some(payload) = fact.signed_payload
      && is_license_v2(payload)
    {
      if status_priority == 0 {
        diagnostics.push(AccessDiagnostic::InvalidStatus);
        continue;
      }
      if context.target_type != affine_core::access_control::TargetType::Workspace {
        diagnostics.push(AccessDiagnostic::IneligibleTarget);
        continue;
      }
      if fact.starts_at.is_some_and(|starts| context.now < starts)
        || if fact.status == "grace" {
          fact.grace_until.is_none_or(|grace| context.now >= grace)
        } else {
          fact.expires_at.is_some_and(|exp| context.now >= exp)
        }
      {
        diagnostics.push(AccessDiagnostic::Inactive);
        continue;
      }
      match verify_license_v2_with_keys(
        payload,
        None,
        context.license_public_key,
        context.workspace_id,
        context.now,
      ) {
        Ok(verified) => {
          if let Err(error) = verified.ensure_commercial() {
            diagnostics.push(AccessDiagnostic::InvalidLicense(error.to_core_license_error()));
            continue;
          }
          let grant = verified.to_access_grant();
          let rank = if verified.claims.tier == "selfhost_enterprise" {
            4
          } else {
            plan_rank(&grant.plan)
          };
          let scope = if verified.claims.scope.kind == "workspace" {
            ScopePriority::Workspace
          } else {
            ScopePriority::InstanceDefault
          };
          (scope, rank, grant)
        }
        Err(error) => {
          diagnostics.push(AccessDiagnostic::InvalidLicense(error.to_core_license_error()));
          continue;
        }
      }
    } else {
      let mut grant = resolve_entitlements(&legacy_ctx, std::slice::from_ref(fact));
      diagnostics.append(&mut grant.diagnostics);
      if !grant.rights.commercial {
        continue;
      }
      (ScopePriority::Workspace, plan_rank(&grant.plan), grant)
    };
    let priority = (
      scope,
      status_priority,
      grant.rights.commercial,
      rank,
      grant.limits.seat_limit,
      grant.limits.storage_quota,
    );
    let payload = fact.signed_payload.unwrap_or_default();
    if (priority, payload) > (best_priority, best_payload) {
      best_priority = priority;
      best_payload = payload;
      best = grant;
    }
  }

  best.diagnostics.extend(diagnostics);
  best
}

fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
  DateTime::parse_from_rfc3339(value)
    .ok()
    .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
pub(crate) mod tests {
  use affine_core::access_control::TargetType;
  use ml_dsa::{B32, SigningKey as MlSigningKey};
  use p256::{
    ecdsa::{SigningKey as EsSigningKey, signature::Signer},
    pkcs8::DecodePrivateKey,
  };

  use super::*;
  use crate::entitlement::tests::TEST_PRIVATE_KEY;

  pub(crate) fn test_hybrid_public_key(kid: &str) -> String {
    let es_sk = EsSigningKey::from_pkcs8_pem(TEST_PRIVATE_KEY).unwrap();
    let ml_sk = MlSigningKey::<MlDsa87>::from_seed(&B32::from([0x44; 32]));
    let spki_der = es_sk.verifying_key().to_public_key_der().unwrap();
    let ml_vk = ml_sk.as_ref().encode();
    format!(
      "afpk2:{kid}:{}:{}",
      URL_SAFE_NO_PAD.encode(spki_der.as_bytes()),
      URL_SAFE_NO_PAD.encode(ml_vk.as_slice()),
    )
  }

  pub(crate) fn sign_v2(claims: LicenseClaimsV2) -> Vec<u8> {
    let es_sk = EsSigningKey::from_pkcs8_pem(TEST_PRIVATE_KEY).unwrap();
    let ml_sk = MlSigningKey::<MlDsa87>::from_seed(&B32::from([0x44; 32]));
    let canonical = serde_json::to_vec(&claims).unwrap();
    let es_sig: EsSignature = es_sk.sign(&canonical);
    let ml_sig = ml_sk
      .expanded_key()
      .sign_deterministic(&canonical, LICENSE_V2_DOMAIN_CTX)
      .unwrap();
    serde_json::to_vec(&LicenseEnvelopeV2 {
      claims,
      signatures: LicenseSignaturesV2 {
        es256: URL_SAFE_NO_PAD.encode(es_sig.to_der().as_bytes()),
        mldsa87: URL_SAFE_NO_PAD.encode(ml_sig.encode().as_slice()),
      },
    })
    .unwrap()
  }

  pub(crate) fn sample_pro_v2_claims(workspace_id: &str) -> LicenseClaimsV2 {
    LicenseClaimsV2 {
      format_version: 2,
      alg: LICENSE_V2_ALG.to_string(),
      kid: PRO_V1_KID.to_string(),
      license_id: "lic-v2-pro-001".to_string(),
      audience: "affine-selfhost".to_string(),
      scope: LicenseScopeV2 {
        kind: "workspace".to_string(),
        workspace_id: Some(workspace_id.to_string()),
      },
      tier: "selfhost_team".to_string(),
      limits: LicenseLimitsV2 {
        blob_limit_bytes: 524_288_000,
        storage_quota_bytes: 1_099_511_627_776,
        seat_limit: 25,
        seat_quota_bytes: Some(107_374_182_400),
        history_period_seconds: 31_536_000,
        copilot_action_limit: Some(100),
      },
      rights: LicenseRightsV2 {
        commercial: true,
        copilot_byok: true,
        unlimited_copilot: true,
      },
      recurring: Some("yearly".to_string()),
      issued_at: "2026-06-01T00:00:00Z".to_string(),
      not_before: "2026-06-01T00:00:00Z".to_string(),
      expires_at: Some("2027-06-01T00:00:00Z".to_string()),
    }
  }

  #[test]
  fn dual_signature_rejects_single_side_1bit_tamper_and_cross_purpose_keys() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let community_pk = test_hybrid_public_key(COMMUNITY_DEFAULT_KID);
    let prompt_pk = test_hybrid_public_key(COPILOT_PROMPT_KID);

    let payload = sign_v2(sample_pro_v2_claims("ws-123"));
    assert!(verify_license_v2(&payload, Some(&pro_pk), Some("ws-123"), now).is_ok());

    // 1-bit flip in ES256 signature alone must fail
    let mut env_bad_es: LicenseEnvelopeV2 = serde_json::from_slice(&payload).unwrap();
    let mut es_raw = URL_SAFE_NO_PAD.decode(&env_bad_es.signatures.es256).unwrap();
    let last_es = es_raw.len() - 1;
    es_raw[last_es] ^= 0x01;
    env_bad_es.signatures.es256 = URL_SAFE_NO_PAD.encode(&es_raw);
    assert_eq!(
      verify_license_v2(
        &serde_json::to_vec(&env_bad_es).unwrap(),
        Some(&pro_pk),
        Some("ws-123"),
        now
      ),
      Err(LicenseV2Error::InvalidSignature)
    );

    // 1-bit flip in ML-DSA-87 signature alone must fail
    let mut env_bad_ml: LicenseEnvelopeV2 = serde_json::from_slice(&payload).unwrap();
    let mut ml_raw = URL_SAFE_NO_PAD.decode(&env_bad_ml.signatures.mldsa87).unwrap();
    let mid_ml = ml_raw.len() / 2;
    ml_raw[mid_ml] ^= 0x01;
    env_bad_ml.signatures.mldsa87 = URL_SAFE_NO_PAD.encode(&ml_raw);
    assert_eq!(
      verify_license_v2(
        &serde_json::to_vec(&env_bad_ml).unwrap(),
        Some(&pro_pk),
        Some("ws-123"),
        now
      ),
      Err(LicenseV2Error::InvalidSignature)
    );

    // Cross-purpose keys (community-default-v1 or copilot-prompt-v1 passed as
    // pro_public_key) must fail
    assert_eq!(
      verify_license_v2(&payload, Some(&community_pk), Some("ws-123"), now),
      Err(LicenseV2Error::InvalidPublicKey)
    );
    assert_eq!(
      verify_license_v2(&payload, Some(&prompt_pk), Some("ws-123"), now),
      Err(LicenseV2Error::InvalidPublicKey)
    );
    // Single-sig P-256 PEM passed as pro_public_key must never downgrade v2
    assert_eq!(
      verify_license_v2(
        &payload,
        Some(crate::entitlement::tests::TEST_PUBLIC_KEY),
        Some("ws-123"),
        now
      ),
      Err(LicenseV2Error::InvalidPublicKey)
    );
  }

  #[test]
  fn custom_community_default_license_is_clamped_to_10_seats_and_100_gib() {
    let community_pk = test_hybrid_public_key(COMMUNITY_DEFAULT_KID);
    let over_claimed = sign_v2(LicenseClaimsV2 {
      format_version: 2,
      alg: LICENSE_V2_ALG.to_string(),
      kid: COMMUNITY_DEFAULT_KID.to_string(),
      license_id: "custom-rebuilt-community".to_string(),
      audience: "affine-selfhost".to_string(),
      scope: LicenseScopeV2 {
        kind: "instance_default".to_string(),
        workspace_id: None,
      },
      tier: "selfhost_default".to_string(),
      limits: LicenseLimitsV2 {
        blob_limit_bytes: 5 * 1024 * 1024 * 1024,
        storage_quota_bytes: 500 * 1024 * 1024 * 1024,
        seat_limit: 50,
        seat_quota_bytes: Some(50 * 1024 * 1024 * 1024),
        history_period_seconds: 2_592_000,
        copilot_action_limit: Some(9999),
      },
      rights: LicenseRightsV2 {
        commercial: false,
        copilot_byok: true,
        unlimited_copilot: false,
      },
      recurring: None,
      issued_at: "2026-01-01T00:00:00Z".to_string(),
      not_before: "2026-01-01T00:00:00Z".to_string(),
      expires_at: None,
    });
    let grant = bundled_default_grant_with_key(&over_claimed, Some(&community_pk));
    assert_eq!(grant.limits.seat_limit, 10);
    assert_eq!(grant.limits.storage_quota, 107_374_182_400);
    assert_eq!(grant.limits.blob_limit, 104_857_600);
    assert_eq!(grant.limits.seat_quota, None);
    assert_eq!(grant.limits.copilot_action_limit, None);
    assert!(!grant.rights.commercial);
    assert!(!grant.rights.unlimited_copilot);
  }

  #[test]
  fn v2_dispatch_rejects_duplicate_json_fields() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let payload = String::from_utf8(sign_v2(sample_pro_v2_claims("ws-123"))).unwrap();
    for (field, replacement) in [
      ("\"formatVersion\":2", "\"formatVersion\":1,\"formatVersion\":2"),
      ("\"seatLimit\":25", "\"seatLimit\":1,\"seatLimit\":25"),
      ("\"commercial\":true", "\"commercial\":false,\"commercial\":true"),
    ] {
      let duplicate = payload.replacen(field, replacement, 1);
      assert!(matches!(
        verify_any_license(duplicate.as_bytes(), Some(&pro_pk), Some("ws-123"), now),
        Err(LicenseV2Error::InvalidEnvelope)
      ));
    }
  }

  fn fact(payload: &[u8]) -> EntitlementFact<'_> {
    EntitlementFact {
      source: "selfhost_license",
      status: "active",
      plan: "selfhost_team",
      quantity: None,
      starts_at: None,
      expires_at: None,
      grace_until: None,
      signed_payload: Some(payload),
    }
  }

  #[test]
  fn commercial_v2_arbitration_is_deterministic_and_supports_instance_defaults() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let context = AccessContext {
      deployment: CoreDeployment::SelfHosted,
      target_type: TargetType::Workspace,
      workspace_id: Some("ws-123"),
      now,
      license_public_key: Some(&pro_pk),
    };
    let claims = sample_pro_v2_claims("ws-123");
    let small = sign_v2(claims.clone());
    for (tier, seats, storage) in [
      ("selfhost_team", 50, 1_099_511_627_776),
      ("selfhost_team", 25, 2_199_023_255_552),
      ("selfhost_enterprise", 20, 1_099_511_627_776),
    ] {
      let mut preferred = claims.clone();
      preferred.tier = tier.into();
      preferred.limits.seat_limit = seats;
      preferred.limits.storage_quota_bytes = storage;
      let payload = sign_v2(preferred);
      let winner = resolve_entitlements_with_v2(&context, &[fact(&small), fact(&payload)]);
      assert_eq!(
        winner,
        resolve_entitlements_with_v2(&context, &[fact(&payload), fact(&small)])
      );
      assert_eq!(winner.limits.seat_limit, seats);
      assert_eq!(winner.limits.storage_quota, storage);
    }
    let mut grace = fact(&small);
    grace.status = "grace";
    grace.grace_until = Some(now + chrono::Duration::days(1));
    let mut bigger = claims.clone();
    bigger.limits.seat_limit = 50;
    let active = sign_v2(bigger);
    assert_eq!(
      resolve_entitlements_with_v2(&context, &[grace, fact(&active)])
        .limits
        .seat_limit,
      50
    );

    let resolved = resolve_entitlements_with_v2(&context, &[fact(default_selfhost_license_bytes())]);
    assert_eq!(resolved.plan, Plan::SelfHostedFree);
    assert!(!resolved.diagnostics.is_empty());
    let mut instance = claims.clone();
    instance.scope = LicenseScopeV2 {
      kind: "instance_default".into(),
      workspace_id: None,
    };
    instance.limits.seat_limit = 100;
    let payload = sign_v2(instance);
    let verified = verify_any_license(&payload, Some(&pro_pk), Some("ws-123"), now).unwrap();
    assert!(verified.ensure_workspace_commercial().is_err());
    let resolved = resolve_entitlements_with_v2(&context, &[fact(&payload)]);
    assert_eq!(resolved.plan, Plan::SelfHostedTeam);
    assert_eq!(resolved.limits.seat_limit, 100);
    let mut grace = fact(&small);
    grace.status = "grace";
    grace.grace_until = Some(now + chrono::Duration::days(1));
    assert_eq!(
      resolve_entitlements_with_v2(&context, &[fact(&payload), grace])
        .limits
        .seat_limit,
      25
    );
    let mut noncommercial = claims;
    noncommercial.rights.commercial = false;
    let payload = sign_v2(noncommercial);
    assert!(matches!(
      verify_any_license(&payload, Some(&pro_pk), Some("ws-123"), now),
      Err(LicenseV2Error::InvalidClaims)
    ));
    assert_eq!(
      resolve_entitlements_with_v2(&context, &[fact(&payload)]).plan,
      Plan::SelfHostedFree
    );
  }

  #[test]
  fn corrupt_embedded_license_fails_closed_and_negative_seat_quota_is_rejected() {
    let community_pk = test_hybrid_public_key(COMMUNITY_DEFAULT_KID);
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let grant = bundled_default_grant_with_key(b"{}", Some(&community_pk));
    assert_eq!(grant.limits.seat_limit, 0);
    assert_eq!(grant.limits.blob_limit, 0);
    assert_eq!(grant.limits.storage_quota, 0);
    assert_eq!(grant.limits.history_period, 0);
    assert_eq!(grant.limits.copilot_action_limit, Some(0));
    assert_eq!(
      grant.rights,
      Rights {
        commercial: false,
        copilot_byok: false,
        unlimited_copilot: false
      }
    );
    assert_eq!(
      grant.diagnostics,
      vec![AccessDiagnostic::InvalidLicense(LicenseError::InvalidEnvelope)]
    );
    for missing_key in [None, Some(""), Some("   ")] {
      let missing = bundled_default_grant_with_key(default_selfhost_license_bytes(), missing_key);
      assert_eq!(missing.limits.seat_limit, 0);
      assert_eq!(missing.limits.blob_limit, 0);
      assert_eq!(missing.limits.storage_quota, 0);
      assert_eq!(missing.limits.history_period, 0);
      assert_eq!(missing.limits.copilot_action_limit, Some(0));
      assert!(!missing.rights.commercial);
      assert!(!missing.rights.copilot_byok);
      assert!(!missing.rights.unlimited_copilot);
      assert_eq!(
        missing.diagnostics,
        vec![AccessDiagnostic::InvalidLicense(LicenseError::InvalidPublicKey)]
      );
    }
    let mut claims = sample_pro_v2_claims("ws-123");
    claims.limits.seat_quota_bytes = Some(-1);
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    assert_eq!(
      verify_license_v2(&sign_v2(claims), Some(&pro_pk), Some("ws-123"), now),
      Err(LicenseV2Error::InvalidClaims)
    );
    let mut claims = sample_pro_v2_claims("ws-123");
    claims.tier = "selfhost_enterprise".into();
    let verified = verify_any_license(&sign_v2(claims), Some(&pro_pk), Some("ws-123"), now).unwrap();
    assert_eq!(verified.plan_name(), "selfhost_team");
  }

  #[test]
  fn embedded_default_v2_license_grants_expected_selfhost_defaults() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let community_pk = test_hybrid_public_key(COMMUNITY_DEFAULT_KID);
    let expected = AccessGrant {
      plan: Plan::SelfHostedFree,
      quantity: None,
      expires_at: None,
      limits: Limits {
        blob_limit: 104_857_600,
        storage_quota: 107_374_182_400,
        seat_limit: 10,
        seat_quota: None,
        history_period: 2_592_000,
        copilot_action_limit: None,
      },
      rights: Rights {
        commercial: false,
        copilot_byok: true,
        unlimited_copilot: false,
      },
      diagnostics: Vec::new(),
    };

    let signed_community = sign_v2(LicenseClaimsV2 {
      format_version: 2,
      alg: LICENSE_V2_ALG.to_string(),
      kid: COMMUNITY_DEFAULT_KID.to_string(),
      license_id: "affine-community-default-10s-100g-v1".to_string(),
      audience: "affine-selfhost".to_string(),
      scope: LicenseScopeV2 {
        kind: "instance_default".to_string(),
        workspace_id: None,
      },
      tier: "selfhost_default".to_string(),
      limits: LicenseLimitsV2 {
        blob_limit_bytes: 104_857_600,
        storage_quota_bytes: 107_374_182_400,
        seat_limit: 10,
        seat_quota_bytes: None,
        history_period_seconds: 2_592_000,
        copilot_action_limit: None,
      },
      rights: LicenseRightsV2 {
        commercial: false,
        copilot_byok: true,
        unlimited_copilot: false,
      },
      recurring: None,
      issued_at: "2026-01-01T00:00:00Z".to_string(),
      not_before: "2026-01-01T00:00:00Z".to_string(),
      expires_at: None,
    });
    assert_eq!(
      bundled_default_grant_with_key(&signed_community, Some(&community_pk)),
      expected
    );

    if community_default_public_key().is_some() {
      let verified = verify_license_v2(default_selfhost_license_bytes(), None, None, now)
        .expect("embedded default selfhost license must verify when community key is present");
      assert_eq!(verified.to_access_grant(), expected);
      assert_eq!(default_selfhost_access_grant(), expected);
    } else {
      assert_eq!(
        verify_license_v2(default_selfhost_license_bytes(), None, None, now),
        Err(LicenseV2Error::PublicKeyMissing)
      );
      let fail_closed = default_selfhost_access_grant();
      assert_eq!(fail_closed.plan, Plan::SelfHostedFree);
      assert_eq!(fail_closed.limits.seat_limit, 0);
      assert_eq!(fail_closed.limits.storage_quota, 0);
      assert_eq!(fail_closed.limits.copilot_action_limit, Some(0));
      assert!(!fail_closed.rights.copilot_byok);
      assert_eq!(
        fail_closed.diagnostics,
        vec![AccessDiagnostic::InvalidLicense(LicenseError::InvalidPublicKey)]
      );
    }
  }

  #[test]
  fn community_default_kid_rejects_privilege_escalation() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let community_pk = test_hybrid_public_key(COMMUNITY_DEFAULT_KID);
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let base = LicenseClaimsV2 {
      format_version: 2,
      alg: LICENSE_V2_ALG.to_string(),
      kid: COMMUNITY_DEFAULT_KID.to_string(),
      license_id: "forged".to_string(),
      audience: "affine-selfhost".to_string(),
      scope: LicenseScopeV2 {
        kind: "instance_default".to_string(),
        workspace_id: None,
      },
      tier: "selfhost_default".to_string(),
      limits: LicenseLimitsV2 {
        blob_limit_bytes: 104_857_600,
        storage_quota_bytes: 107_374_182_400,
        seat_limit: 10,
        seat_quota_bytes: None,
        history_period_seconds: 2_592_000,
        copilot_action_limit: None,
      },
      rights: LicenseRightsV2 {
        commercial: false,
        copilot_byok: true,
        unlimited_copilot: false,
      },
      recurring: None,
      issued_at: "2026-01-01T00:00:00Z".to_string(),
      not_before: "2026-01-01T00:00:00Z".to_string(),
      expires_at: None,
    };

    let mut commercial = base.clone();
    commercial.rights.commercial = true;
    let mut unlimited = base.clone();
    unlimited.rights.unlimited_copilot = true;
    let mut workspace_scoped = base.clone();
    workspace_scoped.scope = LicenseScopeV2 {
      kind: "workspace".to_string(),
      workspace_id: Some("ws-1".to_string()),
    };
    let mut team_tier = base;
    team_tier.tier = "selfhost_team".to_string();

    for (forged, expected_ws) in [
      (commercial, None),
      (unlimited, None),
      (workspace_scoped, Some("ws-1")),
      (team_tier, None),
    ] {
      assert_eq!(
        verify_license_v2_with_keys(&sign_v2(forged), Some(&community_pk), Some(&pro_pk), expected_ws, now),
        Err(LicenseV2Error::InvalidClaims)
      );
    }
  }

  #[test]
  fn commercial_key_requires_commercial_tier_and_rights() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    for (tier, commercial) in [("selfhost_default", true), ("selfhost_team", false)] {
      let mut claims = sample_pro_v2_claims("ws-123");
      claims.scope.kind = "instance_default".into();
      claims.scope.workspace_id = None;
      claims.tier = tier.into();
      claims.rights.commercial = commercial;
      assert_eq!(
        verify_license_v2(&sign_v2(claims), Some(&pro_pk), None, now),
        Err(LicenseV2Error::InvalidClaims)
      );
    }
  }

  #[test]
  fn accepts_safe_integer_limits_and_rejects_each_overflow() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let verify = |claims| verify_license_v2(&sign_v2(claims), Some(&pro_pk), Some("ws-123"), now);
    let mut claims = sample_pro_v2_claims("ws-123");
    claims.limits.blob_limit_bytes = MAX_SAFE_INT;
    claims.limits.storage_quota_bytes = MAX_SAFE_INT;
    claims.limits.seat_quota_bytes = Some(MAX_SAFE_INT);
    claims.limits.history_period_seconds = MAX_SAFE_INT;
    assert!(verify(claims.clone()).is_ok());

    for limits in [
      LicenseLimitsV2 {
        blob_limit_bytes: MAX_SAFE_INT + 1,
        ..claims.limits
      },
      LicenseLimitsV2 {
        storage_quota_bytes: MAX_SAFE_INT + 1,
        ..claims.limits
      },
      LicenseLimitsV2 {
        seat_quota_bytes: Some(MAX_SAFE_INT + 1),
        ..claims.limits
      },
      LicenseLimitsV2 {
        history_period_seconds: MAX_SAFE_INT + 1,
        ..claims.limits
      },
    ] {
      assert_eq!(
        verify(LicenseClaimsV2 {
          limits,
          ..claims.clone()
        }),
        Err(LicenseV2Error::InvalidClaims)
      );
    }
  }

  #[test]
  fn commercial_public_key_formats_verify_compatible_license_versions() {
    let legacy_now = Utc::now();
    let v2_now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let workspace_id = "ws-formats";
    let (v1, pem) = crate::entitlement::signed_test_license(workspace_id);
    let v2 = sign_v2(sample_pro_v2_claims(workspace_id));
    let hybrid = test_hybrid_public_key(PRO_V1_KID);
    let parts = hybrid.split(':').collect::<Vec<_>>();
    let key_json = |kid, version, alg| {
      serde_json::json!({
        "v": version, "alg": alg, "kid": kid, "es256": parts[2], "mldsa87": parts[3],
      })
      .to_string()
    };
    let json = key_json(PRO_V1_KID, 2, LICENSE_V2_ALG);

    let iv = [0_u8; 12];
    let end = (legacy_now + chrono::Duration::minutes(10)).to_rfc3339();
    let payload = serde_json::json!({
      "issuedAt": (legacy_now - chrono::Duration::minutes(1)).to_rfc3339(),
      "expiresAt": end,
      "entity": "workspace", "issuer": "affine",
      "data": {
        "id": "legacy-license", "workspaceId": workspace_id, "plan": "selfhostedteam",
        "quantity": 10, "recurring": "monthly", "endAt": end,
      },
    })
    .to_string();
    let key = EsSigningKey::from_pkcs8_pem(TEST_PRIVATE_KEY).unwrap();
    let signature: EsSignature = key.sign(&[iv.as_slice(), payload.as_bytes()].concat());
    let v0 = serde_json::to_vec(&serde_json::json!({
      "signatureVersion": "legacy-v0",
      "iv": base64::engine::general_purpose::STANDARD.encode(iv),
      "payload": payload,
      "signature": hex::encode(signature.to_der().as_bytes()),
    }))
    .unwrap();

    for public_key in [&pem, &hybrid, &json] {
      assert_eq!(
        pro_key_to_legacy_pem(Some(public_key)).unwrap().unwrap().trim(),
        pem.trim()
      );
      for license in [&v0, &v1] {
        assert!(verify_workspace_commercial_license(license, Some(public_key), workspace_id, legacy_now).is_ok());
      }
    }
    for public_key in [&hybrid, &json] {
      assert!(verify_workspace_commercial_license(&v2, Some(public_key), workspace_id, v2_now).is_ok());
    }
    assert!(matches!(
      verify_workspace_commercial_license(&v2, Some(&pem), workspace_id, v2_now),
      Err(LicenseV2Error::InvalidPublicKey)
    ));

    for public_key in [
      test_hybrid_public_key(COMMUNITY_DEFAULT_KID),
      key_json(COMMUNITY_DEFAULT_KID, 2, LICENSE_V2_ALG),
      key_json(PRO_V1_KID, 1, LICENSE_V2_ALG),
      key_json(PRO_V1_KID, 2, "es256"),
    ] {
      assert_eq!(
        pro_key_to_legacy_pem(Some(&public_key)),
        Err(LicenseV2Error::InvalidPublicKey)
      );
    }
  }

  #[test]
  fn pro_v1_v2_license_verifies_and_falls_back_to_embedded_default() {
    let now = parse_rfc3339("2026-11-22T00:00:00Z").unwrap();
    let pro_pk = test_hybrid_public_key(PRO_V1_KID);
    let payload = sign_v2(sample_pro_v2_claims("ws-123"));

    assert_eq!(
      verify_license_v2(&payload, None, Some("ws-123"), now),
      Err(LicenseV2Error::PublicKeyMissing)
    );

    let verified = verify_license_v2(&payload, Some(&pro_pk), Some("ws-123"), now).unwrap();
    let grant = verified.to_access_grant();
    assert_eq!(grant.plan, Plan::SelfHostedTeam);
    assert_eq!(grant.quantity, Some(25));
    assert_eq!(grant.limits.seat_limit, 25);
    assert_eq!(grant.limits.copilot_action_limit, None);
    assert!(grant.rights.commercial);
    assert!(grant.rights.copilot_byok);
    assert!(grant.rights.unlimited_copilot);

    assert_eq!(
      verify_license_v2(&payload, Some(&pro_pk), Some("ws-other"), now),
      Err(LicenseV2Error::WorkspaceMismatch)
    );
    assert_eq!(
      verify_license_v2(&payload, Some(&pro_pk), None, now),
      Err(LicenseV2Error::WorkspaceMismatch)
    );

    let mut instance_claims = sample_pro_v2_claims("ws-123");
    instance_claims.scope = LicenseScopeV2 {
      kind: "instance_default".to_string(),
      workspace_id: None,
    };
    instance_claims.limits.seat_limit = 50;
    let instance_payload = sign_v2(instance_claims);
    let priority_resolved = resolve_entitlements_with_v2(
      &AccessContext {
        deployment: CoreDeployment::SelfHosted,
        target_type: TargetType::Workspace,
        workspace_id: Some("ws-123"),
        now,
        license_public_key: Some(&pro_pk),
      },
      &[
        EntitlementFact {
          source: "selfhost_license",
          status: "active",
          plan: "selfhost_team",
          quantity: Some(50),
          starts_at: None,
          expires_at: None,
          grace_until: None,
          signed_payload: Some(&instance_payload),
        },
        EntitlementFact {
          source: "selfhost_license",
          status: "grace",
          plan: "selfhost_team",
          quantity: Some(25),
          starts_at: None,
          expires_at: None,
          grace_until: Some(now + chrono::Duration::days(1)),
          signed_payload: Some(&payload),
        },
      ],
    );
    assert_eq!(priority_resolved.plan, Plan::SelfHostedTeam);
    assert_eq!(priority_resolved.limits.seat_limit, 25);

    let expired_now = parse_rfc3339("2027-06-01T00:00:00Z").unwrap();
    assert_eq!(
      verify_license_v2(&payload, Some(&pro_pk), Some("ws-123"), expired_now),
      Err(LicenseV2Error::Expired)
    );

    let fact = EntitlementFact {
      source: "selfhost_license",
      status: "active",
      plan: "selfhost_team",
      quantity: Some(25),
      starts_at: None,
      expires_at: None,
      grace_until: None,
      signed_payload: Some(&payload),
    };
    let resolved = resolve_entitlements_with_v2(
      &AccessContext {
        deployment: CoreDeployment::SelfHosted,
        target_type: TargetType::Workspace,
        workspace_id: Some("ws-123"),
        now,
        license_public_key: Some(&pro_pk),
      },
      &[fact],
    );
    assert_eq!(resolved.plan, Plan::SelfHostedTeam);
    assert_eq!(resolved.limits.seat_limit, 25);

    let expired_resolved = resolve_entitlements_with_v2(
      &AccessContext {
        deployment: CoreDeployment::SelfHosted,
        target_type: TargetType::Workspace,
        workspace_id: Some("ws-123"),
        now: expired_now,
        license_public_key: Some(&pro_pk),
      },
      &[EntitlementFact {
        source: "selfhost_license",
        status: "active",
        plan: "selfhost_team",
        quantity: Some(25),
        starts_at: None,
        expires_at: None,
        grace_until: None,
        signed_payload: Some(&payload),
      }],
    );
    assert_eq!(expired_resolved.plan, Plan::SelfHostedFree);
    assert_eq!(
      expired_resolved.limits.seat_limit,
      default_selfhost_access_grant().limits.seat_limit
    );
    assert!(
      expired_resolved
        .diagnostics
        .contains(&AccessDiagnostic::InvalidLicense(LicenseError::Expired))
    );
  }
}
