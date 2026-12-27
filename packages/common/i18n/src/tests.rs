use super::{
    Key, Locale, desktop_selection_collection_count, desktop_selection_tag_count,
    doc_page_header_hide_properties, install_pool, missing_pools, mobile_auth_workspace_docs,
    mobile_shell_confirm_trash_body, mobile_shell_folder_deleted_title, shell_selection_count,
};

#[test]
fn keys_read_the_locale_and_its_fallback_chain() {
    for (locale, expected) in [
        (Locale::En, "Done"),
        (Locale::ZhHans, "已完成"),
        (Locale::ZhTw, "完成"),
        (Locale::ZhHk, "完成"),
        (Locale::Ja, "完了"),
        (Locale::EsAr, "Hecho"),
    ] {
        assert_eq!(Key::ShellLabelsDone.t(locale), expected, "{locale:?}");
    }
}

#[test]
fn tier1_locales_translate_every_key_of_the_mobile_shell() {
    for locale in Locale::ALL.into_iter().filter(|locale| locale.is_tier1()) {
        let text = Key::MobileShellTabHome.t(locale);
        assert!(!text.is_empty(), "{locale:?}");
        if locale != Locale::En {
            assert_ne!(text, Key::MobileShellTabHome.t(Locale::En), "{locale:?}");
        }
    }
}

#[test]
fn template_and_plural_functions_fill_placeholders() {
    assert_eq!(shell_selection_count(Locale::En, &3), "3 selected");
    assert_eq!(shell_selection_count(Locale::ZhHans, &3), "已选择 3 篇文档");
    for (locale, count, expected) in [
        (Locale::En, 1, "hide 1 property"),
        (Locale::En, 2, "hide 2 properties"),
        (Locale::De, 1, "1 Eigenschaft ausblenden"),
        (Locale::De, 4, "4 Eigenschaften ausblenden"),
        (Locale::ZhHans, 1, "隐藏了 1 个属性"),
    ] {
        assert_eq!(
            doc_page_header_hide_properties(locale, count),
            expected,
            "{locale:?}"
        );
    }
}

