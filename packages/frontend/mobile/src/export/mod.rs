#[cfg(not(target_family = "wasm"))]
mod markdown;
#[cfg(not(target_family = "wasm"))]
mod print;

use affine_client::Scope;
use affine_i18n::Key;
use ui_i18n::Locale;

use crate::{
    MobileAppState, MobileSheet,
    state::{DocMode, workspace_account_scope},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportFormat {
    Markdown,
    Png,
    Pdf,
}

impl ExportFormat {
    pub(crate) const ALL: [Self; 3] = [Self::Markdown, Self::Png, Self::Pdf];

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Png => "png",
            Self::Pdf => "pdf",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Png => "PNG",
            Self::Pdf => "PDF",
        }
    }

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Markdown => "mobile.sheet.export.markdown",
            Self::Png => "mobile.sheet.export.png",
            Self::Pdf => "mobile.sheet.export.pdf",
        }
    }
}

/// Completion codes shared with the Android and iOS hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum ExportOutcome {
    Failed = 0,
    Completed = 1,
    Dismissed = 2,
}

impl ExportOutcome {
    pub fn from_host(code: i32) -> Self {
        match code {
            1 => Self::Completed,
            2 => Self::Dismissed,
            _ => Self::Failed,
        }
    }
}

pub enum ExportContent {
    Document(ExportFormat),
    #[cfg(not(target_family = "wasm"))]
    Original {
        mime_type: String,
    },
}

pub struct ExportPayload {
    pub generation: u64,
    pub filename: String,
    pub content: ExportContent,
    pub bytes: Vec<u8>,
}

