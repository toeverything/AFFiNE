//! Zero-allocation static 23-locale tables and formatters for the desktop page header.

use super::{Locale, LocaleCache, compact_strings, page_header_a, page_header_b};

compact_strings! {
    /// Static translation table for the Page Header, properties table, pickers, and lock pill.
    pub struct PageHeaderStrings {
        pub local_user: str,
        pub no_record: str,
        pub use_this_template: str,
        pub template_banner_notice: str,
        pub add_icon: str,
        pub search_emoji: str,
        pub no_matching_icons: str,
        pub emoji: str,
        pub remove_icon: str,
        pub search_or_create_tag: str,
        pub info: str,
        pub workspace_properties: str,
        pub add_property: str,
        pub config_properties: str,
        pub add_tag_pill: str,
        pub empty: str,
        pub today: str,
        pub tags: str,
        pub doc_mode: str,
        pub journal: str,
        pub template: str,
        pub created: str,
        pub updated: str,
        pub page_width: str,
        pub page: str,
        pub edgeless: str,
        pub standard_width: str,
        pub full_width: str,
        pub prop_text: str,
        pub prop_number: str,
        pub prop_checkbox: str,
        pub prop_date: str,
        pub locked: str,
        pub bi_directional_links: str,
        pub footer_show: str,
        pub footer_hide: str,
        pub backlinks: str,
        pub outgoing_links: str,
        pub no_backlinks: str,
        pub no_outgoing_links: str,
        pub untitled: str,
        pub copied_link_toast: str,
        pub sync_reset_toast: str,
        pub workspace_move_complete_toast: str,
        pub starter_bar_start: str,
        pub all_frames_settings: str,
        pub preview_settings: str,
        pub visibility_and_sort: str,
        pub card_preview: str,
        pub no_matching_workspace_tags: str,
    }
}

/// Return the static page header copy table for `language_code` with zero heap allocations.
pub fn page_header(language_code: &str) -> &'static PageHeaderStrings {
    page_header_for(Locale::parse(language_code))
}

/// Return the static page header copy table for a resolved [`Locale`].
pub fn page_header_for(locale: Locale) -> &'static PageHeaderStrings {
    static TABLES: LocaleCache<PageHeaderStrings> = LocaleCache::new();
    TABLES.get(
        locale,
        &page_header_a::EN,
        page_header_pool,
        PageHeaderStrings::decode,
    )
}

fn page_header_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => page_header_a::ZH_HANS,
        Locale::ZhHant => page_header_a::ZH_HANT,
        Locale::Ja => page_header_a::JA,
        Locale::Ko => page_header_a::KO,
        Locale::De => page_header_a::DE,
        Locale::Fr => page_header_a::FR,
        Locale::Es => page_header_a::ES,
        Locale::PtBr => page_header_a::PT_BR,
        Locale::Ru => page_header_a::RU,
        Locale::Pl => page_header_a::PL,
        Locale::Uk => page_header_a::UK,
        Locale::It => page_header_b::IT,
        Locale::Ca => page_header_b::CA,
        Locale::Da => page_header_b::DA,
        Locale::NbNo => page_header_b::NB_NO,
        Locale::SvSe => page_header_b::SV_SE,
        Locale::Ar => page_header_b::AR,
        Locale::Fa => page_header_b::FA,
        Locale::Tr => page_header_b::TR,
        Locale::Hi => page_header_b::HI,
        Locale::Kk => page_header_b::KK,
        Locale::Ur => page_header_b::UR,
    })
}

