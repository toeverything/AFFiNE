//! Headless workbench verification for EN -> zh-Hans -> EN live i18n switching and visual parity.

use affine_desktop::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};
use affine_i18n::Key;
use anyhow::{Context as _, Result};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, SnapshotRect,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

struct WorkbenchHost {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl WorkbenchHost {
    fn open(theme: ThemeMode, lang: &str) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-06");
        state.display_language = lang.to_owned();
        state.open_doc_in_active_pane("doc-arch");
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
        let host = Self {
            platform,
            app,
            handle,
            window,
        };
        host.frame();
        Ok(host)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn update_state(&self, edit: impl FnOnce(&mut DesktopAppState)) -> Result<()> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, cx| {
                edit(shell.state_mut());
                cx.notify();
            })
        })?;
        self.frame();
        Ok(())
    }

    fn snap_text(&self, id: &str) -> Result<Option<String>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .and_then(|el| el.text.clone())
            })
        })
    }

    fn snap_bounds(&self, id: &str) -> Result<SnapshotRect> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|el| el.bounds)
                    .with_context(|| format!("missing snapshot id {id}"))
            })
        })?
    }

    fn route_title(&self, route: DesktopRoute) -> Result<String> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, _| match &route {
                DesktopRoute::Doc(id) => shell
                    .state()
                    .store
                    .get_doc(id)
                    .map_or_else(String::new, |doc| doc.meta.title.clone()),
                DesktopRoute::AllDocs => Key::ShellWorkbenchAllDocsHeader
                    .t(shell.state().locale())
                    .to_owned(),
                _ => String::new(),
            })
        })
    }

    fn click(&self, id: &str) -> Result<()> {
        let rect = self.snap_bounds(id)?;
        self.window.simulate_click(point(
            px(rect.x + rect.width / 2.0),
            px(rect.y + rect.height / 2.0),
        ));
        self.frame();
        Ok(())
    }

    /// `Shift+Click`, which starts select mode from a document row.
    fn shift_click(&self, id: &str) -> Result<()> {
        let rect = self.snap_bounds(id)?;
        let position = point(
            px(rect.x + rect.width / 2.0),
            px(rect.y + rect.height / 2.0),
        );
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }));
        self.frame();
        Ok(())
    }

    fn has_snap_text(&self, expected: &str) -> Result<bool> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .values()
                    .any(|el| el.text.as_deref() == Some(expected))
            })
        })
    }

    fn doc_body_text(&self, doc_id: &str) -> Result<String> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, _| {
                shell
                    .state()
                    .store
                    .get_doc(doc_id)
                    .map_or_else(String::new, |doc| doc.meta.summary.clone())
            })
        })
    }

    fn capture(&self) -> Result<image::RgbaImage> {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image())
        })?
    }
}

