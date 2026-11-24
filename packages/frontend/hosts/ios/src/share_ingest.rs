//! Thin iOS adapter over [`affine_store::share_ingest`] for `ShareExtensionBridge`.
//!
//! Delegates all validation, SHA-256 content-addressed blob persistence, `0.27.5`
//! `affine:share-import-receipt-v1` & `hasValidSharePlan` idempotency, and `tagIds` /
//! `collectionId` root metadata updates to the single canonical store-domain implementation.

pub use affine_store::share_ingest::{
    IOS_APP_GROUP_ID, MAX_SHARE_ATTACHMENT_BYTES, SHARE_IMPORT_RECEIPT_PROPERTY_ID,
    ShareIngestAttachmentSpec, ShareIngestOutcome, ShareIngestRequest, SharePayloadKind,
    ingest_share_item_into_sqlite, sha256_base64url,
};

use crate::workspace_store::{IosWorkspaceHandle, WorkspaceStoreError};

impl IosWorkspaceHandle {
    /// Read a non-deleted attachment blob by key from the workspace SQLite `blobs` table.
    pub fn read_blob(&self, key: &str) -> Result<Option<Vec<u8>>, WorkspaceStoreError> {
        let record = self.runtime.block_on(self.storage.get_blob(key))?;
        Ok(record.map(|r| r.data))
    }

    /// Atomically ingest one ShareExtension item into SQLite (`blobs` + `updates` + `clocks` +
    /// `db$docProperties` + `share_ingest_receipts`) inside a single `BEGIN IMMEDIATE ... COMMIT`
    /// transaction via [`affine_store::share_ingest::ingest_share_item_into_sqlite`].
    pub fn ingest_share_item(
        &self,
        req: &ShareIngestRequest,
        blob_bytes: &[u8],
    ) -> Result<ShareIngestOutcome, WorkspaceStoreError> {
        if self.storage.is_closed() {
            return Err(WorkspaceStoreError::Database(
                "workspace storage is closed".into(),
            ));
        }
        let db_path = self.db_path.clone();
        let workspace_id = self.space_id.clone();
        self.runtime
            .block_on(ingest_share_item_into_sqlite(
                &db_path,
                &workspace_id,
                req,
                blob_bytes,
            ))
            .map_err(WorkspaceStoreError::from)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName, WorkspaceRootDoc};
    use blocksuite_playground_doc::{
        read::BlockContent, schema::BlockSpec, session::PageDocSession,
    };

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "affine-ios-share-ingest-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn share_ingest_matches_0275_sha256_empty_title_pdf_style_image_size_tags_and_collections() {
        let docs = unique_temp_dir("parity-0275");
        let allowlist = vec!["ws-share".to_string()];
        let ws =
            IosWorkspaceHandle::open(&docs, "workspace", "local", "ws-share", Some(&allowlist))
                .unwrap();

        // Seed workspace root with tag "tag-rust" and collection "col-inbox" as 0.27.5 would.
        {
            let mut root = WorkspaceRootDoc::new("ws-share", 11);
            if let Some(u) = root.initialize_meta().unwrap() {
                ws.runtime
                    .block_on(ws.storage.push_update("ws-share", u, 1_795_880_000_000))
                    .unwrap();
            }
            if let Some(u) = root
                .define_tag("tag-rust", "Rust", "blue", 1_795_880_000_000)
                .unwrap()
            {
                ws.runtime
                    .block_on(ws.storage.push_update("ws-share", u, 1_795_880_000_001))
                    .unwrap();
            }
            if let Some(u) = root.define_collection("col-inbox", "Inbox").unwrap() {
                ws.runtime
                    .block_on(ws.storage.push_update("ws-share", u, 1_795_880_000_002))
                    .unwrap();
            }
        }

