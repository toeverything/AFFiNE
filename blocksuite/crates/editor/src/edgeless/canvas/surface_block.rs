use std::rc::Rc;

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use serde_json::Value as JsonValue;

use crate::{
    block_flow::{CAPTION_GAP, FlowBlock, FlowLayout},
    edgeless::{
        CanvasCardScale, PreparedSurfaceCard, SurfaceCardPrepareContext,
        surface_card::SurfaceCardCacheKey,
    },
    theme::Palette,
};

use super::{
    CachedNoteFlow, EdgelessCanvasState, EdgelessRenderInput, WorldRect,
    is_registered_surface_card, parse_xywh, prop_f32, rotated_bounds,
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

/// Body payload for a [`PaintSurfaceBlock`]: either a built-in `BlockFlow` card/embed or a
/// registered custom [`PreparedSurfaceCard`].
pub(in crate::edgeless) enum SurfaceBlockBody {
    Flow {
        layout: Rc<FlowLayout>,
        synced_doc: Option<SyncedDocCard>,
    },
    Card(Rc<PreparedSurfaceCard>),
}

impl SurfaceBlockBody {
    pub(in crate::edgeless) fn clone_body(&self) -> Self {
        match self {
            Self::Flow { layout, synced_doc } => Self::Flow {
                layout: Rc::clone(layout),
                synced_doc: synced_doc.as_ref().map(|c| SyncedDocCard { ..*c }),
            },
            Self::Card(card) => Self::Card(Rc::clone(card)),
        }
    }
}

/// Resolved surface-parented block (`image`, `embed-linked-doc`, `embed-synced-doc`,
/// `ExternalEmbed`, or registered custom surface card) with its cached body and rotation/scale.
pub(in crate::edgeless) struct PaintSurfaceBlock {
    pub(in crate::edgeless) world_aabb: WorldRect,
    pub(in crate::edgeless) id: String,
    pub(in crate::edgeless) index: String,
    pub(in crate::edgeless) rect: WorldRect,
    pub(in crate::edgeless) scale: f32,
    pub(in crate::edgeless) rotate_deg: f32,
    pub(in crate::edgeless) body: SurfaceBlockBody,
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
    live_override: Option<(WorldRect, Option<f32>, Option<f32>)>,
    window: &ui::Window,
) -> Option<PaintSurfaceBlock> {
    let xywh = child.props.get("prop:xywh").and_then(JsonValue::as_str)?;
    let mut rect = parse_xywh(xywh)?;
    if is_registered_surface_card(child, &state.surface_cards)
        && let Some(renderer) = state.surface_cards.get(&child.flavour).cloned()
    {
        let mut scale = prop_f32(child, "prop:scale", 1.0).clamp(0.1, 10.0);
        let mut rotate_deg = if renderer.rotatable() {
            prop_f32(child, "prop:rotate", 0.0)
        } else {
            0.0
        };
        if let Some((ov_rect, ov_rot, ov_scale)) = live_override {
            rect = ov_rect;
            if let Some(s) = ov_scale
                && s.is_finite()
                && s > 0.0
            {
                scale = s;
            }
            if renderer.rotatable()
                && let Some(r) = ov_rot
            {
                rotate_deg = r;
            }
        }
        if !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || !scale.is_finite()
            || scale <= 0.0
        {
            return None;
        }
        let logical_w = (rect.w / scale).max(1.0);
        let logical_h = (rect.h / scale).max(1.0);
        let key = SurfaceCardCacheKey {
            registry_gen: state.surface_cards.generation(),
            renderer_rev: renderer.revision(),
            doc_rev: input.doc_rev,
            logical_w_bits: logical_w.to_bits(),
            logical_h_bits: logical_h.to_bits(),
            scale_bits: scale.to_bits(),
            theme: input.theme,
            env_rev: input.env_rev,
            font_cache_key: window.text_system().font_cache_key(),
            scale_factor_bits: window.scale_factor().to_bits(),
            direction: input.direction,
            locale: input.locale,
            readonly: state.surface_cards_readonly,
        };
        let card = match state.surface_card_cache.get(&child.id) {
            Some((cached_key, cached_card)) if *cached_key == key => Rc::clone(cached_card),
            _ => {
                let ctx = SurfaceCardPrepareContext {
                    block: child,
                    logical_width: logical_w,
                    logical_height: logical_h,
                    scale,
                    theme: input.theme,
                    palette: input.palette,
                    direction: input.direction,
                    locale: input.locale,
                    readonly: state.surface_cards_readonly,
                };
                let prepared = Rc::new(renderer.prepare(&ctx, window));
                state
                    .surface_card_cache
                    .insert(child.id.clone(), (key, Rc::clone(&prepared)));
                prepared
            }
        };
        let index = child
            .props
            .get("prop:index")
            .and_then(JsonValue::as_str)
            .unwrap_or("a0")
            .to_string();
        return Some(PaintSurfaceBlock {
            world_aabb: rotated_bounds(rect, rotate_deg),
            id: child.id.clone(),
            index,
            rect,
            scale,
            rotate_deg,
            body: SurfaceBlockBody::Card(card),
        });
    }
    let card_scale = CanvasCardScale::for_block(child);
    let mut scale = card_scale
        .and_then(CanvasCardScale::stored_render_scale)
        .unwrap_or_else(|| prop_f32(child, "prop:scale", 1.0).clamp(0.1, 10.0));
    let mut rotate_deg = prop_f32(child, "prop:rotate", 0.0);
    let mut synced_doc = SyncedDocCard::for_block(child, input.palette);
    if let Some((ov_rect, ov_rot, _)) = live_override {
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
    if let Some(CanvasCardScale::Style { height, .. }) = card_scale {
        scale = rect.h / height;
    }
    if scale <= 0.0 || !scale.is_finite() {
        return None;
    }
    let padding = synced_doc
        .as_ref()
        .map_or(0.0, |_| SyncedDocCard::BODY_PADDING);
    let inner_width = (rect.w / scale - 2.0 * padding).max(60.0);
    let key = super::NoteLayoutKey::from_input(input, inner_width, scale, window);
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
                .or_insert_with(|| {
                    CachedNoteFlow::empty(
                        inner_width,
                        input.theme,
                        input.direction.is_rtl(),
                        input.form_factor,
                        input.direction,
                    )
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
    if card_scale.is_none()
        && synced_doc.is_none()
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
        body: SurfaceBlockBody::Flow { layout, synced_doc },
    })
}
