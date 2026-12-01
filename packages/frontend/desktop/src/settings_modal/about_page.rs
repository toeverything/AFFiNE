//! Version information, contact links, community cards, and legal links for the About page.

use affine_i18n::Key;
use ui::{App, Div, FontWeight, InteractiveElement, ParentElement, Styled, Window, div, px, svg};
use ui_i18n::Locale;
use ui_tokens::{brand_icons, icons};

use super::{
    MODAL_ID, SettingsModal,
    billing_page::open_external,
    controls::{FocusStops, section},
    navigation::action,
    pages::setting_row,
};
use crate::{DesktopFlexExt, DesktopPalette, cloud::DesktopReleaseChannel};

const APP_VERSION: &str = "0.27.5";

const WHATS_NEW_ID: &str = "desktop.settings.about.whats_new";

/// Open the changelog of the build channel, as `What's new` does.
pub(crate) fn open_changelog(app: &mut App) {
    open_external(changelog_url(DesktopReleaseChannel::build()), app);
}

fn changelog_url(channel: DesktopReleaseChannel) -> &'static str {
    match channel {
        DesktopReleaseChannel::Stable => "https://affine.pro/what-is-new",
        DesktopReleaseChannel::Beta | DesktopReleaseChannel::Canary => {
            "https://github.com/toeverything/AFFiNE/releases"
        }
    }
}

struct CommunityItem {
    id: &'static str,
    name: &'static str,
    url: &'static str,
    icon_svg: &'static str,
}

const COMMUNITY: &[CommunityItem] = &[
    CommunityItem {
        id: "desktop.settings.about.github",
        name: "GitHub",
        url: "https://github.com/toeverything/AFFiNE",
        icon_svg: icons::GITHUB.svg,
    },
    CommunityItem {
        id: "desktop.settings.about.x",
        name: "X",
        url: "https://twitter.com/AffineOfficial",
        icon_svg: brand_icons::X.svg,
    },
    CommunityItem {
        id: "desktop.settings.about.discord",
        name: "Discord",
        url: "https://affine.pro/redirect/discord",
        icon_svg: brand_icons::DISCORD.svg,
    },
    CommunityItem {
        id: "desktop.settings.about.youtube",
        name: "YouTube",
        url: "https://www.youtube.com/@affinepro",
        icon_svg: brand_icons::YOUTUBE.svg,
    },
    CommunityItem {
        id: "desktop.settings.about.reddit",
        name: "Reddit",
        url: "https://www.reddit.com/r/Affine/",
        icon_svg: brand_icons::REDDIT.svg,
    },
];

