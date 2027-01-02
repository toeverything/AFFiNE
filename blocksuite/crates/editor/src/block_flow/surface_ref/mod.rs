//! Layout and cache fingerprinting for `affine:surface-ref` whiteboard preview cards.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, PageSnapshot, SurfaceElement, SurfaceElementKind,
};

use crate::{
    directory::WorkspaceDocDirectory,
    i18n::{Key, Locale},
    surface::WorldBounds,
};

use super::{
    BlockBody, BlockFlow, FlowInput, FlowKind, FlowLayout, FlowPass, FlowRect, InlineAlign,
    InlineStyle, Prim, ScaledEdgelessTextPrim, ScaledNotePrim,
    inline::truncate_to_width,
    layout::{
        DebugPick, ResolvedSurfaceCache, SurfaceRefBoundsEntry, SurfaceRefOwnerEntry,
        SurfaceRefPassCache, SurfaceRefPassScope, collect_spatial_in_frame, node_at_path,
    },
};

#[cfg(test)]
use super::{
    BlockPaint, EquationDraft, FormFactor, ImageSlot, PdfPreviewPage,
    collect_image_affected_blocks, rgba_pixels_to_render_image,
};

mod placeholder;
#[cfg(test)]
mod placeholder_tests;
#[cfg(test)]
mod preview_tests;
mod render;

pub(super) use render::{FittedText, SURFACE_REF_CYCLE_SENTINEL};
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_tests;

pub(super) fn parse_xywh_rect(raw: &str) -> Option<(f32, f32, f32, f32)> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    let mut parts = trimmed.split(',').map(|s| s.trim().parse::<f32>().ok());
    let x = parts.next()??;
    let y = parts.next()??;
    let w = parts.next()??;
    let h = parts.next()??;
    if parts.next().is_some() || ![x, y, w, h].into_iter().all(f32::is_finite) {
        return None;
    }
    Some((x, y, w, h))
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

/// Bounds used to focus the referenced element when opening its whiteboard.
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
    let (owner_entry, _, bounds_entry) = cache.resolve(snapshot, None, reference, "", None)?;
    let owner_root = owner_entry.owner_root(snapshot)?;
    find_surface_target_indices(owner_root, &owner_entry, &bounds_entry, reference)
        .filter(|(_, _, (_, _, w, h), _)| *w > 0.0 && *h > 0.0)
        .map(|(_, title, (x, y, w, h), _)| {
            let top = match title {
                TargetTitle::Named(_) | TargetTitle::Label(Key::EditorSurfaceRefGroup) => 34.0,
                _ => 12.0,
            };
            (x - 12.0, y - top, w + 24.0, h + top + 12.0)
        })
}

