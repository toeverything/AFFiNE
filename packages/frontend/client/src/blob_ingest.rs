//! Unified host media and file ingestion pipeline.
//!
//! Computes deterministic SHA-256 base64url content-addressed blob keys, parses image dimensions
//! in memory, tracks upload queue metadata, and atomically inserts `affine:image` or
//! `affine:attachment` blocks into a [`PageDocSession`] in a single undoable transaction.

use affine_store::blob::{compute_blob_key, detect_image_dimensions};
use blocksuite_playground_doc::{DocError, schema::BlockSpec, session::PageDocSession};
use serde::{Deserialize, Serialize};

use crate::{ClientError, ClientResult};

/// Default fallback image dimensions when neither the host picker nor binary headers specify them.
const DEFAULT_IMAGE_WIDTH: u32 = 640;
const DEFAULT_IMAGE_HEIGHT: u32 = 400;

/// Kind of picked local media or file being ingested into a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PickedMediaKind {
    Image,
    Attachment,
}

/// Host picker payload handed to the client ingestion pipeline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PickedMediaInput {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub dimensions: Option<(u32, u32)>,
    pub caption: String,
}

impl PickedMediaInput {
    /// Classify whether this picked file should be inserted as `affine:image` or `affine:attachment`.
    pub fn kind(&self) -> PickedMediaKind {
        let lower = self.mime_type.trim().to_ascii_lowercase();
        if lower.starts_with("image/") && lower != "image/svg+xml" {
            PickedMediaKind::Image
        } else {
            PickedMediaKind::Attachment
        }
    }
}

/// Local-to-cloud upload queue state for a content-addressed blob.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlobUploadState {
    Queued,
    Uploading,
    Uploaded,
    Failed,
}

/// Metadata stored alongside a local `blobs` table row and upload queue entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestedBlobRecord {
    pub key: String,
    pub filename: String,
    pub mime_type: String,
    pub byte_size: usize,
    pub dimensions: Option<(u32, u32)>,
    pub kind: PickedMediaKind,
    pub upload_state: BlobUploadState,
    pub created_at_ms: i64,
}

/// Result of atomically inserting a media or attachment block into a [`PageDocSession`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsertedMediaBlock {
    pub block_id: String,
    pub parent_id: String,
    pub blob: IngestedBlobRecord,
    /// Incremental v1 CRDT update produced by the atomic insertion transaction.
    pub update_v1: Vec<u8>,
}

/// Build the content-addressed [`IngestedBlobRecord`] for a picked host file.
pub fn prepare_ingested_blob(
    input: &PickedMediaInput,
    now_ms: i64,
) -> ClientResult<IngestedBlobRecord> {
    if input.bytes.is_empty() {
        return Err(ClientError::Store("picked media payload is empty".into()));
    }
    let key = compute_blob_key(&input.bytes);
    let kind = input.kind();
    let dimensions = match kind {
        PickedMediaKind::Image => Some(
            input
                .dimensions
                .or_else(|| detect_image_dimensions(&input.bytes))
                .unwrap_or((DEFAULT_IMAGE_WIDTH, DEFAULT_IMAGE_HEIGHT)),
        ),
        PickedMediaKind::Attachment => None,
    };
    let filename = if input.filename.trim().is_empty() {
        match kind {
            PickedMediaKind::Image => format!("{}.bin", &key[..key.len().min(8)]),
            PickedMediaKind::Attachment => "attachment.bin".to_string(),
        }
    } else {
        input.filename.trim().to_string()
    };
    let mime_type = if input.mime_type.trim().is_empty() {
        "application/octet-stream".to_string()
    } else {
        input.mime_type.trim().to_string()
    };

    Ok(IngestedBlobRecord {
        key,
        filename,
        mime_type,
        byte_size: input.bytes.len(),
        dimensions,
        kind,
        upload_state: BlobUploadState::Queued,
        created_at_ms: now_ms,
    })
}

/// Maximum collision retries when a generated `"media-<replica_seed>-<seq>"` block ID hits a
/// duplicate-key error in `PageDocSession::insert_block`.
const MAX_MEDIA_BLOCK_ID_RETRIES: u64 = 4096;

