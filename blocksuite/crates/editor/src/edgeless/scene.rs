//! Single-pass Edgeless scene preparation: cached note/text/surface layout and paint-order hit-test metadata.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{
    BlockContent, BlockNode, NoteDisplayMode, SurfaceElementKind,
};
use ui::Window;

use crate::{
    PlaygroundTheme,
    block_flow::FlowInput,
    surface::{SurfaceLayout, SurfaceSceneInput, WorldBounds},
};

use super::defaults::{apply_edgeless_text_style, measure_edgeless_text_width};
use super::{
    CachedNoteFlow, EdgelessCanvasState, EdgelessRenderInput, Layers, NOTE_CARD_PADDING,
    PaintEdgelessText, PaintFrame, PaintItem, PaintNote, PaintSurfaceBlock, SpatialItemInfo,
    SpatialItemKind, WorldRect, is_spatial_surface_block, note_border_radius, note_border_style,
    note_collapse, note_scale, note_shadow_type, parse_xywh, prepare_surface_block, prop_bool,
    prop_f32, resolve_edgeless_color, rotated_bounds, spatial_blocks, world_bounds, world_rect,
};

/// Enumerates all present, non-empty child keys in a frame block's `prop:childElementIds`,
/// excluding `node.id` to avoid direct self-cycles.
pub(super) fn frame_child_id_keys(node: &BlockNode) -> impl Iterator<Item = &str> {
    node.props
        .get("prop:childElementIds")
        .and_then(|v| v.as_object())
        .into_iter()
        .flat_map(|m| m.keys().map(String::as_str))
        .filter(|id| !id.is_empty() && *id != node.id)
}

/// Collects present child element ids in a frame block's `prop:childElementIds`.
///
/// Matches Web `0.27.5` `frame-model.ts` semantics where every present key (`true`, `false`,
/// `1`, `null`, etc.) denotes membership, excluding empty keys and direct self-references.
pub fn collect_frame_children(node: &BlockNode) -> Vec<String> {
    frame_child_id_keys(node).map(str::to_string).collect()
}

pub(super) struct CachedSurfaces {
    key: (u64, PlaygroundTheme, u64),
    doc_id: String,
    external: BTreeMap<String, WorldBounds>,
    pub(super) layouts: Rc<[SurfaceLayout]>,
    order: Rc<[PaintItem]>,
    painted_items: Rc<[SpatialItemInfo]>,
}

