//! Deterministic scheduler-clock hover controller (`500 ms` enter, `250 ms` leave, safe bridge)
//! and Page-mode hover affordance tracking for Image inner toolbars and Simple Tables.

use super::{HOVER_ENTER_DELAY_MS, HOVER_LEAVE_DELAY_MS};
use crate::{
    block_flow::{FlowBlock, FlowKind, FlowRect, FormFactor},
    overlays::{OverlayScene, Overlays, TableAddDragKind, TableHoverState},
};

/// The screen box of a Simple Table's cell grid, clipped to its block (a wide table scrolls
/// sideways inside it) and to the viewport. The hover tracker and the add bars share it, so a
/// bar is drawn where it is hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableScreenBox {
    /// Visible grid edges on the pixel grid, viewport-relative (`y` below the top bar).
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    /// Whether the 16 px add bar 2 px past the end or bottom grid edge shows: that edge is the
    /// table's own (not cut by the block or the viewport) and the bar fits in the viewport.
    pub right_fits: bool,
    pub bottom_fits: bool,
    /// Where the block-local origin of the cells lies on the screen, and the unrounded
    /// block-local extent of the cells.
    origin: (f32, f32),
    cells: (f32, f32, f32, f32),
}

impl TableScreenBox {
    /// `None` for a table without cells or one completely outside the viewport.
    pub fn new(
        block: &FlowBlock,
        scroll_x: f32,
        column_x: f32,
        scroll_y: f32,
        (viewport_w, viewport_h): (f32, f32),
    ) -> Option<Self> {
        let (min_x, min_y, max_r, max_b) = block.body.table_cells.extent();
        if !min_x.is_finite() || !min_y.is_finite() {
            return None;
        }
        let block_left = column_x + block.x;
        let origin = (block_left - scroll_x, block.y - scroll_y);
        let block_right = (block_left + block.body.width).round();
        let left = (origin.0 + min_x).max(block_left).round();
        let raw_right = (origin.0 + max_r).round();
        let right = raw_right.min(block_right);
        let top = (origin.1 + min_y).round();
        let bottom = (origin.1 + max_b).round();
        if bottom < 0.0 || top > viewport_h || right <= left {
            return None;
        }
        Some(Self {
            left,
            right,
            top: top.max(0.0).ceil(),
            bottom: bottom.min(viewport_h).floor(),
            right_fits: raw_right <= block_right && right + 18.0 <= viewport_w,
            bottom_fits: bottom + 18.0 <= viewport_h,
            origin,
            cells: (min_x, min_y, max_r, max_b),
        })
    }

    /// Whether `(x, y)` lies on the visible cell grid.
    pub fn grid_contains(&self, (x, y): (f32, f32)) -> bool {
        (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y)
    }

    /// Where the table takes the hover: the grid with its top and start pills (24 px / 22 px)
    /// and its end and bottom add bars (20 px).
    fn hover_contains(&self, (x, y): (f32, f32)) -> bool {
        (self.left - 24.0..=self.right + 20.0).contains(&x)
            && (self.top - 22.0..=self.bottom + 20.0).contains(&y)
    }

    /// The block-local point of the cell level with `(x, y)`: the pointer clamped to the
    /// visible grid, then to the unrounded cell extent, so a fractional scroll or block
    /// position never lands it outside every cell.
    pub fn cell_point(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let (min_x, min_y, max_r, max_b) = self.cells;
        (
            (x.clamp(self.left, self.right) - self.origin.0).clamp(min_x, max_r),
            (y.clamp(self.top, self.bottom) - self.origin.1).clamp(min_y, max_b),
        )
    }

    /// The add bar under the pointer or in the 2 px gap before it (`add-button-css.ts`: a
    /// 16 px bar 2 px past the grid edge), and whether the pointer is on the bar itself.
    pub fn add_bar_at(&self, (x, y): (f32, f32)) -> Option<(TableAddDragKind, bool)> {
        let past_right = x > self.right && x <= self.right + 18.0;
        let past_bottom = y > self.bottom && y <= self.bottom + 18.0;
        let on_right = x >= self.right + 2.0;
        let on_bottom = y >= self.bottom + 2.0;
        match (past_right, past_bottom) {
            (true, true) if self.right_fits && self.bottom_fits => {
                Some((TableAddDragKind::Both, on_right && on_bottom))
            }
            (true, false)
                if self.bottom > self.top
                    && (self.top..=self.bottom).contains(&y)
                    && self.right_fits =>
            {
                Some((TableAddDragKind::Column, on_right))
            }
            (false, true) if (self.left..=self.right).contains(&x) && self.bottom_fits => {
                Some((TableAddDragKind::Row, on_bottom))
            }
            _ => None,
        }
    }
}

