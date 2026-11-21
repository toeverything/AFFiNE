//! One-way legacy draft import sources (`WebDesktopLegacyDraftImporter` and
//! `ElectronDualSourceDraftImporter`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{DraftStoreError, DraftStoreResult};

/// Raw legacy draft record produced by a one-way [`DraftImportSource`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyDraftRecord {
    pub source_key: String,
    pub workspace_id: String,
    pub target_doc_id: Option<String>,
    pub title: String,
    pub body_markdown: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub attachments: Vec<LegacyDraftAttachment>,
}

/// Raw attachment bytes exported by a legacy draft source.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyDraftAttachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Summary of a one-way idempotent import run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DraftImportReport {
    pub imported_drafts: usize,
    pub skipped_already_imported: usize,
    pub deduplicated_attachments: usize,
    pub stored_attachments: usize,
}

/// One-way importer contract for migrating legacy Web Desktop or Electron drafts.
pub trait DraftImportSource {
    /// Stable identifier of the import origin (e.g. `"web-origin:https://app.affine.pro"`).
    fn origin_id(&self) -> &str;

    /// Read all legacy drafts available in the source without mutating the source.
    fn collect_drafts(&self) -> DraftStoreResult<Vec<LegacyDraftRecord>>;
}

/// Same-origin Web Desktop legacy draft importer (reads exported localStorage / IndexedDB JSON).
#[derive(Clone, Debug)]
pub struct WebDesktopLegacyDraftImporter {
    origin_id: String,
    records: Vec<LegacyDraftRecord>,
}

impl WebDesktopLegacyDraftImporter {
    pub fn new(origin: impl Into<String>, records: Vec<LegacyDraftRecord>) -> Self {
        Self {
            origin_id: format!("web-desktop:{}", origin.into()),
            records,
        }
    }

    /// Parse legacy JSON array exported from same-origin Web Desktop storage.
    pub fn from_json(origin: impl Into<String>, raw_json: &str) -> DraftStoreResult<Self> {
        let records: Vec<LegacyDraftRecord> = serde_json::from_str(raw_json)
            .map_err(|e| DraftStoreError::Backend(format!("invalid web legacy draft JSON: {e}")))?;
        Ok(Self::new(origin, records))
    }
}

impl DraftImportSource for WebDesktopLegacyDraftImporter {
    fn origin_id(&self) -> &str {
        &self.origin_id
    }

    fn collect_drafts(&self) -> DraftStoreResult<Vec<LegacyDraftRecord>> {
        Ok(self.records.clone())
    }
}

/// Electron dual-source importer combining legacy `userData/drafts` and `userData/blobs` directories.
#[derive(Clone, Debug)]
pub struct ElectronDualSourceDraftImporter {
    origin_id: String,
    primary_records: Vec<LegacyDraftRecord>,
    secondary_records: Vec<LegacyDraftRecord>,
}

impl ElectronDualSourceDraftImporter {
    pub fn new(
        profile_name: impl Into<String>,
        primary_records: Vec<LegacyDraftRecord>,
        secondary_records: Vec<LegacyDraftRecord>,
    ) -> Self {
        Self {
            origin_id: format!("electron-dual:{}", profile_name.into()),
            primary_records,
            secondary_records,
        }
    }
}

impl DraftImportSource for ElectronDualSourceDraftImporter {
    fn origin_id(&self) -> &str {
        &self.origin_id
    }

    fn collect_drafts(&self) -> DraftStoreResult<Vec<LegacyDraftRecord>> {
        let mut merged = BTreeMap::<String, LegacyDraftRecord>::new();
        for rec in self
            .primary_records
            .iter()
            .chain(self.secondary_records.iter())
        {
            merged
                .entry(rec.source_key.clone())
                .and_modify(|existing| {
                    if rec.updated_at_ms > existing.updated_at_ms {
                        *existing = rec.clone();
                    }
                })
                .or_insert_with(|| rec.clone());
        }
        Ok(merged.into_values().collect())
    }
}
