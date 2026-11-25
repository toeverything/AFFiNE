//! `Notifications` sheet of the bell: a sign-in prompt without a signed-in account, else the
//! unread and read notifications, `Mark all as read`, a `Mark as read` control on each unread row,
//! and `Load more`. A tap on a row leads to the workspace, document, comment thread, or invitation of its typed target.

use affine_client::remote::Notification;
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::locale_format;
use crate::state::{MobileAppState, NotificationEmptyStatus};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    collab_widgets::{ButtonKind, button, card, column, message_line, note, tappable},
    format_local_ms, row_dir,
};

const ROOT: &str = "mobile.sheet.notifications";
pub(crate) const SIGN_IN_ID: &str = "mobile.sheet.notifications.sign_in";

pub(super) fn render_notifications_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let inbox = &state.discussion.inbox;
    if inbox.scope().is_none() {
        return sign_in_prompt(accepts_input, palette, locale, a11y_bounds, cx);
    }
    if !inbox.available() {
        let status = NotificationEmptyStatus::Unavailable.label(locale);
        return div()
            .relative()
            .w_full()
            .py(px(16.0))
            .child(a11y_bounds_probe(
                format!("{ROOT}.status"),
                a11y_bounds.clone(),
            ))
            .child(note(status, palette, dir))
            .into_any_element();
    }
    let unread_entries: Vec<(usize, &Notification)> = inbox
        .entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.read)
        .collect();
    let has_unread = inbox.unread() > 0 || inbox.may_have_more_unread();
    let mut body = column();
    if has_unread {
        let more_pill = div()
            .size(px(32.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(icons::MORE_HORIZONTAL.svg.as_bytes())
                    .size(px(18.0))
                    .text_color(palette.icon_primary),
            );
        let more_target = div()
            .size(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(more_pill);
        body = body.child(row_dir(dir).w_full().justify_end().child(tappable(
            more_target,
            format!("{ROOT}.more"),
            accepts_input && !inbox.busy,
            a11y_bounds,
            cx,
        )));
        if inbox.menu_open {
            let delete_all_row = row_dir(dir)
                .w_full()
                .h(px(44.0))
                .px(px(14.0))
                .gap(px(10.0))
                .child(
                    svg()
                        .data(icons::DELETE.svg.as_bytes())
                        .size(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(palette.danger),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .font_weight(ui::FontWeight::MEDIUM)
                        .text_color(palette.danger)
                        .align_start_for(dir)
                        .child(Key::MobileDiscussionDeleteAllNotifications.t(locale)),
                );
            body = body.child(card(palette).child(tappable(
                delete_all_row,
                format!("{ROOT}.read_all"),
                accepts_input && !inbox.busy,
                a11y_bounds,
                cx,
            )));
        }
    }
    if let Some(message) = &inbox.message {
        body = body.child(message_line(
            "mobile.sheet.notifications.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    if unread_entries.is_empty() {
        if let Some(status) = inbox.empty_status() {
            body = body.child(
                div()
                    .relative()
                    .w_full()
                    .py(px(16.0))
                    .child(a11y_bounds_probe(
                        format!("{ROOT}.status"),
                        a11y_bounds.clone(),
                    ))
                    .child(note(status.label(locale), palette, dir)),
            );
        }
    } else {
        let mut list = card(palette);
        for (display_idx, (idx, entry)) in unread_entries.into_iter().enumerate() {
            list = list.child(row(
                display_idx,
                idx,
                entry,
                state.utc_offset_minutes,
                accepts_input && !inbox.busy,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        body = body.child(list);
    }
    if inbox.shows_load_more() {
        body = body.child(button(
            "mobile.sheet.notifications.load_more",
            Key::MobileCollabLoadMore.t(locale),
            ButtonKind::Secondary,
            inbox.busy,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    body.into_any_element()
}

/// `NotificationSignIn`: the bell of an account that is not signed in asks for a sign-in.
fn sign_in_prompt(
    accepts_input: bool,
    palette: MobilePalette,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    column()
        .items_center()
        .gap(px(8.0))
        .py(px(16.0))
        .child(
            div()
                .size(px(48.0))
                .rounded(px(24.0))
                .bg(palette.bg_pill)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(icons::NOTIFICATION.svg.as_bytes())
                        .size(px(24.0))
                        .text_color(palette.icon_primary),
                ),
        )
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(Key::MobileDiscussionNotificationsSignInTitle.t(locale)),
        )
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .text_align(ui::TextAlign::Center)
                .child(Key::MobileDiscussionNotificationsSignInText.t(locale)),
        )
        .child(
            div().pt(px(8.0)).child(
                button(
                    SIGN_IN_ID,
                    Key::MobileDiscussionNotificationsSignIn.t(locale),
                    ButtonKind::Primary,
                    false,
                    accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                )
                .w(px(160.0)),
            ),
        )
        .into_any_element()
}

/// The subject of a notification: its document, else its workspace.
fn subject(entry: &Notification) -> Option<&str> {
    let target = &entry.target;
    target
        .doc_title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            target
                .workspace_name
                .as_deref()
                .filter(|name| !name.trim().is_empty())
        })
}

#[allow(clippy::too_many_arguments)]
fn row(
    display_idx: usize,
    idx: usize,
    entry: &Notification,
    utc_offset_minutes: i32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut text = column().gap(px(2.0)).flex_1().min_w(px(0.0)).child(
        div()
            .w_full()
            .truncate()
            .text_size(px(14.0))
            .font_weight(ui::FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(locale_format::notification_kind_title(locale, &entry.kind)),
    );
    if let Some(subject) = subject(entry) {
        text = text.child(
            div()
                .w_full()
                .truncate()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(subject.to_owned()),
        );
    }
    let created = SharedString::from(format_local_ms(entry.created_at_ms, utc_offset_minutes));
    text = text.child(
        div()
            .snapshot(ui::snap_id!("{ROOT}.entry.{idx}.created"), None)
            .snapshot_text(created.as_str())
            .w_full()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .align_start_for(dir)
            .child(created),
    );
    let delete_btn = div()
        .size(px(36.0))
        .flex_shrink(0.0)
        .rounded(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(icons::DELETE.svg.as_bytes())
                .size(px(18.0))
                .text_color(palette.text_secondary),
        );
    let mut line = row_dir(dir)
        .w_full()
        .min_h(px(64.0))
        .px(px(12.0))
        .py(px(10.0))
        .gap(px(8.0))
        .child(
            tappable(
                text,
                format!("{ROOT}.entry.{idx}"),
                accepts_input,
                a11y_bounds,
                cx,
            )
            .flex_1()
            .min_w(px(0.0)),
        )
        .child(tappable(
            delete_btn,
            format!("{ROOT}.read.{idx}"),
            accepts_input,
            a11y_bounds,
            cx,
        ));
    if display_idx > 0 {
        line = line.border_t(px(1.0)).border_color(palette.border);
    }
    line
}

#[cfg(test)]
mod tests {
    use affine_client::remote::{
        Notification, NotificationKind, NotificationLevel, NotificationTarget, Page,
    };
    use affine_i18n::Key;
    use affine_store::{AccountScope, CanonicalOrigin};

    use crate::{
        Locale,
        state::{CollabMessage, NotificationEmptyStatus, NotificationInbox},
    };

    #[test]
    fn empty_inbox_status_tracks_unavailable_loading_failure_pagination_and_empty() {
        let locale = Locale::En;
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        let mut inbox = NotificationInbox {
            scope: Some(scope.clone()),
            ..NotificationInbox::default()
        };
        assert_eq!(
            inbox.empty_status().map(|s| s.label(locale)),
            Some(Key::MobileDiscussionNotificationsUnavailable.t(locale))
        );
        assert!(!inbox.shows_load_more());

        inbox.supported = true;
        assert_eq!(inbox.empty_status(), Some(NotificationEmptyStatus::Loading));
        assert!(!inbox.shows_load_more());

        inbox.message = Some(CollabMessage::error("network failed"));
        assert_eq!(inbox.empty_status(), None);
        assert!(inbox.shows_load_more());

        inbox.message = None;
        inbox.entries.push(Notification {
            id: "n-read".into(),
            kind: NotificationKind::CommentMention,
            level: NotificationLevel::Default,
            read: true,
            created_at_ms: 1,
            updated_at_ms: 1,
            target: NotificationTarget::default(),
        });
        inbox.session.open(scope);
        let req = inbox.session.request().unwrap();
        let q = inbox.session.list_query(20).unwrap();
        assert!(inbox.session.accept_list_page(
            &req,
            &q,
            &Page {
                items: inbox.entries.clone(),
                start_cursor: None,
                end_cursor: Some("cursor-1".into()),
                has_next_page: true,
                total_count: 2,
            },
        ));
        inbox.loaded = true;
        assert_eq!(inbox.empty_status(), None);
        assert!(inbox.shows_load_more());

        let req2 = inbox.session.request().unwrap();
        let q2 = inbox.session.list_query(20).unwrap();
        assert!(inbox.session.accept_list_page(
            &req2,
            &q2,
            &Page {
                items: Vec::new(),
                start_cursor: None,
                end_cursor: None,
                has_next_page: false,
                total_count: 2,
            },
        ));
        assert_eq!(inbox.empty_status(), Some(NotificationEmptyStatus::Empty));
        assert!(!inbox.shows_load_more());
    }
}
