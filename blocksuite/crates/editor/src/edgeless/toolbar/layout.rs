//! Single-source geometry for the `0.27.5` `64px` Edgeless creation toolbar and zoom bar.

use ui::Direction;

use super::{
    FlowRect, ZOOM_BAR_MARGIN,
    zoom_bar::{zoom_bar_height, zoom_bar_width},
    zoom_ruler::RULER_BOTTOM,
};

pub(super) const TOOLBAR_HEIGHT: f32 = 64.0;
pub(super) const TOOLBAR_PADDING_X: f32 = 12.0;
pub(super) const TOOLBAR_BORDER_X: f32 = 2.0;
pub(super) const TOOLBAR_BOTTOM_MARGIN: f32 = 16.0;
pub(super) const TOOLBAR_RADIUS: f32 = 16.0;
pub(super) const QUICK_TOOL_SIZE: f32 = 36.0;
pub(super) const QUICK_TOOLS_GAP: f32 = 10.0;
pub(super) const QUICK_TOOL_MORE_SIZE: f32 = 24.0;
pub(super) const QUICK_TOOL_COUNT: usize = 4;
pub(super) const DIVIDER_WIDTH: f32 = 8.0;
pub(super) const DIVIDER_SPACE: f32 = 8.0;
pub(super) const SENIOR_TOOL_WIDTH: f32 = 96.0;
pub(super) const SENIOR_TOOL_NAV_SIZE: f32 = 24.0;
pub(super) const SENIOR_TOOL_COUNT: usize = 4;
pub(super) const SAFE_AREA_WIDTH: f32 = 64.0;

pub(crate) const BAR_INNER_INSET: f32 = 4.0;
pub(crate) const BAR_PAD: f32 = BAR_INNER_INSET - 1.0;
pub(crate) const BAR_RADIUS: f32 = 8.0;
pub(crate) const BTN_SIZE: f32 = 28.0;
pub(crate) const BTN_RADIUS: f32 = 4.0;
pub(crate) const BTN_GAP: f32 = 2.0;

/// Full width of all 4 quick tools (`4 * 36 + 3 * 10 = 174`).
const QUICK_TOOLS_WIDTH_TOTAL: f32 =
    QUICK_TOOL_COUNT as f32 * (QUICK_TOOL_SIZE + QUICK_TOOLS_GAP) - QUICK_TOOLS_GAP;
/// Full width of all 4 real senior tools (`4 * 96 = 384`).
const SENIOR_TOOLS_WIDTH_TOTAL: f32 = SENIOR_TOOL_COUNT as f32 * SENIOR_TOOL_WIDTH;
/// Horizontal padding + divider (`12 * 2 + 8 + 8 * 2 = 48`).
const SPACE_WIDTH_TOTAL: f32 = DIVIDER_WIDTH + DIVIDER_SPACE * 2.0 + TOOLBAR_PADDING_X * 2.0;
/// Inner gap beside `24px` nav/more hit targets (`4px` + `4px` built-in icon inset = `8px` visual).
pub(super) const NAV_GAP: f32 = 4.0;
/// Both senior pagination arrows + their inner margins (`(24 + 4) * 2 = 56`, exact JS parity).
const SENIOR_NAV_WIDTH_FULL: f32 = (SENIOR_TOOL_NAV_SIZE + NAV_GAP) * 2.0;

/// Computed single-row geometry of `chrome.edgeless_toolbar`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ToolbarLayout {
    pub(super) left: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) padding_x: f32,
    pub(super) quick_gap: f32,
    pub(super) divider_space: f32,
    pub(super) visible_quick: usize,
    pub(super) dense_quick: bool,
    pub(super) visible_senior: usize,
    pub(super) dense_senior: bool,
    pub(super) show_senior_nav: bool,
    pub(super) senior_slot_width: f32,
}

