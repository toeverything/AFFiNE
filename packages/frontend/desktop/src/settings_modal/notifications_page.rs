//! The `Notifications` page: the email notification switches of the active account.

use std::rc::Rc;

use affine_client::{auth::AccountAccess, remote::RemoteError};
use affine_i18n::Key;
use ui::{
    App, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    px,
};
use ui_i18n::Locale;

use crate::DesktopFlexExt as _;

use super::{
    MODAL_ID, SettingsModal,
    account_security::retry_button,
    controls::{FocusStops, control_row, focus_stop, section},
    template_picker::toggle_switch,
};
use crate::{
    DesktopPalette,
    cloud::{NotificationMail, SettingsError, view::action_button},
};

const SIGN_IN_ID: &str = "desktop.settings.notifications.sign_in";
const RETRY_ID: &str = "desktop.settings.notifications.retry";

/// The text of a settings error in the display language. It never shows protocol details.
pub(super) fn settings_error_text(error: &SettingsError, locale: Locale) -> &'static str {
    match error {
        SettingsError::Busy => Key::SettingsCloudErrBusy.t(locale),
        SettingsError::Remote(RemoteError::TransientNetwork) => {
            Key::SettingsCloudErrNetwork.t(locale)
        }
        SettingsError::Remote(RemoteError::RateLimited { .. }) => {
            Key::SettingsCloudErrRateLimited.t(locale)
        }
        SettingsError::Remote(RemoteError::SessionExpired | RemoteError::AccountDeleted) => {
            Key::SettingsCloudErrSession.t(locale)
        }
        SettingsError::Remote(RemoteError::PermissionRevoked | RemoteError::ReadOnly) => {
            Key::SettingsCloudErrPermission.t(locale)
        }
        SettingsError::Remote(_) => Key::SettingsCloudErrUnexpected.t(locale),
    }
}

/// A red line with `text`, with a snapshot ID for tests and audits.
pub(super) fn error_line(id: ui::SnapshotId, text: &'static str, palette: DesktopPalette) -> Div {
    div()
        .snapshot(id, Some(ui::snap_id!("{MODAL_ID}")))
        .snapshot_text(text)
        .min_w_0()
        .flex_1()
        .text_size(px(13.0))
        .line_height(px(20.0))
        .text_color(palette.danger)
        .child(text)
}

impl NotificationMail {
    fn id(self) -> &'static str {
        match self {
            Self::Mention => "desktop.settings.notifications.mention",
            Self::Invitation => "desktop.settings.notifications.invites",
            Self::Comment => "desktop.settings.notifications.comments",
        }
    }

    fn labels(self, locale: Locale) -> (&'static str, &'static str) {
        match self {
            Self::Mention => (
                Key::SettingsCloudMention.t(locale),
                Key::SettingsCloudMentionDesc.t(locale),
            ),
            Self::Invitation => (
                Key::SettingsCloudInvites.t(locale),
                Key::SettingsCloudInvitesDesc.t(locale),
            ),
            Self::Comment => (
                Key::SettingsCloudComments.t(locale),
                Key::SettingsCloudCommentsDesc.t(locale),
            ),
        }
    }
}

impl SettingsModal {
    pub(super) fn notification_sections(
        &self,
        locale: Locale,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let mode = self.shell.read(app).state().theme;
        let view = self.shell.read(app);
        let Some(scope) = view.cloud.active_scope.clone() else {
            return Vec::new();
        };
        if view.cloud.access(&scope) != AccountAccess::Active {
            let stop = focus_stop(SIGN_IN_ID, stops, window, app);
            let shell = self.shell.downgrade();
            let key_shell = shell.clone();
            let (click_scope, key_scope) = (scope.clone(), scope);
            let key_stop = stop.clone();
            let button = action_button(
                SIGN_IN_ID,
                Key::SettingsGeneralAccountSignIn.t(locale),
                palette,
                true,
                false,
            )
            .track_focus(&stop.handle)
            .snapshot_focused(stop.handle.is_focused(window))
            .relative()
            .on_click(move |_, _, app| {
                let scope = click_scope.clone();
                let _ = shell.update(app, |view, cx| {
                    view.open_cloud_sign_in(None, Some(scope), String::new(), cx)
                });
            })
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    key_stop.reveal(window);
                    let scope = key_scope.clone();
                    let _ = key_shell.update(app, |view, cx| {
                        view.open_cloud_sign_in(None, Some(scope), String::new(), cx)
                    });
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(stop.probe());
            let hint = div()
                .snapshot(
                    ui::snap_id!("desktop.settings.notifications.signed_out"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(Key::SettingsCloudNotificationsSignIn.t(locale))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(12.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .child(Key::SettingsCloudNotificationsSignIn.t(locale)),
                )
                .child(button);
            return vec![section(
                Some(Key::SettingsCloudEmailSection.t(locale)),
                [hint],
                palette,
            )];
        }
        let entry = view
            .cloud
            .settings
            .notifications
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        if entry.settings.is_none() && !entry.loading && entry.error.is_none() {
            let fetch_scope = scope.clone();
            self.shell.update(app, |view, cx| {
                view.fetch_notification_settings(fetch_scope, cx)
            });
        }
        let mut rows = Vec::new();
        match (&entry.settings, &entry.error) {
            (None, Some(error)) => {
                let shell = self.shell.downgrade();
                let retry_scope = scope.clone();
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(error_line(
                            ui::snap_id!("desktop.settings.notifications.error"),
                            settings_error_text(error, locale),
                            palette,
                        ))
                        .child(retry_button(
                            RETRY_ID,
                            Key::SettingsCloudRetry.t(locale),
                            palette,
                            stops,
                            window,
                            app,
                            move |app| {
                                let scope = retry_scope.clone();
                                let _ = shell.update(app, |view, cx| {
                                    view.fetch_notification_settings(scope, cx)
                                });
                            },
                        )),
                );
            }
            (None, None) => rows.push(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.notifications.loading"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(Key::SettingsCloudLoading.t(locale)),
            ),
            (Some(_), Some(error)) => rows.push(error_line(
                ui::snap_id!("desktop.settings.notifications.error"),
                settings_error_text(error, locale),
                palette,
            )),
            (Some(_), None) => {}
        }
        let disabled = entry.settings.is_none() || entry.saving;
        for mail in NotificationMail::ALL {
            let checked = entry
                .settings
                .as_ref()
                .is_some_and(|settings| mail.get(settings));
            let shell = self.shell.downgrade();
            let toggle_scope = scope.clone();
            let switch = toggle_switch(
                mail.id(),
                checked,
                disabled,
                mode,
                stops,
                window,
                app,
                Rc::new(move |value, app| {
                    let scope = toggle_scope.clone();
                    let _ = shell.update(app, |view, cx| {
                        view.set_notification_mail(scope, mail, value, cx)
                    });
                }),
            );
            let (name, description) = mail.labels(locale);
            rows.push(control_row(name, description, switch, stacked, palette));
        }
        vec![section(
            Some(Key::SettingsCloudEmailSection.t(locale)),
            rows,
            palette,
        )]
    }
}
