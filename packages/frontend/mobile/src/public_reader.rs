//! Anonymous reader of published documents. The reader holds a [`PublicDocReader`] port, the
//! address of the document, and its published bytes in memory only. It holds no account
//! scope, credential, workspace session, or SQLite store, and it writes nothing to disk.
//! Closing the reader drops the bytes and the read-only editor.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use affine_client::remote::{
    PublicDocAddress, PublicDocBundle, PublicDocReader, PublicDocViewMode, RemoteError,
};
use affine_store::workspace_db::WorkspaceRootDoc;
use blocksuite_playground_doc::{
    read::BlockContent, schema::ParagraphType, session::WorkspaceSession as DocWorkspace,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState,
};
use ui::{AppContext as _, Context, Entity};
use ui_tokens::ThemeMode;

use crate::MobileShellView;

pub(crate) type SharedPublicReader = Arc<Mutex<Option<Box<dyn PublicDocReader + Send>>>>;

/// Takes the reader out of its slot for one load and puts it back when dropped.
struct ReaderCheckout {
    slot: SharedPublicReader,
    reader: Option<Box<dyn PublicDocReader + Send>>,
}

impl ReaderCheckout {
    fn take(slot: &SharedPublicReader) -> Option<Self> {
        let reader = slot.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(Self {
            slot: Arc::clone(slot),
            reader: Some(reader),
        })
    }
}

impl Drop for ReaderCheckout {
    fn drop(&mut self) {
        if let Some(reader) = self.reader.take() {
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(reader);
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
    /// The reader serves an earlier load. This address loads when it returns.
    waiting: bool,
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

impl PublicDocViewer {
    /// The read-only editor of a loaded document.
    pub fn editor(&self) -> Option<&Entity<PlaygroundView>> {
        self.editor.as_ref()
    }
}

/// What one load brings back: the published document and the images it shows.
struct LoadedDoc {
    bundle: PublicDocBundle,
    page_title: String,
    outline: Vec<OutlineLine>,
    blobs: Vec<(String, Vec<u8>)>,
}

/// The title of the page in the published root document, or the title block of the page.
fn public_title(bundle: &PublicDocBundle, page_title: &str) -> String {
    bundle
        .public_root_update_v1
        .as_deref()
        .and_then(|root| {
            WorkspaceRootDoc::from_update_v1(&bundle.address.workspace_id, 1, root).ok()
        })
        .and_then(|root| root.list_pages().ok())
        .and_then(|pages| pages.into_iter().find(|p| p.id == bundle.address.doc_id))
        .map(|page| page.title)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| page_title.to_string())
}

/// Load the published bytes into an in-memory document of the reader.
fn load_public_doc(doc_state: &mut DocState, loaded: &LoadedDoc, title: &str) {
    let address = &loaded.bundle.address;
    let Ok(mut workspace) = DocWorkspace::new(&address.workspace_id, 1) else {
        return;
    };
    let _ = workspace.create_page(&address.doc_id, title, 1);
    if let Ok(page) = workspace.ensure_page(&address.doc_id) {
        let _ = page.apply_remote_update_v1(&loaded.bundle.doc_update_v1);
    }
    for (key, bytes) in &loaded.blobs {
        doc_state.blobs.insert(key.clone(), Arc::new(bytes.clone()));
    }
    doc_state.workspace = workspace;
}

/// What the published page holds: its image keys, its title block, and its outline.
struct PageContents {
    images: BTreeSet<String>,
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
    page.apply_remote_update_v1(&bundle.doc_update_v1)
        .map_err(invalid)?;
    let snapshot = page.read_page_snapshot().map_err(invalid)?;
    let Some(root) = snapshot.root.as_ref() else {
        return Err(RemoteError::Protocol(
            "the published document has no page".into(),
        ));
    };
    let mut images = BTreeSet::new();
    let mut outline = Vec::new();
    for block in std::iter::once(root)
        .chain(&snapshot.detached)
        .flat_map(|root| root.walk())
    {
        let line = match &block.content {
            BlockContent::Image { source_id, .. } => {
                if !source_id.is_empty() {
                    images.insert(source_id.clone());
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
        self.public_reader = Some(Arc::new(Mutex::new(Some(reader))));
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
        self.public_view = Some(PublicDocViewer {
            address: address.clone(),
            phase: PublicReaderPhase::Loading,
            editor: None,
            outline: Vec::new(),
            outline_page: 0,
            generation,
            waiting: false,
        });
        let Some(slot) = &self.public_reader else {
            self.finish_public_load(generation, Err(RemoteError::TransientNetwork), cx);
            return;
        };
        let Some(mut checkout) = ReaderCheckout::take(slot) else {
            // An earlier load still holds the reader. This address loads when it returns.
            if let Some(viewer) = &mut self.public_view {
                viewer.waiting = true;
            }
            return;
        };
        cx.spawn(async move |view, cx| {
            let result = match checkout.reader.as_deref_mut() {
                Some(reader) => load_published(reader, &address).await,
                None => Err(RemoteError::TransientNetwork),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.finish_public_load(generation, result, cx);
                if let Some(next) = shell
                    .public_view
                    .as_ref()
                    .filter(|v| v.waiting)
                    .map(|v| v.address.clone())
                {
                    shell.open_public_doc(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_public_load(
        &mut self,
        generation: u64,
        result: Result<LoadedDoc, RemoteError>,
        cx: &mut Context<Self>,
    ) {
        let theme = self.state.resolved_theme();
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
        let mode = loaded.bundle.mode;
        let mut options = PlaygroundOptions::for_form_factor(FormFactor::Phone);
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
        let doc_id = loaded.bundle.address.doc_id.clone();
        let editor = cx.new(|cx| {
            let mut pv = PlaygroundView::with_options(options, cx);
            pv.edit_document(cx, |doc_state| load_public_doc(doc_state, &loaded, &title));
            pv.set_active_page_id(&doc_id, cx);
            pv
        });
        viewer.editor = Some(editor);
        viewer.outline = loaded.outline;
        viewer.phase = PublicReaderPhase::Ready { title, mode };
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

/// Read the published document and the images that it shows. A missing image keeps its
/// placeholder.
async fn load_published(
    reader: &mut (dyn PublicDocReader + Send),
    address: &PublicDocAddress,
) -> Result<LoadedDoc, RemoteError> {
    let bundle = reader.fetch_public_doc(address).await?;
    let contents = page_contents(&bundle)?;
    let mut blobs = Vec::new();
    for key in contents.images {
        if let Ok(blob) = reader.fetch_public_blob(address, &key).await {
            blobs.push((key, blob.bytes));
        }
    }
    Ok(LoadedDoc {
        bundle,
        page_title: contents.title,
        outline: contents.outline,
        blobs,
    })
}
