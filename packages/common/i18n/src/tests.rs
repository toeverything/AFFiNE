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
