//! Zero-allocation static 23-locale tables for the desktop header menu and page info dialog.

use super::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Static translation table for header menu items and page info heading.
    pub struct HeaderMenuStrings {
        pub default_to_edgeless: str,
        pub default_to_page: str,
        pub save_as_template: str,
        pub remove_from_templates: str,
        pub lock_page: str,
        pub unlock_page: str,
        pub history: str,
        pub view_toc: str,
        pub view_all_frames: str,
        pub page_information: str,
    }
}

/// Return the static header menu copy table for `language_code` with zero heap allocations.
pub fn header_menu(language_code: &str) -> &'static HeaderMenuStrings {
    header_menu_for(Locale::parse(language_code))
}

/// Return the static header menu copy table for a resolved [`Locale`].
pub fn header_menu_for(locale: Locale) -> &'static HeaderMenuStrings {
    static TABLES: LocaleCache<HeaderMenuStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, header_menu_pool, HeaderMenuStrings::decode)
}

fn header_menu_pool(locale: Locale) -> Option<&'static str> {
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

static EN: HeaderMenuStrings = HeaderMenuStrings {
    default_to_edgeless: "Default to Edgeless mode",
    default_to_page: "Default to Page mode",
    save_as_template: "Save as template",
    remove_from_templates: "Remove from templates",
    lock_page: "Lock page",
    unlock_page: "Unlock page",
    history: "View history version",
    view_toc: "View table of contents",
    view_all_frames: "View all frames",
    page_information: "Page information",
};

const ZH_HANS: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "默认为无界模式",
    default_to_page: "默认为文档模式",
    save_as_template: "保存为模板",
    remove_from_templates: "从模板中移除",
    lock_page: "锁定页面",
    unlock_page: "解锁页面",
    history: "查看历史版本",
    view_toc: "查看目录",
    view_all_frames: "查看所有的 Frames",
    page_information: "页面信息",
});

const ZH_HANT: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "預設為無界模式",
    default_to_page: "預設為頁面模式",
    save_as_template: "儲存為範本",
    remove_from_templates: "從範本中移除",
    lock_page: "鎖定頁面",
    unlock_page: "解鎖頁面",
    history: "查看歷史版本",
    view_toc: "查看目錄",
    view_all_frames: "查看所有的 Frames",
    page_information: "頁面資訊",
});

const JA: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "エッジレスモードをデフォルトにする",
    default_to_page: "ページモードをデフォルトにする",
    save_as_template: "テンプレートとして保存",
    remove_from_templates: "テンプレートから削除",
    lock_page: "ページをロック",
    unlock_page: "ページのロックを解除",
    history: "バージョン履歴を見る",
    view_toc: "目次を見る",
    view_all_frames: "すべてのフレームを見る",
    page_information: "ページ情報",
});

const KO: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "엣지리스 모드 기본값",
    default_to_page: "페이지 모드 기본값",
    save_as_template: "템플릿으로 저장",
    remove_from_templates: "템플릿에서 제거",
    lock_page: "페이지 잠그기",
    unlock_page: "페이지 잠금 해제",
    history: "히스토리 버전 보기",
    view_toc: "목차 보기",
    view_all_frames: "모든 프레임 보기",
    page_information: "페이지 정보",
});

const DE: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Standardmäßig Edgeless-Modus",
    default_to_page: "Standardmäßig Seitenmodus",
    save_as_template: "Als Vorlage speichern",
    remove_from_templates: "Aus Vorlagen entfernen",
    lock_page: "Seite sperren",
    unlock_page: "Seite entsperren",
    history: "Verlaufsversion anzeigen",
    view_toc: "Inhaltsverzeichnis anzeigen",
    view_all_frames: "Alle Frames anzeigen",
    page_information: "Seiteninformationen",
});

const FR: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Par défaut en mode sans bord",
    default_to_page: "Par défaut en mode Page",
    save_as_template: "Enregistrer comme modèle",
    remove_from_templates: "Retirer des modèles",
    lock_page: "Verrouiller la page",
    unlock_page: "Déverrouiller la page",
    history: "Voir l'historique des versions",
    view_toc: "Voir le sommaire",
    view_all_frames: "Voir tous les cadres",
    page_information: "Informations de la page",
});

