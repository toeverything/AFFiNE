//! GPU painting and screen-space snapshot markers for the Edgeless spatial canvas.

mod spatial_items;

use ui::{
    AnyElement, Background, BorderStyle, Bounds, ContentMask, Corners, Edges, Hsla, ScaledPixels,
    TransformationMatrix, Window, canvas, div, point, prelude::*, px, size,
};

use crate::block_flow::{BlockPaint, FlowRect};

use super::{
    EDGELESS_VIEWPORT_ID, EMBED_SYNCED_HEADER_HEIGHT, EdgelessCanvasState, EdgelessInlineEdit,
    EdgelessRenderInput, EdgelessTool, FRAME_RADIUS, LabelTarget, MindmapDragPaint,
    NOTE_CARD_PADDING, PaintItem, PaintSurfaceBlock, PreparedEdgelessScene, WorldRect, bg_grid_gap,
    build_edgeless_authoring_overlay,
    canvas::{PaintNote, SyncedDocCard},
    canvas_caption_shift, prepare_edgeless_scene,
    remote_presence::build_remote_presence_overlay_with_lookup,
    world_rect,
};

/// Resolve the default canvas hover cursor for active authoring creation tools.
///
/// Returns `Some(CursorStyle::Crosshair)` for creation tools (`Note`, `Shape`, `Connector`,
/// `Brush`, `Highlighter`, `Text`, `Frame`) when authoring is interactive and no override cursor
/// (`hover_cursor`, `space_pan`, inline editing, or active gesture) applies.
pub fn canvas_tool_cursor(
    tool: EdgelessTool,
    space_pan: bool,
    readonly: bool,
    inline_editing: bool,
    has_gesture: bool,
    hover_cursor: Option<ui::CursorStyle>,
) -> Option<ui::CursorStyle> {
    if readonly || space_pan || inline_editing || has_gesture || hover_cursor.is_some() {
        return None;
    }
    match tool {
        EdgelessTool::Note
        | EdgelessTool::Shape(_)
        | EdgelessTool::Connector
        | EdgelessTool::Brush
        | EdgelessTool::Highlighter
        | EdgelessTool::Eraser
        | EdgelessTool::Text
        | EdgelessTool::Frame
        | EdgelessTool::Mindmap(_) => Some(ui::CursorStyle::Crosshair),
        EdgelessTool::Select | EdgelessTool::Hand | EdgelessTool::Link | EdgelessTool::Present => {
            None
        }
    }
}

/// Prepare cached Note & EdgelessText layouts (zero relayout when camera moves), fit camera
/// on first render, and return the spatial canvas element plus screen-space snapshot markers.
pub fn build_edgeless_layer(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    zoom_controls: AnyElement,
    toolbar: Option<AnyElement>,
) -> AnyElement {
    let prepared = prepare_edgeless_scene(state, input, window);
    build_edgeless_layer_prepared(
        state,
        prepared,
        input,
        window,
        Vec::new(),
        toolbar.is_none(),
        toolbar.into_iter().chain([zoom_controls]),
    )
}

