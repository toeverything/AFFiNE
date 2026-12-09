//! Zero-allocation static 23-locale tables and formatters for desktop collaboration, public
//! reader, and auxiliary workbench surfaces.

use super::{Locale, LocaleCache, collab_surfaces_a, collab_surfaces_b, compact_strings};

compact_strings! {
    /// Static translation table for invite modal, public reader, sync banner, and workbench
    /// surfaces.
    pub struct CollabSurfacesStrings {
        pub close: str,
        pub back: str,
        pub loading: str,
        pub dismiss: str,
        pub session_expired_notice: str,
        pub web_storage_save_failed: str,
        pub invite_title: str,
        pub invite_sign_in_prompt: str,
        pub invite_sign_in_action: str,
        pub invite_untitled_workspace: str,
        pub invite_accepting: str,
        pub invite_accept: str,
        pub invite_status_under_review: str,
        pub invite_status_pending: str,
        pub invite_status_seat_limit: str,
        pub invite_status_allocating_seat: str,
        pub invite_status_accepted: str,
        pub invite_status_already_member: str,
        pub invite_status_expired_or_revoked: str,
        pub invite_status_other_account: str,
        pub public_read_only_badge: str,
        pub public_loading: str,
        pub public_page_not_available: str,
        pub public_unable_to_open: str,
        pub public_empty_page: str,
        pub public_prev_section: str,
        pub public_next_section: str,
        pub public_image: str,
        pub public_image_unavailable: str,
        pub change_workspace_avatar: str,
        pub workspace_name_saved: str,
        pub workspace_name_save_failed: str,
        pub collection_rules_tips_prefix: str,
        pub collection_rules_tips_highlight: str,
        pub collection_rules_tips_suffix: str,
        pub search_tags: str,
        pub open_in_sidebar: str,
        pub all_frames: str,
        pub presentation: str,
        pub frames_empty: str,
    }
}

/// Return the static collaboration surfaces copy table for `language_code` with zero heap
/// allocations.
pub fn collab_surfaces(language_code: &str) -> &'static CollabSurfacesStrings {
    collab_surfaces_for(Locale::parse(language_code))
}

/// Return the static collaboration surfaces copy table for a resolved [`Locale`].
pub fn collab_surfaces_for(locale: Locale) -> &'static CollabSurfacesStrings {
    static TABLES: LocaleCache<CollabSurfacesStrings> = LocaleCache::new();
    TABLES.get(
        locale,
        &collab_surfaces_a::EN,
        collab_surfaces_pool,
        CollabSurfacesStrings::decode,
    )
}

fn collab_surfaces_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => collab_surfaces_a::ZH_HANS,
        Locale::ZhHant => collab_surfaces_a::ZH_HANT,
        Locale::Ja => collab_surfaces_a::JA,
        Locale::Ko => collab_surfaces_a::KO,
        Locale::De => collab_surfaces_a::DE,
        Locale::Fr => collab_surfaces_a::FR,
        Locale::Es => collab_surfaces_a::ES,
        Locale::PtBr => collab_surfaces_a::PT_BR,
        Locale::Ru => collab_surfaces_a::RU,
        Locale::Pl => collab_surfaces_a::PL,
        Locale::Uk => collab_surfaces_a::UK,
        Locale::It => collab_surfaces_b::IT,
        Locale::Ca => collab_surfaces_b::CA,
        Locale::Da => collab_surfaces_b::DA,
        Locale::NbNo => collab_surfaces_b::NB_NO,
        Locale::SvSe => collab_surfaces_b::SV_SE,
        Locale::Ar => collab_surfaces_b::AR,
        Locale::Fa => collab_surfaces_b::FA,
        Locale::Tr => collab_surfaces_b::TR,
        Locale::Hi => collab_surfaces_b::HI,
        Locale::Kk => collab_surfaces_b::KK,
        Locale::Ur => collab_surfaces_b::UR,
    })
}

