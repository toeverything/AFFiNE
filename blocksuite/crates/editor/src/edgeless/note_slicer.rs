//! Edgeless `note-slicer`: horizontal scissor divider between child blocks of a selected Note.

use blocksuite_playground_doc::read::PageSnapshot;
use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, MouseButton, PathBuilder, canvas, div, point,
    prelude::*, px, size,
};

use crate::{
    block_flow::FlowLayout,
    i18n::{Key, Locale},
    theme::Palette,
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessCamera, EdgelessElementAction, EdgelessElementToolbarHost,
    NOTE_CARD_PADDING, SpatialItemInfo, SpatialItemKind,
};

/// A valid split boundary inside a selected Edgeless Note (`split_index` in `1..children.len()`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteSliceBoundary {
    pub split_index: usize,
    pub world_y: f32,
}

/// Compute the split boundary at `split_index` (`1..children.len()`) for a selected Note.
pub fn compute_note_slice_boundary(
    snapshot: &PageSnapshot,
    note_item: &SpatialItemInfo,
    layout: &FlowLayout,
    split_index: usize,
) -> Option<NoteSliceBoundary> {
    if note_item.kind != SpatialItemKind::Note || note_item.locked {
        return None;
    }
    let node = snapshot.block(&note_item.id)?;
    let child_count = node.children.len();
    if child_count < 2 || split_index == 0 || split_index >= child_count {
        return None;
    }
    let prev_child_id = &node.children[split_index - 1].id;
    let target_child_id = &node.children[split_index].id;
    let flow_y = match (layout.block(prev_child_id), layout.block(target_child_id)) {
        (Some(prev), Some(next)) => (prev.y + prev.body.height + next.y) * 0.5,
        (None, Some(next)) => next.y - 4.0,
        _ => layout.height * 0.5,
    };
    let world_y = note_item.rect.y + (NOTE_CARD_PADDING + flow_y) * note_item.scale;
    Some(NoteSliceBoundary {
        split_index,
        world_y,
    })
}

const SLICER_BTN_SIZE: f32 = 28.0;
const SLICER_BTN_GAP: f32 = 10.0;

fn slicer_button_screen_x(x0: f32, x1: f32, viewport_width: f32) -> f32 {
    let preferred_left = x0 - SLICER_BTN_SIZE - SLICER_BTN_GAP;
    if preferred_left >= 8.0 {
        preferred_left
    } else {
        (x1 + SLICER_BTN_GAP).min((viewport_width - SLICER_BTN_SIZE - 8.0).max(8.0))
    }
}