/// Localized label for collapsing the extra property rows (`hide N properties`).
pub fn page_header_hide_properties(locale: Locale, count: usize) -> String {
    let one = count == 1;
    match locale {
        Locale::En if one => format!("hide {count} property"),
        Locale::En => format!("hide {count} properties"),
        Locale::ZhHans => format!("隐藏了 {count} 个属性"),
        Locale::ZhHant => format!("隱藏 {count} 個屬性"),
        Locale::Ja => format!("{count} プロパティを非表示"),
        Locale::Ko => format!("{count}개 속성 숨기기"),
        Locale::De if one => format!("{count} Eigenschaft ausblenden"),
        Locale::De => format!("{count} Eigenschaften ausblenden"),
        Locale::Fr if one => format!("masquer {count} propriété"),
        Locale::Fr => format!("masquer {count} propriétés"),
        Locale::Es if one => format!("ocultar {count} propiedad"),
        Locale::Es => format!("ocultar {count} propiedades"),
        Locale::PtBr if one => format!("ocultar {count} propriedade"),
        Locale::PtBr => format!("ocultar {count} propriedades"),
        Locale::Ru if one => format!("скрыть {count} свойство"),
        Locale::Ru => format!("скрыть {count} свойств"),
        Locale::Pl if one => format!("ukryj {count} właściwość"),
        Locale::Pl => format!("ukryj {count} właściwości"),
        Locale::Uk if one => format!("приховати {count} властивість"),
        Locale::Uk => format!("приховати {count} властивостей"),
        Locale::It => format!("nascondi {count} proprietà"),
        Locale::Ca if one => format!("oculta {count} propietat"),
        Locale::Ca => format!("oculta {count} propietats"),
        Locale::Da if one => format!("skjul {count} egenskab"),
        Locale::Da => format!("skjul {count} egenskaber"),
        Locale::NbNo if one => format!("skjul {count} egenskap"),
        Locale::NbNo => format!("skjul {count} egenskaper"),
        Locale::SvSe if one => format!("dölj {count} egenskap"),
        Locale::SvSe => format!("dölj {count} egenskaper"),
        Locale::Ar if one => format!("إخفاء {count} خاصية"),
        Locale::Ar => format!("إخفاء {count} خصائص"),
        Locale::Fa => format!("پنهان کردن {count} ویژگی"),
        Locale::Tr => format!("{count} özelliği gizle"),
        Locale::Hi => format!("{count} प्रॉपर्टी छिपाएं"),
        Locale::Kk => format!("{count} қасиетті жасыр"),
        Locale::Ur if one => format!("چھپائیں {count} پراپرٹی"),
        Locale::Ur => format!("چھپائیں {count} خصوصیات"),
    }
}

/// Localized label for expanding the hidden property rows (`N more properties`).
pub fn page_header_more_properties(locale: Locale, count: usize) -> String {
    let one = count == 1;
    match locale {
        Locale::En if one => format!("{count} more property"),
        Locale::En => format!("{count} more properties"),
        Locale::ZhHans => format!("还有 {count} 个属性"),
        Locale::ZhHant => format!("還有 {count} 個屬性"),
        Locale::Ja => format!("{count} その他のプロパティ"),
        Locale::Ko => format!("{count}개 속성 더 보기"),
        Locale::De if one => format!("{count} weitere Eigenschaft"),
        Locale::De => format!("{count} weitere Eigenschaften"),
        Locale::Fr if one => format!("{count} propriété supplémentaire"),
        Locale::Fr => format!("{count} propriétés supplémentaires"),
        Locale::Es if one => format!("{count} más propiedad"),
        Locale::Es => format!("{count} más propiedades"),
        Locale::PtBr if one => format!("{count} mais propriedade"),
        Locale::PtBr => format!("{count} mais propriedades"),
        Locale::Ru if one => format!("ещё {count} свойство"),
        Locale::Ru => format!("еще {count} свойств"),
        Locale::Pl if one => format!("jeszcze {count} właściwość"),
        Locale::Pl => format!("jeszcze {count} właściwości"),
        Locale::Uk if one => format!("ще {count} властивість"),
        Locale::Uk => format!("ще {count} властивостей"),
        Locale::It if one => format!("{count} altra proprietà"),
        Locale::It => format!("{count} altre proprietà"),
        Locale::Ca if one => format!("{count} propietat més"),
        Locale::Ca => format!("{count} propietats més"),
        Locale::Da if one => format!("{count} mere egenskab"),
        Locale::Da => format!("{count} flere egenskaber"),
        Locale::NbNo if one => format!("{count} egenskap til"),
        Locale::NbNo => format!("{count} egenskaper til"),
        Locale::SvSe if one => format!("{count} mer egenskap"),
        Locale::SvSe => format!("{count} fler egenskaper"),
        Locale::Ar if one => format!("{count} خاصية أخرى"),
        Locale::Ar => format!("{count} المزيد من الخصائص"),
        Locale::Fa => format!("{count} ویژگی دیگر"),
        Locale::Tr if one => format!("{count} özellik daha"),
        Locale::Tr => format!("{count} daha fazla özellik"),
        Locale::Hi => format!("{count} और प्रॉपर्टी"),
        Locale::Kk => format!("тағы {count} қасиет"),
        Locale::Ur if one => format!("{count} مزید پراپرٹی"),
        Locale::Ur => format!("{count} مزید خصوصیات"),
    }
}