const ES: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Por defecto en modo Edgeless",
    default_to_page: "Por defecto en modo Página",
    save_as_template: "Guardar como plantilla",
    remove_from_templates: "Quitar de plantillas",
    lock_page: "Bloquear página",
    unlock_page: "Desbloquear página",
    history: "Ver el historial de versiones",
    view_toc: "Ver tabla de contenidos",
    view_all_frames: "Ver todos los marcos",
    page_information: "Información de la página",
});

const PT_BR: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Padrão para o modo Sem Bordas",
    default_to_page: "Padrão para o modo Página",
    save_as_template: "Salvar como modelo",
    remove_from_templates: "Remover dos modelos",
    lock_page: "Bloquear página",
    unlock_page: "Desbloquear página",
    history: "Ver versão do histórico",
    view_toc: "Ver sumário",
    view_all_frames: "Ver todos os quadros",
    page_information: "Informações da página",
});

const RU: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Использовать режим холста по умолчанию",
    default_to_page: "По умолчанию в режиме страницы",
    save_as_template: "Сохранить как шаблон",
    remove_from_templates: "Удалить из шаблонов",
    lock_page: "Заблокировать страницу",
    unlock_page: "Разблокировать страницу",
    history: "Просмотреть историю версий",
    view_toc: "Посмотреть оглавление",
    view_all_frames: "Просмотреть все кадры",
    page_information: "Информация о странице",
});

const PL: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Domyślnie tryb Edgeless",
    default_to_page: "Domyślnie tryb Strony",
    save_as_template: "Zapisz jako szablon",
    remove_from_templates: "Usuń z szablonów",
    lock_page: "Zablokuj stronę",
    unlock_page: "Odblokuj stronę",
    history: "Zobacz wersję historii",
    view_toc: "Zobacz spis treści",
    view_all_frames: "Zobacz wszystkie ramki",
    page_information: "Informacje o stronie",
});

const UK: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Режим Edgeless за замовчуванням",
    default_to_page: "Режим сторінки за замовчуванням",
    save_as_template: "Зберегти як шаблон",
    remove_from_templates: "Видалити із шаблонів",
    lock_page: "Заблокувати сторінку",
    unlock_page: "Розблокувати сторінку",
    history: "Переглянути історію версій",
    view_toc: "Переглянути зміст",
    view_all_frames: "Переглянути всі фрейми",
    page_information: "Інформація про сторінку",
});

const IT: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Predefinito a modalità senza bordi",
    default_to_page: "Predefinito a modalità Pagina",
    save_as_template: "Salva come modello",
    remove_from_templates: "Rimuovi dai modelli",
    lock_page: "Blocca pagina",
    unlock_page: "Sblocca pagina",
    history: "Visualizza versione cronologia",
    view_toc: "Visualizza indice dei contenuti",
    view_all_frames: "Visualizza tutti i frame",
    page_information: "Informazioni pagina",
});

const CA: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Per defecte en mode edgeless",
    default_to_page: "Per defecte en mode pàgina",
    save_as_template: "Desa com a plantilla",
    remove_from_templates: "Elimina de les plantilles",
    lock_page: "Bloqueja la pàgina",
    unlock_page: "Desbloqueja la pàgina",
    history: "Veure l'historial de versions",
    view_toc: "Veure taula de continguts",
    view_all_frames: "Veure tots els marcs",
    page_information: "Informació de la pàgina",
});

const DA: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Default to Edgeless mode",
    default_to_page: "Default to Page mode",
    save_as_template: "Gem som skabelon",
    remove_from_templates: "Fjern fra skabeloner",
    lock_page: "Lås side",
    unlock_page: "Lås side op",
    history: "View history version",
    view_toc: "View table of contents",
    view_all_frames: "View all frames",
    page_information: "Sideinformation",
});

const NB_NO: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Default to Edgeless mode",
    default_to_page: "Default to Page mode",
    save_as_template: "Lagre som mal",
    remove_from_templates: "Fjern fra maler",
    lock_page: "Lås side",
    unlock_page: "Lås opp side",
    history: "View history version",
    view_toc: "View table of contents",
    view_all_frames: "View all frames",
    page_information: "Sideinformasjon",
});