#[test]
fn en_to_zh_hans_to_en_updates_workbench_same_frame_and_restores_layout() -> Result<()> {
    let host = WorkbenchHost::open(ThemeMode::Light, "en")?;
    let en = Locale::En;
    let zh = Locale::ZhHans;

    let doc_title_before = host.route_title(DesktopRoute::Doc("doc-arch".into()))?;
    let doc_body_before = host.doc_body_text("doc-arch")?;
    assert!(!doc_title_before.is_empty());

    let keys = [
        (
            "desktop.sidebar.quick_search",
            Key::ShellWorkbenchSearch.t(en),
            Key::ShellWorkbenchSearch.t(zh),
        ),
        (
            "desktop.sidebar.all_docs",
            Key::ShellWorkbenchAllDocs.t(en),
            Key::ShellWorkbenchAllDocs.t(zh),
        ),
        (
            "desktop.sidebar.journals",
            Key::ShellWorkbenchJournals.t(en),
            Key::ShellWorkbenchJournals.t(zh),
        ),
        (
            "desktop.sidebar.settings",
            Key::ShellWorkbenchSettings.t(en),
            Key::ShellWorkbenchSettings.t(zh),
        ),
        (
            "desktop.sidebar.sec.favorites",
            Key::ShellWorkbenchFavorites.t(en),
            Key::ShellWorkbenchFavorites.t(zh),
        ),
        (
            "desktop.sidebar.sec.folders",
            Key::ShellWorkbenchOrganize.t(en),
            Key::ShellWorkbenchOrganize.t(zh),
        ),
        (
            "desktop.sidebar.sec.collections",
            Key::ShellWorkbenchCollections.t(en),
            Key::ShellWorkbenchCollections.t(zh),
        ),
        (
            "desktop.sidebar.sec.tags",
            Key::ShellWorkbenchTags.t(en),
            Key::ShellWorkbenchTags.t(zh),
        ),
        (
            "desktop.sidebar.sec.others",
            Key::ShellWorkbenchOthers.t(en),
            Key::ShellWorkbenchOthers.t(zh),
        ),
        (
            "desktop.sidebar.trash",
            Key::ShellWorkbenchTrash.t(en),
            Key::ShellWorkbenchTrash.t(zh),
        ),
        (
            "desktop.topbar.share",
            Key::ShellWorkbenchShare.t(en),
            Key::ShellWorkbenchShare.t(zh),
        ),
    ];

    let mut initial_bounds = Vec::new();
    for &(id, expected_en, _) in &keys {
        assert_eq!(
            host.snap_text(id)?.as_deref(),
            Some(expected_en),
            "EN text mismatch on {id}"
        );
        initial_bounds.push((id, host.snap_bounds(id)?));
    }

    // Switch live to zh-Hans: verify immediate same-frame update, document preservation, and ID parity.
    host.update_state(|state| {
        state.display_language = "zh-Hans".to_owned();
    })?;
    for &(id, _, expected_zh) in &keys {
        assert_eq!(
            host.snap_text(id)?.as_deref(),
            Some(expected_zh),
            "zh-Hans text mismatch on {id}"
        );
    }
    assert_eq!(
        host.route_title(DesktopRoute::Doc("doc-arch".into()))?,
        doc_title_before,
        "user document title must remain untranslated"
    );
    assert_eq!(
        host.doc_body_text("doc-arch")?,
        doc_body_before,
        "user document body must remain untranslated"
    );

    // Check AllDocs explorer & QuickSearch while in zh-Hans.
    host.update_state(|state| {
        state.navigate_active_pane(DesktopRoute::AllDocs);
    })?;
    assert_eq!(
        host.snap_text("desktop.explorer.new_doc")?.as_deref(),
        Some(Key::ShellWorkbenchNewDoc.t(zh))
    );
    assert!(host.snap_bounds("desktop.explorer.nav.docs").is_ok());

    host.update_state(|state| {
        state.open_quick_search();
    })?;
    assert!(host.snap_bounds("desktop.qs.input").is_ok());

    host.update_state(|state| {
        state.quick_search.close();
        state.navigate_active_pane(DesktopRoute::Trash);
    })?;
    assert!(host.snap_bounds("desktop.trash.view").is_ok());

    // Return to Doc and switch back to EN: all labels and geometry must match 1:1.
    host.update_state(|state| {
        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        state.display_language = "en".to_owned();
    })?;
    for ((id, expected_en, _), (_, before_rect)) in keys.iter().zip(initial_bounds.iter()) {
        assert_eq!(
            host.snap_text(id)?.as_deref(),
            Some(*expected_en),
            "restored EN text mismatch on {id}"
        );
        let after_rect = host.snap_bounds(id)?;
        assert!(
            (after_rect.x - before_rect.x).abs() < 0.01
                && (after_rect.y - before_rect.y).abs() < 0.01
                && (after_rect.width - before_rect.width).abs() < 0.01
                && (after_rect.height - before_rect.height).abs() < 0.01,
            "layout geometry did not restore 1:1 for {id}: before={before_rect:?}, after={after_rect:?}"
        );
    }
    Ok(())
}

