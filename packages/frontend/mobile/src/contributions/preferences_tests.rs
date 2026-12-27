#![cfg(not(target_arch = "wasm32"))]

use affine_client::{DirectKind, Origin};
use playground::{EditorFontStyle, PlaygroundTheme};
use serde_json::json;
use ui::{point, px};

use super::tests::MobileTestHost;
use crate::{Locale, MobileA11yAction, ThemePreference, state::DocMode};

#[test]
fn device_preferences_survive_settings_actions_and_apply_to_the_cold_editor() {
    let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
    let dir = std::env::temp_dir().join(format!("affine-mobile-settings-{nonce:x}"));
    std::fs::create_dir(&dir).unwrap();

    for existing in [false, true] {
        let path = dir.join(format!("{existing}.json"));
        let old = json!({
            "ext.example.mode": "compact",
            "other": {"version": 2},
            "settings.locale": "invalid",
        });
        let original = serde_json::to_vec(&old).unwrap();
        if existing {
            std::fs::write(&path, &original).unwrap();
        }

        let launch = || {
            let host = MobileTestHost::open(None, None);
            host.update(|shell, _, cx| {
                shell.state.settings.theme_preference = ThemePreference::System;
                shell.state.system_dark = true;
                shell.state.font_scale = 1.25;
                shell.set_prefs_path(path.clone());
                shell.state.open_settings();
                cx.notify();
            });
            host.pump();
            host
        };
        let host = launch();
        host.update(|shell, _, _| {
            let settings = &shell.state.settings;
            assert_eq!(settings.theme_preference, ThemePreference::System);
            assert_eq!(settings.locale, Locale::En);
            assert_eq!(settings.editor_font_style, EditorFontStyle::Sans);
            assert!(!settings.enable_mobile_edgeless_editing);
        });
        if existing {
            assert_eq!(std::fs::read(&path).unwrap(), original);
        } else {
            assert!(!path.exists());
        }

        let doc_id = host.update(|shell, _, cx| {
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_doc(&id, Origin::Direct(DirectKind::Home));
            cx.notify();
            id
        });
        host.pump();
        let saved_doc = host.update(|shell, _, cx| {
            let editor = shell.page_editor().unwrap().read(cx);
            let update = editor
                .document()
                .workspace
                .page(&doc_id)
                .unwrap()
                .encode_update_v1()
                .unwrap();
            shell.state.open_settings();
            cx.notify();
            update
        });
        host.pump();

        let click = |id| {
            let b = host.frame_snapshot().elements[id].bounds;
            host.headless
                .simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
            host.pump();
        };
        let activate = |id| {
            host.update(|shell, _, cx| {
                assert!(shell.perform_a11y_action(id, MobileA11yAction::Activate, cx));
            });
            host.pump();
        };
        let settle = |t: f64| {
            host.update(|shell, _, cx| {
                shell.state.settle_animations(t);
                cx.notify();
            });
            host.pump();
        };
        click("mobile.settings.row.appearance");
        settle(1_000.0);
        click("mobile.sheet.setting.appearance.light");
        settle(2_000.0);
        click("mobile.settings.row.font_style");
        settle(3_000.0);
        activate("mobile.sheet.setting.font_style.mono");
        settle(4_000.0);
        activate("mobile.settings.row.language");
        activate("mobile.sheet.setting.language.zh-Hans");
        settle(5_000.0);
        activate("mobile.settings.row.experimental");
        activate("mobile.sheet.experimental.enable_mobile_edgeless_editing");
        drop(host);

        let saved = std::fs::read(&path).unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        let mut expected = json!({
            "settings.theme": "light",
            "settings.locale": "zh-Hans",
            "settings.editor_font_style": "mono",
            "settings.enable_mobile_edgeless_editing": true,
        });
        if existing {
            expected["ext.example.mode"] = old["ext.example.mode"].clone();
            expected["other"] = old["other"].clone();
        }
        assert_eq!(stored, expected);

        let restarted = launch();
        restarted.update(|shell, _, cx| {
            assert_eq!(shell.state.font_scale, 1.25);
            shell
                .state
                .active_workspace_mut()
                .set_doc_crdt_update(&doc_id, saved_doc.clone());
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            shell
                .state
                .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
            cx.notify();
        });
        restarted.pump();
        restarted.update(|shell, _, cx| {
            let editor = shell.page_editor().unwrap().read(cx);
            assert_eq!(editor.theme(), PlaygroundTheme::Light);
            assert_eq!(editor.locale(), Locale::ZhHans);
            assert_eq!(editor.editor_font_style(), EditorFontStyle::Mono);
            assert!(!editor.edgeless_readonly());
            assert_eq!(editor.local_commits(), 0);
            assert_eq!(
                shell.state.active_workspace().doc_crdt_updates()[&doc_id],
                saved_doc
            );
        });
        assert_eq!(std::fs::read(&path).unwrap(), saved);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
