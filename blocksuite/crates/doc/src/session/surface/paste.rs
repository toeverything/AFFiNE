use y_octo::{Any, SessionCommit, SessionValue, TypePath, TypeTarget};

use crate::{DocError, DocResult, schema::BlockSpec};

use super::{PageDocSession, SelectionSnapshot};

/// Target parent container for a top-level block pasted into an Edgeless page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PasteParent {
    /// Infer parent container from the block's `sys:flavour` schema.
    #[default]
    AutoBySchema,
    /// Attach directly under the root `affine:page` block.
    Page,
    /// Attach directly under the page's `affine:surface` block (creating one if absent).
    Surface,
}

/// Recursive block subtree prepared for atomic Edgeless paste into `blocks`.
#[derive(Clone)]
pub struct PastedBlockNode {
    pub id: String,
    pub entries: Vec<(String, SessionValue)>,
    pub children: Vec<PastedBlockNode>,
}

/// Top-level pasted block subtree paired with its validated parent container.
#[derive(Clone)]
pub struct PasteRoot {
    pub node: PastedBlockNode,
    pub parent: PasteParent,
}

impl PasteRoot {
    pub fn auto(node: PastedBlockNode) -> Self {
        Self {
            node,
            parent: PasteParent::AutoBySchema,
        }
    }

    pub fn surface(node: PastedBlockNode) -> Self {
        Self {
            node,
            parent: PasteParent::Surface,
        }
    }
}

fn is_surface_parented_flavour(flavour: &str) -> bool {
    matches!(
        flavour,
        "affine:frame"
            | "affine:edgeless-text"
            | "affine:image"
            | "affine:attachment"
            | "affine:bookmark"
            | "affine:embed-linked-doc"
            | "affine:embed-synced-doc"
            | "affine:embed-youtube"
            | "affine:embed-figma"
            | "affine:embed-github"
            | "affine:embed-loom"
            | "affine:embed-iframe"
            | "affine:embed-html"
            | "affine:embed-web"
    )
}

fn resolves_under_surface(root: &PasteRoot) -> bool {
    match root.parent {
        PasteParent::Surface => true,
        PasteParent::Page => false,
        PasteParent::AutoBySchema => root.node.entries.iter().any(|(k, v)| {
            k == "sys:flavour"
                && matches!(
                    v,
                    SessionValue::Any(Any::String(f)) if is_surface_parented_flavour(f)
                )
        }),
    }
}

fn write_pasted_block_subtree(
    page: &mut PageDocSession,
    blocks_target: &TypeTarget,
    node: PastedBlockNode,
) -> DocResult<String> {
    let mut child_ids = Vec::with_capacity(node.children.len());
    for child in node.children {
        let cid = write_pasted_block_subtree(page, blocks_target, child)?;
        child_ids.push(SessionValue::Any(Any::String(cid)));
    }
    let mut entries = node.entries;
    if let Some((_, val)) = entries.iter_mut().find(|(k, _)| k == "sys:children") {
        *val = SessionValue::Array(child_ids);
    } else {
        entries.push(("sys:children".to_string(), SessionValue::Array(child_ids)));
    }
    page.session
        .map_set(blocks_target, node.id.clone(), SessionValue::Map(entries))?;
    Ok(node.id)
}

impl PageDocSession {
    /// Paste surface elements and/or standalone block trees into the page inside a **single**
    /// atomic `structural_edit` transaction, returning one `SessionCommit` (one undo step, one
    /// room sync update).
    ///
    /// Compatibility wrapper over [`Self::paste_edgeless_batch_with_parents`] using
    /// [`PasteParent::AutoBySchema`] for every block.
    #[allow(clippy::type_complexity)]
    pub fn paste_edgeless_batch(
        &mut self,
        surface_elements: Vec<(String, Vec<(String, SessionValue)>)>,
        new_surface_id: Option<String>,
        note_blocks: Vec<PastedBlockNode>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let blocks = note_blocks.into_iter().map(PasteRoot::auto).collect();
        self.paste_edgeless_batch_with_parents(surface_elements, new_surface_id, blocks, now_ms)
    }

