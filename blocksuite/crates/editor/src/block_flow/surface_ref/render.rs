use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElement};

use crate::{
    edgeless::{
        EdgelessTextGeometry, Layers, NOTE_CARD_PADDING, PaintItem, bg_grid_gap, note_collapse,
        note_collapsed_height, note_scale, parse_xywh, resolve_edgeless_color,
    },
    i18n::Key,
    surface::{SurfaceLayout, WorldBounds, surface_ref_icon},
    theme::{IconPaint, hsla},
};

use super::{
    BlockBody, BlockFlow, FlowInput, FlowKind, FlowLayout, FlowPass, FlowRect, Prim,
    ScaledEdgelessTextPrim, ScaledNotePrim, SurfaceRefBoundsEntry, SurfaceRefPassScope,
    collect_frame_relevant_surface_indices, collect_spatial_in_frame, find_surface_target_indices,
    group_member_ids_from_indices, node_at_path, parse_xywh_rect, preview_blocks,
};

const MIN_CARD_HEIGHT: f32 = 96.0;
/// Safety cap against malformed CRDT bounds (e.g. `1 x 100_000`); normal diagrams follow
/// BlockSuite `0.27.5` `surface-ref-block.ts:396` (`aspectRatio: w / h`) without a 560 px clamp.
const MAX_CARD_HEIGHT: f32 = 4096.0;
const FALLBACK_CARD_HEIGHT: f32 = 160.0;
const NON_FRAME_PAD: f32 = 20.0;
const SURFACE_REF_MARGIN: f32 = 10.0;
const CARD_RADIUS: f32 = 8.0;
const INNER_RADIUS: f32 = 7.0;
/// Sentinel stored in `FlowPass::visited_embeds` while laying out a Note inside a `SurfaceRef`
/// preview so nested `affine:surface-ref` blocks stop immediately (`surface-ref-block.ts:137`).
pub(in crate::block_flow) const SURFACE_REF_CYCLE_SENTINEL: &str = "surface-ref-preview";

pub(in crate::block_flow) struct FittedText {
    geometry: EdgelessTextGeometry,
    layout: Rc<FlowLayout>,
}

impl FittedText {
    pub(in crate::block_flow) fn world_bounds(&self) -> WorldBounds {
        let rect = self.geometry.rect;
        WorldBounds {
            xywh: [rect.x.into(), rect.y.into(), rect.w.into(), rect.h.into()],
            rotate: self.geometry.rotate_deg.into(),
        }
    }
}

#[derive(Default)]
struct PreviewLayers<'a> {
    blocks: Vec<(&'a str, Option<Prim>)>,
    surfaces: Vec<Rc<SurfaceLayout>>,
}

impl PreviewLayers<'_> {
    fn push_surface(
        &mut self,
        pass: &FlowPass<'_>,
        root: &BlockNode,
        elements: &[SurfaceElement],
        indices: &[usize],
        bounds: &SurfaceRefBoundsEntry,
    ) {
        if indices.is_empty() {
            return;
        }
        let selected: Vec<_> = indices.iter().map(|&i| elements[i].clone()).collect();
        let mut layout = crate::surface::layout_surface_in_doc(
            Some(root),
            &selected,
            &bounds.external_bounds,
            pass.input.theme,
            pass.window,
        );
        layout.show_group_frames = false;
        self.surfaces.push(Rc::new(layout));
    }

    fn append_to(
        mut self,
        prims: &mut Vec<Prim>,
        root: &BlockNode,
        rect: FlowRect,
        world_origin: (f32, f32),
        scale: f32,
    ) {
        let items = self.blocks.iter().enumerate().map(|(i, (id, prim))| {
            let item = if matches!(prim, Some(Prim::ScaledEdgelessText(_))) {
                PaintItem::Text(i)
            } else {
                PaintItem::Note(i)
            };
            (*id, item)
        });
        let vectors = self.surfaces.iter().enumerate().flat_map(|(l, layout)| {
            layout
                .item_ids()
                .enumerate()
                .map(move |(i, id)| (id, PaintItem::Surface(l, i)))
        });
        for item in Layers::from_root(root).merge(items.chain(vectors)) {
            match item {
                PaintItem::Note(i) | PaintItem::Text(i) => {
                    prims.extend(self.blocks[i].1.take());
                }
                PaintItem::Surface(l, i) => {
                    let layout = &self.surfaces[l];
                    if let Some(Prim::Surface {
                        layout: prev,
                        items,
                        ..
                    }) = prims.last_mut()
                        && Rc::ptr_eq(layout, prev)
                        && items.end == i
                    {
                        items.end += 1;
                    } else {
                        prims.push(Prim::Surface {
                            rect,
                            layout: Rc::clone(layout),
                            items: i..i + 1,
                            world_origin,
                            scale,
                        });
                    }
                }
                PaintItem::Frame(_) | PaintItem::SurfaceBlock(_) => {}
            }
        }
    }
}

