//! `Notifications` sheet of the bell: a sign-in prompt without a signed-in account, else the
//! unread and read notifications, `Mark all as read`, a `Mark as read` control on each unread row,
//! and `Load more`. A tap on a row leads to the workspace, document, comment thread, or invitation of its typed target.

use affine_client::remote::Notification;
use ui::{Context, Direction, IntoElement, ParentElement, Styled, div, px, svg};
use ui_tokens::icons;

use crate::state::MobileAppState;
use crate::strings::MobileStrings;

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{ButtonKind, button, card, column, message_line, note, tappable},
    format_utc_ms, row_dir,
};

const ROOT: &str = "mobile.sheet.notifications";
pub(crate) const SIGN_IN_ID: &str = "mobile.sheet.notifications.sign_in";

pub(super) fn render_notifications_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let d = strings.discussion;
    let inbox = &state.discussion.inbox;
    if inbox.scope().is_none() {
        return sign_in_prompt(accepts_input, palette, strings, a11y_bounds, cx);
    }
    if !inbox.available() {
        return div()
            .w_full()
            .py(px(16.0))
            .child(note(empty_inbox_message(inbox, strings), palette, dir))
            .into_any_element();
    }
    let unread = inbox.unread();
    let mut body = column().child(
        row_dir(dir)
            .w_full()
            .gap(px(8.0))
            .px(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(d.unread.replace("{count}", &unread.to_string())),
            )
            .child(
                button(
                    "mobile.sheet.notifications.read_all",
                    d.mark_all_read,
                    ButtonKind::Secondary,
                    inbox.busy || (unread == 0 && !inbox.may_have_more_unread()),
                    accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                )
                .w(px(150.0))
                .h(px(36.0)),
            ),
    );
    if let Some(message) = &inbox.message {
        body = body.child(message_line(
            "mobile.sheet.notifications.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    if inbox.entries.is_empty() {
        let text = empty_inbox_message(inbox, strings);
        body = body.child(div().w_full().py(px(16.0)).child(note(text, palette, dir)));
    } else {
        let mut list = card(palette);
        for (idx, entry) in inbox.entries.iter().enumerate() {
            list = list.child(row(
                idx,
                entry,
                accepts_input && !inbox.busy,
                palette,
                dir,
                strings,
                a11y_bounds,
                cx,
            ));
        }
        body = body.child(list);
    }
    if inbox.has_more() || (inbox.message.is_some() && !inbox.loaded) {
        body = body.child(button(
            "mobile.sheet.notifications.load_more",
            strings.collab.load_more,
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
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let d = strings.discussion;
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
                .child(d.notifications_sign_in_title),
        )
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .text_align(ui::TextAlign::Center)
                .child(d.notifications_sign_in_text),
        )
        .child(
            div().pt(px(8.0)).child(
                button(
                    SIGN_IN_ID,
                    d.notifications_sign_in,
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
    idx: usize,
    entry: &Notification,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let d = strings.discussion;
    let mut text = column().gap(px(2.0)).flex_1().min_w(px(0.0)).child(
        div()
            .w_full()
            .truncate()
            .text_size(px(14.0))
            .font_weight(if entry.read {
                ui::FontWeight::NORMAL
            } else {
                ui::FontWeight::SEMIBOLD
            })
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(d.kind_title(&entry.kind)),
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
    text = text.child(
        div()
            .w_full()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .align_start_for(dir)
            .child(format_utc_ms(entry.created_at_ms)),
    );
    let dot = div()
        .w(px(8.0))
        .h(px(8.0))
        .mt(px(6.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .bg(if entry.read {
            ui::transparent_black()
        } else {
            palette.accent
        });
    let open = row_dir(dir)
        .flex_1()
        .min_w(px(0.0))
        .items_start()
        .gap(px(10.0))
        .child(dot)
        .child(text);
    let mut line = row_dir(dir)
        .w_full()
        .min_h(px(64.0))
        .px(px(12.0))
        .py(px(10.0))
        .gap(px(8.0))
        .child(tappable(
            open,
            format!("{ROOT}.entry.{idx}"),
            accepts_input,
            a11y_bounds,
            cx,
        ));
    if !entry.read {
        let read = div()
            .h(px(32.0))
            .px(px(10.0))
            .flex_shrink(0.0)
            .rounded(px(8.0))
            .bg(palette.bg_pill)
            .flex()
            .items_center()
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .child(d.mark_read);
        line = line.child(tappable(
            read,
            format!("{ROOT}.read.{idx}"),
            accepts_input,
            a11y_bounds,
            cx,
        ));
    }
    if idx > 0 {
        line = line.border_t(px(1.0)).border_color(palette.border);
    }
    line
}

fn empty_inbox_message(
    inbox: &crate::state::NotificationInbox,
    strings: &'static MobileStrings,
) -> &'static str {
    let d = strings.discussion;
    if !inbox.available() {
        d.notifications_unavailable
    } else if inbox.loaded {
        d.notifications_empty
    } else {
        strings.collab.reader_loading
    }
}

#[cfg(test)]
mod tests {
    use super::empty_inbox_message;
    use crate::{MobileLocale, state::NotificationInbox};

    #[test]
    fn empty_inbox_distinguishes_unavailable_from_loaded_empty_and_loading() {
        use affine_store::{AccountScope, CanonicalOrigin};
        let strings = MobileLocale::En.strings();
        let mut inbox = NotificationInbox {
            scope: Some(AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "alice".into(),
            }),
            ..NotificationInbox::default()
        };
        assert_eq!(
            empty_inbox_message(&inbox, strings),
            strings.discussion.notifications_unavailable
        );

        inbox.supported = true;
        assert_eq!(
            empty_inbox_message(&inbox, strings),
            strings.collab.reader_loading
        );

        inbox.loaded = true;
        assert_eq!(
            empty_inbox_message(&inbox, strings),
            strings.discussion.notifications_empty
        );
        assert_eq!(
            strings.discussion.notifications_empty,
            "No new notifications"
        );
    }
}
