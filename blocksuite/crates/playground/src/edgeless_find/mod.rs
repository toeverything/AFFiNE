use std::collections::HashMap;

use ui::{AnyElement, Context, Pixels, Size, Window, div, prelude::*, px};

use crate::{
    PlaygroundView,
    edgeless::{
        EdgelessCanvasState, EdgelessFind, EdgelessFindHit, NOTE_CARD_PADDING, SpatialItemInfo,
        SpatialItemKind, WorldRect, rotate_point_around, rotated_bounds, world_rect,
    },
    overlays::FindBarAction,
    theme::Palette,
};

#[derive(Default)]
pub(crate) struct CanvasFind {
    pub(crate) matches: EdgelessFind,
    pub(crate) whole_word: bool,
}

impl PlaygroundView {
    pub(crate) fn edgeless_find_action(
        &mut self,
        action: FindBarAction,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = &mut self.page_find else {
            return;
        };
        match action {
            FindBarAction::ToggleCase => find.match_case = !find.match_case,
            FindBarAction::ToggleWholeWord => find.canvas.whole_word = !find.canvas.whole_word,
            FindBarAction::Previous | FindBarAction::Next => {
                self.sync_edgeless_find(cx);
                if let Some(find) = &mut self.page_find {
                    find.canvas
                        .matches
                        .step(matches!(action, FindBarAction::Previous));
                }
                self.reveal_edgeless_find(self.canvas_rect(window).1, cx);
            }
            _ => return,
        }
        cx.notify();
    }

    pub(crate) fn prepare_edgeless_find(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        if self.sync_edgeless_find(cx) {
            self.reveal_edgeless_find(viewport, cx);
        }
    }

    fn sync_edgeless_find(&mut self, cx: &Context<Self>) -> bool {
        let (Some(find), Some(snapshot)) = (&mut self.page_find, &self.snapshot) else {
            return false;
        };
        find.canvas.matches.sync(
            snapshot,
            self.doc_rev,
            find.input.read(cx).query(),
            find.match_case,
            find.canvas.whole_word,
        )
    }

    fn reveal_edgeless_find(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) {
        let Some(hit) = self
            .page_find
            .as_ref()
            .and_then(|find| find.canvas.matches.active())
        else {
            return;
        };
        let Some(item) = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|item| item.id == hit.element)
        else {
            return;
        };
        let rect = hit_rect(&self.edgeless, item, hit);
        let rect = if rect.is_empty() {
            rotated_bounds(item.rect, item.rotate_deg)
        } else {
            rect
        };
        if rect.is_empty() {
            return;
        }
        let w = f32::from(viewport.width);
        let h = f32::from(viewport.height);
        let reserved_top = 72.0_f32.min(h * 0.25);
        let reserved_bottom = 64.0_f32.min(h * 0.25);
        let avail_h = h - reserved_top - reserved_bottom;
        let (x, y) = rect.center();
        self.edgeless_pan_fling = None;
        self.animate_edgeless_camera(
            viewport,
            |camera| {
                let fit = (w * 0.8 / rect.w.max(1.0)).min(avail_h * 0.8 / rect.h.max(1.0));
                let zoom = camera.zoom.max(0.85).min(fit).clamp(0.1, 6.0);
                camera.zoom = zoom;
                camera.pan_x = x - w * 0.5 / zoom;
                camera.pan_y = y - (reserved_top + avail_h * 0.5) / zoom;
            },
            cx,
        );
    }

    pub(crate) fn edgeless_find_highlights(
        &self,
        palette: &Palette,
        viewport: Size<Pixels>,
    ) -> Vec<AnyElement> {
        let Some(find) = &self.page_find else {
            return Vec::new();
        };
        let (active, count) = find.canvas.matches.count();
        if count == 0 {
            return Vec::new();
        }
        let camera = self.edgeless.camera;
        let world_view = camera.visible_world_bounds(viewport);
        let items: HashMap<_, _> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .map(|item| (item.id.as_str(), item))
            .collect();
        let mut rects = Vec::new();
        let mut current = None;
        for (i, hit) in find.canvas.matches.hits().iter().enumerate() {
            let Some(item) = items.get(hit.element.as_str()) else {
                continue;
            };
            let rect = hit_rect(&self.edgeless, item, hit);
            if rect.is_empty() || !rect.intersects(world_view) {
                continue;
            }
            let rect = WorldRect::new(
                (rect.x - camera.pan_x) * camera.zoom,
                (rect.y - camera.pan_y) * camera.zoom,
                rect.w * camera.zoom,
                rect.h * camera.zoom,
            )
            .dilate(2.0);
            if i + 1 == active {
                current = Some(rect);
            } else {
                rects.push(rect);
            }
        }
        rects
            .into_iter()
            .map(|rect| highlight(rect, palette, false))
            .chain(current.map(|rect| highlight(rect, palette, true)))
            .collect()
    }
}