fn aspect_card_height(width: f32, target_w: f32, target_h: f32) -> f32 {
    if width.is_finite()
        && width > 0.0
        && target_w.is_finite()
        && target_h.is_finite()
        && target_w > 1.0
        && target_h > 1.0
    {
        let h = (f64::from(width) * (f64::from(target_h) / f64::from(target_w)))
            .round()
            .clamp(f64::from(MIN_CARD_HEIGHT), f64::from(MAX_CARD_HEIGHT)) as f32;
        if h.is_finite() {
            return h;
        }
    }
    FALLBACK_CARD_HEIGHT
}

/// Fit `(target_w, target_h)` inside `viewport` with symmetric inset `pad` (0 for Frame,
/// 20 px for non-Frame targets), returning `(draw_rect, scale, world_origin_at_viewport_tl)`.
fn fit_viewport_bound(
    viewport: FlowRect,
    (tx, ty, tw, th): (f32, f32, f32, f32),
    pad: f32,
) -> Option<(FlowRect, f32, (f32, f32))> {
    if ![
        viewport.x, viewport.y, viewport.w, viewport.h, tx, ty, tw, th, pad,
    ]
    .into_iter()
    .all(f32::is_finite)
        || viewport.w <= 0.0
        || viewport.h <= 0.0
        || tw <= 0.0
        || th <= 0.0
    {
        return None;
    }
    let pad_x = pad.max(0.0).min(viewport.w * 0.25);
    let pad_y = pad.max(0.0).min(viewport.h * 0.25);
    let avail_w = (viewport.w - 2.0 * pad_x).max(1.0);
    let avail_h = (viewport.h - 2.0 * pad_y).max(1.0);
    let scale = (avail_w / tw).min(avail_h / th);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let draw_w = tw * scale;
    let draw_h = th * scale;
    let ox = viewport.x + (viewport.w - draw_w) * 0.5;
    let oy = viewport.y + (viewport.h - draw_h) * 0.5;
    let world_origin = (
        tx - (ox - viewport.x) / scale,
        ty - (oy - viewport.y) / scale,
    );
    if ![
        draw_w,
        draw_h,
        ox,
        oy,
        world_origin.0,
        world_origin.1,
        world_origin.0 * scale,
        world_origin.1 * scale,
    ]
    .into_iter()
    .all(f32::is_finite)
    {
        return None;
    }
    Some((FlowRect::new(ox, oy, draw_w, draw_h), scale, world_origin))
}

