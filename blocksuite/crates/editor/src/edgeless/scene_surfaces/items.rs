//! Paint-order `SpatialItemInfo` assembly and live-override geometry patching for Edgeless surfaces.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, NoteDisplayMode, SurfaceElement, SurfaceElementKind,
};
use ui::Window;

use crate::surface::{
    SurfaceLayout, group_title_world_rect, measure_group_title_metrics, normalize_group_title,
};

use super::{SurfaceCardRegistry, is_registered_surface_card, spatial_blocks_with};

use super::{
    CachedSurfaces, EdgelessAuthoringState, EdgelessRenderInput, GroupTitleMeta, LiveGeomOverride,
    PaintItem, SpatialItemInfo, SpatialItemKind, SpatialSceneSlices, WorldRect,
    empty_painted_items, is_spatial_surface_block, parse_xywh, prop_bool, world_rect,
};

type SlotGeom = (WorldRect, f32, f32, f32, Option<WorldRect>);

fn slot_geom(i: &SpatialItemInfo) -> SlotGeom {
    (
        i.rect,
        i.rotate_deg,
        i.scale,
        i.stroke_width,
        i.title_pill_rect,
    )
}

fn set_slot_geom(item: &mut SpatialItemInfo, geom: SlotGeom) {
    (item.rect, item.rotate_deg, item.scale) = (geom.0, geom.1, geom.2);
    (item.stroke_width, item.title_pill_rect) = (geom.3, geom.4);
}

/// Patch the live copy of the cached items for a drag frame in O(N) compares and O(K) writes.
/// The cached items stay clean: each frame first restores the slots that the last frame changed.
pub(super) fn patch_live_items(
    cached: &mut CachedSurfaces,
    authoring: &mut EdgelessAuthoringState,
    layouts: &[SurfaceLayout],
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    slices: &SpatialSceneSlices<'_>,
    zoom: f32,
) -> Option<Rc<[SpatialItemInfo]>> {
    if layouts.len() != cached.layouts.len()
        || cached.slot_sources.len() != cached.painted_items.len()
        || !(layouts.iter().zip(cached.layouts.iter())).all(|(a, b)| a.item_ids().eq(b.item_ids()))
    {
        return None;
    }
    authoring.painted_items = empty_painted_items();
    authoring.painted_index_owner = None;
    let clean = &cached.painted_items;
    let mut live = (cached.live_painted_items.take()).unwrap_or_else(|| Rc::clone(clean));
    let saved_aabbs = authoring.take_polyline_aabbs_if_owner(&live);
    let items = Rc::make_mut(&mut live);
    let mut polyline_changed = false;
    for slot in cached.live_dirty_slots.drain(..) {
        if let (Some(item), Some(base)) = (items.get_mut(slot), clean.get(slot)) {
            set_slot_geom(item, slot_geom(base));
            if item.polyline != base.polyline {
                item.polyline.clone_from(&base.polyline);
                polyline_changed = true;
            }
        }
    }
    let mut group_cursor = 0usize;
    for (slot, (&source, base)) in cached.slot_sources.iter().zip(clean.iter()).enumerate() {
        while cached
            .group_titles
            .get(group_cursor)
            .is_some_and(|m| m.slot < slot)
        {
            group_cursor += 1;
        }
        let mut geom = slot_geom(base);
        let mut polyline = None;
        match source {
            PaintItem::Frame(i) => {
                let f = slices.frames.get(i)?;
                (geom.0, geom.4) = (f.rect, (!f.title_hidden).then_some(f.title_pill_rect));
            }
            PaintItem::Note(i) => {
                let n = slices.notes.get(i)?;
                (geom.0, geom.2) = (n.rect, n.scale);
            }
            PaintItem::Text(i) => {
                let t = slices.texts.get(i)?;
                (geom.0, geom.1, geom.2) = (t.rect, t.rotate_deg, t.scale);
            }
            PaintItem::SurfaceBlock(i) => {
                let b = slices.surface_blocks.get(i)?;
                (geom.0, geom.1, geom.2) = (b.rect, b.rotate_deg, b.scale);
            }
            PaintItem::Surface(l, i) => {
                let (layout, clean_layout) = (layouts.get(l)?, cached.layouts.get(l)?);
                let ov = live_overrides.get(base.id.as_str());
                let [x, y, w, h] = layout.item_local_xywh(i);
                geom.0 = match (ov, base.kind) {
                    (Some(o), _) => o.rect,
                    (None, SpatialItemKind::Connector) => world_rect(layout.item_bounds(i)),
                    (None, SpatialItemKind::Group) if layout.group_id(i).is_none() => {
                        world_rect(layout.item_bounds(i))
                    }
                    (None, _) => WorldRect::new(x as f32, y as f32, w as f32, h as f32),
                };
                geom.1 = ov.and_then(|o| o.rotate_deg).unwrap_or(base.rotate_deg);
                geom.3 = layout.item_stroke_width(i);
                geom.4 = if base.kind == SpatialItemKind::Group && layout.group_id(i).is_some() {
                    cached
                        .group_titles
                        .get(group_cursor)
                        .filter(|m| m.slot == slot)
                        .and_then(|meta| {
                            (!meta.locked && meta.untruncated_screen_w > 0.0).then(|| {
                                group_title_world_rect(
                                    geom.0,
                                    meta.untruncated_screen_w,
                                    meta.screen_h,
                                    zoom,
                                )
                            })
                        })
                } else {
                    None
                };
                let points = layout.item_polyline(i);
                polyline = (!std::ptr::eq(points, clean_layout.item_polyline(i))
                    && points != base.polyline.as_slice())
                .then_some(points);
            }
        }
        if geom == slot_geom(base) && polyline.is_none() {
            continue;
        }
        let item = items.get_mut(slot)?;
        set_slot_geom(item, geom);
        if let Some(points) = polyline {
            item.polyline.clear();
            item.polyline.extend_from_slice(points);
            polyline_changed = true;
        }
        cached.live_dirty_slots.push(slot);
    }
    if !polyline_changed && let Some(aabbs) = saved_aabbs {
        authoring.restore_polyline_aabbs(&live, aabbs);
    }
    cached.live_painted_items = Some(Rc::clone(&live));
    Some(live)
}