fn build_media_block_spec(record: &IngestedBlobRecord, caption: &str) -> BlockSpec {
    match record.kind {
        PickedMediaKind::Image => {
            let (w, h) = record
                .dimensions
                .unwrap_or((DEFAULT_IMAGE_WIDTH, DEFAULT_IMAGE_HEIGHT));
            BlockSpec::SizedImage {
                source_id: record.key.clone(),
                caption: caption.to_string(),
                width: f64::from(w),
                height: f64::from(h),
                xywh: None,
                size: record.byte_size as i64,
            }
        }
        PickedMediaKind::Attachment => BlockSpec::Attachment {
            name: record.filename.clone(),
            size: record.byte_size as i64,
            mime_type: record.mime_type.clone(),
            source_id: record.key.clone(),
            caption: caption.to_string(),
            embed: false,
        },
    }
}

fn is_duplicate_block_id_error(err: &DocError, block_id: &str) -> bool {
    match err {
        DocError::InvalidState(msg) => {
            msg == "duplicate block id"
                || msg
                    .strip_prefix("duplicate block id: ")
                    .is_some_and(|id| id == block_id)
        }
        _ => false,
    }
}

fn try_insert_media_block(
    session: &mut PageDocSession,
    spec: BlockSpec,
    parent_id: &str,
    insert_index: Option<u64>,
    block_id: &str,
    now_ms: i64,
) -> Result<Vec<u8>, DocError> {
    let parent_owned = parent_id.to_string();
    let block_owned = block_id.to_string();
    let ts_u64 = now_ms.max(0) as u64;
    let commit = session.structural_edit(ts_u64, move |page| {
        page.add_block(
            &block_owned,
            spec.clone(),
            Some(&parent_owned),
            insert_index,
            ts_u64,
        )?;
        Ok(())
    })?;
    Ok(commit
        .map(|c| c.update)
        .unwrap_or_else(|| session.encode_update_v1().unwrap_or_default()))
}

/// Insert a media or attachment block using a generated `"media-<replica_seed>-<seq>"` ID.
///
/// Relies on the 128-bit CSPRNG `replica_seed` and `PageDocSession::insert_block`'s own O(1)
/// uniqueness check, retrying with the next sequence number only when `insert_block` reports a
/// duplicate-key error for that generated ID.
pub(crate) fn ingest_generated_media_into_doc_session(
    session: &mut PageDocSession,
    input: &PickedMediaInput,
    parent_id: &str,
    insert_index: Option<u64>,
    replica_seed: &str,
    seq: &mut u64,
    now_ms: i64,
) -> ClientResult<InsertedMediaBlock> {
    let record = prepare_ingested_blob(input, now_ms)?;
    let spec = build_media_block_spec(&record, &input.caption);

    for attempt in 0..=MAX_MEDIA_BLOCK_ID_RETRIES {
        let current_seq = *seq;
        let candidate = format!("media-{replica_seed}-{current_seq}");
        let next_seq = current_seq.saturating_add(1);
        *seq = next_seq;
        match try_insert_media_block(
            session,
            spec.clone(),
            parent_id,
            insert_index,
            &candidate,
            now_ms,
        ) {
            Ok(update_v1) => {
                return Ok(InsertedMediaBlock {
                    block_id: candidate,
                    parent_id: parent_id.to_string(),
                    blob: record,
                    update_v1,
                });
            }
            Err(err)
                if is_duplicate_block_id_error(&err, &candidate)
                    && attempt < MAX_MEDIA_BLOCK_ID_RETRIES
                    && next_seq != current_seq =>
            {
                continue;
            }
            Err(err) => {
                return Err(ClientError::Store(format!(
                    "inserting media block failed: {err}"
                )));
            }
        }
    }
    Err(ClientError::Store(
        "inserting media block failed: generated media block id retries exhausted".into(),
    ))
}

