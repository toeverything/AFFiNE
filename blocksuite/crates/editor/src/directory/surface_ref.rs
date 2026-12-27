//! The document that holds the whiteboard element of an `affine:surface-ref`
//! (`surface-ref-block.ts` `findReferencedModel`).

use std::{ops::Deref, sync::Arc};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, PageSnapshot, SurfaceElement, SurfaceElementKind,
};

use super::WorkspaceDocDirectory;
use crate::surface::surface_ref_icon;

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

/// Kind of live whiteboard target resolved from a `SurfaceRef` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceRefTargetKind {
    Frame,
    Group,
    Mindmap,
    OtherBlock,
    OtherElement,
}

/// Single-source icon and trimmed title metadata for a live `SurfaceRef` target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceRefTargetInfo {
    pub kind: SurfaceRefTargetKind,
    pub icon: &'static str,
    pub title: Option<String>,
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub(crate) fn surface_element_target_info(
    target: &SurfaceElement,
    elements: &[SurfaceElement],
) -> SurfaceRefTargetInfo {
    match &target.kind {
        SurfaceElementKind::Group { title, .. } => SurfaceRefTargetInfo {
            kind: SurfaceRefTargetKind::Group,
            icon: surface_ref_icon("group").name,
            title: non_empty_trimmed(&title.plain),
        },
        SurfaceElementKind::Mindmap(mindmap) => {
            let root_title = mindmap
                .nodes
                .iter()
                .find(|(_, detail)| detail.parent.is_none())
                .and_then(|(id, _)| elements.iter().find(|e| &e.id == id))
                .and_then(|e| match &e.kind {
                    SurfaceElementKind::Shape(shape) => non_empty_trimmed(&shape.text.plain),
                    _ => None,
                });
            SurfaceRefTargetInfo {
                kind: SurfaceRefTargetKind::Mindmap,
                icon: surface_ref_icon("mindmap").name,
                title: root_title,
            }
        }
        _ => SurfaceRefTargetInfo {
            kind: SurfaceRefTargetKind::OtherElement,
            icon: surface_ref_icon("").name,
            title: None,
        },
    }
}

/// Resolve the kind, icon name, and trimmed title of a live `SurfaceRef` target in `snapshot`.
/// Returns `None` when `reference` does not point to any live block or surface element.
pub fn surface_ref_target_info(
    snapshot: &PageSnapshot,
    reference: &str,
) -> Option<SurfaceRefTargetInfo> {
    Some(match surface_ref_target(snapshot, reference)? {
        SurfaceRefTarget::Block(node) => match &node.content {
            BlockContent::Frame { title, .. } => SurfaceRefTargetInfo {
                kind: SurfaceRefTargetKind::Frame,
                icon: surface_ref_icon("affine:frame").name,
                title: non_empty_trimmed(&title.plain),
            },
            _ => SurfaceRefTargetInfo {
                kind: SurfaceRefTargetKind::OtherBlock,
                icon: surface_ref_icon("").name,
                title: None,
            },
        },
        SurfaceRefTarget::Element(target, elements) => {
            surface_element_target_info(target, elements)
        }
    })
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
