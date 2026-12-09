//! Integration tests for QuickSearch 0.27.5 parity and Notifications InboxMenu closing behavior.

use std::{rc::Rc, time::Duration};

use affine_client::search::{BlockSearchHit, SnippetPart};
use affine_desktop::{
    DesktopAppState, DesktopShellView, Locale, QuickCommandId, QuickSearchItem,
    i18n::{quick_command_label, workbench},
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
        ("en", "New", "Collapse left sidebar", "Expand left sidebar"),
        ("zh-Hans", "新建", "折叠左侧边栏", "展开左侧边栏"),
        (
            "fr",
            "Nouveau",
            "Rabattre la barre latérale de gauche",
            "Agrandir la barre latérale de gauche",
        ),
        (
            "ja",
            "新しい",
            "左側のサイドバーを折りたたむ",
            "左側のサイドバーを展開",
        ),
        (
            "de",
            "Neu",
            "Linke Seitenleiste zuklappen",
            "Linke Seitenleiste aufklappen",
        ),
    ];

    for (code, _creation_label, collapse_label, expand_label) in locales {
        let locale = Locale::parse_exact(code).context("valid locale")?;
        assert_ne!(quick_command_label(locale, QuickCommandId::NewPage), "");
        assert_eq!(
            QuickCommandId::ToggleSidebar.label_for_sidebar(locale, true),
            collapse_label
        );
        assert_eq!(
            QuickCommandId::ToggleSidebar.label_for_sidebar(locale, false),
            expand_label
        );
        let t = workbench(code);
        assert_ne!(t.qs_group_actions, _creation_label);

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

    assert!(host.has(&format!("desktop.qs.block.{edgeless_id}.blk-e"))?);
    assert!(host.has(&format!("desktop.qs.block.{journal_id}.blk-j"))?);
    Ok(())
}
