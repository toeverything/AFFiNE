//! Version information and links from the About page.

use ui::{App, Div, InteractiveElement, ParentElement, Styled, Window, div, px, svg};
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, section},
    i18n::SettingsStrings,
    navigation::action,
    pages::setting_row,
};

const APP_VERSION: &str = "0.27.5";
const COMMUNITY: &[(&str, &str, &str)] = &[
    (
        "desktop.settings.about.github",
        "GitHub",
        "https://github.com/toeverything/AFFiNE",
    ),
    (
        "desktop.settings.about.x",
        "X",
        "https://twitter.com/AffineOfficial",
    ),
    (
        "desktop.settings.about.discord",
        "Discord",
        "https://affine.pro/redirect/discord",
    ),
    (
        "desktop.settings.about.youtube",
        "YouTube",
        "https://www.youtube.com/@affinepro",
    ),
    (
        "desktop.settings.about.reddit",
        "Reddit",
        "https://www.reddit.com/r/Affine/",
    ),
];
const LEGAL: &[(&str, &str, &str)] = &[
    (
        "desktop.settings.about.privacy",
        "Privacy Policy",
        "https://affine.pro/privacy",
    ),
    (
        "desktop.settings.about.terms",
        "Terms of Service",
        "https://affine.pro/terms",
    ),
];

impl SettingsModal {
    pub(super) fn about_sections(
        &self,
        t: &SettingsStrings,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let web = cfg!(target_family = "wasm") || self.shell.read(app).state().web_chrome;
        let versions = [("app", "AFFiNE"), ("editor", t.editor_version)]
            .into_iter()
            .map(|(id, name)| {
                setting_row(name, APP_VERSION, palette)
                    .snapshot(
                        ui::snap_id!("desktop.settings.about.version.{id}"),
                        Some(MODAL_ID),
                    )
                    .snapshot_text(ui::snap_id!("{name}\n{APP_VERSION}"))
            })
            .chain(std::iter::once(
                setting_row(
                    "Updates",
                    if web {
                        "Updates are managed by this site."
                    } else {
                        "Automatic updates are unavailable in this build."
                    },
                    palette,
                )
                .snapshot("desktop.settings.about.updates", Some(MODAL_ID)),
            ));
        let mut rows = |links: &'static [(&str, &str, &str)]| {
            let items: Vec<_> = links
                .iter()
                .map(|&(id, name, url)| {
                    action(id, palette, stops, window, app, move |_, app| {
                        app.open_url(url)
                    })
                    .snapshot_text(name)
                    .h(px(30.0))
                    .px(px(8.0))
                    .gap(px(6.0))
                    .text_color(palette.accent)
                    .child(name)
                    .child(
                        svg()
                            .data(icons::OPEN_IN_NEW.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent),
                    )
                })
                .collect();
            div().flex().flex_wrap().gap(px(8.0)).children(items)
        };
        vec![
            section(Some(t.version_section), versions, palette),
            section(Some("Community"), [rows(COMMUNITY)], palette),
            section(Some("Legal"), [rows(LEGAL)], palette),
        ]
    }
}