/// Lifecycle phase of a scheduler-clock hover-triggered surface.
#[derive(Clone, Debug, PartialEq)]
pub enum HoverPhase<T> {
    Idle,
    Entering {
        target: T,
        since_ms: f64,
    },
    Open {
        target: T,
        opened_ms: f64,
    },
    Leaving {
        target: T,
        opened_ms: f64,
        leave_since_ms: f64,
    },
}

/// Pure scheduler-clock hover controller (`500 ms` enter, `250 ms` leave, safe bridge).
///
/// Drives the desktop Image inner toolbar.
#[derive(Clone, Debug, PartialEq)]
pub struct HoverController<T> {
    pub enter_delay_ms: f64,
    pub leave_delay_ms: f64,
    pub phase: HoverPhase<T>,
}

impl<T> Default for HoverController<T> {
    fn default() -> Self {
        Self::new(HOVER_ENTER_DELAY_MS, HOVER_LEAVE_DELAY_MS)
    }
}

impl<T> HoverController<T> {
    pub const fn new(enter_delay_ms: f64, leave_delay_ms: f64) -> Self {
        Self {
            enter_delay_ms,
            leave_delay_ms,
            phase: HoverPhase::Idle,
        }
    }

    /// Currently visible target (during `Open` or `Leaving` grace window).
    pub fn active_target(&self) -> Option<&T> {
        match &self.phase {
            HoverPhase::Open { target, .. } | HoverPhase::Leaving { target, .. } => Some(target),
            HoverPhase::Idle | HoverPhase::Entering { .. } => None,
        }
    }

    /// Pending target waiting for `enter_delay_ms`.
    pub fn entering_target(&self) -> Option<&T> {
        match &self.phase {
            HoverPhase::Entering { target, .. } => Some(target),
            _ => None,
        }
    }

    /// Next scheduler deadline (`ms`) when `tick` will transition state, if any.
    pub fn next_deadline_ms(&self) -> Option<f64> {
        match &self.phase {
            HoverPhase::Entering { since_ms, .. } => Some(since_ms + self.enter_delay_ms),
            HoverPhase::Leaving { leave_since_ms, .. } => {
                Some(leave_since_ms + self.leave_delay_ms)
            }
            HoverPhase::Idle | HoverPhase::Open { .. } => None,
        }
    }

    /// Immediately reset to `Idle`.
    pub fn reset(&mut self) -> bool {
        let was_idle = matches!(self.phase, HoverPhase::Idle);
        self.phase = HoverPhase::Idle;
        !was_idle
    }

    /// Pointer is hovering over the open floating surface or its safe bridge: cancel any pending leave.
    pub fn keep_open(&mut self) -> bool {
        // Only a pending leave changes: an open surface stays open.
        if matches!(self.phase, HoverPhase::Leaving { .. })
            && let HoverPhase::Leaving {
                target, opened_ms, ..
            } = std::mem::replace(&mut self.phase, HoverPhase::Idle)
        {
            self.phase = HoverPhase::Open { target, opened_ms };
            return true;
        }
        false
    }

    /// Pointer left both target and floating surface: begin the `leave_delay_ms` grace window.
    pub fn on_leave(&mut self, now_ms: f64) -> bool {
        match std::mem::replace(&mut self.phase, HoverPhase::Idle) {
            HoverPhase::Idle => false,
            HoverPhase::Entering { .. } => true,
            HoverPhase::Open { target, opened_ms } => {
                self.phase = HoverPhase::Leaving {
                    target,
                    opened_ms,
                    leave_since_ms: now_ms,
                };
                true
            }
            leaving @ HoverPhase::Leaving { .. } => {
                self.phase = leaving;
                false
            }
        }
    }

    /// Advance state machine at `now_ms`. Returns `true` if visibility changed.
    pub fn tick(&mut self, now_ms: f64) -> bool {
        match std::mem::replace(&mut self.phase, HoverPhase::Idle) {
            HoverPhase::Entering { target, since_ms } => {
                if now_ms >= since_ms + self.enter_delay_ms {
                    self.phase = HoverPhase::Open {
                        target,
                        opened_ms: now_ms,
                    };
                    true
                } else {
                    self.phase = HoverPhase::Entering { target, since_ms };
                    false
                }
            }
            HoverPhase::Leaving {
                target,
                opened_ms,
                leave_since_ms,
            } => {
                if now_ms >= leave_since_ms + self.leave_delay_ms {
                    self.phase = HoverPhase::Idle;
                    true
                } else {
                    self.phase = HoverPhase::Leaving {
                        target,
                        opened_ms,
                        leave_since_ms,
                    };
                    false
                }
            }
            other => {
                self.phase = other;
                false
            }
        }
    }
}

