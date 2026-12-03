#![deny(clippy::all)]

mod audio_slice;
mod auth_session;
mod blocking;
pub mod content_policy;
pub mod doc;
pub mod doc_loader;
pub mod entitlement;
pub mod file_type;
pub mod hashcash;
pub mod html_sanitize;
pub mod image;
pub mod license;
mod license_import;
pub mod license_v2;
pub mod llm;
pub mod permission;
pub mod runtime;
pub mod safe_fetch;
pub(crate) mod search_index;
pub mod tiktoken;
pub mod url_policy;
mod utils;

use affine_common::napi_utils::map_napi_err;
use napi::{Result, Status, bindgen_prelude::*};

#[cfg(not(target_arch = "arm"))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[macro_use]
extern crate napi_derive;

#[napi(catch_unwind)]
pub fn merge_updates(updates: Vec<Buffer>) -> Result<Buffer> {
  let merged = map_napi_err(y_octo::merge_updates_v1(&updates), Status::GenericFailure)?;
  Ok(map_napi_err(merged.encode_v1(), Status::GenericFailure)?.into())
}

#[napi(catch_unwind)]
pub fn diff_doc_update_v1(update: Buffer, state_vector: Buffer) -> Result<Buffer> {
  Ok(map_napi_err(y_octo::diff_update_v1(&update, &state_vector), Status::GenericFailure)?.into())
}

#[napi(catch_unwind)]
pub fn encode_state_vector_from_update_v1(update: Buffer) -> Result<Buffer> {
  Ok(
    map_napi_err(
      y_octo::encode_state_vector_from_update_v1(&update),
      Status::GenericFailure,
    )?
    .into(),
  )
}

#[napi(catch_unwind)]
pub fn revert_doc_update_v1(current_snapshot: Buffer, target_snapshot: Buffer) -> Result<Buffer> {
  Ok(
    map_napi_err(
      y_octo::revert_update_v1(&current_snapshot, &target_snapshot),
      Status::GenericFailure,
    )?
    .into(),
  )
}

/// Check whether a Yjs update binary can be decoded without applying it to a
/// document state.
#[napi(catch_unwind)]
pub async fn validate_doc_update(update: Buffer) -> Result<bool> {
  let permit = doc::try_validation_slot().map_err(|_| napi::Error::from_reason("doc_validation_unavailable"))?;
  let update = update.to_vec();
  blocking::spawn(permit, move || y_octo::validate_update_v1(&update).is_ok())
    .await
    .map_err(|_| napi::Error::from_reason("doc_validation_unavailable"))
}

#[napi(catch_unwind)]
pub fn authorize_reserved_doc_subject(user_id: String, workspace_id: String, doc_id: String) -> bool {
  !matches!(
    affine_core::access_control::authorize_reserved_document(
      &user_id,
      affine_core::access_control::classify_reserved_document(&workspace_id, &doc_id),
    ),
    affine_core::access_control::ReservedDocumentAccessDecision::Denied
  )
}

