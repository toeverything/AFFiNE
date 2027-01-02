//! Insert a prepared blob or replace the blob of an existing attachment.

use std::sync::Arc;

use affine_client::{IngestedBlobRecord, InsertedMediaBlock, PickedMediaKind};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
use playground::PlaygroundView;

pub(super) struct PreparedMedia {
    pub(super) record: IngestedBlobRecord,
    pub(super) cache: Option<Arc<Vec<u8>>>,
    pub(super) caption: String,
    pub(super) replace: Option<String>,
}

impl PreparedMedia {
    pub(super) fn insert_block(
        &self,
        page: &mut PageDocSession,
        block_id: &str,
    ) -> Option<InsertedMediaBlock> {
        let record = &self.record;
        let snapshot = page.read_page_snapshot().ok()?;
        let root = snapshot.root.as_ref()?;
        let children = &root.children;
        let note = children.iter().find(|node| node.is_page_visible_note());
        let note_id = note
            .map(|node| node.id.clone())
            .unwrap_or_else(|| format!("note-{}", record.created_at_ms));
        let spec = match record.kind {
            PickedMediaKind::Image => {
                let (width, height) = record.dimensions?;
                BlockSpec::SizedImage {
                    source_id: record.key.clone(),
                    caption: self.caption.clone(),
                    width: f64::from(width),
                    height: f64::from(height),
                    xywh: None,
                    size: i64::try_from(record.byte_size).unwrap_or(i64::MAX),
                }
            }
            PickedMediaKind::Attachment => BlockSpec::Attachment {
                name: record.filename.clone(),
                size: record.byte_size as i64,
                mime_type: record.mime_type.clone(),
                source_id: record.key.clone(),
                caption: self.caption.clone(),
                embed: self.replace.is_some()
                    && record.mime_type == "application/pdf"
                    && self
                        .cache
                        .as_ref()
                        .is_some_and(|bytes| bytes.starts_with(b"%PDF-")),
            },
        };
        let now = record.created_at_ms.max(0) as u64;
        if let Some(target) = self.replace.as_deref() {
            let (parent, _) = playground::overlays::find_parent(root, target)?;
            page.stop_capturing().ok()?;
            let commit = page
                .structural_edit(now, |page| {
                    PlaygroundView::write_attachment_replacement(page, target, spec, now)
                })
                .ok()?;
            page.stop_capturing().ok()?;
            let update_v1 = match commit {
                Some(commit) => commit.update,
                None => page.encode_update_v1().ok()?,
            };
            return Some(InsertedMediaBlock {
                block_id: target.to_owned(),
                parent_id: parent.id.clone(),
                blob: record.clone(),
                update_v1,
            });
        }
        let root_id = root.id.as_str();
        let commit = page
            .structural_edit(now, |page| {
                if note.is_none() {
                    let note = BlockSpec::Note { xywh: None };
                    page.add_block(&note_id, note, Some(root_id), None, now)?;
                }
                page.add_block(block_id, spec, Some(&note_id), None, now)?;
                Ok(())
            })
            .ok()?;
        let update_v1 = match commit {
            Some(commit) => commit.update,
            None => page.encode_update_v1().ok()?,
        };
        Some(InsertedMediaBlock {
            block_id: block_id.to_owned(),
            parent_id: note_id,
            blob: record.clone(),
            update_v1,
        })
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{PickedMediaInput, prepare_ingested_blob};
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

    use super::PreparedMedia;

    #[test]
    fn inserted_media_blocks_store_the_byte_size_of_their_blob() {
        for (mime, dimensions) in [("image/png", Some((2, 3))), ("application/pdf", None)] {
            let input = PickedMediaInput {
                filename: "file".into(),
                mime_type: mime.into(),
                bytes: vec![7; 1234],
                dimensions,
                caption: String::new(),
            };
            let media = PreparedMedia {
                record: prepare_ingested_blob(&input, 5).unwrap(),
                cache: None,
                caption: String::new(),
                replace: None,
            };
            let mut page = PageDocSession::new("doc", 7).unwrap();
            page.add_block(
                "page",
                BlockSpec::Page {
                    title: "Media".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            let inserted = media.insert_block(&mut page, "media").unwrap();
            let snapshot = page.read_page_snapshot().unwrap();
            let block = snapshot.block(&inserted.block_id).unwrap();
            assert_eq!(
                block.props.get("prop:size"),
                Some(&serde_json::json!(1234)),
                "{mime}"
            );
        }
    }
}