        // 1) PDF with tagIds + collectionId + SHA-256 content-addressed blob + style == "pdf".
        let pdf_bytes = b"%PDF-1.4\n";
        let expected_pdf_key = sha256_base64url(pdf_bytes);
        let pdf_req = ShareIngestRequest {
            share_id: "item-pdf-1".into(),
            import_attempt_id: "attempt-pdf-1".into(),
            doc_id: "doc-pdf-1".into(),
            kind: SharePayloadKind::Pdf,
            title: "Spec PDF".into(),
            text_or_url: String::new(),
            secondary_text: String::new(),
            tag_ids: vec!["tag-rust".into()],
            collection_id: Some("col-inbox".into()),
            attachments: vec![ShareIngestAttachmentSpec {
                blob_key: String::new(),
                file_name: "x.pdf".into(),
                mime_type: "application/pdf".into(),
                byte_offset: 0,
                byte_len: pdf_bytes.len(),
            }],
            client_id: 0,
            now_ms: 1_795_880_000_010,
        };
        let pdf_out = ws.ingest_share_item(&pdf_req, pdf_bytes).unwrap();
        assert!(!pdf_out.already_committed);
        assert_eq!(pdf_out.blob_keys, vec![expected_pdf_key.clone()]);

        // 2) Untitled URL share: empty title MUST remain `""` (never `doc-untitled-2`).
        let url_req = ShareIngestRequest {
            share_id: "item-url-2".into(),
            import_attempt_id: "attempt-url-2".into(),
            doc_id: "doc-untitled-2".into(),
            kind: SharePayloadKind::Url,
            title: String::new(),
            text_or_url: "https://affine.pro".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 0,
            now_ms: 1_795_880_000_020,
        };
        ws.ingest_share_item(&url_req, &[]).unwrap();

        // 3) Image share: prop:size MUST equal exact byte count (12), not -1.
        let img_bytes = b"\x89PNG\r\n\x1a\n1234";
        let expected_img_key = sha256_base64url(img_bytes);
        let img_req = ShareIngestRequest {
            share_id: "item-img-3".into(),
            import_attempt_id: "attempt-img-3".into(),
            doc_id: "doc-img-3".into(),
            kind: SharePayloadKind::Image,
            title: "Photo".into(),
            text_or_url: String::new(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: vec![ShareIngestAttachmentSpec {
                blob_key: String::new(),
                file_name: "p.png".into(),
                mime_type: "image/png".into(),
                byte_offset: 0,
                byte_len: img_bytes.len(),
            }],
            client_id: 0,
            now_ms: 1_795_880_000_030,
        };
        ws.ingest_share_item(&img_req, img_bytes).unwrap();

        // Retry of item-pdf-1 hits share_ingest_receipts idempotently.
        assert!(
            ws.ingest_share_item(&pdf_req, pdf_bytes)
                .unwrap()
                .already_committed
        );

        ws.checkpoint().unwrap();
        ws.close();

        // Reopen from disk and verify every invariant.
        let reopened =
            IosWorkspaceHandle::open(&docs, "workspace", "local", "ws-share", Some(&allowlist))
                .unwrap();
        assert_eq!(
            reopened.read_blob(&expected_pdf_key).unwrap().as_deref(),
            Some(pdf_bytes.as_slice())
        );
        assert_eq!(
            reopened.read_blob(&expected_img_key).unwrap().as_deref(),
            Some(img_bytes.as_slice())
        );

        let pdf_bin = reopened.read_doc_binary("doc-pdf-1").unwrap().unwrap();
        let pdf_json = {
            let mut s = PageDocSession::new("doc-pdf-1", 42).unwrap();
            s.apply_remote_update_v1(&pdf_bin).unwrap();
            s.export_doc_json().unwrap()
        };
        assert_eq!(
            pdf_json["blocks"]["share-attempt-pdf-1-attachment"]["prop:style"],
            "pdf"
        );
        assert_eq!(
            pdf_json["blocks"]["share-attempt-pdf-1-attachment"]["prop:embed"],
            true
        );

        let img_bin = reopened.read_doc_binary("doc-img-3").unwrap().unwrap();
        let img_json = {
            let mut s = PageDocSession::new("doc-img-3", 42).unwrap();
            s.apply_remote_update_v1(&img_bin).unwrap();
            s.export_doc_json().unwrap()
        };
        assert_eq!(
            img_json["blocks"]["share-attempt-img-3-image"]["prop:size"],
            12
        );

        let untitled_bin = reopened.read_doc_binary("doc-untitled-2").unwrap().unwrap();
        let mut untitled_sess = PageDocSession::new("doc-untitled-2", 42).unwrap();
        untitled_sess.apply_remote_update_v1(&untitled_bin).unwrap();
        assert_eq!(untitled_sess.read_page_snapshot().unwrap().title(), "");

        let root_bin = reopened.read_doc_binary("ws-share").unwrap().unwrap();
        let root = WorkspaceRootDoc::from_update_v1("ws-share", 99, &root_bin).unwrap();
        let pdf_meta = root.get_page("doc-pdf-1").unwrap().unwrap();
        assert_eq!(pdf_meta.tags, vec!["tag-rust".to_string()]);
        assert_eq!(
            root.collection_allow_list("col-inbox").unwrap(),
            Some(vec!["doc-pdf-1".to_string()])
        );
        let untitled_meta = root.get_page("doc-untitled-2").unwrap().unwrap();
        assert_eq!(untitled_meta.title, "");

        reopened.close();
        let _ = std::fs::remove_dir_all(&docs);
    }

