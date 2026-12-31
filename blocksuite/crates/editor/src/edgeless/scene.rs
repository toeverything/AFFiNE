//! Single-pass Edgeless scene preparation with two-layer caching and zoom fast path.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode};
use ui::Window;

use crate::{block_flow::FlowInput, surface::SurfaceLayout};

pub(super) use super::scene_headers::frame_child_id_keys;
use super::scene_headers::{
    CachedSpatialSceneKey, SharedSlice, apply_nested_frame_title_offsets, build_scene_key,
    for_each_spatial_frame, hash_id_set, prepare_cached_note_order_badge, prepare_paint_frame,
    rebuild_frames_for_overrides,
};
use super::scene_surfaces::{
    SpatialSceneSlices, empty_painted_items, resolve_group_order, resolve_surfaces_and_items,
    surfaces_key_matches, update_cached_frame_pills_for_zoom,
};
use super::scene_surfaces_patch::{subtree_has_surface_ref, try_patch_cached_scene_surface_geom};
use super::{
    CachedNoteFlow, EdgelessCanvasState, EdgelessRenderInput, EdgelessTextGeometry,
    LiveGeomOverride, NOTE_CARD_PADDING, PaintEdgelessText, PaintFrame, PaintItem, PaintNote,
    PaintSurfaceBlock, SpatialItemInfo, SpatialItemKind, WorldRect, is_registered_surface_card,
    is_spatial_surface_block, note_border_radius, note_border_style, note_collapse, note_scale,
    note_shadow_type, parse_xywh, prepare_surface_block, prop_bool, resolve_edgeless_color,
    rotated_bounds, spatial_blocks_with,
};

thread_local! {
    static LIVE_OVERRIDES_SCRATCH: RefCell<BTreeMap<String, LiveGeomOverride>> =
        const { RefCell::new(BTreeMap::new()) };
}

pub(super) struct CachedSpatialScene {
    pub(super) key: CachedSpatialSceneKey,
    pub(super) frames: SharedSlice<PaintFrame>,
    pub(super) notes: SharedSlice<PaintNote>,
    pub(super) texts: SharedSlice<PaintEdgelessText>,
    pub(super) surface_blocks: SharedSlice<PaintSurfaceBlock>,
    note_meta: Box<[(bool, u32)]>,
    text_meta: Box<[(bool, u32)]>,
    pub(super) was_live: bool,
    pub(super) surfaces: Rc<[SurfaceLayout]>,
    pub(super) base_order: Rc<[PaintItem]>,
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) group_titles: Rc<[super::scene_surfaces::GroupTitleMeta]>,
    pub(super) has_groups: bool,
    pub(super) has_surface_ref: bool,
}

pub struct PreparedEdgelessScene {
    pub(super) frames: SharedSlice<PaintFrame>,
    pub(super) notes: SharedSlice<PaintNote>,
    pub(super) texts: SharedSlice<PaintEdgelessText>,
    pub(super) surface_blocks: SharedSlice<PaintSurfaceBlock>,
    pub(super) surfaces: Rc<[SurfaceLayout]>,
    pub(super) group_titles: Rc<[super::scene_surfaces::GroupTitleMeta]>,
    pub(super) order: Rc<[PaintItem]>,
}

impl EdgelessCanvasState {
    pub const PAGE_NOTE_HEADER_HEIGHT: f32 = 48.0;
    /// The first root Note eligible for Page mode, as in `NoteBlockModel.isPageBlock`.
    pub fn page_note(root: &BlockNode) -> Option<&BlockNode> {
        root.children.iter().find(|node| {
            matches!(node.content, BlockContent::Note { .. }) && !node.is_edgeless_only()
        })
    }
}

fn flow_input_for<'a>(
    input: &'a EdgelessRenderInput<'a>,
    width: f32,
    direction: ui::Direction,
) -> FlowInput<'a> {
    FlowInput {
        typography: Default::default(),
        snapshot: input.snapshot,
        width,
        theme: input.theme,
        page_titles: input.page_titles,
        images: input.images,
        pdf_previews: input.pdf_previews,
        doc_directory: input.doc_directory,
        equation_draft: None,
        env_rev: input.env_rev,
        direction,
        locale: input.locale,
        form_factor: input.form_factor,
        default_code_line_numbers: input.default_code_line_numbers,
        utc_offset_minutes: input.utc_offset_minutes,
        utc_offset_at: input.utc_offset_at,
    }
}

pub(crate) fn block_index(node: &BlockNode) -> &str {
    node.props
        .get("prop:index")
        .and_then(|v| v.as_str())
        .unwrap_or("a0")
}

fn same_base_key(a: &CachedSpatialSceneKey, b: &CachedSpatialSceneKey, ignore_zoom: bool) -> bool {
    let adj = CachedSpatialSceneKey {
        selection_len: a.selection_len,
        selection_sig: a.selection_sig,
        ..*b
    };
    if ignore_zoom {
        a.same_except_zoom(&adj)
    } else {
        *a == adj
    }
}

fn clone_note(n: &PaintNote) -> PaintNote {
    PaintNote {
        id: n.id.clone(),
        index: n.index.clone(),
        rect: n.rect,
        scale: n.scale,
        border: n.border,
        border_color: n.border_color,
        border_radius: n.border_radius,
        shadows: n.shadows.clone(),
        fill: n.fill,
        layout: Rc::clone(&n.layout),
        locked: n.locked,
        page_order_badge: n.page_order_badge.as_ref().map(Rc::clone),
    }
}

fn sync_cached_note_selection(
    state: &mut EdgelessCanvasState,
    cached: &mut CachedSpatialScene,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    key: CachedSpatialSceneKey,
) {
    if (cached.key.selection_len, cached.key.selection_sig)
        == (key.selection_len, key.selection_sig)
    {
        return;
    }
    if !key.enable_advanced_block_visibility {
        (cached.key.selection_len, cached.key.selection_sig) =
            (key.selection_len, key.selection_sig);
        return;
    }
    let sel = &state.authoring.selection;
    if cached
        .notes
        .iter()
        .zip(cached.note_meta.iter())
        .any(|(n, &(_, ord))| ord > 0 && sel.contains(&n.id) != n.page_order_badge.is_some())
    {
        let notes: Vec<PaintNote> = cached
            .notes
            .iter()
            .zip(cached.note_meta.iter())
            .map(|(n, &(_, ord))| {
                let mut n = clone_note(n);
                if ord > 0 {
                    let selected = sel.contains(&n.id);
                    n.page_order_badge = selected.then(|| {
                        prepare_cached_note_order_badge(
                            state.note_flows.get_mut(&n.id),
                            ord as usize,
                            input,
                            window,
                        )
                    });
                    if !selected && let Some(e) = state.note_flows.get_mut(&n.id) {
                        e.order_badge = None;
                    }
                }
                n
            })
            .collect();
        cached.notes = SharedSlice::from(notes);
    }
    (cached.key.selection_len, cached.key.selection_sig) = (key.selection_len, key.selection_sig);
}

macro_rules! flow_key {
    ($i:expr, $w:expr, $s:expr, $win:expr) => {
        super::canvas::NoteLayoutKey::from_input($i, $w, $s, $win)
    };
}

macro_rules! flow_entry {
    ($map:expr, $id:expr, $w:expr, $i:expr) => {
        $map.entry($id.clone()).or_insert_with(|| {
            CachedNoteFlow::empty(
                $w,
                $i.theme,
                $i.direction.is_rtl(),
                $i.form_factor,
                $i.direction,
            )
        })
    };
}

