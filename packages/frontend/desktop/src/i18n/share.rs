//! Static 23-locale tables for Local Share and Settings sync copy.

use super::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Static translation table for Local Share and Settings account/storage copy.
    pub struct LocalShareStrings {
        pub local_cloud_description: str,
        pub enable_cloud: str,
        pub choose_server: str,
        pub cancel: str,
        pub copy_link: str,
        pub copied_link: str,
        pub copy_page_link: str,
        pub copy_edgeless_link: str,
        pub copy_block_link: str,
        pub copied_toast: str,
        pub settings_sign: str,
        pub sync_affine_cloud: str,
    }
}

/// Return the static Local Share copy table for `locale` with zero heap allocations.
pub fn local_share(locale: Locale) -> &'static LocalShareStrings {
    static TABLES: LocaleCache<LocalShareStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, local_share_pool, LocalShareStrings::decode)
}

fn local_share_pool(locale: Locale) -> Option<&'static str> {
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

/// Return the localized `Sign in / Sign up` label (`com.affine.settings.sign`).
pub fn settings_sign(locale: Locale) -> &'static str {
    local_share(locale).settings_sign
}

/// Return the localized `Sync with AFFiNE Cloud` label.
pub fn sync_affine_cloud(locale: Locale) -> &'static str {
    local_share(locale).sync_affine_cloud
}

static EN: LocalShareStrings = LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancel",
    copy_link: "Copy Link",
    copied_link: "Copied to clipboard",
    copy_page_link: "Copy Link to Page Mode",
    copy_edgeless_link: "Copy Link to Edgeless Mode",
    copy_block_link: "Copy Link to Selected Block",
    copied_toast: "Copied link to clipboard",
    settings_sign: "Sign in / Sign up",
    sync_affine_cloud: "Sync with AFFiNE Cloud",
};

const ZH_HANS: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "共享文档需要开启 AFFiNE 同步。",
    enable_cloud: "启用 AFFiNE 同步",
    choose_server: "选择这个工作区要同步到的位置。",
    cancel: "取消",
    copy_link: "复制链接",
    copied_link: "复制到剪贴板",
    copy_page_link: "复制页面模式链接",
    copy_edgeless_link: "复制无界模式链接",
    copy_block_link: "复制所选块的链接",
    copied_toast: "复制链接到剪贴板",
    settings_sign: "登录 / 注册",
    sync_affine_cloud: "通过 AFFiNE Cloud 同步",
});

const ZH_HANT: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "分享文件需要開啟 AFFiNE 同步。",
    enable_cloud: "啟用 AFFiNE 同步",
    choose_server: "選擇這個工作區要同步到的位置。",
    cancel: "取消",
    copy_link: "複製連結",
    copied_link: "複製到剪貼簿",
    copy_page_link: "複製頁面模式連結",
    copy_edgeless_link: "複製無界模式連結",
    copy_block_link: "複製所選塊的連結",
    copied_toast: "複製連結到剪貼簿",
    settings_sign: "登入 / 建立帳號",
    sync_affine_cloud: "透過 AFFiNE Cloud 同步",
});

const JA: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "ドキュメントを共有するにはAFFiNE Syncが必要です。",
    enable_cloud: "AFFiNE Syncを有効にする",
    choose_server: "このワークスペースの同期先を選択してください。",
    cancel: "キャンセル",
    copy_link: "リンクをコピー",
    copied_link: "クリップボードにコピーしました",
    copy_page_link: "ページモードへのリンクをコピー",
    copy_edgeless_link: "エッジレスモードへのリンクをコピー",
    copy_block_link: "選択したブロックへのリンクをコピー",
    copied_toast: "リンクをクリップボードにコピーしました",
    settings_sign: "ログイン / サインイン",
    sync_affine_cloud: "AFFiNE Cloudと同期",
});

const KO: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "취소",
    copy_link: "링크 복사",
    copied_link: "클립보드에 복사되었습니다",
    copy_page_link: "페이지 모드로 링크 복사",
    copy_edgeless_link: "엣지리스 모드로 링크 복사",
    copy_block_link: "선택한 블록으로 링크 복사",
    copied_toast: "링크가 클립보드에 복사되었습니다",
    settings_sign: "로그인 / 회원가입",
    sync_affine_cloud: "AFFiNE 클라우드와 동기화",
});

const DE: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Zum Teilen von Seiten ist AFFiNE Sync erforderlich.",
    enable_cloud: "AFFiNE Sync aktivieren",
    choose_server: "Festlegen, wohin dieser Workspace synchronisiert werden soll.",
    cancel: "Abbrechen",
    copy_link: "Link kopieren",
    copied_link: "In die Zwischenablage kopiert",
    copy_page_link: "Link zum Seitenmodus kopieren",
    copy_edgeless_link: "Link zum Edgeless-Modus kopieren",
    copy_block_link: "Link zu ausgewähltem Block kopieren",
    copied_toast: "Link in die Zwischenablage kopiert",
    settings_sign: "Anmelden / Registrieren",
    sync_affine_cloud: "Mit AFFiNE Cloud synchronisieren",
});

