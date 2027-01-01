//! Right-side `⋮ More` dropdown menu for `chrome.edgeless_element_toolbar`
//! (BlockSuite `0.27.5` `misc.ts` / `more.ts`: 30 px rows, 176 px min width, 4-level z-order,
//! Copy / Duplicate / Reload / Info, and hover-only destructive red Delete).

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, ScrollEvent, SharedString,
    canvas, div, point, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{PlacedPopover, Placement, chrome_border_color, place_popover},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessDocOpenMode, EdgelessElementAction, EdgelessElementToolbarHost,
    ElementToolbarSummary, SurfaceBlockKind, floating_panel::floating_popover,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct EdgelessMoreDocActions {
    pub can_open: bool,
    pub same_doc: bool,
    pub split_view: bool,
    pub new_tab: bool,
    pub center_peek: bool,
    /// One unlocked note is selected: `Turn into linked doc` moves it into a new document.
    pub turn_into_linked_doc: bool,
    /// The selection is not one note or one linked or synced document card: `Create linked doc`
    /// moves it into a new Edgeless document.
    pub create_linked_doc: bool,
    /// How far the rows of a menu taller than its room are scrolled, in pixels.
    pub scroll_y: f32,
}

pub(super) fn surface_block_can_reload(
    kind: SurfaceBlockKind,
    can_reload_attachment: bool,
    can_reload_link_preview: bool,
) -> bool {
    match kind {
        SurfaceBlockKind::Attachment => can_reload_attachment,
        SurfaceBlockKind::Bookmark | SurfaceBlockKind::ExternalEmbed => can_reload_link_preview,
        SurfaceBlockKind::EmbedLinkedDoc
        | SurfaceBlockKind::EmbedSyncedDoc
        | SurfaceBlockKind::Image => false,
    }
}

const MENU_MIN_W: f32 = 220.0;
const ROW_H: f32 = 30.0;
const TOUCH_ROW_H: f32 = 44.0;
const MENU_PAD: f32 = 6.0;
const ROW_GAP: f32 = 0.0;
const SEP_H: f32 = 8.0;
const MENU_GAP: f32 = 8.0;
const MENU_EDGE: f32 = 10.0;

struct MoreMenuItem {
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    shortcut: Option<&'static str>,
    action: EdgelessElementAction,
    destructive: bool,
}

