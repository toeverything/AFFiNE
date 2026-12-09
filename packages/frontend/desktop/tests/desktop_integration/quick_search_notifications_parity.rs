//! Integration tests for QuickSearch 0.27.5 parity and Notifications InboxMenu closing behavior.

use std::{rc::Rc, time::Duration};

use affine_client::search::{BlockSearchHit, SnippetPart};
use affine_desktop::{
    DesktopAppState, DesktopShellView, DocViewMode, Locale, QuickCommandId, QuickSearchItem,
    i18n::{create_new_doc_as, workbench},
    register_desktop_fonts,
};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result};
use ui::{
    AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
    HeadlessWindow, Keystroke, PlatformInputHandler, PlatformWindow as _, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

struct ParityHost {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl ParityHost {
    fn open(theme: ThemeMode, lang: &str) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-08");
        state.display_language = lang.to_owned();
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
        })?;
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("desktop window")?;
        window.request_frame();
        platform.run_until_parked();
        Ok(Self {
            platform,
            app,
            handle,
            window,
        })
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn key(&self, spec: &'static str) -> Result<()> {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(spec).expect("valid keystroke"), cx);
            })
        })?;
        self.frame();
        Ok(())
    }

    fn has(&self, id: &str) -> Result<bool> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window.frame_snapshot().elements.contains_key(id)
            })
        })
    }

    fn type_query(&self, query: &str) -> Result<()> {
        let mut window = self.window.clone();
        let mut input: PlatformInputHandler =
            window.take_input_handler().context("search input")?;
        input.replace_text_in_range(None, query);
        window.set_input_handler(input);
        self.frame();
        Ok(())
    }
}