#[cfg(any(test, debug_assertions))]
#[rustfmt::skip]
pub(crate) const DEBUG_AFFINE_PRO_PUBLIC_KEY: Option<&str> = Some("afpk2:pro-v1:MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEObwJiTmbui7rkWfPJ7Lozvuy2Rclotcrb0V6dlS2ijKEShm7ZttTwQn08xzesdjX_AxpoR5X9yfoHkauIBuuMQ:f0EDogCmBZgkG0gyh-q6sTPh8bw3z25BwxHNqXdnbmUes-TZWu1s10uLVz6tqdgwJyVap0Zn-_0nOB3Wzq2A6ylDEJshaFGGjibiOVTy8FhZHd_X-kmaW8LaKPnww8ixK-Pf-sjOXdd2nKux4NKESfenEAlNhhqcI9O9noVlyu1G5mU3mLs7ITJu2Dgz4-ma99ac5nLB0X0pGeWzJAMj-H5uQmn4de492ushlM5JXJKAyZjopcxwySDpw9eTkUDaX_UGqXi9OE8djYqd2NOAouKlF3qN4JAEZQlfKo5Ciqo9IDaXQ1RLG42CwI7hVkrtQpUdLG6S1-1zXxLqZLIMCYDHvGYp3uCZWRKKLoVsgkmXyF2-fPon3JIsrCFK8yLQ9aV_JcWaoUm8Xm71tJutKFrpsw-MkYXCZw-OnEZx7HcQyRYwJWV6rj1Izvlgg7BPKerxb4e2ILoi6DJ-w5d1lmCpqvxBIFGQ7LPGM9JUQhmE6rST47RQIn9Kip-6HAc6ZOPupEPp4UTD6QhQlj30sFKTZT370DLSsCV-3jvnCPYldQzy9rbG0cFlwQsqCZkvgSTq7kCZUaQpWmLeTfWAPIFJgOYnZ4PRGF1utDQ7kxR5wvgtyWklc14QQbrKu4BGUAlJ2n5MeQ9Zzeo_reJ-aFntrryMU2wlETdMWRN2NKvjrxtkTw0w_elOA_mv9kyunh6i36T4yr1uRWZQYfTbhS8olbp4UNEWZQv2pciaf0nNxD_J1YBuRSo_Nx6hcxs2Z4SqEYPlLwedxjJDimHAly_9EMnyLN9coh6tyNdT1d-589fLs9gBLdI2umQ7j4tXhbH4SdQvni6ZchHLFZ2BIl47V0Hg5PHs9ZFq-CY4w98PBMOzpSKmj3Ya1MpDeDwug60rV070YZbd9SVQvwTnrd7aluGQWMmb5gSSyhlCbTlu7OwiiTKOHtP2HXkKXtI2NlfjPE2PXq73RlMQbwoAtl8VmXsFkzzldjPdjDS-pCgZr-vXfwTQLC2Vqu4mme4MOKGUAaeZzr20gVWcdNmd05TYgTSvkYXv4U8EUCJ4udZW23SQ4mGQXUpxvByhG4rAkhRLJyK56DcbD9wnLY7QcT2dtp1T7O8TjtIwEtSnhrXltbTTvtBNl2eyfAGBBRWDeAnjFszXwencZW2rZEYLaE_vlqyfByoQ508KEGTO4BmYTv0BWlzcX2ZDJyo_m945GHzEYrUYWu5BKr1d8xeZ852nW4O5KKz8EL0I5xhXKOBIPkjPj9bSyu-ci4LaLeAmS-pQPcSDWQXGXfq6GALx29jOO6SUeeNi3XDxcZtuH3hYlcX5YqOuE-7h3tOSbRCGadzVWXu9zgE1h5kQPESSjIFyRTxdysT1Ni9YXtpUe90-V38b4n9p_92j7b_H3LhiUv95PIF3ot9xzvQFGhi6rymlnRTM5Yif70OdbwBltxfVYSgIMkEO_HIMyah67hdPpr5101G5iYIvdX_-Pb8zC_VLHuR7rmfxa7Uo29LVfE42WMc_iRlrA9oZx09SAZeVkubLwjVKlUEN1kcm2uvwMgV6gIG7uoCohfM0x-oqii8tD306U2sDdsE5o5Cpn-Oy7TE1uCRMBK8mgJIrmnWkdIAZrrz3qPhpB_pGE3AufCD_pP85h-z8YRXbqrOFx7e6q5NaoEHMbL2ef2LKKX1DMUM9C5UKkSA5sXjd30DgOBxTie-YP9KJ9UiiFZcXXzeNxS3lBlGf8FK3E1E-yvnfGaulyRw8v2QTLFj9s9tNk52r1nheNw13Ib-QyaHZtpan4ZKtsraD88lMtyKCzSOK9MmsehgtVXK02NkMWxPOFNAFvuy7bsj4DndbxXna6zdpL5PuXKmLQjehZbC7oXgCDeqgHk7uMuPMenI7txmLnFrpA-Nns0fFQlX1xGpqYhkcAZI8hzzGfEE_uvF0eJPTRG8ROeWy6n--ATS9cEMpCfgag-fzOdcRKHrJ4TDG1FRMQDgewnQjZFtXjG7eZJkuicf14lTw1YgVZ7xQQQ57HCuofEoB6IXpX9WjmZXv36af9fjAdTQs3YoZcBie2aZYEptuCdkzCM2NgkcDyuYXEGM_kZ_DEMd3AykQc9eFKr95BovaLuLj94j8M5SplC8mqEHp-lZ8tpfwVVKlohqIHfFaiEcMZ-BU8HQeGP08_BhwrCNL9i0yBYzrALUB5UTFbmjYKGK37H1sSdxAB6uLonUwSpM65wk5uWWHOOdYVxLhN0SzkHbn3CPrxPqQZCGMsKbs2q_wm_42vBPhHwBMu_wu_KQIJoTJpDFFedjrsU9cu0R4Yt2650OZ_bI4v59KfydazaWnqGQ0jqWEdf2_jd9xCdheV4cHbCBD72FSfbdD-iJ3EbQ0cXFcbI_WiUCZjZpTk3w2YU3f8yeL-2JSyrPCqc6aWkhz4rzP1SAc31mXYkRgiz2QblzRtkNhU8wzeBjSsKGvjTD-qvq3XJK1P-yO2oJc7iw-ywHG-4Ms-HKC0TiHCKY1AnJ41D8Idw0Y37Roq4WHMtu-Wy07blTIbMPOAkWBwaPHcITSCpOspcdJZXaD4qKnxnn53d8k172kAvKGunKxmsqHteG3tdtjLSQnG1k5hfmkhq0CU6PBUyAl_2p8PBNKmhsLL7vY7BrhELHq35wK63aG7c7eTlX0yz_X6dREiPLr90Nk0lfZPXG-MKo1Gy08l0LDQLlygnruZTUHt4WJQLNETquld2XVdpARWRH5FWLXrYD6xlVFzH6PyUITBMmtg-p50cvwWaO8gjuM2Qfqe6kN3rtNQBw8kkfOrPZUEHWTvJYD8Rp3zZM7yLvVTNAY2_zwj_dM9_JbrTknjBLzQLMLiWcjsS8hPKEFbgs9ek9S5C9NP7OtkBHhRRCo-IRb59-aFk0-2qobQo3u0-YWY-RFWt8nHC673urP9886Yk8PykOmadBP_HF3Mfx0kbQsjGRgUQrljUK_u4gva3FH1BkDajG0ZYaKakoTUQV3QG22Acck0fZj4eCRnXsxw-Mi60QI17hAwCqOifsAh1_jRRoaNphs7IqsJCT885faVA3NoDhqOFtvusBcJaft6zmAWZgT7EiJ_FAJfQ2rnoX0z9JT9YY3vLHdmMM3ZUKY8A11ZzHAkS7KCUV-9BVHKQ2jVWmdj4mI885C493_peU9gO_Pm2LhgrfWWCd9E1h2Fm8iqKfT684QKjf6zIQzN6N9_TGjuktMoYwZkSQdrnDTlHrl0VRo9tlnVss3gBerV9uLqPJMY0UaYf--3k92hUCC415fSmdvsLlqv3aT_KNXjlqBHMXi0h9w9tm40orkdRLnlO5lq4_NcTbAHF2yibSsOob42TwwilT4wiRaSqWwrrSwGvdPUbYnrMFyKCDEbr94qZpmvk-zT7nYA79Y5VrqoO_GS3e_MWnv3MOowGu1wJ6LIxmfeaw6o4NHo1qb3bGkP1Nfd5MpUpx7");
pub use license_v2::affine_pro_public_key;

