//! Sidebar `Notifications` menu row and anchored `0.27.5` inbox popover.

use std::{cell::Cell, rc::Rc};

use affine_client::remote::{Notification, NotificationDocMode, NotificationKind};
use ui::{
    AnyElement, Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, StatefulInteractiveElement, Styled, canvas, div, prelude::FluentBuilder as _, px, svg,
};

use super::{display_time, vertical_scroll};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt as _, DesktopPalette, DesktopShellView, EDGELESS_ICON_SVG,
    cloud::{DesktopCloudState, notifications::InboxAction},
    i18n::{CommentsNotificationsStrings, Locale, comments_notifications},
    sidebar_tree::nav_row,
};

const ROOT: &str = "notifications";
const SNAPSHOT_ROOT: &str = "desktop.notifications";
const POPOVER_WIDTH: f32 = 376.0;
const POPOVER_MAX_HEIGHT: f32 = 464.0;
const POPOVER_EMPTY_HEIGHT: f32 = 264.0;
const POPOVER_HEADER_HEIGHT: f32 = 46.0;
const POPOVER_PADDING: f32 = 8.0;
const POPOVER_BORDER: f32 = 1.0;
const POPOVER_ROW_ESTIMATE: f32 = 92.0;
const POPOVER_LIST_VERTICAL_PAD: f32 = 12.0;
const POPOVER_EDGE_MARGIN: f32 = 8.0;
const POPOVER_SIDEBAR_GAP: f32 = 8.0;

const POPOVER_CHROME_HEIGHT: f32 =
    POPOVER_HEADER_HEIGHT + POPOVER_PADDING * 2.0 + POPOVER_BORDER * 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PopoverRect {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

pub(crate) fn popover_rect(
    viewport: (f32, f32),
    sidebar_width: f32,
    top_hint: f32,
    trigger_bounds: Option<Bounds<Pixels>>,
    entry_count: usize,
    has_footer: bool,
) -> PopoverRect {
    let native_tabs_h = (top_hint - 36.0).max(0.0);
    let min_top = native_tabs_h + POPOVER_EDGE_MARGIN;
    let width = (viewport.0 - POPOVER_EDGE_MARGIN * 2.0)
        .clamp(0.0, POPOVER_WIDTH)
        .min(viewport.0.max(0.0));
    let max_height = (viewport.1 - min_top - 12.0).clamp(0.0, POPOVER_MAX_HEIGHT);
    let desired_height = if entry_count == 0 {
        POPOVER_EMPTY_HEIGHT
    } else {
        let rows_height = entry_count as f32 * POPOVER_ROW_ESTIMATE + POPOVER_LIST_VERTICAL_PAD;
        let footer_height = if has_footer { 48.0 } else { 4.0 };
        (POPOVER_CHROME_HEIGHT + rows_height + footer_height).clamp(224.0, POPOVER_MAX_HEIGHT)
    };
    let height = desired_height.min(max_height);

    let preferred_left = if sidebar_width > 0.0 {
        sidebar_width + POPOVER_SIDEBAR_GAP
    } else if let Some(bounds) = trigger_bounds {
        f32::from(bounds.origin.x + bounds.size.width) + POPOVER_SIDEBAR_GAP + 8.0
    } else {
        12.0
    };
    let max_left = (viewport.0 - width - POPOVER_EDGE_MARGIN).max(POPOVER_EDGE_MARGIN);
    let left = preferred_left.clamp(POPOVER_EDGE_MARGIN, max_left);

    let anchor_top = trigger_bounds.map_or(
        native_tabs_h + crate::sidebar::NOTIFICATIONS_ROW_TOP_OFFSET,
        |bounds| f32::from(bounds.origin.y),
    );
    let max_top = (viewport.1 - height - 12.0).max(min_top);
    let top = anchor_top.clamp(min_top, max_top);

    PopoverRect {
        left,
        top,
        width,
        height,
    }
}

fn unread_badge_label(unread: usize, may_have_more: bool) -> String {
    if unread > 99 {
        "99+".to_owned()
    } else {
        match (unread, may_have_more) {
            (0, true) => "•".to_owned(),
            (count, true) => format!("{count}+"),
            (count, false) => count.to_string(),
        }
    }
}

fn empty_description(language: &str) -> &'static str {
    match Locale::parse(language) {
        Locale::ZhHans => "您将在这里收到 @提及 和工作区邀请的通知。",
        Locale::ZhHant => "此處將通知您有關@提及和工作區邀請。",
        Locale::Ja => "ここで@メンションとワークスペースの招待を通知します。",
        Locale::Ko => "@멘션과 워크스페이스 초대에 대한 알림을 여기서 받게 됩니다.",
        Locale::Fr => {
            "Vous serez notifié ici pour les @mentions et les invitations à l'espace de travail."
        }
        Locale::De => {
            "Du wirst hier über @Erwähnungen und Einladungen zum Workspace benachrichtigt."
        }
        Locale::Es => {
            "Recibirá notificaciones aquí para @menciones e invitaciones al espacio de trabajo."
        }
        Locale::PtBr => {
            "Você será notificado aqui para @menções e convites para espaço de trabalho."
        }
        _ => "You'll be notified here for @mentions and workspace invites.",
    }
}