/// Format the signed-out invite prompt heading (`A workspace on {host}`).
pub fn invite_workspace_on(locale: Locale, host: &str) -> String {
    match locale {
        Locale::En => format!("A workspace on {host}"),
        Locale::ZhHans => format!("{host} 上的工作区"),
        Locale::ZhHant => format!("{host} 上的工作區"),
        Locale::Ja => format!("{host} 上のワークスペース"),
        Locale::Ko => format!("{host}의 워크스페이스"),
        Locale::De => format!("Ein Workspace auf {host}"),
        Locale::Fr => format!("Un espace de travail sur {host}"),
        Locale::Es => format!("Un espacio de trabajo en {host}"),
        Locale::PtBr => format!("Um workspace em {host}"),
        Locale::Ru => format!("Рабочее пространство на {host}"),
        Locale::Pl => format!("Obszar roboczy na {host}"),
        Locale::Uk => format!("Робочий простір на {host}"),
        Locale::It => format!("Uno spazio di lavoro su {host}"),
        Locale::Ca => format!("Un espai de treball a {host}"),
        Locale::Da => format!("Et arbejdsområde på {host}"),
        Locale::NbNo => format!("Et arbeidsområde på {host}"),
        Locale::SvSe => format!("En arbetsyta på {host}"),
        Locale::Ar => format!("مساحة عمل على {host}"),
        Locale::Fa => format!("یک فضای کاری در {host}"),
        Locale::Tr => format!("{host} üzerindeki bir çalışma alanı"),
        Locale::Hi => format!("{host} पर एक कार्यक्षेत्र"),
        Locale::Kk => format!("{host} серверіндегі жұмыс кеңістігі"),
        Locale::Ur => format!("{host} پر ایک ورک اسپیس"),
    }
}

/// Format the invite accepted confirmation (`Joined {name}.` or `Joined workspace.`).
pub fn invite_joined(locale: Locale, workspace_name: Option<&str>) -> String {
    if locale == Locale::En {
        return crate::cloud::collab::format_invite_accepted_message(workspace_name);
    }
    let Some(name) = workspace_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return collab_surfaces_for(locale)
            .invite_status_accepted
            .to_owned();
    };
    match locale {
        Locale::En => format!("Joined {name}."),
        Locale::ZhHans => format!("已加入 {name}。"),
        Locale::ZhHant => format!("已加入 {name}。"),
        Locale::Ja => format!("{name} に参加しました。"),
        Locale::Ko => format!("{name}에 참여했습니다."),
        Locale::De => format!("{name} beigetreten."),
        Locale::Fr => format!("Vous avez rejoint {name}."),
        Locale::Es => format!("Te uniste a {name}."),
        Locale::PtBr => format!("Você entrou em {name}."),
        Locale::Ru => format!("Вы присоединились к {name}."),
        Locale::Pl => format!("Dołączono do {name}."),
        Locale::Uk => format!("Ви приєдналися до {name}."),
        Locale::It => format!("Ti sei unito a {name}."),
        Locale::Ca => format!("T'has unit a {name}."),
        Locale::Da => format!("Tilmeldt {name}."),
        Locale::NbNo => format!("Ble med i {name}."),
        Locale::SvSe => format!("Gick med i {name}."),
        Locale::Ar => format!("تم الانضمام إلى {name}."),
        Locale::Fa => format!("به {name} پیوستید."),
        Locale::Tr => format!("{name} çalışma alanına katıldınız."),
        Locale::Hi => format!("{name} में शामिल हो गए।"),
        Locale::Kk => format!("{name} кеңістігіне қосылдыңыз."),
        Locale::Ur => format!("{name} میں شامل ہو گئے۔"),
    }
}

/// Format the inviter attribution line (`Invited by {name}`).
pub fn invite_invited_by(locale: Locale, name: &str) -> String {
    match locale {
        Locale::En => format!("Invited by {name}"),
        Locale::ZhHans => format!("由 {name} 邀请"),
        Locale::ZhHant => format!("由 {name} 邀請"),
        Locale::Ja => format!("{name} からの招待"),
        Locale::Ko => format!("{name}님의 초대"),
        Locale::De => format!("Eingeladen von {name}"),
        Locale::Fr => format!("Invité par {name}"),
        Locale::Es => format!("Invitado por {name}"),
        Locale::PtBr => format!("Convidado por {name}"),
        Locale::Ru => format!("Пригласил(а) {name}"),
        Locale::Pl => format!("Zaproszono przez {name}"),
        Locale::Uk => format!("Запросив(ла) {name}"),
        Locale::It => format!("Invitato da {name}"),
        Locale::Ca => format!("Convidat per {name}"),
        Locale::Da => format!("Inviteret af {name}"),
        Locale::NbNo => format!("Invitert av {name}"),
        Locale::SvSe => format!("Inbjuden av {name}"),
        Locale::Ar => format!("دعوة من {name}"),
        Locale::Fa => format!("دعوت‌شده توسط {name}"),
        Locale::Tr => format!("{name} tarafından davet edildi"),
        Locale::Hi => format!("{name} द्वारा आमंत्रित"),
        Locale::Kk => format!("{name} шақырды"),
        Locale::Ur => format!("{name} کی طرف سے دعوت"),
    }
}

