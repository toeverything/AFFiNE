//! Layout and cache fingerprinting for `affine:surface-ref` whiteboard preview cards.

use std::{collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};

use crate::{
    directory::{WorkspaceDocDirectory, surface_ref_owner},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim,
    inline::truncate_to_width,
};

fn parse_xywh_rect(raw: &str) -> Option<(f32, f32, f32, f32)> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    let mut parts = trimmed.split(',').map(|s| s.trim().parse::<f32>().ok());
    Some((
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ))
}

fn find_frame_node<'a>(root: &'a BlockNode, reference: &str) -> Option<&'a BlockNode> {
    root.walk()
        .find(|node| node.id == reference && matches!(node.content, BlockContent::Frame { .. }))
}

/// Resolve the world-space `(x, y, w, h)` bounding box of the `affine:frame` or
/// `affine:surface` element (`Group`, `Mindmap`, `Shape`, ...) targeted by an
/// `affine:surface-ref` block.
pub fn surface_ref_target_bounds(
    snapshot: &PageSnapshot,
    reference: &str,
) -> Option<(f32, f32, f32, f32)> {
    let root = snapshot.root.as_ref()?;
    if let Some(frame) = find_frame_node(root, reference)
        && let BlockContent::Frame { xywh, .. } = &frame.content
    {
        return parse_xywh_rect(xywh);
    }
    let (external_bounds, _) = collect_spatial_bounds(root, (0.0, 0.0, 0.0, 0.0), "");
    find_surface_target_bounds(root, reference, &external_bounds).map(|(_, rect, _)| rect)
}

/// Fallback lookup for `affine:surface-ref` pointing to a surface `Group` or individual
/// whiteboard element (shape, text, brush, mindmap) rather than an `affine:frame` block.
fn find_surface_target_bounds(
    root: &BlockNode,
    reference: &str,
    external_bounds: &std::collections::BTreeMap<String, crate::surface::WorldBounds>,
) -> Option<(
    String,
    (f32, f32, f32, f32),
    Vec<blocksuite_playground_doc::read::SurfaceElement>,
)> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    for node in root.walk() {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        let Some(target) = elements.iter().find(|e| e.id == reference && !e.hidden) else {
            continue;
        };
        let (all_bounds, collapsed_hidden) =
            crate::surface::resolve_surface_element_bounds(elements, external_bounds);
        let inc = descendant_ids(elements, &target.id);
        let title = match &target.kind {
            SurfaceElementKind::Group { title, .. } if !title.plain.trim().is_empty() => {
                title.plain.trim().to_string()
            }
            SurfaceElementKind::Group { .. } => "Canvas Group".to_string(),
            SurfaceElementKind::Mindmap(_) => "Canvas Mindmap".to_string(),
            _ => "Canvas Element".to_string(),
        };
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for id in &inc {
            if collapsed_hidden.contains(id) {
                continue;
            }
            if let Some(wb) = all_bounds.get(id) {
                let [x, y, w, h] = wb.aabb().xywh;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
            }
        }
        if !min_x.is_finite() || !min_y.is_finite() || max_x <= min_x || max_y <= min_y {
            return None;
        }
        let pad = 12.0;
        let top_pad = if matches!(target.kind, SurfaceElementKind::Group { .. }) {
            34.0
        } else {
            pad
        };
        let rect = (
            (min_x - pad) as f32,
            (min_y - top_pad) as f32,
            (max_x - min_x + pad * 2.0) as f32,
            (max_y - min_y + top_pad + pad) as f32,
        );
        let rel: Vec<_> = elements
            .iter()
            .filter(|e| !e.hidden && !collapsed_hidden.contains(&e.id) && inc.contains(&e.id))
            .cloned()
            .collect();
        return Some((title, rect, rel));
    }
    None
}