/// Standard `0.27.5` sidebar `MenuItem` for `Notifications` (only shown when signed in).
pub(crate) fn sidebar_row(
    cloud: &DesktopCloudState,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    language: &str,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &cloud.notifications;
    if !inbox.available() {
        return None;
    }
    let unread = inbox.unread();
    let show_badge = unread > 0 || inbox.may_have_more_unread();
    let t = comments_notifications(language);
    let measure = canvas(
        move |area, _, _| trigger_bounds.set(Some(area)),
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    Some(
        nav_row(
            "notifications-trigger",
            ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
            t.notifications,
            inbox.visible,
            palette,
        )
        .relative()
        .snapshot(
            ui::snap_id!("desktop.notifications.trigger"),
            Some("desktop.sidebar"),
        )
        .snapshot_text(t.notifications)
        .child(measure)
        .when(show_badge, |trigger| {
            trigger.child(
                div()
                    .flex_shrink(0.0)
                    .min_w(px(16.0))
                    .h(px(16.0))
                    .px(px(4.0))
                    .rounded(px(4.0))
                    .bg(palette.accent)
                    .text_color(ui::white())
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(unread_badge_label(unread, inbox.may_have_more_unread())),
            )
        })
        .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .on_click(cx.listener(|shell, _, _, cx| {
            shell.state.sidebar.dismiss_popups();
            shell.toggle_notifications(cx);
        }))
        .into_any_element(),
    )
}

pub(crate) fn popup(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    rect: PopoverRect,
    presence: crate::motion::OverlayPresenceStyle,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let inbox = &shell.cloud.notifications;
    let language = shell.state.display_language.as_str();
    let t = comments_notifications(language);
    let body_min_h = (rect.height - POPOVER_CHROME_HEIGHT).max(160.0);
    let can_mark_all = !inbox.busy && (inbox.unread() > 0 || inbox.may_have_more_unread());

    let content = if !inbox.entries.is_empty() {
        let mut rows = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .py(px(6.0));
        for entry in &inbox.entries {
            rows = rows.child(row(entry, t, palette, inbox.busy, cx));
        }
        if let Some(error) = &inbox.error {
            rows = rows.child(inline_error(error, t, palette, !inbox.busy, cx));
        } else if inbox.has_more() {
            rows = rows.child(div().w_full().pt(px(4.0)).flex().justify_center().child(
                action_pill("notifications-more", t.load_more, palette, !inbox.busy).on_click(
                    cx.listener(|shell, _, _, cx| {
                        if shell.cloud.notifications.visible {
                            shell.run_inbox_action(InboxAction::List, cx);
                        }
                    }),
                ),
            ));
        }
        rows
    } else if inbox.busy {
        loading_state(t.loading_notifications, body_min_h, palette)
    } else if let Some(error) = &inbox.error {
        error_empty_state(error, t.retry, body_min_h, palette, cx)
    } else {
        empty_state(
            t.no_new_notifications,
            empty_description(language),
            body_min_h,
            palette,
        )
    };

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(8.0))
        .pt(px(4.0))
        .pb(px(10.0))
        .h(px(POPOVER_HEADER_HEIGHT))
        .flex_shrink(0.0)
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(t.notifications),
        )
        .when(!inbox.entries.is_empty(), |header| {
            header.child(
                div()
                    .id("notifications-read-all")
                    .snapshot(
                        ui::snap_id!("desktop.notifications.read_all"),
                        Some(SNAPSHOT_ROOT),
                    )
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex_shrink(0.0)
                    .text_size(px(12.0))
                    .text_color(if can_mark_all {
                        palette.text_secondary
                    } else {
                        palette.text_muted
                    })
                    .when(can_mark_all, |button| {
                        button
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(palette.hover_color).text_color(palette.text_primary)
                            })
                            .on_click(cx.listener(|shell, _, _, cx| {
                                if !shell.cloud.notifications.visible {
                                    return;
                                }
                                cx.stop_propagation();
                                shell.run_inbox_action(InboxAction::ReadAll, cx);
                            }))
                    })
                    .when(!can_mark_all, |button| button.opacity(0.5))
                    .child(
                        svg()
                            .data(ui_tokens::icons::DONE.svg.as_bytes())
                            .size(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(if can_mark_all {
                                palette.text_secondary
                            } else {
                                palette.text_muted
                            }),
                    )
                    .child(t.mark_all_as_read),
            )
        });

    div()
        .absolute()
        .inset_0()
        .when(presence.accepts_input, |root| {
            root.child(
                div()
                    .absolute()
                    .inset_0()
                    .id("notifications-dismiss")
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.notifications.visible = false;
                        cx.notify();
                    })),
            )
        })
        .child(
            presence.wrap(
                div()
                    .id(ROOT)
                    .snapshot(ui::snap_id!("{SNAPSHOT_ROOT}"), Some("desktop.shell.root"))
                    .block_mouse_except_scroll()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .p(px(POPOVER_PADDING))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(px(12.0))
                    .bg(palette.bg_elevated)
                    .shadow(crate::theme_shadow(
                        shell.state.theme,
                        "--affine-popover-shadow",
                    ))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(ui_tokens::FONT_SANS)
                    .text_color(palette.text_primary)
                    .child(header)
                    .child(vertical_scroll("notifications-scroll", content))
                    .into_any_element(),
                crate::motion::OverlayTransform::POPOVER_SLIDE_FADE,
            ),
        )
        .into_any_element()
}

