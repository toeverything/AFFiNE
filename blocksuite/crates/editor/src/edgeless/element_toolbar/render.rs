//! Floating 36 px Edgeless `Element Toolbar` anchored `top-start` above the selected rotated AABB
//! (flipping below while clearing south quick-connect arrows, or centered `top` when locked).

use blocksuite_playground_doc::read::PageSnapshot;
use ui::{AnyElement, Context, Window, div, point, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, PlaygroundTheme},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, EdgelessElementAction,
    EdgelessElementToolbarHost, EdgelessMoreDocActions, ElementColorSlot, ElementSubMenu,
    SpatialItemKind,
    bar_items::append_per_type_items,
    color_popover::build_color_picker_pill,
    popovers::{build_sub_menu_pill, place_toolbar_rect},
    summarize_element_toolbar,
    widgets::{
        BAR_GAP, BAR_HEIGHT, BAR_PAD_X, BAR_RADIUS, BTN_SIZE, SEP_W, custom_icon_btn,
        icon_action_btn, isolate_floating_chrome, more_vertical_glyph, text_action_btn,
        toolbar_chrome_tokens, toolbar_separator,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarTrigger {
    SubMenu(ElementSubMenu),
    Color(ElementColorSlot),
}

struct ToolbarItem {
    rect: FlowRect,
    trigger: Option<ToolbarTrigger>,
    element: AnyElement,
}

pub(super) struct ToolbarRow {
    width: f32,
    gap: f32,
    items: Vec<ToolbarItem>,
}

impl ToolbarRow {
    fn add(&mut self, width: f32, trigger: Option<ToolbarTrigger>, element: impl IntoElement) {
        let left = if self.items.is_empty() {
            0.0
        } else {
            self.width + self.gap
        };
        self.width = left + width;
        self.items.push(ToolbarItem {
            rect: FlowRect::new(left, 0.0, width, BAR_HEIGHT),
            trigger,
            element: element.into_any_element(),
        });
    }

    pub(super) fn push(&mut self, width: f32, element: impl IntoElement) {
        self.add(width, None, element);
    }

    pub(super) fn submenu(&mut self, menu: ElementSubMenu, width: f32, element: impl IntoElement) {
        self.add(width, Some(ToolbarTrigger::SubMenu(menu)), element);
    }

    pub(super) fn color(&mut self, slot: ElementColorSlot, width: f32, element: impl IntoElement) {
        self.add(width, Some(ToolbarTrigger::Color(slot)), element);
    }
}

/// Build the floating Edgeless `Element Toolbar` and return `(element, hitboxes)` so the canvas
/// can isolate hover cursor and wheel/pointer events over the toolbar and any open sub-popover.
#[allow(clippy::too_many_arguments)]
pub fn build_edgeless_element_toolbar<V: EdgelessElementToolbarHost>(
    snapshot: &PageSnapshot,
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    open_color_picker: Option<ElementColorSlot>,
    palette: &Palette,
    theme: PlaygroundTheme,
    can_download_blob: impl Fn(&str) -> bool,
    more_doc_actions: EdgelessMoreDocActions,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<(AnyElement, Vec<FlowRect>)> {
    if authoring.inline_edit.is_some() || authoring.gesture.is_some() {
        return None;
    }
    let sel_box = authoring.selection_world_aabb()?;
    if !sel_box
        .intersects(camera.visible_world_bounds(ui::size(px(viewport_width), px(viewport_height))))
    {
        return None;
    }
    let summary =
        summarize_element_toolbar(snapshot, authoring, theme, palette, can_download_blob)?;
    let vp_origin = point(px(0.0), px(0.0));
    let tl = camera.world_to_screen(point(px(sel_box.x), px(sel_box.y)), vp_origin);
    let br = camera.world_to_screen(point(px(sel_box.right()), px(sel_box.bottom())), vp_origin);

    let single = authoring.single_selected();
    let has_quick_connect = !summary.is_locked
        && single.is_some_and(|s| s.kind == SpatialItemKind::Shape && !s.in_mindmap);
    let top_pad = if summary.is_locked {
        2.0
    } else if has_quick_connect {
        28.0
    } else if summary.has_frame_actions {
        30.0
    } else if summary.has_group_actions {
        22.0
    } else {
        2.0
    };
    let bottom_pad = if has_quick_connect { 38.0 } else { 0.0 };
    let anchor = FlowRect::new(
        f32::from(tl.x),
        f32::from(tl.y) - top_pad,
        (f32::from(br.x) - f32::from(tl.x)).max(2.0),
        (f32::from(br.y) - f32::from(tl.y)).max(2.0) + top_pad + bottom_pad,
    );

    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let open_sub = authoring.open_sub_menu;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);

    let show_tooltips = open_sub.is_none() && open_color_picker.is_none();

    if summary.is_locked {
        let bar_w = 132.0_f32;
        let placed = place_toolbar_rect(
            authoring,
            camera,
            vp_origin,
            anchor,
            (bar_w, BAR_HEIGHT),
            vp_rect,
            true,
        );
        let mut bar = isolate_floating_chrome(
            div()
                .absolute()
                .left(px(placed.rect.x))
                .top(px(placed.rect.y))
                .h(px(BAR_HEIGHT))
                .px(px(BAR_PAD_X))
                .rounded(px(BAR_RADIUS))
                .bg(panel_bg)
                .border(px(0.5))
                .border_color(border_col)
                .flex()
                .items_center(),
        )
        .snapshot(
            "chrome.edgeless_element_toolbar",
            Some(EDGELESS_VIEWPORT_ID),
        )
        .child(text_action_btn(
            "el-tb-unlock",
            "chrome.edgeless_element_toolbar.unlock",
            "Click to unlock",
            118.0,
            false,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::ToggleLock,
            cx,
        ));
        if !shadows.is_empty() {
            bar = bar.shadow(shadows.into());
        }
        return Some((
            div().size_full().child(bar).into_any_element(),
            vec![placed.rect],
        ));
    }

    let compact = viewport_width <= 560.0;
    let gap = if compact { 6.0 } else { BAR_GAP };
    let mut row = ToolbarRow {
        width: 0.0,
        gap,
        items: Vec::new(),
    };

    if summary.can_release_from_group {
        row.push(
            64.0,
            text_action_btn(
                "el-tb-release-group",
                "chrome.edgeless_element_toolbar.release_from_group",
                "Release",
                64.0,
                false,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ReleaseFromGroup,
                cx,
            ),
        );
    }
    if summary.can_wrap_frame {
        row.push(
            52.0,
            text_action_btn(
                "el-tb-wrap-frame",
                "chrome.edgeless_element_toolbar.frame",
                "Frame",
                52.0,
                false,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::WrapInFrame,
                cx,
            ),
        );
    }
    if summary.can_group {
        row.push(
            66.0,
            text_action_btn(
                "el-tb-group",
                "chrome.edgeless_element_toolbar.group",
                "Group",
                66.0,
                false,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::Group,
                cx,
            ),
        );
    }
    if summary.can_align {
        row.submenu(
            ElementSubMenu::Align,
            58.0,
            text_action_btn(
                "el-tb-align",
                "chrome.edgeless_element_toolbar.align",
                "Align",
                58.0,
                open_sub == Some(ElementSubMenu::Align),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::Align),
                cx,
            ),
        );
    }
    let start_width = row.width;
    let start_len = row.items.len();
    if start_len > 0 {
        row.push(SEP_W, toolbar_separator(border_col));
    }
    let type_start = row.items.len();
    append_per_type_items(
        &mut row,
        &summary,
        open_color_picker,
        open_sub,
        compact,
        palette,
        panel_bg,
        cx,
    );
    if row.items.len() == type_start {
        row.items.truncate(start_len);
        row.width = start_width;
    }
    if !row.items.is_empty() {
        row.push(SEP_W, toolbar_separator(border_col));
    }
    if summary.can_draw_connector {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-draw-connector",
                "chrome.edgeless_element_toolbar.draw_connector",
                "Draw connector",
                "ConnectorCIcon",
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::DrawConnector,
                cx,
            ),
        );
    }
    row.push(
        BTN_SIZE,
        icon_action_btn(
            "el-tb-lock",
            "chrome.edgeless_element_toolbar.lock",
            "Lock",
            "LockIcon",
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::ToggleLock,
            cx,
        ),
    );

    let more_width = gap * 2.0 + SEP_W + BTN_SIZE;
    let chrome_width = 2.0 * BAR_PAD_X + 1.0;
    let strip_width = row
        .width
        .min((viewport_width - 20.0 - chrome_width - more_width).max(0.0));
    let bar_width = strip_width + more_width + chrome_width;
    let placed = place_toolbar_rect(
        authoring,
        camera,
        vp_origin,
        anchor,
        (bar_width, BAR_HEIGHT),
        vp_rect,
        false,
    );
    let strip_x = placed.rect.x + 0.5 + BAR_PAD_X;
    let strip_y = placed.rect.y;
    let max_scroll = row.width - strip_width;
    let scroll = (max_scroll > 0.0).then(|| window.use_state(cx, |_, _| 0.0_f32));
    let scroll_offset = scroll
        .as_ref()
        .map_or(0.0, |position| position.read(cx).clamp(0.0, max_scroll));
    let visible =
        |rect: FlowRect| rect.x >= scroll_offset && rect.right() <= scroll_offset + strip_width;
    let active_trigger = open_color_picker.map(ToolbarTrigger::Color).or_else(|| {
        open_sub.map(|menu| {
            ToolbarTrigger::SubMenu(match menu {
                ElementSubMenu::NoteShadow => ElementSubMenu::NoteStyle,
                other => other,
            })
        })
    });
    let trigger_rect = row.items.iter().find_map(|item| {
        (active_trigger.is_some() && item.trigger == active_trigger && visible(item.rect)).then(
            || {
                FlowRect::new(
                    strip_x + item.rect.x - scroll_offset,
                    strip_y,
                    item.rect.w,
                    BAR_HEIGHT,
                )
            },
        )
    });

    let strip = div().w(px(strip_width)).flex_none();
    let strip = if let Some(scroll) = scroll {
        strip
            .h(px(BAR_HEIGHT - 1.0))
            .relative()
            .on_scroll(move |event, _, cx| {
                let delta = event.delta.pixel_delta(px(BTN_SIZE));
                let dx = if delta.x == px(0.0) && event.source == ui::ScrollSource::Pointer {
                    delta.y
                } else {
                    delta.x
                };
                scroll.update(cx, |offset, cx| {
                    let next = (*offset - f32::from(dx)).clamp(0.0, max_scroll);
                    if next != *offset {
                        *offset = next;
                        cx.notify();
                    }
                });
                cx.stop_propagation();
            })
            .children(
                row.items
                    .into_iter()
                    .filter(|item| visible(item.rect))
                    .map(|item| {
                        div()
                            .absolute()
                            .left(px(item.rect.x - scroll_offset))
                            .top(px(0.0))
                            .h(px(BAR_HEIGHT - 1.0))
                            .flex()
                            .items_center()
                            .child(item.element)
                    }),
            )
    } else {
        strip
            .flex()
            .items_center()
            .gap(px(gap))
            .children(row.items.into_iter().map(|item| item.element))
    };
    let more_trigger = FlowRect::new(
        strip_x + strip_width + gap * 2.0 + SEP_W,
        strip_y,
        BTN_SIZE,
        BAR_HEIGHT,
    );
    let mut bar = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(bar_width))
            .h(px(BAR_HEIGHT))
            .px(px(BAR_PAD_X))
            .rounded(px(BAR_RADIUS))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .items_center()
            .gap(px(gap)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar",
        Some(EDGELESS_VIEWPORT_ID),
    )
    .child(strip)
    .child(toolbar_separator(border_col));
    let more_icon_col = if open_sub == Some(ElementSubMenu::More) {
        palette.brand
    } else {
        palette.icon
    };
    bar = bar.child(custom_icon_btn(
        "el-tb-more",
        "chrome.edgeless_element_toolbar.more",
        "More",
        BTN_SIZE,
        show_tooltips,
        palette,
        EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
        more_vertical_glyph(more_icon_col),
        cx,
    ));

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.into());
    }

    let mut hitboxes = vec![placed.rect];
    let mut wrapper = div().size_full().child(bar);
    if let Some(slot) = open_color_picker
        && let Some(trigger) = trigger_rect
    {
        let (sub_el, sub_rect) = build_color_picker_pill(
            slot,
            &summary,
            authoring,
            trigger,
            viewport_width,
            viewport_height,
            palette,
            theme,
            cx,
        );
        hitboxes.push(sub_rect);
        wrapper = wrapper.child(sub_el);
    } else if let Some(menu) = open_sub
        && let Some(trigger) = if menu == ElementSubMenu::More {
            Some(more_trigger)
        } else {
            trigger_rect
        }
        && let Some((sub_el, sub_rect)) = build_sub_menu_pill(
            menu,
            &summary,
            more_doc_actions,
            trigger,
            viewport_width,
            viewport_height,
            palette,
            theme,
            cx,
        )
    {
        hitboxes.push(sub_rect);
        wrapper = wrapper.child(sub_el);
    }
    Some((wrapper.into_any_element(), hitboxes))
}
