//! Typed mobile document record and body block projections.

use affine_client::{BlobUploadState, domain::is_empty_journal};
use affine_i18n::Key;
use affine_store::directory::DocMode;
use blocksuite_playground_doc::refs::DocRefEdge;
use ui_i18n::Locale;

/// Typed document block rendered inside the mobile Page canvas and exported to accessibility.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MobileDocBlock {
    Paragraph {
        id: String,
        text: String,
    },
    Image {
        id: String,
        blob_key: String,
        caption: String,
        width: u32,
        height: u32,
        byte_size: usize,
        mime_type: String,
        upload_state: BlobUploadState,
    },
    Attachment {
        id: String,
        blob_key: String,
        name: String,
        mime_type: String,
        byte_size: usize,
        upload_state: BlobUploadState,
    },
    SurfaceRef {
        id: String,
        reference: String,
        ref_flavour: String,
        title: String,
        caption: String,
    },
}

impl MobileDocBlock {
    pub fn id(&self) -> &str {
        match self {
            Self::Paragraph { id, .. }
            | Self::Image { id, .. }
            | Self::Attachment { id, .. }
            | Self::SurfaceRef { id, .. } => id,
        }
    }
}

/// Document record stored in the mobile shell view model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MobileDocRecord {
    pub id: String,
    pub title: String,
    pub body_preview: String,
    pub tags: Vec<String>,
    /// Time from the document metadata. `None` means the update time is absent.
    pub updated_date_ms: Option<i64>,
    /// Time for display and sorting, with the creation time as a fallback.
    pub updated_at_ms: i64,
    pub is_favorite: bool,
    pub trashed: bool,
    pub journal_date: Option<String>,
    pub primary_mode: DocMode,
    pub clock: u64,
    pub outgoing_edges: Vec<DocRefEdge>,
    pub blocks: Vec<MobileDocBlock>,
}

impl MobileDocRecord {
    pub(super) fn has_journal_date(&self) -> bool {
        self.journal_date
            .as_ref()
            .is_some_and(|date| !date.is_empty())
    }

    pub(crate) fn appears_in_doc_lists(&self) -> bool {
        !self.trashed && !is_empty_journal(self.has_journal_date(), self.updated_date_ms)
    }

    /// Localized display title, falling back to the locale's untitled placeholder when empty.
    pub fn display_title(&self, locale: Locale) -> String {
        if self.title.trim().is_empty() {
            Key::MobileShellUntitledDoc.t(locale).to_string()
        } else {
            self.title.clone()
        }
    }
}