const FR: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Annuler",
    copy_link: "Copier le lien",
    copied_link: "Copié dans le presse-papiers",
    copy_page_link: "Copier le lien vers le mode page",
    copy_edgeless_link: "Copier le lien vers le mode sans frontière",
    copy_block_link: "Copier le lien vers le bloc sélectionné",
    copied_toast: "Lien copié dans le presse-papier",
    settings_sign: "Se connecter / S'inscrire",
    sync_affine_cloud: "Synchroniser avec AFFiNE Cloud",
});

const ES: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancelar",
    copy_link: "Copiar enlace",
    copied_link: "Copied to clipboard",
    copy_page_link: "Copiar enlace al modo página",
    copy_edgeless_link: "Copiar enlace al modo sin bordes",
    copy_block_link: "Copiar enlace al bloque seleccionado",
    copied_toast: "Enlace copiado al portapapeles",
    settings_sign: "Iniciar sesión / Registrarse",
    sync_affine_cloud: "Sincronizar con AFFiNE Cloud",
});

const PT_BR: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancelar",
    copy_link: "Copiar Link",
    copied_link: "Copied to clipboard",
    copy_page_link: "Copiar Link para o Modo Página",
    copy_edgeless_link: "Copiar Link para o Modo Sem Bordas",
    copy_block_link: "Copiar Link para o Bloco Selecionado",
    copied_toast: "Link copiado para a área de transferência",
    settings_sign: "Entrar / Cadastrar",
    sync_affine_cloud: "Sincronizar com AFFiNE Cloud",
});

const RU: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Отмена",
    copy_link: "Копировать ссылку",
    copied_link: "Скопировано",
    copy_page_link: "Скопировать ссылку на режим страницы",
    copy_edgeless_link: "Скопировать ссылку на режим без рамок",
    copy_block_link: "Скопировать ссылку на выбранный блок",
    copied_toast: "Ссылка скопирована в буфер обмена",
    settings_sign: "Войти / Зарегистрироваться",
    sync_affine_cloud: "Синхронизировано с AFFiNE Cloud",
});

const PL: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Anuluj",
    copy_link: "Skopiuj link",
    copied_link: "Skopiowano do schowka",
    copy_page_link: "Skopiuj link do trybu strony",
    copy_edgeless_link: "Skopiuj link do trybu krawędziowego",
    copy_block_link: "Skopiuj link do wybranego bloku",
    copied_toast: "Skopiowano link do schowka",
    settings_sign: "Zaloguj/Zarejestruj się",
    sync_affine_cloud: "Synchronizuj z chmurą AFFiNE",
});

const UK: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Скасувати",
    copy_link: "Копіювати посилання",
    copied_link: "Copied to clipboard",
    copy_page_link: "Копіювати посилання на режим сторінки",
    copy_edgeless_link: "Копіювати посилання на режим без меж",
    copy_block_link: "Копіювати посилання на вибраний блок",
    copied_toast: "Посилання скопійовано в буфер обміну",
    settings_sign: "Увійти / Зареєструватися",
    sync_affine_cloud: "Синхронізація з AFFiNE Cloud",
});

const IT: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancella",
    copy_link: "Copia Link",
    copied_link: "Copiato negli appunti",
    copy_page_link: "Copia link alla modalità pagina",
    copy_edgeless_link: "Copia link alla modalità senza bordi",
    copy_block_link: "Copia link al blocco selezionato",
    copied_toast: "Link copiato negli appunti",
    settings_sign: "Accedi / Registrati",
    sync_affine_cloud: "Sincronizza con AFFiNE Cloud",
});

const CA: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancel·la",
    copy_link: "Copiar enllaç",
    copied_link: "S'ha copiat al porta-retalls",
    copy_page_link: "Copiar enllaç al mode pàgina",
    copy_edgeless_link: "Copiar enllaç al mode edgeless",
    copy_block_link: "Copiar enllaç al bloc seleccionat",
    copied_toast: "S'ha copiat l'enllaç al porta-retalls",
    settings_sign: "Inicia sessió / Registra't",
    sync_affine_cloud: "Sincronitzar amb AFFiNE Cloud",
});

const DA: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancel",
    copy_link: "Copy Link",
    copied_link: "Copied to clipboard",
    copy_page_link: "Copy Link to Page Mode",
    copy_edgeless_link: "Copy Link to Edgeless Mode",
    copy_block_link: "Copy Link to Selected Block",
    copied_toast: "Copied link to clipboard",
    settings_sign: "Sign in / Sign up",
    sync_affine_cloud: "Sync with AFFiNE Cloud",
});

