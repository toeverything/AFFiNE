//! Single-pass Edgeless scene preparation with two-layer caching and zoom fast path.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode};
use ui::Window;

use crate::{block_flow::FlowInput, surface::SurfaceLayout};

use super::defaults::{apply_edgeless_text_style, measure_edgeless_text_width};
pub(super) use super::scene_headers::frame_child_id_keys;
use super::scene_headers::{
    CachedSpatialSceneKey, SharedSlice, apply_nested_frame_title_offsets, build_scene_key,
    for_each_spatial_frame, hash_id_set, prepare_cached_note_order_badge, prepare_paint_frame,
};
use super::scene_surfaces::{
    SpatialSceneSlices, empty_painted_items, resolve_group_order, resolve_surfaces_and_items,
    surfaces_key_matches, update_cached_frame_pills_for_zoom,
};
use super::{
    CachedNoteFlow, EdgelessCanvasState, EdgelessRenderInput, LiveGeomOverride, NOTE_CARD_PADDING,
    PaintEdgelessText, PaintFrame, PaintItem, PaintNote, PaintSurfaceBlock, SpatialItemInfo,
    WorldRect, is_spatial_surface_block, note_border_radius, note_border_style, note_collapse,
    note_scale, note_shadow_type, parse_xywh, prepare_surface_block, prop_bool, prop_f32,
    resolve_edgeless_color, rotated_bounds, spatial_blocks,
};

thread_local! {
    static LIVE_OVERRIDES_SCRATCH: RefCell<BTreeMap<String, LiveGeomOverride>> =
        const { RefCell::new(BTreeMap::new()) };
}

struct LiveOverridesScratchGuard(BTreeMap<String, LiveGeomOverride>);

impl Drop for LiveOverridesScratchGuard {
    fn drop(&mut self) {
        let map = std::mem::take(&mut self.0);
        let _ = LIVE_OVERRIDES_SCRATCH.try_with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = map;
            }
        });
    }
}

pub(super) struct CachedSpatialScene {
    key: CachedSpatialSceneKey,
    frames: SharedSlice<PaintFrame>,
    notes: SharedSlice<PaintNote>,
    texts: SharedSlice<PaintEdgelessText>,
    surface_blocks: SharedSlice<PaintSurfaceBlock>,
    surfaces: Rc<[SurfaceLayout]>,
    base_order: Rc<[PaintItem]>,
    painted_items: Rc<[SpatialItemInfo]>,
    painted_index_by_id: Rc<HashMap<String, usize>>,
    has_groups: bool,
}

pub struct PreparedEdgelessScene {
    pub(super) frames: SharedSlice<PaintFrame>,
    pub(super) notes: SharedSlice<PaintNote>,
    pub(super) texts: SharedSlice<PaintEdgelessText>,
    pub(super) surface_blocks: SharedSlice<PaintSurfaceBlock>,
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
        form_factor: input.form_factor,
        default_code_line_numbers: input.default_code_line_numbers,
        utc_offset_minutes: input.utc_offset_minutes,
        utc_offset_at: input.utc_offset_at,
    }
}

fn finish_cached_scene(
    state: &mut EdgelessCanvasState,
    cached: &CachedSpatialScene,
    selection_sig: u64,
) -> PreparedEdgelessScene {
    let frames = cached.frames.clone();
    let notes = cached.notes.clone();
    let texts = cached.texts.clone();
    let surface_blocks = cached.surface_blocks.clone();
    let surfaces = Rc::clone(&cached.surfaces);
    let base_order = Rc::clone(&cached.base_order);
    let has_groups = cached.has_groups;
    state.authoring.set_painted_items(
        Rc::clone(&cached.painted_items),
        Rc::clone(&cached.painted_index_by_id),
    );
    let order = resolve_group_order(state, &surfaces, &base_order, has_groups, selection_sig);
    PreparedEdgelessScene {
        frames,
        notes,
        texts,
        surface_blocks,
        surfaces,
        order,
    }
}