/// Hit-test inter-block vertical gaps (and the left-side scissors button zone) on a selected Note.
/// Returns the hovered `split_index` (`1..children.len()`) only when the pointer is over a valid gap.
pub fn hit_test_note_slice_gap(
    snapshot: &PageSnapshot,
    note_item: &SpatialItemInfo,
    layout: &FlowLayout,
    screen_pt: ui::Point<ui::Pixels>,
    vp_origin: ui::Point<ui::Pixels>,
    camera: EdgelessCamera,
    viewport_width: f32,
) -> Option<usize> {
    if note_item.kind != SpatialItemKind::Note || note_item.locked {
        return None;
    }
    let node = snapshot.block(&note_item.id)?;
    let child_count = node.children.len();
    if child_count < 2 {
        return None;
    }
    let sx = f32::from(screen_pt.x) - f32::from(vp_origin.x);
    let sy = f32::from(screen_pt.y) - f32::from(vp_origin.y);
    let local_origin = point(px(0.0), px(0.0));
    let mut best: Option<(usize, f32)> = None;
    for split_index in 1..child_count {
        let Some(boundary) = compute_note_slice_boundary(snapshot, note_item, layout, split_index)
        else {
            continue;
        };
        let left_pt = camera.world_to_screen(
            point(px(note_item.rect.x), px(boundary.world_y)),
            local_origin,
        );
        let right_pt = camera.world_to_screen(
            point(px(note_item.rect.right()), px(boundary.world_y)),
            local_origin,
        );
        let x0 = f32::from(left_pt.x).round();
        let x1 = f32::from(right_pt.x).round();
        let y = f32::from(left_pt.y).round();
        let btn_x = slicer_button_screen_x(x0, x1, viewport_width);
        let min_x = btn_x.min(x0) - 6.0;
        let max_x = (btn_x + SLICER_BTN_SIZE).max(x1) + 6.0;
        let dy = (sy - y).abs();
        let in_gap_band = sx >= min_x && sx <= max_x && dy <= 14.0;
        if in_gap_band && best.is_none_or(|(_, d)| dy < d) {
            best = Some((split_index, dy));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Build the horizontal dashed scissor divider + clickable split pill for a hovered Note cut gap.
#[allow(clippy::too_many_arguments)]
pub fn build_note_slicer_overlay<V: EdgelessElementToolbarHost>(
    snapshot: &PageSnapshot,
    note_item: &SpatialItemInfo,
    layout: &FlowLayout,
    split_index: usize,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    locale: Locale,
    cx: &mut ui::Context<V>,
) -> Option<AnyElement> {
    let boundary = compute_note_slice_boundary(snapshot, note_item, layout, split_index)?;
    let vp_origin = point(px(0.0), px(0.0));
    let left_pt =
        camera.world_to_screen(point(px(note_item.rect.x), px(boundary.world_y)), vp_origin);
    let right_pt = camera.world_to_screen(
        point(px(note_item.rect.right()), px(boundary.world_y)),
        vp_origin,
    );
    let x0 = f32::from(left_pt.x).round();
    let x1 = f32::from(right_pt.x).round();
    let y = f32::from(left_pt.y).round();
    let w = (x1 - x0).max(24.0);
    if y < 16.0 || y > viewport_height - 24.0 || x1 < 0.0 || x0 > viewport_width {
        return None;
    }
    let brand = palette.brand;
    let panel = palette.panel;
    let border_col = palette.border;
    let hover_bg = palette.hover;
    let shadows = palette.theme.shadows("--affine-toolbar-shadow");
    let split_idx = boundary.split_index;
    const BTN_SIZE: f32 = SLICER_BTN_SIZE;
    // Align with BlockSuite `note-slicer.ts`: place the scissor button to the left of the split
    // line, falling back to the right side when near the left viewport edge.
    let btn_x = slicer_button_screen_x(x0, x1, viewport_width);
    let btn_y = (y - BTN_SIZE * 0.5).round();

    let dashed_line = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let start_x = f32::from(bounds.origin.x);
            let total_w = f32::from(bounds.size.width);
            let mut cur = 0.0_f32;
            while cur < total_w {
                let seg = (total_w - cur).min(6.0);
                window.paint_quad(ui::fill(
                    Bounds::new(
                        point(px(start_x + cur), px(cy - 0.75)),
                        size(px(seg), px(1.5)),
                    ),
                    brand.opacity(0.75),
                ));
                cur += 10.0;
            }
        },
    )
    .absolute()
    .left(px(x0))
    .top(px(y - 2.0))
    .w(px(w))
    .h(px(4.0));

    // Pure-vector 16x16 monochrome scissors glyph (two circular finger rings + crossed blades).
    let scissors_icon = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            // Upper and lower circular handle rings (5x5px).
            for ry in [2.0_f32, 9.0_f32] {
                window.paint_quad(ui::quad(
                    Bounds::new(point(px(ox + 1.5), px(oy + ry)), size(px(5.0), px(5.0))),
                    Corners::all(px(2.5)),
                    ui::transparent_black(),
                    Edges::all(px(1.3)),
                    brand,
                    BorderStyle::Solid,
                ));
            }
            // Crossed upper and lower blades pointing toward the split line.
            let mut pb = PathBuilder::stroke(px(1.4));
            pb.move_to(point(px(ox + 6.0), px(oy + 5.2)));
            pb.line_to(point(px(ox + 14.5), px(oy + 11.8)));
            pb.move_to(point(px(ox + 6.0), px(oy + 10.8)));
            pb.line_to(point(px(ox + 14.5), px(oy + 4.2)));
            if let Ok(path) = pb.build() {
                window.paint_path(path, brand);
            }
        },
    )
    .w(px(16.0))
    .h(px(16.0));

    let mut pill_btn = div()
        .id("edgeless-note-slicer-btn")
        .absolute()
        .left(px(btn_x))
        .top(px(btn_y))
        .w(px(BTN_SIZE))
        .h(px(BTN_SIZE))
        .rounded(px(BTN_SIZE * 0.5))
        .bg(panel)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(
                    EdgelessElementAction::SliceNoteAt(split_idx),
                    window,
                    cx,
                );
            }),
        )
        .snapshot(
            ui::snap_id!("edgeless.note_slicer"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .snapshot_text(Key::EditorNoteSlicerSplit.t(locale))
        .child(scissors_icon);
    if !shadows.is_empty() {
        pill_btn = pill_btn.shadow(shadows.into());
    }

    Some(
        div()
            .absolute()
            .inset_0()
            .child(dashed_line)
            .child(pill_btn)
            .into_any_element(),
    )
}
