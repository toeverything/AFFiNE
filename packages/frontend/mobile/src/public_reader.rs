//! Anonymous reader of published documents. The reader holds a [`PublicDocReader`] port, the
//! address of the document, and its published bytes in memory only. It holds no account
//! scope, credential, workspace session, or SQLite store, and it writes nothing to disk.
//! Closing the reader drops the bytes and the read-only editor.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::poll_fn,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use affine_client::remote::{
    PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocReader, PublicDocViewMode,
    RemoteError,
};
use affine_store::workspace_db::WorkspaceRootDoc;
use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode},
    schema::ParagraphType,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    block_flow::PageViewport,
    edgeless::{
        NOTE_CARD_PADDING, WorldRect, note_collapse, note_scale, parse_xywh, prop_f32,
        rotated_bounds, spatial_blocks,
    },
    room_client::DocState,
};
use ui::{AppContext as _, Context, Entity, Pixels, Size, Task};
use ui_tokens::ThemeMode;

use crate::MobileShellView;

pub(crate) type SharedPublicReader = Arc<Mutex<ReaderSlot>>;

struct ReaderCheckout {
    slot: SharedPublicReader,
    reader: Option<Box<dyn PublicDocReader + Send>>,
}

pub(crate) struct ReaderSlot {
    reader: Option<Box<dyn PublicDocReader + Send>>,
    waiter: Option<Waker>,
}