/// Format the target recipient email line (`For {email}`).
pub fn invite_for_email(locale: Locale, email: &str) -> String {
    match locale {
        Locale::En => format!("For {email}"),
        Locale::ZhHans => format!("发送至 {email}"),
        Locale::ZhHant => format!("傳送至 {email}"),
        Locale::Ja => format!("宛先: {email}"),
        Locale::Ko => format!("받는 사람: {email}"),
        Locale::De => format!("Für {email}"),
        Locale::Fr => format!("Pour {email}"),
        Locale::Es => format!("Para {email}"),
        Locale::PtBr => format!("Para {email}"),
        Locale::Ru => format!("Для {email}"),
        Locale::Pl => format!("Dla {email}"),
        Locale::Uk => format!("Для {email}"),
        Locale::It => format!("Per {email}"),
        Locale::Ca => format!("Per a {email}"),
        Locale::Da => format!("Til {email}"),
        Locale::NbNo => format!("For {email}"),
        Locale::SvSe => format!("För {email}"),
        Locale::Ar => format!("إلى {email}"),
        Locale::Fa => format!("برای {email}"),
        Locale::Tr => format!("{email} için"),
        Locale::Hi => format!("{email} के लिए"),
        Locale::Kk => format!("{email} үшін"),
        Locale::Ur => format!("{email} کے لیے"),
    }
}

/// Format the public reader section pagination range (`Showing {start}-{end} of {total} sections`).
pub fn public_showing_sections(locale: Locale, start: usize, end: usize, total: usize) -> String {
    match locale {
        Locale::En => format!("Showing {start}-{end} of {total} sections"),
        Locale::ZhHans => format!("正在显示第 {start}-{end} 节（共 {total} 节）"),
        Locale::ZhHant => format!("正在顯示第 {start}-{end} 節（共 {total} 節）"),
        Locale::Ja => format!("{total} セクション中 {start}-{end} を表示中"),
        Locale::Ko => format!("전체 {total}개 섹션 중 {start}-{end} 표시 중"),
        Locale::De => format!("Abschnitte {start}-{end} von {total}"),
        Locale::Fr => format!("Affichage des sections {start}-{end} sur {total}"),
        Locale::Es => format!("Mostrando secciones {start}-{end} de {total}"),
        Locale::PtBr => format!("Exibindo seções {start}-{end} de {total}"),
        Locale::Ru => format!("Показаны разделы {start}-{end} из {total}"),
        Locale::Pl => format!("Wyświetlanie sekcji {start}-{end} z {total}"),
        Locale::Uk => format!("Показано розділи {start}-{end} з {total}"),
        Locale::It => format!("Visualizzazione sezioni {start}-{end} di {total}"),
        Locale::Ca => format!("Es mostren les seccions {start}-{end} de {total}"),
        Locale::Da => format!("Viser afsnit {start}-{end} af {total}"),
        Locale::NbNo => format!("Viser avsnitt {start}-{end} av {total}"),
        Locale::SvSe => format!("Visar avsnitt {start}-{end} av {total}"),
        Locale::Ar => format!("عرض الأقسام {start}-{end} من {total}"),
        Locale::Fa => format!("نمایش بخش‌های {start}-{end} از {total}"),
        Locale::Tr => format!("{total} bölümden {start}-{end} arası gösteriliyor"),
        Locale::Hi => format!("{total} में से {start}-{end} अनुभाग दिखाए जा रहे हैं"),
        Locale::Kk => format!("{total} бөлімнің {start}-{end} көрсетілуде"),
        Locale::Ur => format!("{total} میں سے {start}-{end} حصے دکھائے جا رہے ہیں"),
    }
}