fn hit_rect(
    state: &EdgelessCanvasState,
    item: &SpatialItemInfo,
    hit: &EdgelessFindHit,
) -> WorldRect {
    let Some(block_id) = &hit.block else {
        if item.surface_id.is_some() {
            return state
                .cached_surface_layouts()
                .and_then(|layouts| {
                    layouts
                        .iter()
                        .find_map(|layout| layout.label_range_bounds(&item.id, hit.range.clone()))
                })
                .map_or_else(WorldRect::default, world_rect);
        }
        return item
            .title_pill_rect
            .unwrap_or_else(|| rotated_bounds(item.rect, item.rotate_deg));
    };
    let is_note = item.kind == SpatialItemKind::Note;
    let Some(layout) = state.cached_block_layout(&item.id, is_note) else {
        return rotated_bounds(item.rect, item.rotate_deg);
    };
    let Some(block) = layout.block(block_id) else {
        return rotated_bounds(item.rect, item.rotate_deg);
    };
    let text = if let Some((row, column)) = &hit.cell {
        block
            .body
            .table_cells
            .iter()
            .find(|cell| &cell.row_id == row && &cell.column_id == column)
            .map(|cell| (&cell.text, cell.text_origin))
    } else {
        block
            .body
            .text
            .as_ref()
            .map(|text| (&text.layout, (text.x, text.y)))
    };
    let mut rect = WorldRect::default();
    if let Some((layout, (x, y))) = text {
        let line_height = layout.line_height();
        for (line, from, to) in layout.selection_spans(hit.range.start, hit.range.end) {
            rect = rect.union(WorldRect::new(
                block.x + x + from,
                block.y + y + line as f32 * line_height,
                to - from,
                line_height,
            ));
        }
    }
    if rect.is_empty() {
        let block = block.rect();
        rect = WorldRect::new(block.x, block.y, block.w, block.h);
    }
    let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
    let rect = WorldRect::new(
        item.rect.x + (rect.x + pad) * item.scale,
        item.rect.y + (rect.y + pad) * item.scale,
        rect.w * item.scale,
        rect.h * item.scale,
    );
    let x = rect.x.max(item.rect.x);
    let y = rect.y.max(item.rect.y);
    let rect = WorldRect::new(
        x,
        y,
        rect.right().min(item.rect.right()) - x,
        rect.bottom().min(item.rect.bottom()) - y,
    );
    if rect.is_empty() {
        return rotated_bounds(item.rect, item.rotate_deg);
    }
    let (cx, cy) = item.rect.center();
    let (x, y) = rect.center();
    let (x, y) = rotate_point_around(x, y, cx, cy, item.rotate_deg);
    rotated_bounds(
        WorldRect::new(x - rect.w * 0.5, y - rect.h * 0.5, rect.w, rect.h),
        item.rotate_deg,
    )
}

fn highlight(rect: WorldRect, palette: &Palette, active: bool) -> AnyElement {
    let token = if active {
        "--affine-palette-line-orange"
    } else {
        "--affine-palette-line-yellow"
    };
    let color = palette
        .theme
        .tokens()
        .color(token)
        .map_or(palette.brand, crate::theme::hsla);
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .rounded(px(3.0))
        .border(px(if active { 2.0 } else { 1.0 }))
        .border_color(color.opacity(if active { 1.0 } else { 0.75 }))
        .bg(color.opacity(if active { 0.28 } else { 0.14 }))
        .into_any_element()
}

#[cfg(test)]
mod tests;