#[test]
fn quick_search_23_locale_creation_group_and_sidebar_toggle_copy() -> Result<()> {
    let locales = [
        (
            "en",
            "New",
            "Collapse left sidebar",
            "Expand left sidebar",
            "New \"quasar\" page",
            "New \"quasar\" edgeless",
        ),
        (
            "zh-Hans",
            "新建",
            "折叠左侧边栏",
            "展开左侧边栏",
            "新建 “quasar” 为标题的文档",
            "新建 “quasar” 为标题的无界页面",
        ),
        (
            "zh-Hant",
            "新建",
            "收起左側邊欄",
            "展開左側邊欄",
            "新建 “quasar” 为标题的文档",
            "新建 “quasar” 为标题的無界页面",
        ),
        (
            "ja",
            "新しい",
            "左側のサイドバーを折りたたむ",
            "左側のサイドバーを展開",
            "新しい「quasar」ページ",
            "新しい \"quasar\" エッジレス",
        ),
        (
            "ko",
            "새로 만들기",
            "왼쪽 사이드바 접기",
            "왼쪽 사이드바 펼치기",
            "새 \"quasar\" 페이지",
            "새 \"quasar\" 엣지리스",
        ),
        (
            "de",
            "Neu",
            "Linke Seitenleiste zuklappen",
            "Linke Seitenleiste aufklappen",
            "Neue \"quasar\" Seite",
            "Neues \"quasar\" Edgeless",
        ),
        (
            "fr",
            "Nouveau",
            "Rabattre la barre latérale de gauche",
            "Agrandir la barre latérale de gauche",
            "Nouveau document \"quasar\"",
            "Nouvelle page sans bords \"quasar\"",
        ),
        (
            "es",
            "Nuevo",
            "Ocultar panel lateral izquierdo",
            "Mostrar panel lateral izquierdo",
            "Nueva página \"quasar\"",
            "Nuevo \"quasar\" sin bordes",
        ),
        (
            "pt-BR",
            "Novo",
            "Recolher barra lateral esquerda",
            "Expandir barra lateral esquerda",
            "Nova página \"quasar\"",
            "Nova página sem bordas \"quasar\"",
        ),
        (
            "ru",
            "Новая",
            "Свернуть левую боковую панель",
            "Развернуть левую боковую панель",
            "Новый документ \"quasar\"",
            "Новый Холст \"quasar\"\n",
        ),
        (
            "pl",
            "Nowy",
            "Zwiń lewy pasek boczny",
            "Rozwiń lewy pasek boczny",
            "Nowa strona \"quasar\"",
            "Nowy \"quasar\" bez krawędzi",
        ),
        (
            "uk",
            "Новий",
            "Згорнути ліву бокову панель",
            "Розгорнути ліву бокову панель",
            "Нова сторінка \"quasar\"",
            "Новий \"quasar\" без країв",
        ),
        (
            "it",
            "Nuovo",
            "Nascondi sidebar sinistra",
            "Mostra sidebar sinistra",
            "Nuova pagina \"quasar\"",
            "Nuova \"quasar\" senza bordi",
        ),
        (
            "ca",
            "Nou",
            "Oculta el panell lateral esquerre",
            "Mostra el panell lateral esquerre",
            "Nova pàgina \"quasar\"",
            "Nou \"quasar\" edgeless",
        ),
        (
            "da",
            "Ny",
            "Skjul venstre sidepanel",
            "Udvid venstre sidepanel",
            "New \"quasar\" page",
            "New \"quasar\" edgeless",
        ),
        (
            "nb-NO",
            "Ny",
            "Skjul venstre sidepanel",
            "Utvid venstre sidepanel",
            "New \"quasar\" page",
            "New \"quasar\" edgeless",
        ),
        (
            "sv-SE",
            "Ny",
            "Minimera vänster sidofält",
            "Expandera vänster sidofält",
            "Ny \"quasar\" sida",
            "Nytt \"quasar\" edgeless",
        ),
        (
            "ar",
            "جديد",
            "طي الشريط الجانبي الأيسر",
            "توسيع الشريط الجانبي الأيسر",
            "جديد \"quasar\" صفحة",
            "جديد \"quasar\" بدون حدود",
        ),
        (
            "fa",
            "جدید",
            "جمع کردن نوار کناری چپ",
            "گسترش نوار کناری چپ",
            "صفحه جدید \"quasar\"",
            "بدون حاشیه جدید \"quasar\"",
        ),
        (
            "tr",
            "Yeni",
            "Sol kenar çubuğunu daralt",
            "Sol kenar çubuğunu genişlet",
            "Yeni \"quasar\" sayfası",
            "Yeni \"quasar\" sonsuz tuvali",
        ),
        (
            "hi",
            "नया",
            "बायाँ साइडबार संक्षिप्त करें",
            "बायाँ साइडबार विस्तृत करें",
            "New \"quasar\" page",
            "New \"quasar\" edgeless",
        ),
        (
            "kk",
            "Жаңа",
            "Сол жақ бүйірлік тақтаны жина",
            "Сол жақ бүйірлік тақтаны жаз",
            "Жаңа «quasar» беті",
            "Жаңа «quasar» кенебі",
        ),
        (
            "ur",
            "نیا",
            "بائیں سائڈبار کو سکیڑیں۔",
            "بائیں سائڈبار کو پھیلائیں۔",
            "نیا \"quasar\" صفحہ",
            "نیا \"quasar\" بے کنارہ",
        ),
    ];

    for (code, creation_label, collapse_label, expand_label, page, edgeless) in locales {
        let locale = Locale::parse_exact(code).context("valid locale")?;
        for (command, is_edgeless, expected) in [
            (QuickCommandId::NewPage, false, page),
            (QuickCommandId::NewEdgeless, true, edgeless),
        ] {
            assert_eq!(
                QuickSearchItem::Command(command).localized_group_for_query(
                    workbench(code),
                    locale,
                    true
                ),
                creation_label,
                "{code}: Creation group"
            );
            assert_eq!(
                create_new_doc_as(locale, "quasar", is_edgeless),
                expected,
                "{code}: Creation title"
            );
        }
        assert_eq!(
            QuickCommandId::ToggleSidebar.label_for_sidebar(locale, true),
            collapse_label
        );
        assert_eq!(
            QuickCommandId::ToggleSidebar.label_for_sidebar(locale, false),
            expand_label
        );

        let host = ParityHost::open(ThemeMode::Light, code)?;
        host.app.update(|cx| {
            host.handle.update(cx, |shell, window, cx| {
                shell.state.sidebar.open = false;
                shell.open_search(window, cx);
            })
        })?;
        host.frame();

        host.type_query(expand_label)?;

        let matched = host.app.update(|cx| {
            host.handle.update(cx, |shell, _, _| {
                let state = shell.state();
                let items = state.quick_search.items(&state.store);
                items.contains(&QuickSearchItem::Command(QuickCommandId::ToggleSidebar))
                    && items.contains(&QuickSearchItem::Command(QuickCommandId::NewPage))
                    && items.contains(&QuickSearchItem::Command(QuickCommandId::NewEdgeless))
            })
        })?;
        assert!(
            matched,
            "locale {code} must match expand label and include creation items"
        );

        // Pressing Enter on the matched ToggleSidebar expands the sidebar.
        host.key("enter")?;
        let sidebar_open = host.app.update(|cx| {
            host.handle
                .update(cx, |shell, _, _| shell.state.sidebar.open)
        })?;
        assert!(
            sidebar_open,
            "locale {code}: ToggleSidebar command must expand sidebar"
        );
    }
    Ok(())
}