fn state_icon_circle(icon: &'static [u8], color: ui::Hsla, palette: DesktopPalette) -> ui::Div {
    div()
        .size(px(40.0))
        .flex_shrink(0.0)
        .rounded(px(20.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(svg().data(icon).size(px(20.0)).text_color(color))
}

fn loading_state(label: &'static str, min_h: f32, palette: DesktopPalette) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(28.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(state_icon_circle(
            ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
            palette.text_secondary,
            palette,
        ))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .pt(px(2.0))
                .child(
                    div()
                        .w(px(160.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill),
                )
                .child(
                    div()
                        .w(px(112.0))
                        .h(px(8.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_pill),
                ),
        )
}

fn empty_state(
    title: &'static str,
    description: &'static str,
    min_h: f32,
    palette: DesktopPalette,
) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(32.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            state_icon_circle(
                ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
                palette.text_primary,
                palette,
            )
            .mb(px(6.0)),
        )
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .text_align(ui::TextAlign::Center)
                .child(description),
        )
}

fn retry_notifications(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if shell.cloud.notifications.busy || !shell.cloud.notifications.visible {
        return;
    }
    if shell.cloud.notifications.has_more() {
        shell.run_inbox_action(InboxAction::List, cx);
    } else {
        // When all pages were already fetched (or an empty inbox failed a refresh),
        // reopen the inbox session so `List` issues a fresh first-page query.
        shell.cloud.notifications.visible = false;
        shell.toggle_notifications(cx);
    }
}

fn error_empty_state(
    error: &str,
    retry_label: &'static str,
    min_h: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    div()
        .w_full()
        .h(px(min_h))
        .px(px(28.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(state_icon_circle(
            ui_tokens::icons::WARNING.svg.as_bytes(),
            palette.danger,
            palette,
        ))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.danger)
                .text_align(ui::TextAlign::Center)
                .child(error.to_owned()),
        )
        .child(
            action_pill("notifications-more", retry_label, palette, true)
                .on_click(cx.listener(|shell, _, _, cx| retry_notifications(shell, cx))),
        )
}