pub(super) fn spatial_item_id<'a>(
    slices: &SpatialSceneSlices<'a>,
    item: PaintItem,
) -> Option<&'a str> {
    match item {
        PaintItem::Frame(i) => slices.frames.get(i).map(|f| f.id.as_str()),
        PaintItem::Note(i) => slices.notes.get(i).map(|n| n.id.as_str()),
        PaintItem::Text(i) => slices.texts.get(i).map(|t| t.id.as_str()),
        PaintItem::SurfaceBlock(i) => slices.surface_blocks.get(i).map(|b| b.id.as_str()),
        PaintItem::Surface(_, _) => None,
    }
}

fn block_spatial_item(
    id: &str,
    kind: SpatialItemKind,
    rect: WorldRect,
    rotate_deg: f32,
    index: &str,
    scale: f32,
    frame_children: Vec<String>,
    parent_group_id: Option<String>,
    title_pill_rect: Option<WorldRect>,
    locked: bool,
) -> SpatialItemInfo {
    SpatialItemInfo {
        id: id.to_owned(),
        kind,
        shape_type: None,
        surface_id: None,
        rect,
        rotate_deg,
        index: index.to_owned(),
        scale,
        stroke_width: 1.0,
        polyline: Vec::new(),
        frame_children,
        group_children: Vec::new(),
        parent_group_id,
        title_pill_rect,
        locked,
        in_mindmap: false,
        is_mindmap_container: false,
    }
}