impl ToolbarLayout {
    /// Compute the JS `0.27.5` single-row layout for `viewport_width`, compressing gracefully
    /// for narrow split panes (`226-260px`) and extreme test widths (`160-180px`) without
    /// ever wrapping to a second row or overflowing the pane bounds.
    #[cfg(test)]
    pub(super) fn for_viewport(viewport_width: f32) -> Self {
        Self::for_viewport_with_extra_quick(viewport_width, 0)
    }

    /// Compute the JS `0.27.5` single-row layout for `viewport_width` with `extra_quick`
    /// additional quick-tool buttons appended after `Link`. When `extra_quick == 0`, this is
    /// bit-for-bit identical to [`Self::for_viewport`].
    pub(super) fn for_viewport_with_extra_quick(viewport_width: f32, extra_quick: usize) -> Self {
        let total_quick = QUICK_TOOL_COUNT + extra_quick;
        let quick_tools_width_total = if extra_quick == 0 {
            QUICK_TOOLS_WIDTH_TOTAL
        } else {
            total_quick as f32 * (QUICK_TOOL_SIZE + QUICK_TOOLS_GAP) - QUICK_TOOLS_GAP
        };
        let available = viewport_width - 2.0 * SAFE_AREA_WIDTH;
        let dense_senior =
            available - quick_tools_width_total - SPACE_WIDTH_TOTAL < SENIOR_TOOLS_WIDTH_TOTAL;
        let senior_nav_w = if dense_senior {
            SENIOR_NAV_WIDTH_FULL
        } else {
            0.0
        };
        let dense_quick = available - senior_nav_w - SENIOR_TOOL_WIDTH - 2.0 * TOOLBAR_PADDING_X
            < quick_tools_width_total;

        let visible_senior = if dense_quick {
            1
        } else if !dense_senior {
            SENIOR_TOOL_COUNT
        } else {
            let senior_avail = available - quick_tools_width_total - SPACE_WIDTH_TOTAL;
            (((senior_avail - SENIOR_NAV_WIDTH_FULL) / SENIOR_TOOL_WIDTH).floor() as usize)
                .clamp(1, SENIOR_TOOL_COUNT)
        };

        let visible_quick = if !dense_quick {
            total_quick
        } else {
            let quick_avail = available - senior_nav_w - SPACE_WIDTH_TOTAL - SENIOR_TOOL_WIDTH;
            (((quick_avail - QUICK_TOOL_MORE_SIZE - NAV_GAP) / (QUICK_TOOL_SIZE + QUICK_TOOLS_GAP))
                .floor() as usize)
                .clamp(1, total_quick - 1)
        };

        let mut padding_x = TOOLBAR_PADDING_X;
        let mut quick_gap = QUICK_TOOLS_GAP;
        let mut divider_space = DIVIDER_SPACE;
        let mut show_senior_nav = dense_senior;
        let mut senior_slot_width = SENIOR_TOOL_WIDTH;
        let mut visible_quick = visible_quick;
        let mut dense_quick = dense_quick;

        let calc_width = |px_x: f32,
                          q_gap: f32,
                          d_space: f32,
                          vis_q: usize,
                          d_q: bool,
                          vis_s: usize,
                          s_nav: bool,
                          s_w: f32|
         -> f32 {
            let nav_gap = d_space.min(NAV_GAP);
            let quick_w = vis_q as f32 * QUICK_TOOL_SIZE
                + vis_q.saturating_sub(1) as f32 * q_gap
                + if d_q {
                    QUICK_TOOL_MORE_SIZE + nav_gap
                } else {
                    0.0
                };
            let divider_w = DIVIDER_WIDTH + 2.0 * d_space;
            let nav_w = if s_nav {
                2.0 * (SENIOR_TOOL_NAV_SIZE + nav_gap)
            } else {
                0.0
            };
            let senior_w = vis_s as f32 * s_w;
            2.0 * px_x + TOOLBAR_BORDER_X + quick_w + divider_w + nav_w + senior_w
        };

        let mut width = calc_width(
            padding_x,
            quick_gap,
            divider_space,
            visible_quick,
            dense_quick,
            visible_senior,
            show_senior_nav,
            senior_slot_width,
        );

        let outer_margin = if viewport_width <= 170.0 { 4.0 } else { 8.0 };
        let max_width = (viewport_width - 2.0 * outer_margin).max(120.0);

        // Narrow split-pane compression (`226-260px` and down to `160px`): never clip or wrap.
        if width > max_width {
            padding_x = 6.0;
            quick_gap = 4.0;
            divider_space = 4.0;
            dense_quick = true;
            visible_quick = visible_quick.min(1);
            width = calc_width(
                padding_x,
                quick_gap,
                divider_space,
                visible_quick,
                dense_quick,
                visible_senior,
                show_senior_nav,
                senior_slot_width,
            );
        }
        if width > max_width && show_senior_nav {
            // Move senior pagination items into the `More` menu so the bar stays single-row.
            show_senior_nav = false;
            width = calc_width(
                padding_x,
                quick_gap,
                divider_space,
                visible_quick,
                dense_quick,
                visible_senior,
                show_senior_nav,
                senior_slot_width,
            );
        }
        if width > max_width {
            let fixed = calc_width(
                padding_x,
                quick_gap,
                divider_space,
                visible_quick,
                dense_quick,
                0,
                show_senior_nav,
                0.0,
            );
            senior_slot_width = ((max_width - fixed) / visible_senior as f32).clamp(48.0, 96.0);
            width = calc_width(
                padding_x,
                quick_gap,
                divider_space,
                visible_quick,
                dense_quick,
                visible_senior,
                show_senior_nav,
                senior_slot_width,
            );
        }

        let left = ((viewport_width - width) * 0.5).round().max(outer_margin);

        Self {
            left,
            width,
            height: TOOLBAR_HEIGHT,
            padding_x,
            quick_gap,
            divider_space,
            visible_quick,
            dense_quick,
            visible_senior,
            dense_senior,
            show_senior_nav,
            senior_slot_width,
        }
    }

