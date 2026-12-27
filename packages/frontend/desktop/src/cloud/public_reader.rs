//! Physically isolated anonymous public document reader (`PublicDocReader`).
//!
//! This module intentionally holds zero `AccountScope`, `CredentialVault`,
//! `WorkspaceSession`, SQLite, or IndexedDB handles. All fetched snapshots and
//! blobs live strictly in memory and are dropped immediately on close.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_client::remote::{
    PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocReader, PublicDocViewMode,
    RemoteError,
};
use affine_store::workspace_db::WorkspaceDb;
use blocksuite_playground_doc::{
    crdt_v1::{DEFAULT_REMOTE_INTEGRATION_MAX_STEPS, validate_crdt_snapshot_v1_with_budget},
    read::{BlockContent, BlockNode},
    session::PageDocSession,
};
use ui::{App, Context, Subscription};

use crate::DesktopShellView;

/// Maximum paragraphs rendered and exported per section page (`O(200)` per frame).
pub const PUBLIC_SECTION_PAGE_SIZE: usize = 200;
const MAX_AUTO_PUBLIC_IMAGE_BLOBS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicParagraph {
    pub block_id: String,
    pub flavour: String,
    pub text: String,
    pub image_source_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicDocView {
    pub address: PublicDocAddress,
    pub mode: PublicDocViewMode,
    pub title: String,
    pub paragraphs: Vec<PublicParagraph>,
    pub blobs: BTreeMap<String, PublicImageBlob>,
    pub read_only: bool,
    pub page_readonly: bool,
    pub edgeless_readonly: bool,
    pub database_readonly: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicImageBlob {
    pub bytes: PublicImageBytes,
    pub content_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicImageBytes {
    Image(Arc<ui::Image>),
    Other(Vec<u8>),
}

impl PublicImageBytes {
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Image(image) => &image.bytes,
            Self::Other(bytes) => bytes,
        }
    }
}

impl PartialEq<Vec<u8>> for PublicImageBytes {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PublicImageBlob {
    fn new(blob: PublicDocBlob) -> Self {
        let bytes = match detect_image_format(&blob.bytes) {
            Some(format) => {
                PublicImageBytes::Image(Arc::new(ui::Image::from_bytes(format, blob.bytes)))
            }
            None => PublicImageBytes::Other(blob.bytes),
        };
        Self {
            bytes,
            content_type: blob.content_type,
        }
    }

    pub fn image(&self) -> Option<&Arc<ui::Image>> {
        match &self.bytes {
            PublicImageBytes::Image(image) => Some(image),
            PublicImageBytes::Other(_) => None,
        }
    }

    fn remove_asset(&self, cx: &mut ui::App) {
        if let Some(image) = self.image() {
            Arc::clone(image).remove_asset(cx);
        }
    }
}

fn detect_image_format(bytes: &[u8]) -> Option<ui::ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(ui::ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ui::ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ui::ImageFormat::Gif)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ui::ImageFormat::Webp)
    } else {
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PublicReaderView {
    #[default]
    Closed,
    Loading,
    Ready(PublicDocView),
    Unavailable {
        not_public: bool,
        message: String,
    },
}

#[derive(Default)]
pub struct PublicReaderState {
    pub address: Option<PublicDocAddress>,
    pub view: PublicReaderView,
    pub section_page: usize,
    pub(crate) generation: u64,
    pub(crate) attempted_blobs: BTreeSet<String>,
}

impl PublicReaderState {
    pub fn is_open(&self) -> bool {
        !matches!(self.view, PublicReaderView::Closed)
    }

    pub fn visible_paragraphs(&self) -> &[PublicParagraph] {
        let PublicReaderView::Ready(doc) = &self.view else {
            return &[];
        };
        let start = self
            .section_page
            .saturating_mul(PUBLIC_SECTION_PAGE_SIZE)
            .min(doc.paragraphs.len());
        let end = start
            .saturating_add(PUBLIC_SECTION_PAGE_SIZE)
            .min(doc.paragraphs.len());
        doc.paragraphs.get(start..end).unwrap_or(&[])
    }

    pub fn total_section_pages(&self) -> usize {
        let PublicReaderView::Ready(doc) = &self.view else {
            return 0;
        };
        doc.paragraphs
            .len()
            .div_ceil(PUBLIC_SECTION_PAGE_SIZE)
            .max(1)
    }
}

/// Runtime for the anonymous reader and its in-memory assets.
#[derive(Default)]
pub(crate) struct PublicReaderRuntime {
    reader: Option<Box<dyn PublicDocReader>>,
    on_public_back: Option<Box<dyn Fn()>>,
    retry_on_online: bool,
    in_flight: bool,
    pending: Option<PublicDocAddress>,
    pending_visible_blobs: bool,
    image_release: Option<Subscription>,
}

impl PublicReaderRuntime {
    pub(crate) fn set_reader(&mut self, reader: Option<Box<dyn PublicDocReader>>) {
        self.reader = reader;
    }
}

fn decode_public_bundle(bundle: PublicDocBundle) -> Result<PublicDocView, String> {
    if bundle.doc_update_v1.is_empty() {
        return Err("Public document snapshot is empty.".to_owned());
    }
    validate_crdt_snapshot_v1_with_budget(
        &bundle.doc_update_v1,
        DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
    )
    .map_err(|err| err.to_string())?;
    let mut page = PageDocSession::new(&bundle.address.doc_id, 1).map_err(|err| err.to_string())?;
    page.apply_remote_update_v1_with_budget(
        &bundle.doc_update_v1,
        DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
    )
    .map_err(|err| err.to_string())?;
    let snapshot = page.read_page_snapshot().map_err(|err| err.to_string())?;
    if snapshot.root.is_none() && snapshot.detached.is_empty() {
        return Err("Public document snapshot contains no readable blocks.".to_owned());
    }

    let mut title = snapshot.title().trim().to_owned();
    if title.is_empty()
        && let Some(root_bytes) = bundle.public_root_update_v1.as_deref()
        && let Some(fallback) = extract_root_title(
            &bundle.address.workspace_id,
            &bundle.address.doc_id,
            root_bytes,
        )
    {
        title = fallback;
    }
    if title.is_empty() {
        title = "Untitled".to_owned();
    }

    let mut paragraphs = Vec::new();
    for root in snapshot.root.iter().chain(&snapshot.detached) {
        for node in root.walk() {
            if let BlockContent::Image {
                source_id, caption, ..
            } = &node.content
            {
                let source = source_id.trim();
                let caption_text = caption.trim().to_owned();
                if !source.is_empty() || !caption_text.is_empty() {
                    paragraphs.push(PublicParagraph {
                        block_id: node.id.clone(),
                        flavour: node.flavour.clone(),
                        text: caption_text,
                        image_source_id: (!source.is_empty()).then(|| source.to_owned()),
                    });
                }
            } else if let Some(text) = extract_block_text(node) {
                paragraphs.push(PublicParagraph {
                    block_id: node.id.clone(),
                    flavour: node.flavour.clone(),
                    text,
                    image_source_id: None,
                });
            }
        }
    }

    Ok(PublicDocView {
        address: bundle.address,
        mode: bundle.mode,
        title,
        paragraphs,
        blobs: BTreeMap::new(),
        read_only: true,
        page_readonly: true,
        edgeless_readonly: true,
        database_readonly: true,
    })
}

fn extract_root_title(workspace_id: &str, doc_id: &str, root_bytes: &[u8]) -> Option<String> {
    if root_bytes.is_empty() {
        return None;
    }
    let mut db = WorkspaceDb::new(workspace_id, affine_store::LOCAL_USER_ID, 1);
    db.apply_remote_root_update_with_budget(root_bytes, DEFAULT_REMOTE_INTEGRATION_MAX_STEPS)
        .ok()?;
    let title = db.root().get_page(doc_id).ok().flatten()?.title;
    let trimmed = title.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn extract_block_text(block: &BlockNode) -> Option<String> {
    let raw = match &block.content {
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => text.plain.as_str(),
        BlockContent::Code { text, .. } => text.as_str(),
        BlockContent::Latex { latex } => latex.as_str(),
        BlockContent::Frame { title, .. } => title.plain.as_str(),
        BlockContent::Image { caption, .. }
        | BlockContent::Attachment { caption, .. }
        | BlockContent::Bookmark { caption, .. }
        | BlockContent::EmbedLinkedDoc { caption, .. }
        | BlockContent::EmbedSyncedDoc { caption, .. }
        | BlockContent::ExternalEmbed { caption, .. }
        | BlockContent::SurfaceRef { caption, .. } => caption.as_str(),
        _ => return None,
    };
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

async fn fetch_public_image(
    reader: &mut dyn PublicDocReader,
    address: &PublicDocAddress,
    key: &str,
) -> Result<Option<PublicImageBlob>, RemoteError> {
    match reader.fetch_public_blob(address, key).await {
        Ok(blob) => Ok(Some(PublicImageBlob::new(blob))),
        // A missing blob and an unpublished document can both return 404.
        Err(RemoteError::PermissionRevoked) => reader.head_public_doc(address).await.map(|_| None),
        Err(error) => Err(error),
    }
}

fn unpublished_public_doc() -> PublicReaderView {
    PublicReaderView::Unavailable {
        not_public: true,
        message: "This page is not published or is no longer available.".to_owned(),
    }
}

impl DesktopShellView {
    /// Navigate out of a public reader that the host opened directly.
    pub fn set_public_back_handler(&mut self, handler: impl Fn() + 'static) {
        self.public_reader_runtime.on_public_back = Some(Box::new(handler));
    }

    /// Reopen the current public document when the network returns.
    pub fn public_reader_online(&mut self, cx: &mut Context<Self>) {
        if (self.public_reader_runtime.retry_on_online
            || matches!(self.public_reader.view, PublicReaderView::Loading))
            && let Some(address) = self.public_reader.address.clone()
        {
            self.open_public_doc(address, cx);
        }
    }

    /// Open an anonymous published document in the isolated read-only viewer.
    /// If another fetch is in flight, queues the latest address to run once the reader returns.
    pub fn open_public_doc(&mut self, address: PublicDocAddress, cx: &mut Context<Self>) {
        self.public_reader_runtime
            .image_release
            .get_or_insert_with(|| {
                cx.on_release(|shell, cx| shell.release_public_image_assets(cx))
            });
        self.public_reader.generation = self.public_reader.generation.wrapping_add(1);
        let generation = self.public_reader.generation;
        self.public_reader.address = Some(address.clone());
        self.release_public_image_assets(cx);
        self.public_reader.view = PublicReaderView::Loading;
        self.public_reader_runtime.retry_on_online = false;
        self.public_reader.section_page = 0;
        self.public_reader.attempted_blobs.clear();
        cx.notify();

        if self.public_reader_runtime.in_flight {
            self.public_reader_runtime.pending = Some(address);
            self.public_reader_runtime.pending_visible_blobs = false;
            return;
        }
        self.public_reader_runtime.pending_visible_blobs = false;
        self.start_public_doc_fetch(address, generation, cx);
    }

    fn start_public_doc_fetch(
        &mut self,
        address: PublicDocAddress,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(mut reader) = self.public_reader_runtime.reader.take() else {
            self.public_reader.view = PublicReaderView::Unavailable {
                not_public: false,
                message: "Public document reader is unavailable in this host.".to_owned(),
            };
            cx.notify();
            return;
        };
        self.public_reader_runtime.in_flight = true;

        cx.spawn(async move |shell, cx| {
            let mut attempted_keys = BTreeSet::new();
            let result = reader.fetch_public_doc(&address).await;
            let retry_on_online = matches!(result, Err(RemoteError::TransientNetwork));
            let decoded = match result {
                Ok(bundle) => match decode_public_bundle(bundle) {
                    Ok(mut doc) => {
                        let mut image_keys = Vec::new();
                        for para in doc.paragraphs.iter().take(PUBLIC_SECTION_PAGE_SIZE) {
                            if let Some(key) = &para.image_source_id
                                && attempted_keys.insert(key.clone())
                            {
                                image_keys.push(key.clone());
                                if image_keys.len() >= MAX_AUTO_PUBLIC_IMAGE_BLOBS {
                                    break;
                                }
                            }
                        }
                        let mut unpublished = false;
                        for key in image_keys {
                            match fetch_public_image(reader.as_mut(), &address, &key).await {
                                Ok(Some(blob)) => {
                                    doc.blobs.insert(key, blob);
                                }
                                Err(RemoteError::PermissionRevoked | RemoteError::ReadOnly) => {
                                    unpublished = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        if unpublished {
                            unpublished_public_doc()
                        } else {
                            PublicReaderView::Ready(doc)
                        }
                    }
                    Err(message) => PublicReaderView::Unavailable {
                        not_public: false,
                        message,
                    },
                },
                Err(RemoteError::PermissionRevoked | RemoteError::InvalidOrExpiredInvite) => {
                    unpublished_public_doc()
                }
                Err(error) => {
                    let text = error.to_string();
                    let not_public = text.contains("403") || text.contains("404");
                    PublicReaderView::Unavailable {
                        not_public,
                        message: if not_public {
                            "This page is not published or is no longer available.".to_owned()
                        } else {
                            text
                        },
                    }
                }
            };
            let _ = shell.update(cx, |this, cx| {
                this.public_reader_runtime.reader = Some(reader);
                this.public_reader_runtime.in_flight = false;

                if let Some(next_address) = this.public_reader_runtime.pending.take() {
                    this.public_reader_runtime.pending_visible_blobs = false;
                    let next_gen = this.public_reader.generation;
                    this.start_public_doc_fetch(next_address, next_gen, cx);
                    return;
                }

                if this.public_reader.generation != generation {
                    cx.notify();
                    return;
                }

                this.public_reader.view = decoded;
                this.public_reader_runtime.retry_on_online = retry_on_online;
                this.public_reader.attempted_blobs = attempted_keys;
                this.public_reader_runtime.pending_visible_blobs = false;
                this.fetch_missing_visible_public_blobs(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetch a public blob strictly into memory for the active public document.
    pub fn fetch_public_doc_blob(&mut self, key: String, cx: &mut Context<Self>) {
        if self.public_reader_runtime.in_flight {
            return;
        }
        let Some(address) = self.public_reader.address.clone() else {
            return;
        };
        let generation = self.public_reader.generation;
        let Some(mut reader) = self.public_reader_runtime.reader.take() else {
            return;
        };
        self.public_reader_runtime.in_flight = true;

        cx.spawn(async move |shell, cx| {
            let result = fetch_public_image(reader.as_mut(), &address, &key).await;
            let _ = shell.update(cx, |this, cx| {
                this.public_reader_runtime.reader = Some(reader);
                this.public_reader_runtime.in_flight = false;
                if let Some(next_address) = this.public_reader_runtime.pending.take() {
                    this.public_reader_runtime.pending_visible_blobs = false;
                    let next_gen = this.public_reader.generation;
                    this.start_public_doc_fetch(next_address, next_gen, cx);
                    return;
                }
                if this.public_reader.generation == generation {
                    match result {
                        Ok(Some(blob))
                            if let PublicReaderView::Ready(doc) = &mut this.public_reader.view =>
                        {
                            if let Some(old) = doc.blobs.insert(key, blob) {
                                old.remove_asset(cx);
                            }
                        }
                        Err(RemoteError::PermissionRevoked | RemoteError::ReadOnly) => {
                            this.set_public_doc_unpublished(cx);
                        }
                        _ => {}
                    }
                }
                if std::mem::take(&mut this.public_reader_runtime.pending_visible_blobs) {
                    this.fetch_missing_visible_public_blobs(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fetch_missing_visible_public_blobs(&mut self, cx: &mut Context<Self>) {
        let missing_keys: Vec<String> = {
            let PublicReaderView::Ready(doc) = &self.public_reader.view else {
                return;
            };
            let mut keys = Vec::new();
            for para in self.public_reader.visible_paragraphs() {
                if let Some(key) = &para.image_source_id
                    && !doc.blobs.contains_key(key)
                    && !self.public_reader.attempted_blobs.contains(key)
                    && !keys.contains(key)
                {
                    keys.push(key.clone());
                    if keys.len() >= MAX_AUTO_PUBLIC_IMAGE_BLOBS {
                        break;
                    }
                }
            }
            keys
        };
        if missing_keys.is_empty() {
            return;
        }
        if self.public_reader_runtime.in_flight {
            self.public_reader_runtime.pending_visible_blobs = true;
            return;
        }
        let Some(address) = self.public_reader.address.clone() else {
            return;
        };
        let generation = self.public_reader.generation;
        let Some(mut reader) = self.public_reader_runtime.reader.take() else {
            return;
        };
        for key in &missing_keys {
            self.public_reader.attempted_blobs.insert(key.clone());
        }
        self.public_reader_runtime.in_flight = true;

        cx.spawn(async move |shell, cx| {
            let mut loaded = Vec::with_capacity(missing_keys.len());
            let mut unpublished = false;
            for key in missing_keys {
                match fetch_public_image(reader.as_mut(), &address, &key).await {
                    Ok(Some(blob)) => loaded.push((key, blob)),
                    Err(RemoteError::PermissionRevoked | RemoteError::ReadOnly) => {
                        unpublished = true;
                        break;
                    }
                    _ => {}
                }
            }
            let _ = shell.update(cx, |this, cx| {
                this.public_reader_runtime.reader = Some(reader);
                this.public_reader_runtime.in_flight = false;
                if let Some(next_address) = this.public_reader_runtime.pending.take() {
                    this.public_reader_runtime.pending_visible_blobs = false;
                    let next_gen = this.public_reader.generation;
                    this.start_public_doc_fetch(next_address, next_gen, cx);
                    return;
                }
                if this.public_reader.generation == generation && unpublished {
                    this.set_public_doc_unpublished(cx);
                } else if this.public_reader.generation == generation
                    && let PublicReaderView::Ready(doc) = &mut this.public_reader.view
                {
                    for (key, blob) in loaded {
                        if let Some(old) = doc.blobs.insert(key, blob) {
                            old.remove_asset(cx);
                        }
                    }
                    if doc.blobs.len() > PUBLIC_SECTION_PAGE_SIZE {
                        let start = this
                            .public_reader
                            .section_page
                            .saturating_mul(PUBLIC_SECTION_PAGE_SIZE)
                            .min(doc.paragraphs.len());
                        let end = start
                            .saturating_add(PUBLIC_SECTION_PAGE_SIZE)
                            .min(doc.paragraphs.len());
                        let visible_keys: BTreeSet<String> = doc.paragraphs[start..end]
                            .iter()
                            .filter_map(|p| p.image_source_id.clone())
                            .collect();
                        let evicted: Vec<String> = doc
                            .blobs
                            .keys()
                            .filter(|k| !visible_keys.contains(*k))
                            .cloned()
                            .collect();
                        for key in evicted {
                            if let Some(blob) = doc.blobs.remove(&key) {
                                blob.remove_asset(cx);
                            }
                            this.public_reader.attempted_blobs.remove(&key);
                        }
                    }
                }
                this.public_reader_runtime.pending_visible_blobs = false;
                this.fetch_missing_visible_public_blobs(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn public_reader_next_section(&mut self, cx: &mut Context<Self>) {
        let total = self.public_reader.total_section_pages();
        if self.public_reader.section_page + 1 < total {
            self.public_reader.section_page += 1;
            self.fetch_missing_visible_public_blobs(cx);
            cx.notify();
        }
    }

    pub fn public_reader_prev_section(&mut self, cx: &mut Context<Self>) {
        if self.public_reader.section_page > 0 {
            self.public_reader.section_page -= 1;
            self.fetch_missing_visible_public_blobs(cx);
            cx.notify();
        }
    }

    fn set_public_doc_unpublished(&mut self, cx: &mut Context<Self>) {
        self.release_public_image_assets(cx);
        self.public_reader.view = unpublished_public_doc();
        self.public_reader.attempted_blobs.clear();
    }

    fn release_public_image_assets(&self, cx: &mut App) {
        if let PublicReaderView::Ready(doc) = &self.public_reader.view {
            for blob in doc.blobs.values() {
                blob.remove_asset(cx);
            }
        }
    }

    /// Leave a direct link or close the reader inside the current workspace.
    pub fn close_public_doc(&mut self, cx: &mut Context<Self>) {
        if let Some(leave) = &self.public_reader_runtime.on_public_back {
            leave();
            return;
        }
        self.public_reader_runtime.retry_on_online = false;
        self.public_reader.generation = self.public_reader.generation.wrapping_add(1);
        self.public_reader_runtime.pending = None;
        self.public_reader_runtime.pending_visible_blobs = false;
        self.public_reader.address = None;
        self.public_reader.section_page = 0;
        self.public_reader.attempted_blobs.clear();
        self.release_public_image_assets(cx);
        self.public_reader.view = PublicReaderView::Closed;
        cx.notify();
    }
}
