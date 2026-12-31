use super::{Key, Locale};

#[test]
fn seats_import_journal_plurals_and_devices_trash_keys_match_js_0275() {
    for (
        locale,
        count,
        used,
        billing_seats,
        mobile_seats,
        import_ready,
        admin_seats,
        ws_seats,
        more_articles,
    ) in [
        (
            Locale::En,
            1,
            1,
            "1 seat",
            "1 of 1 seat",
            "1 account is ready to import.",
            "1 of 1 seat used",
            "1 of 1 seat",
            "1 more article",
        ),
        (
            Locale::En,
            5,
            1,
            "5 seats",
            "1 of 5 seats",
            "5 accounts are ready to import.",
            "1 of 5 seats used",
            "1 of 5 seats",
            "5 more articles",
        ),
        (
            Locale::De,
            1,
            1,
            "1 Platz",
            "1 von 1 Platz",
            "1 Konto kann importiert werden.",
            "1 von 1 Platz belegt",
            "1 von 1 Platz",
            "1 weiterer Artikel",
        ),
        (
            Locale::De,
            5,
            1,
            "5 Plätze",
            "1 von 5 Plätzen",
            "5 Konten können importiert werden.",
            "1 von 5 Plätzen belegt",
            "1 von 5 Plätzen",
            "5 weitere Artikel",
        ),
        (
            Locale::Fr,
            1,
            1,
            "1 place",
            "1 sur 1 place",
            "1 compte est prêt à être importé.",
            "1 sur 1 place utilisée",
            "1 sur 1 place",
            "Encore 1 article",
        ),
        (
            Locale::Fr,
            5,
            1,
            "5 places",
            "1 sur 5 places",
            "5 comptes sont prêts à être importés.",
            "1 sur 5 places utilisées",
            "1 sur 5 places",
            "Encore 5 articles",
        ),
        (
            Locale::Ja,
            1,
            1,
            "1 シート",
            "1 シート中 1 シート使用",
            "1 件のアカウントをインポートできます。",
            "1 シート中 1 を使用中",
            "1 / 1 シート",
            "他1件の投稿",
        ),
        (
            Locale::ZhHans,
            1,
            1,
            "1 个席位",
            "已用 1 / 1 个席位",
            "1 个账户可以导入。",
            "已使用 1/1 个席位",
            "已用 1 / 1 个席位",
            "还有 1 篇文章",
        ),
        (
            Locale::ZhHk,
            1,
            1,
            "1 個席位",
            "已使用 1 / 1 個席位",
            "1 個帳戶可以匯入。",
            "已使用 1/1 個席位",
            "已使用 1 / 1 個席位",
            "還有 1 篇文章",
        ),
        (
            Locale::ZhTw,
            1,
            1,
            "1 個席位",
            "已使用 1 / 1 個席位",
            "1 個帳號可以匯入。",
            "已使用 1/1 個席位",
            "已使用 1 / 1 個席位",
            "還有 1 篇文章",
        ),
    ] {
        assert_eq!(
            super::cloud_billing_seats_value(locale, count),
            billing_seats,
            "{locale:?} {count}"
        );
        assert_eq!(
            super::mobile_collab_members_seats(locale, count, &used),
            mobile_seats,
            "{locale:?} {count}"
        );
        assert_eq!(
            super::settings_admin_import_ready(locale, count),
            import_ready,
            "{locale:?} {count}"
        );
        assert_eq!(
            super::settings_admin_seats(locale, count, &used),
            admin_seats,
            "{locale:?} {count}"
        );
        assert_eq!(
            super::settings_workspace_seats(locale, count, &used),
            ws_seats,
            "{locale:?} {count}"
        );
        assert_eq!(
            super::shell_journal_more_articles(locale, count),
            more_articles,
            "{locale:?} {count}"
        );
    }

    assert_eq!(
        Key::SettingsRowDevicesDesc.t(Locale::En),
        "Devices with an active sign-in session"
    );
    assert_eq!(Key::SettingsRowDevicesLoading.t(Locale::En), "Loading…");
    assert_eq!(Key::SettingsRowCurrent.t(Locale::En), "Current");
    assert_eq!(
        Key::ShellLabelsTrashDeleteConfirmAction.t(Locale::En),
        "Delete"
    );
    assert_eq!(
        Key::ShellLabelsTrashDeleteConfirmAction.t(Locale::Fr),
        "Supprimer objet"
    );
    assert_eq!(Key::ShellWorkbenchDelete.t(Locale::Fr), "Supprimer");
}