fn try_reuse_cached_scene(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    zoom: f32,
    key: CachedSpatialSceneKey,
    selection_sig: u64,
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
) -> Option<PreparedEdgelessScene> {
    let has_live = !live_overrides.is_empty();
    if (has_live && !surfaces_key_matches(state, input, false))
        || !state.prepared_scene.as_ref().is_some_and(|c| {
            same_base_key(&c.key, &key, !has_live)
                && (!has_live
                    || state
                        .surfaces
                        .as_ref()
                        .is_some_and(|s| Rc::ptr_eq(&c.surfaces, &s.layouts)))
        })
    {
        return None;
    }
    let mut cached = state.prepared_scene.take()?;
    sync_cached_note_selection(state, &mut cached, input, window, key);
    if !has_live {
        let frames_zoom_dirty = !cached.frames.is_empty() && cached.key.zoom_bits != key.zoom_bits;
        let group_titles_zoom_dirty = cached.has_groups
            && state
                .surfaces
                .as_ref()
                .is_some_and(|s| s.group_titles_zoom_dirty(key.zoom_bits));
        if frames_zoom_dirty || group_titles_zoom_dirty {
            cached.painted_items = empty_painted_items();
            let new_frames = if frames_zoom_dirty {
                let mut rebuilt = Vec::with_capacity(cached.frames.len());
                if let Some(root) = &input.snapshot.root {
                    for_each_spatial_frame(root, |c, t, r| {
                        rebuilt.push(prepare_paint_frame(
                            &mut state.frame_headers,
                            c,
                            t,
                            r,
                            zoom,
                            input,
                            window,
                        ));
                    });
                    apply_nested_frame_title_offsets(&mut rebuilt, zoom);
                }
                Some(rebuilt)
            } else {
                None
            };
            let frames_slice = new_frames.as_deref().unwrap_or(&cached.frames);
            let Some((items, idx)) = update_cached_frame_pills_for_zoom(state, frames_slice) else {
                state.prepared_scene = Some(cached);
                return None;
            };
            if let Some(rebuilt) = new_frames {
                cached.frames = SharedSlice::from(rebuilt);
            }
            (cached.painted_items, cached.painted_index_by_id) = (items, idx);
        }
        cached.key.zoom_bits = key.zoom_bits;
        if cached.was_live {
            cached.was_live = false;
            if surfaces_key_matches(state, input, false) {
                let slices = SpatialSceneSlices {
                    frames: &cached.frames,
                    notes: &cached.notes,
                    texts: &cached.texts,
                    surface_blocks: &cached.surface_blocks,
                    surface_block_flags: &[],
                    spatial_order: None,
                };
                let _ = resolve_surfaces_and_items(state, input, window, live_overrides, &slices);
            }
        }
        state.authoring.set_painted_items(
            Rc::clone(&cached.painted_items),
            Rc::clone(&cached.painted_index_by_id),
        );
        let order = resolve_group_order(
            state,
            &cached.surfaces,
            &cached.base_order,
            cached.has_groups,
            selection_sig,
        );
        let scene = PreparedEdgelessScene {
            frames: cached.frames.clone(),
            notes: cached.notes.clone(),
            texts: cached.texts.clone(),
            surface_blocks: cached.surface_blocks.clone(),
            surfaces: Rc::clone(&cached.surfaces),
            group_titles: Rc::clone(&cached.group_titles),
            order,
        };
        state.prepared_scene = Some(cached);
        return Some(scene);
    }
    let (mut hf, mut hn, mut ht, mut hb) = (false, false, false, false);
    for id in live_overrides.keys() {
        let Some(&s) = cached.painted_index_by_id.get(id) else {
            continue;
        };
        match cached.painted_items[s].kind {
            SpatialItemKind::Frame => hf = true,
            SpatialItemKind::Note => hn = true,
            SpatialItemKind::EdgelessText => ht = true,
            SpatialItemKind::SurfaceBlock | SpatialItemKind::SurfaceCard => hb = true,
            _ => {}
        }
    }
    let ov_w = |id: &str, w: f32| {
        live_overrides
            .get(id)
            .is_some_and(|ov| ov.rect.w.to_bits() != w.to_bits())
    };
    if (hf && cached.frames.iter().any(|f| ov_w(&f.id, f.rect.w)))
        || (hn && cached.notes.iter().any(|n| ov_w(&n.id, n.rect.w)))
        || (ht
            && cached.texts.iter().enumerate().any(|(i, t)| {
                live_overrides.get(&t.id).is_some_and(|ov| {
                    let (has_max_w, raw_w) = cached.text_meta[i];
                    ov.rect.w.to_bits() != t.rect.w.to_bits()
                        || (ov.rect.w / t.scale).max(60.0) > t.layout.width
                        || (has_max_w && ov.rect.w.to_bits() != raw_w)
                })
            }))
    {
        state.prepared_scene = Some(cached);
        return None;
    }
    let p_frames = hf.then(|| rebuild_frames_for_overrides(&cached.frames, live_overrides, zoom));
    let p_notes = hn.then(|| {
        cached
            .notes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let mut n = clone_note(n);
                if let Some(ov) = live_overrides.get(&n.id) {
                    n.rect = ov.rect;
                    if !cached.note_meta[i].0 {
                        n.rect.h = n
                            .rect
                            .h
                            .max((n.layout.height + 2.0 * NOTE_CARD_PADDING) * n.scale);
                    }
                }
                n
            })
            .collect::<Vec<_>>()
    });
    let p_texts = ht.then(|| {
        cached
            .texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (mut rect, mut rotate_deg) = (t.rect, t.rotate_deg);
                if let Some(ov) = live_overrides.get(&t.id) {
                    rect = ov.rect;
                    if !cached.text_meta[i].0 {
                        rect.w = rect.w.max((t.layout.width * t.scale).max(60.0));
                    }
                    rect.h = rect.h.max((t.layout.height * t.scale).max(26.0));
                    rotate_deg = ov.rotate_deg.unwrap_or(rotate_deg);
                }
                PaintEdgelessText {
                    world_aabb: rotated_bounds(rect, rotate_deg),
                    id: t.id.clone(),
                    index: t.index.clone(),
                    rect,
                    scale: t.scale,
                    rotate_deg,
                    layout: Rc::clone(&t.layout),
                }
            })
            .collect::<Vec<_>>()
    });
    let p_blocks = hb.then(|| {
        cached
            .surface_blocks
            .iter()
            .map(|b| {
                live_overrides
                    .get(&b.id)
                    .and_then(|ov| {
                        let node = input.snapshot.block(&b.id)?;
                        prepare_surface_block(
                            state,
                            node,
                            input,
                            Some((ov.rect, ov.rotate_deg, ov.scale)),
                            window,
                        )
                    })
                    .unwrap_or_else(|| PaintSurfaceBlock {
                        world_aabb: b.world_aabb,
                        id: b.id.clone(),
                        index: b.index.clone(),
                        rect: b.rect,
                        scale: b.scale,
                        rotate_deg: b.rotate_deg,
                        body: b.body.clone_body(),
                    })
            })
            .collect::<Vec<_>>()
    });
    let slices = SpatialSceneSlices {
        frames: p_frames.as_deref().unwrap_or(&cached.frames),
        notes: p_notes.as_deref().unwrap_or(&cached.notes),
        texts: p_texts.as_deref().unwrap_or(&cached.texts),
        surface_blocks: p_blocks.as_deref().unwrap_or(&cached.surface_blocks),
        surface_block_flags: &[],
        spatial_order: None,
    };
    let resolved = resolve_surfaces_and_items(state, input, window, live_overrides, &slices);
    state
        .authoring
        .set_painted_items(resolved.painted_items, resolved.painted_index_by_id);
    cached.was_live = true;
    let order = resolve_group_order(
        state,
        &resolved.layouts,
        &resolved.base_order,
        resolved.has_groups,
        selection_sig,
    );
    let scene = PreparedEdgelessScene {
        frames: p_frames.map_or_else(|| cached.frames.clone(), SharedSlice::from),
        notes: p_notes.map_or_else(|| cached.notes.clone(), SharedSlice::from),
        texts: p_texts.map_or_else(|| cached.texts.clone(), SharedSlice::from),
        surface_blocks: p_blocks.map_or_else(|| cached.surface_blocks.clone(), SharedSlice::from),
        surfaces: resolved.layouts,
        group_titles: resolved.group_titles,
        order,
    };
    state.prepared_scene = Some(cached);
    Some(scene)
}

