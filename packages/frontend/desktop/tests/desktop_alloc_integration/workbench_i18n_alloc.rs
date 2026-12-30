//! Zero-allocation catalog lookup and 1,000-switch non-leak verification.

use affine_desktop::{
    DesktopAppState, DesktopRoute, QuickCommandId, locale_format,
    quick_search::{QuickSearchItem, QuickSearchState},
};
use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (usize, usize, R) {
    let (out, stats) = crate::alloc::measure(f);
    (stats.allocs, stats.deallocs, out)
}

#[test]
fn catalog_lookups_perform_zero_heap_allocations_after_the_first_lookup_of_a_locale() {
    let tags = [
        "en", "en-US", "zh-Hans", "zh_CN", "zh-TW", "zh-Hant", "ja", "ko", "de", "fr", "es",
        "es-AR", "pt-BR", "pt-PT", "ru", "unknown",
    ];
    // The first lookup in a locale splits its text pools into one table.
    for tag in tags {
        let _ = Key::ShellWorkbenchAllDocs.t(Locale::parse(tag));
    }
    let (allocs, deallocs, _) = measure_allocs(|| {
        for _ in 0..200 {
            for tag in tags {
                let locale = Locale::parse(tag);
                assert!(!Key::ShellWorkbenchAllDocs.t(locale).is_empty());
                assert!(!Key::ShellWorkbenchTrash.t(locale).is_empty());
                assert!(!Key::ShellWorkbenchShare.t(locale).is_empty());
                let _ = locale_format::quick_command_label(locale, QuickCommandId::ToggleSidebar);
                let _ = locale_format::qa_state(locale, true);
                let _ = locale_format::qa_state(locale, false);
                assert!(!Key::CloudSignInSignInTitle.t(locale).is_empty());
                assert!(!Key::CloudSignInEmailContinue.t(locale).is_empty());
                let legal =
                    locale_format::parse_legal_message(Key::CloudSignInLegalMessage.t(locale));
                assert!(!legal.terms.is_empty());
                assert!(!legal.privacy.is_empty());
                assert!(
                    !locale_format::extract_password_link_label(
                        Key::CloudSignInCodePasswordLink.t(locale)
                    )
                    .is_empty()
                );
                assert!(!Key::DocExportExportToHtml.t(locale).is_empty());
                assert!(!Key::DocExportExportFailed.t(locale).is_empty());
            }
        }
    });
    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations during catalog lookups"
    );
    assert_eq!(
        deallocs, 0,
        "expected 0 heap deallocations during catalog lookups"
    );
}

#[test]
fn thousand_language_switches_do_not_leak() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let mut qs = QuickSearchState::default();
    let sequence = ["zh-Hans", "ja", "de", "ru", "pt-BR", "en"];
    let mut net_live_after_warmup: Option<isize> = None;

    for round in 0..1_000 {
        let lang = sequence[round % sequence.len()];
        let (allocs, deallocs, ()) = measure_allocs(|| {
            state.display_language.clear();
            state.display_language.push_str(lang);
            let locale = state.locale();
            let _ = Key::ShellWorkbenchAllDocs.t(locale);
            let _ = Key::ShellWorkbenchFavorites.t(locale);
            let _ = Key::ShellWorkbenchTrash.t(locale);
            let _ = locale_format::quick_command_label(locale, QuickCommandId::NewPage);
            let _ = Key::CloudSignInSignInTitle.t(locale);
            let _ = Key::DocExportExportToHtml.t(locale);
            qs.set_query("");
        });
        let delta = allocs as isize - deallocs as isize;
        if round == 20 {
            net_live_after_warmup = Some(delta);
        } else if let Some(baseline) = net_live_after_warmup {
            assert!(
                delta <= baseline,
                "retained allocations grew on iteration {round}: delta={delta}, baseline={baseline}"
            );
        }
    }
    assert_eq!(
        state.locale(),
        Locale::parse(sequence[999 % sequence.len()])
    );
}

#[test]
fn preferences_json_reloads_saved_display_language() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let dir = std::env::temp_dir().join(format!("affine-i18n-prefs-{nonce:x}"));
    std::fs::create_dir_all(&dir).expect("prefs dir");
    let prefs = dir.join("preferences.json");

    for (raw, expected) in [
        (r#"{"language":"zh-Hans"}"#, "zh-Hans"),
        (r#"{"language":"zh-Hant"}"#, "zh-TW"),
        (r#"{"language":"zh-HK"}"#, "zh-HK"),
        (r#"{"language":"hu"}"#, "hu"),
        (r#"{"language":"ru"}"#, "ru"),
        (r#"{"language":"pt-BR"}"#, "pt-BR"),
        (r#"{"language":"unknown-tag"}"#, "en"),
        ("not-json", "en"),
    ] {
        std::fs::write(&prefs, raw).expect("write prefs");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
        state.bind_prefs_path(prefs.clone());
        assert_eq!(state.display_language, expected, "raw={raw}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quick_search_cached_items_with_recent_history_performs_zero_heap_allocations() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let mut visited = Vec::new();
    for idx in 0..20 {
        let id = state.store.create_doc(
            &format!("History Doc {idx:02}"),
            DocMode::Page,
            None,
            1_764_600_000_000 + idx as i64 * 1_000,
        );
        state.open_doc_in_active_pane(&id);
        visited.push(id);
    }
    state.navigate_active_pane(DesktopRoute::AllDocs);
    state.quick_search.open();
    state.quick_search.set_query("");

    let warmup = state.quick_search_items();
    assert!(!warmup.is_empty());
    for doc_id in [
        visited[19].as_str(),
        visited[18].as_str(),
        visited[17].as_str(),
    ] {
        assert!(
            warmup.iter().any(
                |item| matches!(item, QuickSearchItem::Doc { doc_id: id, .. } if id == doc_id)
            ),
            "expected recent doc {doc_id} in Quick Search results"
        );
    }

    let (allocs, deallocs, ()) = measure_allocs(|| {
        for _ in 0..20 {
            let items = state.quick_search_items();
            assert_eq!(items.len(), warmup.len());
        }
    });
    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations on Quick Search cache hit with >= 16 history entries"
    );
    assert_eq!(
        deallocs, 0,
        "expected 0 heap deallocations on Quick Search cache hit with >= 16 history entries"
    );
}
