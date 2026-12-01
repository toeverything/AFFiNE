//! The cloud rows of the workspace `Preference` page: the workspace storage quota for every
//! member, and the sharing switches for the owner.

use std::rc::Rc;

use affine_client::{auth::AccountAccess, remote::WorkspaceSharingPatch};
use affine_i18n::Key;
use ui::{App, Div, FontWeight, InteractiveElement, ParentElement, Styled, Window, div, px};
use ui_i18n::Locale;

use crate::DesktopFlexExt as _;

use super::{
    MODAL_ID, SettingsModal,
    account_security::{format_quota_bytes, retry_button},
    controls::{FocusStops, control_row, section},
    notifications_page::{error_line, settings_error_text},
    template_picker::toggle_switch,
};

const QUOTA_RETRY_ID: &str = "desktop.settings.preference.storage.retry";
const SHARING_RETRY_ID: &str = "desktop.settings.preference.sharing.retry";
const URL_PREVIEW_ID: &str = "desktop.settings.preference.url_preview";
const SHARING_ID: &str = "desktop.settings.preference.sharing";

impl SettingsModal {
    /// The storage section of an active cloud workspace, and its sharing section when `owner`.
    /// The web `0.27.5` places sharing before the workspace actions; the storage quota follows them.
    pub(super) fn workspace_cloud_sections(
        &self,
        locale: Locale,
        owner: bool,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> (Option<Div>, Option<Div>) {
        let palette = self.palette;
        let mode = self.shell.read(app).state().theme;
        let view = self.shell.read(app);
        let Some((scope, workspace_id, _, _)) = view.active_cloud_workspace() else {
            return (None, None);
        };
        if view.cloud.access(&scope) != AccountAccess::Active {
            return (None, None);
        }
        let entry = view
            .cloud
            .settings
            .workspace
            .clone()
            .filter(|ws| ws.scope == scope && ws.workspace_id == workspace_id);
        let idle = |value: bool, loading: bool, failed: bool| !value && !loading && !failed;
        let want_quota = entry.as_ref().is_none_or(|ws| {
            idle(
                ws.quota.is_some(),
                ws.quota_loading,
                ws.quota_error.is_some(),
            )
        });
        let want_sharing = owner
            && entry.as_ref().is_none_or(|ws| {
                idle(
                    ws.sharing.is_some(),
                    ws.sharing_loading,
                    ws.sharing_error.is_some(),
                )
            });
        if want_quota || want_sharing {
            self.shell.update(app, |view, cx| {
                view.fetch_workspace_settings(want_quota, want_sharing, cx)
            });
        }
        let entry = entry.unwrap_or_else(|| {
            let mut fresh = crate::cloud::WorkspaceSettingsState::empty(scope, workspace_id);
            fresh.quota_loading = want_quota;
            fresh.sharing_loading = want_sharing;
            fresh
        });

        let quota = match (&entry.quota, &entry.quota_error) {
            (Some(quota), _) => {
                let used = quota.storage_used_bytes;
                let limit = quota.storage_limit_bytes;
                let ratio = if limit > 0 {
                    (used as f64 / limit as f64).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let summary = format!("{}/{}", format_quota_bytes(used), format_quota_bytes(limit));
                let details = format!(
                    "{}: {} / {}  ·  {}: {}",
                    Key::SettingsCloudMembers.t(locale),
                    quota.member_count,
                    quota.member_limit,
                    Key::SettingsCloudVersionHistory.t(locale),
                    affine_i18n::settings_cloud_days(
                        locale,
                        &(quota.history_period_seconds / 86_400)
                    ),
                );
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.preference.storage"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(summary.clone())
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(12.0))
                            .line_height(px(20.0))
                            .child(
                                div()
                                    .text_color(palette.text_secondary)
                                    .child(Key::SettingsCloudSpaceUsed.t(locale)),
                            )
                            .child(div().font_weight(FontWeight::MEDIUM).child(summary)),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .bg(palette.bg_pill)
                            .overflow_hidden()
                            .child(div().h_full().w(ui::relative(ratio)).rounded(px(4.0)).bg(
                                if ratio >= 0.9 {
                                    palette.danger
                                } else {
                                    palette.accent
                                },
                            )),
                    )
                    .child(
                        div()
                            .snapshot(
                                ui::snap_id!("desktop.settings.preference.storage.details"),
                                Some(ui::snap_id!("{MODAL_ID}")),
                            )
                            .snapshot_text(details.clone())
                            .text_size(px(12.0))
                            .line_height(px(20.0))
                            .text_color(palette.text_secondary)
                            .child(details),
                    )
            }
            (None, Some(error)) => {
                let shell = self.shell.downgrade();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(error_line(
                        ui::snap_id!("desktop.settings.preference.storage.error"),
                        settings_error_text(error, locale),
                        palette,
                    ))
                    .child(retry_button(
                        QUOTA_RETRY_ID,
                        Key::SettingsCloudRetry.t(locale),
                        palette,
                        stops,
                        window,
                        app,
                        move |app| {
                            let _ = shell.update(app, |view, cx| {
                                view.fetch_workspace_settings(true, false, cx)
                            });
                        },
                    ))
            }
            (None, None) => div()
                .snapshot(
                    ui::snap_id!("desktop.settings.preference.storage.loading"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(Key::SettingsCloudLoading.t(locale)),
        };
        let storage = Some(section(
            Some(Key::SettingsCloudWorkspaceStorage.t(locale)),
            [quota],
            palette,
        ));
        if !owner {
            return (storage, None);
        }

        // The switches wait for the loaded values, so they never show a guessed state.
        let Some(sharing) = entry.sharing else {
            let row = match &entry.sharing_error {
                Some(error) => {
                    let shell = self.shell.downgrade();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(error_line(
                            ui::snap_id!("desktop.settings.preference.sharing.error"),
                            settings_error_text(error, locale),
                            palette,
                        ))
                        .child(retry_button(
                            SHARING_RETRY_ID,
                            Key::SettingsCloudRetry.t(locale),
                            palette,
                            stops,
                            window,
                            app,
                            move |app| {
                                let _ = shell.update(app, |view, cx| {
                                    view.fetch_workspace_settings(false, true, cx)
                                });
                            },
                        ))
                }
                None => div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.preference.sharing.loading"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(Key::SettingsCloudLoading.t(locale)),
            };
            return (
                storage,
                Some(section(
                    Some(Key::SettingsCloudSharingSection.t(locale)),
                    [row],
                    palette,
                )),
            );
        };
        let disabled = entry.sharing_loading || entry.sharing_saving;
        let mut rows = Vec::new();
        if let Some(error) = &entry.sharing_error {
            rows.push(error_line(
                ui::snap_id!("desktop.settings.preference.sharing.error"),
                settings_error_text(error, locale),
                palette,
            ));
        }
        for (id, name, desc, checked, patch) in [
            (
                URL_PREVIEW_ID,
                Key::SettingsCloudUrlPreview.t(locale),
                Key::SettingsCloudUrlPreviewDesc.t(locale),
                sharing.url_preview_enabled,
                (|value| WorkspaceSharingPatch {
                    url_preview_enabled: Some(value),
                    ..Default::default()
                }) as fn(bool) -> WorkspaceSharingPatch,
            ),
            (
                SHARING_ID,
                Key::SettingsCloudWorkspaceSharing.t(locale),
                Key::SettingsCloudWorkspaceSharingDesc.t(locale),
                sharing.sharing_enabled,
                |value| WorkspaceSharingPatch {
                    sharing_enabled: Some(value),
                    ..Default::default()
                },
            ),
        ] {
            let shell = self.shell.downgrade();
            let switch = toggle_switch(
                id,
                checked,
                disabled,
                mode,
                stops,
                window,
                app,
                Rc::new(move |value, app| {
                    let _ = shell.update(app, |view, cx| {
                        view.update_workspace_sharing(patch(value), cx)
                    });
                }),
            );
            rows.push(control_row(name, desc, switch, stacked, palette));
        }
        (
            storage,
            Some(section(
                Some(Key::SettingsCloudSharingSection.t(locale)),
                rows,
                palette,
            )),
        )
    }
}
