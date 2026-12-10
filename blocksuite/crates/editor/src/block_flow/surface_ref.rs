//! Layout and cache fingerprinting for `affine:surface-ref` whiteboard preview cards.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, SurfaceElement};

use crate::{
    directory::WorkspaceDocDirectory,
    i18n::{Key, Locale},
    surface::surface_ref_icon,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim,
    inline::truncate_to_width,
    layout::{
        DebugPick, ResolvedSurfaceCache, SurfaceRefBoundsEntry, SurfaceRefOwnerEntry,
        SurfaceRefPassCache, SurfaceRefPassScope, collect_spatial_in_frame, node_at_path,
    },
};

pub(super) fn parse_xywh_rect(raw: &str) -> Option<(f32, f32, f32, f32)> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    let mut parts = trimmed.split(',').map(|s| s.trim().parse::<f32>().ok());
    Some((
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ))
}

/// Title of a referenced surface element: its own text, or the label of its kind.
#[derive(Hash)]
enum TargetTitle {
    Named(String),
    Label(Key),
}

impl TargetTitle {
    fn text(&self, locale: Locale) -> &str {
        match self {
            Self::Named(title) => title,
            Self::Label(key) => key.t(locale),
        }
    }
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
    let mut cache = SurfaceRefPassCache::default();
    let (owner_entry, _, bounds_entry) = cache.resolve(snapshot, None, reference, "")?;
    let owner_root = owner_entry.owner_root(snapshot)?;
    find_surface_target_indices(owner_root, &owner_entry, &bounds_entry, reference)
        .map(|(_, _, rect, _)| rect)
}

