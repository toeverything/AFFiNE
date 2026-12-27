use std::collections::HashSet;

use super::SignInTokens;
use ui::ElementId;
use ui_tokens::ThemeMode;

#[test]
fn sign_in_interactive_element_ids_are_unique() {
    let mut ids: HashSet<ElementId> = HashSet::new();
    for index in 0..4usize {
        assert!(ids.insert(("shell-cloud-oauth", index).into()));
        assert!(ids.insert(("shell-cloud-server-pick", index).into()));
        assert!(ids.insert(("shell-cloud-candidate", index).into()));
    }
    for static_id in [
        "Continue with email",
        "Sign in",
        "Verify code",
        "Add server",
        "desktop.shell.cloud_dialog",
        "desktop.shell.cloud_close",
        "desktop.shell.cloud_backdrop",
        "desktop.shell.cloud_add_server",
        "desktop.shell.cloud_continue_local",
        "desktop.shell.cloud_forgot_password",
        "desktop.shell.cloud_send_link",
        "desktop.shell.cloud_use_password",
        "desktop.shell.cloud_back",
        "desktop.shell.cloud_resend",
        "desktop.shell.cloud_password_visibility",
        "desktop.shell.cloud_terms",
        "desktop.shell.cloud_privacy",
        "desktop.shell.captcha",
        "desktop.shell.cloud_wait",
        "desktop.shell.cloud_copy",
        "desktop.shell.cloud_discard",
        "desktop.shell.cloud_enable",
        "desktop.shell.cloud_cancel_move",
    ] {
        assert!(ids.insert(static_id.into()), "duplicate id: {static_id}");
    }
    for revision in 0..3u64 {
        for field in [
            "desktop.shell.cloud_email",
            "desktop.shell.cloud_password",
            "desktop.shell.cloud_code",
            "desktop.shell.cloud_origin",
            "desktop.shell.cloud_scroll",
        ] {
            assert!(ids.insert((field, revision).into()));
        }
    }
}

#[test]
fn sign_in_tokens_resolve_from_theme_tokens_across_light_and_dark() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let tokens = SignInTokens::for_theme(mode);
        assert_ne!(tokens.signin_hover_bg, tokens.signin_bg, "{mode:?}");
        assert!(tokens.signin_border.a > 0.0, "{mode:?}");
        assert!(tokens.primary_fg.a > 0.99, "{mode:?}");
    }
}