/// The element `id` with its descendants (`descendantElements`): the members of a group, and
/// of each group among them, and the nodes of a mind map. A member can be a block ID.
fn descendant_ids(
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
    id: &str,
) -> BTreeSet<String> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    let by_id: std::collections::HashMap<&str, _> = elements
        .iter()
        .map(|element| (element.id.as_str(), &element.kind))
        .collect();
    let mut found = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if !found.insert(id.to_owned()) {
            continue;
        }
        match by_id.get(id) {
            Some(SurfaceElementKind::Group { children, .. }) => {
                pending.extend(children.iter().map(String::as_str));
            }
            Some(SurfaceElementKind::Mindmap(mm)) => {
                pending.extend(mm.nodes.keys().map(String::as_str));
            }
            _ => {}
        }
    }
    found
}

fn frame_member_ids(frame_node: &BlockNode) -> BTreeSet<String> {
    match frame_node.props.get("prop:childElementIds") {
        Some(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
        _ => BTreeSet::new(),
    }
}

/// The children of the groups among `elements`.
fn group_member_ids(
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
) -> BTreeSet<String> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    elements
        .iter()
        .filter_map(|element| match &element.kind {
            SurfaceElementKind::Group { children, .. } => Some(children),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect()
}

fn xywh_intersects([x, y, w, h]: [f64; 4], (fx, fy, fw, fh): (f32, f32, f32, f32)) -> bool {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    !(x + w < fx || x > fx + fw || y + h < fy || y > fy + fh)
}

fn subtree_contains_block(node: &BlockNode, target_id: &str) -> bool {
    !target_id.is_empty() && node.walk().any(|n| n.id == target_id)
}

fn collect_spatial_bounds(
    root: &BlockNode,
    frect: (f32, f32, f32, f32),
    exclude_ancestor_of: &str,
) -> (
    std::collections::BTreeMap<String, crate::surface::WorldBounds>,
    BTreeSet<String>,
) {
    let mut external_bounds = std::collections::BTreeMap::new();
    let mut spatial_in_frame = BTreeSet::new();
    for sp in crate::edgeless::spatial_blocks(root) {
        if subtree_contains_block(sp, exclude_ancestor_of) {
            continue;
        }
        match &sp.content {
            BlockContent::Note {
                xywh,
                hidden: false,
                ..
            } => {
                if let Some((nx, ny, nw, nh)) = parse_xywh_rect(xywh)
                    && nw > 1.0
                    && nh > 1.0
                {
                    let xywh64 = [nx.into(), ny.into(), nw.into(), nh.into()];
                    external_bounds.insert(
                        sp.id.clone(),
                        crate::surface::WorldBounds {
                            xywh: xywh64,
                            rotate: 0.0,
                        },
                    );
                    if xywh_intersects(xywh64, frect) {
                        spatial_in_frame.insert(sp.id.clone());
                    }
                }
            }
            BlockContent::Frame { xywh, .. } | BlockContent::EdgelessText { xywh } => {
                if let Some((bx, by, bw, bh)) = parse_xywh_rect(xywh) {
                    let rot = crate::edgeless::prop_f32(sp, "prop:rotate", 0.0);
                    let wb = crate::surface::WorldBounds {
                        xywh: [bx.into(), by.into(), bw.into(), bh.into()],
                        rotate: rot.into(),
                    };
                    external_bounds.insert(sp.id.clone(), wb);
                    if matches!(sp.content, BlockContent::EdgelessText { .. })
                        && xywh_intersects(wb.aabb().xywh, frect)
                    {
                        spatial_in_frame.insert(sp.id.clone());
                    }
                }
            }
            _ => {}
        }
    }
    (external_bounds, spatial_in_frame)
}

fn frame_relevant_surface_elements(
    frame_node: &BlockNode,
    frect: (f32, f32, f32, f32),
    external_bounds: &std::collections::BTreeMap<String, crate::surface::WorldBounds>,
    spatial_in_frame_ids: &BTreeSet<String>,
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
) -> (
    Vec<blocksuite_playground_doc::read::SurfaceElement>,
    BTreeSet<String>,
) {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    let (all_bounds, collapsed_hidden) =
        crate::surface::resolve_surface_element_bounds(elements, external_bounds);
    let mut all_shapes = std::collections::BTreeMap::new();
    for el in elements
        .iter()
        .filter(|el| !el.hidden && !collapsed_hidden.contains(&el.id))
    {
        if let SurfaceElementKind::Shape(s) = &el.kind {
            all_shapes.insert(el.id.as_str(), s.shape_type);
        }
    }

    let members = frame_member_ids(frame_node);
    let mut inc = spatial_in_frame_ids.clone();
    for el in elements
        .iter()
        .filter(|el| !el.hidden && !collapsed_hidden.contains(&el.id))
    {
        let hit = members.contains(&el.id)
            || match &el.kind {
                SurfaceElementKind::Shape(s) => all_bounds.get(&el.id).is_some_and(|b| {
                    xywh_intersects(b.aabb().expand((s.stroke_width * 0.5).max(0.0)).xywh, frect)
                }),
                SurfaceElementKind::Text(_) => all_bounds
                    .get(&el.id)
                    .is_some_and(|b| xywh_intersects(b.aabb().xywh, frect)),
                SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
                    all_bounds.get(&el.id).is_some_and(|b| {
                        let half = (s.line_width * 0.5).max(0.5);
                        xywh_intersects(b.aabb().expand(half).xywh, frect)
                    })
                }
                SurfaceElementKind::Connector(c) => {
                    crate::surface::connector_intersects_rect(c, &all_bounds, &all_shapes, frect)
                }
                SurfaceElementKind::Mindmap(mm) => {
                    crate::surface::mindmap_intersects_rect(mm, &all_bounds, &all_shapes, frect)
                }
                _ => false,
            };
        if hit {
            inc.insert(el.id.clone());
        }
    }

    // Retain any connector or mindmap attached to an included node, and pull in bound endpoint
    // or mindmap node IDs so `layout_surface` resolves ports on shapes outside the frame (clipped
    // by paint mask) and `surface_ref_fingerprint` invalidates when an outside endpoint moves.
    let mut endpoint_deps = BTreeSet::new();
    for el in elements.iter().filter(|el| !el.hidden) {
        match &el.kind {
            SurfaceElementKind::Connector(c) => {
                let touches_inc = inc.contains(&el.id)
                    || c.source.id.as_deref().is_some_and(|id| inc.contains(id))
                    || c.target.id.as_deref().is_some_and(|id| inc.contains(id));
                if touches_inc {
                    endpoint_deps.insert(el.id.clone());
                    if let Some(id) = &c.source.id {
                        endpoint_deps.insert(id.clone());
                    }
                    if let Some(id) = &c.target.id {
                        endpoint_deps.insert(id.clone());
                    }
                }
            }
            SurfaceElementKind::Mindmap(mm) => {
                if inc.contains(&el.id) || mm.nodes.keys().any(|nid| inc.contains(nid)) {
                    endpoint_deps.insert(el.id.clone());
                    endpoint_deps.extend(mm.nodes.keys().cloned());
                }
            }
            _ => {}
        }
    }
    inc.extend(endpoint_deps);

    loop {
        let before = inc.len();
        for el in elements {
            if !el.hidden
                && match &el.kind {
                    SurfaceElementKind::Group { children, .. } => {
                        children.iter().any(|id| inc.contains(id))
                    }
                    SurfaceElementKind::Mindmap(mm) => mm.nodes.keys().any(|id| inc.contains(id)),
                    _ => false,
                }
            {
                inc.insert(el.id.clone());
            }
        }
        if inc.len() == before {
            break;
        }
    }

    let filtered = elements
        .iter()
        .filter(|el| !el.hidden && inc.contains(&el.id))
        .cloned()
        .collect();
    (filtered, inc)
}

struct HashFmtWriter<'a, H>(&'a mut H);