    /// True when the `More` button should be shown (either quick tools overflow or senior nav
    /// arrows were folded on an ultra-narrow pane).
    pub(super) fn shows_more_button(&self) -> bool {
        self.dense_quick || (self.dense_senior && !self.show_senior_nav)
    }
}

/// Per-view transient state for the `0.27.5` Edgeless toolbar: default tool memory (`Select`/`Hand`),
/// senior pagination index, and mutually-exclusive `More` / `Frame` menus.
pub(super) struct ToolbarChromeState {
    pub(super) last_default_tool: super::EdgelessTool,
    pub(super) scroll_senior_index: usize,
    pub(super) quick_more_open: bool,
    pub(super) frame_menu_open: bool,
    pub(super) hovered_tool: Option<super::presets::ChromeHoverTarget>,
}

impl Default for ToolbarChromeState {
    fn default() -> Self {
        Self {
            last_default_tool: super::EdgelessTool::Select,
            scroll_senior_index: 0,
            quick_more_open: false,
            frame_menu_open: false,
            hovered_tool: None,
        }
    }
}

impl ToolbarChromeState {
    pub(super) fn set_hover(
        &mut self,
        target: super::presets::ChromeHoverTarget,
        hovered: bool,
    ) -> bool {
        if hovered {
            self.hovered_tool.replace(target) != Some(target)
        } else if self.hovered_tool == Some(target) {
            self.hovered_tool = None;
            true
        } else {
            false
        }
    }

    pub(super) fn toggle_quick_more(&mut self) {
        self.quick_more_open = !self.quick_more_open;
        if self.quick_more_open {
            self.frame_menu_open = false;
        }
    }

    pub(super) fn toggle_frame_menu(&mut self) {
        self.frame_menu_open = !self.frame_menu_open;
        if self.frame_menu_open {
            self.quick_more_open = false;
        }
    }

