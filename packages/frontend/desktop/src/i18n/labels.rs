//! Static per-locale workbench helper labels covering all 23 locales.

use super::{Locale, labels_a, labels_b, workbench_for};
use crate::{ThemePreference, quick_search::QuickCommandId};

pub(super) struct HelperLabels {
    pub tag_singular: &'static str,
    pub done: &'static str,
    pub trash_footer_hint: &'static str,
    pub trash_delete_confirm_title: &'static str,
    pub trash_delete_failed: &'static str,
    pub select: &'static str,
    pub display: &'static str,
    pub explorer_no_documents: &'static str,
    pub add_rules: &'static str,
    pub open_in_center_peek: &'static str,
    pub no_workspace_tags: &'static str,
    pub found_zero_results: &'static str,
    pub list_view_options: &'static str,
    pub card_view_options: &'static str,
    pub icon: &'static str,
    pub ordering: &'static str,
    pub sort: &'static str,
    pub quick_actions: &'static str,
    pub none: &'static str,
    pub journal: &'static str,
    pub not_journal: &'static str,
    pub no_rules: &'static str,
    pub bool_true: &'static str,
    pub bool_false: &'static str,
    pub title_asc: &'static str,
    pub title_desc: &'static str,
    pub cmd_color_system: &'static str,
    pub cmd_color_dark: &'static str,
    pub cmd_color_light: &'static str,
    pub cmd_filter_tag: &'static str,
    pub cmd_today_journal: &'static str,
}

const fn labels_for(locale: Locale) -> &'static HelperLabels {
    match locale {
        Locale::En => &labels_a::EN,
        Locale::ZhHans => &labels_a::ZH_HANS,
        Locale::ZhHant => &labels_a::ZH_HANT,
        Locale::Ja => &labels_a::JA,
        Locale::Ko => &labels_a::KO,
        Locale::De => &labels_a::DE,
        Locale::Fr => &labels_a::FR,
        Locale::Es => &labels_a::ES,
        Locale::PtBr => &labels_a::PT_BR,
        Locale::Ru => &labels_a::RU,
        Locale::Pl => &labels_a::PL,
        Locale::Uk => &labels_a::UK,
        Locale::It => &labels_b::IT,
        Locale::Ca => &labels_b::CA,
        Locale::Da => &labels_b::DA,
        Locale::NbNo => &labels_b::NB_NO,
        Locale::SvSe => &labels_b::SV_SE,
        Locale::Ar => &labels_b::AR,
        Locale::Fa => &labels_b::FA,
        Locale::Tr => &labels_b::TR,
        Locale::Hi => &labels_b::HI,
        Locale::Kk => &labels_b::KK,
        Locale::Ur => &labels_b::UR,
    }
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
