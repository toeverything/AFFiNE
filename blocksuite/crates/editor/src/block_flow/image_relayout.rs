use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, TextAlign as BlockAlign};
use ui::Window;

use super::{
    BlockBody, BlockFlow, FlowBlock, FlowInput, FlowKind, FlowLayout, FlowPass, FlowStats,
};

fn collect_image_targets<'a>(
    nodes: &'a [BlockNode],
    list_depth: usize,
    inherited_align: BlockAlign,
    dirty_ids: &BTreeSet<String>,
    out: &mut HashMap<&'a str, (&'a BlockNode, usize, BlockAlign)>,
) {
    for node in nodes {
        if node.is_edgeless_only() {
            continue;
        }
        let align = match &node.content {
            BlockContent::Paragraph { text_align, .. } | BlockContent::List { text_align, .. } => {
                text_align.unwrap_or(inherited_align)
            }
            _ => inherited_align,
        };
        if dirty_ids.contains(&node.id) {
            out.insert(node.id.as_str(), (node, list_depth, align));
        }
        if !node.children.is_empty() {
            let child_depth = match &node.content {
                BlockContent::List { .. } => list_depth + 1,
                _ => 0,
            };
            collect_image_targets(&node.children, child_depth, align, dirty_ids, out);
        }
    }
}

impl BlockFlow {
    /// Incrementally re-lay out only the Page-visible `affine:image` blocks named in `dirty_ids`
    /// over `prev`, updating downstream block `y` offsets only when an image height changes.
    ///
    /// Returns `None` if any target block cannot be patched linearly (caller falls back to
    /// [`Self::layout_changed`]).
    pub fn relayout_image_blocks(
        &mut self,
        prev: &FlowLayout,
        input: &FlowInput<'_>,
        dirty_ids: &BTreeSet<String>,
        window: &Window,
    ) -> Option<FlowLayout> {
        if dirty_ids.is_empty() {
            return Some(FlowLayout {
                blocks: prev.blocks.clone(),
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused: prev.blocks.len(),
                },
            });
        }

        let root = input.snapshot.root.as_ref()?;
        let default_align = input.start_align();
        let mut targets: HashMap<&str, (&BlockNode, usize, BlockAlign)> =
            HashMap::with_capacity(dirty_ids.len());
        for child in &root.children {
            if child.is_edgeless_only() {
                continue;
            }
            match &child.content {
                BlockContent::Note { hidden: true, .. } => continue,
                BlockContent::Note { .. } => collect_image_targets(
                    &child.children,
                    0,
                    default_align,
                    dirty_ids,
                    &mut targets,
                ),
                _ => collect_image_targets(
                    std::slice::from_ref(child),
                    0,
                    default_align,
                    dirty_ids,
                    &mut targets,
                ),
            }
        }

        let mut pass = FlowPass {
            dirty: Some(dirty_ids),
            input,
            palette: input.theme.palette(),
            window,
            direction: input.direction,
            previous: HashMap::new(),
            next: HashMap::new(),
            database_state: &self.database_state,
            database_hits: HashMap::new(),
            database_accessibility: HashMap::new(),
            database_authoring_hits: HashMap::new(),
            database_popover_anchors: HashMap::new(),
            database_active_cells: HashMap::new(),
            database_overflow_tabs: HashMap::new(),
            database_view_tabs_max_scroll: HashMap::new(),
            code_preview_blocks: &self.code_preview_blocks,
            local_collapsed: &self.local_collapsed,
            local_expanded: &self.local_expanded,
            focused_table_block: self.focused_table_block.as_deref(),
            embed_states: &self.embed_states,
            embeds_shielded: self.embeds_shielded,
            text_color_override: self.text_color_override,
            container_text_style: &self.container_text_style,
            image_resize_preview: self
                .image_resize_preview
                .as_ref()
                .map(|(id, w, h)| (id.as_str(), *w, *h)),
            caption_draft: self.caption_draft.as_ref(),
            blocks: Vec::new(),
            stats: FlowStats::default(),
            y: 0.0,
            pending_margin: None,
            embed_depth: 0,
            visited_embeds: BTreeSet::new(),
        };

        let mut seen_visible = BTreeSet::new();
        let mut updates: Vec<(usize, Rc<BlockBody>, f32)> = Vec::new();
        for (idx, block) in prev.blocks.iter().enumerate() {
            if !dirty_ids.contains(&block.block_id) {
                continue;
            }
            if block.body.kind != FlowKind::Image {
                return None;
            }
            let &(node, list_depth, align) = targets.get(block.block_id.as_str())?;
            let BlockContent::Image {
                source_id,
                width: img_w,
                height: img_h,
                caption,
                text_align,
            } = &node.content
            else {
                return None;
            };
            seen_visible.insert(block.block_id.as_str());
            let width = block.body.width;
            let fp = pass.node_fingerprint_hash(node, width, list_depth, align);
            let new_body = Rc::new(pass.image_body(
                &node.id,
                source_id,
                *img_w,
                *img_h,
                *text_align,
                caption,
                width,
            ));
            let delta_h = new_body.height - block.body.height;
            self.bodies
                .insert(block.block_id.clone(), (fp, new_body.clone()));
            updates.push((idx, new_body, delta_h));
        }

        // Hidden blocks (collapsed under a heading/toggle) are not in `prev.blocks`; drop any
        // cached body so expanding later lays them out with the updated image slot.
        for id in dirty_ids {
            if !seen_visible.contains(id.as_str()) {
                self.bodies.remove(id);
            }
        }

        let laid_out = updates.len();
        let reused = prev.blocks.len().saturating_sub(laid_out);
        let mut blocks: Vec<FlowBlock> = prev.blocks.clone();
        if updates.is_empty() {
            return Some(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats {
                    laid_out: 0,
                    reused,
                },
            });
        }

        let any_height_changed = updates.iter().any(|(_, _, dh)| *dh != 0.0);
        if !any_height_changed {
            for (idx, new_body, _) in updates {
                blocks[idx].body = new_body;
            }
            return Some(FlowLayout {
                blocks,
                width: prev.width,
                height: prev.height,
                direction: prev.direction,
                stats: FlowStats { laid_out, reused },
            });
        }

        let first_idx = updates[0].0;
        let mut acc_dy = 0.0_f32;
        let mut update_cursor = 0usize;
        for (idx, block) in blocks.iter_mut().enumerate().skip(first_idx) {
            block.y += acc_dy;
            if let Some((target_idx, new_body, delta_h)) = updates.get(update_cursor)
                && *target_idx == idx
            {
                block.body = Rc::clone(new_body);
                acc_dy += *delta_h;
                update_cursor += 1;
            }
        }

        Some(FlowLayout {
            blocks,
            width: prev.width,
            height: prev.height + acc_dy,
            direction: prev.direction,
            stats: FlowStats { laid_out, reused },
        })
    }
}