impl<H: std::hash::Hasher> std::fmt::Write for HashFmtWriter<'_, H> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

/// Stream formatted output directly into a [`Hasher`](std::hash::Hasher) with the
/// same trailing `0xff` terminator that `impl Hash for str` writes.
pub(super) fn hash_fmt<H: std::hash::Hasher>(args: std::fmt::Arguments<'_>, hasher: &mut H) {
    let _ = std::fmt::write(&mut HashFmtWriter(hasher), args);
    hasher.write_u8(0xff);
}

/// Stream `val`'s [`Debug`](std::fmt::Debug) representation directly into `hasher`
/// without allocating an intermediate `String`, matching `format!("{val:?}").hash(hasher)`.
pub(super) fn hash_debug<T: std::fmt::Debug + ?Sized, H: std::hash::Hasher>(
    val: &T,
    hasher: &mut H,
) {
    hash_fmt(format_args!("{val:?}"), hasher);
}

/// Deterministic cache fingerprint of the referenced `Frame`, intersecting spatial blocks,
/// and frame-relevant whiteboard elements so `BlockFlow` invalidates a `SurfaceRef` card on edit.
pub(super) fn surface_ref_fingerprint(
    snapshot: &PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
    surface_ref_block_id: &str,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some(owner) = surface_ref_owner(snapshot, directory, reference) else {
        return 0;
    };
    let Some(root) = owner.root.as_ref() else {
        return 0;
    };
    let Some(frame_node) = find_frame_node(root, reference) else {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        owner.doc_id.hash(&mut hasher);
        let (external_bounds, _) =
            collect_spatial_bounds(root, (0.0, 0.0, 0.0, 0.0), surface_ref_block_id);
        if let Some((title, rect, rel)) =
            find_surface_target_bounds(root, reference, &external_bounds)
        {
            title.hash(&mut hasher);
            hash_fmt(format_args!("{rect:?}{rel:?}"), &mut hasher);
            let members = group_member_ids(&rel);
            for sp in crate::edgeless::spatial_blocks(root) {
                if members.contains(&sp.id) {
                    hash_debug(&(&sp.id, &sp.content), &mut hasher);
                }
            }
            return hasher.finish();
        }
        return 0;
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    owner.doc_id.hash(&mut hasher);
    hash_debug(
        &(&frame_node.content, frame_member_ids(frame_node)),
        &mut hasher,
    );
    if let BlockContent::Frame { xywh, .. } = &frame_node.content
        && let Some(frect) = parse_xywh_rect(xywh)
        && frect.2 > 1.0
        && frect.3 > 1.0
    {
        let (external_bounds, mut tracked_spatial) =
            collect_spatial_bounds(root, frect, surface_ref_block_id);
        for node in root.walk() {
            if let BlockContent::Surface { elements, .. } = &node.content {
                let (rel, inc_ids) = frame_relevant_surface_elements(
                    frame_node,
                    frect,
                    &external_bounds,
                    &tracked_spatial,
                    elements,
                );
                let (resolved_bounds, _) =
                    crate::surface::resolve_surface_element_bounds(elements, &external_bounds);
                for id in &inc_ids {
                    if let Some(b) = resolved_bounds.get(id) {
                        hash_debug(b, &mut hasher);
                    }
                }
                tracked_spatial.extend(inc_ids);
                hash_debug(&rel, &mut hasher);
            }
        }
        for sp in crate::edgeless::spatial_blocks(root) {
            if !subtree_contains_block(sp, surface_ref_block_id) {
                if matches!(sp.content, BlockContent::Frame { .. }) {
                    let idx = sp.props.get("prop:index").and_then(|v| v.as_str());
                    hash_debug(&(&sp.id, idx, frame_member_ids(sp)), &mut hasher);
                }
                if tracked_spatial.contains(&sp.id) {
                    let rot = crate::edgeless::prop_f32(sp, "prop:rotate", 0.0);
                    hash_debug(&(&sp.id, &sp.content, rot.to_bits()), &mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

impl FlowPass<'_> {
    pub(super) fn surface_ref_body(
        &mut self,
        surface_ref_block_id: &str,
        reference: &str,
        _ref_flavour: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let input = self.input;
        let owner = surface_ref_owner(input.snapshot, input.doc_directory, reference);
        let owner_root = owner.as_ref().and_then(|owner| owner.root.as_ref());
        let frame_node = owner_root.and_then(|root| find_frame_node(root, reference));

        // Notes, frames and texts of a group give it bounds of their own.
        let surface_target = if frame_node.is_none() {
            owner_root.and_then(|root| {
                let (external_bounds, _) =
                    collect_spatial_bounds(root, (0.0, 0.0, 0.0, 0.0), surface_ref_block_id);
                let target = find_surface_target_bounds(root, reference, &external_bounds)?;
                Some((target, external_bounds))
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
            .or_else(|| surface_target.as_ref().map(|((t, _, _), _)| t.as_str()))
            .or_else(|| (!caption.trim().is_empty()).then_some(caption.trim()))
            .unwrap_or("Canvas Frame");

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
        if let (Some((fx, fy, fw, fh)), Some(root)) = (frame_xywh, owner_root)
            && fw > 1.0
            && fh > 1.0
        {
            let inset = 8.0;
            let avail_w = (thumb_rect.w - 2.0 * inset).max(1.0);
            let avail_h = (thumb_rect.h - 2.0 * inset).max(1.0);
            let scale = (avail_w / fw).min(avail_h / fh);
            let draw_w = fw * scale;
            let draw_h = fh * scale;
            let ox = thumb_rect.x + (thumb_rect.w - draw_w) * 0.5;
            let oy = thumb_rect.y + (thumb_rect.h - draw_h) * 0.5;

            let frame_draw_rect = FlowRect::new(ox, oy, draw_w, draw_h);
            prims.push(Prim::Quad {
                rect: frame_draw_rect,
                fill: Some(self.palette.background),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            drew_canvas_items = true;

            let (external_bounds, spatial_in_frame) =
                collect_spatial_bounds(root, (fx, fy, fw, fh), surface_ref_block_id);
            self.push_note_thumbnails(
                &mut prims,
                root,
                &external_bounds,
                &spatial_in_frame,
                (fx, fy),
                scale,
                frame_draw_rect,
            );
            if let Some(fnode) = frame_node {
                for node in root.walk() {
                    if let BlockContent::Surface { elements, .. } = &node.content {
                        let (rel, _) = frame_relevant_surface_elements(
                            fnode,
                            (fx, fy, fw, fh),
                            &external_bounds,
                            &spatial_in_frame,
                            elements,
                        );
                        if !rel.is_empty() {
                            let surface_layout = crate::surface::layout_surface_in_doc(
                                Some(root),
                                &rel,
                                &external_bounds,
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
            && let (Some(((_, (gx, gy, gw, gh), rel), external_bounds)), Some(root)) =
                (surface_target.as_ref(), owner_root)
            && *gw > 1.0
            && *gh > 1.0
            && !rel.is_empty()
        {
            let inset = 8.0;
            let avail_w = (thumb_rect.w - 2.0 * inset).max(1.0);
            let avail_h = (thumb_rect.h - 2.0 * inset).max(1.0);
            let scale = (avail_w / gw).min(avail_h / gh);
            let draw_w = gw * scale;
            let draw_h = gh * scale;
            let ox = thumb_rect.x + (thumb_rect.w - draw_w) * 0.5;
            let oy = thumb_rect.y + (thumb_rect.h - draw_h) * 0.5;
            let draw_rect = FlowRect::new(ox, oy, draw_w, draw_h);
            self.push_note_thumbnails(
                &mut prims,
                root,
                external_bounds,
                &group_member_ids(rel),
                (*gx, *gy),
                scale,
                draw_rect,
            );
            let surface_layout = crate::surface::layout_surface_in_doc(
                Some(root),
                rel,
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
        if !drew_canvas_items {
            let icon_size = 24.0;
            prims.push(Prim::Icon {
                rect: FlowRect::new(
                    thumb_rect.x + (thumb_rect.w - icon_size) * 0.5,
                    thumb_rect.y + (thumb_rect.h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon: IconPaint::named("EdgelessIcon"),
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
            icon: IconPaint::named("EdgelessIcon"),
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
            table_cells: Vec::new(),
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

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, hash_map::DefaultHasher},
        hash::{Hash, Hasher},
    };

    use blocksuite_playground_doc::{
        read::{BlockContent, ExternalEmbedKind, RichText, TableData, TextAlign},
        schema::{ListType, ParagraphType},
    };

    use super::{hash_debug, hash_fmt};

    #[test]
    fn hash_debug_and_hash_fmt_match_format_string_hash_bitwise() {
        let rich_text = RichText {
            plain: "Hello world!".to_string(),
            delta: vec![
                y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text("Hello ".to_string()),
                    format: None,
                },
                y_octo::TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text("world!".to_string()),
                    format: Some(BTreeMap::from([("bold".to_string(), y_octo::Any::True)])),
                },
            ],
        };
        let cases: Vec<(&str, BlockContent)> = vec![
            (
                "empty_paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText::default(),
                    collapsed: false,
                    text_align: None,
                },
            ),
            (
                "rich_paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::H2,
                    text: rich_text.clone(),
                    collapsed: true,
                    text_align: Some(TextAlign::Center),
                },
            ),
            (
                "code_block",
                BlockContent::Code {
                    language: "rust".to_string(),
                    wrap: true,
                    text: "fn main() {\n    println!(\"hi\");\n}\n".to_string(),
                    caption: "example".to_string(),
                },
            ),
            (
                "list_block",
                BlockContent::List {
                    kind: ListType::Numbered,
                    checked: false,
                    collapsed: false,
                    text: rich_text,
                    order: Some(1),
                    numbered_index: Some(2),
                    text_align: Some(TextAlign::Left),
                },
            ),
            (
                "embed_linked_doc",
                BlockContent::EmbedLinkedDoc {
                    page_id: "doc-123".to_string(),
                    style: "horizontal".to_string(),
                    caption: "linked".to_string(),
                },
            ),
            (
                "external_embed",
                BlockContent::ExternalEmbed {
                    kind: ExternalEmbedKind::Github,
                    url: "https://github.com/toeverything/AFFiNE".to_string(),
                    title: Some("AFFiNE".to_string()),
                    description: None,
                    html: None,
                    caption: String::new(),
                },
            ),
            (
                "table_block",
                BlockContent::Table(TableData {
                    rows: Vec::new(),
                    columns: Vec::new(),
                    cells: BTreeMap::new(),
                }),
            ),
        ];

        for (label, content) in &cases {
            let mut expected = DefaultHasher::new();
            format!("{content:?}").hash(&mut expected);

            let mut streaming = DefaultHasher::new();
            hash_debug(content, &mut streaming);

            let dyn_ref: &dyn std::fmt::Debug = content;
            let mut streaming_dyn = DefaultHasher::new();
            hash_debug(dyn_ref, &mut streaming_dyn);

            assert_eq!(
                streaming.finish(),
                expected.finish(),
                "hash_debug mismatch for {label}"
            );
            assert_eq!(
                streaming_dyn.finish(),
                expected.finish(),
                "hash_debug(&dyn Debug) mismatch for {label}"
            );
        }

        let rect = (12.5_f32, -4.0_f32, 320.0_f32, 180.0_f32);
        let rel = ["shape-a", "shape-b"];
        let mut expected_fmt = DefaultHasher::new();
        format!("{rect:?}{rel:?}").hash(&mut expected_fmt);
        let mut streaming_fmt = DefaultHasher::new();
        hash_fmt(format_args!("{rect:?}{rel:?}"), &mut streaming_fmt);
        assert_eq!(streaming_fmt.finish(), expected_fmt.finish());
    }
}
