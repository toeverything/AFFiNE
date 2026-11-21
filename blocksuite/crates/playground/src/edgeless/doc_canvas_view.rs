//! The card that a document gets on the canvas (BlockSuite `0.27.5` editor setting
//! `docCanvasPreferView`). A `Card view` or `Embed view` switch of a document card on the canvas
//! sets it, and a document that a host drops on empty canvas or that the link picker inserts
//! gets a card of this view.

use blocksuite_playground_doc::schema::BlockSpec;
use ui::{App, Context};

use crate::{
    PlaygroundView,
    block_flow::{EMBED_CARD_SYNCED_DOC, EMBED_CARD_VERTICAL},
};

/// The card view of a document on the canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocCanvasView {
    /// A `vertical` `affine:embed-linked-doc` card.
    Linked,
    /// An `affine:embed-synced-doc` card, the BlockSuite default.
    #[default]
    Synced,
}

/// Host callback that stores the [`DocCanvasView`] that a view switch on the canvas set.
pub type DocCanvasViewFn = Box<dyn Fn(DocCanvasView, &mut App)>;

impl DocCanvasView {
    /// The value that the editor setting stores: the flavour of the card.
    pub const fn flavour(self) -> &'static str {
        match self {
            Self::Linked => "affine:embed-linked-doc",
            Self::Synced => "affine:embed-synced-doc",
        }
    }

    pub fn from_flavour(raw: &str) -> Option<Self> {
        match raw {
            "affine:embed-linked-doc" => Some(Self::Linked),
            "affine:embed-synced-doc" => Some(Self::Synced),
            _ => None,
        }
    }

    /// The card of document `doc_id` and its frame size, as `DNDAPIExtension.fromEntity`,
    /// `insertEmbedCard`, `convertToCard`, and `convertToEmbed` write it: a `vertical` 364 × 390
    /// linked card or an 800 × 455 synced card.
    pub(crate) fn card(self, doc_id: &str) -> (BlockSpec, (f32, f32)) {
        let page_id = doc_id.to_owned();
        let caption = String::new();
        match self {
            Self::Linked => (
                BlockSpec::EmbedLinkedDoc {
                    page_id,
                    style: "vertical".into(),
                    caption,
                },
                EMBED_CARD_VERTICAL,
            ),
            Self::Synced => (
                BlockSpec::EmbedSyncedDoc { page_id, caption },
                EMBED_CARD_SYNCED_DOC,
            ),
        }
    }
}

impl PlaygroundView {
    pub fn doc_canvas_view(&self) -> DocCanvasView {
        self.edgeless_runtime.doc_canvas_view
    }

    /// Set the canvas card view from the host settings. The change callback does not run.
    pub fn set_doc_canvas_view(&mut self, view: DocCanvasView) {
        self.edgeless_runtime.doc_canvas_view = view;
    }

    /// Set the callback that a view switch of a document card on the canvas calls.
    pub fn set_on_doc_canvas_view_change(&mut self, callback: Option<DocCanvasViewFn>) {
        self.edgeless_runtime.on_doc_canvas_view_change = callback;
    }

    /// Keep `view` for the next document cards on the canvas and tell the host.
    pub(super) fn prefer_doc_canvas_view(&mut self, view: DocCanvasView, cx: &mut Context<Self>) {
        self.edgeless_runtime.doc_canvas_view = view;
        if let Some(callback) = &self.edgeless_runtime.on_doc_canvas_view_change {
            callback(view, cx);
        }
    }
}