#[test]
fn quick_search_block_hits_preserve_doc_mode_and_open_target_document() -> Result<()> {
    let host = ParityHost::open(ThemeMode::Dark, "en")?;
    let (edgeless_id, journal_id) = host.app.update(|cx| {
        host.handle.update(cx, |shell, window, cx| {
            let e_id = shell.state.store.create_doc(
                "Canvas Spec",
                DocMode::Edgeless,
                None,
                1_764_520_000_000,
            );
            let j_id = shell.state.store.create_doc(
                "2026-12-08",
                DocMode::Page,
                Some("2026-12-08".into()),
                1_764_530_000_000,
            );
            let e_clone = e_id.clone();
            let j_clone = j_id.clone();
            shell
                .state
                .quick_search
                .set_block_search_source(Some(Rc::new(move |_ws, _q| {
                    let e_id = e_clone.clone();
                    let j_id = j_clone.clone();
                    Box::pin(async move {
                        Ok(vec![
                            BlockSearchHit {
                                doc_id: e_id,
                                block_id: "blk-e".into(),
                                snippet: vec![SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                }],
                            },
                            BlockSearchHit {
                                doc_id: j_id,
                                block_id: "blk-j".into(),
                                snippet: vec![SnippetPart {
                                    text: "quasar".into(),
                                    matched: true,
                                }],
                            },
                        ])
                    })
                })));
            shell.open_search(window, cx);
            (e_id, j_id)
        })
    })?;
    host.frame();

    host.type_query("quasar")?;
    host.platform.advance_clock(Duration::from_millis(120));
    host.platform.run_until_parked();
    host.frame();

    for (id, block, mode) in [
        (&edgeless_id, "blk-e", DocViewMode::Edgeless),
        (&journal_id, "blk-j", DocViewMode::Page),
    ] {
        let row = format!("desktop.qs.block.{id}.{block}");
        assert!(host.has(&row)?);
        let center = host.app.update(|cx| {
            host.handle.update(cx, |shell, window, _| {
                assert_ne!(
                    shell.state.split.active().active_route().doc_id(),
                    Some(id.as_str())
                );
                let bounds = window.frame_snapshot().elements[&row].bounds;
                point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                )
            })
        })?;
        host.window.simulate_click(center);
        host.frame();
        host.app.update(|cx| {
            host.handle.update(cx, |shell, _, _| {
                let pane = shell.state.split.active();
                assert_eq!(pane.active_route().doc_id(), Some(id.as_str()));
                assert_eq!(pane.active_mode(), mode);
                assert!(!shell.state.quick_search.open);
            })
        })?;
        if mode == DocViewMode::Edgeless {
            host.app.update(|cx| {
                host.handle
                    .update(cx, |shell, window, cx| shell.open_search(window, cx))
            })?;
            host.frame();
            host.type_query("quasar")?;
            host.platform.advance_clock(Duration::from_millis(120));
            host.platform.run_until_parked();
            host.frame();
        }
    }
    Ok(())
}