pub fn prepare_edgeless_scene(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> PreparedEdgelessScene {
    state.last_frame_relayouts = 0;
    let mut live_overrides =
        LIVE_OVERRIDES_SCRATCH.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    state.authoring.fill_live_overrides(&mut live_overrides);
    let has_live = !live_overrides.is_empty();
    let special = state.caption_draft.is_some() || state.image_resize_preview.is_some();
    let zoom = state.camera.zoom.max(0.1);
    let selection_sig = hash_id_set(&state.authoring.selection);
    let pending_patch = state.pending_surface_geom_patch.take();
    let scene_key = (!special).then(|| build_scene_key(state, input, window, zoom, selection_sig));
    if let Some(patch) = pending_patch.as_ref()
        && !has_live
        && let Some(key) = scene_key
        && let Some(scene) =
            try_patch_cached_scene_surface_geom(state, input, window, key, selection_sig, patch)
    {
        LIVE_OVERRIDES_SCRATCH.with(|cell| *cell.borrow_mut() = live_overrides);
        return scene;
    }
    if let Some(key) = scene_key
        && let Some(scene) = try_reuse_cached_scene(
            state,
            input,
            window,
            zoom,
            key,
            selection_sig,
            &live_overrides,
        )
    {
        LIVE_OVERRIDES_SCRATCH.with(|cell| *cell.borrow_mut() = live_overrides);
        return scene;
    }
    if has_live
        && scene_key.is_some_and(|k| {
            state
                .prepared_scene
                .as_ref()
                .is_some_and(|c| same_base_key(&c.key, &k, true))
        })
    {
        if let Some(c) = state.prepared_scene.as_mut() {
            c.was_live = true;
        }
    } else {
        state.prepared_scene = None;
    }
    let (
        mut frames,
        mut notes,
        mut note_meta,
        mut texts,
        mut text_meta,
        mut surface_blocks,
        mut surface_block_flags,
    ) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut spatial_order: Option<Vec<PaintItem>> =
        (!surfaces_key_matches(state, input, has_live)).then(Vec::new);
    let mut has_surface_ref = false;
    if let Some(root) = &input.snapshot.root {
        let mut next_page_order = 1usize;
        let page_note = EdgelessCanvasState::page_note(root).map(|note| note.id.as_str());
        for child in spatial_blocks_with(root, &state.surface_cards) {
            match &child.content {
                BlockContent::Frame { title, xywh } => {
                    if let Some(mut rect) = parse_xywh(xywh) {
                        rect = live_overrides.get(&child.id).map_or(rect, |ov| ov.rect);
                        let t = title.plain.as_str();
                        let idx = frames.len();
                        frames.push(prepare_paint_frame(
                            &mut state.frame_headers,
                            child,
                            t,
                            rect,
                            zoom,
                            input,
                            window,
                        ));
                        let _ = spatial_order
                            .as_mut()
                            .map(|o| o.push(PaintItem::Frame(idx)));
                    }
                }
                BlockContent::Note {
                    display_mode,
                    xywh,
                    background,
                    hidden,
                } if !hidden && *display_mode != NoteDisplayMode::DocOnly => {
                    has_surface_ref |= subtree_has_surface_ref(child);
                    let mut rect = live_overrides.get(&child.id).map_or_else(
                        || parse_xywh(xywh).unwrap_or(WorldRect::new(0.0, 0.0, 800.0, 95.0)),
                        |ov| ov.rect,
                    );
                    let (scale, collapse) = (note_scale(child), note_collapse(child));
                    let inner_w = (rect.w / scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
                    let key = flow_key!(input, inner_w, scale, window);
                    let layout = match state.note_flows.get_mut(&child.id) {
                        Some(c) if c.key == key => c.layout.clone(),
                        _ => {
                            let mut fi = flow_input_for(input, inner_w, input.direction);
                            fi.typography = state.note_typography();
                            let e = flow_entry!(state.note_flows, child.id, inner_w, input);
                            e.flow.local_collapsed =
                                input.local_collapsed.cloned().unwrap_or_default();
                            e.flow
                                .image_resize_preview
                                .clone_from(&state.image_resize_preview);
                            let laid = if page_note == Some(child.id.as_str()) {
                                e.flow.layout_page_note(&child.children, &fi, window)
                            } else {
                                e.flow.layout_nodes(&child.children, &fi, window)
                            };
                            state.last_frame_relayouts += laid.stats.laid_out as u64;
                            let rc = Rc::new(laid);
                            (e.key, e.layout) = (key, rc.clone());
                            rc
                        }
                    };
                    if !collapse {
                        rect.h = rect
                            .h
                            .max((layout.height + 2.0 * NOTE_CARD_PADDING) * scale);
                    }
                    let fill = resolve_edgeless_color(background, input.theme)
                        .filter(|c| !c.is_transparent())
                        .unwrap_or(input.palette.background);
                    let selected = state.authoring.selection.contains(&child.id);
                    let order_num = if *display_mode != NoteDisplayMode::EdgelessOnly {
                        next_page_order += 1;
                        (next_page_order - 1) as u32
                    } else {
                        0
                    };
                    let show_badge =
                        state.enable_advanced_block_visibility && order_num > 0 && selected;
                    let page_order_badge = show_badge.then(|| {
                        prepare_cached_note_order_badge(
                            state.note_flows.get_mut(&child.id),
                            order_num as usize,
                            input,
                            window,
                        )
                    });
                    if (!state.enable_advanced_block_visibility || !selected)
                        && let Some(e) = state.note_flows.get_mut(&child.id)
                    {
                        e.order_badge = None;
                    }
                    let idx = notes.len();
                    notes.push(PaintNote {
                        id: child.id.clone(),
                        index: block_index(child).to_owned(),
                        rect,
                        scale,
                        border: note_border_style(child),
                        border_color: input.palette.border,
                        border_radius: note_border_radius(child),
                        shadows: input.theme.shadows(note_shadow_type(child)),
                        fill,
                        layout,
                        locked: prop_bool(child, "prop:lockedBySelf", false),
                        page_order_badge,
                    });
                    note_meta.push((collapse, order_num));
                    let _ = spatial_order.as_mut().map(|o| o.push(PaintItem::Note(idx)));
                }
                BlockContent::EdgelessText { xywh } => {
                    has_surface_ref |= subtree_has_surface_ref(child);
                    if let Some(rect) = parse_xywh(xywh) {
                        let raw_w = rect.w.to_bits();
                        let mut geometry = EdgelessTextGeometry::new(child, rect);
                        if let Some(ov) = live_overrides.get(&child.id) {
                            geometry.rect = ov.rect;
                            geometry.rotate_deg = ov.rotate_deg.unwrap_or(geometry.rotate_deg);
                        }
                        let min_w = geometry.min_width();
                        let cache_w = if geometry.has_max_width {
                            min_w
                        } else {
                            -min_w
                        };
                        let key = flow_key!(input, cache_w, geometry.scale, window);
                        let layout = match state.text_flows.get_mut(&child.id) {
                            Some(c) if c.key == key => c.layout.clone(),
                            _ => {
                                let e = flow_entry!(state.text_flows, child.id, min_w, input);
                                let fi = flow_input_for(input, min_w, input.direction);
                                let laid = geometry.layout(
                                    &mut e.flow,
                                    child,
                                    &fi,
                                    window,
                                    (0, Default::default()),
                                );
                                state.last_frame_relayouts += laid.stats.laid_out as u64;
                                let rc = Rc::new(laid);
                                (e.key, e.layout) = (key, rc.clone());
                                rc
                            }
                        };
                        let geometry = geometry.fit(&layout);
                        let idx = texts.len();
                        texts.push(PaintEdgelessText {
                            world_aabb: rotated_bounds(geometry.rect, geometry.rotate_deg),
                            id: child.id.clone(),
                            index: block_index(child).to_owned(),
                            rect: geometry.rect,
                            scale: geometry.scale,
                            rotate_deg: geometry.rotate_deg,
                            layout,
                        });
                        text_meta.push((geometry.has_max_width, raw_w));
                        let _ = spatial_order.as_mut().map(|o| o.push(PaintItem::Text(idx)));
                    }
                }
                _ if is_spatial_surface_block(child)
                    || is_registered_surface_card(child, &state.surface_cards) =>
                {
                    let is_card = is_registered_surface_card(child, &state.surface_cards);
                    if !is_card {
                        has_surface_ref |= subtree_has_surface_ref(child);
                    }
                    let ov = live_overrides
                        .get(&child.id)
                        .map(|o| (o.rect, o.rotate_deg, o.scale));
                    if let Some(sb) = prepare_surface_block(state, child, input, ov, window) {
                        let rotatable = is_card
                            && state
                                .surface_cards
                                .get(&child.flavour)
                                .is_some_and(|r| r.rotatable());
                        surface_block_flags.push((
                            child.id.as_str(),
                            prop_bool(child, "prop:lockedBySelf", false),
                            matches!(child.content, BlockContent::Image { .. }),
                            is_card,
                            rotatable,
                        ));
                        let idx = surface_blocks.len();
                        surface_blocks.push(sb);
                        let _ = spatial_order
                            .as_mut()
                            .map(|o| o.push(PaintItem::SurfaceBlock(idx)));
                    }
                }
                _ => {}
            }
        }
        macro_rules! retain_ids {
            ($map:expr, $slice:expr) => {
                if $map.len() > $slice.len() {
                    let a: HashSet<_> = $slice.iter().map(|x| x.id.as_str()).collect();
                    $map.retain(|id, _| a.contains(id.as_str()));
                }
            };
        }
        retain_ids!(state.frame_headers, frames);
        retain_ids!(state.note_flows, notes);
        retain_ids!(state.text_flows, texts);
        retain_ids!(state.surface_block_flows, surface_blocks);
        retain_ids!(state.surface_card_cache, surface_blocks);
        apply_nested_frame_title_offsets(&mut frames, zoom);
    }
    let slices = SpatialSceneSlices {
        frames: &frames,
        notes: &notes,
        texts: &texts,
        surface_blocks: &surface_blocks,
        surface_block_flags: &surface_block_flags,
        spatial_order: spatial_order.as_deref(),
    };
    let resolved = resolve_surfaces_and_items(state, input, window, &live_overrides, &slices);
    LIVE_OVERRIDES_SCRATCH.with(|cell| *cell.borrow_mut() = live_overrides);
    let (frames, notes, texts, surface_blocks) = (
        SharedSlice::from(frames),
        SharedSlice::from(notes),
        SharedSlice::from(texts),
        SharedSlice::from(surface_blocks),
    );
    if !has_live && let Some(key) = scene_key {
        state.prepared_scene = Some(CachedSpatialScene {
            key,
            frames: frames.clone(),
            notes: notes.clone(),
            texts: texts.clone(),
            surface_blocks: surface_blocks.clone(),
            note_meta: note_meta.into_boxed_slice(),
            text_meta: text_meta.into_boxed_slice(),
            was_live: false,
            surfaces: Rc::clone(&resolved.layouts),
            base_order: Rc::clone(&resolved.base_order),
            painted_items: Rc::clone(&resolved.painted_items),
            painted_index_by_id: Rc::clone(&resolved.painted_index_by_id),
            group_titles: Rc::clone(&resolved.group_titles),
            has_groups: resolved.has_groups,
            has_surface_ref,
        });
    }
    state
        .authoring
        .set_painted_items(resolved.painted_items, resolved.painted_index_by_id);
    let order = resolve_group_order(
        state,
        &resolved.layouts,
        &resolved.base_order,
        resolved.has_groups,
        selection_sig,
    );
    PreparedEdgelessScene {
        frames,
        notes,
        texts,
        surface_blocks,
        surfaces: resolved.layouts,
        group_titles: resolved.group_titles,
        order,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        hint::black_box,
    };

    use super::*;
    use crate::{FormFactor, PlaygroundTheme, block_flow::CaptionDraft};
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ConnectorEndpointSpec, ParagraphType, SurfaceElementSpec},
        session::PageDocSession,
    };
    use std::collections::BTreeMap;
    use ui::{AppContext as _, Application, HeadlessPlatform, IntoElement, div};
    use y_octo::{Any, SessionValue};

    #[derive(Clone, Copy, Default)]
    struct TestAllocs {
        calls: usize,
        bytes: usize,
    }

    thread_local! {
        static TEST_ALLOCS: Cell<Option<TestAllocs>> = const { Cell::new(None) };
    }

    struct TestCountingAllocator;

    impl TestCountingAllocator {
        fn record(bytes: usize) {
            let _ = TEST_ALLOCS.try_with(|counts| {
                if let Some(mut totals) = counts.get() {
                    totals.calls += 1;
                    totals.bytes += bytes;
                    counts.set(Some(totals));
                }
            });
        }
    }

    unsafe impl GlobalAlloc for TestCountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            Self::record(layout.size());
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            Self::record(layout.size());
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            Self::record(new_size);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static TEST_GLOBAL_ALLOCATOR: TestCountingAllocator = TestCountingAllocator;

    fn measure_allocs(mut frame: impl FnMut(usize)) -> (f64, f64) {
        const WARMUP: usize = 5;
        const FRAMES: usize = 60;
        let mut total_calls = 0usize;
        let mut total_bytes = 0usize;
        for i in 0..WARMUP + FRAMES {
            TEST_ALLOCS.set(Some(TestAllocs::default()));
            frame(i);
            let allocs = TEST_ALLOCS.replace(None).unwrap_or_default();
            if i >= WARMUP {
                total_calls += allocs.calls;
                total_bytes += allocs.bytes;
            }
        }
        (
            total_calls as f64 / FRAMES as f64,
            total_bytes as f64 / FRAMES as f64,
        )
    }

    fn build_225_element_board() -> blocksuite_playground_doc::read::PageSnapshot {
        let mut page = PageDocSession::new("bench-225-board", 91).unwrap();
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
            for i in 0..20 {
                let id = format!("note-{i:02}");
                p.add_block(
                    &id,
                    BlockSpec::Note {
                        xywh: Some(format!("[{},0,320,140]", i * 360)),
                    },
                    Some("page"),
                    None,
                    1,
                )?;
                if i >= 10 {
                    p.set_block_prop(
                        &id,
                        "prop:displayMode",
                        SessionValue::Any(Any::String("edgeless".into())),
                        1,
                    )?;
                }
                p.add_block(
                    &format!("note-p-{i:02}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Note body line {i}"),
                    },
                    Some(&id),
                    None,
                    1,
                )?;
            }
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            for i in 0..20 {
                let id = format!("et-{i:02}");
                p.add_block(
                    &id,
                    BlockSpec::EdgelessText {
                        xywh: Some(format!("[{},220,240,60]", i * 280)),
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
                p.add_block(
                    &format!("et-p-{i:02}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Canvas label {i}"),
                    },
                    Some(&id),
                    None,
                    1,
                )?;
            }
            for i in 0..20 {
                let id = format!("bm-{i:02}");
                p.add_block(
                    &id,
                    BlockSpec::Bookmark {
                        url: format!("https://example.com/item/{i}"),
                        title: Some(format!("Bookmark {i}")),
                        description: None,
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
                p.set_block_prop(
                    &id,
                    "prop:xywh",
                    SessionValue::Any(Any::String(format!("[{},340,260,110]", i * 300))),
                    1,
                )?;
            }
            for i in 0..120 {
                let col = i % 20;
                let row = i / 20;
                p.add_surface_element(
                    "surf",
                    &format!("sh-{i:03}"),
                    &format!("a{i:04}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},{},120,80]", col * 160, 520 + row * 120),
                        seed: i + 1,
                        filled: true,
                        text: Some(format!("Shape {i}")),
                    },
                    1,
                )?;
            }
            for i in 0..20 {
                p.add_surface_element(
                    "surf",
                    &format!("conn-{i:02}"),
                    &format!("b{i:04}"),
                    SurfaceElementSpec::Connector {
                        mode: 1,
                        seed: i + 200,
                        source: ConnectorEndpointSpec::element(
                            &format!("sh-{:03}", i * 2),
                            Some([1.0, 0.5]),
                        ),
                        target: ConnectorEndpointSpec::element(
                            &format!("sh-{:03}", i * 2 + 1),
                            Some([0.0, 0.5]),
                        ),
                        text: None,
                        label_xywh: None,
                    },
                    1,
                )?;
            }
            for g in 0..5 {
                let children: Vec<String> =
                    (0..6).map(|k| format!("sh-{:03}", g * 6 + k)).collect();
                p.add_surface_element(
                    "surf",
                    &format!("grp-{g:02}"),
                    &format!("c{g:04}"),
                    SurfaceElementSpec::Group {
                        seed: g + 500,
                        title: format!("Group {g}"),
                        children,
                    },
                    1,
                )?;
            }
            for f in 0..20 {
                let id = format!("frame-{f:02}");
                let (x, y, w, h) = if f < 16 {
                    ((f % 8) * 520, 1400 + (f / 8) * 380, 480, 340)
                } else {
                    let parent = f - 16;
                    (
                        (parent % 8) * 520 + 24,
                        1400 + (parent / 8) * 380 + 40,
                        220,
                        140,
                    )
                };
                p.add_block(
                    &id,
                    BlockSpec::Frame {
                        title: format!("Frame {f:02} Section Title"),
                        xywh: Some(format!("[{x},{y},{w},{h}]")),
                        presentation_index: None,
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
                let mut child_ids = vec![
                    (format!("sh-{:03}", f * 2), SessionValue::Any(Any::True)),
                    (format!("sh-{:03}", f * 2 + 1), SessionValue::Any(Any::True)),
                ];
                if f < 4 {
                    child_ids.push((format!("frame-{:02}", f + 16), SessionValue::Any(Any::True)));
                }
                p.set_block_prop(&id, "prop:childElementIds", SessionValue::Map(child_ids), 1)?;
            }
            Ok(())
        })
        .unwrap();
        page.read_page_snapshot().unwrap()
    }

    #[test]
    fn pan_zoom_and_group_hover_allocation_budget_on_225_element_board() {
        let snapshot = build_225_element_board();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let make_input = || EdgelessRenderInput {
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
                let initial = prepare_edgeless_scene(&mut state, &make_input(), window);
                assert_eq!(initial.frames.len(), 20);
                assert_eq!(state.authoring.painted_items.len(), 225);
                let baseline_titles: Vec<_> = initial
                    .frames
                    .iter()
                    .map(|f| Rc::clone(&f.title_inline))
                    .collect();
                drop(initial);

                let (pan_allocs, pan_bytes) = measure_allocs(|i| {
                    state.camera.pan_x = i as f32 * 13.5;
                    state.camera.pan_y = -(i as f32) * 7.25;
                    let scene = prepare_edgeless_scene(&mut state, &make_input(), window);
                    assert_eq!(state.last_frame_relayouts, 0);
                    for (f, expected) in scene.frames.iter().zip(&baseline_titles) {
                        assert!(Rc::ptr_eq(&f.title_inline, expected));
                    }
                    black_box(scene);
                });
                assert_eq!(pan_allocs, 0.0, "steady pan frame must allocate zero times");
                assert_eq!(pan_bytes, 0.0, "steady pan frame must allocate zero bytes");

                let (zoom_allocs, zoom_bytes) = measure_allocs(|i| {
                    state.camera.zoom = 0.5 + (i % 20) as f32 * 0.075;
                    let scene = prepare_edgeless_scene(&mut state, &make_input(), window);
                    assert_eq!(state.last_frame_relayouts, 0);
                    black_box(scene);
                });
                assert!(
                    zoom_allocs < 200.0 && zoom_bytes < 32_768.0,
                    "zoom fast path allocated too much: calls={zoom_allocs} bytes={zoom_bytes}"
                );

                state.camera.zoom = 1.0;
                let mut hover_a = Some("sh-000".to_string());
                let mut hover_b = Some("sh-050".to_string());
                let (hover_allocs, hover_bytes) = measure_allocs(|i| {
                    if i % 2 == 0 {
                        std::mem::swap(&mut state.authoring.hovered_item, &mut hover_a);
                        let scene = prepare_edgeless_scene(&mut state, &make_input(), window);
                        black_box(scene);
                        std::mem::swap(&mut state.authoring.hovered_item, &mut hover_a);
                    } else {
                        std::mem::swap(&mut state.authoring.hovered_item, &mut hover_b);
                        let scene = prepare_edgeless_scene(&mut state, &make_input(), window);
                        black_box(scene);
                        std::mem::swap(&mut state.authoring.hovered_item, &mut hover_b);
                    }
                });
                assert!(
                    hover_allocs < 32.0 && hover_bytes < 32_768.0,
                    "group hover toggle allocated too much: calls={hover_allocs} bytes={hover_bytes}"
                );

                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn edgeless_scene_cache_invalidation_and_fast_path_regressions() {
        let snap_a = build_225_element_board();
        let mut snap_b = snap_a.clone();
        if let Some(root) = snap_b.root.as_mut()
            && let Some(first_note) = root.children.first_mut()
            && let BlockContent::Note { xywh, .. } = &mut first_note.content
        {
            *xywh = "[420,88,320,140]".into();
        }
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let run_scene =
                    |state: &mut EdgelessCanvasState,
                     snapshot: &blocksuite_playground_doc::read::PageSnapshot| {
                        let input = EdgelessRenderInput {
                            snapshot,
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
                        prepare_edgeless_scene(state, &input, window)
                    };

                // 1. Default JS 0.27.5 behavior (`enable_advanced_block_visibility == false`):
                // selecting a Page Note hides page_order_badge; enabling the flag builds and
                // releases it on selection toggle.
                let s0 = run_scene(&mut state, &snap_a);
                assert!(s0.notes[0].page_order_badge.is_none());
                state.authoring.selection.insert("note-00".into());
                let s_default_sel = run_scene(&mut state, &snap_a);
                assert!(
                    s_default_sel.notes[0].page_order_badge.is_none(),
                    "selected Page Note must hide order badge by default (JS 0.27.5 enable_advanced_block_visibility = false)"
                );
                state.enable_advanced_block_visibility = true;
                let s_sel = run_scene(&mut state, &snap_a);
                let badge = Rc::downgrade(
                    s_sel.notes[0]
                        .page_order_badge
                        .as_ref()
                        .expect("selected page note must build order badge"),
                );
                assert_eq!(
                    state.authoring.single_selected().map(|i| i.id.as_str()),
                    Some("note-00")
                );
                drop(s_sel);
                state.authoring.selection.clear();
                let s_desel = run_scene(&mut state, &snap_a);
                assert!(s_desel.notes[0].page_order_badge.is_none());
                assert_eq!(badge.strong_count(), 0);
                drop(s_desel);

                // Re-select with flag enabled, then toggle flag back to false (`false -> true -> false`).
                state.authoring.selection.insert("note-00".into());
                let s_resel = run_scene(&mut state, &snap_a);
                let badge_resel = Rc::downgrade(
                    s_resel.notes[0]
                        .page_order_badge
                        .as_ref()
                        .expect("reselected page note must build order badge"),
                );
                drop(s_resel);
                state.enable_advanced_block_visibility = false;
                let s_disabled = run_scene(&mut state, &snap_a);
                assert!(s_disabled.notes[0].page_order_badge.is_none());
                assert_eq!(badge_resel.strong_count(), 0);
                assert!(state.note_flows["note-00"].order_badge.is_none());

                // 2. Group hover enter and leave updates scene.order without sticking.
                let group_visible = |scene: &PreparedEdgelessScene, gid: &str| {
                    scene.order.iter().any(|entry| match *entry {
                        PaintItem::Surface(l, i) => scene.surfaces[l].group_id(i) == Some(gid),
                        _ => false,
                    })
                };
                assert!(!group_visible(&s_disabled, "grp-00"));
                state.authoring.hovered_item = Some("sh-000".into());
                let s_hover_in = run_scene(&mut state, &snap_a);
                assert!(group_visible(&s_hover_in, "grp-00"));
                state.authoring.hovered_item = Some("sh-050".into());
                let s_hover_out = run_scene(&mut state, &snap_a);
                assert!(!group_visible(&s_hover_out, "grp-00"));
                state.authoring.hovered_item = None;
                drop((s0, s_disabled, s_hover_in, s_hover_out));

                // 3. Zoom change updates title_pill_rect on scene.frames and painted_items, and
                //    truncates/restores long frame titles across zoom thresholds.
                state.camera.zoom = 1.0;
                let z1 = run_scene(&mut state, &snap_a);
                let pill_z1 = z1.frames[0].title_pill_rect;
                let width_z1 = z1.frames[0].title_inline.content_width();
                let painted_pill_z1 = state
                    .authoring
                    .painted_item("frame-00")
                    .unwrap()
                    .title_pill_rect;
                assert_eq!(painted_pill_z1, Some(pill_z1));
                drop(z1);

                state.camera.zoom = 0.2;
                let z_small = run_scene(&mut state, &snap_a);
                let pill_small = z_small.frames[0].title_pill_rect;
                let width_small = z_small.frames[0].title_inline.content_width();
                assert_ne!(pill_small, pill_z1);
                assert!(
                    width_small < width_z1,
                    "zooming out must truncate long frame title"
                );
                assert_eq!(
                    state
                        .authoring
                        .painted_item("frame-00")
                        .unwrap()
                        .title_pill_rect,
                    Some(pill_small)
                );
                drop(z_small);

                state.camera.zoom = 1.0;
                let z_back = run_scene(&mut state, &snap_a);
                assert_eq!(z_back.frames[0].title_pill_rect, pill_z1);
                assert!((z_back.frames[0].title_inline.content_width() - width_z1).abs() < 0.01);
                drop(z_back);

                // 4. Bypass conditions: live_overrides, caption_draft, and image_resize_preview never hit stale cache.
                let base_note_rect = state.authoring.painted_item("note-00").unwrap().rect;
                state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (100.0, 50.0),
                    initial: vec![super::super::DragItemInitial {
                        id: "note-00".into(),
                        kind: super::super::SpatialItemKind::Note,
                        surface_id: None,
                        rect: base_note_rect,
                        rotate_deg: 0.0,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                let s_drag = run_scene(&mut state, &snap_a);
                assert_eq!(s_drag.notes[0].rect.x, base_note_rect.x + 100.0);
                assert_eq!(
                    state.authoring.painted_item("note-00").unwrap().rect.x,
                    base_note_rect.x + 100.0
                );
                state.authoring.gesture = None;
                drop(s_drag);

                let s_clean = run_scene(&mut state, &snap_a);
                assert_eq!(s_clean.notes[0].rect.x, base_note_rect.x);
                assert!(state.prepared_scene.is_some());
                drop(s_clean);

                state.caption_draft = Some(CaptionDraft {
                    block_id: "bm-00".into(),
                    text: "Live draft".into(),
                });
                let _ = run_scene(&mut state, &snap_a);
                assert!(state.prepared_scene.is_none());
                state.caption_draft = None;

                let _ = run_scene(&mut state, &snap_a);
                assert!(state.prepared_scene.is_some());
                state.image_resize_preview = Some(("note-p-00".into(), 200.0, 120.0));
                let _ = run_scene(&mut state, &snap_a);
                assert!(state.prepared_scene.is_none());
                state.image_resize_preview = None;

                // 5. Same doc_rev with a different PageSnapshot must not false-hit Layer 1 cache.
                let s_a = run_scene(&mut state, &snap_a);
                assert_eq!(s_a.notes[0].rect.x, 0.0);
                let s_b = run_scene(&mut state, &snap_b);
                assert_eq!(s_b.notes[0].rect.x, 420.0);
                assert_eq!(
                    state.authoring.painted_item("note-00").unwrap().rect.x,
                    420.0
                );
                drop((s_a, s_b));

                // 6. sync_note_database_state clears surfaces, prepared_scene, and group_order.
                state.authoring.hovered_item = Some("sh-000".into());
                let _ = run_scene(&mut state, &snap_a);
                assert!(state.surfaces.is_some());
                assert!(state.prepared_scene.is_some());
                assert!(state.group_order.is_some());
                state.sync_note_database_state(
                    "note-00",
                    &crate::database::DatabaseFlowState::default(),
                );
                assert!(state.surfaces.is_none());
                assert!(state.prepared_scene.is_none());
                assert!(state.group_order.is_none());
                state.authoring.hovered_item = None;
                let _ = run_scene(&mut state, &snap_a);

                // 7. Direct painted_items replacement falls back safely without stale index hits.
                let mut custom = state.authoring.painted_items[0].clone();
                custom.id = "custom-replaced".into();
                state.authoring.painted_items = vec![custom].into();
                assert_eq!(
                    state
                        .authoring
                        .painted_item("custom-replaced")
                        .map(|i| i.id.as_str()),
                    Some("custom-replaced")
                );
                assert!(state.authoring.painted_item("note-00").is_none());

                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }

    struct EmptyView;

    impl ui::Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn prepare_edgeless_scene_filters_large_frame_children_in_single_pass() {
        let mut page = PageDocSession::new("large-frame", 72).unwrap();
        page.structural_edit(1, |p| {
            p.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)?;
            p.add_block(
                "note-large",
                BlockSpec::Note {
                    xywh: Some("[0,0,400,200]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            for i in 0..1024 {
                p.add_block(
                    &format!("p-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some("note-large"),
                    None,
                    1,
                )?;
            }
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            let mut entries = Vec::with_capacity(1026);
            for i in 0..1024 {
                let id = format!("sh-{i}");
                let val = match i % 4 {
                    0 => Any::True,
                    1 => Any::False,
                    2 => Any::Integer(1),
                    _ => Any::Null,
                };
                entries.push((id.clone(), SessionValue::Any(val)));
                p.add_surface_element(
                    "surf",
                    &id,
                    &format!("a{i:04}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},100,40,40]", 100 + (i % 32) * 50),
                        seed: i,
                        filled: true,
                        text: None,
                    },
                    1,
                )?;
            }
            entries.push(("dangling-child".into(), SessionValue::Any(Any::True)));
            entries.push(("frame-large".into(), SessionValue::Any(Any::True)));
            p.add_block(
                "frame-large",
                BlockSpec::Frame {
                    title: "".into(),
                    xywh: Some("[50,50,2000,400]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-large",
                "prop:childElementIds",
                SessionValue::Map(entries),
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
                let mut state = EdgelessCanvasState::new();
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
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                prepare_edgeless_scene(&mut state, &input, window);
                let frame_info = state
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == "frame-large")
                    .expect("frame-large must be in painted_items");
                assert_eq!(frame_info.frame_children.len(), 1024);
                assert!(
                    !frame_info
                        .frame_children
                        .iter()
                        .any(|c| c == "dangling-child")
                );
                assert!(!frame_info.frame_children.iter().any(|c| c == "frame-large"));
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn edgeless_text_applies_font_family_weight_style_align_and_color() {
        use blocksuite_playground_doc::read::PageSnapshot;
        use blocksuite_playground_doc::schema::ParagraphType;
        use blocksuite_playground_doc::session::PageDocSession;
        use ui::{Application, HeadlessPlatform};
        use y_octo::{Any, SessionValue};

        use crate::block_flow::FlowTextLayout;
        use crate::rich_text::{CaretPosition, WrapAffinity};

        struct EmptyView;
        impl ui::Render for EmptyView {
            fn render(
                &mut self,
                _: &mut ui::Window,
                _: &mut ui::Context<Self>,
            ) -> impl ui::IntoElement {
                ui::div()
            }
        }

        let build_snapshot = |family: &str, weight: &str, style: &str, align: &str, color: &str| {
            let mut page = PageDocSession::new("edgeless-text-style-doc", 1).unwrap();
            page.structural_edit(1, |p| {
                p.add_block(
                    "page",
                    BlockSpec::Page {
                        title: String::new(),
                    },
                    None,
                    None,
                    1,
                )?;
                p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
                p.add_block(
                    "et",
                    BlockSpec::EdgelessText {
                        xywh: Some("[0,0,260,80]".into()),
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
                p.set_block_prop("et", "prop:hasMaxWidth", SessionValue::Any(Any::True), 1)?;
                p.set_block_prop(
                    "et",
                    "prop:fontFamily",
                    SessionValue::Any(Any::String(family.into())),
                    1,
                )?;
                p.set_block_prop(
                    "et",
                    "prop:fontWeight",
                    SessionValue::Any(Any::String(weight.into())),
                    1,
                )?;
                p.set_block_prop(
                    "et",
                    "prop:fontStyle",
                    SessionValue::Any(Any::String(style.into())),
                    1,
                )?;
                p.set_block_prop(
                    "et",
                    "prop:textAlign",
                    SessionValue::Any(Any::String(align.into())),
                    1,
                )?;
                p.set_block_prop(
                    "et",
                    "prop:color",
                    SessionValue::Any(Any::String(color.into())),
                    1,
                )?;
                p.add_block(
                    "p1",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Hello World".into(),
                    },
                    Some("et"),
                    None,
                    1,
                )?;
                Ok(())
            })
            .unwrap();
            page.read_page_snapshot().unwrap()
        };

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());

        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let measure = |snap: &PageSnapshot, doc_rev: u64| {
                    let mut state = EdgelessCanvasState::new();
                    let input = EdgelessRenderInput {
                        snapshot: snap,
                        doc_rev,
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
                        form_factor: FormFactor::Desktop,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                        editing_selection: None,
                        local_collapsed: None,
                        default_code_line_numbers: None,
                    };
                    let scene = prepare_edgeless_scene(&mut state, &input, window);
                    let et = scene.texts.first().expect("edgeless text must be prepared");
                    let block = et.layout.blocks.first().expect("paragraph block");
                    let text = block.body.text.as_ref().expect("paragraph text");
                    let FlowTextLayout::Rich(rich) = &text.layout else {
                        panic!("expected rich paragraph layout");
                    };
                    let natural_w = text.layout.natural_width();
                    let caret_x = rich
                        .caret_rect(CaretPosition {
                            utf16_offset: 0,
                            affinity: WrapAffinity::Downstream,
                        })
                        .origin
                        .x;
                    let line_x = rich.lines().first().map(|l| f32::from(l.x)).unwrap_or(0.0);
                    let line_w = rich
                        .lines()
                        .first()
                        .map(|l| f32::from(l.width))
                        .unwrap_or(0.0);
                    (natural_w, f32::from(caret_x), line_x, line_w)
                };

                let base = build_snapshot(
                    "blocksuite:surface:Inter",
                    "400",
                    "normal",
                    "left",
                    "#000000",
                );
                let bold = build_snapshot(
                    "blocksuite:surface:Inter",
                    "700",
                    "normal",
                    "left",
                    "#000000",
                );
                let serif = build_snapshot(
                    "blocksuite:surface:BebasNeue",
                    "400",
                    "normal",
                    "left",
                    "#000000",
                );
                let italic = build_snapshot(
                    "blocksuite:surface:Inter",
                    "400",
                    "italic",
                    "left",
                    "#000000",
                );
                let center = build_snapshot(
                    "blocksuite:surface:Inter",
                    "400",
                    "normal",
                    "center",
                    "#fb7081",
                );
                let right = build_snapshot(
                    "blocksuite:surface:Inter",
                    "400",
                    "normal",
                    "right",
                    "#fb7081",
                );

                let (base_w, base_x, _, base_line_w) = measure(&base, 1);
                let (bold_w, _, _, _) = measure(&bold, 2);
                let (serif_w, _, _, _) = measure(&serif, 3);
                let (_, _, _, italic_line_w) = measure(&italic, 4);
                let (_, center_x, _, _) = measure(&center, 5);
                let (_, right_x, _, _) = measure(&right, 6);

                assert!(base_line_w > 0.0 && italic_line_w > 0.0);
                assert!(
                    (bold_w - base_w).abs() > 0.5,
                    "bold weight should change natural width: base={base_w}, bold={bold_w}"
                );
                assert!(
                    (serif_w - base_w).abs() > 0.5,
                    "different fontFamily should change natural width: base={base_w}, other={serif_w}"
                );
                assert!(
                    base_x < center_x && center_x < right_x,
                    "textAlign should shift caret x: left={base_x}, center={center_x}, right={right_x}"
                );
                let parsed = crate::edgeless::defaults::edgeless_text_container_style(
                    italic
                        .root
                        .as_ref()
                        .unwrap()
                        .walk()
                        .find(|n| n.id == "et")
                        .unwrap(),
                );
                assert!(parsed.italic);
                assert_eq!(parsed.font_weight, Some(400.0));
                assert_eq!(parsed.font_family.as_deref(), Some("Inter"));
                assert_eq!(
                    parsed.default_align,
                    Some(blocksuite_playground_doc::read::TextAlign::Left)
                );
                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn steady_drag_has_zero_alloc_selection_queries_and_reuses_live_overrides_on_225_board() {
        let snapshot = build_225_element_board();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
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
                let _ = prepare_edgeless_scene(&mut state, &input, window);

                let mut multi_initial = Vec::with_capacity(30);
                for idx in 0..30 {
                    let id = format!("sh-{idx:03}");
                    let item = state.authoring.painted_item(&id).unwrap().clone();
                    multi_initial.push(super::super::DragItemInitial {
                        id: item.id,
                        kind: item.kind,
                        surface_id: item.surface_id,
                        rect: item.rect,
                        rotate_deg: item.rotate_deg,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    });
                }

                for (label, sel_count) in [("single", 1usize), ("multi_30", 30usize)] {
                    let initial = multi_initial[..sel_count].to_vec();
                    let first_base_x = initial[0].rect.x;
                    state.authoring.selection = initial.iter().map(|it| it.id.clone()).collect();
                    state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                        start_world: (0.0, 0.0),
                        current_world: (10.0, 5.0),
                        initial: initial.clone(),
                        shift: false,
                        alt_clone: false,
                        pending_dblclick: None,
                    });

                    // Cold drag frame populates scratch.
                    let _ = prepare_edgeless_scene(&mut state, &input, window);
                    LIVE_OVERRIDES_SCRATCH.with(|cell| {
                        assert_eq!(cell.borrow().len(), sel_count, "{label} scratch len");
                    });

                    let (query_allocs, query_bytes) = measure_allocs(|frame| {
                        if let Some(super::super::EdgelessGesture::DragSelection {
                            current_world,
                            ..
                        }) = &mut state.authoring.gesture
                        {
                            *current_world = (frame as f32 * 2.0, frame as f32 * 1.5);
                        }
                        let sel_box = state.authoring.selection_world_box().unwrap();
                        let rot = state.authoring.single_selected_live_rotate_deg();
                        black_box((sel_box, rot));
                    });
                    assert_eq!(
                        query_allocs, 0.0,
                        "{label}: selection queries must allocate 0 calls"
                    );
                    assert_eq!(
                        query_bytes, 0.0,
                        "{label}: selection queries must allocate 0 bytes"
                    );

                    let scene = prepare_edgeless_scene(&mut state, &input, window);
                    let expected_dx = match &state.authoring.gesture {
                        Some(super::super::EdgelessGesture::DragSelection {
                            current_world,
                            ..
                        }) => current_world.0,
                        _ => 0.0,
                    };
                    assert_eq!(
                        state.authoring.painted_item("sh-000").unwrap().rect.x,
                        first_base_x + expected_dx,
                        "{label}: painted item must reflect live delta"
                    );
                    drop(scene);
                }

                // Ending gesture clears scratch and restores Layer 1 cache hits.
                state.authoring.gesture = None;
                let _ = prepare_edgeless_scene(&mut state, &input, window);
                LIVE_OVERRIDES_SCRATCH.with(|cell| {
                    assert!(cell.borrow().is_empty(), "idle frame must clear scratch");
                });
                assert!(state.prepared_scene.is_some());

                cx.new(|_| EmptyView)
            })
            .unwrap();
        });
    }

    struct TestEmptyView;

    impl ui::Render for TestEmptyView {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn test_render_input<'a>(
        snapshot: &'a blocksuite_playground_doc::read::PageSnapshot,
        palette: &'a crate::theme::Palette,
        page_titles: &'a BTreeMap<String, String>,
        images: &'a HashMap<String, crate::block_flow::ImageSlot>,
    ) -> EdgelessRenderInput<'a> {
        EdgelessRenderInput {
            snapshot,
            doc_rev: 1,
            env_rev: 1,
            preview_rev: 0,
            preedit_nonce: 0,
            theme: PlaygroundTheme::Light,
            palette,
            page_titles,
            images,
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
        }
    }

    fn drag_initial_for(state: &EdgelessCanvasState, id: &str) -> super::super::DragItemInitial {
        let item = state.authoring.painted_item(id).unwrap().clone();
        super::super::DragItemInitial {
            id: item.id,
            kind: item.kind,
            surface_id: item.surface_id,
            rect: item.rect,
            rotate_deg: item.rotate_deg,
            scale: 1.0,
            flavour: None,
            connector_source: None,
            connector_target: None,
            connector_label_xywh: None,
        }
    }

    fn assert_scenes_match(
        label: &str,
        actual: &PreparedEdgelessScene,
        cold: &PreparedEdgelessScene,
    ) {
        assert_eq!(actual.frames.len(), cold.frames.len(), "{label} frames len");
        for (a, b) in actual.frames.iter().zip(cold.frames.iter()) {
            assert_eq!(a.id, b.id, "{label} frame id");
            assert_eq!(a.rect, b.rect, "{label} frame {} rect", a.id);
            assert_eq!(
                a.title_pill_rect, b.title_pill_rect,
                "{label} frame {} title_pill_rect",
                a.id
            );
            assert_eq!(
                a.title_pill_screen_size, b.title_pill_screen_size,
                "{label} frame {} pill_screen_size",
                a.id
            );
            assert_eq!(a.title_hidden, b.title_hidden, "{label} frame hidden");
        }
        assert_eq!(actual.notes.len(), cold.notes.len(), "{label} notes len");
        for (a, b) in actual.notes.iter().zip(cold.notes.iter()) {
            assert_eq!(a.id, b.id, "{label} note id");
            assert_eq!(a.rect, b.rect, "{label} note {} rect", a.id);
            assert_eq!(a.scale, b.scale, "{label} note {} scale", a.id);
            assert_eq!(
                a.page_order_badge.is_some(),
                b.page_order_badge.is_some(),
                "{label} note {} badge",
                a.id
            );
            assert_eq!(a.layout.width, b.layout.width, "{label} note layout w");
            assert_eq!(a.layout.height, b.layout.height, "{label} note layout h");
        }
        assert_eq!(actual.texts.len(), cold.texts.len(), "{label} texts len");
        for (a, b) in actual.texts.iter().zip(cold.texts.iter()) {
            assert_eq!(a.id, b.id, "{label} text id");
            assert_eq!(a.rect, b.rect, "{label} text {} rect", a.id);
            assert_eq!(a.world_aabb, b.world_aabb, "{label} text {} aabb", a.id);
            assert_eq!(a.rotate_deg, b.rotate_deg, "{label} text {} rot", a.id);
            assert_eq!(a.layout.width, b.layout.width, "{label} text layout w");
            assert_eq!(a.layout.height, b.layout.height, "{label} text layout h");
        }
        assert_eq!(
            actual.surface_blocks.len(),
            cold.surface_blocks.len(),
            "{label} blocks len"
        );
        for (a, b) in actual.surface_blocks.iter().zip(cold.surface_blocks.iter()) {
            assert_eq!(a.id, b.id, "{label} block id");
            assert_eq!(a.rect, b.rect, "{label} block {} rect", a.id);
            assert_eq!(a.world_aabb, b.world_aabb, "{label} block {} aabb", a.id);
            assert_eq!(
                match &a.body {
                    crate::edgeless::canvas::SurfaceBlockBody::Flow { synced_doc, .. } =>
                        synced_doc.as_ref().map(|c| c.folded),
                    _ => None,
                },
                match &b.body {
                    crate::edgeless::canvas::SurfaceBlockBody::Flow { synced_doc, .. } =>
                        synced_doc.as_ref().map(|c| c.folded),
                    _ => None,
                },
                "{label} block {} folded",
                a.id
            );
        }
        assert_eq!(&*actual.order, &*cold.order, "{label} order");
    }

    #[test]
    fn unselected_drag_and_nested_frame_reparenting_match_cold_rebuild() {
        let snapshot = build_225_element_board();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = test_render_input(&snapshot, &palette, &page_titles, &images);

                let idle = prepare_edgeless_scene(&mut state, &input, window);
                let clean_frames_ptr = idle.frames.as_ptr();
                let clean_notes_ptr = idle.notes.as_ptr();
                drop(idle);

                // 1) Dragging a previously unselected Shape updates selection_sig + live_overrides
                // simultaneously on frame 1 and still reuses CachedSpatialScene with 0 spatial copies.
                let sh_init = drag_initial_for(&state, "sh-000");
                state.authoring.selection = ["sh-000".to_string()].into_iter().collect();
                state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (24.0, 16.0),
                    initial: vec![sh_init],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                let sh_drag = prepare_edgeless_scene(&mut state, &input, window);
                assert_eq!(state.last_frame_relayouts, 0);
                assert_eq!(sh_drag.frames.as_ptr(), clean_frames_ptr);
                assert_eq!(sh_drag.notes.as_ptr(), clean_notes_ptr);
                assert!(state.prepared_scene.is_some());
                drop(sh_drag);

                // 2) Dragging a previously unselected Page Note syncs page_order_badge and matches cold.
                state.enable_advanced_block_visibility = true;
                let note_init = drag_initial_for(&state, "note-00");
                state.authoring.selection = ["note-00".to_string()].into_iter().collect();
                state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (15.0, 25.0),
                    initial: vec![note_init],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                let note_drag = prepare_edgeless_scene(&mut state, &input, window);
                assert!(note_drag.notes[0].page_order_badge.is_some());
                let mut cold_state = EdgelessCanvasState::new();
                cold_state.enable_advanced_block_visibility = true;
                cold_state.camera.zoom = state.camera.zoom;
                cold_state.authoring.selection = state.authoring.selection.clone();
                cold_state.authoring.gesture = state.authoring.gesture.clone();
                let cold_note = prepare_edgeless_scene(&mut cold_state, &input, window);
                assert_scenes_match("unselected_page_note_drag", &note_drag, &cold_note);
                drop(note_drag);

                // 3) Deselecting & releasing clears page_order_badge and entry.order_badge.
                state.authoring.selection.clear();
                state.authoring.gesture = None;
                let released = prepare_edgeless_scene(&mut state, &input, window);
                assert_eq!(state.last_frame_relayouts, 0);
                assert!(released.notes[0].page_order_badge.is_none());
                assert!(state.note_flows["note-00"].order_badge.is_none());
                drop(released);

                // 4) Nested Frame pill reset (P0-2): build board with outer frame enclosing inner frame.
                let mut nested = PageDocSession::new("nested-frame", 97).unwrap();
                nested
                    .structural_edit(1, |p| {
                        p.add_block(
                            "page",
                            BlockSpec::Page {
                                title: "Nested".into(),
                            },
                            None,
                            None,
                            1,
                        )?;
                        p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
                        p.add_block(
                            "frame-outer",
                            BlockSpec::Frame {
                                title: "Outer".into(),
                                xywh: Some("[0,0,600,400]".into()),
                                presentation_index: None,
                            },
                            Some("surf"),
                            None,
                            1,
                        )?;
                        p.add_block(
                            "frame-inner",
                            BlockSpec::Frame {
                                title: "Inner".into(),
                                xywh: Some("[80,80,200,140]".into()),
                                presentation_index: None,
                            },
                            Some("surf"),
                            None,
                            1,
                        )?;
                        Ok(())
                    })
                    .unwrap();
                let nested_snap = nested.read_page_snapshot().unwrap();
                let n_input = test_render_input(&nested_snap, &palette, &page_titles, &images);
                let mut n_state = EdgelessCanvasState::new();
                n_state.camera.zoom = 1.0;
                let n_idle = prepare_edgeless_scene(&mut n_state, &n_input, window);
                let inner_nested_y = n_idle.frames[1].title_pill_rect.y;
                assert!(
                    inner_nested_y > 80.0,
                    "inner pill starts nested inside frame"
                );
                drop(n_idle);

                // Drag ONLY outer frame far away: unmoved inner frame pill must pop back outside!
                let outer_init = drag_initial_for(&n_state, "frame-outer");
                n_state.authoring.selection = ["frame-outer".to_string()].into_iter().collect();
                n_state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (1000.0, 0.0),
                    initial: vec![outer_init.clone()],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                let unnested = prepare_edgeless_scene(&mut n_state, &n_input, window);
                let mut cold_n = EdgelessCanvasState::new();
                cold_n.camera.zoom = 1.0;
                cold_n.authoring.selection = n_state.authoring.selection.clone();
                cold_n.authoring.gesture = n_state.authoring.gesture.clone();
                let cold_unnested = prepare_edgeless_scene(&mut cold_n, &n_input, window);
                assert_scenes_match("nested_frame_drag_outer_away", &unnested, &cold_unnested);
                assert!(
                    unnested.frames[1].title_pill_rect.y < 80.0,
                    "unmoved inner pill must return above frame"
                );
                drop(unnested);

                // Drag outer frame back over inner frame: inner pill must nest again!
                if let Some(super::super::EdgelessGesture::DragSelection {
                    current_world, ..
                }) = &mut n_state.authoring.gesture
                {
                    *current_world = (10.0, 10.0);
                }
                let renested = prepare_edgeless_scene(&mut n_state, &n_input, window);
                cold_n.authoring.gesture = n_state.authoring.gesture.clone();
                let cold_renested = prepare_edgeless_scene(&mut cold_n, &n_input, window);
                assert_scenes_match("nested_frame_drag_outer_back", &renested, &cold_renested);
                assert!(renested.frames[1].title_pill_rect.y > 80.0);

                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn spatial_block_drag_resize_zoom_fallback_and_release_match_cold_rebuild() {
        let mut page = PageDocSession::new("spatial-blocks-drag", 97).unwrap();
        page.structural_edit(1, |p| {
            p.add_block(
                "page",
                BlockSpec::Page {
                    title: "Spatial".into(),
                },
                None,
                None,
                1,
            )?;
            p.add_block(
                "note-exp",
                BlockSpec::Note {
                    xywh: Some("[0,0,280,100]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            p.add_block(
                "note-exp-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Expanded note body with enough words to wrap when resized".into(),
                },
                Some("note-exp"),
                None,
                1,
            )?;
            p.add_block(
                "note-col",
                BlockSpec::Note {
                    xywh: Some("[340,0,260,80]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            p.set_block_prop("note-col", "prop:collapse", SessionValue::Any(Any::True), 1)?;
            p.add_block(
                "note-col-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Collapsed note body".into(),
                },
                Some("note-col"),
                None,
                1,
            )?;
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_block(
                "et-small",
                BlockSpec::EdgelessText {
                    xywh: Some("[0,220,30,30]".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "et-small",
                "prop:scale",
                SessionValue::Any(Any::Float64(0.5.into())),
                1,
            )?;
            p.add_block(
                "et-small-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Short".into(),
                },
                Some("et-small"),
                None,
                1,
            )?;
            p.add_block(
                "synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "linked-1".into(),
                    caption: String::new(),
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "synced",
                "prop:xywh",
                SessionValue::Any(Any::String("[340,220,320,240]".into())),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = page.read_page_snapshot().unwrap();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = test_render_input(&snapshot, &palette, &page_titles, &images);

                let idle = prepare_edgeless_scene(&mut state, &input, window);
                drop(idle);

                // Table of drag/resize scenarios (translate + resize on Note, EdgelessText scale=0.5, EmbedSyncedDoc fold).
                let cases = [
                    (
                        "note_exp_translate",
                        "note-exp",
                        WorldRect::new(20.0, 30.0, 280.0, 100.0),
                    ),
                    (
                        "note_exp_resize",
                        "note-exp",
                        WorldRect::new(0.0, 0.0, 180.0, 100.0),
                    ),
                    (
                        "note_col_translate",
                        "note-col",
                        WorldRect::new(360.0, 20.0, 260.0, 80.0),
                    ),
                    (
                        "et_small_translate",
                        "et-small",
                        WorldRect::new(40.0, 240.0, 60.0, 30.0),
                    ),
                    (
                        "synced_fold_resize",
                        "synced",
                        WorldRect::new(340.0, 220.0, 320.0, 48.0),
                    ),
                ];
                for (label, id, target_rect) in cases {
                    let init = drag_initial_for(&state, id);
                    let dx = target_rect.x - init.rect.x;
                    let dy = target_rect.y - init.rect.y;
                    state.authoring.selection = [id.to_string()].into_iter().collect();
                    if target_rect.w != init.rect.w || target_rect.h != init.rect.h {
                        state.authoring.gesture =
                            Some(super::super::EdgelessGesture::ResizeSelection {
                                handle: super::super::HandleKind::SE,
                                start_world: (init.rect.right(), init.rect.bottom()),
                                current_world: (target_rect.right(), target_rect.bottom()),
                                initial_box: init.rect,
                                initial: vec![init],
                                shift: false,
                                rotate_deg: 0.0,
                            });
                    } else {
                        state.authoring.gesture =
                            Some(super::super::EdgelessGesture::DragSelection {
                                start_world: (0.0, 0.0),
                                current_world: (dx, dy),
                                initial: vec![init],
                                shift: false,
                                alt_clone: false,
                                pending_dblclick: None,
                            });
                    }
                    let actual = prepare_edgeless_scene(&mut state, &input, window);
                    let mut cold_state = EdgelessCanvasState::new();
                    cold_state.camera.zoom = state.camera.zoom;
                    cold_state.authoring.selection = state.authoring.selection.clone();
                    cold_state.authoring.gesture = state.authoring.gesture.clone();
                    let cold = prepare_edgeless_scene(&mut cold_state, &input, window);
                    assert_scenes_match(label, &actual, &cold);
                }

                // Mid-drag zoom change falls back without destroying clean prepared_scene.
                let init_note = drag_initial_for(&state, "note-exp");
                state.authoring.selection = ["note-exp".to_string()].into_iter().collect();
                state.authoring.gesture = Some(super::super::EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (10.0, 10.0),
                    initial: vec![init_note],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });
                state.camera.zoom = 1.5;
                let _ = prepare_edgeless_scene(&mut state, &input, window);
                assert!(
                    state.prepared_scene.is_some(),
                    "mid-drag zoom fallback must preserve clean prepared_scene"
                );

                // Cancel/release restores zoom=1.0 and reuses clean prepared_scene with 0 relayouts.
                state.camera.zoom = 1.0;
                state.authoring.gesture = None;
                let released = prepare_edgeless_scene(&mut state, &input, window);
                assert_eq!(state.last_frame_relayouts, 0);
                let mut cold_idle_state = EdgelessCanvasState::new();
                cold_idle_state.camera.zoom = 1.0;
                cold_idle_state.authoring.selection = state.authoring.selection.clone();
                let cold_idle = prepare_edgeless_scene(&mut cold_idle_state, &input, window);
                assert_scenes_match("release_after_drag_and_zoom", &released, &cold_idle);

                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn note_layout_key_and_flow_caches_invalidate_on_font_and_scale_factor_change() {
        use std::borrow::Cow;

        let mut page = PageDocSession::new("edgeless-font-dpr", 99).unwrap();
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
            p.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,280,120]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            p.add_block(
                "note-1-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Note body".into(),
                },
                Some("note-1"),
                None,
                1,
            )?;
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_block(
                "et-1",
                BlockSpec::EdgelessText {
                    xywh: Some("[320,0,180,40]".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            p.add_block(
                "et-1-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Canvas text".into(),
                },
                Some("et-1"),
                None,
                1,
            )?;
            p.add_block(
                "bm-1",
                BlockSpec::Bookmark {
                    url: "https://example.com".into(),
                    title: Some("Example".into()),
                    description: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "bm-1",
                "prop:xywh",
                SessionValue::Any(Any::String("[0,180,320,114]".into())),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = page.read_page_snapshot().unwrap();
        let palette = PlaygroundTheme::Light.palette();
        let page_titles = BTreeMap::new();
        let images = HashMap::new();
        let input = test_render_input(&snapshot, &palette, &page_titles, &images);

        let fonts = crate::theme::bundled_font_bytes();
        let app_1x = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(move |cx| {
                cx.text_system()
                    .add_fonts(vec![Cow::Borrowed(fonts[1])])
                    .unwrap();
            });
        let app_2x = Application::with_platform(HeadlessPlatform::new(1280, 800, 2.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());

        let mut state = EdgelessCanvasState::new();
        state.camera.zoom = 1.0;

        let (note_1x, text_1x, sb_1x) = app_1x.update(|cx| {
            let win = cx
                .open_window(ui::WindowOptions::default(), |window, cx| {
                    let base_key =
                        super::super::canvas::NoteLayoutKey::from_input(&input, 280.0, 1.0, window);
                    let key_cases = [
                        (
                            "font_generation",
                            super::super::canvas::NoteLayoutKey {
                                font_cache_key: (
                                    base_key.font_cache_key.0,
                                    base_key.font_cache_key.1 + 1,
                                ),
                                ..base_key
                            },
                        ),
                        (
                            "text_system_id",
                            super::super::canvas::NoteLayoutKey {
                                font_cache_key: (
                                    base_key.font_cache_key.0 + 1,
                                    base_key.font_cache_key.1,
                                ),
                                ..base_key
                            },
                        ),
                        (
                            "scale_factor_2x",
                            super::super::canvas::NoteLayoutKey {
                                scale_factor_bits: 2.0_f32.to_bits(),
                                ..base_key
                            },
                        ),
                    ];
                    for (label, changed) in key_cases {
                        assert_ne!(base_key, changed, "{label}: NoteLayoutKey must differ");
                    }

                    let first = prepare_edgeless_scene(&mut state, &input, window);
                    assert!(state.last_frame_relayouts >= 3);
                    let second = prepare_edgeless_scene(&mut state, &input, window);
                    assert_eq!(state.last_frame_relayouts, 0);
                    assert!(Rc::ptr_eq(&first.notes[0].layout, &second.notes[0].layout));
                    assert!(Rc::ptr_eq(&first.texts[0].layout, &second.texts[0].layout));
                    let flow_rc = |sb: &PaintSurfaceBlock| match &sb.body {
                        crate::edgeless::canvas::SurfaceBlockBody::Flow { layout, .. } => {
                            Rc::clone(layout)
                        }
                        _ => panic!("expected Flow body"),
                    };
                    assert!(Rc::ptr_eq(
                        &flow_rc(&first.surface_blocks[0]),
                        &flow_rc(&second.surface_blocks[0])
                    ));

                    cx.text_system()
                        .add_fonts(vec![Cow::Borrowed(fonts[0])])
                        .unwrap();
                    let after_font = prepare_edgeless_scene(&mut state, &input, window);
                    assert!(state.last_frame_relayouts >= 3);
                    assert!(!Rc::ptr_eq(
                        &first.notes[0].layout,
                        &after_font.notes[0].layout
                    ));
                    assert!(!Rc::ptr_eq(
                        &first.texts[0].layout,
                        &after_font.texts[0].layout
                    ));
                    assert!(!Rc::ptr_eq(
                        &flow_rc(&first.surface_blocks[0]),
                        &flow_rc(&after_font.surface_blocks[0])
                    ));

                    cx.new(|_| TestEmptyView)
                })
                .unwrap();
            let _ = win;
            (
                state.note_flows["note-1"].layout.clone(),
                state.text_flows["et-1"].layout.clone(),
                state.surface_block_flows["bm-1"].layout.clone(),
            )
        });

        app_2x.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let after_dpr = prepare_edgeless_scene(&mut state, &input, window);
                assert!(state.last_frame_relayouts >= 3);
                assert!(!Rc::ptr_eq(&note_1x, &after_dpr.notes[0].layout));
                assert!(!Rc::ptr_eq(&text_1x, &after_dpr.texts[0].layout));
                let after_sb_layout = match &after_dpr.surface_blocks[0].body {
                    crate::edgeless::canvas::SurfaceBlockBody::Flow { layout, .. } => {
                        Rc::clone(layout)
                    }
                    _ => panic!("expected Flow body"),
                };
                assert!(!Rc::ptr_eq(&sb_1x, &after_sb_layout));
                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }

    #[test]
    fn edgeless_text_offscreen_relayout_at_low_zoom_keeps_xywh_without_drift() {
        use blocksuite_playground_doc::schema::ParagraphType;
        use blocksuite_playground_doc::session::PageDocSession;
        use ui::{Application, HeadlessPlatform};

        let mut page = PageDocSession::new("edgeless-text-low-zoom-doc", 1).unwrap();
        page.structural_edit(1, |p| {
            p.add_block(
                "page",
                BlockSpec::Page {
                    title: String::new(),
                },
                None,
                None,
                1,
            )?;
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            for (id, xywh) in [
                ("et-origin", "[0,0,220,26]"),
                ("et-offscreen", "[2400,-1800,220,26]"),
            ] {
                p.add_block(
                    id,
                    BlockSpec::EdgelessText {
                        xywh: Some(xywh.into()),
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
                p.add_block(
                    &format!("{id}-p"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "first\nsecond".into(),
                    },
                    Some(id),
                    None,
                    1,
                )?;
            }
            Ok(())
        })
        .unwrap();

        let snapshot = page.read_page_snapshot().unwrap();
        let palette = PlaygroundTheme::Light.palette();
        let page_titles = BTreeMap::new();
        let images = HashMap::new();
        let input = test_render_input(&snapshot, &palette, &page_titles, &images);

        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());

        let mut baseline: BTreeMap<&str, crate::edgeless::WorldRect> = BTreeMap::new();
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                for (zoom, pan_x, pan_y) in [
                    (1.0_f32, 0.0_f32, 0.0_f32),
                    (0.1, 4000.0, -3000.0),
                    (5.0, 0.0, 0.0),
                    (0.1, 0.0, 0.0),
                ] {
                    let mut state = EdgelessCanvasState::new();
                    state.camera.zoom = zoom;
                    state.camera.pan_x = pan_x;
                    state.camera.pan_y = pan_y;
                    let scene = prepare_edgeless_scene(&mut state, &input, window);
                    assert!(
                        state.last_frame_relayouts > 0,
                        "zoom={zoom} pan=({pan_x},{pan_y}): cold scene must relayout"
                    );
                    let cached = prepare_edgeless_scene(&mut state, &input, window);
                    assert_eq!(
                        state.last_frame_relayouts, 0,
                        "zoom={zoom} pan=({pan_x},{pan_y}): warm second frame must hit cache"
                    );
                    for (id, expected_x, expected_y, expected_w) in [
                        ("et-origin", 0.0_f32, 0.0_f32, 220.0_f32),
                        ("et-offscreen", 2400.0_f32, -1800.0_f32, 220.0_f32),
                    ] {
                        let text = scene
                            .texts
                            .iter()
                            .find(|t| t.id == id)
                            .expect("edgeless text in scene");
                        let cached_text = cached
                            .texts
                            .iter()
                            .find(|t| t.id == id)
                            .expect("cached edgeless text in scene");
                        assert_eq!(cached_text.rect, text.rect);
                        assert!(
                            (text.rect.x - expected_x).abs() < 0.01
                                && (text.rect.y - expected_y).abs() < 0.01
                                && (text.rect.w - expected_w).abs() < 0.01,
                            "zoom={zoom} pan=({pan_x},{pan_y}) id={id}: rect={:?}",
                            text.rect
                        );
                        let base = *baseline.entry(id).or_insert(text.rect);
                        assert_eq!(
                            text.rect, base,
                            "zoom={zoom} pan=({pan_x},{pan_y}) id={id}: rect drifted from baseline"
                        );
                    }
                }
                cx.new(|_| TestEmptyView)
            })
            .unwrap();
        });
    }
}