#[test]
fn italian_explorer_trash_and_french_all_docs_header_follow_official_copy() -> Result<()> {
    // 1. Italian: 2 selected.
    let host = WorkbenchHost::open(ThemeMode::Light, "it")?;
    host.update_state(|state| {
        state.navigate_active_pane(DesktopRoute::AllDocs);
    })?;
    host.shift_click("desktop.list.doc.doc-arch")?;
    host.click("desktop.list.doc.doc-sync")?;
    assert_eq!(
        host.snap_text("desktop.explorer.selected")?.as_deref(),
        Some("2 selezionato")
    );

    // 2. Same active selection in zh-Hans and French: verify aligned All Docs header and n_selected bar.
    host.update_state(|state| {
        state.display_language = "zh-Hans".to_owned();
    })?;
    assert!(host.has_snap_text("全部文档")?);
    assert_eq!(
        host.snap_text("desktop.explorer.selected")?.as_deref(),
        Some("已选择 2 篇文档")
    );

    host.update_state(|state| {
        state.display_language = "fr".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.sidebar.all_docs")?.as_deref(),
        Some("Toutes les pages")
    );
    assert_eq!(
        host.snap_text("desktop.explorer.nav.docs")?.as_deref(),
        Some("Documents")
    );
    assert_eq!(
        host.route_title(DesktopRoute::AllDocs)?,
        "Tous les documents"
    );
    assert!(
        host.has_snap_text("Tous les documents")?,
        "expected French All Docs header/tab title 'Tous les documents' in frame snapshot"
    );
    assert_eq!(
        host.snap_text("desktop.explorer.selected")?.as_deref(),
        Some("2 sélectionnés")
    );

    // 3. Trash permanent delete confirmation title across it / zh-Hans / fr / en.
    host.update_state(|state| {
        state.display_language = "it".to_owned();
        assert!(state.trash_doc("doc-sync"));
        state.open_doc_in_active_pane("doc-sync");
    })?;
    host.click("desktop.trash.footer.delete")?;
    assert_eq!(
        host.snap_text("desktop.trash.confirm.title")?.as_deref(),
        Some("Elimina definitivamente")
    );

    host.update_state(|state| {
        state.display_language = "zh-Hans".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.trash.confirm.title")?.as_deref(),
        Some("永久删除")
    );

    host.update_state(|state| {
        state.display_language = "fr".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.trash.confirm.title")?.as_deref(),
        Some("Supprimer définitivement")
    );

    host.update_state(|state| {
        state.display_language = "en".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.trash.confirm.title")?.as_deref(),
        Some("Permanently delete")
    );
    Ok(())
}

#[test]
#[ignore = "writes offscreen evidence to WORKBENCH_I18N_EVIDENCE_DIR"]
fn capture_workbench_i18n_evidence() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("WORKBENCH_I18N_EVIDENCE_DIR")
            .context("set WORKBENCH_I18N_EVIDENCE_DIR")?,
    );
    std::fs::create_dir_all(&dir)?;

    for (theme, theme_tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        for (lang, lang_tag) in [("en", "en"), ("zh-Hans", "zh-hans")] {
            let host = WorkbenchHost::open(theme, lang)?;
            host.frame();
            host.capture()?
                .save(dir.join(format!("workbench-{theme_tag}-{lang_tag}.png")))?;
        }
    }
    Ok(())
}

#[test]
fn settings_account_and_storage_sync_localize_between_en_and_zh_hans() -> Result<()> {
    const EN_SYNC_CLOUD: &str = "Sync with AFFiNE Cloud\nSome features need AFFiNE Sync. Web workspaces are saved in this browser and may be removed automatically when disk space is low. Enable AFFiNE Sync to keep this workspace safer and available across devices.";
    const ZH_SYNC_CLOUD: &str = "通过 AFFiNE Cloud 同步\n以下功能需要 AFFiNE 同步。网页版工作区保存在当前浏览器中，磁盘空间不足时可能会被浏览器自动移除。启用 AFFiNE 同步后，可让这个工作区更稳妥，并在多设备使用。";

    let host = WorkbenchHost::open(ThemeMode::Light, "en")?;
    host.update_state(|state| {
        state.open_settings();
    })?;
    assert_eq!(
        host.snap_text("desktop.settings.account")?.as_deref(),
        Some("Sign in / Sign up\nSync with AFFiNE Cloud")
    );
    host.click("desktop.settings.storage")?;
    assert_eq!(
        host.snap_text("desktop.settings.storage.sync_cloud")?
            .as_deref(),
        Some(EN_SYNC_CLOUD)
    );
    assert_eq!(
        host.snap_text("desktop.settings.storage.enable_cloud")?
            .as_deref(),
        Some("Enable AFFiNE Sync")
    );

    host.update_state(|state| {
        state.display_language = "zh-Hans".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.settings.account")?.as_deref(),
        Some("登录 / 注册\n通过 AFFiNE Cloud 同步")
    );
    assert_eq!(
        host.snap_text("desktop.settings.storage.sync_cloud")?
            .as_deref(),
        Some(ZH_SYNC_CLOUD)
    );
    assert_eq!(
        host.snap_text("desktop.settings.storage.enable_cloud")?
            .as_deref(),
        Some("启用 AFFiNE 同步")
    );

    host.update_state(|state| {
        state.display_language = "en".to_owned();
    })?;
    assert_eq!(
        host.snap_text("desktop.settings.account")?.as_deref(),
        Some("Sign in / Sign up\nSync with AFFiNE Cloud")
    );
    assert_eq!(
        host.snap_text("desktop.settings.storage.sync_cloud")?
            .as_deref(),
        Some(EN_SYNC_CLOUD)
    );
    Ok(())
}
