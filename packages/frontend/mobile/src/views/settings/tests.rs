use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{AccessibilityRole, WorkspaceSyncStatus};
use affine_i18n::Key;
use ui::{
    AnyWindowHandle, AppContext, Application, Bounds, Edges, HeadlessPlatform, PlatformInput,
    ScrollDelta, ScrollEvent, TouchEvent, TouchId, TouchPhase, WindowBounds, WindowInsets,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use crate::{
    Locale, MobileA11yAction, MobileSheet, MobileShellView, SettingsGroupId,
    a11y::InMemoryPlatformAccessibility, seed_showcase_state, validate_accessibility_tree,
};

use super::SIGN_OUT_ROW_ID;

#[test]
fn settings_publishes_only_painted_rows_and_preserves_actions_and_focus() {
    const W: u32 = 360;
    const H: u32 = 640;
    const VIEW_TOP: f32 = 36.0 + 52.0;
    const VIEW_BOTTOM: f32 = H as f32 - 24.0;
    const ACCOUNT: &str = "mobile.settings.row.account";
    const APPEARANCE: &str = "mobile.settings.row.appearance";
    const OLD_SCALE_ROW: &str = "mobile.settings.row.editor";
    const EXPERIMENTAL: &str = "mobile.settings.row.experimental";
    const EDITOR_VERSION: &str = "mobile.settings.row.editor_version";
    const TERMS: &str = "mobile.settings.row.others_terms";
    const TEAMS: &str = "mobile.settings.row.plans_teams";
    const RATE: &str = "mobile.settings.row.support_rate";
    const INVITE: &str = "mobile.settings.row.support_invite";
    const BACK: &str = "mobile.settings.back_btn";

    for locale in [Locale::En, Locale::De, Locale::Ar] {
        let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-12-12");
        state.open_settings();
        state.font_scale = 1.35;
        state.set_sync_status(WorkspaceSyncStatus::Offline);
        state.active_workspace_mut().summary.name =
            "Ein sehr langer Arbeitsbereichsname mit vielen Wörtern".into();
        let sink = InMemoryPlatformAccessibility::new();
        let view_sink = sink.clone();
        let platform = HeadlessPlatform::new(W, H, 1.5);
        let handle = Rc::new(Cell::new(None));
        let out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(W as f32), px(H as f32)));
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::with_a11y_sink(
                                state,
                                Arc::new(Mutex::new(view_sink)),
                                cx,
                            );
                            view.set_insets_override(Some(WindowInsets {
                                safe_area: Edges {
                                    top: px(36.0),
                                    bottom: px(24.0),
                                    ..Edges::default()
                                },
                                ..WindowInsets::default()
                            }));
                            view
                        })
                    },
                )
                .expect("open settings window");
            out.set(Some(window));
        });
        let window = handle.take().expect("settings window");
        let headless = &platform.windows()[0];
        let frame = || {
            headless.request_frame();
            platform.run_until_parked();
            sink.latest_tree().expect("published frame")
        };
        let scroll_event = |dy: f32| {
            PlatformInput::Scroll(ScrollEvent {
                position: point(px(180.0), px(300.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-dy))),
                touch_phase: TouchPhase::Moved,
                ..ScrollEvent::default()
            })
        };
        let scroll = |dy: f32| {
            headless.dispatch_input(scroll_event(dy));
            frame()
        };
        let action = |id: &str, action: MobileA11yAction| {
            app.update(|cx| {
                window.update(cx, |view, _, cx| view.perform_a11y_action(id, action, cx))
            })
            .expect("accessibility action")
        };

        let top = frame();
        assert_eq!(top.nodes["app.main"].children[0], BACK);
        assert!(top.nodes.contains_key(ACCOUNT));
        assert!(top.nodes.contains_key(APPEARANCE));
        assert_eq!(top.nodes[TEAMS].role, AccessibilityRole::Link);
        assert_eq!(
            top.nodes[TEAMS].value.as_deref(),
            Some(Key::MobileAuthPlansTeamsDescription.t(locale))
        );
        assert!(!top.nodes.contains_key(TERMS));
        assert!(!top.nodes.contains_key(SIGN_OUT_ROW_ID));
        assert!(!action(OLD_SCALE_ROW, MobileA11yAction::Activate));
        assert!(!action(TERMS, MobileA11yAction::Activate));

        let focus = MobileA11yAction::Focus;
        assert!(action(APPEARANCE, focus));
        assert_eq!(
            frame().focused_node().map(|node| node.id.as_str()),
            Some(APPEARANCE)
        );
        let before = top.nodes[APPEARANCE].value.clone();
        assert!(action(APPEARANCE, MobileA11yAction::Activate));
        let picker = frame();
        assert_eq!(
            picker.focused_node().map(|node| node.id.as_str()),
            Some("app.sheet.dialog")
        );
        assert!(action(
            "mobile.sheet.setting.appearance.dark",
            MobileA11yAction::Activate,
        ));
        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                view.state.settle_animations(500.0);
                cx.notify();
            })
        })
        .expect("settle appearance picker");
        assert_ne!(frame().nodes[APPEARANCE].value, before);

        let workspace = SettingsGroupId::Workspace.a11y_id();
        let workspace_bounds = top.nodes[&workspace].bounds;
        let middle = scroll(workspace_bounds.y - VIEW_TOP + 12.0);
        let clipped = &middle.nodes[&workspace].bounds;
        assert!(
            (clipped.y - VIEW_TOP).abs() < 0.75,
            "{locale:?}: {clipped:?}"
        );
        assert!(clipped.height > 0.0 && clipped.height < workspace_bounds.height);
        assert!(!middle.nodes.contains_key(ACCOUNT));
        assert!(!middle.nodes.contains_key(APPEARANCE));
        assert_eq!(
            middle.focused_node().map(|node| node.id.as_str()),
            Some("app.main")
        );
        assert!(!action(APPEARANCE, focus));
        assert!(!action(APPEARANCE, MobileA11yAction::Activate));

        let sync = SettingsGroupId::SyncOffline.a11y_id();
        assert_eq!(middle.nodes[&sync].role, AccessibilityRole::Region);
        assert_eq!(
            middle.nodes[&sync].name,
            Key::MobileShellSettingsGroupsSyncOffline.t(locale)
        );
        assert_eq!(
            middle.nodes[&sync].value,
            Some(crate::locale_format::sync_status_label(
                locale,
                WorkspaceSyncStatus::Offline
            )),
        );
        assert!(!action(sync.as_str(), MobileA11yAction::Activate));

        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                view.state_mut().active_workspace_mut().summary.is_cloud = true;
                view.state_mut()
                    .set_sync_status(WorkspaceSyncStatus::Synced);
                cx.notify();
            })
        })
        .expect("set workspace sync status");
        let synced = frame();
        assert_eq!(
            synced.nodes[&sync].value,
            Some(crate::locale_format::sync_status_label(
                locale,
                WorkspaceSyncStatus::Synced,
            )),
        );
        let rendered = app
            .update(|cx| window.update(cx, |_, win, _| win.frame_snapshot().clone()))
            .expect("settings frame");
        let row = rendered.elements[&sync].bounds;
        let title = rendered.elements["mobile.settings.sync_title"].bounds;
        let value = rendered.elements["mobile.settings.sync_value"].bounds;
        assert!(title.y >= row.y && value.y >= title.y + title.height);
        assert!(value.y + value.height <= row.y + row.height, "{locale:?}");
        assert!(value.width >= title.width - 0.5, "{locale:?}");

        let end = scroll(2_000.0);
        assert_eq!(end.nodes[TERMS].role, AccessibilityRole::Link);
        for id in [RATE, INVITE] {
            assert_eq!(end.nodes[id].role, AccessibilityRole::Link, "{id}");
        }
        assert_eq!(end.nodes[EDITOR_VERSION].role, AccessibilityRole::Region);
        assert!(!end.nodes.contains_key(SIGN_OUT_ROW_ID));
        assert!(scroll(-200.0).nodes.contains_key(EXPERIMENTAL));
        assert!(action(EXPERIMENTAL, MobileA11yAction::Activate));
        let modal = frame();
        assert_eq!(
            modal.focused_node().map(|node| node.id.as_str()),
            Some("app.sheet.dialog")
        );
        assert!(!modal.nodes.contains_key(EXPERIMENTAL));
        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                assert_eq!(view.state.active_sheet, MobileSheet::Experimental);
                assert_eq!(view.state.font_scale, 1.35);
                view.state.close_sheet(100.0);
                view.state.settle_animations(500.0);
                cx.notify();
            })
        })
        .expect("close settings sheet");
        assert_eq!(
            frame().focused_node().map(|node| node.id.as_str()),
            Some(EXPERIMENTAL)
        );

        let touch = |phase, y| {
            PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(180.0), px(y)),
                ..TouchEvent::default()
            })
        };
        for (input, events) in [
            ("wheel", vec![scroll_event(-2_000.0)]),
            (
                "touch pan",
                [0, 1]
                    .into_iter()
                    .flat_map(|_| {
                        [
                            touch(TouchPhase::Started, 96.0),
                            touch(TouchPhase::Moved, 608.0),
                            touch(TouchPhase::Ended, 608.0),
                        ]
                    })
                    .collect(),
            ),
        ] {
            assert!(scroll(2_000.0).nodes.contains_key(TERMS));
            let published = sink.publish_count();
            let stale_actions = app
                .update(|cx| {
                    AnyWindowHandle::from(window).update(cx, |root, window, cx| {
                        for event in events {
                            window.dispatch_event(event, cx);
                        }
                        root.downcast::<MobileShellView>()
                            .ok()
                            .expect("settings shell")
                            .update(cx, |view, cx| {
                                assert_eq!(
                                    view.state.settings_scroll_y, 0.0,
                                    "{locale:?}: {input}"
                                );
                                assert_eq!(sink.publish_count(), published);
                                assert!(sink.latest_tree().unwrap().nodes.contains_key(TERMS));
                                let focused =
                                    view.perform_platform_a11y_action(TERMS, focus, window, cx);
                                // HeadlessPlatform does not open a browser.
                                let activated = view.perform_platform_a11y_action(
                                    TERMS,
                                    MobileA11yAction::Activate,
                                    window,
                                    cx,
                                );
                                (focused, activated)
                            })
                    })
                })
                .expect("scroll and act in one update");
            assert_eq!(
                stale_actions,
                (Some(false), Some(false)),
                "{locale:?}: {input}"
            );
            assert!(!frame().nodes.contains_key(TERMS));
            assert!(action(APPEARANCE, focus));
        }

        for (position, tree) in [("start", top), ("middle", middle), ("end", end)] {
            let errors = validate_accessibility_tree(&tree);
            assert!(errors.is_empty(), "{locale:?} {position}: {errors:?}");
            assert!(!tree.nodes.contains_key(OLD_SCALE_ROW));
            for id in &tree.nodes["app.main"].children {
                if id == BACK {
                    continue;
                }
                let row = &tree.nodes[id];
                let b = row.bounds;
                assert!(b.width > 0.0 && b.height > 0.0, "{id}: {b:?}");
                assert!(
                    b.y >= VIEW_TOP && b.y + b.height <= VIEW_BOTTOM + 0.01,
                    "{id}: {b:?}"
                );
                println!(
                    "{locale:?}\t{position}\t{id}\t{}\t{}..{}",
                    row.name,
                    b.y,
                    b.y + b.height
                );
            }
        }
    }
}