/// Format the undecoded public image placeholder (`Image ({content_type}, {bytes} bytes)`).
pub fn public_image_summary(locale: Locale, content_type: &str, bytes: usize) -> String {
    match locale {
        Locale::En => format!("Image ({content_type}, {bytes} bytes)"),
        Locale::ZhHans => format!("图像（{content_type}，{bytes} 字节）"),
        Locale::ZhHant => format!("圖像（{content_type}，{bytes} 位元組）"),
        Locale::Ja => format!("画像（{content_type}、{bytes} バイト）"),
        Locale::Ko => format!("이미지({content_type}, {bytes}바이트)"),
        Locale::De => format!("Bild ({content_type}, {bytes} Bytes)"),
        Locale::Fr => format!("Image ({content_type}, {bytes} octets)"),
        Locale::Es => format!("Imagen ({content_type}, {bytes} bytes)"),
        Locale::PtBr => format!("Imagem ({content_type}, {bytes} bytes)"),
        Locale::Ru => format!("Изображение ({content_type}, {bytes} байт)"),
        Locale::Pl => format!("Obraz ({content_type}, {bytes} bajtów)"),
        Locale::Uk => format!("Зображення ({content_type}, {bytes} байтів)"),
        Locale::It => format!("Immagine ({content_type}, {bytes} byte)"),
        Locale::Ca => format!("Imatge ({content_type}, {bytes} bytes)"),
        Locale::Da => format!("Billede ({content_type}, {bytes} byte)"),
        Locale::NbNo => format!("Bilde ({content_type}, {bytes} byte)"),
        Locale::SvSe => format!("Bild ({content_type}, {bytes} byte)"),
        Locale::Ar => format!("صورة ({content_type}، {bytes} بايت)"),
        Locale::Fa => format!("تصویر ({content_type}، {bytes} بایت)"),
        Locale::Tr => format!("Resim ({content_type}, {bytes} bayt)"),
        Locale::Hi => format!("छवि ({content_type}, {bytes} बाइट्स)"),
        Locale::Kk => format!("Сурет ({content_type}, {bytes} байт)"),
        Locale::Ur => format!("تصویر ({content_type}، {bytes} بائٹس)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            CollabSurfacesStrings::named_texts,
            collab_surfaces_pool,
            CollabSurfacesStrings::decode,
            collab_surfaces_for,
            &[],
        );
    }

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_cover_collab_surfaces_and_formatters() {
        let en = collab_surfaces("en");
        for code in ALL_LOCALES {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let s = collab_surfaces(code);
            assert_eq!(
                std::ptr::from_ref(s),
                std::ptr::from_ref(collab_surfaces_for(locale)),
                "table mismatch for {code}"
            );
            let required_fields = [
                ("close", s.close, en.close),
                ("back", s.back, en.back),
                ("loading", s.loading, en.loading),
                ("dismiss", s.dismiss, en.dismiss),
                (
                    "session_expired_notice",
                    s.session_expired_notice,
                    en.session_expired_notice,
                ),
                (
                    "web_storage_save_failed",
                    s.web_storage_save_failed,
                    en.web_storage_save_failed,
                ),
                ("invite_title", s.invite_title, en.invite_title),
                (
                    "invite_sign_in_prompt",
                    s.invite_sign_in_prompt,
                    en.invite_sign_in_prompt,
                ),
                (
                    "invite_sign_in_action",
                    s.invite_sign_in_action,
                    en.invite_sign_in_action,
                ),
                (
                    "invite_untitled_workspace",
                    s.invite_untitled_workspace,
                    en.invite_untitled_workspace,
                ),
                ("invite_accepting", s.invite_accepting, en.invite_accepting),
                ("invite_accept", s.invite_accept, en.invite_accept),
                (
                    "invite_status_under_review",
                    s.invite_status_under_review,
                    en.invite_status_under_review,
                ),
                (
                    "invite_status_pending",
                    s.invite_status_pending,
                    en.invite_status_pending,
                ),
                (
                    "invite_status_seat_limit",
                    s.invite_status_seat_limit,
                    en.invite_status_seat_limit,
                ),
                (
                    "invite_status_allocating_seat",
                    s.invite_status_allocating_seat,
                    en.invite_status_allocating_seat,
                ),
                (
                    "invite_status_accepted",
                    s.invite_status_accepted,
                    en.invite_status_accepted,
                ),
                (
                    "invite_status_already_member",
                    s.invite_status_already_member,
                    en.invite_status_already_member,
                ),
                (
                    "invite_status_expired_or_revoked",
                    s.invite_status_expired_or_revoked,
                    en.invite_status_expired_or_revoked,
                ),
                (
                    "invite_status_other_account",
                    s.invite_status_other_account,
                    en.invite_status_other_account,
                ),
                (
                    "public_read_only_badge",
                    s.public_read_only_badge,
                    en.public_read_only_badge,
                ),
                ("public_loading", s.public_loading, en.public_loading),
                (
                    "public_page_not_available",
                    s.public_page_not_available,
                    en.public_page_not_available,
                ),
                (
                    "public_unable_to_open",
                    s.public_unable_to_open,
                    en.public_unable_to_open,
                ),
                (
                    "public_empty_page",
                    s.public_empty_page,
                    en.public_empty_page,
                ),
                (
                    "public_prev_section",
                    s.public_prev_section,
                    en.public_prev_section,
                ),
                (
                    "public_next_section",
                    s.public_next_section,
                    en.public_next_section,
                ),
                ("public_image", s.public_image, en.public_image),
                (
                    "public_image_unavailable",
                    s.public_image_unavailable,
                    en.public_image_unavailable,
                ),
                (
                    "change_workspace_avatar",
                    s.change_workspace_avatar,
                    en.change_workspace_avatar,
                ),
                (
                    "workspace_name_saved",
                    s.workspace_name_saved,
                    en.workspace_name_saved,
                ),
                (
                    "workspace_name_save_failed",
                    s.workspace_name_save_failed,
                    en.workspace_name_save_failed,
                ),
                (
                    "collection_rules_tips_prefix",
                    s.collection_rules_tips_prefix,
                    en.collection_rules_tips_prefix,
                ),
                (
                    "collection_rules_tips_highlight",
                    s.collection_rules_tips_highlight,
                    en.collection_rules_tips_highlight,
                ),
                ("search_tags", s.search_tags, en.search_tags),
                ("open_in_sidebar", s.open_in_sidebar, en.open_in_sidebar),
                ("all_frames", s.all_frames, en.all_frames),
                ("presentation", s.presentation, en.presentation),
                ("frames_empty", s.frames_empty, en.frames_empty),
            ];
            for (name, val, en_val) in required_fields {
                assert!(!val.is_empty(), "{code}.{name} is empty");
                let cognate_same_spelling = (code == "fr" && name == "public_image")
                    || (code == "sv-SE" && name == "presentation");
                if code != "en" && !cognate_same_spelling {
                    assert_ne!(val, en_val, "{code}.{name} fell back to English");
                }
            }
            if code != "en" {
                assert_ne!(
                    invite_workspace_on(locale, "app.affine.pro"),
                    invite_workspace_on(Locale::En, "app.affine.pro"),
                    "{code} invite_workspace_on"
                );
                assert_ne!(
                    invite_joined(locale, Some("Design")),
                    invite_joined(Locale::En, Some("Design")),
                    "{code} invite_joined"
                );
                assert_ne!(
                    invite_invited_by(locale, "Lin"),
                    invite_invited_by(Locale::En, "Lin"),
                    "{code} invite_invited_by"
                );
                if code != "nb-NO" {
                    assert_ne!(
                        invite_for_email(locale, "lin@example.com"),
                        invite_for_email(Locale::En, "lin@example.com"),
                        "{code} invite_for_email"
                    );
                }
                assert_ne!(
                    public_showing_sections(locale, 1, 200, 405),
                    public_showing_sections(Locale::En, 1, 200, 405),
                    "{code} public_showing_sections"
                );
                assert_ne!(
                    public_image_summary(locale, "image/png", 1024),
                    public_image_summary(Locale::En, "image/png", 1024),
                    "{code} public_image_summary"
                );
            }
        }
        assert_eq!(invite_joined(Locale::En, Some("Team")), "Joined Team.");
        assert_eq!(invite_joined(Locale::En, None), "Joined workspace.");
        assert_eq!(collab_surfaces("zh-Hans").invite_title, "工作区邀请");
        assert_eq!(collab_surfaces("ja").open_in_sidebar, "サイドバーで開く");
        assert_eq!(collab_surfaces("de").all_frames, "Alle Frames");
        assert_eq!(collab_surfaces("fr").all_frames, "Tous les cadres");
    }
}
