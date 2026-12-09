//! Zero-allocation static 23-locale tables and formatters for the document history modal.

use super::{Locale, history_a, history_b};

/// Static translation table for the document version history preview and diff controls.
pub(crate) struct HistoryStrings {
    pub(crate) changes: &'static str,
    pub(crate) collaborator: &'static str,
    pub(crate) close: &'static str,
    pub(crate) loading: &'static str,
    pub(crate) loading_list: &'static str,
    pub(crate) loading_snapshot: &'static str,
    pub(crate) empty_list: &'static str,
    pub(crate) read_only: &'static str,
    pub(crate) select_preview: &'static str,
    pub(crate) select_changes: &'static str,
    pub(crate) restore_prompt: &'static str,
    pub(crate) confirm_restore: &'static str,
    pub(crate) restoring: &'static str,
    pub(crate) empty_snapshot: &'static str,
    pub(crate) title_change: &'static str,
    pub(crate) no_block_changes: &'static str,
    pub(crate) properties: &'static str,
    pub(crate) previous_properties: &'static str,
    pub(crate) restored_properties: &'static str,
    pub(crate) added: &'static str,
    pub(crate) removed: &'static str,
    pub(crate) modified: &'static str,
}

/// Return the static document history copy table for a resolved [`Locale`].
pub(crate) const fn history_for(locale: Locale) -> &'static HistoryStrings {
    match locale {
        Locale::En => &history_a::EN,
        Locale::ZhHans => &history_a::ZH_HANS,
        Locale::ZhHant => &history_a::ZH_HANT,
        Locale::Ja => &history_a::JA,
        Locale::Ko => &history_a::KO,
        Locale::De => &history_a::DE,
        Locale::Fr => &history_a::FR,
        Locale::Es => &history_a::ES,
        Locale::PtBr => &history_a::PT_BR,
        Locale::Ru => &history_a::RU,
        Locale::Pl => &history_a::PL,
        Locale::Uk => &history_a::UK,
        Locale::It => &history_b::IT,
        Locale::Ca => &history_b::CA,
        Locale::Da => &history_b::DA,
        Locale::NbNo => &history_b::NB_NO,
        Locale::SvSe => &history_b::SV_SE,
        Locale::Ar => &history_b::AR,
        Locale::Fa => &history_b::FA,
        Locale::Tr => &history_b::TR,
        Locale::Hi => &history_b::HI,
        Locale::Kk => &history_b::KK,
        Locale::Ur => &history_b::UR,
    }
}

pub(crate) fn omitted_preview_blocks(locale: Locale, shown: usize, omitted: usize) -> String {
    match locale {
        Locale::En => format!("Showing first {shown} blocks ({omitted} more omitted)."),
        Locale::ZhHans => format!("仅显示前 {shown} 个块（已省略其余 {omitted} 个）。"),
        Locale::ZhHant => format!("僅顯示前 {shown} 個區塊（已省略其餘 {omitted} 個）。"),
        Locale::Ja => format!("最初の {shown} ブロックを表示中（他 {omitted} 件を省略）。"),
        Locale::Ko => format!("처음 {shown}개 블록 표시 중({omitted}개 더 생략됨)."),
        Locale::De => {
            format!("Die ersten {shown} Blöcke werden angezeigt ({omitted} weitere ausgelassen).")
        }
        Locale::Fr => format!("Affichage des {shown} premiers blocs ({omitted} autres omis)."),
        Locale::Es => format!("Mostrando los primeros {shown} bloques ({omitted} más omitidos)."),
        Locale::PtBr => format!("Exibindo os primeiros {shown} blocos ({omitted} omitidos)."),
        Locale::Ru => format!("Показаны первые {shown} блоков (ещё {omitted} скрыто)."),
        Locale::Pl => format!("Wyświetlono pierwsze {shown} bloków (pominięto jeszcze {omitted})."),
        Locale::Uk => format!("Показано перші {shown} блоків (ще {omitted} пропущено)."),
        Locale::It => {
            format!("Visualizzazione dei primi {shown} blocchi ({omitted} altri omessi).")
        }
        Locale::Ca => format!("Es mostren els primers {shown} blocs ({omitted} més omesos)."),
        Locale::Da => format!("Viser de første {shown} blokke ({omitted} flere udeladt)."),
        Locale::NbNo => format!("Viser de første {shown} blokkene ({omitted} flere utelatt)."),
        Locale::SvSe => format!("Visar de första {shown} blocken ({omitted} fler utelämnade)."),
        Locale::Ar => format!("عرض أول {shown} كتل (تم حذف {omitted} أخرى)."),
        Locale::Fa => format!("نمایش {shown} بلوک اول ({omitted} مورد دیگر حذف شد)."),
        Locale::Tr => format!("İlk {shown} blok gösteriliyor ({omitted} blok daha gizlendi)."),
        Locale::Hi => format!("पहले {shown} ब्लॉक दिखाए जा रहे हैं ({omitted} और छिपाए गए)।"),
        Locale::Kk => {
            format!("Алғашқы {shown} блок көрсетілуде (тағы {omitted} өткізіп жіберілді).")
        }
        Locale::Ur => format!("پہلے {shown} بلاکس دکھائے جا رہے ہیں ({omitted} مزید حذف کیے گئے)۔"),
    }
}

