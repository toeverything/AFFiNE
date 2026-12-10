//! The document that holds the whiteboard element of an `affine:surface-ref`
//! (`surface-ref-block.ts` `findReferencedModel`).

use std::{ops::Deref, sync::Arc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElement};

use super::WorkspaceDocDirectory;

/// The document that holds the whiteboard element of an `affine:surface-ref`.
pub enum SurfaceRefOwner<'a> {
    /// The document of the reference block.
    Local(&'a PageSnapshot),
    /// Another document of the workspace.
    Linked(Arc<PageSnapshot>),
}

impl Deref for SurfaceRefOwner<'_> {
    type Target = PageSnapshot;

    fn deref(&self) -> &PageSnapshot {
        match self {
            Self::Local(snapshot) => snapshot,
            Self::Linked(snapshot) => snapshot,
        }
    }
}

pub(crate) enum SurfaceRefTarget<'a> {
    Block(&'a BlockNode),
    Element(&'a SurfaceElement, &'a [SurfaceElement]),
}

/// Find the referenced graphic model, including surface elements hidden on the canvas.
pub(crate) fn surface_ref_target<'a>(
    snapshot: &'a PageSnapshot,
    reference: &str,
) -> Option<SurfaceRefTarget<'a>> {
    if reference.is_empty() {
        return None;
    }
    snapshot.root.as_ref()?.walk().find_map(|node| {
        if let BlockContent::Surface { elements, .. } = &node.content {
            return elements
                .iter()
                .find(|element| element.id == reference)
                .map(|element| SurfaceRefTarget::Element(element, elements));
        }
        if node.id != reference {
            return None;
        }
        let has_xywh = match &node.content {
            BlockContent::Frame { xywh, .. }
            | BlockContent::EdgelessText { xywh }
            | BlockContent::Note { xywh, .. } => !xywh.is_empty(),
            BlockContent::Image { .. }
            | BlockContent::Attachment { .. }
            | BlockContent::Bookmark { .. }
            | BlockContent::Latex { .. }
            | BlockContent::EmbedLinkedDoc { .. }
            | BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::ExternalEmbed { .. } => node
                .props
                .get("prop:xywh")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|xywh| !xywh.is_empty()),
            _ => false,
        };
        has_xywh.then_some(SurfaceRefTarget::Block(node))
    })
}

/// The document that holds `reference`: `snapshot` first, then the other documents of
/// `directory` in their order. `None` when no document has it.
pub fn surface_ref_owner<'a>(
    snapshot: &'a PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
) -> Option<SurfaceRefOwner<'a>> {
    if surface_ref_target(snapshot, reference).is_some() {
        return Some(SurfaceRefOwner::Local(snapshot));
    }
    let directory = directory?;
    directory
        .snapshot_doc_ids()
        .into_iter()
        .filter(|id| id.as_str() != snapshot.doc_id)
        .filter_map(|id| directory.doc_snapshot(&id))
        .find(|owner| surface_ref_target(owner, reference).is_some())
        .map(SurfaceRefOwner::Linked)
}

/// The other document that holds the element of the surface reference block `block_id` of
/// `snapshot`. `None` when that block is no surface reference or `snapshot` holds the element.
pub fn linked_surface_ref_owner(
    snapshot: &PageSnapshot,
    directory: &dyn WorkspaceDocDirectory,
    block_id: &str,
) -> Option<Arc<PageSnapshot>> {
    let BlockContent::SurfaceRef { reference, .. } = &snapshot.block(block_id)?.content else {
        return None;
    };
    match surface_ref_owner(snapshot, Some(directory), reference)? {
        SurfaceRefOwner::Linked(owner) => Some(owner),
        SurfaceRefOwner::Local(_) => None,
    }
}
