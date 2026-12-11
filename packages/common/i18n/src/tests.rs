use super::{
    Key, Locale, doc_page_header_hide_properties, install_pool, missing_pools,
    shell_selection_count,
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