/// Fallback lookup for `affine:surface-ref` pointing to a surface `Group` or individual
/// whiteboard element (shape, text, brush, mindmap) rather than an `affine:frame` block.
fn find_surface_target_indices(
    root: &BlockNode,
    owner_entry: &SurfaceRefOwnerEntry,
    bounds_entry: &SurfaceRefBoundsEntry,
    reference: &str,
) -> Option<(usize, TargetTitle, (f32, f32, f32, f32), Vec<usize>)> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    for (surf_idx, (surf_meta, resolved)) in owner_entry
        .surfaces
        .iter()
        .zip(&bounds_entry.resolved_surfaces)
        .enumerate()
    {
        let Some(node) = node_at_path(root, &surf_meta.path) else {
            continue;
        };
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        let Some(target) = elements.iter().find(|e| e.id == reference && !e.hidden) else {
            continue;
        };
        let inc = descendant_ids(elements, &target.id);
        let title = match &target.kind {
            SurfaceElementKind::Group { title, .. } if !title.plain.trim().is_empty() => {
                TargetTitle::Named(title.plain.trim().to_string())
            }
            SurfaceElementKind::Group { .. } => TargetTitle::Label(Key::EditorSurfaceRefGroup),
            SurfaceElementKind::Mindmap(_) => TargetTitle::Label(Key::EditorSurfaceRefMindmap),
            _ => TargetTitle::Label(Key::EditorSurfaceRefElement),
        };
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for id in &inc {
            if resolved.collapsed_hidden.contains(id) {
                continue;
            }
            if let Some(wb) = resolved.all_bounds.get(id) {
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
        let rel_indices: Vec<usize> = elements
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| {
                (!e.hidden && !resolved.collapsed_hidden.contains(&e.id) && inc.contains(&e.id))
                    .then_some(idx)
            })
            .collect();
        return Some((surf_idx, title, rect, rel_indices));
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

/// The children of the groups among `elements` at `indices`.
fn group_member_ids_from_indices(
    elements: &[SurfaceElement],
    indices: &[usize],
) -> BTreeSet<String> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    indices
        .iter()
        .filter_map(|&idx| elements.get(idx))
        .filter_map(|element| match &element.kind {
            SurfaceElementKind::Group { children, .. } => Some(children),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect()
}

pub(super) fn xywh_intersects(
    [x, y, w, h]: [f64; 4],
    (fx, fy, fw, fh): (f32, f32, f32, f32),
) -> bool {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    !(x + w < fx || x > fx + fw || y + h < fy || y > fy + fh)
}

fn thumb_draw_rect(thumb_rect: FlowRect, w: f32, h: f32) -> (FlowRect, f32) {
    let scale = ((thumb_rect.w - 16.0).max(1.0) / w).min((thumb_rect.h - 16.0).max(1.0) / h);
    let (draw_w, draw_h) = (w * scale, h * scale);
    let ox = thumb_rect.x + (thumb_rect.w - draw_w) * 0.5;
    let oy = thumb_rect.y + (thumb_rect.h - draw_h) * 0.5;
    (FlowRect::new(ox, oy, draw_w, draw_h), scale)
}

fn collect_frame_relevant_surface_indices(
    frame_node: &BlockNode,
    frect: (f32, f32, f32, f32),
    spatial_in_frame_ids: &BTreeSet<String>,
    elements: &[SurfaceElement],
    resolved: &ResolvedSurfaceCache,
    reverse_parents: &HashMap<String, Vec<usize>>,
) -> (Vec<usize>, BTreeSet<String>) {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    let all_bounds = &resolved.all_bounds;
    let collapsed_hidden = &resolved.collapsed_hidden;
    let all_shapes: std::collections::BTreeMap<&str, _> = resolved
        .visible_shape_indices
        .iter()
        .filter_map(|&(idx, shape_type)| Some((elements.get(idx)?.id.as_str(), shape_type)))
        .collect();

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
                    crate::surface::connector_intersects_rect(c, all_bounds, &all_shapes, frect)
                }
                SurfaceElementKind::Mindmap(mm) => {
                    crate::surface::mindmap_intersects_rect(mm, all_bounds, &all_shapes, frect)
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

    let mut queue: Vec<String> = inc.iter().cloned().collect();
    while let Some(child_id) = queue.pop() {
        if let Some(parents) = reverse_parents.get(child_id.as_str()) {
            for &p_idx in parents {
                if let Some(parent_el) = elements.get(p_idx)
                    && inc.insert(parent_el.id.clone())
                {
                    queue.push(parent_el.id.clone());
                }
            }
        }
    }

    let rel_indices = elements
        .iter()
        .enumerate()
        .filter_map(|(idx, el)| (!el.hidden && inc.contains(&el.id)).then_some(idx))
        .collect();
    (rel_indices, inc)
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
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn surface_ref_fingerprint(
    snapshot: &PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
    surface_ref_block_id: &str,
) -> u64 {
    let mut cache = SurfaceRefPassCache::default();
    surface_ref_fingerprint_with_cache(
        snapshot,
        directory,
        reference,
        surface_ref_block_id,
        &mut cache,
    )
}

fn surface_ref_fingerprint_with_cache(
    snapshot: &PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
    surface_ref_block_id: &str,
    cache: &mut SurfaceRefPassCache,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some((owner_entry, excluded_spatial_idx, bounds_entry)) =
        cache.resolve(snapshot, directory, reference, surface_ref_block_id)
    else {
        return 0;
    };
    let Some(root) = owner_entry.owner_root(snapshot) else {
        return 0;
    };
    let frame_node = owner_entry
        .frame_paths
        .get(reference)
        .and_then(|path| node_at_path(root, path));
    let Some(frame_node) = frame_node else {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        owner_entry.doc_id.hash(&mut hasher);
        if let Some((surf_idx, title, rect, rel_indices)) =
            find_surface_target_indices(root, &owner_entry, &bounds_entry, reference)
            && let Some(surf_meta) = owner_entry.surfaces.get(surf_idx)
            && let Some(surf_node) = node_at_path(root, &surf_meta.path)
            && let BlockContent::Surface { elements, .. } = &surf_node.content
        {
            title.hash(&mut hasher);
            let picked = DebugPick(elements.as_slice(), &rel_indices);
            hash_fmt(format_args!("{rect:?}{picked:?}"), &mut hasher);
            let members = group_member_ids_from_indices(elements.as_slice(), &rel_indices);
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
    owner_entry.doc_id.hash(&mut hasher);
    hash_debug(
        &(&frame_node.content, frame_member_ids(frame_node)),
        &mut hasher,
    );
    if let BlockContent::Frame { xywh, .. } = &frame_node.content
        && let Some(frect) = parse_xywh_rect(xywh)
        && frect.2 > 1.0
        && frect.3 > 1.0
    {
        let mut tracked_spatial =
            collect_spatial_in_frame(&owner_entry.spatial, excluded_spatial_idx, frect);
        for (surf_meta, resolved) in owner_entry
            .surfaces
            .iter()
            .zip(&bounds_entry.resolved_surfaces)
        {
            let Some(node) = node_at_path(root, &surf_meta.path) else {
                continue;
            };
            if let BlockContent::Surface { elements, .. } = &node.content {
                let (rel_indices, inc_ids) = collect_frame_relevant_surface_indices(
                    frame_node,
                    frect,
                    &tracked_spatial,
                    elements.as_slice(),
                    resolved,
                    &surf_meta.reverse_parents,
                );
                for id in &inc_ids {
                    if let Some(b) = resolved.all_bounds.get(id) {
                        hash_debug(b, &mut hasher);
                    }
                }
                tracked_spatial.extend(inc_ids);
                hash_debug(&DebugPick(elements.as_slice(), &rel_indices), &mut hasher);
            }
        }
        for (sp_idx, sp) in crate::edgeless::spatial_blocks(root)
            .into_iter()
            .enumerate()
        {
            if Some(sp_idx) != excluded_spatial_idx {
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
    pub(super) fn surface_ref_fingerprint_cached(
        &self,
        reference: &str,
        surface_ref_block_id: &str,
    ) -> u64 {
        SurfaceRefPassScope::with_cache(|cache| {
            surface_ref_fingerprint_with_cache(
                self.input.snapshot,
                self.input.doc_directory,
                reference,
                surface_ref_block_id,
                cache,
            )
        })
    }

    pub(super) fn surface_ref_body(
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

    fn test_shape(id: &str, xywh: [f64; 4]) -> blocksuite_playground_doc::read::SurfaceElement {
        use blocksuite_playground_doc::read::{
            ColorValue, ShapeStyle, ShapeType, StrokeStyle, SurfaceElement, SurfaceElementKind,
            SurfaceShape, TextAlign, VerticalAlign,
        };
        SurfaceElement {
            id: id.to_string(),
            index: "a0".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                radius: 0.0,
                xywh,
                filled: true,
                fill_color: ColorValue::Single("#fff".into()),
                stroke_color: ColorValue::Single("#000".into()),
                stroke_width: 2.0,
                stroke_style: StrokeStyle::Solid,
                shape_style: ShapeStyle::General,
                roughness: 0.0,
                text: RichText::default(),
                text_display: false,
                color: ColorValue::Single("#111".into()),
                font_family: "Inter".into(),
                font_size: 14.0,
                font_weight: "400".into(),
                font_style: "normal".into(),
                text_align: TextAlign::Center,
                text_vertical_align: VerticalAlign::Center,
                padding: [0.0, 0.0],
            }),
        }
    }

    fn test_connector(
        id: &str,
        src: Option<&str>,
        dst: Option<&str>,
    ) -> blocksuite_playground_doc::read::SurfaceElement {
        use blocksuite_playground_doc::read::{
            ColorValue, ConnectorEndpoint, ConnectorLabelConstraints, ConnectorLabelOffset,
            ConnectorLabelStyle, ConnectorMode, EndpointStyle, StrokeStyle, SurfaceConnector,
            SurfaceElement, SurfaceElementKind, TextAlign,
        };
        SurfaceElement {
            id: id.to_string(),
            index: "a1".to_string(),
            hidden: false,
            locked_by_self: false,
            seed: 2,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind: SurfaceElementKind::Connector(SurfaceConnector {
                rough: false,
                mode: ConnectorMode::Straight,
                source: ConnectorEndpoint {
                    id: src.map(str::to_string),
                    position: Some([0.0, 0.5]),
                },
                target: ConnectorEndpoint {
                    id: dst.map(str::to_string),
                    position: Some([1.0, 0.5]),
                },
                stroke: ColorValue::Single("#000".into()),
                stroke_width: 2.0,
                stroke_style: StrokeStyle::Solid,
                roughness: 0.0,
                front_endpoint_style: EndpointStyle::None,
                rear_endpoint_style: EndpointStyle::Arrow,
                text: RichText::default(),
                label_display: false,
                label_xywh: None,
                label_offset: ConnectorLabelOffset {
                    distance: 0.5,
                    anchor: "middle".to_string(),
                },
                label_constraints: ConnectorLabelConstraints {
                    has_max_width: false,
                    max_width: 0.0,
                },
                label_style: ConnectorLabelStyle {
                    color: ColorValue::Single("#000".into()),
                    font_family: "Inter".into(),
                    font_size: 12.0,
                    font_weight: "400".into(),
                    font_style: "normal".into(),
                    text_align: TextAlign::Center,
                },
            }),
        }
    }

    #[test]
    fn relevant_surface_indices_preserve_cyclic_multi_parent_and_one_hop_connector_semantics() {
        use super::{
            DebugPick, collect_frame_relevant_surface_indices, hash_debug, hash_fmt,
            surface_ref_fingerprint,
        };
        use crate::block_flow::layout::{ResolvedSurfaceCache, SurfaceRefPassCache};
        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, MindmapLayoutType, MindmapNodeDetail, MindmapStyle,
            NoteDisplayMode, PageSnapshot, SurfaceElement, SurfaceElementKind, SurfaceMindmap,
        };
        use std::collections::HashMap;

        let mut mm_nodes = BTreeMap::new();
        mm_nodes.insert(
            "mm-root".to_string(),
            MindmapNodeDetail {
                index: "a0".to_string(),
                parent: None,
                collapsed: true,
            },
        );
        mm_nodes.insert(
            "mm-collapsed-leaf".to_string(),
            MindmapNodeDetail {
                index: "a1".to_string(),
                parent: Some("mm-root".to_string()),
                collapsed: false,
            },
        );

        let elements = vec![
            test_shape("in-frame", [10.0, 10.0, 40.0, 40.0]),
            test_shape("outside-bound", [500.0, 500.0, 40.0, 40.0]),
            test_shape("mm-root", [600.0, 600.0, 60.0, 40.0]),
            test_shape("mm-collapsed-leaf", [700.0, 700.0, 60.0, 40.0]),
            test_shape("unrelated-far", [2000.0, 2000.0, 40.0, 40.0]),
            test_connector("conn-cross", Some("in-frame"), Some("mm-collapsed-leaf")),
            test_connector("conn-outer-group", Some("g-outer"), Some("unrelated-far")),
            SurfaceElement {
                id: "mm-1".to_string(),
                index: "a2".to_string(),
                hidden: false,
                locked_by_self: false,
                seed: 3,
                rotate: 0.0,
                props: BTreeMap::new(),
                kind: SurfaceElementKind::Mindmap(SurfaceMindmap {
                    layout_type: MindmapLayoutType::Right,
                    style: MindmapStyle::One,
                    nodes: mm_nodes,
                }),
            },
            SurfaceElement {
                id: "g-a".to_string(),
                index: "a3".to_string(),
                hidden: false,
                locked_by_self: false,
                seed: 4,
                rotate: 0.0,
                props: BTreeMap::new(),
                kind: SurfaceElementKind::Group {
                    title: RichText::default(),
                    children: vec!["in-frame".into(), "g-b".into()],
                },
            },
            SurfaceElement {
                id: "g-b".to_string(),
                index: "a4".to_string(),
                hidden: false,
                locked_by_self: false,
                seed: 5,
                rotate: 0.0,
                props: BTreeMap::new(),
                kind: SurfaceElementKind::Group {
                    title: RichText::default(),
                    children: vec!["in-frame".into(), "g-a".into()],
                },
            },
            SurfaceElement {
                id: "g-outer".to_string(),
                index: "a5".to_string(),
                hidden: false,
                locked_by_self: false,
                seed: 6,
                rotate: 0.0,
                props: BTreeMap::new(),
                kind: SurfaceElementKind::Group {
                    title: RichText::default(),
                    children: vec!["g-a".into()],
                },
            },
        ];

        let frame_node = BlockNode {
            id: "frame-1".into(),
            flavour: "affine:frame".into(),
            version: Some(1),
            content: BlockContent::Frame {
                title: RichText::default(),
                xywh: "[0,0,100,100]".into(),
            },
            props: BTreeMap::new(),
            children: vec![],
        };

        let (all_bounds, collapsed_hidden) =
            crate::surface::resolve_surface_element_bounds(&elements, &BTreeMap::new());
        assert!(collapsed_hidden.contains("mm-collapsed-leaf"));
        let visible_shape_indices = elements
            .iter()
            .enumerate()
            .filter_map(|(idx, el)| {
                if !el.hidden
                    && !collapsed_hidden.contains(&el.id)
                    && let SurfaceElementKind::Shape(s) = &el.kind
                {
                    Some((idx, s.shape_type))
                } else {
                    None
                }
            })
            .collect();
        let resolved = ResolvedSurfaceCache {
            all_bounds,
            collapsed_hidden,
            visible_shape_indices,
        };
        let mut reverse_parents: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, el) in elements.iter().enumerate() {
            if el.hidden {
                continue;
            }
            match &el.kind {
                SurfaceElementKind::Group { children, .. } => {
                    for c in children {
                        reverse_parents.entry(c.clone()).or_default().push(idx);
                    }
                }
                SurfaceElementKind::Mindmap(mm) => {
                    for nid in mm.nodes.keys() {
                        reverse_parents.entry(nid.clone()).or_default().push(idx);
                    }
                }
                _ => {}
            }
        }

        let (rel_indices, inc) = collect_frame_relevant_surface_indices(
            &frame_node,
            (0.0, 0.0, 100.0, 100.0),
            &std::collections::BTreeSet::new(),
            &elements,
            &resolved,
            &reverse_parents,
        );
        let rel_ids: Vec<&str> = rel_indices
            .iter()
            .map(|&i| elements[i].id.as_str())
            .collect();
        // `conn-cross` pulls in `mm-collapsed-leaf` (1-hop without `!collapsed_hidden`) and
        // Stage 3 pulls in `mm-1`, cyclic `g-a` <-> `g-b`, and `g-outer`, while `conn-outer-group`
        // and `unrelated-far` MUST NOT be pulled in by Stage 3.
        assert_eq!(
            rel_ids,
            vec![
                "in-frame",
                "mm-collapsed-leaf",
                "conn-cross",
                "mm-1",
                "g-a",
                "g-b",
                "g-outer"
            ]
        );
        assert!(!inc.contains("conn-outer-group"));
        assert!(!inc.contains("unrelated-far"));

        // `DebugPick` must produce the exact bitwise `u64` hash of `&Vec<SurfaceElement>`.
        let rel_cloned: Vec<SurfaceElement> =
            rel_indices.iter().map(|&i| elements[i].clone()).collect();
        let mut h_pick = DefaultHasher::new();
        let mut h_vec = DefaultHasher::new();
        hash_debug(&DebugPick(&elements, &rel_indices), &mut h_pick);
        hash_debug(&rel_cloned, &mut h_vec);
        assert_eq!(h_pick.finish(), h_vec.finish());

        let rect = (0.0_f32, 0.0_f32, 100.0_f32, 100.0_f32);
        let mut h_fmt_pick = DefaultHasher::new();
        let mut h_fmt_vec = DefaultHasher::new();
        let picked = DebugPick(&elements, &rel_indices);
        hash_fmt(format_args!("{rect:?}{picked:?}"), &mut h_fmt_pick);
        hash_fmt(format_args!("{rect:?}{rel_cloned:?}"), &mut h_fmt_vec);
        assert_eq!(h_fmt_pick.finish(), h_fmt_vec.finish());

        // Same-Note vs Cross-Note isolation + non-Frame Group/Mindmap target fingerprinting.
        let sr = |id: &str, reference: &str| BlockNode {
            id: id.into(),
            flavour: "affine:surface-ref".into(),
            version: Some(1),
            content: BlockContent::SurfaceRef {
                reference: reference.into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
            props: BTreeMap::new(),
            children: vec![],
        };
        let snap = PageSnapshot {
            doc_id: "doc-1".into(),
            root: Some(BlockNode {
                id: "page-1".into(),
                flavour: "affine:page".into(),
                version: Some(1),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                props: BTreeMap::new(),
                children: vec![
                    BlockNode {
                        id: "note-a".into(),
                        flavour: "affine:note".into(),
                        version: Some(1),
                        content: BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: "[0,0,80,80]".into(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![
                            sr("sr-1", "frame-1"),
                            sr("sr-2", "frame-1"),
                            sr("sr-group", "g-a"),
                            sr("sr-mm", "mm-1"),
                        ],
                    },
                    BlockNode {
                        id: "note-b".into(),
                        flavour: "affine:note".into(),
                        version: Some(1),
                        content: BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: "[10,10,80,80]".into(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![sr("sr-3", "frame-1")],
                    },
                    BlockNode {
                        id: "surface-1".into(),
                        flavour: "affine:surface".into(),
                        version: Some(1),
                        content: BlockContent::Surface {
                            element_count: elements.len(),
                            elements,
                        },
                        props: BTreeMap::new(),
                        children: vec![frame_node],
                    },
                ],
            }),
            detached: vec![],
            surface_ref_registration: Default::default(),
        };

        let fp_1 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-1");
        let fp_2 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-2");
        let fp_3 = surface_ref_fingerprint(&snap, None, "frame-1", "sr-3");
        let fp_group = surface_ref_fingerprint(&snap, None, "g-a", "sr-group");
        let fp_mm = surface_ref_fingerprint(&snap, None, "mm-1", "sr-mm");
        assert_ne!(fp_1, 0);
        assert_eq!(fp_1, fp_2, "same Note cards must share fingerprint");
        assert_ne!(
            fp_1, fp_3,
            "cross-Note cards exclude different Notes and must differ"
        );
        assert_ne!(fp_group, 0);
        assert_ne!(fp_mm, 0);

        let mut pass_cache = SurfaceRefPassCache::default();
        let (_, ex_1, b_1) = pass_cache.resolve(&snap, None, "frame-1", "sr-1").unwrap();
        let (_, ex_2, b_2) = pass_cache.resolve(&snap, None, "frame-1", "sr-2").unwrap();
        let (_, ex_3, b_3) = pass_cache.resolve(&snap, None, "frame-1", "sr-3").unwrap();
        assert_eq!(ex_1, ex_2);
        assert_ne!(ex_1, ex_3);
        assert!(std::rc::Rc::ptr_eq(&b_1, &b_2));
        assert!(!std::rc::Rc::ptr_eq(&b_1, &b_3));
    }
}