    pub(super) fn scroll_senior_prev(&mut self, step: usize) -> bool {
        let next = self.scroll_senior_index.saturating_sub(step.max(1));
        let changed = next != self.scroll_senior_index;
        self.scroll_senior_index = next;
        changed
    }

    pub(super) fn scroll_senior_next(&mut self, step: usize, max_index: usize) -> bool {
        let next = (self.scroll_senior_index + step.max(1)).min(max_index);
        let changed = next != self.scroll_senior_index;
        self.scroll_senior_index = next;
        changed
    }

    pub(super) fn close_transient_menus(&mut self) -> bool {
        let was_open = self.quick_more_open || self.frame_menu_open;
        self.quick_more_open = false;
        self.frame_menu_open = false;
        was_open
    }

    pub(super) fn sync_layout(&mut self, layout: &ToolbarLayout) {
        if !layout.dense_senior {
            self.scroll_senior_index = 0;
        } else {
            let max_index = SENIOR_TOOL_COUNT.saturating_sub(layout.visible_senior);
            self.scroll_senior_index = self.scroll_senior_index.min(max_index);
        }
        if !layout.shows_more_button() {
            self.quick_more_open = false;
        }
        if layout.visible_quick <= 1 {
            self.frame_menu_open = false;
        }
    }

    pub(super) fn sync_tool(
        &mut self,
        prev: Option<super::EdgelessTool>,
        tool: super::EdgelessTool,
    ) {
        if matches!(
            tool,
            super::EdgelessTool::Select | super::EdgelessTool::Hand
        ) {
            self.last_default_tool = tool;
        }
        if prev.is_some_and(|p| p != tool) {
            self.quick_more_open = false;
            if tool != super::EdgelessTool::Frame {
                self.frame_menu_open = false;
            }
        }
    }

    pub(super) fn has_open_menu(&self) -> bool {
        self.quick_more_open || self.frame_menu_open
    }
}

/// Close any open transient edgeless toolbar menu (`quick_more_menu`, `frame_menu`) for `V`.
pub fn dismiss_edgeless_toolbar_menus<V: 'static>(cx: &mut ui::Context<V>) -> bool {
    if !cx.has_global::<super::motion::ChromeMotionRegistry>() {
        return false;
    }
    let view_id = cx.entity_id();
    let Some(state) = cx
        .global::<super::motion::ChromeMotionRegistry>()
        .0
        .iter()
        .find(|(id, _)| *id == view_id)
        .map(|(_, s)| s.clone())
    else {
        return false;
    };
    state.update(cx, |s, cx| {
        let closed = s.chrome.close_transient_menus();
        if closed {
            cx.notify();
        }
        closed
    })
}

/// Clamped start inset for the zoom bar: preserves `safe_start` whenever the bar fits within
/// `viewport_width` by shrinking only the outer margin, and centers only when `safe_start + zoom_w`
/// itself exceeds the viewport.
pub(super) fn zoom_bar_start_inset(viewport_width: f32, touch_mode: bool, safe_start: f32) -> f32 {
    let zoom_w = zoom_bar_width(touch_mode);
    let safe = safe_start.max(0.0);
    if safe + zoom_w <= viewport_width {
        (viewport_width - zoom_w - ZOOM_BAR_MARGIN).clamp(safe, safe + ZOOM_BAR_MARGIN)
    } else {
        ((viewport_width - zoom_w).max(0.0) * 0.5).floor()
    }
}

pub(super) fn zoom_bar_overlaps_toolbar(
    layout: &ToolbarLayout,
    viewport_width: f32,
    touch_mode: bool,
    safe_start: f32,
    direction: Direction,
) -> bool {
    let zoom_w = zoom_bar_width(touch_mode);
    let start = zoom_bar_start_inset(viewport_width, touch_mode, safe_start);
    let (zoom_left, zoom_right) = match direction {
        Direction::Ltr => (start, start + zoom_w),
        Direction::Rtl => (viewport_width - start - zoom_w, viewport_width - start),
    };
    let bar_left = layout.left;
    let bar_right = layout.left + layout.width;
    zoom_right + 8.0 > bar_left && zoom_left < bar_right + 8.0
}