pub(super) fn reconstruct_spatial_order(
    root: &BlockNode,
    surface_cards: &SurfaceCardRegistry,
    slices: &SpatialSceneSlices<'_>,
) -> Vec<PaintItem> {
    let total =
        slices.frames.len() + slices.notes.len() + slices.texts.len() + slices.surface_blocks.len();
    let mut order = Vec::with_capacity(total);
    let (mut fi, mut ni, mut ti, mut si) = (0usize, 0usize, 0usize, 0usize);
    for child in spatial_blocks_with(root, surface_cards) {
        match &child.content {
            BlockContent::Frame { xywh, .. }
                if parse_xywh(xywh).is_some() && fi < slices.frames.len() =>
            {
                order.push(PaintItem::Frame(fi));
                fi += 1;
            }
            BlockContent::Note {
                display_mode,
                hidden: false,
                ..
            } if *display_mode != NoteDisplayMode::DocOnly && ni < slices.notes.len() => {
                order.push(PaintItem::Note(ni));
                ni += 1;
            }
            BlockContent::EdgelessText { xywh }
                if parse_xywh(xywh).is_some() && ti < slices.texts.len() =>
            {
                order.push(PaintItem::Text(ti));
                ti += 1;
            }
            _ if (is_spatial_surface_block(child)
                || is_registered_surface_card(child, surface_cards))
                && slices
                    .surface_blocks
                    .get(si)
                    .is_some_and(|b| b.id == child.id) =>
            {
                order.push(PaintItem::SurfaceBlock(si));
                si += 1;
            }
            _ => {}
        }
    }
    order
}

pub(super) struct BuiltItems {
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) slot_sources: Box<[PaintItem]>,
    pub(super) frame_item_slots: Box<[(usize, usize)]>,
    pub(super) group_titles: Rc<[GroupTitleMeta]>,
    pub(super) has_groups: bool,
}