fn inline_error(
    error: &str,
    t: &'static CommentsNotificationsStrings,
    palette: DesktopPalette,
    enabled: bool,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    div()
        .w_full()
        .mt(px(4.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(4.0))
        .bg(palette.bg_surface)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(error.to_owned()),
        )
        .child(
            action_pill("notifications-more", t.retry, palette, enabled).on_click(cx.listener(
                move |shell, _, _, cx| {
                    cx.stop_propagation();
                    if enabled {
                        retry_notifications(shell, cx);
                    }
                },
            )),
        )
}

fn action_pill(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    enabled: bool,
) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .when(!enabled, |el| el.opacity(0.55))
        .child(label)
}

fn kind_icon(kind: &NotificationKind) -> &'static [u8] {
    match kind {
        NotificationKind::Comment
        | NotificationKind::CommentMention
        | NotificationKind::Mention => ui_tokens::icons::COMMENT.svg.as_bytes(),
        NotificationKind::Invitation
        | NotificationKind::InvitationAccepted
        | NotificationKind::InvitationBlocked
        | NotificationKind::InvitationRejected
        | NotificationKind::InvitationReviewApproved
        | NotificationKind::InvitationReviewDeclined
        | NotificationKind::InvitationReviewRequest => {
            ui_tokens::icons::COLLABORATION.svg.as_bytes()
        }
        NotificationKind::Other(_) => ui_tokens::icons::NOTIFICATION.svg.as_bytes(),
    }
}

fn subject_icon(entry: &Notification) -> &'static [u8] {
    if entry
        .target
        .doc_title
        .as_deref()
        .is_some_and(|t| !t.is_empty())
    {
        match entry.target.doc_mode {
            Some(NotificationDocMode::Edgeless) => EDGELESS_ICON_SVG,
            _ => DOC_ICON_SVG,
        }
    } else {
        ui_tokens::icons::COLLABORATION.svg.as_bytes()
    }
}

