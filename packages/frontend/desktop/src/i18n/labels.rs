//! Static per-locale workbench helper labels covering all 23 locales.

use super::{Locale, LocaleCache, compact_strings, labels_a, labels_b, workbench_for};
use crate::{ThemePreference, quick_search::QuickCommandId};

compact_strings! {
    pub(super) struct HelperLabels {
        pub tag_singular: str,
        pub done: str,
        pub trash_footer_hint: str,
        pub trash_delete_confirm_title: str,
        pub trash_delete_failed: str,
        pub select: str,
        pub display: str,
        pub explorer_no_documents: str,
        pub add_rules: str,
        pub open_in_center_peek: str,
        pub no_workspace_tags: str,
        pub found_zero_results: str,
        pub list_view_options: str,
        pub card_view_options: str,
        pub icon: str,
        pub ordering: str,
        pub sort: str,
        pub quick_actions: str,
        pub none: str,
        pub journal: str,
        pub not_journal: str,
        pub no_rules: str,
        pub bool_true: str,
        pub bool_false: str,
        pub title_asc: str,
        pub title_desc: str,
        pub cmd_color_system: str,
        pub cmd_color_dark: str,
        pub cmd_color_light: str,
        pub cmd_filter_tag: str,
        pub cmd_today_journal: str,
    }
}

fn labels_for(locale: Locale) -> &'static HelperLabels {
    static TABLES: LocaleCache<HelperLabels> = LocaleCache::new();
    TABLES.get(locale, &labels_a::EN, labels_pool, HelperLabels::decode)
}

fn labels_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => labels_a::ZH_HANS,
        Locale::ZhHant => labels_a::ZH_HANT,
        Locale::Ja => labels_a::JA,
        Locale::Ko => labels_a::KO,
        Locale::De => labels_a::DE,
        Locale::Fr => labels_a::FR,
        Locale::Es => labels_a::ES,
        Locale::PtBr => labels_a::PT_BR,
        Locale::Ru => labels_a::RU,
        Locale::Pl => labels_a::PL,
        Locale::Uk => labels_a::UK,
        Locale::It => labels_b::IT,
        Locale::Ca => labels_b::CA,
        Locale::Da => labels_b::DA,
        Locale::NbNo => labels_b::NB_NO,
        Locale::SvSe => labels_b::SV_SE,
        Locale::Ar => labels_b::AR,
        Locale::Fa => labels_b::FA,
        Locale::Tr => labels_b::TR,
        Locale::Hi => labels_b::HI,
        Locale::Kk => labels_b::KK,
        Locale::Ur => labels_b::UR,
    })
}

pub fn tag_singular(locale: Locale) -> &'static str {
    labels_for(locale).tag_singular
}
pub fn done_label(locale: Locale) -> &'static str {
    labels_for(locale).done
}
pub fn trash_footer_hint(locale: Locale) -> &'static str {
    labels_for(locale).trash_footer_hint
}
pub fn trash_delete_confirm_title(locale: Locale) -> &'static str {
    labels_for(locale).trash_delete_confirm_title
}
pub fn trash_delete_failed(locale: Locale) -> &'static str {
    labels_for(locale).trash_delete_failed
}
pub fn select_label(locale: Locale) -> &'static str {
    labels_for(locale).select
}
pub fn display_label(locale: Locale) -> &'static str {
    labels_for(locale).display
}
pub fn explorer_no_documents(locale: Locale) -> &'static str {
    labels_for(locale).explorer_no_documents
}
pub fn add_rules_label(locale: Locale) -> &'static str {
    labels_for(locale).add_rules
}
pub fn open_in_center_peek(locale: Locale) -> &'static str {
    labels_for(locale).open_in_center_peek
}
pub fn no_workspace_tags(locale: Locale) -> &'static str {
    labels_for(locale).no_workspace_tags
}
pub fn found_zero_results(locale: Locale) -> &'static str {
    labels_for(locale).found_zero_results
}
pub fn list_view_options(locale: Locale) -> &'static str {
    labels_for(locale).list_view_options
}
pub fn card_view_options(locale: Locale) -> &'static str {
    labels_for(locale).card_view_options
}
pub fn icon_label(locale: Locale) -> &'static str {
    labels_for(locale).icon
}
pub fn ordering_label(locale: Locale) -> &'static str {
    labels_for(locale).ordering
}
pub fn sort_label(locale: Locale) -> &'static str {
    labels_for(locale).sort
}
pub fn quick_actions_label(locale: Locale) -> &'static str {
    labels_for(locale).quick_actions
}
pub fn none_label(locale: Locale) -> &'static str {
    labels_for(locale).none
}
pub fn journal_label(locale: Locale) -> &'static str {
    labels_for(locale).journal
}
pub fn not_journal_label(locale: Locale) -> &'static str {
    labels_for(locale).not_journal
}
pub fn no_rules_label(locale: Locale) -> &'static str {
    labels_for(locale).no_rules
}

pub fn bool_label(locale: Locale, value: bool) -> &'static str {
    let l = labels_for(locale);
    if value { l.bool_true } else { l.bool_false }
}

pub fn title_order_label(locale: Locale, ascending: bool) -> &'static str {
    let l = labels_for(locale);
    if ascending { l.title_asc } else { l.title_desc }
}

pub fn quick_command_label(locale: Locale, cmd: QuickCommandId) -> &'static str {
    let t = workbench_for(locale);
    let l = labels_for(locale);
    match cmd {
        QuickCommandId::NewPage => t.cmd_new_page,
        QuickCommandId::NewEdgeless => t.cmd_new_edgeless,
        QuickCommandId::SetPageWidth(crate::doc_store::PageWidth::Standard) => {
            t.cmd_page_width_standard
        }
        QuickCommandId::SetPageWidth(crate::doc_store::PageWidth::Full) => t.cmd_page_width_full,
        QuickCommandId::ColorMode(ThemePreference::System) => l.cmd_color_system,
        QuickCommandId::ColorMode(ThemePreference::Dark) => l.cmd_color_dark,
        QuickCommandId::ColorMode(ThemePreference::Light) => l.cmd_color_light,
        QuickCommandId::FilterDocsByTag => l.cmd_filter_tag,
        QuickCommandId::OpenTodayJournal => l.cmd_today_journal,
        QuickCommandId::ToggleSidebar => super::shell_menu_for(locale).desktop.collapse_sidebar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            HelperLabels::named_texts,
            labels_pool,
            HelperLabels::decode,
            labels_for,
            &[],
        );
    }
}
