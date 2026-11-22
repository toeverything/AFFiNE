//! Deterministic scheduler-clock hover controller (`500 ms` enter, `250 ms` leave, safe bridge)
//! and Page-mode hover affordance tracking for Image inner toolbars and Simple Tables.

use super::{HOVER_ENTER_DELAY_MS, HOVER_LEAVE_DELAY_MS};
use crate::{
    block_flow::{FlowBlock, FlowKind, FlowRect, FormFactor},
    overlays::{OverlayScene, Overlays, TableAddDragKind, TableHoverState},
};

struct TableAddZones {
    left: f32,
    right: f32,
    bottom: f32,
    vis_top: f32,
    vis_bottom: f32,
    right_fits: bool,
    bottom_fits: bool,
}

fn table_add_zones(
    block: &FlowBlock,
    scroll_x: f32,
    scene: &OverlayScene<'_>,
) -> Option<TableAddZones> {
    let (min_x, min_y, max_r, max_b) = block.body.table_cells.iter().fold(
        (f32::INFINITY, f32::INFINITY, 0.0_f32, 0.0_f32),
        |(lx, ty, mr, mb), c| {
            (
                lx.min(c.rect.x),
                ty.min(c.rect.y),
                mr.max(c.rect.right()),
                mb.max(c.rect.bottom()),
            )
        },
    );
    if !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }
    let viewport_width = scene.window.0;
    let viewport_height = (scene.window.1 - scene.topbar_height).max(0.0);
    let table_screen_left = (scene.geometry.column_x + block.x + min_x - scroll_x).round();
    let table_screen_right = (scene.geometry.column_x + block.x + max_r - scroll_x)
        .min(scene.geometry.column_x + block.x + block.body.width)
        .round();
    let table_screen_top = (block.y + min_y - scene.scroll_y).round();
    let table_screen_bottom = (block.y + max_b - scene.scroll_y).round();
    if table_screen_bottom < 0.0 || table_screen_top > viewport_height {
        return None;
    }
    Some(TableAddZones {
        left: table_screen_left,
        right: table_screen_right,
        bottom: table_screen_bottom,
        vis_top: table_screen_top.max(0.0).ceil(),
        vis_bottom: table_screen_bottom.min(viewport_height).floor(),
        right_fits: table_screen_right + 18.0 <= viewport_width,
        bottom_fits: table_screen_bottom + 18.0 <= viewport_height,
    })
}

impl TableAddZones {
    fn at(&self, (x, y): (f32, f32)) -> Option<TableAddDragKind> {
        let near_right = (self.right - 12.0..=self.right + 20.0).contains(&x);
        let near_bottom = (self.bottom - 12.0..=self.bottom + 20.0).contains(&y);
        match (near_right, near_bottom) {
            (true, true) if self.right_fits && self.bottom_fits => Some(TableAddDragKind::Both),
            (true, false)
                if self.vis_bottom > self.vis_top
                    && (self.vis_top..=self.vis_bottom).contains(&y)
                    && self.right_fits =>
            {
                Some(TableAddDragKind::Column)
            }
            (false, true)
                if self.right > self.left
                    && (self.left..=self.right).contains(&x)
                    && self.bottom_fits =>
            {
                Some(TableAddDragKind::Row)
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
        if !is_desktop || scene.page_readonly {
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
        let on_img_bar = self.image_toolbar_rect.is_some_and(|r| r.contains(x, y))
            || self.image_submenu_rect.is_some_and(|r| r.contains(x, y));
        if on_img_bar {
            changed |= self.image_hover.keep_open();
        } else {
            let (wx, wy) = scene.screen_to_world(x, y);
            let hit_img = scene.layout.blocks.iter().find_map(|b| {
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
            let (wx, wy) = scene.screen_to_world(x, y);
            let pointer = (x, y - scene.topbar_height);
            let hit_table = scene.layout.blocks.iter().find_map(|b| {
                if b.body.kind != FlowKind::Table {
                    return None;
                }
                let r = b.rect();
                let expanded = FlowRect::new(r.x - 24.0, r.y - 22.0, r.w + 48.0, r.h + 44.0);
                if !expanded.contains(wx, wy) {
                    return None;
                }
                let scroll_x = self.code_scroll_x(&b.block_id);
                let lx = wx - b.x + scroll_x;
                let ly = wy - b.y;
                let cell = b
                    .body
                    .table_cells
                    .iter()
                    .find(|c| c.rect.contains(lx, ly))
                    .or_else(|| {
                        b.body.table_cells.iter().min_by(|a, c| {
                            let da = (a.rect.x + a.rect.w * 0.5 - lx)
                                .hypot(a.rect.y + a.rect.h * 0.5 - ly);
                            let dc = (c.rect.x + c.rect.w * 0.5 - lx)
                                .hypot(c.rect.y + c.rect.h * 0.5 - ly);
                            da.total_cmp(&dc)
                        })
                    });
                let zones = table_add_zones(b, scroll_x, scene);
                let new_zone = zones.as_ref().and_then(|zones| zones.at(pointer));
                let prev_zone = if self.table_hover.block_id.as_deref() == Some(b.block_id.as_str())
                {
                    self.table_hover
                        .pointer
                        .and_then(|prev| zones.as_ref()?.at(prev))
                } else {
                    None
                };
                Some((
                    b.block_id.clone(),
                    cell.map(|c| c.row_id.clone()),
                    cell.map(|c| c.column_id.clone()),
                    new_zone != prev_zone,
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

    #[test]
    fn table_hover_center_moves_do_not_trigger_redraw_and_edge_zone_transitions_do() {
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
        ];
        let layout = FlowLayout {
            blocks: vec![FlowBlock {
                block_id: "tbl-1".into(),
                is_title_block: false,
                x: 0.0,
                y: 100.0,
                has_gutter_chevron: false,
                body: Rc::new(body),
            }],
            width: 752.0,
            height: 400.0,
            direction: Direction::Ltr,
            stats: FlowStats::default(),
        };
        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: Vec::new(),
        };
        let local_collapsed = BTreeSet::new();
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
            scroll_y: 0.0,
            direction: Direction::Ltr,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_image_block: None,
            can_download_blobs: false,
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
        };
        let mut overlays = Overlays::default();
        use TableAddDragKind::{Both, Column, Row};

        let zones = table_add_zones(&layout.blocks[0], 0.0, &scene).expect("table bounds");
        for (x, y, zone, redraw) in [
            (200.0, 180.0, None, true),
            (201.0, 180.0, None, false),
            (215.0, 180.0, None, false),
            (295.0, 180.0, Some(Column), true),
            (298.0, 182.0, Some(Column), false),
            (298.0, 270.0, Some(Both), true),
            (296.0, 271.0, Some(Both), false),
            (200.0, 270.0, Some(Row), true),
            (205.0, 271.0, Some(Row), false),
            (200.0, 250.0, None, true),
            (205.0, 249.0, None, false),
        ] {
            assert_eq!(
                zones.at((x, y - scene.topbar_height)),
                zone,
                "at ({x}, {y})"
            );
            assert_eq!(
                overlays.sync_hover_affordances(&scene, x, y, 100.0),
                redraw,
                "at ({x}, {y})",
            );
        }
        assert!(overlays.sync_hover_affordances(&scene, 700.0, 500.0, 120.0));
        assert_eq!(overlays.table_hover.block_id, None);
        assert_eq!(overlays.table_hover.row_id, None);
        assert_eq!(overlays.table_hover.column_id, None);
        assert_eq!(overlays.table_hover.pointer, None);
        assert!(!overlays.sync_hover_affordances(&scene, 701.0, 500.0, 130.0));
    }
}