#[test]
fn community_locales_sync_trash_confirm_and_devices_copy_from_js_0275() {
    for (locale, trash_action) in [
        (Locale::Ar, "حذف"),
        (Locale::Da, "Slet"),
        (Locale::Es, "Borrar"),
        (Locale::EsAr, "Borrar"),
        (Locale::EsCl, "Borrar"),
        (Locale::Fr, "Supprimer objet"),
        (Locale::Ko, "삭제"),
        (Locale::PtBr, "Excluir"),
        (Locale::Ru, "Удалить"),
    ] {
        assert_eq!(
            Key::ShellLabelsTrashDeleteConfirmAction.t(locale),
            trash_action,
            "{locale:?}"
        );
    }
    assert_eq!(Key::ShellWorkbenchDelete.t(Locale::Fr), "Supprimer");

    for (locale, loading) in [
        (Locale::Es, "Cargando…"),
        (Locale::EsAr, "Cargando…"),
        (Locale::EsCl, "Cargando…"),
        (Locale::Ko, "불러오는 중…"),
    ] {
        let got = Key::SettingsRowDevicesLoading.t(locale);
        assert_eq!(got, loading, "{locale:?}");
        assert_ne!(got, "Loading…", "{locale:?} must not fall back to English");
    }

    for (locale, desc, loading) in [
        (
            Locale::Ar,
            "الأجهزة التي لديها جلسة تسجيل دخول نشطة",
            "جارٍ التحميل…",
        ),
        (
            Locale::PtBr,
            "Dispositivos com uma sessão ativa",
            "Carregando…",
        ),
        (Locale::Tr, "Etkin oturum açılmış cihazlar", "Yükleniyor…"),
    ] {
        assert_eq!(Key::SettingsRowDevicesDesc.t(locale), desc, "{locale:?}");
        assert_eq!(
            Key::SettingsRowDevicesLoading.t(locale),
            loading,
            "{locale:?}"
        );
    }
}

#[test]
fn cloud_error_and_notice_keys_translate_in_every_tier1_locale() {
    let keys = [
        Key::CloudDialogLocalCopyFailed,
        Key::CloudSignInSelectServer,
        Key::CollabDiscussionMarkReadFailed,
        Key::CollabSurfacesInviteUnavailable,
        Key::DocHistoryErrOpenDoc,
        Key::DocHistoryErrReadOnly,
        Key::DocHistoryErrWorkspaceInactive,
        Key::DocHistoryErrWriteProtected,
        Key::SettingsWorkspaceInviteLinkCreated,
        Key::SettingsWorkspaceInviteLinkRevoked,
        Key::SettingsWorkspaceMemberApproved,
        Key::SettingsWorkspaceMemberRoleUpdated,
    ];
    for key in keys {
        let en = key.t(Locale::En);
        assert!(!en.is_empty(), "{key:?} en");
        for locale in Locale::ALL
            .into_iter()
            .filter(|l| l.is_tier1() && *l != Locale::En)
        {
            let got = key.t(locale);
            assert!(!got.is_empty(), "{key:?} {locale:?}");
            assert_ne!(got, en, "{key:?} {locale:?} must not fall back to English");
        }
    }
}

#[test]
fn spanish_regional_september_calendar_month_uses_sep_while_es_keeps_sept() {
    assert_eq!(Key::ShellCalendarDateMonthsSeptember.t(Locale::Es), "sept");
    assert_eq!(Key::ShellCalendarDateMonthsSeptember.t(Locale::EsAr), "sep");
    assert_eq!(Key::ShellCalendarDateMonthsSeptember.t(Locale::EsCl), "sep");
}
