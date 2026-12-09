//! Zero-allocation static 23-locale tables for docs explorer filters and save-as-collection UI.

use super::{Locale, filters_a, filters_b, workbench_for};

/// Static translation table for docs explorer filter operators and save-as-collection prompt.
pub struct FilterStrings {
    pub save_as_new_collection: &'static str,
    pub collection_name_placeholder: &'static str,
    pub collection_create_tips: &'static str,
    pub save_collection_failed: &'static str,
    pub workspace_readonly: &'static str,
    pub op_after: &'static str,
    pub op_before: &'static str,
    pub op_between: &'static str,
    pub op_last_3_days: &'static str,
    pub op_last_7_days: &'static str,
    pub op_last_15_days: &'static str,
    pub op_last_30_days: &'static str,
    pub op_this_week: &'static str,
    pub op_this_month: &'static str,
    pub op_this_quarter: &'static str,
    pub op_this_year: &'static str,
    pub op_contains_all: &'static str,
    pub op_contains_one_of: &'static str,
    pub op_does_not_contain_all: &'static str,
    pub op_does_not_contain_one_of: &'static str,
    pub op_is_not_empty: &'static str,
    pub op_is_empty: &'static str,
    pub op_contains: &'static str,
}

/// Return the static filter copy table for `language_code` with zero heap allocations.
pub fn filters(language_code: &str) -> &'static FilterStrings {
    filters_for(Locale::parse(language_code))
}

/// Return the static filter copy table for a resolved [`Locale`].
pub const fn filters_for(locale: Locale) -> &'static FilterStrings {
    match locale {
        Locale::En => &filters_a::EN,
        Locale::ZhHans => &filters_a::ZH_HANS,
        Locale::ZhHant => &filters_a::ZH_HANT,
        Locale::Ja => &filters_a::JA,
        Locale::Ko => &filters_a::KO,
        Locale::De => &filters_a::DE,
        Locale::Fr => &filters_a::FR,
        Locale::Es => &filters_a::ES,
        Locale::PtBr => &filters_a::PT_BR,
        Locale::Ru => &filters_a::RU,
        Locale::Pl => &filters_a::PL,
        Locale::Uk => &filters_a::UK,
        Locale::It => &filters_b::IT,
        Locale::Ca => &filters_b::CA,
        Locale::Da => &filters_b::DA,
        Locale::NbNo => &filters_b::NB_NO,
        Locale::SvSe => &filters_b::SV_SE,
        Locale::Ar => &filters_b::AR,
        Locale::Fa => &filters_b::FA,
        Locale::Tr => &filters_b::TR,
        Locale::Hi => &filters_b::HI,
        Locale::Kk => &filters_b::KK,
        Locale::Ur => &filters_b::UR,
    }
}

/// Return the localized label for a system filter operator `method`.
pub fn filter_method_label(locale: Locale, method: &str) -> &'static str {
    let t = workbench_for(locale);
    let f = filters_for(locale);
    match method {
        "is" => t.is_label,
        "is-not" => t.is_not_label,
        "after" => f.op_after,
        "before" => f.op_before,
        "between" => f.op_between,
        "last-3-days" => f.op_last_3_days,
        "last-7-days" => f.op_last_7_days,
        "last-15-days" => f.op_last_15_days,
        "last-30-days" => f.op_last_30_days,
        "this-week" => f.op_this_week,
        "this-month" => f.op_this_month,
        "this-quarter" => f.op_this_quarter,
        "this-year" => f.op_this_year,
        "include" | "include-all" => f.op_contains_all,
        "include-any-of" => f.op_contains_one_of,
        "not-include-all" => f.op_does_not_contain_all,
        "not-include-any-of" => f.op_does_not_contain_one_of,
        "is-not-empty" => f.op_is_not_empty,
        "is-empty" => f.op_is_empty,
        "match" => f.op_contains,
        _ => "unknown",
    }
}