pub(crate) fn omitted_diff_blocks(locale: Locale, shown: usize, omitted: usize) -> String {
    match locale {
        Locale::En => format!("Showing first {shown} changed blocks ({omitted} more omitted)."),
        Locale::ZhHans => format!("仅显示前 {shown} 个变更块（已省略其余 {omitted} 个）。"),
        Locale::ZhHant => format!("僅顯示前 {shown} 個變更區塊（已省略其餘 {omitted} 個）。"),
        Locale::Ja => format!("最初の {shown} 件の変更ブロックを表示中（他 {omitted} 件を省略）。"),
        Locale::Ko => format!("처음 {shown}개 변경 블록 표시 중({omitted}개 더 생략됨)."),
        Locale::De => format!(
            "Die ersten {shown} geänderten Blöcke werden angezeigt ({omitted} weitere ausgelassen)."
        ),
        Locale::Fr => {
            format!("Affichage des {shown} premiers blocs modifiés ({omitted} autres omis).")
        }
        Locale::Es => {
            format!("Mostrando los primeros {shown} bloques modificados ({omitted} más omitidos).")
        }
        Locale::PtBr => {
            format!("Exibindo os primeiros {shown} blocos alterados ({omitted} omitidos).")
        }
        Locale::Ru => format!("Показаны первые {shown} изменённых блоков (ещё {omitted} скрыто)."),
        Locale::Pl => format!(
            "Wyświetlono pierwsze {shown} zmienionych bloków (pominięto jeszcze {omitted})."
        ),
        Locale::Uk => format!("Показано перші {shown} змінених блоків (ще {omitted} пропущено)."),
        Locale::It => format!(
            "Visualizzazione dei primi {shown} blocchi modificati ({omitted} altri omessi)."
        ),
        Locale::Ca => {
            format!("Es mostren els primers {shown} blocs modificats ({omitted} més omesos).")
        }
        Locale::Da => format!("Viser de første {shown} ændrede blokke ({omitted} flere udeladt)."),
        Locale::NbNo => {
            format!("Viser de første {shown} endrede blokkene ({omitted} flere utelatt).")
        }
        Locale::SvSe => {
            format!("Visar de första {shown} ändrade blocken ({omitted} fler utelämnade).")
        }
        Locale::Ar => format!("عرض أول {shown} كتل متغيرة (تم حذف {omitted} أخرى)."),
        Locale::Fa => format!("نمایش {shown} بلوک تغییریافته اول ({omitted} مورد دیگر حذف شد)."),
        Locale::Tr => {
            format!("Değişen ilk {shown} blok gösteriliyor ({omitted} blok daha gizlendi).")
        }
        Locale::Hi => format!("पहले {shown} बदले गए ब्लॉक दिखाए जा रहे हैं ({omitted} और छिपाए गए)।"),
        Locale::Kk => {
            format!("Өзгерген алғашқы {shown} блок көрсетілуде (тағы {omitted} өткізіп жіберілді).")
        }
        Locale::Ur => {
            format!("پہلے {shown} تبدیل شدہ بلاکس دکھائے جا رہے ہیں ({omitted} مزید حذف کیے گئے)۔")
        }
    }
}

