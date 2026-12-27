//! Snapshot marker and overlay preparation helpers for the Edgeless spatial canvas.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use ui::{AnyElement, Window, div, point, prelude::*, px};

use crate::block_flow::FlowRect;
use crate::surface::SurfaceLayout;
use crate::theme::{Palette, PlaygroundTheme};

use super::{
    EDGELESS_VIEWPORT_ID, ERASE_TARGET_OPACITY, EdgelessCamera, EdgelessCanvasState,
    EdgelessGesture, EdgelessInlineEdit, EdgelessRenderInput, GroupTitleMeta, MindmapDragPaint,
    PaintEdgelessText, PaintFrame, PaintItem, PaintNote, PaintSurfaceBlock, WorldRect,
    build_edgeless_authoring_overlay, build_remote_presence_overlay_with_lookup,
    hovered_frame_for_drag,
    spatial_items::{self, PreparedGroupTitle},
    world_rect,
};

pub(super) struct EditingOverlay {
    pub(super) id: String,
    pub(super) is_note: bool,
    pub(super) sel_rects: Vec<FlowRect>,
    pub(super) caret: Option<FlowRect>,
    pub(super) text_selections: HashMap<String, Range<u64>>,
}

pub(super) struct CanvasOverlays {
    pub(super) hovered_frame_id: Option<String>,
    pub(super) remote_presence_overlays: Vec<AnyElement>,
    pub(super) authoring_overlays: Vec<AnyElement>,
    pub(super) editing_overlay: Option<EditingOverlay>,
    pub(super) active_note_hover: Option<(String, String, Option<(String, String)>, Range<u64>)>,
    pub(super) active_note_id: Option<String>,
    pub(super) editing_label_id: Option<String>,
    pub(super) connector_label_shift: Option<(String, (f32, f32))>,
    pub(super) mindmap_branch: Option<MindmapDragPaint>,
    pub(super) faded_items: HashSet<String>,
    pub(super) faded_opacity: f32,
    pub(super) prepared_group_titles: Vec<PreparedGroupTitle>,
}

pub(super) fn build_snapshot_markers(
    capturing: bool,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    frames: &[PaintFrame],
    surfaces: &[SurfaceLayout],
    notes: &[PaintNote],
    texts: &[PaintEdgelessText],
    surface_blocks: &[PaintSurfaceBlock],
) -> Vec<AnyElement> {
    if capturing {
        return Vec::new();
    }
    ui::harness::snapshot_children(|markers| {
        let vp_origin = point(px(0.0), px(0.0));
        let push_marker = |markers: &mut Vec<AnyElement>,
                           id: ui::SnapshotId,
                           rect: WorldRect,
                           text: Option<&str>| {
            let tl = camera.world_to_screen(point(px(rect.x), px(rect.y)), vp_origin);
            let br = camera.world_to_screen(point(px(rect.right()), px(rect.bottom())), vp_origin);
            let x = f32::from(tl.x);
            let y = f32::from(tl.y);
            let w = f32::from(br.x) - x;
            let h = f32::from(br.y) - y;
            if x >= 0.0
                && y >= 0.0
                && x + w <= viewport_width
                && y + h <= viewport_height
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
        for frame in frames {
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
        for note in notes {
            push_marker(
                markers,
                ui::snap_id!("edgeless.note.{}", note.id),
                note.rect,
                None,
            );
        }
        for et in texts {
            push_marker(
                markers,
                ui::snap_id!("edgeless.text.{}", et.id),
                et.world_aabb,
                None,
            );
        }
        for sb in surface_blocks {
            push_marker(
                markers,
                ui::snap_id!("edgeless.block.{}", sb.id),
                sb.world_aabb,
                None,
            );
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_canvas_overlays(
    state: &EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    camera: EdgelessCamera,
    palette: &Palette,
    theme: PlaygroundTheme,
    surfaces: &[SurfaceLayout],
    group_titles: &[GroupTitleMeta],
    order: &[PaintItem],
    editing_page_note_id: Option<&str>,
    capturing: bool,
    window: &Window,
) -> CanvasOverlays {
    if capturing {
        return CanvasOverlays {
            hovered_frame_id: None,
            remote_presence_overlays: Vec::new(),
            authoring_overlays: Vec::new(),
            editing_overlay: None,
            active_note_hover: None,
            active_note_id: None,
            editing_label_id: None,
            connector_label_shift: None,
            mindmap_branch: None,
            faded_items: HashSet::new(),
            faded_opacity: ERASE_TARGET_OPACITY,
            prepared_group_titles: Vec::new(),
        };
    }

    let hovered_frame_id = hovered_frame_for_drag(
        &state.authoring.painted_items,
        state.authoring.gesture.as_ref(),
    );
    let authoring = &state.authoring;
    let remote_presence_overlays = build_remote_presence_overlay_with_lookup(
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
    let authoring_overlays = build_edgeless_authoring_overlay(
        authoring,
        camera,
        input.viewport_width,
        input.viewport_height,
        palette,
        theme,
        input.locale,
        window,
        editing_page_note_id.is_some(),
    );
    let editing_overlay =
        input
            .editing_selection
            .as_ref()
            .and_then(|(editing_id, is_note, sel, focus)| {
                let layout = state.cached_block_layout(editing_id, *is_note)?;
                let sel_rects = crate::overlays::text_selection_rects(
                    sel,
                    &layout,
                    crate::overlays::TextSelectionStyle::EDGELESS,
                );
                let mut text_selections = HashMap::new();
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
                Some(EditingOverlay {
                    id: editing_id.clone(),
                    is_note: *is_note,
                    sel_rects,
                    caret,
                    text_selections,
                })
            });
    let active_note_hover = state.authoring.active_note_hover.clone();
    let active_note_id = active_note_hover.as_ref().and_then(|_| {
        state
            .authoring
            .editing_spatial_block()
            .filter(|(_, is_note)| *is_note)
            .map(|(id, _)| id.to_owned())
    });
    let editing_label_id = match &state.authoring.inline_edit {
        Some(EdgelessInlineEdit::Label(ed)) => Some(ed.target.item_id().to_string()),
        _ => None,
    };
    let connector_label_shift = match &state.authoring.gesture {
        Some(EdgelessGesture::DragConnectorLabel(drag)) => drag.preview.map(|preview| {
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
    let mindmap_branch = match &state.authoring.gesture {
        Some(EdgelessGesture::DragMindmapBranch(drag)) => drag.paint_state(),
        _ => None,
    };
    let (faded_items, faded_opacity) = match (&state.authoring.gesture, &mindmap_branch) {
        (_, Some(drag)) => (drag.moving.iter().cloned().collect(), 0.3),
        (Some(EdgelessGesture::Erase { targets, .. }), _) => {
            (targets.iter().cloned().collect(), ERASE_TARGET_OPACITY)
        }
        _ => (HashSet::new(), 1.0),
    };
    let prepared_group_titles = spatial_items::prepare_group_titles(
        state,
        surfaces,
        group_titles,
        order,
        editing_label_id.as_deref(),
        camera.zoom,
        theme,
        window,
    );
    CanvasOverlays {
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
        prepared_group_titles,
    }
}
