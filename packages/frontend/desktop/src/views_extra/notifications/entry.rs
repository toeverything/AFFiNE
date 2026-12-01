use affine_client::remote::{Notification, NotificationDocMode, NotificationKind};
use ui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;

use super::{SNAPSHOT_ROOT, display_time};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt as _, DesktopPalette, DesktopShellView, EDGELESS_ICON_SVG,
    cloud::notifications::InboxAction,
};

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

pub(super) fn row(
    entry: &Notification,
    locale: Locale,
    palette: DesktopPalette,
    busy: bool,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let entry_id = entry.id.clone();
    let read_id = entry_id.clone();
    let entry_key = ui::hash(&entry.id);
    let title = crate::locale_format::notification_kind_title(locale, &entry.kind);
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
            Some(ui::snap_id!("{SNAPSHOT_ROOT}")),
        )
        .group("notifications-entry")
        .relative()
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
        .child(
            div()
                .id(("notifications-read", entry_key))
                .absolute()
                .right(px(10.0))
                .bottom(px(8.0))
                .size(px(20.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .flex()
                .items_center()
                .justify_center()
                .invisible()
                .group_hover("notifications-entry", |style| style.visible())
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
                        .data(ui_tokens::icons::DELETE.svg.as_bytes())
                        .size(px(14.0))
                        .text_color(palette.text_secondary),
                ),
        )
}