impl ExportPayload {
    pub fn document_format(&self) -> Option<ExportFormat> {
        match self.content {
            ExportContent::Document(format) => Some(format),
            #[cfg(not(target_family = "wasm"))]
            ExportContent::Original { .. } => None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn original(generation: u64, blob: playground::DownloadedBlob) -> Self {
        let mime = blob.mime_type.trim();
        let mime_type =
            if mime.len() <= 255 && mime.contains('/') && !mime.chars().any(char::is_control) {
                mime.to_owned()
            } else {
                "application/octet-stream".into()
            };
        Self {
            generation,
            filename: original_filename(&blob.filename),
            content: ExportContent::Original { mime_type },
            bytes: blob.bytes,
        }
    }

    /// A zero before the name marks an original file. Its MIME type precedes the name.
    /// Both strings have a one-byte length in UTF-8.
    pub fn into_host_bytes(self) -> Vec<u8> {
        let mime = match &self.content {
            ExportContent::Document(_) => "",
            #[cfg(not(target_family = "wasm"))]
            ExportContent::Original { mime_type } => mime_type.as_str(),
        };
        let mut wire = Vec::with_capacity(11 + mime.len() + self.filename.len() + self.bytes.len());
        wire.extend(self.generation.to_be_bytes());
        if !mime.is_empty() {
            wire.extend([0, mime.len() as u8]);
            wire.extend(mime.bytes());
        }
        wire.push(self.filename.len() as u8);
        wire.extend(self.filename.bytes());
        wire.extend(self.bytes);
        wire
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExportScope {
    sheet: MobileSheet,
    workspace: Scope,
    pub(crate) doc: String,
    pub(crate) mode: DocMode,
}

impl ExportScope {
    pub(crate) fn current(state: &MobileAppState) -> Option<Self> {
        if !matches!(state.active_sheet, MobileSheet::Export | MobileSheet::None) {
            return None;
        }
        let doc = state.page_doc_id()?.to_owned();
        state.doc_by_id(&doc)?;
        if !state.export_account_active() {
            return None;
        }
        let workspace = state.active_workspace();
        Some(Self {
            sheet: state.active_sheet,
            workspace: workspace.scope.clone(),
            mode: state.page_view_mode(&doc),
            doc,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ExportState {
    #[cfg(not(target_family = "wasm"))]
    next_generation: u64,
    pending: Option<(u64, ExportScope)>,
    pub(crate) message: Option<ExportError>,
    pub(crate) host_supported: bool,
    pub(crate) supports_image: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ExportError {
    #[cfg(not(target_family = "wasm"))]
    CaptureUnavailable,
    #[cfg(not(target_family = "wasm"))]
    EmptyDocument,
    #[cfg(not(target_family = "wasm"))]
    EmptyCanvas,
    #[cfg(not(target_family = "wasm"))]
    CaptureLimit,
    #[cfg(not(target_family = "wasm"))]
    DragInProgress,
    ShareFailed,
}

impl ExportError {
    pub(crate) fn label(self, locale: Locale) -> &'static str {
        match self {
            #[cfg(not(target_family = "wasm"))]
            Self::CaptureUnavailable => Key::MobileShellExportCaptureUnavailable.t(locale),
            #[cfg(not(target_family = "wasm"))]
            Self::EmptyDocument => Key::MobileShellExportEmpty.t(locale),
            #[cfg(not(target_family = "wasm"))]
            Self::EmptyCanvas => Key::MobileShellExportCanvasEmpty.t(locale),
            #[cfg(not(target_family = "wasm"))]
            Self::CaptureLimit => Key::MobileShellExportCaptureLimit.t(locale),
            #[cfg(not(target_family = "wasm"))]
            Self::DragInProgress => Key::MobileShellExportDragInProgress.t(locale),
            Self::ShareFailed => Key::MobileShellExportShareFailed.t(locale),
        }
    }
}

impl MobileAppState {
    pub(crate) fn export_account_active(&self) -> bool {
        let workspace = self.active_workspace();
        !workspace_account_scope(workspace)
            .as_ref()
            .is_some_and(|scope| {
                self.cloud.effective_access(scope) != affine_client::AccountAccess::Active
                    || self
                        .cloud
                        .is_workspace_sealed(scope, &workspace.scope.workspace_id)
            })
    }
    pub(crate) fn export_status(&self, locale: Locale) -> Option<&'static str> {
        if self.export.busy() {
            Some(Key::MobileShellExportProgress.t(locale))
        } else {
            self.export.message.map(|error| error.label(locale))
        }
    }

    pub(crate) fn export_formats(&self) -> impl Iterator<Item = ExportFormat> + use<> {
        let supports_image = self.export.supports_image;
        ExportFormat::ALL
            .into_iter()
            .filter(move |format| *format != ExportFormat::Png || supports_image)
    }
}

#[cfg(not(target_family = "wasm"))]
fn load_export_images(
    snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    host: Option<&affine_client::SqliteSyncHost>,
) -> playground::room_client::BlobMap {
    use blocksuite_playground_doc::read::BlockContent;
    use playground::room_client::BlobMap;
    use std::{collections::BTreeSet, sync::Arc};

    let mut blobs = BlobMap::default();
    if let (Some(root), Some(host)) = (snapshot.root.as_ref(), host) {
        let ids: BTreeSet<_> = root
            .walk()
            .filter_map(|node| match &node.content {
                BlockContent::Image { source_id, .. } => Some(source_id.as_str()),
                _ => None,
            })
            .collect();
        if !ids.is_empty() {
            let _ = host.save_local_with(|runtime, store| {
                runtime.block_on(async {
                    for id in ids {
                        if let Some(blob) = store.storage().get_blob(id).await? {
                            blobs.insert(id.to_owned(), Arc::new(blob.data));
                        }
                    }
                    Ok(())
                })
            });
        }
    }
    blobs
}

#[cfg(not(target_family = "wasm"))]
fn retain_visible(blocks: &mut Vec<blocksuite_playground_doc::read::BlockNode>, mode: DocMode) {
    use blocksuite_playground_doc::read::{BlockContent, NoteDisplayMode};

    blocks.retain(|block| match (&block.content, mode) {
        (BlockContent::Note { .. }, DocMode::Page) => block.is_page_visible_note(),
        (_, DocMode::Page) => !block.is_edgeless_only(),
        (
            BlockContent::Note {
                display_mode,
                hidden,
                ..
            },
            DocMode::Edgeless,
        ) => !hidden && *display_mode != NoteDisplayMode::DocOnly,
        (_, DocMode::Edgeless) => true,
    });
    for block in blocks {
        retain_visible(&mut block.children, mode);
    }
}

/// Workspace metadata needed to resolve document links and titles during export.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug, Default)]
pub(crate) struct ExportDocContext {
    pub(crate) doc_titles: std::collections::HashMap<String, String>,
    pub(crate) workspace: Option<(String, String)>,
}

/// Writes the blocks that `mode` shows. Markdown images come from `host`.
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) fn document_bytes(
    snapshot: blocksuite_playground_doc::read::PageSnapshot,
    mode: DocMode,
    format: ExportFormat,
    host: Option<&affine_client::SqliteSyncHost>,
) -> Result<Vec<u8>, ExportError> {
    document_bytes_with_context(snapshot, mode, format, host, &ExportDocContext::default())
}

/// Writes the blocks that `mode` shows with workspace titles and link context.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn document_bytes_with_context(
    mut snapshot: blocksuite_playground_doc::read::PageSnapshot,
    mode: DocMode,
    format: ExportFormat,
    host: Option<&affine_client::SqliteSyncHost>,
    ctx: &ExportDocContext,
) -> Result<Vec<u8>, ExportError> {
    if let Some(root) = snapshot.root.as_mut() {
        retain_visible(&mut root.children, mode);
    }
    match format {
        ExportFormat::Markdown => {
            let blobs = load_export_images(&snapshot, host);
            markdown::document(&snapshot, &blobs, ctx).map(String::into_bytes)
        }
        ExportFormat::Pdf => print::document(&snapshot, ctx),
        ExportFormat::Png => return Err(ExportError::CaptureUnavailable),
    }
    .ok_or(ExportError::EmptyDocument)
}

#[cfg(not(target_family = "wasm"))]
impl From<playground::CaptureError> for ExportError {
    fn from(error: playground::CaptureError) -> Self {
        use playground::CaptureError;
        match error {
            CaptureError::EmptyDocument => Self::EmptyDocument,
            CaptureError::EmptyCanvas => Self::EmptyCanvas,
            CaptureError::DragInProgress => Self::DragInProgress,
            CaptureError::CaptureLimitExceeded => Self::CaptureLimit,
            _ => Self::CaptureUnavailable,
        }
    }
}

impl ExportState {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn start(&mut self, scope: ExportScope) -> Option<u64> {
        if self.pending.is_some() {
            return None;
        }
        self.next_generation = self.next_generation.checked_add(1)?;
        self.pending = Some((self.next_generation, scope));
        self.message = None;
        Some(self.next_generation)
    }

    pub(crate) fn accepts(&self, generation: u64, scope: Option<&ExportScope>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(pending, expected)| *pending == generation && Some(expected) == scope)
    }

    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn discard_if_scope_changed(&mut self, scope: Option<&ExportScope>) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, expected)| Some(expected) != scope)
        {
            self.reset();
        }
    }

    pub(crate) fn reset(&mut self) {
        self.pending = None;
        self.message = None;
    }
}

#[cfg(not(target_family = "wasm"))]
fn safe_name(title: &str, limit: usize) -> String {
    let mut name = String::new();
    for ch in title.trim().chars() {
        if name.len() + ch.len_utf8() > limit {
            break;
        }
        name.push(if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            '_'
        } else {
            ch
        });
    }
    let name = name.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    let name = name.replace("..", "__");
    let name = if name.trim_matches('_').is_empty() {
        "untitled"
    } else {
        &name
    };
    name.to_owned()
}

#[cfg(not(target_family = "wasm"))]
fn original_filename(name: &str) -> String {
    let name = name.trim();
    if let Some((base, ext)) = name.rsplit_once('.')
        && !base.is_empty()
        && !ext.is_empty()
        && ext.len() <= 32
        && ext.chars().all(char::is_alphanumeric)
    {
        return format!("{}.{ext}", safe_name(base, 254 - ext.len()));
    }
    safe_name(name, 255)
}

#[cfg(not(target_family = "wasm"))]
pub(crate) fn filename(title: &str, format: ExportFormat) -> String {
    format!("{}.{}", safe_name(title, 120), format.extension())
}

#[cfg(not(target_family = "wasm"))]
#[cfg(test)]
mod tests;