fn menu_separator(border_col: Hsla) -> ui::Div {
    div()
        .w_full()
        .flex_none()
        .h(px(SEP_H))
        .flex()
        .items_center()
        .child(ui_kit::hairline_h(border_col))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_more_menu<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    docs: EdgelessMoreDocActions,
    can_reload_attachment: bool,
    trigger_rect: FlowRect,
    viewport_width: f32,
    bottom_bounds: (f32, Option<FlowRect>, Option<FlowRect>),
    is_touch: bool,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let border_col = chrome_border_color(palette);
    let hover_bg = palette.hover;
    let is_mac = cx.platform_info().is_mac();
    let danger_fg = palette.error;
    let danger_bg = palette.error_background;

    let mut sections: Vec<Vec<MoreMenuItem>> = Vec::new();

    let mut selection_section = Vec::new();
    if summary.can_frame_section {
        selection_section.push(MoreMenuItem {
            id: "frame_section",
            label: Key::EditorElementToolbarMoreFrameSection.t(locale),
            icon: "FrameIcon",
            shortcut: None,
            action: EdgelessElementAction::WrapInFrame,
            destructive: false,
        });
    }
    if summary.can_group_section {
        selection_section.push(MoreMenuItem {
            id: "group_section",
            label: Key::EditorElementToolbarMoreGroupSection.t(locale),
            icon: ui_tokens::icons::GROUP.name,
            shortcut: None,
            action: EdgelessElementAction::GroupSection,
            destructive: false,
        });
    }
    if !selection_section.is_empty() {
        sections.push(selection_section);
    }

    sections.push(vec![
        MoreMenuItem {
            id: "bring_to_front",
            label: Key::EditorElementToolbarMoreBringToFront.t(locale),
            icon: "ArrowUpBigTopIcon",
            shortcut: None,
            action: EdgelessElementAction::BringToFront,
            destructive: false,
        },
        MoreMenuItem {
            id: "bring_forward",
            label: Key::EditorElementToolbarMoreBringForward.t(locale),
            icon: "ArrowUpBigIcon",
            shortcut: None,
            action: EdgelessElementAction::BringForward,
            destructive: false,
        },
        MoreMenuItem {
            id: "send_backward",
            label: Key::EditorElementToolbarMoreSendBackward.t(locale),
            icon: "ArrowDownBigIcon",
            shortcut: None,
            action: EdgelessElementAction::SendBackward,
            destructive: false,
        },
        MoreMenuItem {
            id: "send_to_back",
            label: Key::EditorElementToolbarMoreSendToBack.t(locale),
            icon: "ArrowDownBigBottomIcon",
            shortcut: None,
            action: EdgelessElementAction::SendToBack,
            destructive: false,
        },
    ]);

    if docs.can_open {
        use EdgelessDocOpenMode::{ActiveView, CenterPeek, NewTab, SplitView};

        sections.push(
            [
                (
                    true,
                    "open_this_doc",
                    Key::EditorElementToolbarMoreOpenThisDoc.t(locale),
                    "ExpandFullIcon",
                    ActiveView,
                ),
                (
                    docs.split_view,
                    "open_split_view",
                    Key::EditorElementToolbarMoreOpenInSplitView.t(locale),
                    "SplitViewIcon",
                    SplitView,
                ),
                (
                    docs.new_tab,
                    "open_new_tab",
                    Key::EditorElementToolbarMoreOpenInNewTab.t(locale),
                    "OpenInNewIcon",
                    NewTab,
                ),
                (
                    docs.center_peek,
                    "open_center_peek",
                    Key::EditorElementToolbarMoreOpenInCenterPeek.t(locale),
                    "CenterPeekIcon",
                    CenterPeek,
                ),
            ]
            .into_iter()
            .filter(|(show, ..)| *show)
            .map(|(_, id, label, icon, mode)| MoreMenuItem {
                id,
                label,
                icon,
                shortcut: None,
                action: EdgelessElementAction::OpenLinkedDoc(mode),
                destructive: false,
            })
            .collect(),
        );
    }

    let mut clip_section = vec![
        MoreMenuItem {
            id: "copy",
            label: Key::EditorCommonCopy.t(locale),
            icon: "CopyIcon",
            shortcut: Some(if is_mac { "⌘C" } else { "Ctrl+C" }),
            action: EdgelessElementAction::Copy,
            destructive: false,
        },
        MoreMenuItem {
            id: "duplicate",
            label: Key::EditorCommonDuplicate.t(locale),
            icon: "DuplicateIcon",
            shortcut: Some(if is_mac { "⌘D" } else { "Ctrl+D" }),
            action: EdgelessElementAction::Duplicate,
            destructive: false,
        },
    ];
    clip_section.push(MoreMenuItem {
        id: "copy_element_link",
        label: Key::EditorElementToolbarMoreCopyLinkToElement.t(locale),
        icon: "LinkIcon",
        shortcut: None,
        action: EdgelessElementAction::CopyElementLink,
        destructive: false,
    });
    if summary.can_copy_markdown {
        clip_section.push(MoreMenuItem {
            id: "copy_as_markdown",
            label: Key::EditorCommonCopyAsMarkdown.t(locale),
            icon: ui_tokens::icons::EXPORT_TO_MARKDOWN.name,
            shortcut: None,
            action: EdgelessElementAction::CopyAsMarkdown,
            destructive: false,
        });
    }
    clip_section.push(MoreMenuItem {
        id: "copy_as_image",
        label: Key::EditorElementToolbarMoreCopyAsImage.t(locale),
        icon: ui_tokens::icons::COPY_AS_IMAGE.name,
        shortcut: None,
        action: EdgelessElementAction::CopyAsImage,
        destructive: false,
    });
    if let Some(sb) = &summary.surface_block {
        if surface_block_can_reload(sb.kind, can_reload_attachment, sb.can_reload_link_preview) {
            clip_section.push(MoreMenuItem {
                id: "reload",
                label: Key::EditorCommonReload.t(locale),
                icon: ui_tokens::icons::RESET.name,
                shortcut: None,
                action: EdgelessElementAction::MediaReload,
                destructive: false,
            });
        }
        clip_section.push(MoreMenuItem {
            id: "info",
            label: Key::EditorElementToolbarMoreInfo.t(locale),
            icon: "InformationIcon",
            shortcut: None,
            action: EdgelessElementAction::MediaInfo,
            destructive: false,
        });
    }
    sections.push(clip_section);

    let conversions: Vec<MoreMenuItem> = [
        (
            docs.turn_into_linked_doc,
            "turn_into_linked_doc",
            Key::EditorElementToolbarMoreTurnIntoLinkedDoc.t(locale),
            EdgelessElementAction::TurnIntoLinkedDoc,
        ),
        (
            docs.create_linked_doc,
            "create_linked_doc",
            Key::EditorElementToolbarMoreCreateLinkedDoc.t(locale),
            EdgelessElementAction::CreateLinkedDoc,
        ),
    ]
    .into_iter()
    .filter(|(show, ..)| *show)
    .map(|(_, id, label, action)| MoreMenuItem {
        id,
        label,
        icon: "LinkedPageIcon",
        shortcut: None,
        action,
        destructive: false,
    })
    .collect();
    if !conversions.is_empty() {
        sections.push(conversions);
    }

    sections.push(vec![MoreMenuItem {
        id: "delete",
        label: Key::EditorCommonDelete.t(locale),
        icon: "DeleteIcon",
        shortcut: Some(if is_mac { "⌫" } else { "Del" }),
        action: EdgelessElementAction::Delete,
        destructive: true,
    }]);

    let row_h = if is_touch { TOUCH_ROW_H } else { ROW_H };
    let total_rows: usize = sections.iter().map(Vec::len).sum();
    let sep_count = sections.len().saturating_sub(1);
    let full_menu_h = total_rows as f32 * row_h
        + (total_rows + sep_count).saturating_sub(1) as f32 * ROW_GAP
        + sep_count as f32 * SEP_H
        + 2.0 * MENU_PAD
        + 1.0;

    // Place the menu on the larger free side of its trigger (matching BlockSuite 0.27.5
    // createButtonPopper) so it never covers the toolbar or any horizontally overlapping bottom bar.
    let (placed, menu_h, max_scroll) = place_more_menu(
        trigger_rect,
        full_menu_h,
        row_h,
        viewport_width,
        bottom_bounds,
    );
    let scroll_y = docs.scroll_y.clamp(0.0, max_scroll);

    // The rows move inside the clipped frame. The wheel over them sets the scroll offset of
    // the host before the frame stops the event from panning the canvas.
    let mut list = div()
        .id("el-tb-more-menu-list")
        .absolute()
        .left(px(0.0))
        .top(px(-scroll_y))
        .w_full()
        .p(px(MENU_PAD))
        .when(max_scroll > 0.0, |el| el.pr(px(MENU_PAD + 4.0)))
        .flex()
        .flex_col()
        .gap(px(ROW_GAP));
    if max_scroll > 0.0 {
        list = list.on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
            cx.stop_propagation();
            let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
            let next = (scroll_y - dy).clamp(0.0, max_scroll);
            if next != scroll_y {
                this.edgeless_element_action(
                    EdgelessElementAction::ScrollMoreMenu(next),
                    window,
                    cx,
                );
            }
        }));
    }
    let mut menu = floating_popover(placed.rect, palette, theme)
        .w(px(MENU_MIN_W))
        .h(px(menu_h))
        .overflow_hidden()
        .occlude()
        .id("el-tb-more-menu")
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.more_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .when(max_scroll > 0.0, |menu| {
            menu.snapshot_scroll_range(point(px(0.0), px(scroll_y)), point(px(0.0), px(max_scroll)))
        });

    for (sec_idx, section) in sections.into_iter().enumerate() {
        if sec_idx > 0 {
            list = list.child(menu_separator(border_col));
        }
        for item in section {
            let icon_col = palette.icon;
            let text_col = palette.text_primary;
            let action = item.action.clone();
            let enabled = !(docs.same_doc
                && action == EdgelessElementAction::OpenLinkedDoc(EdgelessDocOpenMode::ActiveView));
            let icon_name = item.icon;
            let destructive = item.destructive;
            let danger_hover = destructive && enabled;
            const DANGER_ROW_GROUP: &str = "edgeless-more-danger";
            let leading = if danger_hover {
                ui_kit::menu::menu_row_icon(
                    ui_tokens::icons::DELETE.svg.as_bytes(),
                    18.0,
                    icon_col,
                    DANGER_ROW_GROUP,
                    true,
                    palette,
                )
                .into_any_element()
            } else {
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::named(icon_name).paint(bounds, icon_col, window, cx);
                    },
                )
                .w(px(18.0))
                .h(px(18.0))
                .into_any_element()
            };
            let mut row = div()
                .id(SharedString::from(format!("el-tb-more-{}", item.id)))
                .w_full()
                .flex_none()
                .h(px(row_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_col)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(enabled, |row| {
                    row.cursor_pointer().on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.edgeless_element_action(action.clone(), window, cx);
                        },
                    ))
                })
                .when(!enabled, |row| row.opacity(0.45))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_element_toolbar.more.{}", item.id),
                    Some(ui::snap_id!("chrome.edgeless_element_toolbar.more_menu")),
                )
                .snapshot_text(item.label)
                .child(leading)
                .child(div().flex_1().child(item.label))
                .when_some((!is_touch).then_some(item.shortcut).flatten(), |row, sc| {
                    row.child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(palette.text_secondary)
                            .child(sc),
                    )
                });
            if danger_hover {
                row = row
                    .group(DANGER_ROW_GROUP)
                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg));
            } else if enabled {
                row = row.hover(move |s| s.bg(hover_bg));
            }
            list = list.child(row);
        }
    }

    menu = menu.child(list);
    if max_scroll > 0.0 {
        let (thumb_y, thumb_h) =
            more_menu_scrollbar_thumb(menu_h, full_menu_h, scroll_y, max_scroll);
        menu = menu.child(
            div()
                .absolute()
                .right(px(2.0))
                .top(px(thumb_y.round()))
                .w(px(4.0))
                .h(px(thumb_h.round()))
                .rounded(px(2.0))
                .bg(palette.text_secondary.opacity(0.35)),
        );
    }
    (menu.into_any_element(), placed.rect)
}