fn try_cached_scene(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    zoom: f32,
    key: CachedSpatialSceneKey,
    selection_sig: u64,
) -> Option<PreparedEdgelessScene> {
    let same_base = state
        .prepared_scene
        .as_ref()
        .is_some_and(|c| c.key.same_except_zoom(&key));
    if !same_base {
        return None;
    }
    let mut cached = state.prepared_scene.take()?;
    if cached.key.zoom_bits == key.zoom_bits || cached.frames.is_empty() {
        cached.key.zoom_bits = key.zoom_bits;
        let scene = finish_cached_scene(state, &cached, selection_sig);
        state.prepared_scene = Some(cached);
        return Some(scene);
    }
    // Zoom fast path: rebuild only Frame headers and update Frame title pills in O(F).
    cached.painted_items = empty_painted_items();
    let mut new_frames = Vec::with_capacity(cached.frames.len());
    if let Some(root) = &input.snapshot.root {
        for_each_spatial_frame(root, |child, title, rect| {
            new_frames.push(prepare_paint_frame(
                &mut state.frame_headers,
                child,
                title,
                rect,
                zoom,
                input,
                window,
            ));
        });
        apply_nested_frame_title_offsets(&mut new_frames, zoom);
    }
    let (painted_items, painted_index_by_id) =
        update_cached_frame_pills_for_zoom(state, &new_frames)?;
    cached.key.zoom_bits = key.zoom_bits;
    cached.frames = SharedSlice::from(new_frames);
    cached.painted_items = painted_items;
    cached.painted_index_by_id = painted_index_by_id;
    let scene = finish_cached_scene(state, &cached, selection_sig);
    state.prepared_scene = Some(cached);
    Some(scene)
}

