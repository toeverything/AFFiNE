use std::rc::Rc;

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use serde_json::Value as JsonValue;

use crate::{
    block_flow::{BlockFlow, CAPTION_GAP, FlowBlock, FlowLayout},
    theme::Palette,
};

use super::{
    CachedNoteFlow, EdgelessCanvasState, EdgelessRenderInput, WorldRect, parse_xywh, prop_f32,
    rotated_bounds,
};

pub const EMBED_SYNCED_HEADER_HEIGHT: f32 = 48.0;

pub fn embed_synced_pre_fold_height(node: &BlockNode) -> Option<f64> {
    node.props
        .get("prop:preFoldHeight")
        .and_then(JsonValue::as_f64)
        .filter(|height| height.is_finite() && *height > 0.0)
}

pub(in crate::edgeless) struct SyncedDocCard {
    pub(in crate::edgeless) folded: bool,
    pub(in crate::edgeless) background: ui::Hsla,
    pub(in crate::edgeless) border: ui::Hsla,
}

impl SyncedDocCard {
    pub(in crate::edgeless) const BODY_PADDING: f32 = 24.0;

    fn for_block(node: &BlockNode, palette: &Palette) -> Option<Self> {
        matches!(node.content, BlockContent::EmbedSyncedDoc { .. }).then(|| Self {
            folded: embed_synced_pre_fold_height(node).is_some(),
            background: palette
                .theme
                .css_var("--affine-v2-layer-background-linkedDocOnEdgeless")
                .unwrap_or(palette.panel),
            border: palette
                .theme
                .css_var("--affine-v2-layer-insideBorder-border")
                .unwrap_or(palette.border),
        })
    }
}

/// Resolved surface-parented block (`image`, `embed-linked-doc`, `embed-synced-doc`,
/// `ExternalEmbed`) with its cached `FlowLayout` and rotation/scale.
pub(in crate::edgeless) struct PaintSurfaceBlock {
    pub(in crate::edgeless) world_aabb: WorldRect,
    pub(in crate::edgeless) id: String,
    pub(in crate::edgeless) index: String,
    pub(in crate::edgeless) rect: WorldRect,
    pub(in crate::edgeless) scale: f32,
    pub(in crate::edgeless) rotate_deg: f32,
    pub(in crate::edgeless) layout: Rc<FlowLayout>,
    pub(in crate::edgeless) synced_doc: Option<SyncedDocCard>,
}

/// Unscaled vertical shift that moves `block`'s caption slot from its flow position to
/// [`CAPTION_GAP`] below a canvas frame `frame_h` world px tall at `scale`, where BlockSuite
/// draws the caption of a canvas block.
pub fn canvas_caption_shift(block: &FlowBlock, frame_h: f32, scale: f32) -> Option<f32> {
    let slot = block.body.caption_slot.as_ref()?;
    Some(frame_h / scale + CAPTION_GAP - block.y - slot.rect.y)
}

pub(in crate::edgeless) fn prepare_surface_block(
    state: &mut EdgelessCanvasState,
    child: &BlockNode,
    input: &EdgelessRenderInput<'_>,
    live_override: Option<(WorldRect, Option<f32>)>,
    window: &ui::Window,
) -> Option<PaintSurfaceBlock> {
    let xywh = child.props.get("prop:xywh").and_then(JsonValue::as_str)?;
    let mut rect = parse_xywh(xywh)?;
    let scale = prop_f32(child, "prop:scale", 1.0).clamp(0.1, 10.0);
    let mut rotate_deg = prop_f32(child, "prop:rotate", 0.0);
    let mut synced_doc = SyncedDocCard::for_block(child, input.palette);
    if let Some((ov_rect, ov_rot)) = live_override {
        let previous_height = rect.h;
        rect = ov_rect;
        if let Some(card) = &mut synced_doc {
            let header_h = EMBED_SYNCED_HEADER_HEIGHT * scale;
            if rect.h != previous_height {
                card.folded = rect.h <= header_h;
            }
            rect.h = rect.h.max(header_h);
        }
        if let Some(r) = ov_rot {
            rotate_deg = r;
        }
    }
    let padding = synced_doc
        .as_ref()
        .map_or(0.0, |_| SyncedDocCard::BODY_PADDING);
    let inner_width = (rect.w / scale - 2.0 * padding).max(60.0);
    let is_rtl = input.direction.is_rtl();
    let key = (
        input.doc_rev,
        inner_width.to_bits(),
        scale.to_bits(),
        input.theme,
        input.env_rev,
        input.preview_rev,
        input.preedit_nonce,
        is_rtl,
        input.form_factor,
        input.utc_offset_minutes,
    );
    let layout = match state.surface_block_flows.get_mut(&child.id) {
        Some(cached) if cached.key == key => cached.layout.clone(),
        _ => {
            let flow_input = crate::block_flow::FlowInput {
                typography: Default::default(),
                snapshot: input.snapshot,
                width: inner_width,
                theme: input.theme,
                page_titles: input.page_titles,
                images: input.images,
                pdf_previews: input.pdf_previews,
                doc_directory: input.doc_directory,
                equation_draft: None,
                env_rev: input.env_rev,
                direction: input.direction,
                locale: input.locale,
                form_factor: input.form_factor,
                default_code_line_numbers: input.default_code_line_numbers,
                utc_offset_minutes: input.utc_offset_minutes,
                utc_offset_at: input.utc_offset_at,
            };
            let draft = state
                .caption_draft
                .clone()
                .filter(|d| d.block_id == child.id);
            let entry = state
                .surface_block_flows
                .entry(child.id.clone())
                .or_insert_with(|| CachedNoteFlow {
                    flow: BlockFlow::new(),
                    key: (
                        u64::MAX,
                        0,
                        0,
                        input.theme,
                        0,
                        0,
                        0,
                        !is_rtl,
                        input.form_factor,
                        0,
                    ),
                    layout: Rc::new(FlowLayout {
                        blocks: Vec::new(),
                        width: inner_width,
                        height: 0.0,
                        direction: input.direction,
                        stats: Default::default(),
                    }),
                    order_badge: None,
                });
            entry.flow.caption_draft = draft;
            let laid_out =
                entry
                    .flow
                    .layout_nodes(std::slice::from_ref(child), &flow_input, window);
            state.last_frame_relayouts += laid_out.stats.laid_out as u64;
            let rc = Rc::new(laid_out);
            entry.key = key;
            entry.layout = rc.clone();
            rc
        }
    };
    // Content taller than the frame grows it; the caption stays outside, below the frame.
    if synced_doc.is_none()
        && !matches!(child.content, BlockContent::Image { .. })
        && let Some(block) = layout.blocks.first()
    {
        rect.h = rect.h.max(block.body.content_height() * scale);
    }
    let index = child
        .props
        .get("prop:index")
        .and_then(JsonValue::as_str)
        .unwrap_or("a0")
        .to_string();
    Some(PaintSurfaceBlock {
        world_aabb: rotated_bounds(rect, rotate_deg),
        id: child.id.clone(),
        index,
        rect,
        scale,
        rotate_deg,
        layout,
        synced_doc,
    })
}
