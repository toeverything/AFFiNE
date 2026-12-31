use std::{
  collections::BTreeMap,
  io::Cursor,
  sync::{Arc, LazyLock},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use image::{
  DynamicImage, GenericImageView as _, ImageDecoder as _, ImageFormat, ImageReader, Limits, imageops::FilterType,
  metadata::Orientation,
};
use serde_json::Value;
use server_db::WorkloadTier;
use server_spi::{
  CopilotAttachmentObject, CopilotScopeMode, DownloadCopilotAttachmentSpiInput, UploadCopilotAttachmentSpiInput,
  UploadedCopilotFile,
};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::CopilotRuntime;
use server_types::DomainError;

pub(super) static IMAGE_TRANSCODE_SEM: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));

const MAX_IMAGE_EDGE: u32 = 1536;
const MAX_IMAGE_DIMENSION: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
const MAX_IMAGE_DECODE_ALLOC: u64 = 192 * 1024 * 1024;

pub(super) fn session_attachment_url(
  session_id: &str,
  workspace_id: &str,
  key: &str,
  file_name: Option<&str>,
) -> String {
  let mut serializer = url::form_urlencoded::Serializer::new(String::new());
  serializer.append_pair("workspaceId", workspace_id);
  if let Some(name) = file_name.filter(|s| !s.is_empty()) {
    serializer.append_pair("fileName", name);
  }
  format!(
    "/api/copilot/chat/{session_id}/attachments/{key}?{}",
    serializer.finish()
  )
}

pub fn attachment_storage_key(workspace_id: &str, user_id: &str, key: &str) -> String {
  format!("{user_id}/{workspace_id}/{key}")
}

pub(super) fn attachment_checksum_matches(key: &str, bytes: &[u8]) -> bool {
  let expected_key = URL_SAFE_NO_PAD.encode(Sha256::digest(bytes));
  key == expected_key || key.strip_suffix('=') == Some(expected_key.as_str())
}

pub(super) fn sniff_mime_type(bytes: &[u8], declared: Option<&str>) -> String {
  if let Some(kind) = infer::get(bytes)
    && (kind.mime_type() != "image/bmp" || has_bmp_file_header(bytes))
  {
    return kind.mime_type().to_ascii_lowercase();
  }
  if let Some(d) = declared.map(str::trim).filter(|s| !s.is_empty()) {
    return d.to_ascii_lowercase();
  }
  "application/octet-stream".to_owned()
}

fn has_bmp_file_header(bytes: &[u8]) -> bool {
  const FILE_HEADER_LEN: usize = 14;
  let Some(header) = bytes.first_chunk::<{ FILE_HEADER_LEN + 4 }>() else {
    return false;
  };
  if !header.starts_with(b"BM") || header[6..10] != [0; 4] {
    return false;
  }

  let file_size = u32::from_le_bytes(header[2..6].try_into().unwrap()) as usize;
  let pixel_offset = u32::from_le_bytes(header[10..14].try_into().unwrap()) as usize;
  let dib_size = u32::from_le_bytes(header[14..18].try_into().unwrap()) as usize;

  matches!(dib_size, 12 | 40 | 52 | 56 | 64 | 108 | 124)
    && (FILE_HEADER_LEN + dib_size..file_size).contains(&pixel_offset)
    && file_size <= bytes.len()
}

pub(super) fn normalize_image_to_webp(bytes: &[u8]) -> Result<Vec<u8>, DomainError> {
  let format =
    image::guess_format(bytes).map_err(|err| DomainError::Validation(format!("bad_request:Invalid image: {err}")))?;
  let mut limits = Limits::default();
  limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
  limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
  limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC);

  let mut dim_reader = ImageReader::with_format(Cursor::new(bytes), format);
  dim_reader.limits(limits.clone());
  let (width, height) = dim_reader
    .into_dimensions()
    .map_err(|err| DomainError::Validation(format!("bad_request:Invalid image: {err}")))?;
  if width == 0
    || height == 0
    || width > MAX_IMAGE_DIMENSION
    || height > MAX_IMAGE_DIMENSION
    || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
  {
    return Err(DomainError::Validation(
      "bad_request:Invalid image: dimensions out of bounds".to_owned(),
    ));
  }

  let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
  reader.limits(limits);
  let mut decoder = reader
    .into_decoder()
    .map_err(|err| DomainError::Validation(format!("bad_request:Invalid image: {err}")))?;
  let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
  let mut img = DynamicImage::from_decoder(decoder)
    .map_err(|err| DomainError::Validation(format!("bad_request:Invalid image: {err}")))?;
  img.apply_orientation(orientation);

  let (w, h) = img.dimensions();
  let resized = if w > MAX_IMAGE_EDGE || h > MAX_IMAGE_EDGE {
    img.resize(MAX_IMAGE_EDGE, MAX_IMAGE_EDGE, FilterType::Triangle)
  } else {
    img
  };

  let mut out = Cursor::new(Vec::new());
  resized
    .write_to(&mut out, ImageFormat::WebP)
    .map_err(|err| DomainError::Internal(format!("encode copilot webp image: {err}")))?;
  Ok(out.into_inner())
}