pub(super) fn zoom_bar_bottom(
    layout: &ToolbarLayout,
    viewport_width: f32,
    touch_mode: bool,
    toolbar_visible: bool,
    safe_start: f32,
    safe_bottom: f32,
    direction: Direction,
) -> f32 {
    let margin = if toolbar_visible
        && zoom_bar_overlaps_toolbar(layout, viewport_width, touch_mode, safe_start, direction)
    {
        TOOLBAR_BOTTOM_MARGIN + layout.height + 8.0
    } else if touch_mode {
        RULER_BOTTOM
    } else {
        ZOOM_BAR_MARGIN
    };
    margin + safe_bottom.max(0.0)
}

/// Bottom coordinate for secondary panels (`level='second'`) above the creation toolbar.
pub(super) fn secondary_panel_bottom(
    layout: &ToolbarLayout,
    viewport_width: f32,
    touch_mode: bool,
    safe_start: f32,
    safe_bottom: f32,
    direction: Direction,
) -> f32 {
    let safe_b = safe_bottom.max(0.0);
    let base = TOOLBAR_BOTTOM_MARGIN + safe_b + layout.height + 8.0;
    if zoom_bar_overlaps_toolbar(layout, viewport_width, touch_mode, safe_start, direction) {
        base + zoom_bar_height(touch_mode) + 8.0
    } else {
        base
    }
}

/// Canvas-local bounds of the creation bar and zoom bar, in bottom-to-top order when stacked.
pub fn edgeless_bottom_bar_bounds(
    viewport_width: f32,
    viewport_height: f32,
    creation_visible: bool,
    touch_mode: bool,
    direction: Direction,
    safe_area: ui::Edges<ui::Pixels>,
) -> [Option<FlowRect>; 2] {
    edgeless_bottom_bar_bounds_with_extra_quick(
        viewport_width,
        viewport_height,
        creation_visible,
        touch_mode,
        direction,
        safe_area,
        0,
    )
}

/// Canvas-local bounds of the creation bar and zoom bar accounting for `extra_quick`
/// host-contributed quick-tool buttons appended after `Link`.
pub fn edgeless_bottom_bar_bounds_with_extra_quick(
    viewport_width: f32,
    viewport_height: f32,
    creation_visible: bool,
    touch_mode: bool,
    direction: Direction,
    safe_area: ui::Edges<ui::Pixels>,
    extra_quick: usize,
) -> [Option<FlowRect>; 2] {
    let layout = ToolbarLayout::for_viewport_with_extra_quick(viewport_width, extra_quick);
    let safe_start = f32::from(match direction {
        Direction::Ltr => safe_area.left,
        Direction::Rtl => safe_area.right,
    })
    .max(0.0);
    let safe_bottom = f32::from(safe_area.bottom).max(0.0);
    let zoom_width = zoom_bar_width(touch_mode);
    let zoom_height = zoom_bar_height(touch_mode);
    let zoom_start = zoom_bar_start_inset(viewport_width, touch_mode, safe_start);
    let zoom_left = match direction {
        Direction::Ltr => zoom_start,
        Direction::Rtl => viewport_width - zoom_start - zoom_width,
    };
    let zoom_bottom = zoom_bar_bottom(
        &layout,
        viewport_width,
        touch_mode,
        creation_visible,
        safe_start,
        safe_bottom,
        direction,
    );
    let bar_bottom = TOOLBAR_BOTTOM_MARGIN + safe_bottom;
    [
        creation_visible.then_some(FlowRect::new(
            layout.left,
            viewport_height - bar_bottom - layout.height,
            layout.width,
            layout.height,
        )),
        Some(FlowRect::new(
            zoom_left,
            viewport_height - zoom_bottom - zoom_height,
            zoom_width,
            zoom_height,
        )),
    ]
}
