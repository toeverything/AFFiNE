//! Shared bounded `y-octo` reader built directly on [`y_octo::ReadDoc`].
//!
//! Every production reader decodes through [`load_yjs_doc`] or
//! [`load_yjs_doc_with_limits`], delegating full and incomplete v1 updates
//! directly to `y_octo::ReadDoc::from_update_v1[_with_limits]` under bounded
//! `ReadLimits` without falling back to an unbounded `Doc`.

use std::sync::{Arc, OnceLock};

use server_types::DomainError;
use tokio::sync::Semaphore;

/// Shared concurrency gate for CPU-bound Yjs document decoding on request paths.
pub fn doc_decode_semaphore() -> &'static Arc<Semaphore> {
  static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
  SEM.get_or_init(|| {
    let permits = std::thread::available_parallelism().map_or(4, usize::from).clamp(2, 8);
    Arc::new(Semaphore::new(permits))
  })
}

/// Runs a blocking Yjs decode closure on `tokio::task::spawn_blocking` while
/// holding an owned permit from `semaphore`.
pub async fn run_with_decode_semaphore<T, F>(semaphore: &Arc<Semaphore>, f: F) -> Result<T, DomainError>
where
  T: Send + 'static,
  F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
  let permit = Arc::clone(semaphore)
    .acquire_owned()
    .await
    .map_err(|_| DomainError::Unavailable("doc decode semaphore closed".to_owned()))?;
  tokio::task::spawn_blocking(move || {
    let _permit = permit;
    f()
  })
  .await
  .map_err(|err| DomainError::Internal(format!("join doc decode task: {err}")))?
}

/// Non-blocking admission variant of [`run_with_decode_semaphore`] for paths
/// inside an active transaction. Uses `try_acquire_owned` so callers
/// immediately see `Ok(None)` when all permits are busy and never queue on the
/// semaphore; once a permit is acquired immediately, the closure still runs on
/// `tokio::task::spawn_blocking` while the caller awaits its result.
pub async fn try_run_with_decode_semaphore<T, F>(semaphore: &Arc<Semaphore>, f: F) -> Result<Option<T>, DomainError>
where
  T: Send + 'static,
  F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
  let Ok(permit) = Arc::clone(semaphore).try_acquire_owned() else {
    return Ok(None);
  };
  let out = tokio::task::spawn_blocking(move || {
    let _permit = permit;
    f()
  })
  .await
  .map_err(|err| DomainError::Internal(format!("join doc decode task: {err}")))??;
  Ok(Some(out))
}

/// Runs a blocking Yjs decode closure on `tokio::task::spawn_blocking` while
/// holding an owned permit from [`doc_decode_semaphore`].
pub async fn run_with_doc_decode_permit<T, F>(f: F) -> Result<T, DomainError>
where
  T: Send + 'static,
  F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
  run_with_decode_semaphore(doc_decode_semaphore(), f).await
}

/// Non-blocking admission variant of [`run_with_doc_decode_permit`].
pub async fn try_run_with_doc_decode_permit<T, F>(f: F) -> Result<Option<T>, DomainError>
where
  T: Send + 'static,
  F: FnOnce() -> Result<T, DomainError> + Send + 'static,
{
  try_run_with_decode_semaphore(doc_decode_semaphore(), f).await
}

/// Merges Yjs v1 update parts into a single v1 update binary.
pub fn merge_update_parts(mut parts: Vec<Vec<u8>>) -> Result<Vec<u8>, y_octo::JwstCodecError> {
  match parts.len() {
    0 => Ok(Vec::new()),
    1 => Ok(parts.pop().unwrap_or_default()),
    _ => y_octo::merge_updates_v1(parts).and_then(|u| u.encode_v1()),
  }
}

/// Merges Yjs v1 update parts and returns `Ok(None)` if either the total input
/// byte size or the merged binary exceeds `max_bytes`.
pub fn merge_update_parts_bounded(
  parts: Vec<Vec<u8>>,
  max_bytes: usize,
) -> Result<Option<Vec<u8>>, y_octo::JwstCodecError> {
  let total_input = parts
    .iter()
    .try_fold(0usize, |acc, part| acc.checked_add(part.len()))
    .unwrap_or(usize::MAX);
  if total_input > max_bytes {
    return Ok(None);
  }
  let merged = merge_update_parts(parts)?;
  if merged.len() > max_bytes {
    return Ok(None);
  }
  Ok(Some(merged))
}

/// Decodes `bytes` under [`y_octo::ReadLimits::default()`].
pub fn load_yjs_doc(bytes: Arc<[u8]>) -> Result<y_octo::ReadDoc, y_octo::ReadError> {
  y_octo::ReadDoc::from_update_v1(bytes)
}

