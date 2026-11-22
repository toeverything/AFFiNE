use std::{env, fmt::Write as _, fs, path::PathBuf};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ml_dsa::{
  EncodedSignature, EncodedVerifyingKey, MlDsa87, Signature as MlSignature, VerifyingKey as MlVerifyingKey,
};
use p256::{
  ecdsa::{Signature as EsSignature, VerifyingKey as EsVerifyingKey, signature::Verifier as _},
  pkcs8::DecodePublicKey as _,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const LICENSE_DOMAIN_CTX: &[u8] = b"affine-license-v2";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseScopeV2 {
  kind: String,
  workspace_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseLimitsV2 {
  blob_limit_bytes: i64,
  storage_quota_bytes: i64,
  seat_limit: i32,
  seat_quota_bytes: Option<i64>,
  history_period_seconds: i64,
  copilot_action_limit: Option<i32>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseRightsV2 {
  commercial: bool,
  copilot_byok: bool,
  unlimited_copilot: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseClaimsV2 {
  format_version: u32,
  alg: String,
  kid: String,
  license_id: String,
  audience: String,
  scope: LicenseScopeV2,
  tier: String,
  limits: LicenseLimitsV2,
  rights: LicenseRightsV2,
  recurring: Option<String>,
  issued_at: String,
  not_before: String,
  expires_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseSignaturesV2 {
  es256: String,
  mldsa87: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LicenseEnvelopeV2 {
  claims: LicenseClaimsV2,
  signatures: LicenseSignaturesV2,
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

fn parse_hybrid_public_key(raw: &str) -> (String, EsVerifyingKey, MlVerifyingKey<MlDsa87>) {
  let trimmed = raw.trim();
  let (kid, es_b64, ml_b64) = if let Some(rest) = trimmed.strip_prefix("afpk2:") {
    let mut parts = rest.split(':');
    let kid = parts.next().expect("missing kid in afpk2").to_string();
    let es = parts.next().expect("missing es256 key in afpk2").to_string();
    let ml = parts.next().expect("missing mldsa87 key in afpk2").to_string();
    assert!(parts.next().is_none(), "unexpected trailing segments in afpk2");
    (kid, es, ml)
  } else {
    let parsed: PublicKeyJson =
      serde_json::from_str(trimmed).expect("hybrid public keys must use afpk2:... or v2 JSON format");
    assert_eq!(parsed.v, 2, "unsupported public key version");
    assert_eq!(parsed.alg, "es256+mldsa87", "unsupported public key algorithm");
    (parsed.kid, parsed.es256, parsed.mldsa87)
  };
  let es_der = URL_SAFE_NO_PAD
    .decode(&es_b64)
    .expect("invalid base64url in es256 public key");
  let es_vk = EsVerifyingKey::from_public_key_der(&es_der).expect("invalid P-256 SPKI DER in public key");
  let ml_raw = URL_SAFE_NO_PAD
    .decode(&ml_b64)
    .expect("invalid base64url in mldsa87 public key");
  let ml_enc =
    EncodedVerifyingKey::<MlDsa87>::try_from(ml_raw.as_slice()).expect("invalid MlDsa87 verifying key length");
  let ml_vk = MlVerifyingKey::<MlDsa87>::decode(&ml_enc);
  (kid, es_vk, ml_vk)
}

fn mask_bytes(seed: &[u8; 32], domain: &[u8], data: &[u8]) -> Vec<u8> {
  let mut out = Vec::with_capacity(data.len());
  for (counter, chunk) in data.chunks(32).enumerate() {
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

fn format_byte_array(bytes: &[u8]) -> String {
  let mut s = String::with_capacity(bytes.len() * 5 + 4);
  s.push('[');
  for (idx, b) in bytes.iter().enumerate() {
    if idx > 0 {
      s.push(',');
    }
    let _ = write!(&mut s, "{b}");
  }
  s.push(']');
  s
}

/// Accepts a P-256 SPKI PEM or a `pro-v1` hybrid key (`afpk2:pro-v1:...` or v2 JSON).
fn validate_pro_public_key(raw: &str) {
  if raw.starts_with("-----BEGIN PUBLIC KEY-----") {
    EsVerifyingKey::from_public_key_pem(raw).expect("AFFINE_PRO_PUBLIC_KEY is not a valid P-256 SPKI PEM");
  } else {
    let (kid, _, _) = parse_hybrid_public_key(raw);
    assert_eq!(kid, "pro-v1", "AFFINE_PRO_PUBLIC_KEY kid must be pro-v1");
  }
}

fn main() {
  println!("cargo:rerun-if-changed=assets/default-selfhost-10s-100g.license.json");
  println!("cargo:rerun-if-env-changed=AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY");
  println!("cargo:rerun-if-env-changed=AFFINE_PRO_PUBLIC_KEY");

  let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
  let license_path = manifest_dir.join("assets/default-selfhost-10s-100g.license.json");
  let license_bytes = fs::read(&license_path).expect("failed to read assets/default-selfhost-10s-100g.license.json");

  let envelope: LicenseEnvelopeV2 =
    serde_json::from_slice(&license_bytes).expect("default-selfhost-10s-100g.license.json is not a valid v2 envelope");
  assert_eq!(
    envelope.claims.format_version, 2,
    "bundled license formatVersion must be 2"
  );
  assert_eq!(
    envelope.claims.alg, "es256+mldsa87",
    "bundled license alg must be es256+mldsa87"
  );
  assert_eq!(
    envelope.claims.kid, "community-default-v1",
    "bundled license kid must be community-default-v1"
  );

  let raw_pk = env::var("AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY")
    .ok()
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty());

  let mut seed_hasher = Sha256::new();
  seed_hasher.update(b"affine-bundled-seed-v2:");
  seed_hasher.update(&license_bytes);

  let (present, masked_pk, seed) = if let Some(pk_str) = raw_pk {
    let (kid, es_vk, ml_vk) = parse_hybrid_public_key(&pk_str);
    assert_eq!(
      kid, "community-default-v1",
      "AFFINE_COMMUNITY_DEFAULT_PUBLIC_KEY kid must be community-default-v1"
    );
    let canonical = serde_json::to_vec(&envelope.claims).expect("serialize canonical claims");
    let es_sig_bytes = URL_SAFE_NO_PAD
      .decode(&envelope.signatures.es256)
      .expect("invalid es256 signature base64url in bundled license");
    let es_sig = EsSignature::from_der(&es_sig_bytes).expect("invalid es256 DER signature in bundled license");
    es_vk
      .verify(&canonical, &es_sig)
      .expect("compile-time ES256 signature verification failed for default-selfhost-10s-100g.license.json");

    let ml_sig_bytes = URL_SAFE_NO_PAD
      .decode(&envelope.signatures.mldsa87)
      .expect("invalid mldsa87 signature base64url in bundled license");
    let ml_enc =
      EncodedSignature::<MlDsa87>::try_from(ml_sig_bytes.as_slice()).expect("invalid mldsa87 signature length");
    let ml_sig = MlSignature::<MlDsa87>::decode(&ml_enc).expect("invalid mldsa87 signature encoding");
    assert!(
      ml_vk.verify_with_context(&canonical, LICENSE_DOMAIN_CTX, &ml_sig),
      "compile-time ML-DSA-87 signature verification failed for default-selfhost-10s-100g.license.json"
    );

    seed_hasher.update(pk_str.as_bytes());
    let seed: [u8; 32] = seed_hasher.finalize().into();
    let masked_pk = mask_bytes(&seed, b"pk", pk_str.as_bytes());
    (true, masked_pk, seed)
  } else {
    seed_hasher.update(b"absent");
    let seed: [u8; 32] = seed_hasher.finalize().into();
    (false, Vec::new(), seed)
  };

  let masked_lic = mask_bytes(&seed, b"lic", &license_bytes);
  let masked_pro_pk = env::var("AFFINE_PRO_PUBLIC_KEY")
    .ok()
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty())
    .map(|pro_pk| {
      validate_pro_public_key(&pro_pk);
      mask_bytes(&seed, b"pro_pk", pro_pk.as_bytes())
    });
  let pro_present = masked_pro_pk.is_some();
  let masked_pro_pk = masked_pro_pk.unwrap_or_default();
  let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
  let generated = format!(
    "pub(crate) const BUNDLED_COMMUNITY_PRESENT: bool = {present};\n\
     pub(crate) const BUNDLED_MASK_SEED: [u8; 32] = {seed_arr};\n\
     pub(crate) static MASKED_COMMUNITY_PUBLIC_KEY: [u8; {pk_len}] = {pk_arr};\n\
     pub(crate) static MASKED_DEFAULT_SELFHOST_LICENSE: [u8; {lic_len}] = {lic_arr};\n\
     pub(crate) const BUNDLED_PRO_PRESENT: bool = {pro_present};\n\
     pub(crate) static MASKED_PRO_PUBLIC_KEY: [u8; {pro_len}] = {pro_arr};\n",
    seed_arr = format_byte_array(&seed),
    pk_len = masked_pk.len(),
    pk_arr = format_byte_array(&masked_pk),
    lic_len = masked_lic.len(),
    lic_arr = format_byte_array(&masked_lic),
    pro_len = masked_pro_pk.len(),
    pro_arr = format_byte_array(&masked_pro_pk),
  );
  fs::write(out_dir.join("bundled_community.rs"), generated).expect("write bundled_community.rs");
}