const SV_SE: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Standard till kantlös läge",
    default_to_page: "Standard till sidläge",
    save_as_template: "Spara som mall",
    remove_from_templates: "Ta bort från mallar",
    lock_page: "Lås sida",
    unlock_page: "Lås upp sida",
    history: "Visa historik version",
    view_toc: "Visa innehållsförteckning",
    view_all_frames: "Visa alla ramar",
    page_information: "Sidinformation",
});

const AR: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "الوضع الافتراضي إلى وضع بلا حدود",
    default_to_page: "الوضع الافتراضي إلى وضع الصفحة",
    save_as_template: "حفظ كقالب",
    remove_from_templates: "إزالة من القوالب",
    lock_page: "قفل الصفحة",
    unlock_page: "إلغاء قفل الصفحة",
    history: "عرض إصدار السجل",
    view_toc: "عرض جدول المحتويات",
    view_all_frames: "عرض جميع الإطارات",
    page_information: "معلومات الصفحة",
});

const FA: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "به‌طور پیش‌فرض به حالت بدون لبه",
    default_to_page: "به‌طور پیش‌فرض به حالت صفحه",
    save_as_template: "ذخیره به عنوان الگو",
    remove_from_templates: "حذف از الگوها",
    lock_page: "قفل کردن صفحه",
    unlock_page: "باز کردن قفل صفحه",
    history: "مشاهده نسخه تاریخچه",
    view_toc: "مشاهده فهرست مطالب",
    view_all_frames: "مشاهده همه فریم‌ها",
    page_information: "اطلاعات صفحه",
});

const TR: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Varsayılan olarak sonsuz tuval modunu kullan",
    default_to_page: "Varsayılan olarak Sayfa modu",
    save_as_template: "Şablon olarak kaydet",
    remove_from_templates: "Şablonlardan kaldır",
    lock_page: "Sayfayı kilitle",
    unlock_page: "Sayfa kilidini aç",
    history: "Geçmiş sürümünü görüntüle",
    view_toc: "İçindekileri görüntüle",
    view_all_frames: "Tüm kareleri görüntüle",
    page_information: "Sayfa bilgileri",
});

const HI: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Default to Edgeless mode",
    default_to_page: "Default to Page mode",
    save_as_template: "टेम्पलेट के रूप में सहेजें",
    remove_from_templates: "टेम्पलेट से हटाएं",
    lock_page: "पेज लॉक करें",
    unlock_page: "पेज अनलॉक करें",
    history: "View history version",
    view_toc: "View table of contents",
    view_all_frames: "View all frames",
    page_information: "पेज जानकारी",
});

const KK: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "Әдепкі бойынша Кенеп режимі",
    default_to_page: "Әдепкі бойынша Бет режимі",
    save_as_template: "Үлгі ретінде сақтау",
    remove_from_templates: "Үлгілерден жою",
    lock_page: "Бетті құлыптау",
    unlock_page: "Бет құлпын ашу",
    history: "Нұсқалар тарихын қара",
    view_toc: "Мазмұнын қара",
    view_all_frames: "Барлық фреймдерді қара",
    page_information: "Бет туралы ақпарат",
});

const UR: &str = compact_pool!(HeaderMenuStrings {
    default_to_edgeless: "ایج لیس موڈ پر ڈیفالٹ",
    default_to_page: "صفحہ موڈ پر ڈیفالٹ",
    save_as_template: "ٹیمپلیٹ کے طور پر محفوظ کریں",
    remove_from_templates: "ٹیمپلیٹس سے ہٹائیں",
    lock_page: "صفحہ لاک کریں",
    unlock_page: "صفحہ ان لاک کریں",
    history: "تاریخ کا ورژن دیکھیں",
    view_toc: "مشمولات کا جدول دیکھیں",
    view_all_frames: "تمام فریم دیکھیں",
    page_information: "صفحہ کی معلومات",
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            HeaderMenuStrings::named_texts,
            header_menu_pool,
            HeaderMenuStrings::decode,
            header_menu_for,
            &[],
        );
    }
}