#[napi(module_exports)]
pub fn init_native_exports(mut exports: napi::bindgen_prelude::Object<'_>) -> napi::Result<()> {
  exports.set("AFFINE_PRO_PUBLIC_KEY", affine_pro_public_key())?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn merge_updates_reports_generic_failure() {
    let err = match merge_updates(vec![Buffer::from(vec![0])]) {
      Ok(_) => panic!("expected error"),
      Err(err) => err,
    };
    assert_eq!(err.status, Status::GenericFailure);
  }

  #[test]
  fn y_octo_validate_update_v1_accepts_valid_and_rejects_invalid() {
    assert!(y_octo::validate_update_v1(&[0, 0]).is_ok());
    assert!(y_octo::validate_update_v1(&[0]).is_err());
  }

  #[test]
  fn diff_and_state_vector_v1_roundtrip() {
    let doc = y_octo::DocOptions::new().with_client_id(1).build();
    let mut text = doc.get_or_create_text("content").unwrap();
    text.insert(0, "hello").unwrap();
    let update1 = doc.encode_update_v1().unwrap();
    let sv1 = encode_state_vector_from_update_v1(Buffer::from(update1)).unwrap();

    text.insert(5, " world").unwrap();
    let update2 = doc.encode_update_v1().unwrap();
    let diff = diff_doc_update_v1(Buffer::from(update2), sv1).unwrap();
    assert!(y_octo::validate_update_v1(&diff).is_ok());
    assert_ne!(diff.as_ref(), &[0, 0]);
  }

  #[test]
  fn revert_doc_update_v1_roundtrip_and_errors() {
    let doc = y_octo::DocOptions::new().with_client_id(1).build();
    let mut text = doc.get_or_create_text("content").unwrap();
    text.insert(0, "hello").unwrap();
    let target_snapshot = doc.encode_update_v1().unwrap();

    text.insert(5, " world").unwrap();
    let current_snapshot = doc.encode_update_v1().unwrap();

    let revert = revert_doc_update_v1(
      Buffer::from(current_snapshot.clone()),
      Buffer::from(target_snapshot.clone()),
    )
    .unwrap();

    let mut applied = y_octo::DocOptions::new().with_client_id(2).build();
    applied.apply_update_from_binary_v1(&current_snapshot).unwrap();
    applied.apply_update_from_binary_v1(revert.as_ref()).unwrap();
    let applied_text = applied.get_or_create_text("content").unwrap();
    assert_eq!(applied_text.to_string(), "hello");

    let err_corrupt = match revert_doc_update_v1(Buffer::from(vec![0]), Buffer::from(target_snapshot)) {
      Ok(_) => panic!("expected error for corrupt snapshot"),
      Err(err) => err,
    };
    assert_eq!(err_corrupt.status, Status::GenericFailure);

    let unrelated = y_octo::DocOptions::new().with_client_id(9).build();
    let mut unrelated_text = unrelated.get_or_create_text("content").unwrap();
    unrelated_text.insert(0, "divergent").unwrap();
    let unrelated_snapshot = unrelated.encode_update_v1().unwrap();
    let err_non_ancestor = match revert_doc_update_v1(Buffer::from(current_snapshot), Buffer::from(unrelated_snapshot))
    {
      Ok(_) => panic!("expected error for non-ancestor snapshot"),
      Err(err) => err,
    };
    assert_eq!(err_non_ancestor.status, Status::GenericFailure);
  }

  #[test]
  fn streaming_validate_32mib_update_under_budget() {
    let doc = y_octo::DocOptions::new().with_client_id(7).build();
    let mut text = doc.get_or_create_text("payload").unwrap();
    let chunk = "a".repeat(32 * 1024 * 1024 - 128);
    text.insert(0, &chunk).unwrap();
    let valid_update = doc.encode_update_v1().unwrap();
    assert!(valid_update.len() >= 31 * 1024 * 1024);

    let start = std::time::Instant::now();
    assert!(y_octo::validate_update_v1(&valid_update).is_ok());
    let valid_elapsed = start.elapsed();

    let mut invalid_update = valid_update;
    invalid_update.truncate(invalid_update.len() - 1);
    let start_invalid = std::time::Instant::now();
    assert!(y_octo::validate_update_v1(&invalid_update).is_err());
    let invalid_elapsed = start_invalid.elapsed();

    eprintln!(
      "32 MiB validate_update_v1: valid={:.2}ms, invalid={:.2}ms",
      valid_elapsed.as_secs_f64() * 1000.0,
      invalid_elapsed.as_secs_f64() * 1000.0
    );
    #[cfg(not(debug_assertions))]
    {
      assert!(valid_elapsed < std::time::Duration::from_secs(1));
      assert!(invalid_elapsed < std::time::Duration::from_secs(1));
    }
  }

  #[test]
  fn userdata_subject_is_owner_only_and_closed() {
    let cases = [
      ("user-a", "workspace-a", "ordinary-doc", true),
      ("user-a", "workspace-a", "db$workspace-a$docProperties", true),
      ("user-a", "workspace-a", "userdata$user-a$workspace-a$favorite", true),
      ("user-b", "workspace-a", "userdata$user-a$workspace-a$favorite", false),
      ("user-a", "workspace-b", "userdata$user-a$workspace-a$favorite", false),
      (
        "user-a",
        "workspace-a",
        "userdata$__local__$workspace-a$favorite",
        false,
      ),
      ("user-a", "workspace-a", "userdata$user-a$workspace-a$unknown", false),
      ("user-a", "workspace-a", "db$workspace-a$unknown", false),
    ];
    for (user_id, workspace_id, doc_id, expected) in cases {
      assert_eq!(
        authorize_reserved_doc_subject(user_id.to_string(), workspace_id.to_string(), doc_id.to_string()),
        expected
      );
    }
  }
}
