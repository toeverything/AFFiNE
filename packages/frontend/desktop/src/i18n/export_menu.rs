//! Zero-allocation static 23-locale tables for the desktop Export menu and Share Export tab.

use super::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Static translation table for the desktop Export submenu, Share Export tab, and export error title.
    pub struct ExportMenuStrings {
        pub share: str,
        pub export: str,
        pub export_to_html: str,
        pub export_to_png: str,
        pub export_to_markdown: str,
        pub copy_as_markdown: str,
        pub export_to_pdf: str,
        pub export_to_snapshot: str,
        pub print: str,
        pub share_via_export_desc: str,
        pub share_via_print_desc: str,
        pub export_failed: str,
    }
}

/// Return the static Export menu copy table for `language_code` with zero heap allocations.
pub fn export_menu(language_code: &str) -> &'static ExportMenuStrings {
    export_menu_for(Locale::parse(language_code))
}

/// Return the static Export menu copy table for a resolved [`Locale`].
pub fn export_menu_for(locale: Locale) -> &'static ExportMenuStrings {
    static TABLES: LocaleCache<ExportMenuStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, export_menu_pool, ExportMenuStrings::decode)
}

fn export_menu_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => ZH_HANS,
        Locale::ZhHant => ZH_HANT,
        Locale::Ja => JA,
        Locale::Ko => KO,
        Locale::De => DE,
        Locale::Fr => FR,
        Locale::Es => ES,
        Locale::PtBr => PT_BR,
        Locale::Ru => RU,
        Locale::Pl => PL,
        Locale::Uk => UK,
        Locale::It => IT,
        Locale::Ca => CA,
        Locale::Da => DA,
        Locale::NbNo => NB_NO,
        Locale::SvSe => SV_SE,
        Locale::Ar => AR,
        Locale::Fa => FA,
        Locale::Tr => TR,
        Locale::Hi => HI,
        Locale::Kk => KK,
        Locale::Ur => UR,
    })
}

static EN: ExportMenuStrings = ExportMenuStrings {
    share: "Share",
    export: "Export",
    export_to_html: "Export to HTML",
    export_to_png: "Export to PNG",
    export_to_markdown: "Export to Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Print",
    share_via_export_desc: "Download a static copy of your doc to share with others",
    share_via_print_desc: "Print a paper copy",
    export_failed: "Export failed",
};

const ZH_HANS: &str = compact_pool!(ExportMenuStrings {
    share: "分享",
    export: "Export",
    export_to_html: "导出为 HTML",
    export_to_png: "导出为 PNG",
    export_to_markdown: "导出为 Markdown",
    copy_as_markdown: "复制为 Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "打印",
    share_via_export_desc: "下载文档的静态副本以与他人分享。",
    share_via_print_desc: "打印副本",
    export_failed: "导出失败",
});

const ZH_HANT: &str = compact_pool!(ExportMenuStrings {
    share: "分享",
    export: "Export",
    export_to_html: "匯出為 HTML",
    export_to_png: "匯出為 PNG",
    export_to_markdown: "匯出為 Markdown",
    copy_as_markdown: "複製為 Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "打印",
    share_via_export_desc: "下載文件的靜態副本以與他人分享。",
    share_via_print_desc: "打印副本",
    export_failed: "匯出失敗",
});

const JA: &str = compact_pool!(ExportMenuStrings {
    share: "共有する",
    export: "Export",
    export_to_html: "HTMLでエクスポート",
    export_to_png: "PNGでエクスポート",
    export_to_markdown: "Markdownでエクスポート",
    copy_as_markdown: "Markdownとしてコピー",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "印刷",
    share_via_export_desc: "ドキュメントの静的コピーをダウンロードして他の人と共有",
    share_via_print_desc: "紙コピーを印刷",
    export_failed: "エクスポート失敗",
});

const KO: &str = compact_pool!(ExportMenuStrings {
    share: "공유",
    export: "Export",
    export_to_html: "HTML로 내보내기",
    export_to_png: "PNG로 내보내기",
    export_to_markdown: "Markdown으로 내보내기",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "인쇄",
    share_via_export_desc: "다른 사람들과 공유할 문서의 정적 복사본을 다운로드하세요",
    share_via_print_desc: "종이 사본 인쇄",
    export_failed: "내보내기 실패",
});

const DE: &str = compact_pool!(ExportMenuStrings {
    share: "Teilen",
    export: "Export",
    export_to_html: "Zu HTML exportieren",
    export_to_png: "Zu PNG exportieren",
    export_to_markdown: "Zu Markdown exportieren",
    copy_as_markdown: "Als Markdown kopieren",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Drucken",
    share_via_export_desc: "Lade eine statische Kopie von deinen Seiten herunter, um sie mit anderen zu teilen.",
    share_via_print_desc: "Eine Papierkopie drucken",
    export_failed: "Export fehlgeschlagen",
});