/// Atomically insert an `affine:image` or `affine:attachment` block into `session` at
/// `(parent_id, insert_index)` inside a single undoable [`PageDocSession::structural_edit`].
///
/// Calling `session.undo(now_ms)` once immediately removes the inserted block.
pub fn ingest_media_into_doc_session(
    session: &mut PageDocSession,
    input: &PickedMediaInput,
    parent_id: &str,
    insert_index: Option<u64>,
    block_id: &str,
    now_ms: i64,
) -> ClientResult<InsertedMediaBlock> {
    let record = prepare_ingested_blob(input, now_ms)?;
    let spec = build_media_block_spec(&record, &input.caption);
    let update_v1 =
        try_insert_media_block(session, spec, parent_id, insert_index, block_id, now_ms)
            .map_err(|err| ClientError::Store(format!("inserting media block failed: {err}")))?;

    Ok(InsertedMediaBlock {
        block_id: block_id.to_string(),
        parent_id: parent_id.to_string(),
        blob: record,
        update_v1,
    })
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::ParagraphType;

    use super::*;

    fn sample_attachment(name: &str) -> PickedMediaInput {
        PickedMediaInput {
            filename: name.into(),
            mime_type: "text/plain".into(),
            bytes: b"hello-media".to_vec(),
            dimensions: None,
            caption: String::new(),
        }
    }

    fn make_page_with_note() -> PageDocSession {
        let mut page = PageDocSession::new("doc-media", 1).unwrap();
        page.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Media".into(),
            },
            None,
            None,
            1_000,
        )
        .unwrap();
        page.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("page-1"),
            None,
            1_001,
        )
        .unwrap();
        page
    }

    #[test]
    fn detached_block_collision_advances_generated_media_sequence_deterministically() {
        let mut page = make_page_with_note();
        let seed = "deadbeef";
        // Occupy seq 0 and seq 1 as detached blocks (not attached to any parent).
        for occupied in ["media-deadbeef-0", "media-deadbeef-1"] {
            page.add_block(
                occupied,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "detached".into(),
                },
                None,
                None,
                1_010,
            )
            .unwrap();
        }

        let mut seq = 0u64;
        let inserted = ingest_generated_media_into_doc_session(
            &mut page,
            &sample_attachment("a.txt"),
            "note-1",
            None,
            seed,
            &mut seq,
            1_020,
        )
        .unwrap();
        assert_eq!(inserted.block_id, "media-deadbeef-2");
        assert_eq!(seq, 3);
        assert!(
            page.read_page_snapshot()
                .unwrap()
                .block("media-deadbeef-2")
                .is_some()
        );

        // Non-duplicate error (missing parent) must propagate immediately without retrying.
        let seq_before_err = seq;
        let err = ingest_generated_media_into_doc_session(
            &mut page,
            &sample_attachment("b.txt"),
            "missing-parent",
            None,
            seed,
            &mut seq,
            1_030,
        )
        .unwrap_err();
        assert!(err.to_string().contains("inserting media block failed"));
        assert_eq!(
            seq,
            seq_before_err + 1,
            "non-duplicate error must fail on first attempt without retrying"
        );

        // Saturated sequence collision must fail safely without an infinite loop.
        let max_id = format!("media-{seed}-{}", u64::MAX);
        page.add_block(
            &max_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "max-seq".into(),
            },
            None,
            None,
            1_032,
        )
        .unwrap();
        let mut sat_seq = u64::MAX;
        let sat_err = ingest_generated_media_into_doc_session(
            &mut page,
            &sample_attachment("sat.txt"),
            "note-1",
            None,
            seed,
            &mut sat_seq,
            1_033,
        )
        .unwrap_err();
        assert!(sat_err.to_string().contains("duplicate block id"));

        // Explicit duplicate block ID (even with "media-*-<num>" shape) must fail without rewriting.
        page.add_block(
            "media-custom-7",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "existing".into(),
            },
            None,
            None,
            1_035,
        )
        .unwrap();
        let dup_err = ingest_media_into_doc_session(
            &mut page,
            &sample_attachment("c.txt"),
            "note-1",
            None,
            "media-custom-7",
            1_040,
        )
        .unwrap_err();
        assert!(dup_err.to_string().contains("duplicate block id"));
        assert!(
            page.read_page_snapshot()
                .unwrap()
                .block("media-custom-8")
                .is_none(),
            "explicit duplicate media-custom-7 must not be silently rewritten to media-custom-8"
        );
    }
}