const NB_NO: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Avbryt",
    copy_link: "Kopiér kobling",
    copied_link: "Kopiert til utklippstavle",
    copy_page_link: "Copy Link to Page Mode",
    copy_edgeless_link: "Copy Link to Edgeless Mode",
    copy_block_link: "Copy Link to Selected Block",
    copied_toast: "Kopiert link til utklippstavle",
    settings_sign: "Logg inn / Registrer",
    sync_affine_cloud: "Sync with AFFiNE Cloud",
});

const SV_SE: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Avbryt",
    copy_link: "Kopiera länk",
    copied_link: "Kopierad till urklipp",
    copy_page_link: "Kopiera länk till sidläge",
    copy_edgeless_link: "Kopiera länk till Edgeless Mode",
    copy_block_link: "Kopiera länk till markerat block",
    copied_toast: "Länk kopierad till urklipp",
    settings_sign: "Logga in / Registrera dig",
    sync_affine_cloud: "Synkronisera med AFFiNE Cloud",
});

const AR: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "إلغاء",
    copy_link: "نسخ الرابط",
    copied_link: "تم النسخ إلى الحافظة",
    copy_page_link: "نسخ الرابط إلى وضع الصفحة",
    copy_edgeless_link: "نسخ الرابط إلى وضع بلا حدود",
    copy_block_link: "نسخ الرابط إلى الكتلة المحددة",
    copied_toast: "تم نسخ الرابط إلى الحافظة",
    settings_sign: "تسجيل الدخول / التسجيل",
    sync_affine_cloud: "المزامنة مع AFFiNE Cloud",
});

const FA: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "لغو",
    copy_link: "کپی لینک",
    copied_link: "Copied to clipboard",
    copy_page_link: "کپی لینک به حالت صفحه",
    copy_edgeless_link: "کپی لینک به حالت بدون لبه",
    copy_block_link: "کپی لینک به بلاک انتخاب شده",
    copied_toast: "لینک به کلیپ بورد کپی شد",
    settings_sign: "ورود / ثبت‌نام",
    sync_affine_cloud: "همگام‌سازی با AFFiNE Cloud",
});

const TR: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Belgeleri paylaşmak için AFFiNE Sync gerekir.",
    enable_cloud: "AFFiNE Sync'i etkinleştir",
    choose_server: "Bu çalışma alanının nereye eşitleneceğini seçin.",
    cancel: "İptal",
    copy_link: "Bağlantıyı Kopyala",
    copied_link: "Panoya kopyalandı",
    copy_page_link: "Bağlantıyı Sayfa Moduna Kopyala",
    copy_edgeless_link: "Sonsuz tuval modunun bağlantısını kopyala",
    copy_block_link: "Bağlantıyı Seçilen Bloğa Kopyala",
    copied_toast: "Bağlantı panoya kopyalandı",
    settings_sign: "Giriş yap / Kayıt ol",
    sync_affine_cloud: "AFFiNE Cloud ile senkronizasyon",
});

const HI: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Cancel",
    copy_link: "Copy Link",
    copied_link: "Copied to clipboard",
    copy_page_link: "Copy Link to Page Mode",
    copy_edgeless_link: "Copy Link to Edgeless Mode",
    copy_block_link: "Copy Link to Selected Block",
    copied_toast: "Copied link to clipboard",
    settings_sign: "Sign in / Sign up",
    sync_affine_cloud: "Sync with AFFiNE Cloud",
});

const KK: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "Бас тарт",
    copy_link: "Сілтемені көшір",
    copied_link: "Алмасу буферіне көшірілді",
    copy_page_link: "Бет режиміне сілтемені көшір",
    copy_edgeless_link: "Кенеп режиміне сілтемені көшір",
    copy_block_link: "Таңдалған блокқа сілтемені көшір",
    copied_toast: "Сілтеме алмасу буферіне көшірілді",
    settings_sign: "Кір / Тіркел",
    sync_affine_cloud: "AFFiNE Cloud-пен синхрондалған",
});

const UR: &str = compact_pool!(LocalShareStrings {
    local_cloud_description: "Sharing docs requires AFFiNE Sync.",
    enable_cloud: "Enable AFFiNE Sync",
    choose_server: "Choose where this workspace will sync.",
    cancel: "منسوخ کریں۔",
    copy_link: "لنک کاپی کریں۔",
    copied_link: "کلپ بورڈ پر کاپی ہو گیا ہے۔",
    copy_page_link: "لنک کو پیج موڈ میں کاپی کریں۔",
    copy_edgeless_link: "لنک کو ایج لیس موڈ میں کاپی کریں۔",
    copy_block_link: "منتخب کردہ بلاک میں لنک کاپی کریں۔",
    copied_toast: "لنک کلپ بورڈ پر کاپی ہو گیا ہے",
    settings_sign: "سائن ان کریں / سائن اپ کریں۔",
    sync_affine_cloud: "AFFiNE Cloud کے ساتھ مطابقت پذیری کریں۔",
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            LocalShareStrings::named_texts,
            local_share_pool,
            LocalShareStrings::decode,
            local_share,
            &[],
        );
    }
}
