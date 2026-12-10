//! Right-side `⋮ More` dropdown menu for `chrome.edgeless_element_toolbar`
//! (BlockSuite `0.27.5` `misc.ts` / `more.ts`: 30 px rows, 176 px min width, 4-level z-order,
//! Copy / Duplicate / Reload / Info, and hover-only destructive red Delete).

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, ScrollEvent, SharedString,
    canvas, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    edgeless::toolbar::edgeless_toolbar_top,
    i18n::{Key, Locale},
    overlays::{Placement, place_popover},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessDocOpenMode, EdgelessElementAction, EdgelessElementToolbarHost,
    ElementToolbarSummary, SurfaceBlockKind,
    widgets::{isolate_floating_chrome, toolbar_chrome_tokens},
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

const MENU_MIN_W: f32 = 220.0;
const ROW_H: f32 = 30.0;
const MENU_PAD: f32 = 6.0;
const ROW_GAP: f32 = 2.0;
const SEP_H: f32 = 9.0;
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
        .child(div().w_full().h(px(0.5)).bg(border_col))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_more_menu<V: EdgelessElementToolbarHost>(
    summary: &ElementToolbarSummary,
    docs: EdgelessMoreDocActions,
    can_reload_attachment: bool,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let hover_bg = palette.hover;
    let is_mac = cx.platform_info().is_mac();
    let danger_fg = theme
        .css_color("--affine-error-color")
        .unwrap_or(palette.text_primary);
    let danger_bg = theme
        .css_color("--affine-background-error-color")
        .unwrap_or(danger_fg.opacity(0.12));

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
    if summary.has_group_actions || summary.has_frame_actions {
        selection_section.push(MoreMenuItem {
            id: "ungroup",
            label: Key::EditorElementToolbarUngroup.t(locale),
            icon: ui_tokens::icons::UNGROUP.name,
            shortcut: None,
            action: EdgelessElementAction::Ungroup,
            destructive: false,
        });
    }
    selection_section.push(MoreMenuItem {
        id: "lock",
        label: Key::EditorElementToolbarLock.t(locale),
        icon: "LockIcon",
        shortcut: None,
        action: EdgelessElementAction::ToggleLock,
        destructive: false,
    });
    sections.push(selection_section);

    if summary.has_frame_actions {
        sections.push(vec![MoreMenuItem {
            id: "insert_page",
            label: Key::EditorElementToolbarInsertIntoPage.t(locale),
            icon: ui_tokens::icons::INSERT_INTO_PAGE.name,
            shortcut: None,
            action: EdgelessElementAction::InsertFrameIntoPage,
            destructive: false,
        }]);
    } else if summary.has_group_actions {
        sections.push(vec![MoreMenuItem {
            id: "insert_group_page",
            label: Key::EditorElementToolbarInsertIntoPage.t(locale),
            icon: ui_tokens::icons::INSERT_INTO_PAGE.name,
            shortcut: None,
            action: EdgelessElementAction::InsertGroupIntoPage,
            destructive: false,
        }]);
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
        let can_reload = match sb.kind {
            SurfaceBlockKind::Attachment => can_reload_attachment,
            SurfaceBlockKind::Bookmark
            | SurfaceBlockKind::EmbedLinkedDoc
            | SurfaceBlockKind::EmbedSyncedDoc
            | SurfaceBlockKind::ExternalEmbed => true,
            SurfaceBlockKind::Image => false,
        };
        if can_reload {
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

    let total_rows: usize = sections.iter().map(Vec::len).sum();
    let sep_count = sections.len().saturating_sub(1);
    let menu_h = total_rows as f32 * ROW_H
        + (total_rows + sep_count).saturating_sub(1) as f32 * ROW_GAP
        + sep_count as f32 * SEP_H
        + 2.0 * MENU_PAD
        + 1.0;

    // The menu scrolls inside the larger free side of its button, so it never covers the toolbar
    // or the creation toolbar at the bottom of the canvas.
    let bottom = edgeless_toolbar_top(viewport_width, viewport_height);
    let room_below = bottom - trigger_rect.bottom() - MENU_GAP - MENU_EDGE;
    let room_above = trigger_rect.y - MENU_GAP - MENU_EDGE;
    let max_height = room_below.max(room_above).max(ROW_H);
    let max_scroll = (menu_h - max_height).max(0.0);
    let scroll_y = docs.scroll_y.clamp(0.0, max_scroll);
    let menu_h = menu_h.min(max_height);
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, bottom);
    let placed = place_popover(
        trigger_rect,
        (MENU_MIN_W, menu_h),
        vp_rect,
        Placement::BelowStart,
        MENU_GAP,
        MENU_EDGE,
    );

    // The rows move inside the clipped frame. The wheel over them sets the scroll offset of
    // the host before the frame stops the event from panning the canvas.
    let mut list = div()
        .id("el-tb-more-menu-list")
        .absolute()
        .left(px(0.0))
        .top(px(-scroll_y))
        .w_full()
        .p(px(MENU_PAD))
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
    let mut menu = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(MENU_MIN_W))
            .h(px(menu_h))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .overflow_hidden()
            .occlude(),
    )
    .id("el-tb-more-menu")
    .snapshot(
        "chrome.edgeless_element_toolbar.more_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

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
            let mut row = div()
                .id(SharedString::from(format!("el-tb-more-{}", item.id)))
                .w_full()
                .flex_none()
                .h(px(ROW_H))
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
                    format_args!("chrome.edgeless_element_toolbar.more.{}", item.id),
                    Some("chrome.edgeless_element_toolbar.more_menu"),
                )
                .snapshot_text(item.label)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            IconPaint::named(icon_name).paint(bounds, icon_col, window, cx);
                        },
                    )
                    .w(px(18.0))
                    .h(px(18.0)),
                )
                .child(div().flex_1().child(item.label))
                .when_some(item.shortcut, |row, sc| {
                    row.child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(palette.text_secondary)
                            .child(sc),
                    )
                });
            if destructive {
                row = row.hover(move |s| s.bg(danger_bg).text_color(danger_fg));
            } else if enabled {
                row = row.hover(move |s| s.bg(hover_bg));
            }
            list = list.child(row);
        }
    }

    menu = menu.child(list);
    if !shadows.is_empty() {
        menu = menu.shadow(shadows.into());
    }
    (menu.into_any_element(), placed.rect)
}