fn is_raster_image_mime(mime: &str) -> bool {
  matches!(
    mime,
    "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/bmp" | "image/x-icon"
  )
}

pub(super) async fn load_target_user_attachments(
  runtime: &CopilotRuntime,
  user_id: &str,
  workspace_id: &str,
  session_id: &str,
  query: &BTreeMap<String, String>,
) -> Result<Option<Value>, DomainError> {
  let db = runtime.db()?;
  let msg_param = query.get("messageId").map(|s| s.trim()).filter(|s| !s.is_empty());
  if let Some(token) = msg_param {
    let mut tx = db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin preflight target attachments: {err}")))?;
    let row: Option<Option<Value>> = sqlx::query_scalar(
      "SELECT attachments FROM ai_sessions_messages \
       WHERE session_id = $1 AND (id = $2 OR compat_submission_id = $2) LIMIT 1",
    )
    .bind(session_id)
    .bind(token)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load preflight target attachments: {err}")))?;
    let _ = tx.rollback().await;
    if let Some(found) = row {
      Ok(found)
    } else if let Some(pending) = runtime
      .submissions()
      .load_pending(runtime.redis(), user_id, token)
      .await?
      && pending.session_id == session_id
      && pending.workspace_id == workspace_id
    {
      Ok(
        (!pending.attachments.is_empty())
          .then(|| Value::Array(pending.attachments.into_iter().map(Value::String).collect())),
      )
    } else {
      Ok(None)
    }
  } else {
    let mut tx = db
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin preflight latest attachments: {err}")))?;
    let row: Option<Option<Value>> = sqlx::query_scalar(
      r#"SELECT attachments FROM ai_sessions_messages
         WHERE session_id = $1 AND role = 'user'::"AiPromptRole"
         ORDER BY created_at DESC, id DESC LIMIT 1"#,
    )
    .bind(session_id)
    .fetch_optional(&mut **tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load preflight latest attachments: {err}")))?;
    let _ = tx.rollback().await;
    Ok(row.flatten())
  }
}

impl CopilotRuntime {
  async fn assert_canonical_session(
    &self,
    user_id: &str,
    session_id: &str,
    workspace_id: &str,
  ) -> Result<(), DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin attachment session check: {err}")))?;
    let row: Option<(String, Option<String>)> = sqlx::query_as(
      "SELECT workspace_id, doc_id FROM ai_sessions_metadata WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("load attachment session: {err}")))?;
    let Some((session_ws, doc_id)) = row else {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    };
    if session_ws != workspace_id {
      return Err(DomainError::NotFound("copilot_session_not_found".to_owned()));
    }
    let action = if doc_id.is_some() {
      Some("Doc.Update")
    } else {
      Some("Workspace.Copilot")
    };
    let mode = self
      .validate_session_resource_in_tx(
        tiered.tx_mut(),
        user_id,
        workspace_id,
        doc_id.as_deref(),
        action,
        &[session_id.to_owned()],
      )
      .await?;
    let _ = tiered.rollback().await;
    if mode != CopilotScopeMode::Canonical {
      return Err(DomainError::Validation(
        "bad_request:Local workspaces don't support attachments or references.".to_owned(),
      ));
    }
    Ok(())
  }

  pub(super) async fn upload_session_attachment_v2(
    &self,
    input: UploadCopilotAttachmentSpiInput,
  ) -> Result<String, DomainError> {
    self
      .assert_canonical_session(&input.user_id, &input.session_id, &input.workspace_id)
      .await?;
    if input.bytes.is_empty() {
      return Err(DomainError::Validation(
        "bad_request:Copilot attachment body is required".to_owned(),
      ));
    }
    const MAX_COPILOT_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
    if input.bytes.len() > MAX_COPILOT_ATTACHMENT_BYTES {
      return Err(DomainError::Validation(
        "bad_request:Copilot attachment exceeds 20 MiB limit".to_owned(),
      ));
    }
    if !attachment_checksum_matches(&input.key, &input.bytes) {
      return Err(DomainError::Validation(
        "bad_request:Copilot attachment checksum mismatch".to_owned(),
      ));
    }
    let blobs = self.blobs()?;
    let stored_mime = sniff_mime_type(&input.bytes, input.declared_mime_type.as_deref());
    let object_key = attachment_storage_key(&input.workspace_id, &input.user_id, &input.key);

    // Re-verify canonical session access right before writing to blob storage so revoked sessions leave zero objects.
    self
      .assert_canonical_session(&input.user_id, &input.session_id, &input.workspace_id)
      .await?;
    blobs
      .put(&object_key, input.bytes, &stored_mime)
      .await
      .map_err(|err| DomainError::Unavailable(format!("store copilot attachment failed: {err}")))?;

    Ok(session_attachment_url(
      &input.session_id,
      &input.workspace_id,
      &input.key,
      input.file_name.as_deref(),
    ))
  }

  pub(super) async fn download_session_attachment_v2(
    &self,
    input: DownloadCopilotAttachmentSpiInput,
  ) -> Result<CopilotAttachmentObject, DomainError> {
    if input.key.is_empty()
      || input.key.len() > 256
      || input.key.contains('/')
      || input.key.contains('\\')
      || input.key.contains("..")
      || input.key.chars().any(char::is_control)
    {
      return Err(DomainError::Validation(
        "bad_request:Invalid copilot attachment key".to_owned(),
      ));
    }
    self
      .assert_canonical_session(&input.user_id, &input.session_id, &input.workspace_id)
      .await?;
    let blobs = self.blobs()?;
    let object_key = attachment_storage_key(&input.workspace_id, &input.user_id, &input.key);
    let found = blobs
      .get(&object_key)
      .await
      .map_err(|err| DomainError::Unavailable(format!("read copilot attachment failed: {err}")))?;
    let Some((bytes, meta)) = found else {
      return Err(DomainError::NotFound("Copilot attachment not found".to_owned()));
    };
    Ok(CopilotAttachmentObject {
      content_type: meta.content_type,
      bytes,
    })
  }

  pub(super) async fn store_uploaded_message_file(
    &self,
    user_id: &str,
    workspace_id: &str,
    session_id: &str,
    upload: UploadedCopilotFile,
  ) -> Result<String, DomainError> {
    let declared = upload.content_type.as_deref();
    let mime = sniff_mime_type(&upload.bytes, declared);
    let is_svg = declared.is_some_and(|m| m.eq_ignore_ascii_case("image/svg+xml"))
      || mime.eq_ignore_ascii_case("image/svg+xml")
      || upload
        .filename
        .as_deref()
        .is_some_and(|f| f.to_ascii_lowercase().ends_with(".svg"));
    let looks_like_image = !is_svg
      && (declared.is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"))
        || is_raster_image_mime(&mime)
        || upload.filename.as_deref().is_some_and(|f| {
          let lower = f.to_ascii_lowercase();
          lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif")
        }));

    let (final_bytes, final_mime) = if looks_like_image {
      let already_compact =
        matches!(mime.as_str(), "image/jpeg" | "image/webp") && upload.bytes.len() <= 4 * 1024 * 1024;
      let permit = Arc::clone(&IMAGE_TRANSCODE_SEM)
        .acquire_owned()
        .await
        .map_err(|_| DomainError::Internal("image transcode semaphore closed".to_owned()))?;
      let raw = upload.bytes;
      let raw_clone = if already_compact { Some(raw.clone()) } else { None };
      let webp = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        normalize_image_to_webp(&raw)
      })
      .await
      .map_err(|err| DomainError::Internal(format!("copilot upload image task failed: {err}")))??;
      if let Some(orig) = raw_clone
        && webp.len() >= orig.len()
      {
        (orig, mime)
      } else {
        (webp, "image/webp".to_owned())
      }
    } else {
      (upload.bytes, mime)
    };

    let key = URL_SAFE_NO_PAD.encode(Sha256::digest(&final_bytes));
    let object_key = attachment_storage_key(workspace_id, user_id, &key);
    self
      .blobs()?
      .put(&object_key, final_bytes, &final_mime)
      .await
      .map_err(|err| DomainError::Unavailable(format!("store copilot upload failed: {err}")))?;

    Ok(session_attachment_url(
      session_id,
      workspace_id,
      &key,
      upload.filename.as_deref(),
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::{normalize_image_to_webp, sniff_mime_type};

  fn one_pixel_bmp(dib_size: u32) -> Vec<u8> {
    let pixel_offset = 14 + dib_size;
    let size = pixel_offset + 4;
    let mut bytes = vec![0; size as usize];
    bytes[..2].copy_from_slice(b"BM");
    bytes[2..6].copy_from_slice(&size.to_le_bytes());
    bytes[10..14].copy_from_slice(&pixel_offset.to_le_bytes());
    bytes[14..18].copy_from_slice(&dib_size.to_le_bytes());
    if dib_size == 12 {
      bytes[18..26].copy_from_slice(&[1, 0, 1, 0, 1, 0, 24, 0]);
    } else {
      bytes[18..30].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0]);
    }
    bytes
  }

  #[test]
  fn os2_v2_bmp_reports_unsupported_image_on_decode() {
    let err = normalize_image_to_webp(&one_pixel_bmp(64)).unwrap_err();
    assert!(matches!(err, server_types::DomainError::Validation(message)
      if message.starts_with("bad_request:Invalid image:") && message.contains("size=64")));
  }

  #[test]
  fn sniff_mime_type_checks_bmp_headers_and_preserves_other_formats() {
    let text = b"BM25 ranks documents by relevance";
    let core = one_pixel_bmp(12);
    let info = one_pixel_bmp(40);
    let os2_v2 = one_pixel_bmp(64);
    let mut reserved_first = info.clone();
    reserved_first[6] = 1;
    let mut reserved_second = info.clone();
    reserved_second[8] = 1;
    let mut unsupported_dib = info.clone();
    unsupported_dib[14..18].copy_from_slice(&13u32.to_le_bytes());
    let mut truncated_dib = core.clone();
    truncated_dib[14..18].copy_from_slice(&40u32.to_le_bytes());
    let mut overlapping_pixels = core.clone();
    overlapping_pixels[10] = 25;
    let mut missing_pixels = core.clone();
    missing_pixels[10] = 30;
    let mut short_file_size = info.clone();
    short_file_size[2] = 14;

    let fallback = "application/octet-stream";
    let cases: &[(&str, &[u8], Option<&str>, &str)] = &[
      ("BM25 text with MIME", text, Some(" text/plain "), "text/plain"),
      ("BM25 text without MIME", text, None, fallback),
      ("truncated magic", b"BM", None, fallback),
      ("truncated pixels", &info[..info.len() - 1], None, fallback),
      ("reserved field 1", &reserved_first, None, fallback),
      ("reserved field 2", &reserved_second, None, fallback),
      ("unsupported DIB", &unsupported_dib, None, fallback),
      ("truncated DIB", &truncated_dib, None, fallback),
      ("overlapping pixels", &overlapping_pixels, None, fallback),
      ("missing pixels", &missing_pixels, None, fallback),
      ("short file size", &short_file_size, None, fallback),
      ("OS/2 core bitmap", &core, None, "image/bmp"),
      ("OS/2 v2 bitmap", &os2_v2, None, "image/bmp"),
      ("Windows bitmap", &info, Some("text/plain"), "image/bmp"),
      ("PNG", b"\x89PNG\r\n\x1a\n", Some("text/plain"), "image/png"),
      ("JPEG", b"\xff\xd8\xff", None, "image/jpeg"),
      ("PDF", b"%PDF-1.7", None, "application/pdf"),
    ];
    for &(name, bytes, declared, expected) in cases {
      assert_eq!(sniff_mime_type(bytes, declared), expected, "{name}");
    }
  }
}