pub fn prepare_edgeless_scene(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
) -> PreparedEdgelessScene {
    state.last_frame_relayouts = 0;
    let mut live_overrides_guard = LiveOverridesScratchGuard(
        LIVE_OVERRIDES_SCRATCH.with(|cell| std::mem::take(&mut *cell.borrow_mut())),
    );
    state
        .authoring
        .fill_live_overrides(&mut live_overrides_guard.0);
    let live_overrides = &live_overrides_guard.0;
    let has_live_overrides = !live_overrides.is_empty();
    let bypass_layer1 =
        has_live_overrides || state.caption_draft.is_some() || state.image_resize_preview.is_some();
    let zoom = state.camera.zoom.max(0.1);
    let selection_sig = hash_id_set(&state.authoring.selection);
    let scene_key =
        (!bypass_layer1).then(|| build_scene_key(state, input, window, zoom, selection_sig));

    if let Some(key) = scene_key
        && let Some(scene) = try_cached_scene(state, input, window, zoom, key, selection_sig)
    {
        return scene;
    }

    state.prepared_scene = None;

    let mut frames = Vec::new();
    let mut notes = Vec::new();
    let mut texts = Vec::new();
    let mut surface_blocks = Vec::new();
    let mut surface_block_flags = Vec::new();
    let mut spatial_order: Option<Vec<PaintItem>> =
        (!surfaces_key_matches(state, input, has_live_overrides)).then(Vec::new);

    if let Some(root) = &input.snapshot.root {
        let mut next_page_order = 1usize;
        let page_note = EdgelessCanvasState::page_note(root).map(|note| note.id.as_str());
        let is_rtl = input.direction.is_rtl();

        for child in spatial_blocks(root) {
            match &child.content {
                BlockContent::Frame { title, xywh } => {
                    if let Some(mut rect) = parse_xywh(xywh) {
                        if let Some(ov) = live_overrides.get(&child.id) {
                            rect = ov.rect;
                        }
                        let idx = frames.len();
                        frames.push(prepare_paint_frame(
                            &mut state.frame_headers,
                            child,
                            title.plain.as_str(),
                            rect,
                            zoom,
                            input,
                            window,
                        ));
                        if let Some(order) = &mut spatial_order {
                            order.push(PaintItem::Frame(idx));
                        }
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
                    let inner_width = (rect.w / scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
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
                            let flow_input = flow_input_for(input, inner_width, input.direction);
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
                    let index = child
                        .props
                        .get("prop:index")
                        .and_then(|v| v.as_str())
                        .unwrap_or("a0")
                        .to_string();
                    let selected = state.authoring.selection.contains(&child.id);
                    let page_order_badge = if *display_mode != NoteDisplayMode::EdgelessOnly {
                        let order_num = next_page_order;
                        next_page_order += 1;
                        selected.then(|| {
                            prepare_cached_note_order_badge(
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
                        border: note_border_style(child),
                        border_color: input.palette.border,
                        border_radius: note_border_radius(child),
                        shadows: input.theme.shadows(note_shadow_type(child)),
                        fill,
                        layout,
                        locked: prop_bool(child, "prop:lockedBySelf", false),
                        page_order_badge,
                    });
                    if let Some(order) = &mut spatial_order {
                        order.push(PaintItem::Note(idx));
                    }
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
                            -min_unscaled_w
                        };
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
                                    let measure_in =
                                        flow_input_for(input, 10_000.0, ui::Direction::Ltr);
                                    let natural_w =
                                        measure_edgeless_text_width(child, &measure_in, window);
                                    (natural_w + 16.0).max(min_unscaled_w)
                                };
                                let final_in = flow_input_for(input, final_width, input.direction);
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
                        if let Some(order) = &mut spatial_order {
                            order.push(PaintItem::Text(idx));
                        }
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
                        if let Some(order) = &mut spatial_order {
                            order.push(PaintItem::SurfaceBlock(idx));
                        }
                    }
                }
                _ => {}
            }
        }

        if state.frame_headers.len() > frames.len() {
            let active: HashSet<&str> = frames.iter().map(|f| f.id.as_str()).collect();
            state
                .frame_headers
                .retain(|id, _| active.contains(id.as_str()));
        }
        if state.note_flows.len() > notes.len() {
            let active: HashSet<&str> = notes.iter().map(|n| n.id.as_str()).collect();
            state
                .note_flows
                .retain(|id, _| active.contains(id.as_str()));
        }
        if state.text_flows.len() > texts.len() {
            let active: HashSet<&str> = texts.iter().map(|t| t.id.as_str()).collect();
            state
                .text_flows
                .retain(|id, _| active.contains(id.as_str()));
        }
        if state.surface_block_flows.len() > surface_blocks.len() {
            let active: HashSet<&str> = surface_blocks.iter().map(|b| b.id.as_str()).collect();
            state
                .surface_block_flows
                .retain(|id, _| active.contains(id.as_str()));
        }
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
    let resolved = resolve_surfaces_and_items(state, input, window, live_overrides, &slices);
    let frames = SharedSlice::from(frames);
    let notes = SharedSlice::from(notes);
    let texts = SharedSlice::from(texts);
    let surface_blocks = SharedSlice::from(surface_blocks);

    if let Some(key) = scene_key {
        state.prepared_scene = Some(CachedSpatialScene {
            key,
            frames: frames.clone(),
            notes: notes.clone(),
            texts: texts.clone(),
            surface_blocks: surface_blocks.clone(),
            surfaces: Rc::clone(&resolved.layouts),
            base_order: Rc::clone(&resolved.base_order),
            painted_items: Rc::clone(&resolved.painted_items),
            painted_index_by_id: Rc::clone(&resolved.painted_index_by_id),
            has_groups: resolved.has_groups,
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
                    doc_directory: None,
                    viewport_width: 1280.0,
                    viewport_height: 800.0,
                    direction: ui::Direction::Ltr,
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

                cx.new(|_| EmptyView)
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
                            doc_directory: None,
                            viewport_width: 1280.0,
                            viewport_height: 800.0,
                            direction: ui::Direction::Ltr,
                            form_factor: FormFactor::Desktop,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                            editing_selection: None,
                            local_collapsed: None,
                            default_code_line_numbers: None,
                        };
                        prepare_edgeless_scene(state, &input, window)
                    };

                // 1. Selection toggle on a Page Note updates page_order_badge and releases on deselect.
                let s0 = run_scene(&mut state, &snap_a);
                assert!(s0.notes[0].page_order_badge.is_none());
                state.authoring.selection.insert("note-00".into());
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

                // 2. Group hover enter and leave updates scene.order without sticking.
                let group_visible = |scene: &PreparedEdgelessScene, gid: &str| {
                    scene.order.iter().any(|entry| match *entry {
                        PaintItem::Surface(l, i) => scene.surfaces[l].group_id(i) == Some(gid),
                        _ => false,
                    })
                };
                assert!(!group_visible(&s_desel, "grp-00"));
                state.authoring.hovered_item = Some("sh-000".into());
                let s_hover_in = run_scene(&mut state, &snap_a);
                assert!(group_visible(&s_hover_in, "grp-00"));
                state.authoring.hovered_item = Some("sh-050".into());
                let s_hover_out = run_scene(&mut state, &snap_a);
                assert!(!group_visible(&s_hover_out, "grp-00"));
                state.authoring.hovered_item = None;
                drop((s0, s_desel, s_hover_in, s_hover_out));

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
                        points: None,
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

                cx.new(|_| EmptyView)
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
                    doc_directory: None,
                    viewport_width: 1280.0,
                    viewport_height: 800.0,
                    direction: ui::Direction::Ltr,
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
                        points: None,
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
}