#[test]
fn desktop_selection_counts_match_the_tier1_tag_and_collection_texts() {
    for (locale, count, tag, collection) in [
        (Locale::En, 1, "1 tag selected", "1 collection selected"),
        (
            Locale::En,
            2,
            "2 tag(s) selected",
            "2 collection(s) selected",
        ),
        (Locale::De, 1, "1 Tag ausgewählt", "1 Sammlung ausgewählt"),
        (
            Locale::De,
            2,
            "2 Tag(s) ausgewählt",
            "2 Sammlung(en) ausgewählt",
        ),
        (
            Locale::Fr,
            0,
            "0 tag sélectionné",
            "0 collection sélectionnée",
        ),
        (
            Locale::Fr,
            2,
            "2 tag(s) sélectionné(s)",
            "2 collection(s) sélectionnée(s)",
        ),
        (
            Locale::Ja,
            2,
            "2 タグが選択されました",
            "2 コレクションを選択中",
        ),
        (Locale::ZhHans, 2, "已选择 2 个标签", "已选择 2 个精选"),
        (Locale::ZhHk, 2, "2 個標籤已選", "2 個精選已選"),
        (Locale::ZhTw, 2, "2 個標籤已選", "2 個精選已選"),
    ] {
        assert_eq!(
            desktop_selection_tag_count(locale, count),
            tag,
            "{locale:?}"
        );
        assert_eq!(
            desktop_selection_collection_count(locale, count),
            collection,
            "{locale:?}"
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_builds_bundle_every_pool() {
    for locale in Locale::ALL {
        assert_eq!(missing_pools(locale).count(), 0, "{locale:?}");
        assert_eq!(install_pool(locale, b"not a pool"), Ok(()), "{locale:?}");
    }
}

#[test]
fn page_header_and_properties_texts_resolve_in_every_locale() {
    let keys = [
        Key::DesktopTabMenuPin,
        Key::DesktopTabMenuUnpin,
        Key::DesktopTabMenuDuplicate,
        Key::DesktopTabMenuSeparate,
        Key::DesktopTabMenuClose,
        Key::DesktopTabMenuCloseOthers,
        Key::ShellWorkbenchOpenInSplitView,
        Key::ShellWorkbenchPageNotFound,
        Key::DocPropertiesTypeHere,
        Key::DocHistoryUnnamed,
        Key::DesktopMenuProperties,
        Key::DocPageHeaderEmpty,
        Key::DocPageHeaderUntitled,
        Key::SettingsWorkspacePropertyType,
        Key::SettingsWorkspaceAdded,
        Key::SettingsWorkspaceDeleteProperty,
        Key::SettingsWorkspaceCancel,
        Key::SettingsWorkspaceVisibilityAlwaysShow,
        Key::SettingsWorkspaceVisibilityHideWhenEmpty,
        Key::SettingsWorkspaceVisibilityAlwaysHide,
    ];
    for locale in Locale::ALL {
        for key in keys {
            assert!(!key.t(locale).trim().is_empty(), "{key:?} {locale:?}");
        }
    }
}

#[test]
fn page_header_texts_use_the_expected_translations() {
    for (key, locale, expected) in [
        (
            Key::ShellWorkbenchPageNotFound,
            Locale::En,
            "Page not found",
        ),
        (
            Key::ShellWorkbenchPageNotFound,
            Locale::ZhHans,
            "404 - 页面未找到",
        ),
        (
            Key::ShellWorkbenchPageNotFound,
            Locale::Ja,
            "ページが見つかりません",
        ),
        (
            Key::ShellWorkbenchPageNotFound,
            Locale::De,
            "Seite nicht gefunden",
        ),
        (Key::ShellWorkbenchPageNotFound, Locale::ZhTw, "找不到頁面"),
        (Key::DesktopTabMenuPin, Locale::ZhHans, "固定标签页"),
        (
            Key::DesktopTabMenuCloseOthers,
            Locale::Fr,
            "Fermer les autres onglets",
        ),
        (Key::DocPropertiesTypeHere, Locale::Ja, "ここに入力..."),
        (Key::DocHistoryUnnamed, Locale::ZhHans, "未命名"),
    ] {
        assert_eq!(key.t(locale), expected, "{key:?} {locale:?}");
    }
}

#[test]
fn mobile_shell_synced_js_0275_texts_resolve_in_ar_fa_and_non_tier1_locales() {
    for (key, locale, expected) in [
        (Key::MobileAuthSectionSupport, Locale::Ar, "ادعمنا"),
        (Key::MobileAuthSupportInvite, Locale::Ar, "ادعُ صديقًا"),
        (Key::MobileAuthSupportRate, Locale::Ar, "قيّم AFFiNE"),
        (Key::MobileHomeNewFavoriteDoc, Locale::Ar, "مستند جديد"),
        (Key::MobileHomeNewFolderDoc, Locale::Ar, "مستند جديد"),
        (Key::MobileHomeNewLinkedDoc, Locale::Ar, "مستند مرتبط جديد"),
        (
            Key::MobileShellDefaultModeChangedTitle,
            Locale::Ar,
            "تم تغيير الوضع الافتراضي",
        ),
        (
            Key::MobileShellDefaultModeEdgelessMessage,
            Locale::Ar,
            "تم تغيير الوضع الافتراضي لهذا المستند إلى وضع بلا حدود",
        ),
        (
            Key::MobileShellDefaultModePageMessage,
            Locale::Ar,
            "تم تغيير الوضع الافتراضي لهذا المستند إلى وضع الصفحة",
        ),
        (
            Key::MobileShellFolderDeletedMessage,
            Locale::Ar,
            "حذف المجلد لن يؤدي إلى حذف أي مستندات أو علامات أو مجموعات.",
        ),
        (Key::MobileHomeQuickSearch, Locale::Fa, "جستجوی سریع"),
        (Key::MobileHomeRecent, Locale::Fa, "اخیر"),
        (Key::MobileHomeOrganize, Locale::Fa, "سازماندهی"),
        (Key::MobileHomeNewFavoriteDoc, Locale::Fa, "سند جدید"),
        (Key::MobileHomeNewFolderDoc, Locale::Fa, "سند جدید"),
        (Key::MobileHomeNewLinkedDoc, Locale::Fa, "سند مرتبط جدید"),
        (Key::MobileShellAllDocsHeading, Locale::Fa, "تمام اسناد"),
        (Key::MobileShellTabExplorer, Locale::Fa, "تمام اسناد"),
        (Key::MobileShellSwitchWorkspace, Locale::Fa, "فضای کاری"),
        // Untranslated in JS 0.27.5 fa.json or absent in JS 0.27.5: keep English fallback.
        (Key::MobileAuthSectionSupport, Locale::Fa, "Support us"),
        (Key::MobileShellMoreActions, Locale::Ar, "More actions"),
        (Key::MobileShellMoreActions, Locale::Fa, "More actions"),
    ] {
        assert_eq!(key.t(locale), expected, "{key:?} {locale:?}");
    }

    assert_eq!(
        mobile_shell_folder_deleted_title(Locale::Ar, &"Design"),
        "حذف Design"
    );
    assert_eq!(
        mobile_shell_folder_deleted_title(Locale::Fa, &"Design"),
        "حذف Design"
    );
    assert_eq!(
        mobile_shell_confirm_trash_body(Locale::Fa, &"Notes"),
        "Notes به سطل زباله منتقل خواهد شد"
    );
    for (locale, count, expected) in [
        (Locale::NbNo, 1, "1 dokument"),
        (Locale::Ru, 1, "1 документ"),
        (Locale::Ru, 3, "3 документа"),
        (Locale::Ru, 5, "5 документов"),
        (Locale::Uk, 1, "1 документ"),
        (Locale::Uk, 5, "5 документів"),
        (Locale::Pl, 1, "1 dokument"),
        (Locale::Pl, 5, "5 dokumentów"),
        (Locale::Ar, 0, "0 مستند"),
        (Locale::Ar, 1, "1 مستند"),
        (Locale::Ar, 2, "2 مستندان"),
        (Locale::Ar, 5, "5 مستندات"),
        (Locale::Ar, 11, "11 مستندًا"),
        (Locale::Fa, 1, "1 سند"),
        (Locale::Fa, 3, "3 اسناد"),
    ] {
        assert_eq!(
            mobile_auth_workspace_docs(locale, count),
            expected,
            "{locale:?} count={count}"
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mobile_settings_synced_locales_translate_own_catalog_entries() {
    for (key, locale, expected) in [
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Ca,
            "Idioma de visualització",
        ),
        (Key::MobileShellSettingsGroupsLanguage, Locale::Es, "Idioma"),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Fa,
            "زبان نمایش",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Hu,
            "Megjelenítési nyelv",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::It,
            "Lingua di visualizzazione",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Kk,
            "Интерфейс тілі",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Ko,
            "표시 언어",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Pl,
            "Język wyświetlania",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::PtBr,
            "Idioma de exibição",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Ru,
            "Язык интерфейса",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::SvSe,
            "Visningsspråk",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Tr,
            "Ekran dili",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Uk,
            "Мова відображення",
        ),
        (
            Key::MobileShellSettingsGroupsLanguage,
            Locale::Ur,
            "ڈسپلے کی زبان",
        ),
        (
            Key::MobileShellSettingsGroupsAccount,
            Locale::Hu,
            "Fiók és adatok",
        ),
        (
            Key::MobileShellSettingsGroupsAccount,
            Locale::PtBr,
            "Conta e Dados",
        ),
        (
            Key::MobileShellSettingsGroupsAccount,
            Locale::SvSe,
            "Konto och data",
        ),
        (
            Key::MobileShellSettingsGroupsAccount,
            Locale::Tr,
            "Hesap ve Veriler",
        ),
        (
            Key::MobileShellSettingsGroupsExperimental,
            Locale::PtBr,
            "Experimental",
        ),
        (Key::MobileAuthAboutVersionTitle, Locale::SvSe, "Appversion"),
    ] {
        assert!(
            super::catalog::translates(locale, key),
            "{locale:?} must own {key:?} in its own pool rather than falling back"
        );
        assert_eq!(key.t(locale), expected, "{key:?} {locale:?}");
    }

    // Fallback controls: regional variants and untranslated keys are not owned by the leaf pool.
    assert!(!super::catalog::translates(
        Locale::EsAr,
        Key::MobileShellSettingsGroupsLanguage
    ));
    assert_eq!(
        Key::MobileShellSettingsGroupsLanguage.t(Locale::EsAr),
        "Idioma"
    );
    assert!(!super::catalog::translates(
        Locale::Fa,
        Key::MobileAuthSectionSupport
    ));
}
