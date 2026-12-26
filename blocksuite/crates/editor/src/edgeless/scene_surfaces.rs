//! Surface layout caching, paint-order `SpatialItemInfo` assembly, group order cache, O(F) Frame pill updates,
//! and live drag frames that patch the geometry of a copy of the cached items.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, NoteDisplayMode, SurfaceElementKind,
};
use ui::Window;

use crate::{
    PlaygroundTheme,
    surface::{SurfaceLayout, SurfaceSceneInput, WorldBounds},
};

use super::{
    EdgelessAuthoringState, EdgelessCanvasState, EdgelessRenderInput, Layers, LiveGeomOverride,
    PaintEdgelessText, PaintFrame, PaintItem, PaintNote, PaintSurfaceBlock, SpatialItemInfo,
    SpatialItemKind, WorldRect, is_spatial_surface_block, parse_xywh, prop_bool, spatial_blocks,
    world_bounds, world_rect,
};

thread_local! {
    static EMPTY_PAINTED_ITEMS: Rc<[SpatialItemInfo]> = Rc::from([]);
}

pub(super) fn empty_painted_items() -> Rc<[SpatialItemInfo]> {
    EMPTY_PAINTED_ITEMS.with(Rc::clone)
}

pub(super) struct CachedSurfaces {
    pub(super) key: (u64, PlaygroundTheme, u64),
    pub(super) doc_id: String,
    pub(super) external: BTreeMap<String, WorldBounds>,
    pub(super) layouts: Rc<[SurfaceLayout]>,
    pub(super) order: Rc<[PaintItem]>,
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) slot_sources: Box<[PaintItem]>,
    frame_item_slots: Box<[(usize, usize)]>,
    spatial_counts: [usize; 4],
    pub(super) has_groups: bool,
    pub(super) live_painted_items: Option<Rc<[SpatialItemInfo]>>,
    pub(super) live_dirty_slots: Vec<usize>,
}

pub(super) struct CachedGroupOrder {
    base_order_owner: Weak<[PaintItem]>,
    hovered_group: Option<String>,
    selection_len: usize,
    selection_sig: u64,
    filtered: Rc<[PaintItem]>,
}

pub(super) struct ResolvedSurfaces {
    pub(super) layouts: Rc<[SurfaceLayout]>,
    pub(super) base_order: Rc<[PaintItem]>,
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) has_groups: bool,
}

pub(super) struct SpatialSceneSlices<'a> {
    pub(super) frames: &'a [PaintFrame],
    pub(super) notes: &'a [PaintNote],
    pub(super) texts: &'a [PaintEdgelessText],
    pub(super) surface_blocks: &'a [PaintSurfaceBlock],
    pub(super) surface_block_flags: &'a [(&'a str, bool, bool)],
    pub(super) spatial_order: Option<&'a [PaintItem]>,
}

pub(super) fn surfaces_key_matches(
    state: &EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    has_live_overrides: bool,
) -> bool {
    let key = (input.doc_rev, input.theme, input.env_rev);
    state.surfaces.as_ref().is_some_and(|cached| {
        cached.key == key && !has_live_overrides && cached.doc_id == input.snapshot.doc_id
    })
}

/// Filter surface group entries by active hover and selection, reusing the cached slice on hit.
pub(super) fn resolve_group_order(
    state: &mut EdgelessCanvasState,
    surfaces: &[SurfaceLayout],
    base_order: &Rc<[PaintItem]>,
    has_groups: bool,
    selection_sig: u64,
) -> Rc<[PaintItem]> {
    if !has_groups {
        return Rc::clone(base_order);
    }
    let hovered = state.authoring.hovered_group();
    let selection_len = state.authoring.selection.len();
    if let Some(cached) = &state.group_order
        && cached.base_order_owner.strong_count() > 0
        && std::ptr::eq(cached.base_order_owner.as_ptr(), Rc::as_ptr(base_order))
        && cached.hovered_group.as_deref() == hovered
        && cached.selection_len == selection_len
        && cached.selection_sig == selection_sig
    {
        return Rc::clone(&cached.filtered);
    }
    let authoring = &state.authoring;
    let filtered: Rc<[PaintItem]> = base_order
        .iter()
        .copied()
        .filter(|entry| match *entry {
            PaintItem::Surface(l, i) => surfaces
                .get(l)
                .and_then(|layout| layout.group_id(i))
                .is_none_or(|id| hovered == Some(id) || authoring.selection.contains(id)),
            _ => true,
        })
        .collect();
    state.group_order = Some(CachedGroupOrder {
        base_order_owner: Rc::downgrade(base_order),
        hovered_group: hovered.map(str::to_string),
        selection_len,
        selection_sig,
        filtered: Rc::clone(&filtered),
    });
    filtered
}