    /// Paste surface elements and/or top-level block subtrees with explicit parent placement
    /// inside a **single** atomic `structural_edit` transaction.
    ///
    /// Creates a v5 `affine:surface` inside the same transaction when `surface_elements` is
    /// non-empty or any block resolves under `affine:surface` and the page does not already have
    /// one.
    #[allow(clippy::type_complexity)]
    pub fn paste_edgeless_batch_with_parents(
        &mut self,
        surface_elements: Vec<(String, Vec<(String, SessionValue)>)>,
        new_surface_id: Option<String>,
        blocks: Vec<PasteRoot>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if surface_elements.is_empty() && blocks.is_empty() {
            return Ok(None);
        }
        let snapshot = self.read_page_snapshot()?;
        let root = snapshot
            .root
            .as_ref()
            .ok_or_else(|| DocError::InvalidState("page has no root block".into()))?;
        let root_id = root.id.clone();
        let existing_surface_id = root
            .children
            .iter()
            .find(|c| matches!(c.content, crate::read::BlockContent::Surface { .. }))
            .map(|c| c.id.clone());

        self.structural_edit(now_ms, move |page| {
            let blocks_target = TypeTarget::Path(TypePath::root("blocks"));
            let root_children_target =
                TypeTarget::Path(TypePath::root("blocks").key(&root_id).key("sys:children"));
            let has_surface_parented_blocks = blocks.iter().any(resolves_under_surface);

            let mut resolved_surface_id = existing_surface_id;
            if (!surface_elements.is_empty() || has_surface_parented_blocks)
                && resolved_surface_id.is_none()
            {
                let sid = new_surface_id.unwrap_or_else(|| format!("surface-{now_ms}"));
                let surface_entries = BlockSpec::Surface.into_yblock_entries(&sid);
                page.session.map_set(
                    &blocks_target,
                    sid.clone(),
                    SessionValue::Map(surface_entries),
                )?;
                let len = page.session.read_array(&root_children_target)?.len() as u64;
                page.session.array_insert(
                    &root_children_target,
                    len,
                    vec![SessionValue::Any(Any::String(sid.clone()))],
                )?;
                resolved_surface_id = Some(sid);
            }

            if !surface_elements.is_empty()
                && let Some(ref surface_id) = resolved_surface_id
            {
                let elements_value_target = TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(surface_id.as_str())
                        .key("prop:elements")
                        .key("value"),
                );
                for (element_id, entries) in surface_elements {
                    page.session.map_set(
                        &elements_value_target,
                        element_id,
                        SessionValue::Map(entries),
                    )?;
                }
            }

            for block in blocks {
                let under_surface = resolves_under_surface(&block);
                let block_id = write_pasted_block_subtree(page, &blocks_target, block.node)?;
                if under_surface && let Some(ref surface_id) = resolved_surface_id {
                    let surface_children_target = TypeTarget::Path(
                        TypePath::root("blocks")
                            .key(surface_id.as_str())
                            .key("sys:children"),
                    );
                    let len = page.session.read_array(&surface_children_target)?.len() as u64;
                    page.session.array_insert(
                        &surface_children_target,
                        len,
                        vec![SessionValue::Any(Any::String(block_id))],
                    )?;
                } else {
                    let len = page.session.read_array(&root_children_target)?.len() as u64;
                    page.session.array_insert(
                        &root_children_target,
                        len,
                        vec![SessionValue::Any(Any::String(block_id))],
                    )?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read::BlockContent, session::PageDocSession};

    fn custom_card_node(id: &str, xywh: &str, index: &str) -> PastedBlockNode {
        PastedBlockNode {
            id: id.to_string(),
            entries: vec![
                ("sys:id".into(), SessionValue::Any(Any::String(id.into()))),
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("custom:surface-card".into())),
                ),
                ("sys:version".into(), SessionValue::Any(Any::Integer(1))),
                ("sys:children".into(), SessionValue::Array(Vec::new())),
                (
                    "prop:xywh".into(),
                    SessionValue::Any(Any::String(xywh.into())),
                ),
                (
                    "prop:index".into(),
                    SessionValue::Any(Any::String(index.into())),
                ),
                (
                    "prop:scale".into(),
                    SessionValue::Any(Any::Float64(1.25.into())),
                ),
                (
                    "prop:label".into(),
                    SessionValue::Any(Any::String("card-meta".into())),
                ),
            ],
            children: Vec::new(),
        }
    }

    #[test]
    fn paste_surface_parent_creates_surface_on_empty_page_and_survives_undo_redo_v1_replica() {
        let mut page = PageDocSession::new("p1", 100).expect("page");
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Empty".into(),
            },
            None,
            None,
            100,
        )
        .expect("root");
        let snap0 = page.read_page_snapshot().expect("snap0");
        assert!(
            snap0
                .root
                .as_ref()
                .expect("root")
                .children
                .iter()
                .all(|c| !matches!(c.content, BlockContent::Surface { .. })),
            "fresh empty page must not have affine:surface yet"
        );

