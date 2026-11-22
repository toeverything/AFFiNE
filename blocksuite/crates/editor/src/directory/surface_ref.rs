//! The document that holds the whiteboard element of an `affine:surface-ref`
//! (`surface-ref-block.ts` `findReferencedModel`).

use std::{ops::Deref, sync::Arc};

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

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

/// Whether `snapshot` has the frame or the visible whiteboard element `reference`.
fn holds_target(snapshot: &PageSnapshot, reference: &str) -> bool {
    snapshot.root.as_ref().is_some_and(|root| {
        root.walk().any(|node| match &node.content {
            BlockContent::Frame { .. } => node.id == reference,
            BlockContent::Surface { elements, .. } => {
                elements.iter().any(|e| e.id == reference && !e.hidden)
            }
            _ => false,
        })
    })
}

/// The document that holds `reference`: `snapshot` first, then the other documents of
/// `directory` in their order. `None` when no document has it.
pub fn surface_ref_owner<'a>(
    snapshot: &'a PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
) -> Option<SurfaceRefOwner<'a>> {
    if holds_target(snapshot, reference) {
        return Some(SurfaceRefOwner::Local(snapshot));
    }
    let directory = directory?;
    directory
        .snapshot_doc_ids()
        .into_iter()
        .filter(|id| id.as_str() != snapshot.doc_id)
        .filter_map(|id| directory.doc_snapshot(&id))
        .find(|owner| holds_target(owner, reference))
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
