//! Active `Devices` card for the mobile `Account` sheet (1:1 `0.27.5` metadata and revoke-all).

use affine_client::remote::SessionInfo;
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::state::{
    MobileAccountInfo, MobileAppState, PendingDeviceRevokeTarget, device_sign_out_btn_id,
    is_current_device_session,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(crate) fn format_platform_name(platform: &str) -> &str {
    match platform.trim().to_ascii_lowercase().as_str() {
        "ios" => "iOS",
        "android" => "Android",
        "web" => "Web",
        "electron" | "desktop" => "Desktop",
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        _ => platform.trim(),
    }
}

pub(crate) fn device_display_name(locale: Locale, sess: &SessionInfo) -> String {
    sess.device_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            sess.platform
                .as_deref()
                .map(format_platform_name)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(Key::MobileShellDeviceFallbackName.t(locale))
        .to_string()
}

pub(crate) fn device_subtitle(
    locale: Locale,
    sess: &SessionInfo,
    utc_offset_minutes: i32,
) -> String {
    let mut parts = Vec::new();
    let has_device_name = sess
        .device_name
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if has_device_name
        && let Some(platform) = sess
            .platform
            .as_deref()
            .map(format_platform_name)
            .filter(|s| !s.is_empty())
    {
        parts.push(platform.to_string());
    }
    if let Some(version) = sess
        .app_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(version.to_string());
    }
    if let Some(ms) = sess.last_seen_at_ms {
        let formatted = super::format_local_ms(ms, utc_offset_minutes);
        parts.push(affine_i18n::mobile_devices_last_used(locale, &formatted));
    }
    if !parts.is_empty() {
        return parts.join(" · ");
    }
    sess.expires_at_ms
        .map(|ms| {
            affine_i18n::mobile_devices_expires(
                locale,
                &super::format_local_ms(ms, utc_offset_minutes),
            )
        })
        .unwrap_or_else(|| Key::MobileShellAccountStatusActive.t(locale).to_string())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_devices_card(
    state: &MobileAppState,
    info: &MobileAccountInfo,
    sessions: &[SessionInfo],
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let current_sid = state.cloud.auth.session_id(&info.scope);
    let can_interact = accepts_input && !state.cloud.cloud_request_in_flight;
    let mut card = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            row_dir(dir)
                .w_full()
                .h(px(28.0))
                .ps(px(12.0), dir)
                .pe(px(12.0), dir)
                .items_center()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(palette.text_secondary)
                        .child(Key::MobileShellDevicesHeading.t(locale)),
                ),
        );

    for (idx, sess) in sessions.iter().enumerate() {
        let device_name = device_display_name(locale, sess);
        let is_current = is_current_device_session(sess, current_sid);
        let subtitle = device_subtitle(locale, sess, state.utc_offset_minutes);
        let mut line1 = row_dir(dir)
            .w_full()
            .min_w(px(0.0))
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(device_name),
            );
        if is_current {
            line1 = line1.child(
                div()
                    .flex_shrink(0.0)
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.accent_soft)
                    .text_size(px(11.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .child(Key::MobileShellDeviceCurrentLabel.t(locale)),
            );
        }
        let info_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .child(line1)
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(subtitle),
            );
        let mut row = row_dir(dir)
            .w_full()
            .min_h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .py(px(5.0))
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .child(info_col);
        if is_current || state.cloud.device_revoke_supported {
            let btn_id = device_sign_out_btn_id(idx);
            let mut btn = div()
                .id(btn_id.clone())
                .flex_shrink(0.0)
                .min_h(px(36.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(a11y_bounds_probe(btn_id, a11y_bounds.clone()))
                .child(Key::MobileShellDeviceSignOutLabel.t(locale));
            if can_interact {
                btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                    if this.trigger_device_sign_out_by_index(idx, cx) {
                        cx.notify();
                    }
                }));
            }
            row = row.child(btn);
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        card = card.child(row);
    }

    if sessions.len() > 1 && state.cloud.device_revoke_all_supported {
        let mut all_btn = div()
            .id("mobile.sheet.account.devices_sign_out_all")
            .w_full()
            .min_h(px(44.0))
            .flex_shrink(0.0)
            .px(px(12.0))
            .py(px(6.0))
            .border_t(px(1.0))
            .border_color(palette.border)
            .bg(palette.bg_surface)
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(a11y_bounds_probe(
                "mobile.sheet.account.devices_sign_out_all",
                a11y_bounds.clone(),
            ))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.danger)
                    .child(Key::MobileShellDeviceSignOutAllLabel.t(locale)),
            );
        if can_interact {
            all_btn = all_btn.on_click(cx.listener(|this, _, _, cx| {
                if this.trigger_revoke_all_devices_action(cx) {
                    cx.notify();
                }
            }));
        }
        card = card.child(all_btn);
    }

    if let Some(pending) = state.cloud.pending_device_revoke_for(&info.scope) {
        let prompt = match &pending.target {
            PendingDeviceRevokeTarget::Single { device_name, .. } => {
                affine_i18n::mobile_devices_confirm_sign_out_title(locale, device_name)
            }
            PendingDeviceRevokeTarget::All => {
                Key::MobileDevicesConfirmAllTitle.t(locale).to_string()
            }
        };
        let mut cancel_btn = div()
            .id("mobile.sheet.account.device_revoke_cancel")
            .min_h(px(36.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(ui::FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .child(a11y_bounds_probe(
                "mobile.sheet.account.device_revoke_cancel",
                a11y_bounds.clone(),
            ))
            .child(Key::MobileShellCancelLabel.t(locale));
        let mut confirm_btn = div()
            .id("mobile.sheet.account.device_revoke_confirm")
            .min_h(px(36.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(palette.danger)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(ui::FontWeight::SEMIBOLD)
            .text_color(ui::white())
            .child(a11y_bounds_probe(
                "mobile.sheet.account.device_revoke_confirm",
                a11y_bounds.clone(),
            ))
            .child(Key::MobileShellDeviceSignOutLabel.t(locale));
        if can_interact {
            cancel_btn = cancel_btn.on_click(cx.listener(|this, _, _, cx| {
                this.state.cloud.pending_device_revoke = None;
                cx.notify();
            }));
            confirm_btn = confirm_btn.on_click(cx.listener(|this, _, _, cx| {
                if this.confirm_device_revoke_action(cx) {
                    cx.notify();
                }
            }));
        }
        card = card.child(
            row_dir(dir)
                .w_full()
                .min_h(px(48.0))
                .ps(px(12.0), dir)
                .pe(px(12.0), dir)
                .py(px(6.0))
                .gap(px(8.0))
                .items_center()
                .justify_between()
                .border_t(px(1.0))
                .border_color(palette.border)
                .bg(palette.bg_surface)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(prompt),
                )
                .child(
                    row_dir(dir)
                        .gap(px(8.0))
                        .child(cancel_btn)
                        .child(confirm_btn),
                ),
        );
    }

    card
}

#[cfg(test)]
mod tests {
    use affine_client::remote::SessionInfo;

    use super::{device_display_name, device_subtitle, format_platform_name};
    use crate::Locale;

    #[test]
    fn device_metadata_formats_platform_name_local_last_used_and_never_epoch_zero() {
        assert_eq!(format_platform_name("ios"), "iOS");
        assert_eq!(format_platform_name("android"), "Android");
        assert_eq!(format_platform_name("macos"), "macOS");

        let full = SessionInfo {
            id: "s-1".into(),
            device_name: Some("iPhone 16 Pro".into()),
            platform: Some("ios".into()),
            app_version: Some("0.27.5".into()),
            last_seen_at_ms: Some(1_764_312_000_000),
            current: true,
            expires_at_ms: None,
        };
        assert_eq!(device_display_name(Locale::En, &full), "iPhone 16 Pro");
        let sub = device_subtitle(Locale::En, &full, 0);
        assert!(sub.contains("iOS") && sub.contains("0.27.5") && sub.contains("Last used"));
        assert!(!sub.contains("1970"));

        let unnamed_no_ts = SessionInfo {
            id: "s-2".into(),
            device_name: None,
            platform: Some("android".into()),
            app_version: Some("0.27.5".into()),
            last_seen_at_ms: None,
            current: false,
            expires_at_ms: None,
        };
        assert_eq!(device_display_name(Locale::En, &unnamed_no_ts), "Android");
        let sub2 = device_subtitle(Locale::En, &unnamed_no_ts, 0);
        assert_eq!(sub2, "0.27.5");
        assert!(!sub2.contains("1970") && !sub2.contains("Last used"));
    }
}