impl ReaderCheckout {
    async fn take(slot: SharedPublicReader) -> Self {
        let reader = poll_fn(|cx| {
            let mut state = slot.lock().unwrap_or_else(|e| e.into_inner());
            match state.reader.take() {
                Some(reader) => {
                    state.waiter = None;
                    Poll::Ready(reader)
                }
                None => {
                    state.waiter = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await;
        Self {
            slot,
            reader: Some(reader),
        }
    }
}

impl Drop for ReaderCheckout {
    fn drop(&mut self) {
        let waiter = {
            let mut state = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            state.reader = self.reader.take();
            state.waiter.take()
        };
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublicReaderPhase {
    Loading,
    Ready {
        title: String,
        mode: PublicDocViewMode,
    },
    /// The document is not public (`403` / `404`), or it could not load.
    Unavailable {
        not_public: bool,
    },
}

/// The open published document.
pub struct PublicDocViewer {
    pub address: PublicDocAddress,
    pub phase: PublicReaderPhase,
    pub(crate) editor: Option<Entity<PlaygroundView>>,
    /// Headings and paragraphs in reading order, for the accessibility tree.
    pub(crate) outline: Vec<OutlineLine>,
    /// The window of `outline` that the accessibility tree publishes, in steps of
    /// [`OUTLINE_PAGE`] lines.
    pub(crate) outline_page: usize,
    generation: u64,
    load: Option<Task<()>>,
    image_request: Option<(String, Task<()>)>,
    visible_images: Vec<String>,
    image_keys: BTreeMap<String, String>,
    attempted_images: BTreeSet<String>,
}

/// One heading or paragraph of the published page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OutlineLine {
    pub heading: bool,
    pub text: String,
}

/// Lines of the outline that one frame publishes to the accessibility tree. Longer documents
/// page through `Next section` and `Previous section`.
pub(crate) const OUTLINE_PAGE: usize = 200;
const MAX_VISIBLE_IMAGE_KEYS: usize = 32;

impl PublicDocViewer {
    /// The read-only editor of a loaded document.
    pub fn editor(&self) -> Option<&Entity<PlaygroundView>> {
        self.editor.as_ref()
    }

    pub(crate) fn image_viewport(
        &self,
        editor: &PlaygroundView,
        size: Size<Pixels>,
    ) -> Option<(u64, Vec<String>)> {
        if self.image_keys.is_empty() {
            return None;
        }
        let mut keys = Vec::new();
        let mut include = |block_id: &str| {
            if let Some(key) = self.image_keys.get(block_id)
                && !self.attempted_images.contains(key)
                && !keys.contains(key)
            {
                keys.push(key.clone());
            }
            keys.len() < MAX_VISIBLE_IMAGE_KEYS
        };
        match editor.mode() {
            PlaygroundMode::Page => {
                let layout = editor.flow_layout()?;
                let viewport = PageViewport {
                    column_x: 0.0,
                    scroll_y: editor.scroll_offset(),
                    height: size.height.into(),
                };
                let start = layout
                    .blocks
                    .partition_point(|block| block.rect().bottom() <= viewport.scroll_y);
                for block in &layout.blocks[start..] {
                    if !viewport.intersects(&block.rect()) || !include(&block.block_id) {
                        break;
                    }
                }
            }
            PlaygroundMode::Edgeless => {
                let root = editor.page_snapshot()?.root.as_ref()?;
                let viewport = editor.edgeless_camera().visible_world_bounds(size);
                for block in spatial_blocks(root) {
                    if !visit_visible_canvas_images(editor, block, viewport, &mut include) {
                        break;
                    }
                }
            }
        }
        (keys != self.visible_images).then_some((self.generation, keys))
    }
}

fn visit_visible_canvas_images(
    editor: &PlaygroundView,
    block: &BlockNode,
    viewport: WorldRect,
    include: &mut impl FnMut(&str) -> bool,
) -> bool {
    match &block.content {
        BlockContent::Image { .. } => {
            if let Some(rect) = block
                .props
                .get("prop:xywh")
                .and_then(|xywh| parse_xywh(xywh.as_str()?))
                && rotated_image_intersects_viewport(
                    rect,
                    prop_f32(block, "prop:rotate", 0.0),
                    viewport,
                )
            {
                return include(&block.id);
            }
        }
        BlockContent::Note { xywh, .. } => {
            if let Some(layout) = editor.edgeless_note_layout(&block.id) {
                let mut card = parse_xywh(xywh).unwrap_or(WorldRect::new(0.0, 0.0, 800.0, 95.0));
                let scale = note_scale(block);
                let padding = NOTE_CARD_PADDING * scale;
                if !note_collapse(block) {
                    card.h = card.h.max(layout.height * scale + 2.0 * padding);
                }
                let x = (card.x + padding).max(viewport.x);
                let y = (card.y + padding).max(viewport.y);
                let clip = WorldRect::new(
                    x,
                    y,
                    (card.right() - padding).min(viewport.right()) - x,
                    (card.bottom() - padding).min(viewport.bottom()) - y,
                );
                if !clip.is_empty() {
                    let scroll = (clip.y - card.y - padding) / scale;
                    let start = layout
                        .blocks
                        .partition_point(|block| block.rect().bottom() <= scroll);
                    for block in &layout.blocks[start..] {
                        let rect = block.rect();
                        let world = WorldRect::new(
                            card.x + padding + rect.x * scale,
                            card.y + padding + rect.y * scale,
                            rect.w * scale,
                            rect.h * scale,
                        );
                        if world.y >= clip.bottom() {
                            break;
                        }
                        if world.intersects(clip) && !include(&block.block_id) {
                            return false;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    true
}

fn rotated_image_intersects_viewport(image: WorldRect, degrees: f32, viewport: WorldRect) -> bool {
    if image.is_empty()
        || viewport.is_empty()
        || !rotated_bounds(image, degrees).intersects(viewport)
    {
        return false;
    }

    // The outer bounds check the viewport axes. Check the two image axes too.
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (image_x, image_y) = image.center();
    let (view_x, view_y) = viewport.center();
    let (dx, dy) = (view_x - image_x, view_y - image_y);
    let (half_w, half_h) = (viewport.w * 0.5, viewport.h * 0.5);
    let extent_x = half_w * cos.abs() + half_h * sin.abs();
    let extent_y = half_w * sin.abs() + half_h * cos.abs();
    (dx * cos + dy * sin).abs() < image.w * 0.5 + extent_x
        && (dy * cos - dx * sin).abs() < image.h * 0.5 + extent_y
}

/// The published document and its image keys.
struct LoadedDoc {
    bundle: PublicDocBundle,
    page_title: String,
    outline: Vec<OutlineLine>,
    image_keys: BTreeMap<String, String>,
}

/// The title of the page in the published root document, or the title block of the page.
fn public_title(bundle: &PublicDocBundle, page_title: &str) -> String {
    bundle
        .public_root_update_v1
        .as_deref()
        .and_then(|root| {
            let mut doc = WorkspaceRootDoc::new(&bundle.address.workspace_id, 1);
            doc.apply_remote_update_with_budget(
                root,
                blocksuite_playground_doc::crdt_v1::DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
            )
            .ok()?;
            Some(doc)
        })
        .and_then(|root| root.list_pages().ok())
        .and_then(|pages| pages.into_iter().find(|p| p.id == bundle.address.doc_id))
        .map(|page| page.title)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| page_title.to_string())
}

/// Load the published bytes into an in-memory document of the reader.
fn load_public_doc(bundle: &PublicDocBundle, title: &str) -> DocResult<DocState> {
    let address = &bundle.address;
    let mut state = DocState::new(&address.workspace_id, 1)?;
    state.workspace.create_page(&address.doc_id, title, 1)?;
    state
        .workspace
        .ensure_page(&address.doc_id)?
        .apply_remote_update_v1_with_budget(
            &bundle.doc_update_v1,
            blocksuite_playground_doc::crdt_v1::DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
        )?;
    Ok(state)
}

/// What the published page holds: its image keys, its title block, and its outline.
struct PageContents {
    images: BTreeMap<String, String>,
    title: String,
    outline: Vec<OutlineLine>,
}

/// Read the published page. Bytes that do not decode into a page fail the load, so the reader
/// shows its error state instead of an empty page.
fn page_contents(bundle: &PublicDocBundle) -> Result<PageContents, RemoteError> {
    let invalid = |_| RemoteError::Protocol("the published document does not decode".into());
    let mut page =
        blocksuite_playground_doc::session::PageDocSession::new(&bundle.address.doc_id, 1)
            .map_err(invalid)?;
    page.apply_remote_update_v1_with_budget(
        &bundle.doc_update_v1,
        blocksuite_playground_doc::crdt_v1::DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
    )
    .map_err(invalid)?;
    let snapshot = page.read_page_snapshot().map_err(invalid)?;
    let Some(root) = snapshot.root.as_ref() else {
        return Err(RemoteError::Protocol(
            "the published document has no page".into(),
        ));
    };
    let mut images = BTreeMap::new();
    let mut outline = Vec::new();
    for block in std::iter::once(root)
        .chain(&snapshot.detached)
        .flat_map(|root| root.walk())
    {
        let line = match &block.content {
            BlockContent::Image { source_id, .. } => {
                if !source_id.is_empty() {
                    images.insert(block.id.clone(), source_id.clone());
                }
                None
            }
            BlockContent::Paragraph { kind, text, .. } => Some((
                !matches!(kind, ParagraphType::Text | ParagraphType::Quote),
                &text.plain,
            )),
            BlockContent::List { text, .. } | BlockContent::Callout { text, .. } => {
                Some((false, &text.plain))
            }
            _ => None,
        };
        if let Some((heading, text)) = line.filter(|(_, text)| !text.trim().is_empty()) {
            outline.push(OutlineLine {
                heading,
                text: text.clone(),
            });
        }
    }
    Ok(PageContents {
        images,
        title: snapshot.title().to_string(),
        outline,
    })
}

impl MobileShellView {
    /// Give the shell the anonymous reader of published documents.
    pub fn set_public_reader(&mut self, reader: Box<dyn PublicDocReader + Send>) {
        self.public_reader = Some(Arc::new(Mutex::new(ReaderSlot {
            reader: Some(reader),
            waiter: None,
        })));
    }

    pub fn public_doc_viewer(&self) -> Option<&PublicDocViewer> {
        self.public_view.as_ref()
    }

    /// Open the published document at a share URL. Return `false` for another URL.
    pub fn open_public_doc_url(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        match PublicDocAddress::from_share_url(url) {
            Some(address) => {
                self.open_public_doc(address, cx);
                true
            }
            None => false,
        }
    }

    /// Open the published document at `address` in the read-only reader.
    pub fn open_public_doc(&mut self, address: PublicDocAddress, cx: &mut Context<Self>) {
        self.public_generation = self.public_generation.wrapping_add(1);
        let generation = self.public_generation;
        let previous_load = self.public_view.take().and_then(|viewer| viewer.load);
        self.public_view = Some(PublicDocViewer {
            address: address.clone(),
            phase: PublicReaderPhase::Loading,
            editor: None,
            outline: Vec::new(),
            outline_page: 0,
            generation,
            load: None,
            image_request: None,
            visible_images: Vec::new(),
            image_keys: BTreeMap::new(),
            attempted_images: BTreeSet::new(),
        });
        let Some(slot) = &self.public_reader else {
            self.finish_public_load(generation, Err(RemoteError::TransientNetwork), cx);
            return;
        };
        let slot = Arc::clone(slot);
        let load = cx.spawn(async move |view, cx| {
            if let Some(previous) = previous_load {
                previous.await;
                let current = view.update(cx, |shell, _| {
                    shell
                        .public_view
                        .as_ref()
                        .is_some_and(|v| v.generation == generation)
                });
                if !matches!(current, Ok(true)) {
                    return;
                }
            }
            let mut checkout = ReaderCheckout::take(slot).await;
            let result = match checkout.reader.as_deref_mut() {
                Some(reader) => load_published(reader, &address).await,
                None => Err(RemoteError::TransientNetwork),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.finish_public_load(generation, result, cx);
                cx.notify();
            });
        });
        if let Some(viewer) = &mut self.public_view {
            viewer.load = Some(load);
        }
        cx.notify();
    }

    fn finish_public_load(
        &mut self,
        generation: u64,
        result: Result<LoadedDoc, RemoteError>,
        cx: &mut Context<Self>,
    ) {
        let (theme, locale) = (self.state.resolved_theme(), self.state.locale());
        let Some(viewer) = self
            .public_view
            .as_mut()
            .filter(|v| v.generation == generation)
        else {
            return;
        };
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(error) => {
                viewer.phase = PublicReaderPhase::Unavailable {
                    not_public: matches!(
                        error,
                        RemoteError::PermissionRevoked | RemoteError::ReadOnly
                    ),
                };
                return;
            }
        };
        let title = public_title(&loaded.bundle, &loaded.page_title);
        let Ok(doc_state) = load_public_doc(&loaded.bundle, &title) else {
            viewer.phase = PublicReaderPhase::Unavailable { not_public: false };
            return;
        };
        let mode = loaded.bundle.mode;
        let mut options = PlaygroundOptions::for_form_factor(FormFactor::Phone);
        options.locale = locale;
        options.theme = match theme {
            ThemeMode::Light => PlaygroundTheme::Light,
            ThemeMode::Dark => PlaygroundTheme::Dark,
        };
        options.mode = match mode {
            PublicDocViewMode::Page => PlaygroundMode::Page,
            PublicDocViewMode::Edgeless => PlaygroundMode::Edgeless,
        };
        options.hide_chrome = true;
        options.page_readonly = true;
        options.edgeless_readonly = true;
        options.database_readonly = true;
        let editor = cx.new(|cx| {
            let mut pv = PlaygroundView::with_options(options, cx);
            pv.set_document(doc_state, cx);
            pv.set_embedded_image_blobs(
                loaded
                    .image_keys
                    .values()
                    .cloned()
                    .map(|key| (key, Poll::Pending)),
                cx,
            );
            pv
        });
        viewer.editor = Some(editor);
        viewer.outline = loaded.outline;
        viewer.image_keys = loaded.image_keys;
        viewer.phase = PublicReaderPhase::Ready { title, mode };
    }

    pub(crate) fn update_public_image_viewport(
        &mut self,
        generation: u64,
        keys: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(viewer) = self
            .public_view
            .as_mut()
            .filter(|v| v.generation == generation)
        else {
            return;
        };
        if viewer
            .image_request
            .as_ref()
            .is_some_and(|(key, _)| !keys.contains(key))
        {
            viewer.image_request = None;
        }
        viewer.visible_images = keys;
        self.fetch_visible_public_image(cx);
    }

    fn fetch_visible_public_image(&mut self, cx: &mut Context<Self>) {
        let (Some(viewer), Some(slot)) = (&mut self.public_view, &self.public_reader) else {
            return;
        };
        if viewer.image_request.is_some() {
            return;
        }
        let Some(key) = viewer
            .visible_images
            .iter()
            .find(|key| !viewer.attempted_images.contains(*key))
            .cloned()
        else {
            return;
        };
        let address = viewer.address.clone();
        let generation = viewer.generation;
        let slot = Arc::clone(slot);
        let request_key = key.clone();
        let task = cx.spawn(async move |view, cx| {
            let mut checkout = ReaderCheckout::take(slot).await;
            let result = match checkout.reader.as_deref_mut() {
                Some(reader) => fetch_image(reader, &address, &request_key).await,
                None => Err(RemoteError::TransientNetwork),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let Some(viewer) = shell
                    .public_view
                    .as_mut()
                    .filter(|v| v.generation == generation && v.address == address)
                else {
                    return;
                };
                viewer.image_request = None;
                viewer.attempted_images.insert(request_key.clone());
                match result {
                    Err(RemoteError::PermissionRevoked | RemoteError::ReadOnly) => {
                        viewer.editor = None;
                        viewer.image_keys.clear();
                        viewer.visible_images.clear();
                        viewer.outline.clear();
                        viewer.phase = PublicReaderPhase::Unavailable { not_public: true };
                    }
                    result => {
                        if let Some(editor) = &viewer.editor {
                            let bytes = result.ok().flatten().map(|blob| blob.bytes);
                            editor.update(cx, |editor, cx| {
                                editor.set_embedded_image_blobs(
                                    [(request_key, Poll::Ready(bytes))],
                                    cx,
                                );
                            });
                        }
                    }
                }
                cx.notify();
            });
        });
        viewer.image_request = Some((key, task));
    }

    /// Move the accessibility window of the outline by one page. Return `false` at an end.
    pub(crate) fn turn_public_outline(&mut self, forward: bool) -> bool {
        let Some(viewer) = &mut self.public_view else {
            return false;
        };
        let pages = viewer.outline.len().div_ceil(OUTLINE_PAGE);
        let next = if forward {
            viewer.outline_page + 1
        } else {
            viewer.outline_page.wrapping_sub(1)
        };
        if next >= pages {
            return false;
        }
        viewer.outline_page = next;
        true
    }

    /// Close the reader and drop the published document.
    pub fn close_public_doc(&mut self) {
        self.public_generation = self.public_generation.wrapping_add(1);
        self.public_view = None;
    }
}

async fn load_published(
    reader: &mut (dyn PublicDocReader + Send),
    address: &PublicDocAddress,
) -> Result<LoadedDoc, RemoteError> {
    let bundle = reader.fetch_public_doc(address).await?;
    if &bundle.address != address {
        return Err(RemoteError::Protocol(
            "The public document address does not match.".into(),
        ));
    }
    let contents = page_contents(&bundle)?;
    Ok(LoadedDoc {
        bundle,
        page_title: contents.title,
        outline: contents.outline,
        image_keys: contents.images,
    })
}

async fn fetch_image(
    reader: &mut (dyn PublicDocReader + Send),
    address: &PublicDocAddress,
    key: &str,
) -> Result<Option<PublicDocBlob>, RemoteError> {
    match reader.fetch_public_blob(address, key).await {
        Ok(blob) => Ok(Some(blob)),
        // A missing blob and an unpublished document can both return 404.
        Err(RemoteError::PermissionRevoked) => reader.head_public_doc(address).await.map(|_| None),
        Err(error) => Err(error),
    }
}