        let commit = page
            .paste_edgeless_batch_with_parents(
                Vec::new(),
                Some("surf-1".into()),
                vec![PasteRoot::surface(custom_card_node(
                    "card-1",
                    "[24,24,300,180]",
                    "a0",
                ))],
                1000,
            )
            .expect("paste ok")
            .expect("commit");
        assert!(!commit.update.is_empty());

        let assert_card_under_surface = |p: &PageDocSession, label: &str| {
            let snap = p.read_page_snapshot().expect("snap");
            let root = snap.root.as_ref().expect("root");
            assert!(
                root.children.iter().all(|c| c.id != "card-1"),
                "{label}: card must not be a direct child of affine:page"
            );
            let surface = root
                .children
                .iter()
                .find(|c| matches!(c.content, BlockContent::Surface { .. }))
                .expect("surface created");
            assert_eq!(surface.id, "surf-1");
            assert_eq!(surface.version, Some(5));
            let card = surface
                .children
                .iter()
                .find(|c| c.id == "card-1")
                .expect("card under surface");
            assert_eq!(card.flavour, "custom:surface-card");
            assert_eq!(
                card.props.get("prop:xywh").and_then(|v| v.as_str()),
                Some("[24,24,300,180]")
            );
            assert_eq!(
                card.props.get("prop:index").and_then(|v| v.as_str()),
                Some("a0")
            );
            assert_eq!(
                card.props.get("prop:scale").and_then(|v| v.as_f64()),
                Some(1.25)
            );
            assert_eq!(
                card.props.get("prop:label").and_then(|v| v.as_str()),
                Some("card-meta")
            );
        };

        assert_card_under_surface(&page, "initial paste");

        // 1-step Undo removes both created surface and card.
        assert!(page.undo().expect("undo").is_some());
        let after_undo = page.read_page_snapshot().expect("after undo");
        assert!(
            after_undo
                .root
                .as_ref()
                .expect("root")
                .children
                .iter()
                .all(|c| c.id != "surf-1" && c.id != "card-1"),
            "single undo must revert created surface and card"
        );

        // 1-step Redo restores surface and card losslessly.
        assert!(page.redo().expect("redo").is_some());
        assert_card_under_surface(&page, "after redo");

        // V1 replica round-trip is 100% lossless.
        let update_v1 = page.encode_update_v1().expect("encode v1");
        let mut replica = PageDocSession::new("p1", 200).expect("replica");
        replica
            .apply_remote_update_v1(&update_v1)
            .expect("apply v1");
        assert_card_under_surface(&replica, "v1 replica");
    }
}