pub(super) fn build_painted_items(
    authoring: &mut EdgelessAuthoringState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    zoom: f32,
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    slices: &SpatialSceneSlices<'_>,
    surface_nodes: &[(&str, &[SurfaceElement])],
    layouts: &[SurfaceLayout],
    order: &[PaintItem],
) -> BuiltItems {
    authoring.image_ids.clear();
    authoring.rotatable_card_ids.clear();
    authoring.mindmap_branches.clear();
    let mut built_items = Vec::with_capacity(order.len());
    let mut painted_index_map = HashMap::with_capacity(order.len());
    let mut frame_item_slots = Vec::with_capacity(slices.frames.len());
    let mut group_titles = Vec::new();
    let mut slot_sources = Vec::with_capacity(order.len());
    let mut has_groups = false;

    let surface_elements = surface_nodes
        .iter()
        .map(|(_, elements)| elements.iter().map(|e| (e.id.as_str(), e)).collect())
        .collect::<Vec<HashMap<_, _>>>();
    let mut direct_parent_group: HashMap<&str, &str> = HashMap::new();
    let mut mindmap_of_node: HashMap<&str, (&str, bool)> = HashMap::new();
    let mut locked_group_ids: HashSet<&str> = HashSet::new();
    for (_, elements) in surface_nodes {
        for el in *elements {
            match &el.kind {
                SurfaceElementKind::Group { children, .. } => {
                    if el.locked_by_self {
                        locked_group_ids.insert(el.id.as_str());
                    }
                    for cid in children {
                        direct_parent_group.insert(cid.as_str(), el.id.as_str());
                    }
                }
                SurfaceElementKind::Mindmap(mm) => {
                    authoring.record_mindmap_branches(mm);
                    for nid in mm.nodes.keys() {
                        mindmap_of_node.insert(nid.as_str(), (el.id.as_str(), el.locked_by_self));
                    }
                }
                _ => {}
            }
        }
    }
    let has_locked_ancestor_group = |id: &str| -> bool {
        let mut cur = direct_parent_group.get(id).copied();
        for _ in 0..=16 {
            let Some(gid) = cur else { break };
            if locked_group_ids.contains(gid) {
                return true;
            }
            cur = direct_parent_group.get(gid).copied().filter(|n| *n != gid);
        }
        false
    };
    let resolve_outermost_group = |id: &str| -> Option<String> {
        let mut cur = *direct_parent_group.get(id)?;
        let mut depth = 0;
        while let Some(&next) = direct_parent_group.get(cur) {
            if next == cur || depth >= 16 {
                break;
            }
            cur = next;
            depth += 1;
        }
        Some(cur.to_string())
    };
    let need_live_ids = slices
        .frames
        .iter()
        .any(|f| f.frame_children.iter().any(|cid| cid != &f.id));
    let live_ids: HashSet<&str> = if !need_live_ids {
        HashSet::new()
    } else {
        let s = input.snapshot;
        s.root
            .iter()
            .chain(&s.detached)
            .flat_map(BlockNode::walk)
            .map(|b| b.id.as_str())
            .chain(surface_elements.iter().flat_map(|m| m.keys().copied()))
            .collect()
    };

    for item in order.iter() {
        match *item {
            PaintItem::Frame(i) => {
                let Some(f) = slices.frames.get(i) else {
                    continue;
                };
                let slot = built_items.len();
                frame_item_slots.push((slot, i));
                painted_index_map.insert(f.id.clone(), slot);
                let frame_children = (f.frame_children.iter())
                    .filter(|cid| need_live_ids && *cid != &f.id && live_ids.contains(cid.as_str()))
                    .cloned()
                    .collect();
                built_items.push(block_spatial_item(
                    &f.id,
                    SpatialItemKind::Frame,
                    f.rect,
                    0.0,
                    &f.index,
                    1.0,
                    frame_children,
                    resolve_outermost_group(&f.id),
                    (!f.title_hidden).then_some(f.title_pill_rect),
                    f.locked || has_locked_ancestor_group(&f.id),
                ));
            }
            PaintItem::Note(i) => {
                let Some(n) = slices.notes.get(i) else {
                    continue;
                };
                painted_index_map.insert(n.id.clone(), built_items.len());
                built_items.push(block_spatial_item(
                    &n.id,
                    SpatialItemKind::Note,
                    n.rect,
                    0.0,
                    &n.index,
                    n.scale,
                    Vec::new(),
                    resolve_outermost_group(&n.id),
                    None,
                    n.locked || has_locked_ancestor_group(&n.id),
                ));
            }
            PaintItem::Text(i) => {
                let Some(t) = slices.texts.get(i) else {
                    continue;
                };
                painted_index_map.insert(t.id.clone(), built_items.len());
                let locked = input
                    .snapshot
                    .block(&t.id)
                    .is_some_and(|n| prop_bool(n, "prop:lockedBySelf", false))
                    || has_locked_ancestor_group(&t.id);
                built_items.push(block_spatial_item(
                    &t.id,
                    SpatialItemKind::EdgelessText,
                    t.rect,
                    t.rotate_deg,
                    &t.index,
                    t.scale,
                    Vec::new(),
                    resolve_outermost_group(&t.id),
                    None,
                    locked,
                ));
            }
            PaintItem::SurfaceBlock(i) => {
                let (Some(b), Some(&(_, locked, is_image, is_card, rotatable))) = (
                    slices.surface_blocks.get(i),
                    slices.surface_block_flags.get(i),
                ) else {
                    continue;
                };
                if is_image {
                    authoring.image_ids.insert(b.id.clone());
                }
                if is_card && rotatable {
                    authoring.rotatable_card_ids.insert(b.id.clone());
                }
                painted_index_map.insert(b.id.clone(), built_items.len());
                built_items.push(block_spatial_item(
                    &b.id,
                    if is_card {
                        SpatialItemKind::SurfaceCard
                    } else {
                        SpatialItemKind::SurfaceBlock
                    },
                    b.rect,
                    b.rotate_deg,
                    &b.index,
                    b.scale,
                    Vec::new(),
                    resolve_outermost_group(&b.id),
                    None,
                    locked || has_locked_ancestor_group(&b.id),
                ));
            }
            PaintItem::Surface(l, i) => {
                let (Some(layout), Some(&(surface_id, _)), Some(el_map)) = (
                    layouts.get(l),
                    surface_nodes.get(l),
                    surface_elements.get(l),
                ) else {
                    continue;
                };
                let id = layout.item_id(i);
                let Some(el) = el_map.get(id) else {
                    continue;
                };
                let bounds_rect = world_rect(layout.item_bounds(i));
                let [lx, ly, lw, lh] = layout.item_local_xywh(i);
                let local_rect = WorldRect::new(lx as f32, ly as f32, lw as f32, lh as f32);
                let (kind, rect) = match &el.kind {
                    SurfaceElementKind::Shape(_) => (SpatialItemKind::Shape, local_rect),
                    SurfaceElementKind::Connector(_) => (SpatialItemKind::Connector, bounds_rect),
                    SurfaceElementKind::Brush(_) => (SpatialItemKind::Brush, local_rect),
                    SurfaceElementKind::Highlighter(_) => {
                        (SpatialItemKind::Highlighter, local_rect)
                    }
                    SurfaceElementKind::Text(_) => (SpatialItemKind::SurfaceText, local_rect),
                    SurfaceElementKind::Group { .. } => {
                        has_groups = true;
                        (SpatialItemKind::Group, local_rect)
                    }
                    SurfaceElementKind::Mindmap(_) => {
                        has_groups = true;
                        (SpatialItemKind::Group, bounds_rect)
                    }
                    SurfaceElementKind::Unknown { .. } => continue,
                };
                let final_rect = live_overrides.get(id).map_or(rect, |o| o.rect);
                let final_rot = live_overrides
                    .get(id)
                    .and_then(|o| o.rotate_deg)
                    .unwrap_or(el.rotate as f32);
                let locked =
                    el.locked_by_self
                        || has_locked_ancestor_group(&el.id)
                        || mindmap_of_node.get(el.id.as_str()).is_some_and(
                            |&(mm_id, mm_locked)| mm_locked || has_locked_ancestor_group(mm_id),
                        );
                let slot = built_items.len();
                let (group_children, title_pill_rect) = match &el.kind {
                    SurfaceElementKind::Group { title, children } => {
                        let normalized = normalize_group_title(&title.plain);
                        let metrics = measure_group_title_metrics(&normalized, input.theme, window);
                        let (untruncated_screen_w, screen_h) = metrics.unwrap_or((0.0, 0.0));
                        group_titles.push(GroupTitleMeta {
                            slot,
                            id: el.id.clone(),
                            title: normalized,
                            untruncated_screen_w,
                            screen_h,
                            locked,
                        });
                        let pill = (!locked && untruncated_screen_w > 0.0).then(|| {
                            group_title_world_rect(final_rect, untruncated_screen_w, screen_h, zoom)
                        });
                        (children.clone(), pill)
                    }
                    _ => (Vec::new(), None),
                };
                painted_index_map.insert(el.id.clone(), slot);
                built_items.push(SpatialItemInfo {
                    id: el.id.clone(),
                    kind,
                    shape_type: match &el.kind {
                        SurfaceElementKind::Shape(s) => Some(s.shape_type),
                        _ => None,
                    },
                    surface_id: Some(surface_id.to_string()),
                    rect: final_rect,
                    rotate_deg: final_rot,
                    index: el.index.clone(),
                    scale: 1.0,
                    stroke_width: layout.item_stroke_width(i),
                    polyline: layout.item_polyline(i).to_vec(),
                    frame_children: Vec::new(),
                    group_children,
                    parent_group_id: resolve_outermost_group(&el.id),
                    title_pill_rect,
                    locked,
                    in_mindmap: mindmap_of_node.contains_key(el.id.as_str()),
                    is_mindmap_container: matches!(el.kind, SurfaceElementKind::Mindmap(_)),
                });
            }
        }
        if built_items.len() > slot_sources.len() {
            slot_sources.push(*item);
        }
    }

    BuiltItems {
        painted_items: built_items.into(),
        painted_index_by_id: Rc::new(painted_index_map),
        slot_sources: slot_sources.into_boxed_slice(),
        frame_item_slots: frame_item_slots.into_boxed_slice(),
        group_titles: group_titles.into(),
        has_groups,
    }
}