fn note_card_inner_size(nw: f32, nh: f32, scale: f32) -> Option<(f32, f32)> {
    if ![nw, nh, scale].into_iter().all(f32::is_finite) || nw <= 0.0 || nh <= 0.0 || scale <= 0.0 {
        return None;
    }
    let inner_w = (nw / scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
    let inner_h = nh / scale - 2.0 * NOTE_CARD_PADDING;
    (inner_w.is_finite() && inner_h.is_finite()).then_some((inner_w, inner_h))
}

impl FlowPass<'_> {
    pub(in crate::block_flow) fn surface_ref_body(
        &mut self,
        surface_ref_block_id: &str,
        reference: &str,
        ref_flavour: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        if self.visited_embeds.contains(SURFACE_REF_CYCLE_SENTINEL) {
            return BlockBody {
                kind: FlowKind::SurfaceRef,
                deleted_embed_card: false,
                width,
                height: 0.0,
                margin_top: 0.0,
                margin_bottom: 0.0,
                plain: ui::SharedString::new_static(""),
                prims: Vec::new(),
                text: None,
                prefix: None,
                code_scroll: None,
                attachment_controls: None,
                table_cells: Default::default(),
                caption_slot: None,
            };
        }

        let input = self.input;
        let cached = SurfaceRefPassScope::with_cache(|cache| {
            cache.resolve(
                input.snapshot,
                input.doc_directory,
                reference,
                surface_ref_block_id,
                Some(self),
            )
        });
        if cached.is_none() {
            let mut body = self.missing_surface_ref_body(ref_flavour, width);
            self.push_caption(surface_ref_block_id, &mut body, caption);
            return body;
        }
        let owner_root = cached
            .as_ref()
            .and_then(|(owner_entry, _, _)| owner_entry.owner_root(input.snapshot));
        let frame_node = cached.as_ref().and_then(|(owner_entry, _, _)| {
            let root = owner_entry.owner_root(input.snapshot)?;
            owner_entry
                .frame_paths
                .get(reference)
                .and_then(|path| node_at_path(root, path))
        });

        // Notes, frames and texts of a group give it bounds of their own.
        let surface_target = if frame_node.is_none() {
            cached.as_ref().and_then(|(owner_entry, _, bounds_entry)| {
                let root = owner_entry.owner_root(input.snapshot)?;
                find_surface_target_indices(root, owner_entry, bounds_entry, reference)
            })
        } else {
            None
        };

        let frame_title = frame_node.and_then(|node| match &node.content {
            BlockContent::Frame { title, .. } if !title.plain.trim().is_empty() => {
                Some(title.plain.trim())
            }
            _ => None,
        });
        let frame_xywh = frame_node.and_then(|node| match &node.content {
            BlockContent::Frame { xywh, .. } => parse_xywh_rect(xywh),
            _ => None,
        });
        let clean_title = frame_title
            .or_else(|| {
                surface_target
                    .as_ref()
                    .map(|(_, t, _, _)| t.text(input.locale))
            })
            .or_else(|| (!caption.trim().is_empty()).then_some(caption.trim()))
            .unwrap_or(Key::EditorSurfaceRefFrame.t(input.locale));

        let card_h = if let Some((_, _, fw, fh)) = frame_xywh
            && fw > 1.0
            && fh > 1.0
        {
            aspect_card_height(width, fw, fh)
        } else if let Some((_, _, (_, _, gw, gh), rel_indices)) = surface_target.as_ref()
            && *gw > 1.0
            && *gh > 1.0
            && !rel_indices.is_empty()
        {
            aspect_card_height(width, *gw, *gh)
        } else {
            FALLBACK_CARD_HEIGHT
        };

        let card_rect = FlowRect::new(0.0, 0.0, width, card_h);
        let viewport_rect =
            FlowRect::new(1.0, 1.0, (width - 2.0).max(1.0), (card_h - 2.0).max(1.0));
        let tokens = self.input.theme.tokens();
        let outline = hsla(
            tokens
                .color("--affine-v2-edgeless-frame-border-default")
                .unwrap_or(tokens.border),
        );

        let mut prims = Vec::new();
        let mut drew_canvas_items = false;

        if let (
            Some((fx, fy, fw, fh)),
            Some(root),
            Some((owner_entry, excluded_spatial_idx, bounds_entry)),
        ) = (frame_xywh, owner_root, cached.as_ref())
            && fx.is_finite()
            && fy.is_finite()
            && fw.is_finite()
            && fh.is_finite()
            && fw > 1.0
            && fh > 1.0
            && let Some((frame_draw_rect, scale, world_origin)) =
                fit_viewport_bound(viewport_rect, (fx, fy, fw, fh), 0.0)
        {
            prims.push(Prim::DotGrid {
                rect: viewport_rect,
                background: self.palette.background,
                dot: self.palette.edgeless_grid,
                gap: bg_grid_gap(scale),
                dot_radius: 1.0,
                radius: INNER_RADIUS,
            });
            if let Some(bg) = frame_node
                .and_then(|node| node.props.get("prop:background"))
                .and_then(|v| resolve_edgeless_color(v, self.input.theme))
                .filter(|c| !c.is_transparent())
            {
                let fills_viewport = (frame_draw_rect.w - viewport_rect.w).abs() < 1.0
                    && (frame_draw_rect.h - viewport_rect.h).abs() < 1.0;
                prims.push(Prim::Quad {
                    rect: frame_draw_rect,
                    fill: Some(bg),
                    border: None,
                    radius: if fills_viewport { INNER_RADIUS } else { 4.0 },
                    dashed: false,
                });
            }
            drew_canvas_items = true;

            let mut layers = PreviewLayers::default();
            let spatial_in_frame =
                collect_spatial_in_frame(&owner_entry.spatial, bounds_entry, (fx, fy, fw, fh));
            self.push_spatial_previews(
                &mut layers,
                owner_entry.owner_snapshot(input.snapshot),
                root,
                bounds_entry,
                &spatial_in_frame,
                *excluded_spatial_idx,
                world_origin,
                scale,
                viewport_rect,
                frame_draw_rect,
            );
            if let Some(fnode) = frame_node {
                for (surf_meta, resolved) in owner_entry
                    .surfaces
                    .iter()
                    .zip(&bounds_entry.resolved_surfaces)
                {
                    let Some(node) = node_at_path(root, &surf_meta.path) else {
                        continue;
                    };
                    if let BlockContent::Surface { elements, .. } = &node.content {
                        let (rel_indices, _) = collect_frame_relevant_surface_indices(
                            fnode,
                            (fx, fy, fw, fh),
                            &spatial_in_frame,
                            elements.as_slice(),
                            resolved,
                            &surf_meta.reverse_parents,
                        );
                        layers.push_surface(self, root, elements, &rel_indices, bounds_entry);
                    }
                }
            }
            layers.append_to(&mut prims, root, viewport_rect, world_origin, scale);
        }

        if !drew_canvas_items
            && let (
                Some((surf_idx, _, (gx, gy, gw, gh), rel_indices)),
                Some(root),
                Some((owner_entry, excluded_spatial_idx, bounds_entry)),
            ) = (surface_target.as_ref(), owner_root, cached.as_ref())
            && gx.is_finite()
            && gy.is_finite()
            && gw.is_finite()
            && gh.is_finite()
            && *gw > 1.0
            && *gh > 1.0
            && !rel_indices.is_empty()
            && let Some(surf_meta) = owner_entry.surfaces.get(*surf_idx)
            && let Some(surf_node) = node_at_path(root, &surf_meta.path)
            && let BlockContent::Surface { elements, .. } = &surf_node.content
            && let Some((_, scale, world_origin)) =
                fit_viewport_bound(viewport_rect, (*gx, *gy, *gw, *gh), NON_FRAME_PAD)
        {
            prims.push(Prim::DotGrid {
                rect: viewport_rect,
                background: self.palette.background,
                dot: self.palette.edgeless_grid,
                gap: bg_grid_gap(scale),
                dot_radius: 1.0,
                radius: INNER_RADIUS,
            });
            let mut layers = PreviewLayers::default();
            self.push_spatial_previews(
                &mut layers,
                owner_entry.owner_snapshot(input.snapshot),
                root,
                bounds_entry,
                &group_member_ids_from_indices(elements.as_slice(), rel_indices),
                *excluded_spatial_idx,
                world_origin,
                scale,
                viewport_rect,
                viewport_rect,
            );
            layers.push_surface(self, root, elements, rel_indices, bounds_entry);
            layers.append_to(&mut prims, root, viewport_rect, world_origin, scale);
            drew_canvas_items = true;
        }

        if !drew_canvas_items {
            prims.push(Prim::DotGrid {
                rect: viewport_rect,
                background: self.palette.background,
                dot: self.palette.edgeless_grid,
                gap: 20.0,
                dot_radius: 1.0,
                radius: INNER_RADIUS,
            });
            let icon = IconPaint::from_def(surface_ref_icon(ref_flavour));
            let icon_size = 24.0;
            prims.push(Prim::Icon {
                rect: FlowRect::new(
                    viewport_rect.x + (viewport_rect.w - icon_size) * 0.5,
                    viewport_rect.y + (viewport_rect.h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon,
                color: self.palette.icon,
            });
        }

        // Paint the outer card border on top so clipped preview content never bleeds over it.
        prims.push(Prim::Quad {
            rect: card_rect,
            fill: None,
            border: Some(outline),
            radius: CARD_RADIUS,
            dashed: false,
        });

        let mut body = BlockBody {
            kind: FlowKind::SurfaceRef,
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: SURFACE_REF_MARGIN,
            margin_bottom: SURFACE_REF_MARGIN,
            plain: ui::SharedString::from(clean_title),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(surface_ref_block_id, &mut body, caption);
        body
    }

    pub(in crate::block_flow) fn fit_surface_ref_texts(
        &self,
        snapshot: &PageSnapshot,
    ) -> HashMap<String, FittedText> {
        let mut texts = HashMap::new();
        if let Some(root) = snapshot.root.as_ref() {
            let mut visited = self.visited_embeds.clone();
            visited.insert(SURFACE_REF_CYCLE_SENTINEL.to_string());
            for node in crate::edgeless::spatial_blocks(root) {
                if let BlockContent::EdgelessText { xywh } = &node.content
                    && let Some(rect) = parse_xywh(xywh)
                {
                    let geometry = EdgelessTextGeometry::new(node, rect);
                    let layout = Rc::new(geometry.layout(
                        &mut BlockFlow::new(),
                        node,
                        &self.preview_input(snapshot, rect.w),
                        self.window,
                        (self.embed_depth + 1, visited.clone()),
                    ));
                    texts.insert(
                        node.id.clone(),
                        FittedText {
                            geometry: geometry.fit(&layout),
                            layout,
                        },
                    );
                }
            }
        }
        texts
    }

    fn preview_input<'s>(&self, snapshot: &'s PageSnapshot, width: f32) -> FlowInput<'s>
    where
        Self: 's,
    {
        FlowInput {
            snapshot,
            typography: None,
            width,
            equation_draft: None,
            pdf_previews: (snapshot.doc_id == self.input.snapshot.doc_id)
                .then_some(self.input.pdf_previews)
                .flatten(),
            ..*self.input
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_spatial_previews<'r>(
        &self,
        layers: &mut PreviewLayers<'r>,
        owner_snapshot: &PageSnapshot,
        root: &'r BlockNode,
        bounds_entry: &'r SurfaceRefBoundsEntry,
        members: &BTreeSet<String>,
        excluded_spatial_idx: Option<usize>,
        world_origin: (f32, f32),
        viewport_scale: f32,
        viewport_rect: FlowRect,
        text_clip: FlowRect,
    ) {
        let mut visited = self.visited_embeds.clone();
        visited.insert(SURFACE_REF_CYCLE_SENTINEL.to_string());
        let clip_world_origin = (
            world_origin.0 + (text_clip.x - viewport_rect.x) / viewport_scale,
            world_origin.1 + (text_clip.y - viewport_rect.y) / viewport_scale,
        );
        for (spatial, bounds) in preview_blocks(
            root,
            &bounds_entry.external_bounds,
            members,
            excluded_spatial_idx,
        ) {
            let prim = if let Some(text) = bounds_entry.fitted_texts.get(&spatial.id) {
                Prim::ScaledEdgelessText(Box::new(ScaledEdgelessTextPrim {
                    clip: text_clip,
                    world_origin: clip_world_origin,
                    viewport_scale,
                    geometry: text.geometry,
                    layout: Rc::clone(&text.layout),
                }))
            } else if let BlockContent::Note { background, .. } = &spatial.content {
                let [nx, ny, nw, nh] = bounds.xywh.map(|v| v as f32);
                if ![nx, ny, nw, nh].into_iter().all(f32::is_finite) || nw <= 0.0 || nh <= 0.0 {
                    continue;
                }
                let scale = note_scale(spatial);
                let Some((inner_w, _)) = note_card_inner_size(nw, nh, scale) else {
                    continue;
                };
                let cache_key = (
                    owner_snapshot.doc_id.clone(),
                    spatial.id.clone(),
                    inner_w.to_bits(),
                );
                let layout = SurfaceRefPassScope::with_cache(|cache| {
                    cache.preview_layouts.get(&cache_key).cloned()
                })
                .unwrap_or_else(|| {
                    let laid = Rc::new(BlockFlow::new().layout_nodes_nested(
                        &spatial.children,
                        &self.preview_input(owner_snapshot, inner_w),
                        self.window,
                        self.embed_depth + 1,
                        visited.clone(),
                    ));
                    SurfaceRefPassScope::with_cache(|cache| {
                        cache.preview_layouts.insert(cache_key, laid.clone());
                    });
                    laid
                });
                let actual_h = if note_collapse(spatial) {
                    note_collapsed_height(spatial)
                        .map(|h| h as f32)
                        .filter(|h| {
                            h.is_finite()
                                && *h > 0.0
                                && (*h / scale - 2.0 * NOTE_CARD_PADDING).is_finite()
                        })
                        .unwrap_or(nh)
                } else {
                    let expanded = (layout.height + 2.0 * NOTE_CARD_PADDING) * scale;
                    if expanded.is_finite()
                        && (expanded / scale - 2.0 * NOTE_CARD_PADDING).is_finite()
                    {
                        nh.max(expanded)
                    } else {
                        nh
                    }
                };
                let fill = resolve_edgeless_color(background, self.input.theme)
                    .filter(|c| !c.is_transparent())
                    .unwrap_or(self.palette.background);
                Prim::ScaledNote(Box::new(ScaledNotePrim {
                    clip: viewport_rect,
                    world_rect: FlowRect::new(nx, ny, nw, actual_h),
                    world_origin,
                    viewport_scale,
                    note_scale: scale,
                    fill,
                    border: self.palette.card_border,
                    layout,
                }))
            } else {
                continue;
            };
            layers.blocks.push((&spatial.id, Some(prim)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_ref_aspect_height_matches_js_without_560px_clamp_and_caps_malformed_bounds() {
        // 752 px page width with a 1000 x 757 diagram expects 569 px (JS `aspectRatio = w / h`),
        // not clamped to 560 px.
        assert_eq!(aspect_card_height(752.0, 1000.0, 757.0), 569.0);
        // Normal tall portrait diagram keeps its exact aspect height.
        assert_eq!(aspect_card_height(752.0, 600.0, 900.0), 1128.0);
        // Malformed extreme aspect ratio still clamps safely at `MAX_CARD_HEIGHT`.
        assert_eq!(aspect_card_height(752.0, 2.0, 100_000.0), MAX_CARD_HEIGHT);
        // Very wide strip clamps at `MIN_CARD_HEIGHT`.
        assert_eq!(aspect_card_height(752.0, 10_000.0, 10.0), MIN_CARD_HEIGHT);
    }

    #[test]
    fn surface_ref_geometry_guards_non_finite_values() {
        let height_cases: [(&str, f32, f32, f32, f32); 8] = [
            (
                "inf_target_both",
                752.0,
                f32::INFINITY,
                f32::INFINITY,
                FALLBACK_CARD_HEIGHT,
            ),
            (
                "inf_target_w",
                752.0,
                f32::INFINITY,
                200.0,
                FALLBACK_CARD_HEIGHT,
            ),
            (
                "inf_target_h",
                752.0,
                200.0,
                f32::INFINITY,
                FALLBACK_CARD_HEIGHT,
            ),
            ("nan_target_w", 752.0, f32::NAN, 200.0, FALLBACK_CARD_HEIGHT),
            ("nan_width", f32::NAN, 1000.0, 757.0, FALLBACK_CARD_HEIGHT),
            (
                "inf_width",
                f32::INFINITY,
                1000.0,
                757.0,
                FALLBACK_CARD_HEIGHT,
            ),
            ("neg_width", -100.0, 1000.0, 757.0, FALLBACK_CARD_HEIGHT),
            ("max_finite_target_h", 752.0, 2.0, f32::MAX, MAX_CARD_HEIGHT),
        ];
        for (label, width, tw, th, want) in height_cases {
            let got = aspect_card_height(width, tw, th);
            assert!(got.is_finite(), "{label}: non-finite height {got}");
            assert_eq!(got, want, "{label}");
        }

        let vp = FlowRect::new(1.0, 1.0, 448.0, 250.0);
        let fit_reject_cases: [(&str, FlowRect, (f32, f32, f32, f32), f32); 11] = [
            ("nan_tx", vp, (f32::NAN, 0.0, 100.0, 100.0), 0.0),
            ("inf_tw", vp, (0.0, 0.0, f32::INFINITY, 100.0), 0.0),
            ("inf_th", vp, (0.0, 0.0, 100.0, f32::INFINITY), 0.0),
            ("zero_tw", vp, (0.0, 0.0, 0.0, 100.0), 0.0),
            ("neg_th", vp, (0.0, 0.0, 100.0, -5.0), 0.0),
            ("nan_pad", vp, (0.0, 0.0, 100.0, 100.0), f32::NAN),
            (
                "nan_vp",
                FlowRect::new(0.0, 0.0, f32::NAN, 200.0),
                (0.0, 0.0, 100.0, 100.0),
                0.0,
            ),
            (
                "scale_overflow",
                FlowRect::new(0.0, 0.0, 1e20, 1e20),
                (0.0, 0.0, 1e-30, 1e-30),
                0.0,
            ),
            (
                "world_origin_y_overflow",
                FlowRect::new(0.0, 0.0, 100.0, 1000.0),
                (0.0, 0.0, f32::MAX, 10.0),
                0.0,
            ),
            (
                "world_origin_times_scale_overflow",
                FlowRect::new(0.0, 0.0, 100.0, 100.0),
                (1e30, 0.0, 1e-10, 1e-10),
                0.0,
            ),
            (
                "huge_origin_overflow",
                vp,
                (-f32::MAX, 0.0, f32::MAX * 0.5, 1.0),
                20.0,
            ),
        ];
        for (label, viewport, target, pad) in fit_reject_cases {
            assert!(
                fit_viewport_bound(viewport, target, pad).is_none(),
                "{label}: expected None for malformed geometry"
            );
        }

        let note_inner_reject_cases: [(&str, f32, f32, f32); 5] = [
            ("inner_h_overflow", 300.0, 1e38, 0.1),
            ("inner_w_overflow", 1e38, 200.0, 0.1),
            ("zero_scale", 300.0, 200.0, 0.0),
            ("nan_scale", 300.0, 200.0, f32::NAN),
            ("inf_height", 300.0, f32::INFINITY, 1.0),
        ];
        for (label, nw, nh, scale) in note_inner_reject_cases {
            assert!(
                note_card_inner_size(nw, nh, scale).is_none(),
                "{label}: expected None for overflowing note card"
            );
        }
        assert!(note_card_inner_size(300.0, 200.0, 1.0).is_some());

        let (draw_rect, scale, origin) =
            fit_viewport_bound(vp, (10.0, 20.0, 400.0, 200.0), 0.0).expect("valid fit");
        assert!(
            [
                draw_rect.x,
                draw_rect.y,
                draw_rect.w,
                draw_rect.h,
                scale,
                origin.0,
                origin.1
            ]
            .into_iter()
            .all(f32::is_finite)
        );
        assert!(scale > 0.0);

        for raw in ["[inf,0,inf,inf]", "[NaN,0,200,100]", "[0,-inf,100,100]"] {
            assert!(parse_xywh_rect(raw).is_none(), "expected None for {raw}");
        }
        assert_eq!(
            parse_xywh_rect("[10, 20, 300, 150]"),
            Some((10.0, 20.0, 300.0, 150.0))
        );
    }
}
