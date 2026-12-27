use crate::block_flow::FlowRect;

use super::helpers::place_touch_docked_toolbar;
use super::*;

pub(super) struct SurfaceRefLayout {
    pub(super) btn: f32,
    pub(super) group_gap: f32,
    pub(super) sep_w: f32,
    pub(super) open_w: f32,
    pub(super) height: f32,
    pub(super) action_inner_w: f32,
    pub(super) show_title: bool,
    pub(super) title_max_w: f32,
    pub(super) touch_title_w: f32,
    pub(super) target_groups: usize,
    pub(super) inner_w: f32,
    pub(super) rect: FlowRect,
    pub(super) strip_vis_w: f32,
    pub(super) actions_rect: FlowRect,
}

pub(super) fn compute_surface_ref_layout(
    scene: &OverlayScene<'_>,
    block_world: FlowRect,
    target: Option<&(&'static str, String)>,
    vp: FlowRect,
    touch: bool,
    desktop_open_menu: bool,
) -> Option<SurfaceRefLayout> {
    let btn = if touch { 44.0 } else { TOOLBAR_CHROME_BTN };
    let group_gap = if touch || vp.w < 460.0 {
        2.0
    } else {
        TOOLBAR_CHROME_GAP
    };
    let sep_w = TOOLBAR_SEP_SLOT;

    let open_w = match (target, touch, desktop_open_menu) {
        (None, _, _) => 0.0,
        (Some(_), true, _) => OpenTarget::Edgeless.button_width(),
        (Some(_), false, true) => INNER_OPEN_MENU_W,
        (Some(_), false, false) => INNER_BTN_H,
    };
    let block_screen = scene.world_to_screen(&block_world);
    let chrome_x = if touch {
        2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER)
    } else {
        0.0
    };
    let pinned = if touch {
        btn + sep_w + 2.0 * group_gap
    } else {
        INNER_BTN_H + INNER_BTN_GAP
    };
    let height = if touch {
        btn.max(TOOLBAR_CHROME_HEIGHT) + 2.0 * TOOLBAR_CHROME_BORDER
    } else {
        INNER_BTN_H
    };

    // Action cluster on desktop holds Open (when live), Copy, Caption, and More as flat
    // individual 24px chips (`gap = 4`, no outer pill or vertical separators).
    let action_groups = if target.is_some() { 3usize } else { 2 };
    let action_items_w = open_w + 2.0 * btn;
    let action_inner_w = if touch {
        action_items_w
            + (action_groups - 1) as f32 * sep_w
            + (2 * action_groups - 2) as f32 * group_gap
    } else {
        action_items_w + (action_groups - 1) as f32 * INNER_BTN_GAP
    };
    let action_pill_w = (action_inner_w + pinned + chrome_x).round();

    let vp_left = vp.x + POPOVER_EDGE_MARGIN;
    let vp_right = vp.right() - POPOVER_EDGE_MARGIN;
    let vp_top = vp.y + POPOVER_EDGE_MARGIN;
    let vp_bottom = vp.bottom() - POPOVER_EDGE_MARGIN;

    let bar_x = (block_screen.x + INNER_INSET)
        .clamp(vp_left, vp_right.max(vp_left))
        .round();
    let desktop_bar_w = ((block_screen.right() - INNER_INSET).min(vp_right) - bar_x)
        .max(1.0)
        .round();
    let avail_title_w = (desktop_bar_w - action_pill_w - INNER_INSET).floor();
    let show_title = target.is_some() && (touch || avail_title_w >= TITLE_MIN_PILL_W);
    let title_max_w = if touch {
        TITLE_MAX_W_TOUCH
    } else {
        avail_title_w.max(TITLE_MIN_PILL_W)
    };
    let touch_title_w = if show_title && touch {
        target.map_or(0.0, |(_, title)| {
            let max_text_w =
                (TITLE_MAX_W_TOUCH - 2.0 * TITLE_PAD_X - TITLE_ICON - TITLE_GAP).max(0.0);
            let est_text_w: f32 = title
                .chars()
                .map(|ch| if ch.is_ascii() { 7.8 } else { 12.5 })
                .sum::<f32>()
                + 4.0;
            let text_w = if title.is_empty() || max_text_w <= 0.0 {
                0.0
            } else {
                TITLE_GAP + est_text_w.min(max_text_w)
            };
            (2.0 * TITLE_PAD_X + TITLE_ICON + text_w).round()
        })
    } else {
        0.0
    };
    // Title and Open when the element exists, Copy, Caption, then the pinned More button.
    let target_groups = if target.is_some() { 2usize } else { 0 };
    let items_total = touch_title_w + open_w + 2.0 * btn;
    let groups_n = target_groups + 2;
    let inner_w =
        items_total + (groups_n - 1) as f32 * sep_w + (2 * groups_n - 2) as f32 * group_gap;
    let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
    let width = if touch {
        (inner_w + pinned + chrome_x).min(max_w).round()
    } else {
        desktop_bar_w
    };
    let rect = if touch {
        place_touch_docked_toolbar(vp, width, height)
    } else {
        let max_y = (vp_bottom - height).max(vp_top);
        let bar_y = if block_screen.h >= height + 2.0 * INNER_INSET {
            let y = (block_screen.y + INNER_INSET).max(vp_top).round();
            if y + height + INNER_INSET > block_screen.bottom().min(vp.bottom()) {
                return None;
            }
            y
        } else if block_screen.h >= height + 4.0 {
            (block_screen.y + ((block_screen.h - height) * 0.5).max(2.0))
                .clamp(vp_top, max_y)
                .round()
        } else {
            (block_screen.y - height - INNER_INSET)
                .clamp(vp_top, max_y)
                .round()
        };
        FlowRect::new(bar_x, bar_y, width, height)
    };

    let pill_max_w = if show_title && !touch {
        (width - TITLE_MIN_PILL_W - INNER_INSET).max(1.0)
    } else {
        width
    };
    let strip_vis_w = if touch {
        (width - chrome_x - pinned).max(1.0).min(inner_w)
    } else {
        (pill_max_w - chrome_x - pinned)
            .max(1.0)
            .min(action_inner_w)
    };
    let actual_actions_w = (strip_vis_w + pinned + chrome_x).round();
    let actions_x = if touch || scene.direction.is_rtl() {
        rect.x
    } else {
        (rect.right() - actual_actions_w).round()
    };
    let actions_rect = if touch {
        rect
    } else {
        FlowRect::new(actions_x, rect.y, actual_actions_w, height)
    };

    Some(SurfaceRefLayout {
        btn,
        group_gap,
        sep_w,
        open_w,
        height,
        action_inner_w,
        show_title,
        title_max_w,
        touch_title_w,
        target_groups,
        inner_w,
        rect,
        strip_vis_w,
        actions_rect,
    })
}