fn inline_link(
    id: &'static str,
    label: &'static str,
    url: &'static str,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let link = action(id, palette, stops, window, app, move |_, app| {
        app.open_url(url)
    })
    .snapshot_text(label)
    .h(px(24.0))
    .gap(px(5.0))
    .child(
        div()
            .text_size(px(14.0))
            .line_height(px(18.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .child(label),
    )
    .child(
        svg()
            .data(icons::OPEN_IN_NEW.svg.as_bytes())
            .size(px(16.0))
            .flex_shrink(0.0)
            .text_color(palette.text_secondary),
    );
    div().flex().items_start().child(link)
}

fn community_card(
    item: &'static CommunityItem,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let url = item.url;
    let card = action(item.id, palette, stops, window, app, move |_, app| {
        app.open_url(url)
    })
    .snapshot_text(item.name)
    .w(px(84.0))
    .flex_col()
    .items_center()
    .justify_center()
    .gap(px(2.0))
    .px(px(8.0))
    .py(px(6.0))
    .border_color(palette.border)
    .child(
        svg()
            .data(item.icon_svg.as_bytes())
            .size(px(24.0))
            .flex_shrink(0.0)
            .text_color(palette.text_primary),
    )
    .child(
        div()
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(palette.text_primary)
            .whitespace_nowrap()
            .child(item.name),
    );
    div().child(card)
}

impl SettingsModal {
    pub(super) fn about_sections(
        &self,
        locale: Locale,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let app_row = div()
            .flex()
            .items_center()
            .gap(px(20.0))
            .snapshot(
                ui::snap_id!("desktop.settings.about.version.app"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(ui::snap_id!("AFFiNE\n{APP_VERSION}"))
            .child(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.about.app_icon"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .size(px(56.0))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .data(icons::LOGO_1.svg.as_bytes())
                            .size(px(56.0))
                            .text_color(palette.text_primary),
                    ),
            )
            .child(setting_row("AFFiNE", APP_VERSION, palette));
        let editor_row = setting_row(
            Key::SettingsGeneralEditorVersion.t(locale),
            APP_VERSION,
            palette,
        )
        .snapshot(
            ui::snap_id!("desktop.settings.about.version.editor"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(ui::snap_id!(
            "{}\n{APP_VERSION}",
            Key::SettingsGeneralEditorVersion.t(locale)
        ));
        let mut versions = vec![app_row, editor_row];
        if cfg!(not(target_arch = "wasm32")) {
            let label = Key::SettingsAboutChangelogTitle.t(locale);
            let description = Key::SettingsAboutChangelogDesc.t(locale);
            versions.push(
                div().child(
                    action(WHATS_NEW_ID, palette, stops, window, app, |_, app| {
                        open_changelog(app);
                    })
                    .snapshot_text(ui::snap_id!("{label}\n{description}"))
                    .justify_between()
                    .gap(px(12.0))
                    .child(setting_row(label, description, palette).min_w_0())
                    .child(
                        svg()
                            .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                            .size(px(24.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_primary),
                    ),
                ),
            );
        }
        let contact: Vec<_> = [
            (
                "desktop.settings.about.website",
                Key::SettingsAboutContactWebsite.t(locale),
                "https://affine.pro",
            ),
            (
                "desktop.settings.about.community",
                Key::SettingsAboutContactCommunity.t(locale),
                "https://affine.pro/redirect/discord",
            ),
        ]
        .into_iter()
        .map(|(id, label, url)| inline_link(id, label, url, palette, stops, window, app))
        .collect();
        let contact = div().flex().flex_col().gap(px(4.0)).children(contact);
        let community_cards: Vec<_> = COMMUNITY
            .iter()
            .map(|item| community_card(item, palette, stops, window, app))
            .collect();
        let community_grid = div()
            .flex()
            .flex_wrap()
            .gap(px(11.0))
            .children(community_cards);
        let legal: Vec<_> = [
            (
                "desktop.settings.about.privacy",
                Key::SettingsAboutLegalPrivacy.t(locale),
                "https://affine.pro/privacy",
            ),
            (
                "desktop.settings.about.terms",
                Key::SettingsAboutLegalTos.t(locale),
                "https://affine.pro/terms",
            ),
        ]
        .into_iter()
        .map(|(id, label, url)| inline_link(id, label, url, palette, stops, window, app))
        .collect();
        let legal = div().flex().flex_col().gap(px(4.0)).children(legal);
        vec![
            section(
                Some(Key::SettingsGeneralVersionSection.t(locale)),
                versions,
                palette,
            ),
            section(
                Some(Key::SettingsAboutContactTitle.t(locale)),
                [contact],
                palette,
            ),
            section(
                Some(Key::SettingsAboutCommunityTitle.t(locale)),
                [community_grid],
                palette,
            ),
            section(
                Some(Key::SettingsAboutLegalTitle.t(locale)),
                [legal],
                palette,
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui_tokens::ThemeMode;

    use super::{WHATS_NEW_ID, changelog_url};
    use crate::cloud::{DesktopReleaseChannel, ExternalUrlObserver};

    use crate::settings_modal::{pages::Page, tests::Session};

    #[test]
    fn whats_new_opens_the_build_channels_changelog_by_click_and_keyboard() {
        let app = Session::new(1280, 800, ThemeMode::Light);
        app.click(Page::About.id());
        let urls: Rc<RefCell<Vec<String>>> = Rc::default();
        let observed = urls.clone();
        app.shell(move |_, _, cx| {
            cx.set_global(ExternalUrlObserver(Box::new(move |url| {
                observed.borrow_mut().push(url.to_owned());
            })));
        });
        app.click(WHATS_NEW_ID);
        assert!(app.press_key("enter"));
        let url = changelog_url(DesktopReleaseChannel::build());
        assert_eq!(urls.borrow().as_slice(), [url, url]);
        for (channel, expected) in [
            (
                DesktopReleaseChannel::Stable,
                "https://affine.pro/what-is-new",
            ),
            (
                DesktopReleaseChannel::Beta,
                "https://github.com/toeverything/AFFiNE/releases",
            ),
            (
                DesktopReleaseChannel::Canary,
                "https://github.com/toeverything/AFFiNE/releases",
            ),
        ] {
            assert_eq!(changelog_url(channel), expected);
        }
    }

    #[test]
    fn about_renders_contact_community_cards_and_legal_rows() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let app = Session::new(1280, 800, theme);
            app.click(Page::About.id());
            app.shell(|_, _, cx| cx.notify());
            app.window.request_frame();
            app.shell(|_, window, _| {
                let snap = window.frame_snapshot();
                let violations: Vec<_> = ui::audit_frame_snapshot(snap)
                    .into_iter()
                    .filter(|v| v.element_id.starts_with("desktop.settings."))
                    .collect();
                assert_eq!(violations, Vec::new(), "{theme:?}");
                for id in [
                    "desktop.settings.about.version.app",
                    "desktop.settings.about.app_icon",
                    "desktop.settings.about.version.editor",
                    WHATS_NEW_ID,
                    "desktop.settings.about.website",
                    "desktop.settings.about.community",
                    "desktop.settings.about.github",
                    "desktop.settings.about.x",
                    "desktop.settings.about.discord",
                    "desktop.settings.about.youtube",
                    "desktop.settings.about.reddit",
                    "desktop.settings.about.privacy",
                    "desktop.settings.about.terms",
                ] {
                    assert!(snap.elements.contains_key(id), "missing {id} in {theme:?}");
                }
                assert!(
                    !snap.elements.contains_key("desktop.settings.about.updates"),
                    "unexpected updates row in {theme:?}"
                );
                let row_bounds = snap.elements["desktop.settings.about.version.app"].bounds;
                let icon_bounds = snap.elements["desktop.settings.about.app_icon"].bounds;
                assert!(
                    (icon_bounds.x - row_bounds.x).abs() <= 1.0,
                    "app icon should sit at left edge of row in {theme:?}: icon={icon_bounds:?} row={row_bounds:?}"
                );
                assert!(
                    (icon_bounds.width - 56.0).abs() <= 0.5,
                    "{theme:?}: {icon_bounds:?}"
                );
                assert!(
                    (icon_bounds.height - 56.0).abs() <= 0.5,
                    "{theme:?}: {icon_bounds:?}"
                );
            });
        }
    }
}
