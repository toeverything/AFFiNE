//! The `About` page: the server version, a newer release, the read-only server license, and the
//! links of the `0.27` admin panel (GitHub, the issue tracker, the self-host documentation, and
//! the Team plan).

use std::rc::Rc;

use affine_client::{
    admin::{ServerAbout, ServerLicense},
    remote::{LicenseActivationMode, LicenseScopeKind, ServerDeployment},
};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons::{self, IconDef};

use super::{
    AdminEdition,
    view::MODAL_ID,
    widgets::{Tone, action_button, error_line, info_row, page_header, utc_day},
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::PRO_CONTACT_URL,
    settings_modal::{FocusStops, focus_stop, open_external},
};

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
        crate::cloud::PRO_CONTACT_URL,
    ),
];

/// The links in one card, each with its icon, its label, and an arrow.
fn links(locale: Locale, palette: DesktopPalette, show_upgrade_link: bool) -> ui::Div {
    let rows = LINKS
        .iter()
        .filter(|&&(id, _, _, _)| show_upgrade_link || id != "about.upgrade")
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

fn rows(
    about: &ServerAbout,
    edition: AdminEdition,
    locale: Locale,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Vec<ui::Div> {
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
    let license_row = match edition {
        AdminEdition::FreeOss => {
            let prompt = Key::SettingsAdminProImagePrompt.t(locale);
            let contact = Key::SettingsAboutContactTitle.t(locale);
            let stop = focus_stop("desktop.admin.about.pro_contact", stops, window, app);
            let focused = stop.handle.is_focused(window);
            let value = div()
                .snapshot(
                    ui::snap_id!("desktop.admin.about.license"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(prompt)
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(div().text_color(palette.text_secondary).child(prompt))
                .child(
                    div()
                        .id("about.pro_contact")
                        .track_focus(&stop.handle)
                        .snapshot(
                            ui::snap_id!("desktop.admin.about.pro_contact"),
                            Some(ui::snap_id!("{MODAL_ID}")),
                        )
                        .snapshot_text(contact)
                        .text_color(palette.accent)
                        .rounded(px(4.0))
                        .when(focused, |el| el.bg(palette.hover_overlay))
                        .cursor_pointer()
                        .child(contact)
                        .on_click(move |_, _, app| open_external(PRO_CONTACT_URL, app))
                        .on_key_down(move |event, window, app| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                open_external(PRO_CONTACT_URL, app);
                                window.prevent_default();
                                app.stop_propagation();
                            }
                        }),
                );
            Some(info_row(
                Key::SettingsAdminLicense.t(locale),
                value,
                palette,
            ))
        }
        AdminEdition::Allowed => {
            let license = match &about.license {
                None => Key::SettingsAdminLicenseNone.t(locale).to_owned(),
                Some(license) => format_server_license(license, locale),
            };
            let value = div()
                .snapshot(
                    ui::snap_id!("desktop.admin.about.license"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(license.clone())
                .child(license);
            Some(info_row(
                Key::SettingsAdminLicense.t(locale),
                value,
                palette,
            ))
        }
        AdminEdition::Unknown => None,
    };
    let mut rows = vec![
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
    ];
    rows.extend(license_row);
    rows
}

fn format_server_license(license: &ServerLicense, locale: Locale) -> String {
    let mut parts = Vec::new();
    if let Some(mode) = &license.activation_mode {
        let mode_text = match mode {
            LicenseActivationMode::Embedded => Key::CloudBillingLicenseModeEmbedded.t(locale),
            LicenseActivationMode::Offline if license.read_only => {
                Key::CloudBillingLicenseModeOfflineFile.t(locale)
            }
            LicenseActivationMode::Offline => Key::CloudBillingLicenseModeOffline.t(locale),
            LicenseActivationMode::Online => Key::CloudBillingLicenseModeOnline.t(locale),
            LicenseActivationMode::Other(other) => other.as_str(),
        };
        parts.push(mode_text.to_owned());
    }
    if let Some(scope) = &license.scope {
        let scope_text = match scope {
            LicenseScopeKind::Instance => Key::CloudBillingLicenseScopeInstance.t(locale),
            LicenseScopeKind::Workspace => Key::CloudBillingLicenseScopeWorkspace.t(locale),
            LicenseScopeKind::Other(other) => other.as_str(),
        };
        parts.push(scope_text.to_owned());
    }
    if license.read_only {
        parts.push(Key::CloudBillingLicenseReadOnly.t(locale).to_owned());
    }
    if let Some(org) = &license.organization {
        parts.push(org.clone());
    }
    let seats = license.seat_limit.map_or_else(
        || Key::SettingsAdminLicenseUnlimited.t(locale).to_owned(),
        |count| affine_i18n::settings_admin_license_seats(locale, &count),
    );
    parts.push(seats);
    if let Some(ms) = license.expires_at_ms {
        parts.push(affine_i18n::settings_admin_license_expires(
            locale,
            &utc_day(ms),
        ));
    }
    parts.join(" · ")
}

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let edition = shell.read(app).admin_edition();
    let Some((about, about_error, busy)) = shell.read(app).admin.session.as_ref().map(|session| {
        (
            session.about.clone(),
            session.about_error.clone(),
            session.busy,
        )
    }) else {
        return div().into_any_element();
    };
    let body = match &about {
        Some(about) => div()
            .flex()
            .flex_col()
            .children(rows(about, edition, locale, palette, stops, window, app))
            .into_any_element(),
        None if about_error.is_some() => div()
            .flex()
            .child(action_button(
                "about.retry",
                Key::SettingsAdminRetry.t(locale),
                Tone::Plain,
                !busy,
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
    let show_upgrade_link = match edition {
        AdminEdition::FreeOss => true,
        AdminEdition::Allowed => about.as_ref().is_some_and(|info| {
            !info.license.as_ref().is_some_and(|license| {
                license.read_only
                    || matches!(
                        license.activation_mode,
                        Some(LicenseActivationMode::Offline | LicenseActivationMode::Embedded)
                    )
            })
        }),
        AdminEdition::Unknown => false,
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
        .children(error_line(about_error.as_ref(), locale, palette))
        .child(body)
        .child(links(locale, palette, show_upgrade_link))
        .into_any_element()
}
