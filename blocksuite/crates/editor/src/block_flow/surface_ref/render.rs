use std::{collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode};

use crate::{
    i18n::Key,
    surface::surface_ref_icon,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim,
    SurfaceRefPassScope, collect_frame_relevant_surface_indices, collect_spatial_in_frame,
    find_surface_target_indices, group_member_ids_from_indices, node_at_path, parse_xywh_rect,
    truncate_to_width,
};

fn thumb_draw_rect(thumb_rect: FlowRect, w: f32, h: f32) -> (FlowRect, f32) {
    let scale = ((thumb_rect.w - 16.0).max(1.0) / w).min((thumb_rect.h - 16.0).max(1.0) / h);
    let (draw_w, draw_h) = (w * scale, h * scale);
    let ox = thumb_rect.x + (thumb_rect.w - draw_w) * 0.5;
    let oy = thumb_rect.y + (thumb_rect.h - draw_h) * 0.5;
    (FlowRect::new(ox, oy, draw_w, draw_h), scale)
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
        let input = self.input;
        let cached = SurfaceRefPassScope::with_cache(|cache| {
            cache.resolve(
                input.snapshot,
                input.doc_directory,
                reference,
                surface_ref_block_id,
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

        let pad = 12.0;
        let thumb_h = 120.0;
        let header_h = 34.0;
        let card_h = pad + thumb_h + header_h;
        let thumb_rect = FlowRect::new(pad, pad, (width - 2.0 * pad).max(40.0), thumb_h);

        let mut prims = vec![
            Prim::Quad {
                rect: FlowRect::new(0.0, 0.0, width, card_h),
                fill: Some(self.palette.background),
                border: Some(self.palette.card_border),
                radius: 8.0,
                dashed: false,
            },
            Prim::Quad {
                rect: thumb_rect,
                fill: Some(self.palette.background_secondary),
                border: Some(self.palette.border),
                radius: 6.0,
                dashed: false,
            },
        ];

        // Project surface shapes/elements inside the referenced frame's world bounds into the
        // miniature canvas thumbnail (reusing snapshot surface data, zero second renderer).
        let mut drew_canvas_items = false;
        if let (
            Some((fx, fy, fw, fh)),
            Some(root),
            Some((owner_entry, excluded_spatial_idx, bounds_entry)),
        ) = (frame_xywh, owner_root, cached.as_ref())
            && fw > 1.0
            && fh > 1.0
        {
            let (frame_draw_rect, scale) = thumb_draw_rect(thumb_rect, fw, fh);
            prims.push(Prim::Quad {
                rect: frame_draw_rect,
                fill: Some(self.palette.background),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            drew_canvas_items = true;

            let external_bounds = &bounds_entry.external_bounds;
            let spatial_in_frame = collect_spatial_in_frame(
                &owner_entry.spatial,
                *excluded_spatial_idx,
                (fx, fy, fw, fh),
            );
            self.push_note_thumbnails(
                &mut prims,
                root,
                external_bounds,
                &spatial_in_frame,
                (fx, fy),
                scale,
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
                        if !rel_indices.is_empty() {
                            let rel: Vec<_> = rel_indices
                                .iter()
                                .filter_map(|&idx| elements.get(idx).cloned())
                                .collect();
                            let surface_layout = crate::surface::layout_surface_in_doc(
                                Some(root),
                                &rel,
                                external_bounds,
                                self.input.theme,
                                self.window,
                            );
                            prims.push(Prim::Surface {
                                rect: frame_draw_rect,
                                layout: Rc::new(surface_layout),
                                world_origin: (fx, fy),
                                scale,
                            });
                        }
                    }
                }
            }
            // Paint the frame border stroke on top of projected items so clipped shapes/notes
            // never occlude the frame outline.
            prims.push(Prim::Quad {
                rect: frame_draw_rect,
                fill: None,
                border: Some(self.palette.brand.opacity(0.45)),
                radius: 4.0,
                dashed: false,
            });
        }
        if !drew_canvas_items
            && let (
                Some((surf_idx, _, (gx, gy, gw, gh), rel_indices)),
                Some(root),
                Some((owner_entry, _, bounds_entry)),
            ) = (surface_target.as_ref(), owner_root, cached.as_ref())
            && *gw > 1.0
            && *gh > 1.0
            && !rel_indices.is_empty()
            && let Some(surf_meta) = owner_entry.surfaces.get(*surf_idx)
            && let Some(surf_node) = node_at_path(root, &surf_meta.path)
            && let BlockContent::Surface { elements, .. } = &surf_node.content
        {
            let (draw_rect, scale) = thumb_draw_rect(thumb_rect, *gw, *gh);
            let external_bounds = &bounds_entry.external_bounds;
            self.push_note_thumbnails(
                &mut prims,
                root,
                external_bounds,
                &group_member_ids_from_indices(elements.as_slice(), rel_indices),
                (*gx, *gy),
                scale,
                draw_rect,
            );
            let rel: Vec<_> = rel_indices
                .iter()
                .filter_map(|&idx| elements.get(idx).cloned())
                .collect();
            let surface_layout = crate::surface::layout_surface_in_doc(
                Some(root),
                &rel,
                external_bounds,
                self.input.theme,
                self.window,
            );
            prims.push(Prim::Surface {
                rect: draw_rect,
                layout: Rc::new(surface_layout),
                world_origin: (*gx, *gy),
                scale,
            });
            drew_canvas_items = true;
        }
        let icon = IconPaint::from_def(surface_ref_icon(ref_flavour));
        if !drew_canvas_items {
            let icon_size = 24.0;
            prims.push(Prim::Icon {
                rect: FlowRect::new(
                    thumb_rect.x + (thumb_rect.w - icon_size) * 0.5,
                    thumb_rect.y + (thumb_rect.h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon: icon.clone(),
                color: self.palette.icon,
            });
        }

        let footer_y = pad + thumb_h + 7.0;
        let inner_w = (width - pad * 2.0 - 26.0).max(40.0);
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            500.0,
            self.palette.text_primary,
        );
        let title_str = truncate_to_width(self.window, clean_title, &title_style, inner_w)
            .text
            .to_string();
        prims.push(Prim::Icon {
            rect: FlowRect::new(pad, footer_y + 2.0, 16.0, 16.0),
            icon,
            color: self.palette.icon,
        });
        prims.push(Prim::Text {
            x: pad + 24.0,
            y: footer_y,
            layout: self.plain_inline(&title_str, title_style, inner_w, 20.0, InlineAlign::Left),
            clip: None,
        });

        let mut body = BlockBody {
            kind: FlowKind::SurfaceRef,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: clean_title.to_string(),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            pdf_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(surface_ref_block_id, &mut body, caption);
        body
    }

    /// Push a thumbnail of each visible note in `members`, from the world point `origin` at
    /// `scale` into `draw`, clipped to `draw`.
    fn push_note_thumbnails(
        &self,
        prims: &mut Vec<Prim>,
        root: &BlockNode,
        external_bounds: &std::collections::BTreeMap<String, crate::surface::WorldBounds>,
        members: &BTreeSet<String>,
        (wx, wy): (f32, f32),
        scale: f32,
        draw: FlowRect,
    ) {
        for spatial in crate::edgeless::spatial_blocks(root) {
            let BlockContent::Note { background, .. } = &spatial.content else {
                continue;
            };
            let Some(bounds) = external_bounds
                .get(&spatial.id)
                .filter(|_| members.contains(&spatial.id))
            else {
                continue;
            };
            let [nx, ny, nw, nh] = bounds.xywh.map(|v| v as f32);
            let note_fill = crate::edgeless::resolve_edgeless_color(background, self.input.theme)
                .filter(|c| !c.is_transparent())
                .unwrap_or(self.palette.background_secondary);
            let sx = draw.x + (nx - wx).max(0.0) * scale;
            let sy = draw.y + (ny - wy).max(0.0) * scale;
            let sw = (nw * scale).min(draw.x + draw.w - sx).max(6.0);
            let sh = (nh * scale).min(draw.y + draw.h - sy).max(6.0);
            prims.push(Prim::Quad {
                rect: FlowRect::new(sx, sy, sw, sh),
                fill: Some(note_fill),
                border: Some(self.palette.card_border),
                radius: 3.0,
                dashed: false,
            });
        }
    }
}