pub struct PreparedEdgelessScene {
    pub(super) frames: Vec<PaintFrame>,
    pub(super) notes: Vec<PaintNote>,
    pub(super) texts: Vec<PaintEdgelessText>,
    pub(super) surface_blocks: Vec<PaintSurfaceBlock>,
    pub(super) surfaces: Rc<[SurfaceLayout]>,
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

pub fn prepare_edgeless_scene(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> PreparedEdgelessScene {
    state.last_frame_relayouts = 0;
    let live_overrides = state.authoring.live_overrides();

    let mut frames = Vec::new();
    let mut notes = Vec::new();
    let mut texts = Vec::new();
    let mut surface_blocks = Vec::new();
    let mut surface_block_flags = Vec::new();
    // Preserve exact `sys:children` order across Frames, Notes, EdgelessTexts, and surface blocks
    // when merging equal-index items into `Layers::merge`.
    let mut spatial_order: Vec<(String, PaintItem)> = Vec::new();

    if let Some(root) = &input.snapshot.root {
        let mut active_notes = Vec::new();
        let mut active_texts = Vec::new();
        let mut next_page_order = 1usize;
        let page_note = EdgelessCanvasState::page_note(root).map(|note| note.id.as_str());

        for child in spatial_blocks(root) {
            match &child.content {
                BlockContent::Frame { title, xywh } => {
                    if let Some(mut rect) = parse_xywh(xywh) {
                        if let Some(ov) = live_overrides.get(&child.id) {
                            rect = ov.rect;
                        }
                        let idx = frames.len();
                        frames.push(super::scene_headers::prepare_paint_frame(
                            child,
                            title.plain.as_str(),
                            rect,
                            state.camera.zoom.max(0.1),
                            input,
                            window,
                        ));
                        spatial_order.push((child.id.clone(), PaintItem::Frame(idx)));
                    }
                }
                BlockContent::Note {
                    display_mode,
                    xywh,
                    background,
                    hidden,
                } if !hidden && *display_mode != NoteDisplayMode::DocOnly => {
                    let mut rect =
                        parse_xywh(xywh).unwrap_or(WorldRect::new(0.0, 0.0, 800.0, 95.0));
                    if let Some(ov) = live_overrides.get(&child.id) {
                        rect = ov.rect;
                    }
                    let scale = note_scale(child);
                    let collapse = note_collapse(child);
                    let border = note_border_style(child);
                    let border_radius = note_border_radius(child);
                    let shadows = input.theme.shadows(note_shadow_type(child));
                    let inner_width = (rect.w / scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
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
                    let layout = match state.note_flows.get_mut(&child.id) {
                        Some(cached) if cached.key == key => cached.layout.clone(),
                        _ => {
                            let flow_input = FlowInput {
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
                                form_factor: input.form_factor,
                                default_code_line_numbers: input.default_code_line_numbers,
                                utc_offset_minutes: input.utc_offset_minutes,
                                utc_offset_at: input.utc_offset_at,
                            };
                            let entry =
                                state.note_flows.entry(child.id.clone()).or_insert_with(|| {
                                    CachedNoteFlow::empty(
                                        inner_width,
                                        input.theme,
                                        is_rtl,
                                        input.form_factor,
                                        input.direction,
                                    )
                                });
                            entry.flow.local_collapsed =
                                input.local_collapsed.cloned().unwrap_or_default();
                            entry
                                .flow
                                .image_resize_preview
                                .clone_from(&state.image_resize_preview);
                            let laid_out = if page_note == Some(child.id.as_str()) {
                                entry
                                    .flow
                                    .layout_page_note(&child.children, &flow_input, window)
                            } else {
                                entry
                                    .flow
                                    .layout_nodes(&child.children, &flow_input, window)
                            };
                            state.last_frame_relayouts += laid_out.stats.laid_out as u64;
                            let rc = Rc::new(laid_out);
                            entry.key = key;
                            entry.layout = rc.clone();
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
                    active_notes.push(child.id.clone());
                    let index = child
                        .props
                        .get("prop:index")
                        .and_then(|v| v.as_str())
                        .unwrap_or("a0")
                        .to_string();
                    let locked = prop_bool(child, "prop:lockedBySelf", false);
                    let selected = state.authoring.selection.contains(&child.id);
                    let page_order_badge = if *display_mode != NoteDisplayMode::EdgelessOnly {
                        let order_num = next_page_order;
                        next_page_order += 1;
                        selected.then(|| {
                            super::scene_headers::prepare_cached_note_order_badge(
                                state.note_flows.get_mut(&child.id),
                                order_num,
                                input,
                                window,
                            )
                        })
                    } else {
                        None
                    };
                    if !selected && let Some(entry) = state.note_flows.get_mut(&child.id) {
                        entry.order_badge = None;
                    }
                    let idx = notes.len();
                    notes.push(PaintNote {
                        id: child.id.clone(),
                        index,
                        rect,
                        scale,
                        border,
                        border_color: input.palette.border,
                        border_radius,
                        shadows,
                        fill,
                        layout,
                        locked,
                        page_order_badge,
                    });
                    spatial_order.push((child.id.clone(), PaintItem::Note(idx)));
                }
                BlockContent::EdgelessText { xywh } => {
                    if let Some(mut rect) = parse_xywh(xywh) {
                        let scale = prop_f32(child, "prop:scale", 1.0).clamp(0.1, 10.0);
                        let mut rotate_deg = prop_f32(child, "prop:rotate", 0.0);
                        if let Some(ov) = live_overrides.get(&child.id) {
                            rect = ov.rect;
                            if let Some(r) = ov.rotate_deg {
                                rotate_deg = r;
                            }
                        }
                        let has_max_width = prop_bool(child, "prop:hasMaxWidth", false);
                        let min_unscaled_w = (rect.w / scale).max(60.0);
                        let cache_width = if has_max_width {
                            min_unscaled_w
                        } else {
                            // Encode min_unscaled_w negatively to distinguish auto-width cache keys.
                            -min_unscaled_w
                        };
                        let is_rtl = input.direction.is_rtl();
                        let key = (
                            input.doc_rev,
                            cache_width.to_bits(),
                            scale.to_bits(),
                            input.theme,
                            input.env_rev,
                            input.preview_rev,
                            input.preedit_nonce,
                            is_rtl,
                            input.form_factor,
                            input.utc_offset_minutes,
                        );
                        let layout = match state.text_flows.get_mut(&child.id) {
                            Some(cached) if cached.key == key => cached.layout.clone(),
                            _ => {
                                let make_flow_input =
                                    |width: f32, direction: ui::Direction| FlowInput {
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
                                        form_factor: input.form_factor,
                                        default_code_line_numbers: input.default_code_line_numbers,
                                        utc_offset_minutes: input.utc_offset_minutes,
                                        utc_offset_at: input.utc_offset_at,
                                    };
                                let entry =
                                    state.text_flows.entry(child.id.clone()).or_insert_with(|| {
                                        CachedNoteFlow::empty(
                                            min_unscaled_w,
                                            input.theme,
                                            is_rtl,
                                            input.form_factor,
                                            input.direction,
                                        )
                                    });
                                apply_edgeless_text_style(&mut entry.flow, child, input.theme);
                                let final_width = if has_max_width {
                                    min_unscaled_w
                                } else {
                                    let measure_in = make_flow_input(10_000.0, ui::Direction::Ltr);
                                    let natural_w =
                                        measure_edgeless_text_width(child, &measure_in, window);
                                    (natural_w + 16.0).max(min_unscaled_w)
                                };
                                // Pass 2: lay out at the resolved container width so textAlign
                                // (left/center/right) and RTL align cleanly inside natural width.
                                let final_in = make_flow_input(final_width, input.direction);
                                let laid_out =
                                    entry.flow.layout_nodes(&child.children, &final_in, window);
                                state.last_frame_relayouts += laid_out.stats.laid_out as u64;
                                let rc = Rc::new(laid_out);
                                entry.key = key;
                                entry.layout = rc.clone();
                                rc
                            }
                        };
                        if !has_max_width {
                            rect.w = rect.w.max((layout.width * scale).max(60.0));
                        }
                        rect.h = rect.h.max((layout.height * scale).max(26.0));
                        active_texts.push(child.id.clone());
                        let index = child
                            .props
                            .get("prop:index")
                            .and_then(|v| v.as_str())
                            .unwrap_or("a0")
                            .to_string();
                        let idx = texts.len();
                        texts.push(PaintEdgelessText {
                            world_aabb: rotated_bounds(rect, rotate_deg),
                            id: child.id.clone(),
                            index,
                            rect,
                            scale,
                            rotate_deg,
                            layout,
                        });
                        spatial_order.push((child.id.clone(), PaintItem::Text(idx)));
                    }
                }
                _ if is_spatial_surface_block(child) => {
                    let ov = live_overrides
                        .get(&child.id)
                        .map(|o| (o.rect, o.rotate_deg));
                    if let Some(sb) = prepare_surface_block(state, child, input, ov, window) {
                        surface_block_flags.push((
                            child.id.as_str(),
                            prop_bool(child, "prop:lockedBySelf", false),
                            matches!(child.content, BlockContent::Image { .. }),
                        ));
                        let idx = surface_blocks.len();
                        surface_blocks.push(sb);
                        spatial_order.push((child.id.clone(), PaintItem::SurfaceBlock(idx)));
                    }
                }
                _ => {}
            }
        }

        if state.note_flows.len() > active_notes.len() {
            state.note_flows.retain(|id, _| active_notes.contains(id));
        }
        if state.text_flows.len() > active_texts.len() {
            state.text_flows.retain(|id, _| active_texts.contains(id));
        }
        if state.surface_block_flows.len() > surface_block_flags.len() {
            state.surface_block_flows.retain(|id, _| {
                surface_block_flags
                    .iter()
                    .any(|(active, _, _)| *active == id)
            });
        }
        super::scene_headers::apply_nested_frame_title_offsets(&mut frames, state.camera.zoom);
    }

    let key = (input.doc_rev, input.theme, input.env_rev);
    let has_live_overrides = !live_overrides.is_empty();
    let external_geometry = || {
        frames
            .iter()
            .map(|f| (f.id.as_str(), world_bounds(f.rect, 0.)))
            .chain(
                notes
                    .iter()
                    .map(|n| (n.id.as_str(), world_bounds(n.rect, 0.))),
            )
            .chain(
                texts
                    .iter()
                    .map(|t| (t.id.as_str(), world_bounds(t.rect, t.rotate_deg))),
            )
            .chain(
                surface_blocks
                    .iter()
                    .map(|b| (b.id.as_str(), world_bounds(b.rect, b.rotate_deg))),
            )
    };
    let (surfaces, order, painted_items) = match &state.surfaces {
        Some(cached)
            if cached.key == key
                && !has_live_overrides
                && cached.doc_id == input.snapshot.doc_id
                && cached.external.len() == spatial_order.len()
                && external_geometry()
                    .all(|(id, bounds)| cached.external.get(id) == Some(&bounds)) =>
        {
            (
                Rc::clone(&cached.layouts),
                Rc::clone(&cached.order),
                Rc::clone(&cached.painted_items),
            )
        }
        _ => {
            let external = external_geometry()
                .map(|(id, bounds)| (id.to_owned(), bounds))
                .collect();
            let previous = state
                .surfaces
                .as_ref()
                .filter(|cached| (cached.key.1, cached.key.2) == (key.1, key.2))
                .map_or(&[][..], |cached| cached.layouts.as_ref());
            let surface_input = SurfaceSceneInput {
                doc_id: &input.snapshot.doc_id,
                root: input.snapshot.root.as_ref(),
                external: &external,
                overrides: &live_overrides,
                theme: input.theme,
                window,
            };
            let surface_nodes = input
                .snapshot
                .root
                .iter()
                .flat_map(|root| &root.children)
                .filter_map(|node| match &node.content {
                    BlockContent::Surface { elements, .. } => {
                        Some((node.id.as_str(), elements.as_slice()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let layouts: Rc<[SurfaceLayout]> = surface_nodes
                .iter()
                .map(|(id, elements)| surface_input.layout(id, elements, previous))
                .collect();
            let order: Rc<[PaintItem]> = input
                .snapshot
                .root
                .as_ref()
                .map(|root| {
                    let items = spatial_order
                        .iter()
                        .map(|(id, item)| (id.as_str(), *item))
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

            // Build painted_items in exact paint order once per doc/theme/env revision (or during live drag).
            state.authoring.image_ids.clear();
            state.authoring.mindmap_branches.clear();
            let mut built_items = Vec::with_capacity(order.len());
            let surface_elements = surface_nodes
                .iter()
                .map(|(_, elements)| {
                    elements
                        .iter()
                        .map(|e| (e.id.as_str(), e))
                        .collect::<HashMap<_, _>>()
                })
                .collect::<Vec<_>>();
            let mut direct_parent_group: HashMap<String, String> = HashMap::new();
            let mut mindmap_of_node: HashMap<&str, (&str, bool)> = HashMap::new();
            let mut locked_group_ids: HashSet<String> = HashSet::new();
            for (_, elements) in &surface_nodes {
                for el in *elements {
                    match &el.kind {
                        SurfaceElementKind::Group { children, .. } => {
                            if el.locked_by_self {
                                locked_group_ids.insert(el.id.clone());
                            }
                            for cid in children {
                                direct_parent_group.insert(cid.clone(), el.id.clone());
                            }
                        }
                        SurfaceElementKind::Mindmap(mm) => {
                            state.authoring.record_mindmap_branches(mm);
                            for nid in mm.nodes.keys() {
                                mindmap_of_node
                                    .insert(nid.as_str(), (el.id.as_str(), el.locked_by_self));
                            }
                        }
                        _ => {}
                    }
                }
            }
            let has_locked_ancestor_group = |id: &str| -> bool {
                let mut cur = direct_parent_group.get(id).map(String::as_str);
                let mut depth = 0;
                while let Some(gid) = cur {
                    if locked_group_ids.contains(gid) {
                        return true;
                    }
                    if depth >= 16 {
                        break;
                    }
                    cur = direct_parent_group
                        .get(gid)
                        .map(String::as_str)
                        .filter(|next| *next != gid);
                    depth += 1;
                }
                false
            };
            let resolve_outermost_group = |id: &str| -> Option<String> {
                let mut cur = direct_parent_group.get(id)?.as_str();
                let mut depth = 0;
                while let Some(next) = direct_parent_group.get(cur) {
                    if next == cur || depth >= 16 {
                        break;
                    }
                    cur = next.as_str();
                    depth += 1;
                }
                Some(cur.to_string())
            };
            let live_ids: HashSet<&str> = if frames.is_empty() {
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
                        let f = &frames[i];
                        built_items.push(SpatialItemInfo {
                            id: f.id.clone(),
                            kind: SpatialItemKind::Frame,
                            shape_type: None,
                            surface_id: None,
                            rect: f.rect,
                            rotate_deg: 0.0,
                            index: f.index.clone(),
                            scale: 1.0,
                            stroke_width: 1.0,
                            polyline: Vec::new(),
                            frame_children: f
                                .frame_children
                                .iter()
                                .filter(|cid| *cid != &f.id && live_ids.contains(cid.as_str()))
                                .cloned()
                                .collect(),
                            group_children: Vec::new(),
                            parent_group_id: resolve_outermost_group(&f.id),
                            title_pill_rect: (!f.title_hidden).then_some(f.title_pill_rect),
                            locked: f.locked || has_locked_ancestor_group(&f.id),
                            in_mindmap: false,
                        });
                    }
                    PaintItem::Note(i) => {
                        let n = &notes[i];
                        built_items.push(SpatialItemInfo {
                            id: n.id.clone(),
                            kind: SpatialItemKind::Note,
                            shape_type: None,
                            surface_id: None,
                            rect: n.rect,
                            rotate_deg: 0.0,
                            index: n.index.clone(),
                            scale: n.scale,
                            stroke_width: 1.0,
                            polyline: Vec::new(),
                            frame_children: Vec::new(),
                            group_children: Vec::new(),
                            parent_group_id: resolve_outermost_group(&n.id),
                            title_pill_rect: None,
                            locked: n.locked || has_locked_ancestor_group(&n.id),
                            in_mindmap: false,
                        });
                    }
                    PaintItem::Text(i) => {
                        let t = &texts[i];
                        built_items.push(SpatialItemInfo {
                            id: t.id.clone(),
                            kind: SpatialItemKind::EdgelessText,
                            shape_type: None,
                            surface_id: None,
                            rect: t.rect,
                            rotate_deg: t.rotate_deg,
                            index: t.index.clone(),
                            scale: t.scale,
                            stroke_width: 1.0,
                            polyline: Vec::new(),
                            frame_children: Vec::new(),
                            group_children: Vec::new(),
                            parent_group_id: resolve_outermost_group(&t.id),
                            title_pill_rect: None,
                            locked: input
                                .snapshot
                                .block(&t.id)
                                .is_some_and(|n| prop_bool(n, "prop:lockedBySelf", false))
                                || has_locked_ancestor_group(&t.id),
                            in_mindmap: false,
                        });
                    }
                    PaintItem::SurfaceBlock(i) => {
                        let b = &surface_blocks[i];
                        let (_, locked, is_image) = surface_block_flags[i];
                        if is_image {
                            state.authoring.image_ids.insert(b.id.clone());
                        }
                        built_items.push(SpatialItemInfo {
                            id: b.id.clone(),
                            kind: SpatialItemKind::SurfaceBlock,
                            shape_type: None,
                            surface_id: None,
                            rect: b.rect,
                            rotate_deg: b.rotate_deg,
                            index: b.index.clone(),
                            scale: b.scale,
                            stroke_width: 1.0,
                            polyline: Vec::new(),
                            frame_children: Vec::new(),
                            group_children: Vec::new(),
                            parent_group_id: resolve_outermost_group(&b.id),
                            title_pill_rect: None,
                            locked: locked || has_locked_ancestor_group(&b.id),
                            in_mindmap: false,
                        });
                    }
                    PaintItem::Surface(l, i) => {
                        let id = layouts[l].item_id(i);
                        let (surface_id, _) = surface_nodes[l];
                        let Some(el) = surface_elements[l].get(id) else {
                            continue;
                        };
                        let bounds_rect = world_rect(layouts[l].item_bounds(i));
                        let [lx, ly, lw, lh] = layouts[l].item_local_xywh(i);
                        let local_rect = WorldRect::new(lx as f32, ly as f32, lw as f32, lh as f32);
                        let (kind, rect) = match &el.kind {
                            SurfaceElementKind::Shape(_) => (SpatialItemKind::Shape, local_rect),
                            SurfaceElementKind::Connector(_) => {
                                (SpatialItemKind::Connector, bounds_rect)
                            }
                            SurfaceElementKind::Brush(_) => (SpatialItemKind::Brush, local_rect),
                            SurfaceElementKind::Highlighter(_) => {
                                (SpatialItemKind::Highlighter, local_rect)
                            }
                            SurfaceElementKind::Text(_) => {
                                (SpatialItemKind::SurfaceText, local_rect)
                            }
                            SurfaceElementKind::Group { .. } | SurfaceElementKind::Mindmap(_) => {
                                (SpatialItemKind::Group, bounds_rect)
                            }
                            SurfaceElementKind::Unknown { .. } => {
                                continue;
                            }
                        };
                        let stroke_width = layouts[l].item_stroke_width(i);
                        let polyline = layouts[l].item_polyline(i).to_vec();
                        let final_rect = live_overrides.get(id).map_or(rect, |o| o.rect);
                        let final_rot = live_overrides
                            .get(id)
                            .and_then(|o| o.rotate_deg)
                            .unwrap_or(el.rotate as f32);
                        let group_children = match &el.kind {
                            SurfaceElementKind::Group { children, .. } => children.clone(),
                            _ => Vec::new(),
                        };
                        let parent_group_id = resolve_outermost_group(&el.id);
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
                            stroke_width,
                            polyline,
                            frame_children: Vec::new(),
                            group_children,
                            parent_group_id,
                            title_pill_rect: layouts[l].group_pill(i).map(world_rect),
                            locked: el.locked_by_self
                                || has_locked_ancestor_group(&el.id)
                                || mindmap_of_node.get(el.id.as_str()).is_some_and(
                                    |&(mm_id, mm_locked)| {
                                        mm_locked || has_locked_ancestor_group(mm_id)
                                    },
                                ),
                            in_mindmap: mindmap_of_node.contains_key(el.id.as_str()),
                        });
                    }
                }
            }
            let painted_items: Rc<[SpatialItemInfo]> = built_items.into();
            if !has_live_overrides {
                state.surfaces = Some(CachedSurfaces {
                    key,
                    doc_id: input.snapshot.doc_id.clone(),
                    external,
                    layouts: Rc::clone(&layouts),
                    order: Rc::clone(&order),
                    painted_items: Rc::clone(&painted_items),
                });
            }
            (layouts, order, painted_items)
        }
    };

    let painted_items = if !frames.is_empty()
        && painted_items.iter().any(|item| {
            item.kind == SpatialItemKind::Frame
                && frames.iter().find(|f| f.id == item.id).is_some_and(|f| {
                    item.title_pill_rect != (!f.title_hidden).then_some(f.title_pill_rect)
                })
        }) {
        let updated: Vec<SpatialItemInfo> = painted_items
            .iter()
            .cloned()
            .map(|mut item| {
                if item.kind == SpatialItemKind::Frame
                    && let Some(f) = frames.iter().find(|f| f.id == item.id)
                {
                    item.title_pill_rect = (!f.title_hidden).then_some(f.title_pill_rect);
                }
                item
            })
            .collect();
        Rc::from(updated)
    } else {
        painted_items
    };
    state.authoring.painted_items = painted_items;
    let authoring = &state.authoring;
    let has_groups = authoring
        .painted_items
        .iter()
        .any(|i| i.kind == SpatialItemKind::Group);
    let order = if has_groups {
        let hovered = authoring.hovered_group();
        order
            .iter()
            .copied()
            .filter(|entry| match *entry {
                PaintItem::Surface(l, i) => surfaces[l]
                    .group_id(i)
                    .is_none_or(|id| hovered == Some(id) || authoring.selection.contains(id)),
                _ => true,
            })
            .collect()
    } else {
        order
    };

    PreparedEdgelessScene {
        frames,
        notes,
        texts,
        surface_blocks,
        surfaces,
        order,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FormFactor;
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType, SurfaceElementSpec},
        session::PageDocSession,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, IntoElement, div};
    use y_octo::{Any, SessionValue};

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
                    doc_directory: None,
                    viewport_width: 800.0,
                    viewport_height: 600.0,
                    direction: ui::Direction::Ltr,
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
                        doc_directory: None,
                        viewport_width: 800.0,
                        viewport_height: 600.0,
                        direction: ui::Direction::Ltr,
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
}