fn row(
    entry: &Notification,
    t: &'static CommentsNotificationsStrings,
    palette: DesktopPalette,
    busy: bool,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let entry_id = entry.id.clone();
    let read_id = entry_id.clone();
    let entry_key = ui::hash(&entry.id);
    let title = t.notification_kind_title(&entry.kind);
    let subject = entry
        .target
        .doc_title
        .as_deref()
        .filter(|title| !title.is_empty())
        .or_else(|| {
            entry
                .target
                .workspace_name
                .as_deref()
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_default();
    let avatar = div()
        .size(px(24.0))
        .mt(px(2.0))
        .flex_shrink(0.0)
        .rounded(px(12.0))
        .bg(if entry.read {
            palette.bg_surface
        } else {
            palette.accent_soft
        })
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(kind_icon(&entry.kind))
                .size(px(14.0))
                .text_color(if entry.read {
                    palette.text_secondary
                } else {
                    palette.accent
                }),
        );

    div()
        .id(("notifications-entry", entry_key))
        .snapshot(
            ui::snap_id!("desktop.notifications.entry.{}", entry.id),
            Some(SNAPSHOT_ROOT),
        )
        .w_full()
        .flex()
        .items_start()
        .gap(px(10.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |row| row.bg(palette.hover_overlay))
        .when(!entry.read, |row| row.bg(palette.bg_surface))
        .on_click(cx.listener(move |shell, _, _, cx| {
            if shell.cloud.notifications.visible {
                shell.open_notification(&entry_id, cx);
            }
        }))
        .child(avatar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(title),
                )
                .when(!subject.is_empty(), |row| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .min_w_0()
                            .child(
                                svg()
                                    .data(subject_icon(entry))
                                    .size(px(14.0))
                                    .flex_shrink(0.0)
                                    .text_color(palette.text_secondary),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .text_color(palette.text_primary)
                                    .child(subject.to_owned()),
                            ),
                    )
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(display_time(Some(entry.created_at_ms))),
                ),
        )
        .when(!entry.read, |row| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink(0.0)
                    .pt(px(2.0))
                    .child(
                        div()
                            .size(px(7.0))
                            .rounded(px(4.0))
                            .bg(palette.accent)
                            .flex_shrink(0.0),
                    )
                    .child(
                        div()
                            .id(("notifications-read", entry_key))
                            .size(px(24.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.bg_elevated)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!busy, |btn| {
                                btn.cursor_pointer()
                                    .hover(move |s| s.bg(palette.hover_color))
                            })
                            .when(busy, |btn| btn.opacity(0.5))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                cx.stop_propagation();
                                if !busy && shell.cloud.notifications.visible {
                                    shell.run_inbox_action(InboxAction::Read(read_id.clone()), cx);
                                }
                            }))
                            .child(
                                svg()
                                    .data(ui_tokens::icons::DONE.svg.as_bytes())
                                    .size(px(13.0))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
            )
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ui::{Bounds, ElementId, point, px, size};

    use super::{POPOVER_EMPTY_HEIGHT, POPOVER_WIDTH, popover_rect, unread_badge_label};

    #[test]
    fn notification_interactive_element_ids_are_static_or_tuple_and_unique() {
        let mut ids: Vec<ElementId> = vec![
            ElementId::from("notifications-trigger"),
            ElementId::from("notifications-more"),
            ElementId::from("notifications-dismiss"),
            ElementId::from("notifications"),
            ElementId::from("notifications-read-all"),
            ElementId::from("notifications-scroll"),
        ];
        for entry_id in ["n1", "n2", "mention", "comment"] {
            let key = ui::hash(&entry_id);
            ids.push(ElementId::from(("notifications-entry", key)));
            ids.push(ElementId::from(("notifications-read", key)));
        }
        let unique: HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            if let ElementId::Name(name) = id {
                assert!(!name.is_empty(), "element id must not be empty");
            }
        }
    }

    #[test]
    fn popover_rect_anchors_right_of_sidebar_and_clamps_to_viewport() {
        let trigger = Bounds::new(point(px(8.0), px(190.0)), size(px(232.0), px(30.0)));
        let cases = [
            // Docked desktop (1280x800), empty state: sits 8px right of sidebar, flush with trigger.
            (
                "docked-empty",
                (1280.0, 800.0),
                248.0,
                76.0,
                Some(trigger),
                0,
                false,
                (256.0, 190.0, POPOVER_WIDTH, POPOVER_EMPTY_HEIGHT),
            ),
            // Docked desktop, fallback without measured trigger bounds: aligns below topbar header.
            (
                "docked-fallback",
                (1280.0, 800.0),
                248.0,
                76.0,
                None,
                2,
                false,
                (256.0, 190.0, POPOVER_WIDTH, 264.0),
            ),
            // Short viewport clamps popover upward so it never clips below the window bottom.
            (
                "short-viewport",
                (1280.0, 420.0),
                248.0,
                76.0,
                Some(trigger),
                8,
                true,
                (256.0, 48.0, POPOVER_WIDTH, 360.0),
            ),
            // Narrow viewport clamps horizontally inside [8, vp_w - width - 8].
            (
                "narrow-viewport",
                (400.0, 720.0),
                0.0,
                36.0,
                None,
                0,
                false,
                (12.0, 150.0, POPOVER_WIDTH, POPOVER_EMPTY_HEIGHT),
            ),
        ];

        for (label, viewport, sidebar_w, top_hint, bounds, entries, footer, want) in cases {
            let got = popover_rect(viewport, sidebar_w, top_hint, bounds, entries, footer);
            assert_eq!((got.left, got.top, got.width, got.height), want, "{label}");
            assert!(
                got.left >= 8.0 && got.left + got.width <= viewport.0 - 8.0 + 0.5,
                "{label}: horizontal bounds {got:?} exceed {viewport:?}"
            );
            assert!(
                got.top >= 8.0 && got.top + got.height <= viewport.1 - 12.0 + 0.5,
                "{label}: vertical bounds {got:?} exceed {viewport:?}"
            );
        }
    }

    #[test]
    fn unread_badge_caps_over_99_and_formats_more_indicator() {
        for ((unread, more), want) in [
            ((0, true), "•"),
            ((1, false), "1"),
            ((5, true), "5+"),
            ((99, false), "99"),
            ((100, false), "99+"),
            ((120, true), "99+"),
        ] {
            assert_eq!(unread_badge_label(unread, more), want);
        }
    }
}