fn sync_frame_title_pills(
    cached: &mut CachedSurfaces,
    authoring: &mut EdgelessAuthoringState,
    frames: &[PaintFrame],
) {
    let changed = cached.frame_item_slots.iter().any(|&(slot, fi)| {
        cached.painted_items.get(slot).is_some_and(|item| {
            frames.get(fi).is_some_and(|f| {
                item.title_pill_rect != (!f.title_hidden).then_some(f.title_pill_rect)
            })
        })
    });
    if !changed {
        return;
    }
    authoring.painted_items = empty_painted_items();
    authoring.painted_index_owner = None;
    let saved_aabbs = authoring.take_polyline_aabbs_if_owner(&cached.painted_items);
    let items = Rc::make_mut(&mut cached.painted_items);
    for &(slot, fi) in &cached.frame_item_slots {
        if let (Some(item), Some(f)) = (items.get_mut(slot), frames.get(fi)) {
            item.title_pill_rect = (!f.title_hidden).then_some(f.title_pill_rect);
        }
    }
    if let Some(aabbs) = saved_aabbs {
        authoring.restore_polyline_aabbs(&cached.painted_items, aabbs);
    }
}

/// Update cached Frame `title_pill_rect` slots in O(F) during the zoom fast path.
pub(super) fn update_cached_frame_pills_for_zoom(
    state: &mut EdgelessCanvasState,
    frames: &[PaintFrame],
) -> Option<(Rc<[SpatialItemInfo]>, Rc<HashMap<String, usize>>)> {
    let cached = state.surfaces.as_mut()?;
    if cached.spatial_counts[0] != frames.len() {
        return None;
    }
    sync_frame_title_pills(cached, &mut state.authoring, frames);
    Some((
        Rc::clone(&cached.painted_items),
        Rc::clone(&cached.painted_index_by_id),
    ))
}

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
fn patch_live_items(
    cached: &mut CachedSurfaces,
    authoring: &mut EdgelessAuthoringState,
    layouts: &[SurfaceLayout],
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    slices: &SpatialSceneSlices<'_>,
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
    for (slot, (&source, base)) in cached.slot_sources.iter().zip(clean.iter()).enumerate() {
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
                geom.4 = layout.group_pill(i).map(world_rect);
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

fn spatial_item_id<'a>(slices: &SpatialSceneSlices<'a>, item: PaintItem) -> Option<&'a str> {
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
    }
}

