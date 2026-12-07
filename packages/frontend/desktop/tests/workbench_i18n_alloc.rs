//! Zero-allocation static i18n lookup and 1,000-switch non-leak verification.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use affine_desktop::{
    DesktopAppState, QuickCommandId,
    i18n::{
        Locale, export_menu, export_menu_for, extract_password_link_label, parse_legal_message,
        qa_state, quick_command_label, sign_in, sign_in_for, workbench, workbench_for,
    },
    quick_search::QuickSearchState,
};
use ui_tokens::ThemeMode;

struct CountingAlloc;

thread_local! {
    static COUNT_ALLOCS: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOCS: Cell<usize> = const { Cell::new(0) };
    static THREAD_DEALLOCS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_ALLOCS.get() {
            THREAD_ALLOCS.set(THREAD_ALLOCS.get() + 1);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNT_ALLOCS.get() {
            THREAD_DEALLOCS.set(THREAD_DEALLOCS.get() + 1);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn measure_allocs<R>(f: impl FnOnce() -> R) -> (usize, usize, R) {
    THREAD_ALLOCS.set(0);
    THREAD_DEALLOCS.set(0);
    COUNT_ALLOCS.set(true);
    let out = f();
    COUNT_ALLOCS.set(false);
    (THREAD_ALLOCS.get(), THREAD_DEALLOCS.get(), out)
}

#[test]
fn fixed_workbench_lookups_perform_zero_heap_allocations() {
    let tags = [
        "en", "en-US", "zh-Hans", "zh_CN", "zh-TW", "zh-Hant", "ja", "ko", "de", "fr", "es",
        "es-AR", "pt-BR", "pt-PT", "ru", "unknown",
    ];
    // Warm up nothing; pure static match tables need zero initialization.
    let (allocs, deallocs, _) = measure_allocs(|| {
        for _ in 0..200 {
            for tag in tags {
                let locale = Locale::parse(tag);
                let strings = workbench(tag);
                let via_enum = workbench_for(locale);
                assert!(std::ptr::eq(strings, via_enum));
                assert!(!strings.all_docs.is_empty());
                assert!(!strings.trash.is_empty());
                assert!(!strings.share.is_empty());
                let _ = quick_command_label(locale, QuickCommandId::ToggleSidebar);
                let _ = qa_state(locale, true);
                let _ = qa_state(locale, false);
                let si = sign_in(tag);
                let si_enum = sign_in_for(locale);
                assert!(std::ptr::eq(si, si_enum));
                assert!(!si.sign_in_title.is_empty());
                assert!(!si.email_continue.is_empty());
                assert!(!si.code_continue.is_empty());
                assert!(!si.server_connect.is_empty());
                let legal = parse_legal_message(si.legal_message);
                assert!(!legal.terms.is_empty());
                assert!(!legal.privacy.is_empty());
                assert!(!extract_password_link_label(si.code_password_link).is_empty());
                let em = export_menu(tag);
                let em_enum = export_menu_for(locale);
                assert!(std::ptr::eq(em, em_enum));
                assert!(!em.share.is_empty());
                assert!(!em.export.is_empty());
                assert!(!em.export_to_html.is_empty());
                assert!(!em.export_to_markdown.is_empty());
                assert!(!em.copy_as_markdown.is_empty());
                assert!(!em.export_to_snapshot.is_empty());
                assert!(!em.print.is_empty());
                assert!(!em.share_via_export_desc.is_empty());
                assert!(!em.share_via_print_desc.is_empty());
                assert!(!em.export_failed.is_empty());
            }
        }
    });
    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations during static i18n lookup"
    );
    assert_eq!(
        deallocs, 0,
        "expected 0 heap deallocations during static i18n lookup"
    );
}

#[test]
fn thousand_language_switches_preserve_static_pointers_and_do_not_leak() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let mut qs = QuickSearchState::default();
    let en_ptr = workbench("en") as *const _;
    let zh_ptr = workbench("zh-Hans") as *const _;
    assert_ne!(en_ptr, zh_ptr);

    let sequence = ["zh-Hans", "ja", "de", "ru", "pt-BR", "en"];
    let mut net_live_after_warmup: Option<isize> = None;

    for round in 0..1_000 {
        let lang = sequence[round % sequence.len()];
        let (allocs, deallocs, ()) = measure_allocs(|| {
            state.display_language.clear();
            state.display_language.push_str(lang);
            let t = workbench(&state.display_language);
            let _ = t.all_docs;
            let _ = t.favorites;
            let _ = t.trash;
            let _ = quick_command_label(
                Locale::parse(&state.display_language),
                QuickCommandId::NewPage,
            );
            let _ = sign_in(&state.display_language).sign_in_title;
            let _ = export_menu(&state.display_language).export_to_html;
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
        workbench(&state.display_language) as *const _,
        workbench("ru") as *const _
    );
    state.display_language = "en".to_owned();
    assert_eq!(workbench(&state.display_language) as *const _, en_ptr);
    assert!(std::ptr::eq(sign_in("zh_CN"), sign_in_for(Locale::ZhHans)));
    assert!(std::ptr::eq(
        export_menu("zh_CN"),
        export_menu_for(Locale::ZhHans)
    ));
}

#[test]
fn preferences_json_reloads_saved_display_language() {
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let dir = std::env::temp_dir().join(format!("affine-i18n-prefs-{nonce:x}"));
    std::fs::create_dir_all(&dir).expect("prefs dir");
    let prefs = dir.join("preferences.json");

    for (raw, expected) in [
        (r#"{"language":"zh-Hans"}"#, "zh-Hans"),
        (r#"{"language":"zh-Hant"}"#, "zh-Hant"),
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
    assert_eq!(Locale::parse("zh_CN"), Locale::ZhHans);
    assert!(std::ptr::eq(workbench("zh_CN"), workbench("zh-Hans")));

    let _ = std::fs::remove_dir_all(&dir);
}