/// Fallback lookup for `affine:surface-ref` pointing to a surface `Group` or individual
/// whiteboard element (shape, text, brush, mindmap) rather than an `affine:frame` block.
fn find_surface_target_indices(
    root: &BlockNode,
    owner_entry: &SurfaceRefOwnerEntry,
    bounds_entry: &SurfaceRefBoundsEntry,
    reference: &str,
) -> Option<(usize, TargetTitle, (f32, f32, f32, f32), Vec<usize>)> {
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
        let Some(target) = elements
            .iter()
            .find(|e| e.id == reference && !e.hidden && !resolved.collapsed_hidden.contains(&e.id))
        else {
            continue;
        };
        let inc = descendant_ids(elements, &resolved.collapsed_hidden, &target.id);
        let info = crate::directory::surface_element_target_info(target, elements);
        let title = match info.kind {
            crate::directory::SurfaceRefTargetKind::Group => match info.title {
                Some(title) => TargetTitle::Named(title),
                None => TargetTitle::Label(Key::EditorSurfaceRefGroup),
            },
            crate::directory::SurfaceRefTargetKind::Mindmap => {
                TargetTitle::Label(Key::EditorSurfaceRefMindmap)
            }
            _ => TargetTitle::Label(Key::EditorSurfaceRefElement),
        };
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for id in &inc {
            if let Some(wb) = resolved.all_bounds.get(id) {
                let [x, y, w, h] = wb.aabb().xywh;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
            }
        }
        let rect = if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
            (
                min_x as f32,
                min_y as f32,
                (max_x - min_x) as f32,
                (max_y - min_y) as f32,
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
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
    elements: &[SurfaceElement],
    collapsed_hidden: &BTreeSet<String>,
    id: &str,
) -> BTreeSet<String> {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    let by_id: std::collections::HashMap<&str, _> = elements
        .iter()
        .map(|element| (element.id.as_str(), element))
        .collect();
    let mut found = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        let element = by_id.get(id);
        if element.is_some_and(|e| e.hidden)
            || collapsed_hidden.contains(id)
            || !found.insert(id.to_owned())
        {
            continue;
        }
        match element.map(|e| &e.kind) {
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

fn selected_connector_endpoints<'a>(
    elements: &'a [SurfaceElement],
    indices: &'a [usize],
) -> impl Iterator<Item = &'a str> {
    indices
        .iter()
        .filter_map(|&index| match &elements[index].kind {
            SurfaceElementKind::Connector(connector) => Some([
                connector.source.id.as_deref(),
                connector.target.id.as_deref(),
            ]),
            _ => None,
        })
        .flatten()
        .flatten()
}

pub(super) fn xywh_intersects(
    [x, y, w, h]: [f64; 4],
    (fx, fy, fw, fh): (f32, f32, f32, f32),
) -> bool {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    !(x + w < fx || x > fx + fw || y + h < fy || y > fy + fh)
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
        None,
    )
}