impl<T: PartialEq> HoverController<T> {
    /// Pointer entered or remains over `target`.
    pub fn on_hover(&mut self, target: T, now_ms: f64) -> bool {
        match &mut self.phase {
            HoverPhase::Open { target: cur, .. } if *cur == target => false,
            HoverPhase::Entering { target: cur, .. } if *cur == target => false,
            HoverPhase::Leaving {
                target: cur,
                opened_ms,
                ..
            } if *cur == target => {
                let opened = *opened_ms;
                self.phase = HoverPhase::Open {
                    target,
                    opened_ms: opened,
                };
                true
            }
            HoverPhase::Open { .. } | HoverPhase::Leaving { .. } => {
                self.phase = HoverPhase::Entering {
                    target,
                    since_ms: now_ms,
                };
                true
            }
            HoverPhase::Idle | HoverPhase::Entering { .. } => {
                self.phase = HoverPhase::Entering {
                    target,
                    since_ms: now_ms,
                };
                true
            }
        }
    }
}

/// True when `(x, y)` lies inside `surface`, `anchor`, or the safe corridor bridging them.
pub fn safe_bridge_contains(surface: FlowRect, anchor: FlowRect, x: f32, y: f32) -> bool {
    let pad = 10.0;
    let expanded = FlowRect::new(
        surface.x - pad,
        surface.y - pad,
        surface.w + 2.0 * pad,
        surface.h + 2.0 * pad,
    );
    if expanded.contains(x, y) || anchor.contains(x, y) {
        return true;
    }
    let bridge_top = anchor.y.min(surface.y) - 4.0;
    let bridge_bottom = anchor.bottom().max(surface.bottom()) + 4.0;
    let bridge_left = anchor.x.min(surface.x) - 4.0;
    let bridge_right = anchor.right().max(surface.right()) + 4.0;
    x >= bridge_left && x <= bridge_right && y >= bridge_top && y <= bridge_bottom
}