const FR: &str = compact_pool!(ExportMenuStrings {
    share: "Partager",
    export: "Export",
    export_to_html: "Exporter en HTML",
    export_to_png: "Exporter en PNG",
    export_to_markdown: "Exporter en Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Imprimer",
    share_via_export_desc: "Téléchargez une copie statique de votre document à partager avec d'autres.",
    share_via_print_desc: "Imprimer une copie papier",
    export_failed: "L'exportation a échoué",
});

const ES: &str = compact_pool!(ExportMenuStrings {
    share: "Compartir",
    export: "Export",
    export_to_html: "Exportar a HTML",
    export_to_png: "Exportar a PNG",
    export_to_markdown: "Exportar a Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Imprimir",
    share_via_export_desc: "Descarga una copia estática de tu documento para compartirla con otros",
    share_via_print_desc: "Imprimir una copia en papel",
    export_failed: "Exportación fallida",
});

const PT_BR: &str = compact_pool!(ExportMenuStrings {
    share: "Compartilhar",
    export: "Export",
    export_to_html: "Exportar para HTML",
    export_to_png: "Exportar para PNG",
    export_to_markdown: "Exportar para Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Imprimir",
    share_via_export_desc: "Baixe uma cópia estática da sua página para compartilhar com outras pessoas",
    share_via_print_desc: "Imprimir uma cópia em papel",
    export_failed: "Falha na exportação",
});

const RU: &str = compact_pool!(ExportMenuStrings {
    share: "Поделиться",
    export: "Export",
    export_to_html: "Экспортировать в HTML",
    export_to_png: "Экспортировать в PNG",
    export_to_markdown: "Экспортировать в Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Печать",
    share_via_export_desc: "Загрузите статическую копию вашего документа, чтобы поделиться ею с другими.",
    share_via_print_desc: "Распечатать бумажную копию",
    export_failed: "Не удалось выполнить экспорт",
});

const PL: &str = compact_pool!(ExportMenuStrings {
    share: "Udostępnij",
    export: "Export",
    export_to_html: "Eksportuj do HTML",
    export_to_png: "Eksportuj do PNG",
    export_to_markdown: "Eksportuj do Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Drukuj",
    share_via_export_desc: "Pobierz statyczną kopię swojego dokumentu, aby udostępnić ją innym",
    share_via_print_desc: "Wydrukuj papierową kopię",
    export_failed: "Eksport nie powiódł się",
});

const UK: &str = compact_pool!(ExportMenuStrings {
    share: "Поділитися",
    export: "Export",
    export_to_html: "Експортувати в HTML",
    export_to_png: "Експортувати в PNG",
    export_to_markdown: "Експортувати в Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Друк",
    share_via_export_desc: "Завантажте статичну копію вашого документа, щоб поділитися нею з іншими",
    share_via_print_desc: "Надрукуйте паперову копію",
    export_failed: "Експорт не вдався",
});

const IT: &str = compact_pool!(ExportMenuStrings {
    share: "Condividi",
    export: "Export",
    export_to_html: "Esporta in HTML",
    export_to_png: "Esporta in PNG",
    export_to_markdown: "Esporta in Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Stampa",
    share_via_export_desc: "Scarica una copia statica del tuo documento da condividere con altri",
    share_via_print_desc: "Stampa una copia cartacea",
    export_failed: "Esportazione fallita",
});

const CA: &str = compact_pool!(ExportMenuStrings {
    share: "Compartir",
    export: "Export",
    export_to_html: "Exporta a HTML",
    export_to_png: "Exporta a PNG",
    export_to_markdown: "Exporta a Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Imprimeix",
    share_via_export_desc: "Descarrega una còpia estàtica del teu document per compartir-la amb altres",
    share_via_print_desc: "Imprimir una còpia en paper",
    export_failed: "L'exportació ha fallat",
});

const DA: &str = compact_pool!(ExportMenuStrings {
    share: "Share",
    export: "Eksportér",
    export_to_html: "Eksportér til HTML",
    export_to_png: "Eksportér til PNG",
    export_to_markdown: "Eksportér til Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Eksportér til PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Print",
    share_via_export_desc: "Download a static copy of your doc to share with others",
    share_via_print_desc: "Print a paper copy",
    export_failed: "Export failed",
});