pub(crate) fn omitted_diff_lines(locale: Locale, omitted: usize) -> String {
    match locale {
        Locale::En => format!("{omitted} more lines omitted."),
        Locale::ZhHans => format!("已省略其余 {omitted} 行。"),
        Locale::ZhHant => format!("已省略其餘 {omitted} 行。"),
        Locale::Ja => format!("他 {omitted} 行を省略。"),
        Locale::Ko => format!("{omitted}줄 더 생략됨."),
        Locale::De => format!("{omitted} weitere Zeilen ausgelassen."),
        Locale::Fr => format!("{omitted} autres lignes omises."),
        Locale::Es => format!("{omitted} líneas más omitidas."),
        Locale::PtBr => format!("Mais {omitted} linhas omitidas."),
        Locale::Ru => format!("Скрыто ещё {omitted} строк."),
        Locale::Pl => format!("Pominięto jeszcze {omitted} wierszy."),
        Locale::Uk => format!("Пропущено ще {omitted} рядків."),
        Locale::It => format!("{omitted} altre righe omesse."),
        Locale::Ca => format!("{omitted} línies més omeses."),
        Locale::Da => format!("{omitted} flere linjer udeladt."),
        Locale::NbNo => format!("{omitted} flere linjer utelatt."),
        Locale::SvSe => format!("{omitted} fler rader utelämnade."),
        Locale::Ar => format!("تم حذف {omitted} أسطر أخرى."),
        Locale::Fa => format!("{omitted} خط دیگر حذف شد."),
        Locale::Tr => format!("{omitted} satır daha gizlendi."),
        Locale::Hi => format!("{omitted} और पंक्तियाँ छिपाई गईं।"),
        Locale::Kk => format!("Тағы {omitted} жол өткізіп жіберілді."),
        Locale::Ur => format!("{omitted} مزید سطریں حذف کی گئیں۔"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_cover_history_copy_and_formatters() {
        let en = history_for(Locale::En);
        for code in ALL_LOCALES {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let s = history_for(locale);
            for (name, val, en_val) in [
                ("changes", s.changes, en.changes),
                ("collaborator", s.collaborator, en.collaborator),
                ("close", s.close, en.close),
                ("loading", s.loading, en.loading),
                ("loading_list", s.loading_list, en.loading_list),
                ("loading_snapshot", s.loading_snapshot, en.loading_snapshot),
                ("empty_list", s.empty_list, en.empty_list),
                ("read_only", s.read_only, en.read_only),
                ("select_preview", s.select_preview, en.select_preview),
                ("select_changes", s.select_changes, en.select_changes),
                ("restore_prompt", s.restore_prompt, en.restore_prompt),
                ("confirm_restore", s.confirm_restore, en.confirm_restore),
                ("restoring", s.restoring, en.restoring),
                ("empty_snapshot", s.empty_snapshot, en.empty_snapshot),
                ("title_change", s.title_change, en.title_change),
                ("no_block_changes", s.no_block_changes, en.no_block_changes),
                ("properties", s.properties, en.properties),
                (
                    "previous_properties",
                    s.previous_properties,
                    en.previous_properties,
                ),
                (
                    "restored_properties",
                    s.restored_properties,
                    en.restored_properties,
                ),
                ("added", s.added, en.added),
                ("removed", s.removed, en.removed),
                ("modified", s.modified, en.modified),
            ] {
                assert!(!val.is_empty(), "{code}.{name} is empty");
                if code != "en" {
                    assert_ne!(val, en_val, "{code}.{name} fell back to English");
                }
            }
            if code != "en" {
                assert_ne!(
                    omitted_preview_blocks(locale, 200, 12),
                    omitted_preview_blocks(Locale::En, 200, 12),
                    "{code} omitted_preview_blocks"
                );
                assert_ne!(
                    omitted_diff_blocks(locale, 100, 5),
                    omitted_diff_blocks(Locale::En, 100, 5),
                    "{code} omitted_diff_blocks"
                );
                assert_ne!(
                    omitted_diff_lines(locale, 8),
                    omitted_diff_lines(Locale::En, 8),
                    "{code} omitted_diff_lines"
                );
            }
        }
        assert_eq!(history_for(Locale::ZhHans).properties, "属性");
        assert_eq!(history_for(Locale::Ja).properties, "プロパティ");
        assert_eq!(history_for(Locale::De).properties, "Eigenschaften");
        assert_eq!(history_for(Locale::Fr).properties, "Propriétés");
    }
}