/// Localized label for creating a new tag inline inside the tag picker.
pub fn page_header_create_tag(locale: Locale, name: &str) -> String {
    match locale {
        Locale::En => format!("Create \"{name}\""),
        Locale::ZhHans => format!("创建 “{name}”"),
        Locale::ZhHant => format!("建立「{name}」"),
        Locale::Ja => format!("「{name}」を作成"),
        Locale::Ko => format!("\"{name}\" 생성"),
        Locale::De => format!("„{name}“ erstellen"),
        Locale::Fr => format!("Créer « {name} »"),
        Locale::Es => format!("Crear \"{name}\""),
        Locale::PtBr => format!("Criar \"{name}\""),
        Locale::Ru => format!("Создать «{name}»"),
        Locale::Pl => format!("Utwórz „{name}”"),
        Locale::Uk => format!("Створити «{name}»"),
        Locale::It => format!("Crea \"{name}\""),
        Locale::Ca => format!("Crea \"{name}\""),
        Locale::Da => format!("Opret \"{name}\""),
        Locale::NbNo => format!("Opprett «{name}»"),
        Locale::SvSe => format!("Skapa \"{name}\""),
        Locale::Ar => format!("إنشاء \"{name}\""),
        Locale::Fa => format!("ایجاد «{name}»"),
        Locale::Tr => format!("\"{name}\" oluştur"),
        Locale::Hi => format!("\"{name}\" बनाएं"),
        Locale::Kk => format!("\"{name}\" жасау"),
        Locale::Ur => format!("\"{name}\" بنائیں"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            PageHeaderStrings::named_texts,
            page_header_pool,
            PageHeaderStrings::decode,
            page_header_for,
            &[],
        );
    }

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_cover_all_page_header_copy_and_plural_helpers() {
        let en = page_header("en");
        for code in ALL_LOCALES {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let s = page_header(code);
            let fields = [
                (
                    "use_this_template",
                    s.use_this_template,
                    en.use_this_template,
                ),
                (
                    "template_banner_notice",
                    s.template_banner_notice,
                    en.template_banner_notice,
                ),
                ("add_icon", s.add_icon, en.add_icon),
                ("search_emoji", s.search_emoji, en.search_emoji),
                (
                    "no_matching_icons",
                    s.no_matching_icons,
                    en.no_matching_icons,
                ),
                ("emoji", s.emoji, en.emoji),
                ("remove_icon", s.remove_icon, en.remove_icon),
                (
                    "search_or_create_tag",
                    s.search_or_create_tag,
                    en.search_or_create_tag,
                ),
                ("info", s.info, en.info),
                (
                    "workspace_properties",
                    s.workspace_properties,
                    en.workspace_properties,
                ),
                ("add_property", s.add_property, en.add_property),
                (
                    "config_properties",
                    s.config_properties,
                    en.config_properties,
                ),
                ("add_tag_pill", s.add_tag_pill, en.add_tag_pill),
                ("empty", s.empty, en.empty),
                ("today", s.today, en.today),
                ("tags", s.tags, en.tags),
                ("doc_mode", s.doc_mode, en.doc_mode),
                ("journal", s.journal, en.journal),
                ("template", s.template, en.template),
                ("created", s.created, en.created),
                ("updated", s.updated, en.updated),
                ("page_width", s.page_width, en.page_width),
                ("page", s.page, en.page),
                ("edgeless", s.edgeless, en.edgeless),
                ("standard_width", s.standard_width, en.standard_width),
                ("full_width", s.full_width, en.full_width),
                ("prop_text", s.prop_text, en.prop_text),
                ("prop_number", s.prop_number, en.prop_number),
                ("prop_checkbox", s.prop_checkbox, en.prop_checkbox),
                ("prop_date", s.prop_date, en.prop_date),
                ("locked", s.locked, en.locked),
                (
                    "bi_directional_links",
                    s.bi_directional_links,
                    en.bi_directional_links,
                ),
                ("footer_show", s.footer_show, en.footer_show),
                ("footer_hide", s.footer_hide, en.footer_hide),
                ("backlinks", s.backlinks, en.backlinks),
                ("outgoing_links", s.outgoing_links, en.outgoing_links),
                ("no_backlinks", s.no_backlinks, en.no_backlinks),
                (
                    "no_outgoing_links",
                    s.no_outgoing_links,
                    en.no_outgoing_links,
                ),
                ("untitled", s.untitled, en.untitled),
                (
                    "copied_link_toast",
                    s.copied_link_toast,
                    en.copied_link_toast,
                ),
                ("sync_reset_toast", s.sync_reset_toast, en.sync_reset_toast),
                (
                    "workspace_move_complete_toast",
                    s.workspace_move_complete_toast,
                    en.workspace_move_complete_toast,
                ),
            ];
            for (name, val, _) in fields {
                assert!(!val.is_empty(), "{code}.{name} is empty");
            }
            if code != "en" {
                assert_ne!(
                    s.use_this_template, en.use_this_template,
                    "{code}.use_this_template"
                );
                assert_ne!(
                    s.template_banner_notice, en.template_banner_notice,
                    "{code}.template_banner_notice"
                );
                assert_ne!(s.add_icon, en.add_icon, "{code}.add_icon");
                assert_ne!(s.remove_icon, en.remove_icon, "{code}.remove_icon");
                assert_ne!(
                    s.workspace_properties, en.workspace_properties,
                    "{code}.workspace_properties"
                );
                assert_ne!(s.add_property, en.add_property, "{code}.add_property");
                assert_ne!(
                    s.config_properties, en.config_properties,
                    "{code}.config_properties"
                );
                assert_ne!(s.locked, en.locked, "{code}.locked");
                assert_ne!(
                    s.bi_directional_links, en.bi_directional_links,
                    "{code}.bi_directional_links"
                );
                assert_ne!(s.footer_show, en.footer_show, "{code}.footer_show");
                assert_ne!(s.footer_hide, en.footer_hide, "{code}.footer_hide");
                assert_ne!(s.backlinks, en.backlinks, "{code}.backlinks");
                assert_ne!(s.outgoing_links, en.outgoing_links, "{code}.outgoing_links");
                assert_ne!(s.no_backlinks, en.no_backlinks, "{code}.no_backlinks");
                assert_ne!(
                    s.no_outgoing_links, en.no_outgoing_links,
                    "{code}.no_outgoing_links"
                );
                assert_ne!(s.untitled, en.untitled, "{code}.untitled");
                assert_ne!(
                    s.copied_link_toast, en.copied_link_toast,
                    "{code}.copied_link_toast"
                );
                assert_ne!(
                    s.sync_reset_toast, en.sync_reset_toast,
                    "{code}.sync_reset_toast"
                );
                assert_ne!(
                    s.workspace_move_complete_toast, en.workspace_move_complete_toast,
                    "{code}.workspace_move_complete_toast"
                );
                assert_ne!(
                    page_header_hide_properties(locale, 1),
                    page_header_hide_properties(Locale::En, 1),
                    "{code} hide(1)"
                );
                assert_ne!(
                    page_header_hide_properties(locale, 3),
                    page_header_hide_properties(Locale::En, 3),
                    "{code} hide(3)"
                );
                assert_ne!(
                    page_header_more_properties(locale, 1),
                    page_header_more_properties(Locale::En, 1),
                    "{code} more(1)"
                );
                assert_ne!(
                    page_header_more_properties(locale, 3),
                    page_header_more_properties(Locale::En, 3),
                    "{code} more(3)"
                );
                assert_ne!(
                    page_header_create_tag(locale, "Rust"),
                    page_header_create_tag(Locale::En, "Rust"),
                    "{code} create_tag"
                );
            }
        }
        let zh = Locale::ZhHans;
        assert_eq!(page_header_for(zh).use_this_template, "使用此模板");
        assert_eq!(page_header_for(zh).info, "信息");
        assert_eq!(page_header_for(zh).locked, "已锁定");
        assert_eq!(page_header_hide_properties(zh, 3), "隐藏了 3 个属性");
        assert_eq!(page_header_more_properties(zh, 4), "还有 4 个属性");
        assert_eq!(page_header_create_tag(zh, "Rust"), "创建 “Rust”");
    }
}