    #[test]
    fn interrupted_0275_partial_blocks_are_reused_without_overwriting_or_duplicating_children() {
        let docs = unique_temp_dir("interrupted-0275");
        let allowlist = vec!["ws-share".to_string()];
        let ws =
            IosWorkspaceHandle::open(&docs, "workspace", "local", "ws-share", Some(&allowlist))
                .unwrap();

        // Simulate 0.27.5 having written `preparing` receipt + partial/full share blocks,
        // plus a user/preview edit on the bookmark title, before crashing prior to `committed`.
        {
            let mut s = PageDocSession::new("doc-resume", 55).unwrap();
            s.add_block(
                "share-att-resume-page",
                BlockSpec::Page {
                    title: "Original".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            s.add_block(
                "share-att-resume-surface",
                BlockSpec::Surface,
                Some("share-att-resume-page"),
                None,
                2,
            )
            .unwrap();
            s.add_block(
                "share-att-resume-note",
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
                Some("share-att-resume-page"),
                None,
                3,
            )
            .unwrap();
            s.add_block(
                "share-att-resume-bookmark",
                BlockSpec::Bookmark {
                    url: "https://example.com/page".into(),
                    title: Some("Preview Fetched By 0.27.5".into()),
                    description: None,
                },
                Some("share-att-resume-note"),
                None,
                4,
            )
            .unwrap();
            let bin = s.encode_update_v1().unwrap();
            ws.runtime
                .block_on(ws.storage.push_update("doc-resume", bin, 1_795_880_000_000))
                .unwrap();

            let mut db = WorkspaceDb::new("ws-share", "local", 55);
            let mut row = serde_json::Map::new();
            row.insert("id".into(), "doc-resume".into());
            row.insert(
                SHARE_IMPORT_RECEIPT_PROPERTY_ID.into(),
                serde_json::json!({
                    "version": 1,
                    "attemptId": "att-resume",
                    "state": "preparing"
                })
                .to_string()
                .into(),
            );
            let dp_bin = db
                .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                .unwrap();
            ws.runtime
                .block_on(ws.storage.push_update(
                    &WorkspaceDbTableName::DocProperties.local_doc_id(),
                    dp_bin,
                    1_795_880_000_001,
                ))
                .unwrap();
        }

        let req = ShareIngestRequest {
            share_id: "share-resume-1".into(),
            import_attempt_id: "att-resume".into(),
            doc_id: "doc-resume".into(),
            kind: SharePayloadKind::Url,
            title: "Fallback Title".into(),
            text_or_url: "https://example.com/page".into(),
            secondary_text: "Missing quote leaf".into(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 77,
            now_ms: 1_795_880_000_100,
        };
        let out = ws.ingest_share_item(&req, &[]).unwrap();
        assert!(!out.already_committed);

        let doc_bin = ws.read_doc_binary("doc-resume").unwrap().unwrap();
        let mut verify = PageDocSession::new("doc-resume", 88).unwrap();
        verify.apply_remote_update_v1(&doc_bin).unwrap();
        let snap = verify.read_page_snapshot().unwrap();
        let note = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|n| n.id == "share-att-resume-note")
            .unwrap();
        let child_ids: Vec<&str> = note.children.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            child_ids,
            vec![
                "share-att-resume-bookmark",
                "share-att-resume-selected-text"
            ],
            "existing bookmark must not be duplicated in sys:children"
        );
        match &note.children[0].content {
            BlockContent::Bookmark { title, .. } => {
                assert_eq!(
                    title.as_deref(),
                    Some("Preview Fetched By 0.27.5"),
                    "existing bookmark block must not be overwritten"
                );
            }
            other => panic!("expected Bookmark, got {other:?}"),
        }

        // A different share item claiming a DIFFERENT attemptId on `doc-resume` must fail with conflict.
        let conflict_req = ShareIngestRequest {
            share_id: "share-conflict-2".into(),
            import_attempt_id: "att-other".into(),
            doc_id: "doc-resume".into(),
            ..req
        };
        assert!(ws.ingest_share_item(&conflict_req, &[]).is_err());

        ws.close();
        let _ = std::fs::remove_dir_all(&docs);
    }

    #[test]
    fn corrupted_workspace_root_and_missing_destinations_abort_atomically() {
        let docs = unique_temp_dir("corrupt-root");
        let allowlist = vec!["ws-share".to_string()];
        let ws =
            IosWorkspaceHandle::open(&docs, "workspace", "local", "ws-share", Some(&allowlist))
                .unwrap();

        // Missing destination tag must fail before creating blob or doc.
        let pdf_bytes = b"%PDF-1.4\n";
        let missing_tag_req = ShareIngestRequest {
            share_id: "item-missing-tag".into(),
            import_attempt_id: "att-missing-tag".into(),
            doc_id: "doc-missing-tag".into(),
            kind: SharePayloadKind::Pdf,
            title: "Tagged".into(),
            text_or_url: String::new(),
            secondary_text: String::new(),
            tag_ids: vec!["nonexistent-tag".into()],
            collection_id: None,
            attachments: vec![ShareIngestAttachmentSpec {
                blob_key: String::new(),
                file_name: "c.pdf".into(),
                mime_type: "application/pdf".into(),
                byte_offset: 0,
                byte_len: pdf_bytes.len(),
            }],
            client_id: 7,
            now_ms: 1_795_880_000_000,
        };
        assert!(ws.ingest_share_item(&missing_tag_req, pdf_bytes).is_err());
        assert!(
            ws.read_blob(&sha256_base64url(pdf_bytes))
                .unwrap()
                .is_none()
        );
        assert!(ws.read_doc_binary("doc-missing-tag").unwrap().is_none());

        // Corrupted workspace root must also roll back atomically.
        ws.runtime
            .block_on(
                ws.storage
                    .push_update("ws-share", [0xff_u8, 0xff, 0xff], 1_795_880_000_000),
            )
            .unwrap();
        let mut plain_req = missing_tag_req;
        plain_req.tag_ids.clear();
        assert!(ws.ingest_share_item(&plain_req, pdf_bytes).is_err());
        assert!(ws.read_doc_binary("doc-missing-tag").unwrap().is_none());

        ws.close();
        let _ = std::fs::remove_dir_all(&docs);
    }
}