fn surface_ref_fingerprint_with_cache(
    snapshot: &PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
    surface_ref_block_id: &str,
    cache: &mut SurfaceRefPassCache,
    pass: Option<&FlowPass<'_>>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let Some((owner_entry, excluded_spatial_idx, bounds_entry)) =
        cache.resolve(snapshot, directory, reference, surface_ref_block_id, pass)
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
            let resolved = &bounds_entry.resolved_surfaces[surf_idx];
            for id in selected_connector_endpoints(elements, &rel_indices) {
                hash_debug(&resolved.all_bounds.get(id), &mut hasher);
            }
            let members = group_member_ids_from_indices(elements.as_slice(), &rel_indices);
            for (sp_idx, sp) in crate::edgeless::spatial_blocks(root)
                .into_iter()
                .enumerate()
            {
                if Some(sp_idx) != excluded_spatial_idx && members.contains(&sp.id) {
                    hash_spatial_preview(sp, bounds_entry.external_bounds.get(&sp.id), &mut hasher);
                }
            }
        }
        // A target can exist even when it has no drawable bounds.
        return hasher.finish();
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    owner_entry.doc_id.hash(&mut hasher);
    hash_debug(
        &(
            &frame_node.content,
            frame_node.props.get("prop:background"),
            frame_member_ids(frame_node),
        ),
        &mut hasher,
    );
    if let BlockContent::Frame { xywh, .. } = &frame_node.content
        && let Some(frect) = parse_xywh_rect(xywh)
        && frect.2 > 1.0
        && frect.3 > 1.0
    {
        let mut tracked_spatial =
            collect_spatial_in_frame(&owner_entry.spatial, &bounds_entry, frect);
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
                    hash_spatial_preview(sp, bounds_entry.external_bounds.get(&sp.id), &mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

fn hash_spatial_preview(
    node: &BlockNode,
    bounds: Option<&WorldBounds>,
    hasher: &mut impl std::hash::Hasher,
) {
    if matches!(node.content, BlockContent::EdgelessText { .. }) {
        hash_debug(
            &(&node.id, &node.content, &node.props, &node.children, bounds),
            hasher,
        );
    } else {
        hash_debug(
            &(
                &node.id,
                &node.content,
                crate::edgeless::block_index(node),
                crate::edgeless::prop_f32(node, "prop:rotate", 0.0).to_bits(),
                crate::edgeless::note_scale(node).to_bits(),
                crate::edgeless::note_collapse(node),
                crate::edgeless::note_collapsed_height(node).map(f64::to_bits),
                &node.children,
            ),
            hasher,
        );
    }
}

impl FlowPass<'_> {
    pub(super) fn surface_ref_fingerprint_cached(
        &self,
        reference: &str,
        surface_ref_block_id: &str,
    ) -> u64 {
        if self.visited_embeds.contains(SURFACE_REF_CYCLE_SENTINEL) {
            return 0;
        }
        SurfaceRefPassScope::with_cache(|cache| {
            surface_ref_fingerprint_with_cache(
                self.input.snapshot,
                self.input.doc_directory,
                reference,
                surface_ref_block_id,
                cache,
                Some(self),
            )
        })
    }
}

/// Visit blocks that can supply content to a reference card.
/// Track text outside frames because a child edit can grow text into a frame.
pub(super) fn for_each_surface_ref_preview_block(
    snapshot: &PageSnapshot,
    directory: Option<&dyn WorkspaceDocDirectory>,
    reference: &str,
    surface_ref_block_id: &str,
    mut visit: impl FnMut(&PageSnapshot, &BlockNode),
) {
    let cached = SurfaceRefPassScope::with_cache(|cache| {
        cache.resolve(snapshot, directory, reference, surface_ref_block_id, None)
    });
    let Some((owner_entry, excluded_spatial_idx, bounds_entry)) = cached else {
        return;
    };
    let owner_snapshot = owner_entry.owner_snapshot(snapshot);
    let Some(root) = owner_snapshot.root.as_ref() else {
        return;
    };
    let members = if let Some(frame_node) = owner_entry
        .frame_paths
        .get(reference)
        .and_then(|path| node_at_path(root, path))
    {
        let BlockContent::Frame { xywh, .. } = &frame_node.content else {
            return;
        };
        let Some(frect) = parse_xywh_rect(xywh) else {
            return;
        };
        if frect.2 <= 1.0 || frect.3 <= 1.0 {
            return;
        }
        let mut members = collect_spatial_in_frame(&owner_entry.spatial, &bounds_entry, frect);
        members.extend(
            owner_entry
                .spatial
                .iter()
                .filter(|sp| sp.is_edgeless_text)
                .map(|sp| sp.id.clone()),
        );
        members
    } else if let Some((surf_idx, _, _, rel_indices)) =
        find_surface_target_indices(root, &owner_entry, &bounds_entry, reference)
        && !rel_indices.is_empty()
        && let Some(surf_meta) = owner_entry.surfaces.get(surf_idx)
        && let Some(surf_node) = node_at_path(root, &surf_meta.path)
        && let BlockContent::Surface { elements, .. } = &surf_node.content
    {
        let mut members = group_member_ids_from_indices(elements, &rel_indices);
        members.extend(
            selected_connector_endpoints(elements, &rel_indices)
                .filter(|id| {
                    owner_entry
                        .descendant_to_spatial
                        .get(*id)
                        .and_then(|&sp_idx| owner_entry.spatial.get(sp_idx))
                        .is_some_and(|sp| sp.is_edgeless_text && sp.id == *id)
                })
                .map(str::to_owned),
        );
        members
    } else {
        return;
    };

    for (block, _) in preview_blocks(
        root,
        &bounds_entry.external_bounds,
        &members,
        excluded_spatial_idx,
    ) {
        visit(owner_snapshot, block);
    }
}

fn preview_blocks<'a>(
    root: &'a BlockNode,
    external_bounds: &'a BTreeMap<String, WorldBounds>,
    members: &BTreeSet<String>,
    excluded_spatial_idx: Option<usize>,
) -> impl Iterator<Item = (&'a BlockNode, &'a WorldBounds)> {
    crate::edgeless::spatial_blocks(root)
        .into_iter()
        .enumerate()
        .filter_map(move |(idx, node)| {
            if Some(idx) == excluded_spatial_idx
                || !matches!(
                    node.content,
                    BlockContent::Note { .. } | BlockContent::EdgelessText { .. }
                )
                || !members.contains(&node.id)
            {
                return None;
            }
            let bounds = external_bounds.get(&node.id)?;
            (matches!(node.content, BlockContent::EdgelessText { .. })
                || (bounds.xywh[2] > 1.0 && bounds.xywh[3] > 1.0))
                .then_some((node, bounds))
        })
}