#[test]
fn settings_locale_labels_align_with_js_0275_official_translations() {
    let language_cases = [
        (Locale::Ca, "Idioma de visualització"),
        (Locale::Es, "Idioma"),
        (Locale::EsAr, "Idioma"),
        (Locale::EsCl, "Idioma"),
        (Locale::Fa, "زبان نمایش"),
        (Locale::Hu, "Megjelenítési nyelv"),
        (Locale::It, "Lingua di visualizzazione"),
        (Locale::Kk, "Интерфейс тілі"),
        (Locale::Ko, "표시 언어"),
        (Locale::Pl, "Język wyświetlania"),
        (Locale::PtBr, "Idioma de exibição"),
        (Locale::Ru, "Язык интерфейса"),
        (Locale::SvSe, "Visningsspråk"),
        (Locale::Tr, "Ekran dili"),
        (Locale::Uk, "Мова відображення"),
        (Locale::Ur, "ڈسپلے کی زبان"),
    ];
    for (locale, expected) in language_cases {
        let label = SettingsGroupId::Language.label(locale);
        assert_eq!(label, expected, "{locale:?} Language label");
        assert_ne!(
            label, "Language",
            "{locale:?} must not fall back to English"
        );
    }

    let account_cases = [
        (Locale::Hu, "Fiók és adatok"),
        (Locale::PtBr, "Conta e Dados"),
        (Locale::SvSe, "Konto och data"),
        (Locale::Tr, "Hesap ve Veriler"),
    ];
    for (locale, expected) in account_cases {
        let label = SettingsGroupId::Account.label(locale);
        assert_eq!(label, expected, "{locale:?} Account label");
        assert_ne!(label, "Account", "{locale:?} must not fall back to English");
    }

    assert_eq!(
        SettingsGroupId::Experimental.label(Locale::PtBr),
        "Experimental"
    );
    assert_eq!(
        Key::MobileAuthAboutVersionTitle.t(Locale::SvSe),
        "Appversion"
    );
}