/// Build the Edgeless spatial canvas layer from a `PreparedEdgelessScene` already prepared for
/// this frame so callers can refresh `painted_items` before laying out floating selection Chrome.
pub fn build_edgeless_layer_prepared(
    state: &mut EdgelessCanvasState,
    prepared: PreparedEdgelessScene,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    mut note_headers: Vec<(String, AnyElement)>,
    toolbar_hidden: bool,
    controls: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let audio_paints = input.audio_paints.cloned();
    let PreparedEdgelessScene {
        frames,
        notes,
        texts,
        surface_blocks,
        surfaces,
        order,
    } = prepared;
    if let Some(EdgelessInlineEdit::Label(editor)) = &mut state.authoring.inline_edit
        && let LabelTarget::FrameTitle { id } = &editor.target
        && let Some(frame) = frames.iter().find(|frame| frame.id == *id)
    {
        editor.world_rect = frame.title_pill_rect;
        editor.frame_title_colors = Some((frame.title_pill_bg, frame.title_color));
    }
    if !state.camera_initialized && input.viewport_width > 0.0 && input.viewport_height > 0.0 {
        let bounds = state.scene_world_bounds(input.snapshot);
        state.camera.fit_to_bounds(
            bounds,
            size(px(input.viewport_width), px(input.viewport_height)),
            48.0,
        );
        state.camera_initialized = true;
    }

    let camera = state.camera;
    let palette = *input.palette;
    let theme = input.theme;
    let capture_keep_ids = state.capture_keep_ids.clone();
    let capturing = capture_keep_ids.is_some();
    if let Some(keep) = &capture_keep_ids {
        note_headers.retain(|(id, _)| keep.contains(id));
    }
    let visible_world =
        camera.visible_world_bounds(size(px(input.viewport_width), px(input.viewport_height)));

    let snapshot_markers = if capturing {
        Vec::new()
    } else {
        ui::harness::snapshot_children(|markers| {
            let vp_origin = point(px(0.0), px(0.0));
            let push_marker = |markers: &mut Vec<AnyElement>,
                               id: ui::SnapshotId,
                               rect: WorldRect,
                               text: Option<&str>| {
                let tl = camera.world_to_screen(point(px(rect.x), px(rect.y)), vp_origin);
                let br =
                    camera.world_to_screen(point(px(rect.right()), px(rect.bottom())), vp_origin);
                let x = f32::from(tl.x);
                let y = f32::from(tl.y);
                let w = f32::from(br.x) - x;
                let h = f32::from(br.y) - y;
                if x >= 0.0
                    && y >= 0.0
                    && x + w <= input.viewport_width
                    && y + h <= input.viewport_height
                    && w >= 1.0
                    && h >= 1.0
                {
                    let mut el = div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h))
                        .snapshot(id, Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")));
                    if let Some(t) = text {
                        el = el.snapshot_text(t);
                    }
                    markers.push(el.into_any_element());
                }
            };
            for frame in &frames {
                push_marker(
                    markers,
                    ui::snap_id!("edgeless.frame.{}", frame.id),
                    frame.rect,
                    Some(frame.title.as_str()),
                );
            }
            for layout in surfaces.iter() {
                for (id, bounds) in layout.bounds() {
                    push_marker(
                        markers,
                        ui::snap_id!("edgeless.surface.{id}"),
                        world_rect(bounds),
                        None,
                    );
                }
            }
            for note in &notes {
                push_marker(
                    markers,
                    ui::snap_id!("edgeless.note.{}", note.id),
                    note.rect,
                    None,
                );
            }
            for et in &texts {
                push_marker(
                    markers,
                    ui::snap_id!("edgeless.text.{}", et.id),
                    et.world_aabb,
                    None,
                );
            }
            for sb in &surface_blocks {
                push_marker(
                    markers,
                    ui::snap_id!("edgeless.block.{}", sb.id),
                    sb.world_aabb,
                    None,
                );
            }
        })
    };

    let frame_border = theme
        .css_var("--affine-v2-edgeless-frame-border-default")
        .unwrap_or(palette.border);
    let frame_border_active = theme
        .css_var("--affine-v2-edgeless-frame-border-active")
        .unwrap_or(palette.brand);
    let editing_page_note_id = state
        .authoring
        .editing_spatial_block()
        .filter(|(_, is_note)| *is_note && !capturing)
        .and_then(|(id, _)| {
            input
                .snapshot
                .root
                .as_ref()
                .and_then(EdgelessCanvasState::page_note)
                .filter(|note| note.id == id)
                .map(|note| note.id.clone())
        });
    let (
        hovered_frame_id,
        remote_presence_overlays,
        authoring_overlays,
        editing_overlay,
        active_note_hover,
        active_note_id,
        editing_label_id,
        connector_label_shift,
        mindmap_branch,
        faded_items,
        faded_opacity,
    ) = if capturing {
        (
            None,
            Vec::new(),
            Vec::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            std::collections::HashSet::new(),
            super::eraser::ERASE_TARGET_OPACITY,
        )
    } else {
        let hovered = super::hovered_frame_for_drag(
            &state.authoring.painted_items,
            state.authoring.gesture.as_ref(),
        );
        let authoring = &state.authoring;
        let remote = build_remote_presence_overlay_with_lookup(
            &state.remote_peers,
            |id| {
                // The index stores the last item for each ID. Remote selections use the first.
                if authoring.painted_index_by_id.len() == authoring.painted_items.len() {
                    authoring.painted_item(id)
                } else {
                    authoring.painted_items.iter().find(|item| item.id == id)
                }
            },
            camera,
            input.viewport_width,
            input.viewport_height,
            input.locale,
        );
        let authoring = build_edgeless_authoring_overlay(
            authoring,
            camera,
            input.viewport_width,
            input.viewport_height,
            &palette,
            theme,
            input.locale,
            window,
            editing_page_note_id.is_some(),
        );
        let editing: Option<(
            String,
            bool,
            Vec<FlowRect>,
            Option<FlowRect>,
            std::collections::HashMap<String, std::ops::Range<u64>>,
        )> = input
            .editing_selection
            .as_ref()
            .and_then(|(editing_id, is_note, sel, focus)| {
                let layout = state.cached_block_layout(editing_id, *is_note)?;
                let sel_rects = crate::overlays::text_selection_rects(
                    sel,
                    &layout,
                    crate::overlays::TextSelectionStyle::EDGELESS,
                );
                let mut text_selections = std::collections::HashMap::new();
                if *is_note
                    && !sel.empty()
                    && let Some((start, end, start_idx, end_idx, _)) = sel.ordered(&layout)
                {
                    if start_idx == end_idx {
                        if start.offset() < end.offset() {
                            text_selections
                                .insert(start.block_id.clone(), start.offset()..end.offset());
                        }
                    } else {
                        text_selections.insert(start.block_id.clone(), start.offset()..u64::MAX);
                        for block in &layout.blocks[start_idx + 1..end_idx] {
                            text_selections.insert(block.block_id.clone(), 0..u64::MAX);
                        }
                        if end.offset() > 0 {
                            text_selections.insert(end.block_id.clone(), 0..end.offset());
                        }
                    }
                }
                let caret = sel
                    .empty()
                    .then(|| {
                        layout
                            .block(&focus.block_id)
                            .and_then(|b| b.caret_rect(focus.caret))
                    })
                    .flatten();
                Some((
                    editing_id.clone(),
                    *is_note,
                    sel_rects,
                    caret,
                    text_selections,
                ))
            });
        let active_note_hover = state.authoring.active_note_hover.clone();
        let active_note_id = active_note_hover.as_ref().and_then(|_| {
            state
                .authoring
                .editing_spatial_block()
                .filter(|(_, is_note)| *is_note)
                .map(|(id, _)| id.to_owned())
        });
        let label_id = match &state.authoring.inline_edit {
            Some(EdgelessInlineEdit::Label(ed)) => Some(ed.target.item_id().to_string()),
            _ => None,
        };
        let label_shift = match &state.authoring.gesture {
            Some(super::EdgelessGesture::DragConnectorLabel(drag)) => drag.preview.map(|preview| {
                (
                    drag.id.clone(),
                    (
                        (preview.xywh[0] - drag.rect[0]) as f32,
                        (preview.xywh[1] - drag.rect[1]) as f32,
                    ),
                )
            }),
            _ => None,
        };
        let branch = match &state.authoring.gesture {
            Some(super::EdgelessGesture::DragMindmapBranch(drag)) => drag.paint_state(),
            _ => None,
        };
        let (faded_items, faded_opacity) = match (&state.authoring.gesture, &branch) {
            (_, Some(drag)) => (drag.moving.iter().cloned().collect(), 0.3),
            (Some(super::EdgelessGesture::Erase { targets, .. }), _) => (
                targets.iter().cloned().collect(),
                super::eraser::ERASE_TARGET_OPACITY,
            ),
            _ => (std::collections::HashSet::new(), 1.0),
        };
        (
            hovered,
            remote,
            authoring,
            editing,
            active_note_hover,
            active_note_id,
            label_id,
            label_shift,
            branch,
            faded_items,
            faded_opacity,
        )
    };

    let paint_canvas = canvas(
        move |bounds, window, cx| {
            for (_, header) in &mut note_headers {
                header.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            }
            note_headers.into_iter().peekable()
        },
        move |bounds, mut headers, window, cx| {
            // 1. Solid canvas fill during offscreen image capture; procedural dot-grid otherwise.
            if capturing {
                window.paint_quad(ui::fill(bounds, palette.background));
            } else {
                let gap = bg_grid_gap(camera.zoom);
                let (phase_x, phase_y) = camera.dot_grid_phase(gap);
                window.paint_quad(ui::fill(
                    bounds,
                    Background::dot_grid(
                        palette.background,
                        palette.edgeless_grid,
                        gap,
                        1.0,
                        phase_x,
                        phase_y,
                    ),
                ));
            }

            let cam_matrix = camera.to_transformation_matrix(bounds.origin);
            let screen_matrix = cam_matrix.inverse();
            let cull_world = visible_world.dilate(120.0);

            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.with_paint_transformation(cam_matrix, |window| {
                    let viewport_world = Bounds::new(
                        point(px(visible_world.x), px(visible_world.y)),
                        size(px(visible_world.w), px(visible_world.h)),
                    );
                    for item in order.iter() {
                        let id = match *item {
                            PaintItem::Frame(i) => frames[i].id.as_str(),
                            PaintItem::Surface(l, i) => surfaces[l].item_id(i),
                            PaintItem::Note(i) => notes[i].id.as_str(),
                            PaintItem::Text(i) => texts[i].id.as_str(),
                            PaintItem::SurfaceBlock(i) => surface_blocks[i].id.as_str(),
                        };
                        if capture_keep_ids
                            .as_ref()
                            .is_some_and(|keep| !keep.contains(id))
                        {
                            continue;
                        }
                        let paint = |window: &mut Window| match *item {
                            PaintItem::Frame(i) => {
                                let frame = &frames[i];
                                if !frame.rect.intersects(cull_world) {
                                    return;
                                }
                                let is_drop_target =
                                    hovered_frame_id.as_deref() == Some(frame.id.as_str());
                                let inv_zoom = 1.0 / camera.zoom.max(0.1);
                                let border_w = if is_drop_target { 2.0 } else { 1.0 } * inv_zoom;
                                let border_color = if is_drop_target {
                                    frame_border_active
                                } else {
                                    frame_border
                                };
                                let fb = Bounds::new(
                                    point(px(frame.rect.x), px(frame.rect.y)),
                                    size(px(frame.rect.w), px(frame.rect.h)),
                                );
                                window.paint_quad(ui::quad(
                                    fb,
                                    Corners::all(px(FRAME_RADIUS)),
                                    frame.fill.unwrap_or_else(Hsla::transparent_black),
                                    Edges::all(px(border_w)),
                                    border_color,
                                    BorderStyle::Solid,
                                ));

                                // Screen-constant Frame title pill (follows frame fill, hides when empty).
                                // The inline title editor replaces the pill while it is open.
                                if !frame.title_hidden
                                    && editing_label_id.as_deref() != Some(frame.id.as_str())
                                {
                                    let pill = frame.title_pill_rect;
                                    let (sw, sh) = frame.title_pill_screen_size;
                                    let pill_xform = TransformationMatrix::unit()
                                        .translate(point(
                                            ScaledPixels(pill.x),
                                            ScaledPixels(pill.y),
                                        ))
                                        .scale(size(inv_zoom, inv_zoom))
                                        .translate(point(
                                            ScaledPixels(-pill.x),
                                            ScaledPixels(-pill.y),
                                        ));
                                    window.with_paint_transformation(pill_xform, |window| {
                                        window.paint_quad(ui::quad(
                                            Bounds::new(
                                                point(px(pill.x), px(pill.y)),
                                                size(px(sw), px(sh)),
                                            ),
                                            Corners::all(px(4.0)),
                                            frame.title_pill_bg,
                                            Edges::all(px(1.0)),
                                            border_color,
                                            BorderStyle::Solid,
                                        ));
                                        frame.title_inline.paint(
                                            point(px(pill.x + 4.0), px(pill.y)),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            }

                            PaintItem::Surface(l, i) => surfaces[l].paint_item(
                                i,
                                viewport_world,
                                editing_label_id.as_deref(),
                                connector_label_shift
                                    .as_ref()
                                    .map(|(id, shift)| (id.as_str(), *shift)),
                                mindmap_branch.as_ref(),
                                window,
                                cx,
                            ),
                            PaintItem::Note(i) => {
                                let note = &notes[i];
                                let card = note.card_rect(
                                    editing_page_note_id.as_deref() == Some(note.id.as_str()),
                                );
                                if !card.intersects(cull_world) {
                                    return;
                                }
                                note.paint_card(card, window);
                                // Compact Page reading-order badge, rendered ONLY when this Page Note is selected.
                                if !capturing && let Some(ref badge_inline) = note.page_order_badge
                                {
                                    let inv_zoom = 1.0 / camera.zoom.max(0.1);
                                    let badge_box = super::canvas::NOTE_ORDER_BADGE_SIZE;
                                    let header_y = card.y
                                        - (badge_box + super::canvas::NOTE_ORDER_BADGE_GAP)
                                            * inv_zoom;
                                    let hdr_xform = TransformationMatrix::unit()
                                        .translate(point(
                                            ScaledPixels(card.x),
                                            ScaledPixels(header_y),
                                        ))
                                        .scale(size(inv_zoom, inv_zoom))
                                        .translate(point(
                                            ScaledPixels(-card.x),
                                            ScaledPixels(-header_y),
                                        ));
                                    window.with_paint_transformation(hdr_xform, |window| {
                                        window.paint_quad(ui::quad(
                                            Bounds::new(
                                                point(px(card.x), px(header_y)),
                                                size(px(badge_box), px(badge_box)),
                                            ),
                                            Corners::all(px(6.0)),
                                            palette.panel,
                                            Edges::all(px(1.0)),
                                            palette.border,
                                            BorderStyle::Solid,
                                        ));
                                        window.paint_quad(
                                            ui::fill(
                                                Bounds::new(
                                                    point(px(card.x + 3.0), px(header_y + 3.0)),
                                                    size(px(18.0), px(18.0)),
                                                ),
                                                palette.brand.opacity(0.16),
                                            )
                                            .corner_radii(px(4.0)),
                                        );
                                        badge_inline.paint(
                                            point(px(card.x + 3.0), px(header_y + 3.0)),
                                            window,
                                            cx,
                                        );
                                    });
                                }

                                let scale_transform = TransformationMatrix::unit()
                                    .translate(point(
                                        ScaledPixels(note.rect.x),
                                        ScaledPixels(note.rect.y),
                                    ))
                                    .scale(size(note.scale, note.scale))
                                    .translate(point(
                                        ScaledPixels(-note.rect.x),
                                        ScaledPixels(-note.rect.y),
                                    ));
                                let inner_bounds = Bounds::new(
                                    point(
                                        px(note.rect.x + NOTE_CARD_PADDING),
                                        px(note.rect.y + NOTE_CARD_PADDING),
                                    ),
                                    size(
                                        px((note.rect.w / note.scale - 2.0 * NOTE_CARD_PADDING)
                                            .max(0.0)),
                                        px((note.rect.h / note.scale - 2.0 * NOTE_CARD_PADDING)
                                            .max(0.0)),
                                    ),
                                );
                                window.with_paint_transformation(scale_transform, |window| {
                                    window.with_local_paint_mask(
                                        ContentMask {
                                            bounds: inner_bounds,
                                        },
                                        |window| {
                                            let active_sel = match editing_overlay {
                                                Some((ref eid, true, _, _, ref sels))
                                                    if eid == &note.id =>
                                                {
                                                    Some(sels)
                                                }
                                                _ => None,
                                            };
                                            let note_hover = active_note_id
                                                .as_deref()
                                                .filter(|id| *id == note.id)
                                                .and(active_note_hover.as_ref())
                                                .filter(|(h_note, _, _, _)| h_note == &note.id);
                                            for block in &note.layout.blocks {
                                                let origin = point(
                                                    px(note.rect.x + NOTE_CARD_PADDING + block.x),
                                                    px(note.rect.y + NOTE_CARD_PADDING + block.y),
                                                );
                                                let mut bp = BlockPaint::default();
                                                bp.audio = audio_paints
                                                    .as_ref()
                                                    .and_then(|m| m.get(&block.block_id))
                                                    .cloned();
                                                if let Some(sels) = active_sel {
                                                    bp.text_selection =
                                                        sels.get(&block.block_id).cloned();
                                                }
                                                if let Some((_, h_block, h_cell, h_range)) =
                                                    note_hover
                                                    && h_block == &block.block_id
                                                {
                                                    if let Some((row_id, col_id)) = h_cell {
                                                        bp.hovered_table_cell = Some((
                                                            row_id.clone(),
                                                            col_id.clone(),
                                                            h_range.clone(),
                                                        ));
                                                    } else {
                                                        bp.hovered_link = Some(h_range.clone());
                                                    }
                                                }
                                                block.body.paint(origin, &bp, window, cx);
                                            }
                                            if let Some((ref eid, true, ref sel_rects, caret, _)) =
                                                editing_overlay
                                                && eid == &note.id
                                            {
                                                for sr in sel_rects {
                                                    let sb = Bounds::new(
                                                        point(
                                                            px(note.rect.x
                                                                + NOTE_CARD_PADDING
                                                                + sr.x),
                                                            px(note.rect.y
                                                                + NOTE_CARD_PADDING
                                                                + sr.y),
                                                        ),
                                                        size(px(sr.w), px(sr.h)),
                                                    );
                                                    window.paint_quad(ui::fill(
                                                        sb,
                                                        palette.brand.opacity(0.22),
                                                    ));
                                                }
                                                if let Some(caret) = caret {
                                                    let cb = Bounds::new(
                                                        point(
                                                            px(note.rect.x
                                                                + NOTE_CARD_PADDING
                                                                + caret.x),
                                                            px(note.rect.y
                                                                + NOTE_CARD_PADDING
                                                                + caret.y),
                                                        ),
                                                        size(
                                                            px(caret.w.max(2.0)),
                                                            px(caret.h.max(16.0)),
                                                        ),
                                                    );
                                                    window.paint_quad(ui::fill(cb, palette.brand));
                                                }
                                            }
                                        },
                                    );
                                });
                            }

                            PaintItem::Text(i) => {
                                let et = &texts[i];
                                if !et.world_aabb.intersects(cull_world) {
                                    return;
                                }
                                let local_transform = super::EdgelessTextGeometry::transform(
                                    et.rect,
                                    et.scale,
                                    et.rotate_deg,
                                );
                                window.with_paint_transformation(local_transform, |window| {
                                    super::paint_edgeless_text_blocks(
                                        et.rect, &et.layout, window, cx,
                                    );
                                    if let Some((ref eid, false, ref sel_rects, caret, _)) =
                                        editing_overlay
                                        && eid == &et.id
                                    {
                                        for sr in sel_rects {
                                            let sb = Bounds::new(
                                                point(px(et.rect.x + sr.x), px(et.rect.y + sr.y)),
                                                size(px(sr.w), px(sr.h)),
                                            );
                                            window.paint_quad(ui::fill(
                                                sb,
                                                palette.brand.opacity(0.22),
                                            ));
                                        }
                                        if let Some(caret) = caret {
                                            let cb = Bounds::new(
                                                point(
                                                    px(et.rect.x + caret.x),
                                                    px(et.rect.y + caret.y),
                                                ),
                                                size(px(caret.w.max(2.0)), px(caret.h.max(16.0))),
                                            );
                                            window.paint_quad(ui::fill(cb, palette.brand));
                                        }
                                    }
                                });
                            }

                            PaintItem::SurfaceBlock(i) => {
                                let block = &surface_blocks[i];
                                if block.world_aabb.intersects(cull_world) {
                                    block.paint(audio_paints.as_ref(), window, cx);
                                }
                            }
                        };
                        let opacity = (!faded_items.is_empty() && faded_items.contains(id))
                            .then_some(faded_opacity);
                        window.with_element_opacity(opacity, paint);
                        // The scene and the headers share paint order. Only the headers use screen coordinates.
                        if matches!(item, PaintItem::Note(_) | PaintItem::SurfaceBlock(_))
                            && let Some(screen_matrix) = screen_matrix
                            && let Some((_, mut header)) = headers.next_if(|(owner, _)| owner == id)
                        {
                            window.with_paint_transformation(screen_matrix, |window| {
                                header.paint(window, cx);
                            });
                        }
                    }
                    if let Some(drag) = &mindmap_branch {
                        spatial_items::paint_dragged_mindmap_node(
                            &surfaces,
                            &order,
                            drag,
                            viewport_world,
                            window,
                            cx,
                        );
                    }
                });
            });
        },
    )
    .size_full();
    let canvas_cursor = canvas_tool_cursor(
        state.authoring.tool,
        state.authoring.space_pan,
        toolbar_hidden,
        state.authoring.inline_edit.is_some(),
        state.authoring.gesture.is_some(),
        state.authoring.hover_cursor,
    );
    let paint_canvas = div()
        .size_full()
        .when_some(canvas_cursor, |el, c| el.cursor(c))
        .child(paint_canvas);

    div()
        .relative()
        .flex_1()
        .w_full()
        .min_h_0()
        .overflow_hidden()
        .snapshot(
            ui::snap_id!("{EDGELESS_VIEWPORT_ID}"),
            Some(ui::snap_id!("root.canvas")),
        )
        .child(paint_canvas)
        .children(snapshot_markers)
        .children(remote_presence_overlays)
        .children(authoring_overlays)
        .children(controls)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashMap},
        rc::Rc,
    };

    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText, SurfaceElement,
    };
    use image::RgbaImage;
    use serde_json::{Value, json};
    use ui::{Application, HeadlessPlatform};

    use super::super::{
        DragItemInitial, EdgelessCamera, EdgelessGesture, EdgelessRemotePeer, ShapePreset,
    };
    use super::*;
    use crate::PlaygroundTheme;

    #[test]
    fn creation_tools_use_crosshair_cursor_when_canvas_interactive() {
        for tool in [
            EdgelessTool::Note,
            EdgelessTool::Shape(ShapePreset::Rect),
            EdgelessTool::Connector,
            EdgelessTool::Brush,
            EdgelessTool::Highlighter,
            EdgelessTool::Text,
            EdgelessTool::Frame,
        ] {
            assert_eq!(
                canvas_tool_cursor(tool, false, false, false, false, None),
                Some(ui::CursorStyle::Crosshair),
                "expected Crosshair for {tool:?}"
            );
            assert_eq!(
                canvas_tool_cursor(tool, true, false, false, false, None),
                None
            );
            assert_eq!(
                canvas_tool_cursor(tool, false, true, false, false, None),
                None
            );
            assert_eq!(
                canvas_tool_cursor(tool, false, false, true, false, None),
                None
            );
            assert_eq!(
                canvas_tool_cursor(tool, false, false, false, true, None),
                None
            );
            assert_eq!(
                canvas_tool_cursor(
                    tool,
                    false,
                    false,
                    false,
                    false,
                    Some(ui::CursorStyle::Arrow)
                ),
                None
            );
        }
        assert_eq!(
            canvas_tool_cursor(EdgelessTool::Select, false, false, false, false, None),
            None
        );
        assert_eq!(
            canvas_tool_cursor(EdgelessTool::Hand, false, false, false, false, None),
            None
        );
    }

    const THUMB_W: u32 = 200;
    const THUMB_H: u32 = 120;

    const ERASER_SIZE: u32 = 200;

    struct EraserPreview {
        snapshot: PageSnapshot,
        target: Option<&'static str>,
        zoom: f32,
    }

    impl ui::Render for EraserPreview {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let theme = PlaygroundTheme::Light;
            let mut palette = theme.palette();
            palette.background = ui::rgb(0xffffff).into();
            palette.edgeless_grid = palette.background;
            let mut state = EdgelessCanvasState::new();
            state.camera = super::super::EdgelessCamera::new(0.0, 0.0, self.zoom);
            state.camera_initialized = true;
            state.authoring.gesture = self.target.map(|id| super::super::EdgelessGesture::Erase {
                trail_world: Vec::new(),
                targets: vec![id.into()],
            });
            let input = EdgelessRenderInput {
                snapshot: &self.snapshot,
                doc_rev: 1,
                env_rev: 1,
                preview_rev: 0,
                preedit_nonce: 0,
                theme,
                palette: &palette,
                page_titles: &BTreeMap::new(),
                images: &HashMap::new(),
                pdf_previews: None,
                doc_directory: None,
                viewport_width: ERASER_SIZE as f32,
                viewport_height: ERASER_SIZE as f32,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: crate::FormFactor::Desktop,
                utc_offset_minutes: 0,
                utc_offset_at: None,
                editing_selection: None,
                local_collapsed: None,
                default_code_line_numbers: None,
                audio_paints: None,
            };
            build_edgeless_layer(&mut state, &input, window, div().into_any_element(), None)
        }
    }

    fn render_eraser_preview(
        snapshot: PageSnapshot,
        target: &'static str,
        zoom: f32,
    ) -> [(RgbaImage, usize); 2] {
        let platform = HeadlessPlatform::new(ERASER_SIZE, ERASER_SIZE, 1.);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(ERASER_SIZE as f32), px(ERASER_SIZE as f32)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| EraserPreview {
                            snapshot,
                            target: None,
                            zoom,
                        })
                    },
                )
            })
            .unwrap();
        [None, Some(target)].map(|target| {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.target = target;
                    cx.notify();
                })
            })
            .unwrap();
            platform.windows()[0].request_frame();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let image = window.render_to_image().unwrap();
                    (image, window.rendered_scene().paths.len())
                })
            })
            .unwrap()
        })
    }

    fn surface_with_shapes(elements: Vec<SurfaceElement>, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: "surface".into(),
            flavour: "affine:surface".into(),
            version: None,
            props: BTreeMap::new(),
            content: BlockContent::Surface {
                element_count: elements.len(),
                elements,
            },
            children,
        }
    }

    fn surface_shape(id: &str, properties: Value) -> SurfaceElement {
        SurfaceElement::from_properties(id.into(), properties, RichText::default())
    }

    #[derive(Clone, Copy)]
    enum PresenceItems {
        Scene,
        Duplicate,
        Replaced,
    }

    struct PresenceView {
        state: EdgelessCanvasState,
        snapshot: PageSnapshot,
        items: PresenceItems,
        painted_headers: Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl ui::Render for PresenceView {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let theme = PlaygroundTheme::Light;
            let input = EdgelessRenderInput {
                snapshot: &self.snapshot,
                doc_rev: 1,
                env_rev: 1,
                preview_rev: 0,
                preedit_nonce: 0,
                theme,
                palette: &theme.palette(),
                page_titles: &BTreeMap::new(),
                images: &HashMap::new(),
                pdf_previews: None,
                doc_directory: None,
                viewport_width: 200.0,
                viewport_height: 200.0,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: crate::FormFactor::Desktop,
                utc_offset_minutes: 0,
                utc_offset_at: None,
                editing_selection: None,
                local_collapsed: None,
                default_code_line_numbers: None,
                audio_paints: None,
            };
            let scene = prepare_edgeless_scene(&mut self.state, &input, window);
            let authoring = &mut self.state.authoring;
            match self.items {
                PresenceItems::Scene => {}
                PresenceItems::Duplicate => {
                    let first = authoring.painted_item("first").unwrap().clone();
                    let mut last = authoring.painted_item("second").unwrap().clone();
                    last.id.clone_from(&first.id);
                    authoring.set_painted_items(
                        vec![first, last].into(),
                        Rc::new(HashMap::from([("first".into(), 1)])),
                    );
                }
                PresenceItems::Replaced => {
                    let mut first = authoring.painted_item("first").unwrap().clone();
                    let second = authoring.painted_item("second").unwrap().clone();
                    first.rect.x = 50.0;
                    authoring.painted_items = vec![second, first].into();
                }
            }
            let headers = scene
                .notes
                .iter()
                .map(|note| {
                    let painted = Rc::clone(&self.painted_headers);
                    let id = note.id.clone();
                    let header = canvas(
                        |_, _, _| (),
                        move |_, (), _, _| painted.borrow_mut().push(id),
                    )
                    .size_full();
                    (note.id.clone(), header.into_any_element())
                })
                .collect();
            build_edgeless_layer_prepared(&mut self.state, scene, &input, window, headers, true, [])
        }
    }

    #[test]
    fn note_header_capture_skips_the_first_note_and_paints_the_next_header() {
        let first = white_note(&[]);
        let mut second = white_note(&[]);
        second.id = "second".into();
        let platform = HeadlessPlatform::new(200, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let painted = Rc::new(std::cell::RefCell::new(Vec::new()));
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    let mut state = EdgelessCanvasState::new();
                    state.camera_initialized = true;
                    state.capture_keep_ids = Some(["second".to_string()].into());
                    cx.new(|_| PresenceView {
                        state,
                        snapshot: page_with_children(vec![first, second]),
                        items: PresenceItems::Scene,
                        painted_headers: Rc::clone(&painted),
                    })
                })
            })
            .unwrap();
        painted.borrow_mut().clear();
        app.update(|cx| win.update(cx, |_, _, cx| cx.notify()))
            .unwrap();
        platform.windows()[0].request_frame();
        assert_eq!(painted.borrow().as_slice(), ["second"]);
    }

    #[test]
    fn remote_presence_preserves_selection_order_geometry_and_clipping() {
        let snapshot = page_with_children(vec![surface_with_shapes(
            vec![
                surface_shape(
                    "first",
                    json!({"type":"shape","shapeType":"rect","index":"a0","xywh":[30,40,40,20],"rotate":90}),
                ),
                surface_shape(
                    "second",
                    json!({"type":"shape","shapeType":"ellipse","index":"a1","xywh":[100,80,20,40],"rotate":90}),
                ),
            ],
            vec![],
        )]);
        let color = ui::rgb(0x28787a).into();
        let platform = HeadlessPlatform::new(200, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(200.0), px(200.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        let mut state = EdgelessCanvasState::new();
                        state.camera_initialized = true;
                        cx.new(|_| PresenceView {
                            state,
                            snapshot,
                            items: PresenceItems::Scene,
                            painted_headers: Default::default(),
                        })
                    },
                )
            })
            .unwrap();
        let cases = [
            (
                PresenceItems::Scene,
                &["missing"][..],
                0.0,
                false,
                false,
                None,
            ),
            (
                PresenceItems::Scene,
                &["missing", "first"],
                0.0,
                false,
                false,
                Some(("first", [30., 40., 40., 20.], true)),
            ),
            (
                PresenceItems::Scene,
                &["missing", "second", "first"],
                0.0,
                false,
                false,
                Some(("second", [40., 30., 90., 80.], false)),
            ),
            (
                PresenceItems::Scene,
                &["first", "first"],
                0.0,
                false,
                false,
                Some(("first", [40., 30., 20., 40.], false)),
            ),
            (
                PresenceItems::Duplicate,
                &["first"],
                0.0,
                false,
                false,
                Some(("first", [30., 40., 40., 20.], true)),
            ),
            (
                PresenceItems::Replaced,
                &["first"],
                0.0,
                false,
                false,
                Some(("first", [50., 40., 40., 20.], true)),
            ),
            (
                PresenceItems::Scene,
                &["first"],
                0.0,
                true,
                false,
                Some(("first", [80., 110., 80., 40.], true)),
            ),
            (PresenceItems::Scene, &["first"], 55.0, false, false, None),
            (PresenceItems::Scene, &["first"], 0.0, false, true, None),
        ];
        for (items, ids, pan, drag, capture, marker) in cases {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    view.items = items;
                    view.state.camera = EdgelessCamera::new(pan, 0.0, if drag { 2.0 } else { 1.0 });
                    view.state.capture_keep_ids = capture.then(Default::default);
                    view.state.remote_peers = vec![EdgelessRemotePeer {
                        client_id: 7,
                        name: String::new(),
                        color,
                        cursor_world: Some((135.0, 40.0)),
                        selected_ids: ids.iter().map(|id| (*id).into()).collect(),
                    }];
                    view.state.authoring.gesture = drag.then(|| EdgelessGesture::DragSelection {
                        start_world: (30.0, 40.0),
                        current_world: (40.0, 55.0),
                        initial: vec![DragItemInitial {
                            id: "first".into(),
                            kind: super::super::SpatialItemKind::Shape,
                            surface_id: Some("surface".into()),
                            rect: WorldRect::new(30.0, 40.0, 40.0, 20.0),
                            rotate_deg: 90.0,
                            connector_source: None,
                            connector_target: None,
                            connector_label_xywh: None,
                        }],
                        shift: false,
                        alt_clone: false,
                        pending_dblclick: None,
                    });
                    cx.notify();
                })
            })
            .unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let selections: Vec<_> = elements
                        .iter()
                        .filter(|(id, _)| id.starts_with("edgeless.remote_selection."))
                        .collect();
                    let outline = window
                        .rendered_scene()
                        .quads
                        .iter()
                        .find(|quad| quad.border_color == color);
                    if let Some((id, [x, y, w, h], rotated)) = marker {
                        assert_eq!(selections.len(), 1);
                        let (key, snapshot) = selections[0];
                        assert_eq!(key, &format!("edgeless.remote_selection.7.{id}"));
                        assert_eq!(snapshot.bounds, ui::SnapshotRect::new(x, y, w, h));
                        assert_eq!(
                            outline.unwrap().transformation == TransformationMatrix::unit(),
                            !rotated,
                        );
                    } else {
                        assert!(selections.is_empty(), "{ids:?}");
                        assert_eq!(outline.is_some(), pan != 0.0);
                    }
                    if !capture && !drag {
                        let cursor = &elements["edgeless.remote_cursor.7"];
                        assert_eq!(
                            cursor.text.as_deref(),
                            Some(
                                crate::i18n::Key::EditorEdgelessRemoteCursorCollaborator
                                    .t(ui_i18n::Locale::En)
                            ),
                        );
                    } else {
                        assert!(!elements.contains_key("edgeless.remote_cursor.7"));
                    }
                    assert!(!elements.contains_key("edgeless.remote_cursor.7.label"));
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn eraser_fades_target_under_solid_and_hollow_rotated_shapes() {
        let gray = [178, 178, 178, 255];
        for filled in [true, false] {
            let shapes = vec![
                surface_shape(
                    "target",
                    json!({
                        "type": "shape", "shapeType": "rect", "index": "a0",
                        "xywh": [20, 20, 160, 80], "filled": true, "fillColor": "#000000",
                        "strokeStyle": "none",
                    }),
                ),
                surface_shape(
                    "above",
                    json!({
                        "type": "shape", "shapeType": "rect", "index": "a1",
                        "xywh": [75, 38, 50, 44], "rotate": 45,
                        "filled": filled, "fillColor": "#0078ff",
                        "strokeColor": "#e00000", "strokeWidth": 6, "strokeStyle": "solid",
                    }),
                ),
            ];
            let snapshot = page_with_children(vec![surface_with_shapes(shapes, vec![])]);
            let [(before, _), (after, _)] = render_eraser_preview(snapshot, "target", 1.0);
            let center = if filled { [0, 120, 255, 255] } else { gray };
            assert_eq!(before.get_pixel(34, 51).0, [0, 0, 0, 255]);
            for (x, y, expected) in [
                (34, 51, gray),
                (100, 60, center),
                (114, 46, [224, 0, 0, 255]),
            ] {
                let actual = after.get_pixel(x, y).0;
                assert!(
                    actual
                        .iter()
                        .zip(expected)
                        .all(|(&a, e)| a.abs_diff(e) <= 1),
                    "filled={filled}, ({x}, {y}): {actual:?}, expected {expected:?}"
                );
            }
            assert_eq!(before.get_pixel(114, 46), after.get_pixel(114, 46));
            if filled {
                assert_eq!(before.get_pixel(100, 60), after.get_pixel(100, 60));
            }
        }
    }

    #[test]
    fn eraser_adds_no_paths_to_frame_with_sixteen_ellipses() {
        let frame = BlockNode {
            id: "frame".into(),
            flavour: "affine:frame".into(),
            version: None,
            props: BTreeMap::new(),
            content: BlockContent::Frame {
                title: RichText::default(),
                xywh: "[0,0,2000,2000]".into(),
            },
            children: vec![],
        };
        let mut shapes = Vec::new();
        for row in 0..4 {
            for column in 0..4 {
                let x = 100 + column * 450;
                let y = 100 + row * 450;
                shapes.push(surface_shape(
                    &format!("ellipse-{row}-{column}"),
                    json!({
                        "type": "shape", "shapeType": "ellipse",
                        "index": format!("a{}", 1 + row * 4 + column),
                        "xywh": [x, y, 80, 80], "filled": true, "fillColor": "#0078ff",
                        "strokeStyle": "none",
                    }),
                ));
            }
        }
        let snapshot = page_with_children(vec![surface_with_shapes(shapes, vec![frame])]);
        let [(_, before), (_, after)] = render_eraser_preview(snapshot, "frame", 0.1);
        assert_eq!(before, 16);
        assert_eq!(after, before);
    }

    fn page_with_children(children: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "thumb".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "page".into(),
                flavour: "affine:page".into(),
                version: None,
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                props: BTreeMap::new(),
                children,
            }),
            detached: vec![],
            lookup: Default::default(),
        }
    }

    /// A white canvas note with the given `prop:edgeless.style.*` entries.
    fn white_note(style: &[(&str, serde_json::Value)]) -> BlockNode {
        let mut props = BTreeMap::from([("prop:index".into(), serde_json::json!("a0"))]);
        for (key, value) in style {
            props.insert(format!("prop:edgeless.style.{key}"), value.clone());
        }
        BlockNode {
            id: "note".into(),
            flavour: "affine:note".into(),
            version: None,
            content: BlockContent::Note {
                display_mode: NoteDisplayMode::EdgelessOnly,
                xywh: "[40,30,120,60]".into(),
                background: serde_json::json!("#ffffff"),
                hidden: false,
            },
            props,
            children: vec![],
        }
    }

    struct ThumbnailView {
        snapshot: PageSnapshot,
    }

    impl ui::Render for ThumbnailView {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let theme = PlaygroundTheme::Light;
            let palette = theme.palette();
            let scene = Rc::new(prepare_edgeless_scene(
                &mut EdgelessCanvasState::new(),
                &EdgelessRenderInput {
                    snapshot: &self.snapshot,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme,
                    palette: &palette,
                    page_titles: &BTreeMap::new(),
                    images: &HashMap::new(),
                    pdf_previews: None,
                    doc_directory: None,
                    viewport_width: THUMB_W as f32,
                    viewport_height: THUMB_H as f32,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: crate::FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                    audio_paints: None,
                },
                window,
            ));
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.paint_quad(ui::fill(bounds, ui::hsla(0.0, 0.0, 1.0, 1.0)));
                    scene.paint_frame_contents(bounds, window, cx);
                },
            )
            .size_full()
        }
    }

    fn render_thumbnail(snapshot: PageSnapshot) -> RgbaImage {
        let platform = HeadlessPlatform::new(THUMB_W, THUMB_H, 1.);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| ThumbnailView { snapshot })
                })
            })
            .unwrap();
        platform.windows()[0].request_frame();
        app.update(|cx| win.update(cx, |_, window, _| window.render_to_image().unwrap()))
            .unwrap()
    }

    #[test]
    fn frame_thumbnail_paints_white_note_shadow_and_border_on_white_background() {
        let empty = render_thumbnail(page_with_children(vec![]));
        assert!(empty.pixels().all(|p| p.0 == [255, 255, 255, 255]));
        let no_shadow = ("shadowType", serde_json::json!(""));
        let size = ("borderSize", serde_json::json!(8));
        // (note style, the x and y ranges that only the shadow or the border paints)
        for (style, edge) in [
            (vec![], (90..110, 91..94)),
            (
                vec![
                    no_shadow.clone(),
                    ("borderStyle", serde_json::json!("solid")),
                    size.clone(),
                ],
                (40..48, 30..90),
            ),
            (
                vec![no_shadow, ("borderStyle", serde_json::json!("dash")), size],
                (40..48, 30..90),
            ),
        ] {
            let with_note = render_thumbnail(page_with_children(vec![white_note(&style)]));
            let changed = empty
                .pixels()
                .zip(with_note.pixels())
                .filter(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > 2))
                .count();
            assert!(
                changed > 400,
                "{style:?}: only {changed} pixels show the note"
            );
            // The note body keeps its white fill.
            assert_eq!(
                with_note.get_pixel(100, 60).0,
                [255, 255, 255, 255],
                "{style:?}"
            );
            let (xs, ys) = edge;
            let painted = xs
                .flat_map(|x| ys.clone().map(move |y| (x, y)))
                .any(|(x, y)| with_note.get_pixel(x, y).0 != [255, 255, 255, 255]);
            assert!(painted, "{style:?}");
        }
    }
}