/// Decodes `bytes` under explicit `limits`, enforcing `ResourceLimit` and
/// `InvalidUpdate` strictly while handling incomplete updates inside `y-octo`.
pub fn load_yjs_doc_with_limits(
  bytes: Arc<[u8]>,
  limits: y_octo::ReadLimits,
) -> Result<y_octo::ReadDoc, y_octo::ReadError> {
  y_octo::ReadDoc::from_update_v1_with_limits(bytes, limits)
}

#[cfg(test)]
mod tests {
  use y_octo::{AHashMap, Any, DocOptions, ReadDoc, ReadError, ReadLimits, ReadTextRun, TextAttributes};

  use super::*;

  fn make_client_gap_update(client_id: u64) -> Vec<u8> {
    let doc = DocOptions::new().with_client_id(client_id).build();
    let mut map = doc.get_or_create_map("gap").unwrap();
    map.insert("a".to_owned(), Any::String("1".into())).unwrap();
    let sv = doc.get_state_vector();
    map.insert("b".to_owned(), Any::String("2".into())).unwrap();
    doc.encode_state_as_update_v1(&sv).unwrap()
  }

  #[test]
  fn load_yjs_doc_reads_incomplete_snapshot_without_cloning_large_text_attributes() {
    // Reproduces the large-format-attribute + incomplete-snapshot adversarial shape:
    // client 1 inserts 1,000 chars, applies a 100 KB `reference` attribute across [0, 1000),
    // and toggles `b: true` on every even position (500 intervals -> 1,000 format items).
    let doc1 = DocOptions::new().with_client_id(1).build();
    let mut text = doc1.get_or_create_text("body").unwrap();
    let body = "x".repeat(1_000);
    text.insert(0, &body).unwrap();

    let large_ref_obj: AHashMap<String, Any> = [
      ("pageId".to_owned(), Any::String("target-page-1".into())),
      ("pad".to_owned(), Any::String("p".repeat(100 * 1024))),
    ]
    .into_iter()
    .collect();
    let mut ref_attrs = TextAttributes::new();
    ref_attrs.insert("reference".to_owned(), Any::Object(Box::new(large_ref_obj)));
    text.format(0, 1_000, ref_attrs).unwrap();

    for i in (0..1_000u64).step_by(2) {
      let mut bold = TextAttributes::new();
      bold.insert("b".to_owned(), Any::True);
      text.format(i, 1, bold).unwrap();
    }

    let c1_update = doc1.encode_update_v1().unwrap();
    let c2_gap = make_client_gap_update(2);
    let combined = y_octo::merge_updates_v1([c1_update, c2_gap])
      .and_then(|u| u.encode_v1())
      .unwrap();

    assert!(matches!(
      ReadDoc::from_full_update_v1(combined.clone()),
      Err(ReadError::IncompleteSnapshot(_))
    ));

    let read_doc = load_yjs_doc(Arc::<[u8]>::from(combined)).expect("decode incomplete snapshot as ReadDoc");
    assert!(read_doc.is_incomplete());
    let read_text = read_doc.text("body").expect("body text");
    assert_eq!(read_text.len(), 1_000);

    let mut text_len = 0usize;
    let mut format_events = 0usize;
    let mut saw_ref_page_id = false;
    for run in read_text.runs() {
      match run {
        ReadTextRun::Text(s) => text_len += s.len(),
        ReadTextRun::Format { key, value } => {
          format_events += 1;
          if key == "reference" && value.get("pageId").and_then(|v| v.as_str()) == Some("target-page-1") {
            saw_ref_page_id = true;
          }
        }
        ReadTextRun::Embed(_) => {}
      }
    }
    assert_eq!(text_len, 1_000);
    // 2 events for `reference` (open + close) + 1,000 events for 500 `b` intervals (open + close).
    assert_eq!(format_events, 1_002);
    assert!(saw_ref_page_id);
  }

