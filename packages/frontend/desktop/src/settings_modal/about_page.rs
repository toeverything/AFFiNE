//! Version information, contact links, community cards, and legal links for the About page.

use ui::{App, Div, FontWeight, InteractiveElement, ParentElement, Styled, Window, div, px, svg};
use ui_tokens::{brand_icons, icons};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, section},
    i18n::SettingsStrings,
    navigation::action,
    pages::setting_row,
};
use crate::{DesktopFlexExt, DesktopPalette, i18n::Locale};

const APP_VERSION: &str = "0.27.5";

struct AboutStrings {
    contact_title: &'static str,
    contact_website: &'static str,
    contact_community: &'static str,
    community_title: &'static str,
    legal_title: &'static str,
    legal_privacy: &'static str,
    legal_tos: &'static str,
}

const ABOUT_EN: AboutStrings = AboutStrings {
    contact_title: "Contact us",
    contact_website: "Official website",
    contact_community: "AFFiNE community",
    community_title: "Communities",
    legal_title: "Legal Info",
    legal_privacy: "Privacy",
    legal_tos: "Terms of use",
};

const ABOUT_ZH_HANS: AboutStrings = AboutStrings {
    contact_title: "联系我们",
    contact_website: "官网",
    contact_community: "AFFiNE 社区",
    community_title: "社区",
    legal_title: "法律信息",
    legal_privacy: "隐私",
    legal_tos: "使用条款",
};

const ABOUT_ZH_HANT: AboutStrings = AboutStrings {
    contact_title: "聯絡我們",
    contact_website: "官方網站",
    contact_community: "AFFiNE 社群",
    community_title: "社群",
    legal_title: "法律資訊",
    legal_privacy: "隱私",
    legal_tos: "使用條款",
};

const ABOUT_JA: AboutStrings = AboutStrings {
    contact_title: "お問い合わせ",
    contact_website: "公式サイト",
    contact_community: "AFFiNEコミュニティ",
    community_title: "コミュニティ",
    legal_title: "法的情報",
    legal_privacy: "プライバシー",
    legal_tos: "利用規約",
};

const ABOUT_KO: AboutStrings = AboutStrings {
    contact_title: "문의하기",
    contact_website: "공식 웹사이트",
    contact_community: "AFFiNE 커뮤니티",
    community_title: "커뮤니티",
    legal_title: "법적 정보",
    legal_privacy: "개인정보 보호",
    legal_tos: "이용 약관",
};

const ABOUT_FR: AboutStrings = AboutStrings {
    contact_title: "Contactez-nous",
    contact_website: "Site officiel",
    contact_community: "Communauté AFFiNE",
    community_title: "Communautés",
    legal_title: "Mentions légales",
    legal_privacy: "Confidentialité",
    legal_tos: "Conditions générales d'utilisation",
};

const ABOUT_DE: AboutStrings = AboutStrings {
    contact_title: "Kontaktiere uns",
    contact_website: "Offizielle Website",
    contact_community: "AFFiNE Community",
    community_title: "Communities",
    legal_title: "Rechtliche Infos",
    legal_privacy: "Datenschutz",
    legal_tos: "Nutzungsbedingungen",
};

const ABOUT_ES: AboutStrings = AboutStrings {
    contact_title: "Contáctanos",
    contact_website: "Página web oficial",
    contact_community: "Comunidad de AFFiNE",
    community_title: "Comunidades",
    legal_title: "Información Legal",
    legal_privacy: "Privacidad",
    legal_tos: "Términos de Uso",
};

const ABOUT_PT_BR: AboutStrings = AboutStrings {
    contact_title: "Entre em contato conosco",
    contact_website: "Site oficial",
    contact_community: "Comunidade AFFiNE",
    community_title: "Comunidades",
    legal_title: "Informações Legais",
    legal_privacy: "Privacidade",
    legal_tos: "Termos de uso",
};

fn about_strings(language_code: &str) -> &'static AboutStrings {
    match Locale::parse(language_code) {
        Locale::ZhHans => &ABOUT_ZH_HANS,
        Locale::ZhHant => &ABOUT_ZH_HANT,
        Locale::Ja => &ABOUT_JA,
        Locale::Ko => &ABOUT_KO,
        Locale::Fr => &ABOUT_FR,
        Locale::De => &ABOUT_DE,
        Locale::Es => &ABOUT_ES,
        Locale::PtBr => &ABOUT_PT_BR,
        _ => &ABOUT_EN,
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
        t: &SettingsStrings,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let state = self.shell.read(app).state();
        let about = about_strings(&state.display_language);
        let app_row = div()
            .flex()
            .items_center()
            .gap(px(20.0))
            .snapshot(
                ui::snap_id!("desktop.settings.about.version.app"),
                Some(MODAL_ID),
            )
            .snapshot_text(ui::snap_id!("AFFiNE\n{APP_VERSION}"))
            .child(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.about.app_icon"),
                        Some(MODAL_ID),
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
        let editor_row = setting_row(t.editor_version, APP_VERSION, palette)
            .snapshot(
                ui::snap_id!("desktop.settings.about.version.editor"),
                Some(MODAL_ID),
            )
            .snapshot_text(ui::snap_id!("{}\n{APP_VERSION}", t.editor_version));
        let versions = [app_row, editor_row];
        let contact: Vec<_> = [
            (
                "desktop.settings.about.website",
                about.contact_website,
                "https://affine.pro",
            ),
            (
                "desktop.settings.about.community",
                about.contact_community,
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
                about.legal_privacy,
                "https://affine.pro/privacy",
            ),
            (
                "desktop.settings.about.terms",
                about.legal_tos,
                "https://affine.pro/terms",
            ),
        ]
        .into_iter()
        .map(|(id, label, url)| inline_link(id, label, url, palette, stops, window, app))
        .collect();
        let legal = div().flex().flex_col().gap(px(4.0)).children(legal);
        vec![
            section(Some(t.version_section), versions, palette),
            section(Some(about.contact_title), [contact], palette),
            section(Some(about.community_title), [community_grid], palette),
            section(Some(about.legal_title), [legal], palette),
        ]
    }
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::settings_modal::{pages::Page, tests::Session};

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

    #[test]
    fn about_strings_cover_all_supported_languages() {
        for lang in crate::settings_modal::language::supported_languages() {
            if !crate::settings_modal::i18n::has_translation(lang.code())
                || lang.code().eq_ignore_ascii_case("en")
            {
                continue;
            }
            let s = about_strings(lang.code());
            let pairs = [
                ("contact_title", s.contact_title, ABOUT_EN.contact_title),
                (
                    "contact_website",
                    s.contact_website,
                    ABOUT_EN.contact_website,
                ),
                (
                    "contact_community",
                    s.contact_community,
                    ABOUT_EN.contact_community,
                ),
                (
                    "community_title",
                    s.community_title,
                    ABOUT_EN.community_title,
                ),
                ("legal_title", s.legal_title, ABOUT_EN.legal_title),
                ("legal_privacy", s.legal_privacy, ABOUT_EN.legal_privacy),
                ("legal_tos", s.legal_tos, ABOUT_EN.legal_tos),
            ];
            for (field, actual, en) in pairs {
                if lang.code().eq_ignore_ascii_case("de") && field == "community_title" {
                    assert!(!actual.is_empty(), "{field} in {}", lang.code());
                    continue;
                }
                assert_ne!(actual, en, "missing {field} for {}", lang.code());
            }
        }
    }
}
