//! Multi-select alignment & equal-spacing distribution for Edgeless items (single undo step).

use blocksuite_playground_doc::session::PageDocSession;
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{AlignOp, SpatialItemInfo, SpatialItemKind};

impl PlaygroundView {
    /// Align or distribute the currently selected unlocked Edgeless items in one atomic undo step.
    pub(crate) fn edgeless_align_selection(&mut self, op: AlignOp, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let mut items: Vec<SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| {
                self.edgeless.authoring.selection.contains(&i.id)
                    && !i.locked
                    && i.kind != SpatialItemKind::Connector
                    && i.kind != SpatialItemKind::Group
            })
            .cloned()
            .collect();
        let min_needed = match op {
            AlignOp::DistributeH | AlignOp::DistributeV => 3,
            _ => 2,
        };
        if items.len() < min_needed {
            return false;
        }

        let min_x = items.iter().map(|i| i.rect.x).fold(f32::INFINITY, f32::min);
        let max_r = items
            .iter()
            .map(|i| i.rect.right())
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = items.iter().map(|i| i.rect.y).fold(f32::INFINITY, f32::min);
        let max_b = items
            .iter()
            .map(|i| i.rect.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let mid_x = (min_x + max_r) * 0.5;
        let mid_y = (min_y + max_b) * 0.5;

        let mut updates: Vec<(SpatialItemInfo, [f64; 4])> = Vec::new();
        match op {
            AlignOp::Left => {
                for it in &items {
                    updates.push((
                        it.clone(),
                        [
                            min_x as f64,
                            it.rect.y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::CenterH => {
                for it in &items {
                    let nx = mid_x - it.rect.w * 0.5;
                    updates.push((
                        it.clone(),
                        [
                            nx as f64,
                            it.rect.y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::Right => {
                for it in &items {
                    let nx = max_r - it.rect.w;
                    updates.push((
                        it.clone(),
                        [
                            nx as f64,
                            it.rect.y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::Top => {
                for it in &items {
                    updates.push((
                        it.clone(),
                        [
                            it.rect.x as f64,
                            min_y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::CenterV => {
                for it in &items {
                    let ny = mid_y - it.rect.h * 0.5;
                    updates.push((
                        it.clone(),
                        [
                            it.rect.x as f64,
                            ny as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::Bottom => {
                for it in &items {
                    let ny = max_b - it.rect.h;
                    updates.push((
                        it.clone(),
                        [
                            it.rect.x as f64,
                            ny as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                }
            }
            AlignOp::DistributeH => {
                items.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
                let (Some(first), Some(last)) = (items.first(), items.last()) else {
                    return false;
                };
                let total_w: f32 = items.iter().map(|i| i.rect.w).sum();
                let span = (last.rect.right() - first.rect.x).max(total_w);
                let gap = (span - total_w) / (items.len() - 1) as f32;
                let mut cur_x = first.rect.x;
                for it in &items {
                    updates.push((
                        it.clone(),
                        [
                            cur_x as f64,
                            it.rect.y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                    cur_x += it.rect.w + gap;
                }
            }
            AlignOp::DistributeV => {
                items.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
                let (Some(first), Some(last)) = (items.first(), items.last()) else {
                    return false;
                };
                let total_h: f32 = items.iter().map(|i| i.rect.h).sum();
                let span = (last.rect.bottom() - first.rect.y).max(total_h);
                let gap = (span - total_h) / (items.len() - 1) as f32;
                let mut cur_y = first.rect.y;
                for it in &items {
                    updates.push((
                        it.clone(),
                        [
                            it.rect.x as f64,
                            cur_y as f64,
                            it.rect.w as f64,
                            it.rect.h as f64,
                        ],
                    ));
                    cur_y += it.rect.h + gap;
                }
            }
            AlignOp::AutoArrange => {
                items.sort_by(|a, b| {
                    a.rect
                        .y
                        .total_cmp(&b.rect.y)
                        .then_with(|| a.rect.x.total_cmp(&b.rect.x))
                });
                let cols = (items.len() as f32).sqrt().ceil().max(1.0) as usize;
                let gap = 24.0_f32;
                let mut cur_y = min_y;
                for row_items in items.chunks(cols) {
                    let mut cur_x = min_x;
                    let mut row_h = 0.0_f32;
                    for it in row_items {
                        updates.push((
                            it.clone(),
                            [
                                cur_x as f64,
                                cur_y as f64,
                                it.rect.w as f64,
                                it.rect.h as f64,
                            ],
                        ));
                        cur_x += it.rect.w + gap;
                        row_h = row_h.max(it.rect.h);
                    }
                    cur_y += row_h + gap;
                }
            }
        }

        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            let updates_clone = updates.clone();
            page.structural_edit(now_ms, move |page| {
                for (item, xywh) in &updates_clone {
                    if item.kind.is_block() {
                        page.set_block_xywh(&item.id, *xywh, now_ms)?;
                    } else if let Some(sid) = &item.surface_id {
                        page.set_surface_element_field(
                            sid,
                            &item.id,
                            "xywh",
                            SessionValue::Any(Any::String(PageDocSession::format_xywh(*xywh))),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            // Keep `painted_items` rects in sync so chained align/distribute calls in the
            // same tick read fresh coordinates before the next paint pass.
            let mut next_painted: Vec<SpatialItemInfo> =
                self.edgeless.authoring.painted_items.to_vec();
            for (item, xywh) in &updates {
                if let Some(p) = next_painted.iter_mut().find(|p| p.id == item.id) {
                    p.rect = super::WorldRect::new(
                        xywh[0] as f32,
                        xywh[1] as f32,
                        xywh[2] as f32,
                        xywh[3] as f32,
                    );
                }
            }
            self.edgeless.authoring.painted_items = next_painted.into();
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }
}