fn more_menu_scrollbar_thumb(
    menu_h: f32,
    full_menu_h: f32,
    scroll_y: f32,
    max_scroll: f32,
) -> (f32, f32) {
    let track_h = (menu_h - 2.0 * MENU_PAD).max(1.0);
    let thumb_h = ((menu_h / full_menu_h) * track_h).max(24.0).min(track_h);
    let thumb_y = MENU_PAD + (scroll_y / max_scroll) * (track_h - thumb_h);
    (thumb_y, thumb_h)
}

fn place_more_menu(
    trigger_rect: FlowRect,
    full_menu_h: f32,
    row_h: f32,
    viewport_width: f32,
    bottom_bounds: (f32, Option<FlowRect>, Option<FlowRect>),
) -> (PlacedPopover, f32, f32) {
    let (base_bottom, creation_bar, zoom_bar) = bottom_bounds;
    let menu_x = trigger_rect.x.clamp(
        MENU_EDGE,
        (viewport_width - MENU_MIN_W - MENU_EDGE).max(MENU_EDGE),
    );
    let mut bottom = base_bottom;
    for bar in [creation_bar, zoom_bar].into_iter().flatten() {
        if menu_x < bar.right() + 8.0 && menu_x + MENU_MIN_W > bar.x - 8.0 {
            bottom = bottom.min(bar.y);
        }
    }
    let room_below = bottom - trigger_rect.bottom() - MENU_GAP - MENU_EDGE;
    let room_above = trigger_rect.y - MENU_GAP - MENU_EDGE;
    let max_height = room_below.max(room_above).max(row_h);
    let max_scroll = (full_menu_h - max_height).max(0.0);
    let menu_h = full_menu_h.min(max_height);
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, bottom);
    let placed = place_popover(
        trigger_rect,
        (MENU_MIN_W, menu_h),
        vp_rect,
        Placement::BelowStart,
        ui::Direction::Ltr,
        MENU_GAP,
        MENU_EDGE,
    );
    (placed, menu_h, max_scroll)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{edgeless::element_toolbar::placement::rects_overlap, overlays::PopoverSide};

    #[test]
    fn more_menu_clears_trigger_flips_above_scrolls_when_tall_and_avoids_overlapping_bottom_bars() {
        let creation = Some(FlowRect::new(360.0, 742.0, 560.0, 46.0));
        let zoom = Some(FlowRect::new(12.0, 760.0, 154.0, 38.0));
        let cases = [
            // Research workflow Group in 1280x800 clear of centered creation_bar: fits below trigger.
            (
                "group_fits_below_clear_of_creation_bar",
                FlowRect::new(1022.0, 307.0, 24.0, 36.0),
                405.0,
                1280.0,
                800.0,
                PopoverSide::Below,
                405.0,
                0.0,
                800.0 - MENU_EDGE,
            ),
            // Mid-viewport 1280x800 overlapping creation_bar (y=742): caps to free side and scrolls.
            (
                "mid_viewport_overlapping_creation_bar_scrolls",
                FlowRect::new(600.0, 327.0, 24.0, 36.0),
                429.0,
                1280.0,
                800.0,
                PopoverSide::Below,
                361.0,
                68.0,
                742.0 - MENU_EDGE,
            ),
            // Tall linked-doc menu in mid-viewport clear of creation_bar: caps to single side (439 px) and scrolls.
            (
                "tall_menu_scrolls_below",
                FlowRect::new(1022.0, 307.0, 24.0, 36.0),
                546.0,
                1280.0,
                800.0,
                PopoverSide::Below,
                439.0,
                107.0,
                800.0 - MENU_EDGE,
            ),
            // Lower viewport: flips cleanly above trigger with 0 scroll.
            (
                "flips_above",
                FlowRect::new(1022.0, 620.0, 24.0, 36.0),
                405.0,
                1280.0,
                800.0,
                PopoverSide::Above,
                405.0,
                0.0,
                800.0 - MENU_EDGE,
            ),
            // Horizontally aligned with zoom_bar (y=760): respects zoom_bar.y and scrolls without covering trigger.
            (
                "avoids_zoom_bar",
                FlowRect::new(40.0, 307.0, 24.0, 36.0),
                405.0,
                1280.0,
                800.0,
                PopoverSide::Below,
                399.0,
                6.0,
                760.0 - MENU_EDGE,
            ),
        ];
        for (
            label,
            trigger,
            full_h,
            vp_w,
            bottom,
            expected_side,
            expected_h,
            expected_scroll,
            limit,
        ) in cases
        {
            let (placed, menu_h, max_scroll) =
                place_more_menu(trigger, full_h, ROW_H, vp_w, (bottom, creation, zoom));
            assert_eq!(placed.side, expected_side, "{label}");
            assert!((menu_h - expected_h).abs() <= 0.5, "{label}: h={menu_h}");
            assert!(
                (max_scroll - expected_scroll).abs() <= 0.5,
                "{label}: scroll={max_scroll}"
            );
            assert!(
                !rects_overlap(placed.rect, trigger),
                "{label}: menu {:?} overlapped trigger {:?}",
                placed.rect,
                trigger
            );
            assert!(
                placed.rect.y >= MENU_EDGE,
                "{label}: y={} < {MENU_EDGE}",
                placed.rect.y
            );
            assert!(
                placed.rect.bottom() <= limit,
                "{label}: bottom={} > {limit}",
                placed.rect.bottom()
            );
        }

        // Ultra-short menu (menu_h = 34, track_h = 22 < 24): thumb clamps to track_h without panic.
        let (thumb_y, thumb_h) = more_menu_scrollbar_thumb(34.0, 405.0, 100.0, 371.0);
        assert!(thumb_h <= 22.0 && thumb_h >= 1.0, "thumb_h={thumb_h}");
        assert!(
            thumb_y >= MENU_PAD && thumb_y + thumb_h <= 34.0 - MENU_PAD + 0.5,
            "thumb_y={thumb_y}, thumb_h={thumb_h}"
        );
    }

    #[test]
    fn surface_block_reload_matrix_matches_js_0275() {
        assert!(surface_block_can_reload(
            SurfaceBlockKind::Bookmark,
            false,
            true
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::Bookmark,
            false,
            false
        ));
        assert!(surface_block_can_reload(
            SurfaceBlockKind::ExternalEmbed,
            false,
            true
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::ExternalEmbed,
            false,
            false
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::EmbedLinkedDoc,
            true,
            true
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::EmbedSyncedDoc,
            true,
            true
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::Image,
            true,
            true
        ));
        assert!(!surface_block_can_reload(
            SurfaceBlockKind::Attachment,
            false,
            true
        ));
        assert!(surface_block_can_reload(
            SurfaceBlockKind::Attachment,
            true,
            false
        ));
    }
}