  #[test]
  fn load_yjs_doc_reads_ready_prefix_with_missing_dependency_and_clips_delete_set() {
    // Client 1 creates a root map with an integrated key; client 2 creates a nested map
    // (missing from the final update); client 3 writes into client 2's nested map so client 3
    // has a missing cross-client parent dependency.
    let doc1 = DocOptions::new().with_client_id(1).build();
    let mut keep = doc1.get_or_create_map("keep").unwrap();
    keep.insert("a".to_owned(), Any::String("alive".into())).unwrap();
    keep.insert("b".to_owned(), Any::String("gone".into())).unwrap();
    let c1_full = doc1.encode_update_v1().unwrap();

    // Delete key "b" on client 1, then also create an unintegrated client 2 + dependent client 3.
    let mut doc1_del = DocOptions::new().with_client_id(1).build();
    doc1_del.apply_update_from_binary_v1(&c1_full).unwrap();
    let mut keep_del = doc1_del.get_or_create_map("keep").unwrap();
    keep_del.remove("b");
    let c1_with_del = doc1_del.encode_update_v1().unwrap();

    let doc2 = DocOptions::new().with_client_id(2).build();
    let mut root2 = doc2.get_or_create_map("dep_root").unwrap();
    let nested = doc2.create_map().unwrap();
    root2.insert("child".to_owned(), nested).unwrap();
    let sv2 = doc2.get_state_vector();

    let mut doc3 = DocOptions::new().with_client_id(3).build();
    doc3
      .apply_update_from_binary_v1(doc2.encode_update_v1().unwrap())
      .unwrap();
    let Some(y_octo::Value::Map(mut child_on_3)) = doc3.get_map("dep_root").unwrap().get("child") else {
      panic!("expected child map on client 3");
    };
    child_on_3.insert("k".to_owned(), Any::String("orphan".into())).unwrap();
    // Encode only client 3's update (omits client 2's parent item), plus a delete on client 2.
    let c3_missing_parent = doc3.encode_state_as_update_v1(&sv2).unwrap();

    // Also include a client 4 with a gap and a DeleteSet targeting client 4's unintegrated range.
    let doc4 = DocOptions::new().with_client_id(4).build();
    let mut m4 = doc4.get_or_create_map("m4").unwrap();
    m4.insert("k1".to_owned(), Any::String("v1".into())).unwrap();
    let sv4 = doc4.get_state_vector();
    m4.insert("k2".to_owned(), Any::String("v2".into())).unwrap();
    m4.remove("k2");
    let c4_gap_with_ds = doc4.encode_state_as_update_v1(&sv4).unwrap();

    let combined = y_octo::merge_updates_v1([c1_with_del, c3_missing_parent, c4_gap_with_ds])
      .and_then(|u| u.encode_v1())
      .unwrap();

    assert!(matches!(
      ReadDoc::from_full_update_v1(combined.clone()),
      Err(ReadError::IncompleteSnapshot(_))
    ));

    let read_doc = load_yjs_doc(Arc::<[u8]>::from(combined)).expect("missing deps and delete set must decode cleanly");
    assert!(read_doc.is_incomplete());
    let read_keep = read_doc.map("keep").expect("keep map");
    assert_eq!(
      read_keep.get("a").and_then(|v| v.as_any()).and_then(|a| a.as_str()),
      Some("alive")
    );
    assert!(read_keep.get("b").is_none(), "deleted key b must stay deleted");
    assert!(read_doc.map("dep_root").is_none());
    assert!(read_doc.map("m4").is_none());
  }

  #[test]
  fn load_yjs_doc_enforces_phase2_virtual_struct_splits_limit_on_incomplete_update() {
    // Keep the 40-char string as a single wire struct (`c1_insert`) and attach 20 disjoint
    // single-char delete ranges in the DeleteSet (`c1_deletes`) so Phase-1 scan sees <= 2 wire
    // structs (passing `max_structs: 16`) while Phase-2 resolve hits the virtual struct split cap.
    let doc1 = DocOptions::new().with_client_id(1).build();
    let mut text = doc1.get_or_create_text("t").unwrap();
    text.insert(0, "a".repeat(40)).unwrap();
    let c1_insert = doc1.encode_update_v1().unwrap();
    let sv_after_insert = doc1.get_state_vector();
    for i in (0..40usize).step_by(2).rev() {
      text.remove(i as u64, 1).unwrap();
    }
    let c1_deletes = doc1.encode_state_as_update_v1(&sv_after_insert).unwrap();
    let c2_gap = make_client_gap_update(2);
    let combined = y_octo::merge_updates_v1([c1_insert, c1_deletes, c2_gap])
      .and_then(|u| u.encode_v1())
      .unwrap();

    let small_limits = ReadLimits {
      max_structs: 16,
      ..ReadLimits::default()
    };
    let err = load_yjs_doc_with_limits(Arc::<[u8]>::from(combined), small_limits)
      .expect_err("Phase-2 virtual struct splits must still be enforced on incomplete update");
    assert!(
      matches!(err, ReadError::ResourceLimit("virtual struct splits")),
      "expected ResourceLimit(\"virtual struct splits\"), got: {err:?}"
    );
  }
}
