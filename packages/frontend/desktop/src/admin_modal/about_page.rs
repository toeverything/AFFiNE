//! The `About` page: the server version, a newer release, the read-only server license, and the
//! links to the documentation and the issue tracker.

use affine_client::{admin::ServerAbout, remote::ServerDeployment};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use ui_i18n::Locale;

use super::{
    view::MODAL_ID,
    widgets::{error_line, info_row, page_header},
};
use crate::{DesktopPalette, DesktopShellView};

const DOCS_URL: &str = "https://docs.affine.pro/self-host-affine";
const ISSUES_URL: &str = "https://github.com/toeverything/AFFiNE/issues";

/// The day of `ms` after the Unix epoch, as `YYYY-MM-DD` in UTC.
pub(super) fn utc_day(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Civil date from days (H. Hinnant, `civil_from_days`).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn link(
    id: &'static str,
    label: &'static str,
    url: &'static str,
    palette: DesktopPalette,
) -> impl IntoElement {
    div()
        .id(id)
        .snapshot(ui::snap_id!("desktop.admin.{id}"), Some(MODAL_ID))
        .snapshot_text(label)
        .h(px(28.0))
        .flex()
        .items_center()
        .text_size(px(14.0))
        .text_color(palette.accent)
        .cursor_pointer()
        .hover(|style| style.underline())
        .child(label)
        .on_click(move |_, _, app| app.open_url(url))
}

fn rows(about: &ServerAbout, locale: Locale, palette: DesktopPalette) -> Vec<ui::Div> {
    let deployment = match about.deployment {
        Some(ServerDeployment::Selfhosted) => Key::SettingsAdminDeploymentSelfhosted.t(locale),
        Some(ServerDeployment::Cloud) => Key::SettingsAdminDeploymentCloud.t(locale),
        None => "—",
    };
    let upgrade = match &about.available_upgrade {
        Some(release) => {
            let url = release.url.clone();
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(affine_i18n::settings_admin_upgrade_available(
                    locale,
                    &release.version,
                ))
                .child(
                    div()
                        .id("about.release")
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .snapshot(ui::snap_id!("desktop.admin.about.release"), Some(MODAL_ID))
                        .text_color(palette.accent)
                        .cursor_pointer()
                        .child(Key::SettingsAdminUpgradeView.t(locale))
                        .on_click(move |_, _, app| app.open_url(&url)),
                )
                .into_any_element()
        }
        None => Key::SettingsAdminUpToDate.t(locale).into_any_element(),
    };
    let license = match &about.license {
        None => Key::SettingsAdminLicenseNone.t(locale).to_owned(),
        Some(license) => {
            let seats = license.seat_limit.map_or_else(
                || Key::SettingsAdminLicenseUnlimited.t(locale).to_owned(),
                |count| affine_i18n::settings_admin_license_seats(locale, &count),
            );
            match license.expires_at_ms {
                Some(ms) => format!(
                    "{seats} · {}",
                    affine_i18n::settings_admin_license_expires(locale, &utc_day(ms))
                ),
                None => seats,
            }
        }
    };
    vec![
        info_row(
            Key::SettingsAdminServerVersion.t(locale),
            div()
                .snapshot(ui::snap_id!("desktop.admin.about.version"), Some(MODAL_ID))
                .snapshot_text(about.server_version.clone())
                .child(about.server_version.clone()),
            palette,
        ),
        info_row(
            Key::SettingsAdminDeployment.t(locale),
            div().child(deployment),
            palette,
        ),
        div()
            .py(px(10.0))
            .border_b_1()
            .border_color(palette.border)
            .text_size(px(14.0))
            .child(upgrade),
        info_row(
            Key::SettingsAdminLicense.t(locale),
            div()
                .snapshot(ui::snap_id!("desktop.admin.about.license"), Some(MODAL_ID))
                .snapshot_text(license.clone())
                .child(license),
            palette,
        ),
    ]
}

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    app: &mut App,
) -> AnyElement {
    let Some(session) = &shell.read(app).admin.session else {
        return div().into_any_element();
    };
    let body = match &session.about {
        Some(about) => div()
            .flex()
            .flex_col()
            .children(rows(about, locale, palette))
            .into_any_element(),
        None if session.about_error.is_some() => div().into_any_element(),
        None => div()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::SettingsAdminLoading.t(locale))
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(20.0))
        .child(page_header(
            Key::SettingsAdminAboutTitle.t(locale),
            None,
            palette,
        ))
        .children(error_line(session.about_error.as_ref(), locale, palette))
        .child(body)
        .child(
            div()
                .flex()
                .gap(px(24.0))
                .child(link(
                    "about.docs",
                    Key::SettingsAdminDocs.t(locale),
                    DOCS_URL,
                    palette,
                ))
                .child(link(
                    "about.issues",
                    Key::SettingsAdminIssues.t(locale),
                    ISSUES_URL,
                    palette,
                )),
        )
        .into_any_element()
}