const NB_NO: &str = compact_pool!(ExportMenuStrings {
    share: "Del",
    export: "Export",
    export_to_html: "Export to HTML",
    export_to_png: "Export to PNG",
    export_to_markdown: "Export to Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Skriv ut",
    share_via_export_desc: "Download a static copy of your doc to share with others",
    share_via_print_desc: "Skriv ut papirkopi",
    export_failed: "Eksportering feilet",
});

const SV_SE: &str = compact_pool!(ExportMenuStrings {
    share: "Dela",
    export: "Export",
    export_to_html: "Exportera till HTML",
    export_to_png: "Exportera till PNG",
    export_to_markdown: "Exportera till Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Skriv ut",
    share_via_export_desc: "Ladda ner en statisk kopia av ditt dokument för att dela med andra",
    share_via_print_desc: "Skriv ut en papperskopia",
    export_failed: "Export misslyckades",
});

const AR: &str = compact_pool!(ExportMenuStrings {
    share: "مشاركة",
    export: "Export",
    export_to_html: "تصدير إلى HTML",
    export_to_png: "تصدير إلى PNG",
    export_to_markdown: "تصدير إلى Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "طباعة",
    share_via_export_desc: "قم بتنزيل نسخة ثابتة من مستندك لمشاركتها مع الآخرين.",
    share_via_print_desc: "طباعة نسخة ورقية",
    export_failed: "فشل التصدير",
});

const FA: &str = compact_pool!(ExportMenuStrings {
    share: "به اشتراک گذاری",
    export: "Export",
    export_to_html: "صادرات به HTML",
    export_to_png: "صادرات به PNG",
    export_to_markdown: "صادرات به Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "چاپ",
    share_via_export_desc: "یک نسخه ثابت از سند خود را برای اشتراک‌گذاری با دیگران دانلود کنید",
    share_via_print_desc: "چاپ یک نسخه کاغذی",
    export_failed: "صادرات ناموفق بود",
});

const TR: &str = compact_pool!(ExportMenuStrings {
    share: "Paylaş",
    export: "Export",
    export_to_html: "HTML olarak dışa aktar",
    export_to_png: "PNG olarak dışa aktar",
    export_to_markdown: "Markdown olarak dışa aktar",
    copy_as_markdown: "Markdown olarak kopyala",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Yazdır",
    share_via_export_desc: "Başkalarıyla paylaşmak için dokümanınızın statik bir kopyasını indirin",
    share_via_print_desc: "Kağıt kopya yazdırma",
    export_failed: "Dışa aktarma başarısız oldu",
});

const HI: &str = compact_pool!(ExportMenuStrings {
    share: "Share",
    export: "Export",
    export_to_html: "Export to HTML",
    export_to_png: "Export to PNG",
    export_to_markdown: "Export to Markdown",
    copy_as_markdown: "Copy as Markdown",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Print",
    share_via_export_desc: "Download a static copy of your doc to share with others",
    share_via_print_desc: "Print a paper copy",
    export_failed: "Export failed",
});

const KK: &str = compact_pool!(ExportMenuStrings {
    share: "Бөліс",
    export: "Export",
    export_to_html: "HTML пішіміне экспортта",
    export_to_png: "PNG пішіміне экспортта",
    export_to_markdown: "Markdown пішіміне экспортта",
    copy_as_markdown: "Markdown ретінде көшір",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "Басып шығар",
    share_via_export_desc: "Басқалармен бөлісу үшін құжатыңның статикалық көшірмесін жүктеп ал",
    share_via_print_desc: "Қағаз көшірмесін басып шығар",
    export_failed: "Экспорттау сәтсіз аяқталды",
});

const UR: &str = compact_pool!(ExportMenuStrings {
    share: "شیئر کریں۔",
    export: "Export",
    export_to_html: "HTML میں برآمد کریں۔",
    export_to_png: "PNG میں برآمد کریں۔",
    export_to_markdown: "مارک ڈاؤن میں برآمد کریں۔",
    copy_as_markdown: "مارک ڈاؤن کے بطور کاپی کریں۔",
    export_to_pdf: "Export to PDF",
    export_to_snapshot: "Export to Snapshot",
    print: "پرنٹ",
    share_via_export_desc: "دوسروں کے ساتھ اشتراک کرنے کے لیے اپنے دستاویز کی ایک مستحکم کاپی ڈاؤن لوڈ کریں۔",
    share_via_print_desc: "کاغذ کی ایک کاپی پرنٹ کریں۔",
    export_failed: "ایکسپورٹ ناکام ہو گیا۔",
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            ExportMenuStrings::named_texts,
            export_menu_pool,
            ExportMenuStrings::decode,
            export_menu_for,
            &[],
        );
    }
}