impl Overlays {
    /// Update the desktop 500 ms enter / 250 ms leave Image inner-toolbar hover controller
    /// and Simple Table hover state on pointer move.
    pub(crate) fn sync_hover_affordances(
        &mut self,
        scene: &OverlayScene<'_>,
        x: f32,
        y: f32,
        now_ms: f64,
    ) -> bool {
        let mut changed = false;
        let is_desktop = !scene.is_touch && scene.form_factor == FormFactor::Desktop;
        if !is_desktop {
            return false;
        }
        if self
            .hovered_tooltip
            .as_ref()
            .is_some_and(|tip| !tip.anchor_screen.contains(x, y))
        {
            self.hovered_tooltip = None;
            changed = true;
        }
        if scene.page_readonly {
            return changed;
        }
        let on_img_bar = self.image_toolbar_rect.is_some_and(|r| r.contains(x, y))
            || self.image_submenu_contains(x, y);
        if on_img_bar {
            changed |= self.image_hover.keep_open();
        } else {
            let (wx, wy) = scene.screen_to_world(x, y);
            let hit_img =
                crate::block_flow::FlowLayout::blocks_intersecting_y(scene.layout, wy, wy)
                    .iter()
                    .find_map(|b| {
                        if b.body.kind != FlowKind::Image {
                            return None;
                        }
                        let local = b.body.image_box()?;
                        let world = local.translated(b.x, b.y);
                        world.contains(wx, wy).then(|| b.block_id.clone())
                    });
            match hit_img {
                Some(bid) => changed |= self.image_hover.on_hover(bid, now_ms),
                None => changed |= self.image_hover.on_leave(now_ms),
            }
        }

        if self.table_hover.add_drag.is_none() {
            // The pointer in the frame of `TableScreenBox`: the page viewport below the top bar,
            // or the edited note's own frame inside an Edgeless camera, which has no viewport
            // edges of its own.
            let (wx, wy) = scene.screen_to_world(x, y);
            let column_x = scene.geometry.column_x;
            let pointer = (wx + column_x, wy - scene.scroll_y);
            let viewport = if scene.screen_transform.is_none() {
                (
                    scene.window.0,
                    (scene.window.1 - scene.topbar_height).max(0.0),
                )
            } else {
                (f32::INFINITY, f32::INFINITY)
            };
            let hit_table = crate::block_flow::FlowLayout::blocks_intersecting_y(
                scene.layout,
                wy - 24.0,
                wy + 24.0,
            )
            .iter()
            .find_map(|b| {
                if b.body.kind != FlowKind::Table {
                    return None;
                }
                let scroll_x = self.code_scroll_x(&b.block_id);
                let grid = TableScreenBox::new(b, scroll_x, column_x, scene.scroll_y, viewport)?;
                if !grid.hover_contains(pointer) {
                    return None;
                }
                // A pointer beside the grid hovers the cell it is level with: its row on the
                // start or end side, its column above or below.
                let (lx, ly) = grid.cell_point(pointer);
                let pad = 1.0_f32.max(2.0 * f32::EPSILON * ly.abs());
                let cells = &b.body.table_cells;
                let cell = cells[cells.in_band(ly - pad, ly + pad)].iter().find(|c| {
                    (c.rect.x..=c.rect.right()).contains(&lx)
                        && (c.rect.y..=c.rect.bottom()).contains(&ly)
                });
                let state = |p: (f32, f32)| (grid.grid_contains(p), grid.add_bar_at(p));
                let prev_state = (self.table_hover.block_id.as_deref()
                    == Some(b.block_id.as_str()))
                .then_some(self.table_hover.pointer)
                .flatten()
                .map(state);
                Some((
                    b.block_id.clone(),
                    cell.map(|c| c.row_id.clone()),
                    cell.map(|c| c.column_id.clone()),
                    prev_state != Some(state(pointer)),
                ))
            });
            match hit_table {
                Some((bid, rid, cid, zone_changed)) => {
                    if self.table_hover.block_id.as_deref() != Some(bid.as_str()) {
                        self.table_hover.hover_since_ms = now_ms;
                        changed = true;
                    }
                    if self.table_hover.row_id != rid || self.table_hover.column_id != cid {
                        changed = true;
                    }
                    changed |= zone_changed;
                    self.table_hover.pointer = Some(pointer);
                    self.table_hover.block_id = Some(bid);
                    self.table_hover.row_id = rid;
                    self.table_hover.column_id = cid;
                }
                None if self.table_hover.block_id.is_some() => {
                    self.table_hover = TableHoverState::default();
                    changed = true;
                }
                None => {}
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, rc::Rc};

    use blocksuite_playground_doc::read::PageSnapshot;
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions, point, px};

    use super::*;
    use crate::{
        block_flow::{
            BlockBody, FlowBlock, FlowKind, FlowLayout, FlowStats, FlowTextLayout, FormFactor,
            InlineAlign, InlineBaseline, InlineStyle, PageGeometry, TableCellHit, layout_inline,
        },
        overlays::OverlayScene,
        theme::FONT_SANS,
    };

    #[test]
    fn keep_open_cancels_only_a_pending_leave() {
        let mut ctrl = HoverController::<String>::default();
        ctrl.on_hover("ref".into(), 0.0);
        ctrl.tick(500.0);
        assert!(!ctrl.keep_open(), "an open surface has no leave to cancel");
        assert_eq!(ctrl.active_target().map(String::as_str), Some("ref"));
        ctrl.on_leave(600.0);
        assert!(ctrl.keep_open());
        assert_eq!(ctrl.next_deadline_ms(), None);
        assert_eq!(ctrl.active_target().map(String::as_str), Some("ref"));
    }

    /// A 1 × 2 Simple Table, 200 × 120 in a 400 px wide block, on a 1280 × 800 desktop page
    /// with a 52 px top bar.
    fn with_table_scene(
        block_y: f32,
        column_x: f32,
        scroll_y: f32,
        f: impl FnOnce(&OverlayScene<'_>),
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let empty_text = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 400.0, ui::black());
                FlowTextLayout::Plain(Rc::new(layout_inline(
                    "",
                    &style,
                    200.0,
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                )))
            })
            .expect("window")
        });
        let mut body = BlockBody::test_paragraph(400.0, 120.0);
        body.kind = FlowKind::Table;
        body.table_cells = vec![
            TableCellHit {
                row_id: "r1".into(),
                column_id: "c1".into(),
                rect: FlowRect::new(0.0, 0.0, 200.0, 60.0),
                text_origin: (8.0, 8.0),
                text: empty_text.clone(),
            },
            TableCellHit {
                row_id: "r2".into(),
                column_id: "c1".into(),
                rect: FlowRect::new(0.0, 60.0, 200.0, 60.0),
                text_origin: (8.0, 68.0),
                text: empty_text,
            },
        ]
        .into();
        let layout = Rc::new(FlowLayout {
            blocks: vec![FlowBlock {
                block_id: "tbl-1".into(),
                is_title_block: false,
                x: 0.0,
                y: block_y,
                has_gutter_chevron: false,
                args: Default::default(),
                body: Rc::new(body),
            }],
            width: 752.0,
            height: 400.0,
            direction: Direction::Ltr,
            stats: FlowStats::default(),
            lookup: Default::default(),
        });
        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let local_collapsed = BTreeSet::new();
        let scene = OverlayScene {
            snapshot: &snapshot,
            surface_ref_owner: None,
            layout: &layout,
            geometry: PageGeometry {
                viewport_width: 1280.0,
                side_padding: 76.0,
                column_x,
                column_width: 752.0,
            },
            window: (1280.0, 800.0),
            pane_origin: point(px(0.0), px(0.0)),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly: false,
            local_collapsed: &local_collapsed,
            topbar_height: 52.0,
            audio_ui: None,
        };
        f(&scene);
    }

    #[test]
    fn table_hover_redraws_on_cell_grid_and_add_bar_transitions_and_ignores_empty_block_area() {
        with_table_scene(100.0, 100.0, 0.0, |scene| {
            let mut overlays = Overlays::default();
            use TableAddDragKind::{Both, Column, Row};

            // The grid is 200 px wide in a 400 px block: x 100..300, y 100..220 below the top bar.
            let grid = TableScreenBox::new(
                &scene.layout.blocks[0],
                0.0,
                scene.geometry.column_x,
                scene.scroll_y,
                (1280.0, 800.0 - scene.topbar_height),
            )
            .expect("table bounds");
            assert_eq!(
                (grid.left, grid.right, grid.top, grid.bottom),
                (100.0, 300.0, 100.0, 220.0)
            );
            for (x, y, zone, redraw) in [
                (200.0, 180.0, None, true),
                (201.0, 180.0, None, false),
                (295.0, 180.0, None, false),
                // The 2 px gap before the add bar belongs to the bar, which lights up only
                // under the pointer, both ways.
                (301.0, 180.0, Some((Column, false)), true),
                (305.0, 182.0, Some((Column, true)), true),
                (317.0, 190.0, Some((Column, true)), false),
                (301.0, 185.0, Some((Column, false)), true),
                (310.0, 280.0, Some((Both, true)), true),
                (312.0, 282.0, Some((Both, true)), false),
                (200.0, 280.0, Some((Row, true)), true),
                (205.0, 281.0, Some((Row, true)), false),
                (200.0, 250.0, None, true),
                (205.0, 249.0, None, false),
                // The empty block area 20 px past the grid takes no hover.
                (321.0, 180.0, None, true),
                (360.0, 180.0, None, false),
                (700.0, 500.0, None, false),
            ] {
                assert_eq!(
                    grid.add_bar_at((x, y - scene.topbar_height)),
                    zone,
                    "at ({x}, {y})"
                );
                assert_eq!(
                    overlays.sync_hover_affordances(scene, x, y, 100.0),
                    redraw,
                    "at ({x}, {y})",
                );
            }
            assert_eq!(overlays.table_hover, TableHoverState::default());
        });
    }

    #[test]
    fn table_hover_keeps_an_edge_cell_on_pills_and_add_bars_at_fractional_positions() {
        // (block y, column x, scroll y, scroll x): fractional layout, scrolls, and the half
        // pixel column origin of an odd viewport width.
        for (block_y, column_x, scroll_y, scroll_x) in [
            (100.4, 100.0, 0.0, 0.0),
            (100.0, 100.5, 0.0, 0.0),
            (100.0, 100.0, 10.6, 0.0),
            (100.0, 100.0, 10.4, 0.0),
            (100.4, 100.5, 10.6, 3.6),
        ] {
            with_table_scene(block_y, column_x, scroll_y, |scene| {
                let case = format!(
                    "block y {block_y}, column x {column_x}, scroll {scroll_x}, {scroll_y}"
                );
                let mut overlays = Overlays::default();
                overlays.set_code_scroll_x("tbl-1", scroll_x);
                let grid = TableScreenBox::new(
                    &scene.layout.blocks[0],
                    scroll_x,
                    column_x,
                    scroll_y,
                    (1280.0, 800.0 - scene.topbar_height),
                )
                .expect("table bounds");
                let mid_x = (grid.left + grid.right) * 0.5;
                let top = scene.topbar_height;
                for (place, x, y) in [
                    ("column pill", mid_x, grid.top - 10.0),
                    ("row pill", grid.left - 10.0, grid.top + 10.0),
                    ("grid top start corner", grid.left, grid.top),
                    ("grid bottom end corner", grid.right, grid.bottom),
                    ("add-column bar", grid.right + 10.0, grid.top + 10.0),
                    ("add-row bar", mid_x, grid.bottom + 10.0),
                ] {
                    overlays.sync_hover_affordances(scene, x, y + top, 100.0);
                    assert!(
                        overlays.table_hover.row_id.is_some()
                            && overlays.table_hover.column_id.is_some(),
                        "{case}: the {place} at ({x}, {y}) hovers no cell"
                    );
                }
            });
        }
    }

    #[test]
    fn sync_hover_affordances_clears_tooltip_on_readonly_leave() {
        use crate::overlays::ToolbarTooltip;

        with_table_scene(100.0, 100.0, 0.0, |scene| {
            let mut readonly_scene = scene.clone();
            readonly_scene.page_readonly = true;

            let mut overlays = Overlays::default();
            overlays.hovered_tooltip = Some(ToolbarTooltip {
                label: "Copy link",
                anchor_screen: FlowRect::new(200.0, 200.0, 24.0, 24.0),
            });
            assert!(
                !overlays.sync_hover_affordances(&readonly_scene, 210.0, 210.0, 100.0),
                "moving inside the anchor keeps the tooltip on readonly pages"
            );
            assert!(overlays.hovered_tooltip.is_some());
            assert!(
                overlays.sync_hover_affordances(&readonly_scene, 40.0, 40.0, 100.0),
                "moving outside the anchor clears the tooltip on readonly pages"
            );
            assert_eq!(overlays.hovered_tooltip, None);
        });
    }

    #[test]
    fn hit_table_and_hit_img_work_in_large_document_including_overflow_pills_and_add_bars() {
        use std::collections::{BTreeMap, BTreeSet, HashMap};

        use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode};

        use crate::block_flow::{
            BlockFlow, FlowInput, InlineAlign, InlineBaseline, InlineStyle, layout_inline,
        };
        use crate::theme::{FONT_SANS, PlaygroundTheme, register_bundled_fonts};

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let (empty_text, img_body) = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 400.0, ui::black());
                let text = FlowTextLayout::Plain(Rc::new(layout_inline(
                    "",
                    &style,
                    200.0,
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                )));
                let img_snap = PageSnapshot {
                    doc_id: "img-doc".into(),
                    surface_ref_registration: Default::default(),
                    root: Some(BlockNode {
                        id: "root".into(),
                        flavour: "affine:page".into(),
                        version: None,
                        content: BlockContent::Page {
                            title: Default::default(),
                        },
                        props: BTreeMap::new(),
                        children: vec![BlockNode {
                            id: "note".into(),
                            flavour: "affine:note".into(),
                            version: None,
                            content: BlockContent::Note {
                                display_mode: NoteDisplayMode::DocOnly,
                                xywh: String::new(),
                                background: Default::default(),
                                hidden: false,
                            },
                            props: BTreeMap::new(),
                            children: vec![BlockNode {
                                id: "img-mid".into(),
                                flavour: "affine:image".into(),
                                version: None,
                                content: BlockContent::Image {
                                    source_id: "missing-blob".into(),
                                    width: Some(320.0),
                                    height: Some(180.0),
                                    caption: String::new(),
                                    text_align: None,
                                },
                                props: BTreeMap::new(),
                                children: Vec::new(),
                            }],
                        }],
                    }),
                    detached: Vec::new(),
                    lookup: Default::default(),
                };
                let mut flow = BlockFlow::new();
                let img_layout = flow.layout(
                    &FlowInput {
                        typography: None,
                        snapshot: &img_snap,
                        width: 752.0,
                        theme: PlaygroundTheme::Light,
                        page_titles: &BTreeMap::new(),
                        images: &HashMap::new(),
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 0,
                        direction: Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    },
                    window,
                );
                let img_body = img_layout
                    .block("img-mid")
                    .expect("image block body")
                    .body
                    .clone();
                (text, img_body)
            })
            .expect("window")
        });

        let mut blocks = Vec::with_capacity(2000);
        for i in 0..2000 {
            let y = i as f32 * 200.0;
            if i == 1000 {
                let mut body = BlockBody::test_paragraph(400.0, 120.0);
                body.kind = FlowKind::Table;
                body.table_cells = vec![TableCellHit {
                    row_id: "r1".into(),
                    column_id: "c1".into(),
                    rect: FlowRect::new(0.0, 0.0, 200.0, 120.0),
                    text_origin: (8.0, 8.0),
                    text: empty_text.clone(),
                }]
                .into();
                blocks.push(FlowBlock {
                    block_id: "tbl-mid".into(),
                    is_title_block: false,
                    x: 0.0,
                    y,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: Rc::new(body),
                });
            } else if i == 1200 {
                blocks.push(FlowBlock {
                    block_id: "img-mid".into(),
                    is_title_block: false,
                    x: 0.0,
                    y,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: img_body.clone(),
                });
            } else {
                blocks.push(FlowBlock {
                    block_id: format!("p{i}"),
                    is_title_block: false,
                    x: 0.0,
                    y,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: Rc::new(BlockBody::test_paragraph(752.0, 24.0)),
                });
            }
        }
        let layout = Rc::new(FlowLayout {
            blocks,
            width: 752.0,
            height: 400_000.0,
            direction: Direction::Ltr,
            stats: FlowStats::default(),
            lookup: Default::default(),
        });
        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let local_collapsed = BTreeSet::new();

        // Scroll right above tbl-mid (y = 200_000.0) so grid.top = 100.0, grid.bottom = 220.0.
        let scroll_y = 200_000.0 - 100.0;
        let scene = OverlayScene {
            snapshot: &snapshot,
            surface_ref_owner: None,
            layout: &layout,
            geometry: PageGeometry {
                viewport_width: 1280.0,
                side_padding: 76.0,
                column_x: 100.0,
                column_width: 752.0,
            },
            window: (1280.0, 800.0),
            pane_origin: point(px(0.0), px(0.0)),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly: false,
            local_collapsed: &local_collapsed,
            topbar_height: 52.0,
            audio_ui: None,
        };

        let top = scene.topbar_height;
        for (label, x, y, expected_table) in [
            (
                "table top -22 px column pill",
                200.0,
                top + 100.0 - 22.0,
                Some("tbl-mid"),
            ),
            (
                "above -22 px column pill misses",
                200.0,
                top + 100.0 - 23.0,
                None,
            ),
            (
                "table bottom +20 px add-row bar",
                200.0,
                top + 220.0 + 20.0,
                Some("tbl-mid"),
            ),
            (
                "below +20 px add-row bar misses",
                200.0,
                top + 220.0 + 21.0,
                None,
            ),
            ("table grid interior", 200.0, top + 160.0, Some("tbl-mid")),
        ] {
            let mut overlays = Overlays::default();
            overlays.sync_hover_affordances(&scene, x, y, 100.0);
            assert_eq!(
                overlays.table_hover.block_id.as_deref(),
                expected_table,
                "{label}"
            );
        }

        // Scroll to img-mid (y = 240_000.0).
        let img_box = img_body.image_box().expect("image box");
        let mut img_scene = scene.clone();
        img_scene.scroll_y = 240_000.0 - 100.0;
        let mut overlays = Overlays::default();
        overlays.sync_hover_affordances(
            &img_scene,
            100.0 + img_box.x + img_box.w * 0.5,
            top + 100.0 + img_box.h * 0.5,
            100.0,
        );
        assert_eq!(
            overlays.image_hover.entering_target().map(String::as_str),
            Some("img-mid")
        );
        overlays.sync_hover_affordances(&img_scene, 10.0, top + 10.0, 200.0);
        assert_eq!(overlays.image_hover.entering_target(), None);
    }

    #[test]
    fn table_hover_band_lookup_matches_full_scan_across_ordered_and_unindexed_tables() {
        use crate::block_flow::TableCells;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");
        let empty_text = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 400.0, ui::black());
                FlowTextLayout::Plain(Rc::new(layout_inline(
                    "",
                    &style,
                    120.0,
                    20.0,
                    InlineBaseline::At(15.0),
                    InlineAlign::Left,
                    window,
                )))
            })
            .expect("window")
        });

        let (rows, cols) = (2_000usize, 3usize);
        let mut cells = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                cells.push(TableCellHit {
                    row_id: format!("r{r}"),
                    column_id: format!("c{c}"),
                    rect: FlowRect::new(c as f32 * 120.0, r as f32 * 36.0, 120.0, 36.0),
                    text_origin: (c as f32 * 120.0 + 8.0, r as f32 * 36.0 + 8.0),
                    text: empty_text.clone(),
                });
            }
        }
        let make_layout = |table_cells: TableCells| {
            let mut body = BlockBody::test_paragraph(400.0, rows as f32 * 36.0);
            body.kind = FlowKind::Table;
            body.table_cells = table_cells;
            Rc::new(FlowLayout {
                blocks: vec![FlowBlock {
                    block_id: "tbl-large".into(),
                    is_title_block: false,
                    x: 0.0,
                    y: 100.0,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: Rc::new(body),
                }],
                width: 752.0,
                height: rows as f32 * 36.0 + 200.0,
                direction: Direction::Ltr,
                stats: FlowStats::default(),
                lookup: Default::default(),
            })
        };

        let indexed_layout = make_layout(TableCells::new(cells.clone(), 4.0));
        let full_scan_layout = make_layout(TableCells::from(cells));
        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let local_collapsed = BTreeSet::new();
        let mid_scroll = 100.0 + 1000.0 * 36.0 - 200.0;
        let end_scroll = 100.0 + rows as f32 * 36.0 - 500.0;
        for (label, scroll_y, x, y, expected_cell) in [
            ("top row interior", 0.0, 150.0, 170.0, Some(("r0", "c0"))),
            (
                "top column pill clamps to first row",
                0.0,
                280.0,
                140.0,
                Some(("r0", "c1")),
            ),
            (
                "mid table row boundary",
                mid_scroll,
                350.0,
                52.0 + 200.0 + 36.0,
                Some(("r1000", "c2")),
            ),
            (
                "mid table left pill clamps to col 0",
                mid_scroll,
                88.0,
                52.0 + 218.0,
                Some(("r1000", "c0")),
            ),
            (
                "bottom add-row bar clamps to last row",
                end_scroll,
                280.0,
                52.0 + 510.0,
                Some(("r1999", "c1")),
            ),
            (
                "bottom-right add corner clamps to last cell",
                end_scroll,
                470.0,
                52.0 + 510.0,
                Some(("r1999", "c2")),
            ),
        ] {
            let indexed_scene = OverlayScene {
                snapshot: &snapshot,
                surface_ref_owner: None,
                layout: &indexed_layout,
                geometry: PageGeometry {
                    viewport_width: 1280.0,
                    side_padding: 76.0,
                    column_x: 100.0,
                    column_width: 752.0,
                },
                window: (1280.0, 800.0),
                pane_origin: point(px(0.0), px(0.0)),
                bottom_inset: 0.0,
                bottom_toolbar_inset: 0.0,
                scroll_y,
                direction: Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                is_touch: false,
                focused_code_block: None,
                selected_code_block: None,
                selected_image_block: None,
                can_download_blobs: false,
                can_reload_attachment: false,
                selected_attachment_block: None,
                selected_bookmark_block: None,
                selected_embed_block: None,
                selected_callout_block: None,
                selected_latex_block: None,
                selection: None,
                selection_inside_callout: false,
                screen_transform: None,
                suppress_floating_format_buttons: false,
                page_readonly: false,
                local_collapsed: &local_collapsed,
                topbar_height: 52.0,
                audio_ui: None,
            };
            let mut full_scene = indexed_scene.clone();
            full_scene.layout = &full_scan_layout;
            let mut indexed_overlays = Overlays::default();
            let mut full_overlays = Overlays::default();
            let indexed_redraw =
                indexed_overlays.sync_hover_affordances(&indexed_scene, x, y, 10.0);
            let full_redraw = full_overlays.sync_hover_affordances(&full_scene, x, y, 10.0);
            assert_eq!(indexed_redraw, full_redraw, "{label}: redraw");
            assert_eq!(
                indexed_overlays.table_hover, full_overlays.table_hover,
                "{label}: hover state"
            );
            assert_eq!(
                (
                    indexed_overlays.table_hover.row_id.as_deref(),
                    indexed_overlays.table_hover.column_id.as_deref(),
                ),
                (expected_cell.map(|(r, _)| r), expected_cell.map(|(_, c)| c)),
                "{label}: expected cell"
            );
        }
    }
}