fn reconstruct_spatial_order(root: &BlockNode, slices: &SpatialSceneSlices<'_>) -> Vec<PaintItem> {
    let total =
        slices.frames.len() + slices.notes.len() + slices.texts.len() + slices.surface_blocks.len();
    let mut order = Vec::with_capacity(total);
    let (mut fi, mut ni, mut ti, mut si) = (0usize, 0usize, 0usize, 0usize);
    for child in spatial_blocks(root) {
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
            _ if is_spatial_surface_block(child)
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

pub(super) fn resolve_surfaces_and_items(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    slices: &SpatialSceneSlices<'_>,
) -> ResolvedSurfaces {
    let key = (input.doc_rev, input.theme, input.env_rev);
    let has_live_overrides = !live_overrides.is_empty();
    let spatial_counts = [
        slices.frames.len(),
        slices.notes.len(),
        slices.texts.len(),
        slices.surface_blocks.len(),
    ];
    let external_geometry = || {
        slices
            .frames
            .iter()
            .map(|f| (f.id.as_str(), world_bounds(f.rect, 0.)))
            .chain(
                slices
                    .notes
                    .iter()
                    .map(|n| (n.id.as_str(), world_bounds(n.rect, 0.))),
            )
            .chain(
                slices
                    .texts
                    .iter()
                    .map(|t| (t.id.as_str(), world_bounds(t.rect, t.rotate_deg))),
            )
            .chain(
                slices
                    .surface_blocks
                    .iter()
                    .map(|b| (b.id.as_str(), world_bounds(b.rect, b.rotate_deg))),
            )
    };

    let same_scene = state.surfaces.as_ref().filter(|cached| {
        cached.key == key
            && cached.doc_id == input.snapshot.doc_id
            && cached.spatial_counts == spatial_counts
    });
    let external_hit = same_scene.is_some_and(|cached| {
        cached.external.len() == spatial_counts.iter().sum::<usize>()
            && external_geometry().all(|(id, bounds)| cached.external.get(id) == Some(&bounds))
    });
    let same_scene_rev = same_scene.is_some();
    if external_hit
        && !has_live_overrides
        && let Some(cached) = state.surfaces.as_mut()
    {
        cached.live_painted_items = None;
        cached.live_dirty_slots.clear();
        sync_frame_title_pills(cached, &mut state.authoring, slices.frames);
        return ResolvedSurfaces {
            layouts: Rc::clone(&cached.layouts),
            base_order: Rc::clone(&cached.order),
            painted_items: Rc::clone(&cached.painted_items),
            painted_index_by_id: Rc::clone(&cached.painted_index_by_id),
            has_groups: cached.has_groups,
        };
    }

    let external: BTreeMap<String, WorldBounds> = if external_hit {
        BTreeMap::new()
    } else {
        external_geometry()
            .map(|(id, bounds)| (id.to_owned(), bounds))
            .collect()
    };
    let previous = state
        .surfaces
        .as_ref()
        .filter(|cached| (cached.key.1, cached.key.2) == (key.1, key.2))
        .map_or(&[][..], |cached| cached.layouts.as_ref());
    let surface_input = SurfaceSceneInput {
        doc_id: &input.snapshot.doc_id,
        doc_rev: Some(input.doc_rev),
        root: input.snapshot.root.as_ref(),
        external: (state.surfaces.as_ref())
            .filter(|_| external_hit)
            .map_or(&external, |cached| &cached.external),
        overrides: live_overrides,
        theme: input.theme,
        window,
    };
    let surface_nodes = input
        .snapshot
        .root
        .iter()
        .flat_map(|root| &root.children)
        .filter_map(|node| match &node.content {
            BlockContent::Surface { elements, .. } => Some((node.id.as_str(), elements.as_slice())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let layouts: Rc<[SurfaceLayout]> = surface_nodes
        .iter()
        .map(|(id, elements)| surface_input.layout(id, elements, previous))
        .collect();
    if has_live_overrides
        && same_scene_rev
        && let Some(cached) = state.surfaces.as_mut()
        && let Some(painted_items) = patch_live_items(
            cached,
            &mut state.authoring,
            &layouts,
            live_overrides,
            slices,
        )
    {
        return ResolvedSurfaces {
            layouts,
            base_order: Rc::clone(&cached.order),
            painted_items,
            painted_index_by_id: Rc::clone(&cached.painted_index_by_id),
            has_groups: cached.has_groups,
        };
    }
    let order: Rc<[PaintItem]> = input
        .snapshot
        .root
        .as_ref()
        .map(|root| {
            let owned_order;
            let spatial_items: &[PaintItem] = match slices.spatial_order {
                Some(items) => items,
                None => {
                    owned_order = reconstruct_spatial_order(root, slices);
                    &owned_order
                }
            };
            let items = spatial_items
                .iter()
                .filter_map(|&item| Some((spatial_item_id(slices, item)?, item)))
                .chain(layouts.iter().enumerate().flat_map(|(l, layout)| {
                    layout
                        .item_ids()
                        .enumerate()
                        .map(move |(i, id)| (id, PaintItem::Surface(l, i)))
                }));
            Layers::from_root(root).merge(items)
        })
        .unwrap_or_default()
        .into();

    state.authoring.image_ids.clear();
    state.authoring.mindmap_branches.clear();
    let mut built_items = Vec::with_capacity(order.len());
    let mut painted_index_map = HashMap::with_capacity(order.len());
    let mut frame_item_slots = Vec::with_capacity(slices.frames.len());
    let mut slot_sources = Vec::with_capacity(order.len());
    let mut has_groups = false;

    let surface_elements = surface_nodes
        .iter()
        .map(|(_, elements)| elements.iter().map(|e| (e.id.as_str(), e)).collect())
        .collect::<Vec<HashMap<_, _>>>();
    let mut direct_parent_group: HashMap<&str, &str> = HashMap::new();
    let mut mindmap_of_node: HashMap<&str, (&str, bool)> = HashMap::new();
    let mut locked_group_ids: HashSet<&str> = HashSet::new();
    for (_, elements) in &surface_nodes {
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
                    state.authoring.record_mindmap_branches(mm);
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
                let (Some(b), Some(&(_, locked, is_image))) = (
                    slices.surface_blocks.get(i),
                    slices.surface_block_flags.get(i),
                ) else {
                    continue;
                };
                if is_image {
                    state.authoring.image_ids.insert(b.id.clone());
                }
                painted_index_map.insert(b.id.clone(), built_items.len());
                built_items.push(block_spatial_item(
                    &b.id,
                    SpatialItemKind::SurfaceBlock,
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
                let group_children = match &el.kind {
                    SurfaceElementKind::Group { children, .. } => children.clone(),
                    _ => Vec::new(),
                };
                painted_index_map.insert(el.id.clone(), built_items.len());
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
                    title_pill_rect: layout.group_pill(i).map(world_rect),
                    locked: el.locked_by_self
                        || has_locked_ancestor_group(&el.id)
                        || mindmap_of_node.get(el.id.as_str()).is_some_and(
                            |&(mm_id, mm_locked)| mm_locked || has_locked_ancestor_group(mm_id),
                        ),
                    in_mindmap: mindmap_of_node.contains_key(el.id.as_str()),
                });
            }
        }
        if built_items.len() > slot_sources.len() {
            slot_sources.push(*item);
        }
    }

    let painted_items: Rc<[SpatialItemInfo]> = built_items.into();
    let painted_index_by_id = Rc::new(painted_index_map);
    if !has_live_overrides {
        state.surfaces = Some(CachedSurfaces {
            key,
            doc_id: input.snapshot.doc_id.clone(),
            external,
            layouts: Rc::clone(&layouts),
            order: Rc::clone(&order),
            painted_items: Rc::clone(&painted_items),
            painted_index_by_id: Rc::clone(&painted_index_by_id),
            slot_sources: slot_sources.into_boxed_slice(),
            frame_item_slots: frame_item_slots.into_boxed_slice(),
            spatial_counts,
            has_groups,
            live_painted_items: None,
            live_dirty_slots: Vec::new(),
        });
    }
    ResolvedSurfaces {
        layouts,
        base_order: order,
        painted_items,
        painted_index_by_id,
        has_groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        block_flow::{InlineAlign, InlineBaseline, InlineStyle, layout_inline},
        theme::FONT_SANS,
    };
    use ui::{AppContext, Application, HeadlessPlatform, Hsla};

    #[test]
    fn zoom_frame_pill_update_preserves_rc_get_mut_and_polyline_aabbs_cache() {
        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let title_inline = app.update(|cx| {
            let win = cx
                .open_window(Default::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black());
                Rc::new(layout_inline(
                    "Frame 1",
                    &style,
                    f32::INFINITY,
                    22.0,
                    InlineBaseline::Of(&style),
                    InlineAlign::Left,
                    window,
                ))
            })
            .unwrap()
        });

        let initial_pill = WorldRect::new(0.0, -26.0, 80.0, 22.0);
        let zoomed_pill = WorldRect::new(0.0, -52.0, 160.0, 44.0);
        let painted_items: Rc<[SpatialItemInfo]> = vec![
            SpatialItemInfo {
                id: "frame-1".into(),
                kind: SpatialItemKind::Frame,
                shape_type: None,
                surface_id: None,
                rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
                rotate_deg: 0.0,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 1.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: Some(initial_pill),
                locked: false,
                in_mindmap: false,
            },
            SpatialItemInfo {
                id: "brush-1".into(),
                kind: SpatialItemKind::Brush,
                shape_type: None,
                surface_id: Some("surf".into()),
                rect: WorldRect::new(100.0, 100.0, 120.0, 20.0),
                rotate_deg: 90.0,
                index: "a1".into(),
                scale: 1.0,
                stroke_width: 4.0,
                polyline: vec![(160.0, 40.0), (160.0, 220.0)],
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
            },
            SpatialItemInfo {
                id: "conn-1".into(),
                kind: SpatialItemKind::Connector,
                shape_type: None,
                surface_id: Some("surf".into()),
                rect: WorldRect::default(),
                rotate_deg: 0.0,
                index: "a2".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: vec![(260.0, 80.0), (360.0, 80.0)],
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
            },
        ]
        .into();
        let painted_index_by_id = Rc::new(HashMap::from([
            ("frame-1".to_string(), 0),
            ("brush-1".to_string(), 1),
            ("conn-1".to_string(), 2),
        ]));

        let mut state = EdgelessCanvasState::default();
        state
            .authoring
            .set_painted_items(Rc::clone(&painted_items), Rc::clone(&painted_index_by_id));
        state.surfaces = Some(CachedSurfaces {
            key: (1, PlaygroundTheme::Light, 1),
            doc_id: "doc-1".into(),
            external: BTreeMap::new(),
            layouts: Rc::from([]),
            order: Rc::from([]),
            painted_items,
            painted_index_by_id,
            slot_sources: Box::new([]),
            frame_item_slots: vec![(0, 0)].into_boxed_slice(),
            spatial_counts: [1, 0, 0, 0],
            has_groups: false,
            live_painted_items: None,
            live_dirty_slots: Vec::new(),
        });

        // Populate polyline_aabbs via hit_test_world before zoom.
        assert_eq!(
            state
                .authoring
                .hit_test_world(160.0, 50.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("brush-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(310.0, 80.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("conn-1")
        );

        let items_ptr_before = Rc::as_ptr(&state.surfaces.as_ref().unwrap().painted_items);
        let aabbs_ptr_before = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must be populated")
            .1
            .as_ptr();

        let zoomed_frame = PaintFrame {
            id: "frame-1".into(),
            title: "Frame 1".into(),
            title_hidden: false,
            index: "a0".into(),
            frame_children: Rc::from([]),
            rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
            title_inline,
            title_pill_rect: zoomed_pill,
            title_pill_screen_size: (80.0, 22.0),
            title_pill_bg: Hsla::black(),
            title_color: Hsla::white(),
            fill: None,
            locked: false,
        };
        let (updated_items, updated_index) =
            update_cached_frame_pills_for_zoom(&mut state, &[zoomed_frame])
                .expect("zoom fast path must succeed");
        state
            .authoring
            .set_painted_items(updated_items, updated_index);

        // 1. Rc::get_mut succeeded in place with zero clone of SpatialItemInfo.
        assert!(std::ptr::eq(
            Rc::as_ptr(&state.authoring.painted_items),
            items_ptr_before
        ));
        assert!(Rc::ptr_eq(
            &state.authoring.painted_items,
            &state.surfaces.as_ref().unwrap().painted_items
        ));
        assert_eq!(
            state.authoring.painted_items[0].title_pill_rect,
            Some(zoomed_pill)
        );

        // 2. polyline_aabbs buffer is reused directly without rebuilding.
        let aabbs_ptr_after_zoom = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must stay warm across zoom")
            .1
            .as_ptr();
        assert_eq!(aabbs_ptr_after_zoom, aabbs_ptr_before);

        // 3. Post-zoom hit testing sees the new pill and keeps accurate polyline hits without rebuild.
        assert_eq!(
            state
                .authoring
                .hit_test_world(120.0, -40.0, 0.5)
                .map(|i| i.id.as_str()),
            Some("frame-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(160.0, 50.0, 0.5)
                .map(|i| i.id.as_str()),
            Some("brush-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(310.0, 92.5, 0.5)
                .map(|i| i.id.as_str()),
            Some("conn-1")
        );
        assert!(state.authoring.hit_test_world(310.0, 94.0, 0.5).is_none());
        let aabbs_ptr_after_hits = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must remain intact")
            .1
            .as_ptr();
        assert_eq!(aabbs_ptr_after_hits, aabbs_ptr_before);
    }

    #[test]
    fn resolve_surfaces_handles_empty_self_only_and_dangling_frame_children_with_mindmap_branches()
    {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("surface-walk-skip", 1).unwrap();
        page.structural_edit(1, |p| {
            p.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)?;
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_surface_element(
                "surf",
                "mm-root",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,120,40]".into(),
                    seed: 1,
                    filled: true,
                    text: None,
                },
                1,
            )?;
            p.add_surface_element(
                "surf",
                "mm-child",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[200,0,100,40]".into(),
                    seed: 2,
                    filled: true,
                    text: None,
                },
                1,
            )?;
            p.add_surface_element(
                "surf",
                "mm-1",
                "a2",
                SurfaceElementSpec::Mindmap {
                    seed: 3,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        (
                            "mm-root".into(),
                            MindmapNodeSpec {
                                index: "a0".into(),
                                parent: None,
                                collapsed: false,
                            },
                        ),
                        (
                            "mm-child".into(),
                            MindmapNodeSpec {
                                index: "a1".into(),
                                parent: Some("mm-root".into()),
                                collapsed: false,
                            },
                        ),
                    ],
                },
                1,
            )?;
            p.add_block(
                "frame-empty",
                BlockSpec::Frame {
                    title: "Empty".into(),
                    xywh: Some("[0,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.add_block(
                "frame-self",
                BlockSpec::Frame {
                    title: "Self".into(),
                    xywh: Some("[240,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-self",
                "prop:childElementIds",
                y_octo::SessionValue::Map(vec![(
                    "frame-self".into(),
                    y_octo::SessionValue::Any(y_octo::Any::True),
                )]),
                1,
            )?;
            p.add_block(
                "frame-mixed",
                BlockSpec::Frame {
                    title: "Mixed".into(),
                    xywh: Some("[480,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-mixed",
                "prop:childElementIds",
                y_octo::SessionValue::Map(vec![
                    (
                        "frame-mixed".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "mm-root".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "frame-empty".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "dangling-id".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                ]),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = page.read_page_snapshot().unwrap();

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &snapshot,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 800.0,
                    viewport_height: 600.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: crate::FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let dummy_inline = Rc::new(layout_inline(
                    "F",
                    &InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black()),
                    80.0,
                    22.0,
                    InlineBaseline::Of(&InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black())),
                    InlineAlign::Left,
                    window,
                ));
                let mk_frame = |id: &str, children: &[&str]| PaintFrame {
                    id: id.into(),
                    title: id.into(),
                    title_hidden: false,
                    index: "a0".into(),
                    frame_children: children.iter().map(|s| (*s).to_string()).collect(),
                    rect: WorldRect::new(0.0, 0.0, 200.0, 200.0),
                    title_inline: Rc::clone(&dummy_inline),
                    title_pill_rect: WorldRect::default(),
                    title_pill_screen_size: (28.0, 22.0),
                    title_pill_bg: Hsla::black(),
                    title_color: Hsla::white(),
                    fill: None,
                    locked: false,
                };

                // Case 1 & 2: empty or self-only frame_children skips walk and still records mindmap_branches.
                let mut state_skip = EdgelessCanvasState::default();
                let frames_skip = [
                    mk_frame("frame-empty", &[]),
                    mk_frame("frame-self", &["frame-self"]),
                ];
                let slices_skip = SpatialSceneSlices {
                    frames: &frames_skip,
                    notes: &[],
                    texts: &[],
                    surface_blocks: &[],
                    surface_block_flags: &[],
                    spatial_order: None,
                };
                let resolved_skip = resolve_surfaces_and_items(
                    &mut state_skip,
                    &input,
                    window,
                    &BTreeMap::new(),
                    &slices_skip,
                );
                assert!(
                    state_skip
                        .authoring
                        .mindmap_branches
                        .contains_key("mm-root")
                );
                for item in resolved_skip.painted_items.iter() {
                    if item.kind == SpatialItemKind::Frame {
                        assert!(
                            item.frame_children.is_empty(),
                            "{} must have empty children",
                            item.id
                        );
                    }
                }

                // Case 3: mixed children retains only live non-self IDs (surface elements and blocks).
                let mut state_mixed = EdgelessCanvasState::default();
                let frames_mixed = [
                    mk_frame("frame-empty", &[]),
                    mk_frame("frame-self", &["frame-self"]),
                    mk_frame(
                        "frame-mixed",
                        &["frame-mixed", "mm-root", "frame-empty", "dangling-id"],
                    ),
                ];
                let slices_mixed = SpatialSceneSlices {
                    frames: &frames_mixed,
                    notes: &[],
                    texts: &[],
                    surface_blocks: &[],
                    surface_block_flags: &[],
                    spatial_order: None,
                };
                let resolved_mixed = resolve_surfaces_and_items(
                    &mut state_mixed,
                    &input,
                    window,
                    &BTreeMap::new(),
                    &slices_mixed,
                );
                assert!(
                    state_mixed
                        .authoring
                        .mindmap_branches
                        .contains_key("mm-root")
                );
                let mixed_info = resolved_mixed
                    .painted_items
                    .iter()
                    .find(|item| item.id == "frame-mixed")
                    .unwrap();
                assert_eq!(
                    mixed_info.frame_children,
                    vec!["mm-root".to_string(), "frame-empty".to_string()]
                );

                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    fn build_live_drag_board() -> blocksuite_playground_doc::read::PageSnapshot {
        use blocksuite_playground_doc::{
            schema::{
                BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, ParagraphType,
                SurfaceElementSpec,
            },
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};
        let mut page = PageDocSession::new("live-drag-board", 7).unwrap();
        page.structural_edit(1, |p| {
            p.add_block(
                "page",
                BlockSpec::Page {
                    title: "Board".into(),
                },
                None,
                None,
                1,
            )?;
            for (id, xywh) in [("note-a", "[0,0,320,40]"), ("note-b", "[400,0,320,140]")] {
                p.add_block(
                    id,
                    BlockSpec::Note {
                        xywh: Some(xywh.into()),
                    },
                    Some("page"),
                    None,
                    1,
                )?;
                p.add_block(
                    &format!("{id}-p"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "A long note body that wraps to several lines in the card.".into(),
                    },
                    Some(id),
                    None,
                    1,
                )?;
            }
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_block(
                "et-a",
                BlockSpec::EdgelessText {
                    xywh: Some("[0,200,80,20]".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            p.add_block(
                "et-a-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Canvas text label".into(),
                },
                Some("et-a"),
                None,
                1,
            )?;
            for (id, xywh) in [
                ("frame-p", "[0,600,600,400]"),
                ("frame-c", "[20,640,200,160]"),
            ] {
                p.add_block(
                    id,
                    BlockSpec::Frame {
                        title: format!("Frame {id}"),
                        xywh: Some(xywh.into()),
                        presentation_index: None,
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
            }
            let child = vec![("frame-c".to_string(), SessionValue::Any(Any::True))];
            p.set_block_prop(
                "frame-p",
                "prop:childElementIds",
                SessionValue::Map(child),
                1,
            )?;
            let mut elements = Vec::new();
            for i in 0..4 {
                elements.push((
                    format!("sh-{i}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},300,100,60]", i * 160),
                        seed: i + 1,
                        filled: true,
                        text: Some(format!("Shape {i}")),
                    },
                ));
            }
            for (id, src, dst) in [("conn-a", "sh-0", "sh-1"), ("conn-b", "sh-2", "note-a")] {
                elements.push((
                    id.into(),
                    SurfaceElementSpec::Connector {
                        mode: 1,
                        seed: 40,
                        source: ConnectorEndpointSpec::element(src, Some([1.0, 0.5])),
                        target: ConnectorEndpointSpec::element(dst, Some([0.0, 0.5])),
                        text: None,
                        label_xywh: None,
                    },
                ));
            }
            let points = vec![vec![0.0, 0.0], vec![50.0, 20.0], vec![100.0, 0.0]];
            elements.push((
                "br-a".into(),
                SurfaceElementSpec::Brush {
                    seed: 50,
                    points: points.clone(),
                    xywh: "[700,300,100,20]".into(),
                },
            ));
            elements.push((
                "hl-a".into(),
                SurfaceElementSpec::Highlighter {
                    seed: 51,
                    points,
                    xywh: "[700,360,100,20]".into(),
                },
            ));
            elements.push((
                "grp-a".into(),
                SurfaceElementSpec::Group {
                    seed: 60,
                    title: "Group A".into(),
                    children: vec!["sh-2".into(), "sh-3".into()],
                },
            ));
            for (i, id) in ["mm-root", "mm-c1", "mm-c2"].into_iter().enumerate() {
                elements.push((
                    id.into(),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},1100,100,40]", i * 160),
                        seed: 70 + i as i32,
                        filled: true,
                        text: Some(id.into()),
                    },
                ));
            }
            let node = |index: &str, parent: Option<&str>| MindmapNodeSpec {
                index: index.into(),
                parent: parent.map(str::to_string),
                collapsed: false,
            };
            elements.push((
                "mm".into(),
                SurfaceElementSpec::Mindmap {
                    seed: 80,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        ("mm-root".into(), node("a0", None)),
                        ("mm-c1".into(), node("a1", Some("mm-root"))),
                        ("mm-c2".into(), node("a2", Some("mm-root"))),
                    ],
                },
            ));
            for (n, (id, spec)) in elements.into_iter().enumerate() {
                p.add_surface_element("surf", &id, &format!("b{n:03}"), spec, 1)?;
            }
            Ok(())
        })
        .unwrap();
        page.read_page_snapshot().unwrap()
    }

    #[test]
    fn live_drag_patch_matches_cold_build_on_every_frame_and_restores_on_release() {
        use crate::{
            FormFactor,
            edgeless::{DragItemInitial, EdgelessGesture, prepare_edgeless_scene},
        };
        let snapshot = build_live_drag_board();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let (page_titles, images) = (BTreeMap::new(), HashMap::new());
                let input = EdgelessRenderInput {
                    snapshot: &snapshot,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 1280.0,
                    viewport_height: 800.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let dump = |items: &[SpatialItemInfo]| format!("{items:#?}");
                let mut state = EdgelessCanvasState::new();
                let _ = prepare_edgeless_scene(&mut state, &input, window);
                let clean = dump(&state.authoring.painted_items);
                let cases: [(&str, &[&str]); 8] = [
                    ("shape", &["sh-0"]),
                    ("note_min_height", &["note-a"]),
                    ("edgeless_text", &["et-a"]),
                    ("brush_highlighter", &["br-a", "hl-a"]),
                    ("nested_frame", &["frame-c"]),
                    ("connector_group", &["conn-a", "grp-a", "sh-2", "sh-3"]),
                    ("mindmap_node", &["mm-c1"]),
                    ("multi", &["sh-1", "note-b", "et-a", "frame-p", "br-a"]),
                ];
                for (label, ids) in cases {
                    let initial: Vec<DragItemInitial> = ids
                        .iter()
                        .map(|id| {
                            let item = state.authoring.painted_item(id).unwrap().clone();
                            let shrink = matches!(item.kind, SpatialItemKind::Note);
                            DragItemInitial {
                                id: item.id,
                                kind: item.kind,
                                surface_id: item.surface_id,
                                rect: WorldRect {
                                    h: if shrink { 30.0 } else { item.rect.h },
                                    ..item.rect
                                },
                                rotate_deg: item.rotate_deg,
                                connector_source: None,
                                connector_target: None,
                                connector_label_xywh: None,
                            }
                        })
                        .collect();
                    state.authoring.selection = ids.iter().map(|id| id.to_string()).collect();
                    let mut steady_ptr = None;
                    for frame in 1..=6 {
                        state.camera.zoom = if frame >= 4 { 1.5 } else { 1.0 };
                        // Frame 3 drags back to the start, so the slots of frame 2 must restore.
                        let step = if frame == 3 { 0.0 } else { frame as f32 };
                        let world = (step * 37.0, step * 11.0);
                        state.authoring.gesture = Some(EdgelessGesture::DragSelection {
                            start_world: (0.0, 0.0),
                            current_world: world,
                            initial: initial.clone(),
                            shift: false,
                            alt_clone: false,
                            pending_dblclick: None,
                        });
                        let _ = prepare_edgeless_scene(&mut state, &input, window);
                        let cached = state.surfaces.as_ref().unwrap();
                        assert!(cached.live_painted_items.is_some(), "{label} frame {frame}");
                        let live = &state.authoring.painted_items;
                        let ptr = Rc::as_ptr(live);
                        assert_eq!(*steady_ptr.get_or_insert(ptr), ptr, "{label} frame {frame}");
                        let mut cold = EdgelessCanvasState::new();
                        cold.camera = state.camera;
                        cold.authoring.selection = state.authoring.selection.clone();
                        cold.authoring.gesture = state.authoring.gesture.clone();
                        let _ = prepare_edgeless_scene(&mut cold, &input, window);
                        let expected = dump(&cold.authoring.painted_items);
                        assert_eq!(dump(live), expected, "{label} frame {frame}");
                        for id in ids {
                            let item = state.authoring.painted_item(id).unwrap();
                            let stroke = matches!(
                                item.kind,
                                SpatialItemKind::Brush | SpatialItemKind::Highlighter
                            );
                            if stroke && let Some(&(x, y)) = item.polyline.get(1) {
                                let hit = state.authoring.hit_test_world(x, y, 1.0);
                                let hit = hit.map(|i| i.id.as_str());
                                assert_eq!(hit, Some(*id), "{label} frame {frame}: polyline hit");
                            }
                        }
                    }
                    state.authoring.gesture = None;
                    state.camera.zoom = 1.0;
                    let _ = prepare_edgeless_scene(&mut state, &input, window);
                    assert_eq!(
                        dump(&state.authoring.painted_items),
                        clean,
                        "{label} release"
                    );
                    let cached = state.surfaces.as_ref().unwrap();
                    assert!(
                        cached.live_painted_items.is_none() && cached.live_dirty_slots.is_empty()
                    );
                }
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }
}
