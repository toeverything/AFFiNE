//! The `About` page: the server version, a newer release, the read-only server license, and the
//! links of the `0.27` admin panel (GitHub, the issue tracker, the self-host documentation, and
//! the Team plan).

use std::rc::Rc;

use affine_client::{admin::ServerAbout, remote::ServerDeployment};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons::{self, IconDef};

use super::{
    view::MODAL_ID,
    widgets::{Tone, action_button, error_line, info_row, page_header, utc_day},
};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView};

const GITHUB_URL: &str = "https://github.com/toeverything/AFFiNE";

/// The links of the page, as the `0.27` admin panel lists them.
const LINKS: [(&str, Key, IconDef, &str); 4] = [
    (
        "about.github",
        Key::SettingsAdminAboutStar,
        icons::GITHUB,
        GITHUB_URL,
    ),
    (
        "about.issues",
        Key::SettingsAdminIssues,
        icons::WARNING,
        "https://github.com/toeverything/AFFiNE/issues",
    ),
    (
        "about.docs",
        Key::SettingsAdminAboutDocs,
        icons::ALL_DOCS,
        "https://docs.affine.pro/docs/self-host-affine",
    ),
    (
        "about.upgrade",
        Key::SettingsAdminAboutUpgradeTeam,
        icons::CLOUD_WORKSPACE,
        "https://affine.pro/pricing/?type=selfhost#table",
    ),
];

/// The links in one card, each with its icon, its label, and an arrow.
fn links(locale: Locale, palette: DesktopPalette) -> ui::Div {
    let rows = LINKS
        .iter()
        .enumerate()
        .map(|(index, &(id, label, icon, url))| {
            let label = label.t(locale);
            div()
                .id(id)
                .snapshot(
                    ui::snap_id!("desktop.admin.{id}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(label)
                .h(px(40.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .text_size(px(14.0))
                .cursor_pointer()
                .when(index > 0, |row| {
                    row.border_t_1().border_color(palette.border)
                })
                .hover(move |style| style.bg(palette.hover_overlay))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.icon_secondary),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(
                    svg()
                        .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                        .size(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.icon_secondary),
                )
                .on_click(move |_, _, app| app.open_url(url))
        });
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .children(rows)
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
                        .snapshot(
                            ui::snap_id!("desktop.admin.about.release"),
                            Some(ui::snap_id!("{MODAL_ID}")),
                        )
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
                .snapshot(
                    ui::snap_id!("desktop.admin.about.version"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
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
                .snapshot(
                    ui::snap_id!("desktop.admin.about.license"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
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
        None if session.about_error.is_some() => div()
            .flex()
            .child(action_button(
                "about.retry",
                Key::SettingsAdminRetry.t(locale),
                Tone::Plain,
                !session.busy,
                &shell.downgrade(),
                palette,
                Rc::new(|view, _, cx| view.read_admin_about(cx)),
            ))
            .into_any_element(),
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
        .child(links(locale, palette))
        .into_any_element()
}
