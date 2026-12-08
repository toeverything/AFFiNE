//! Bottom sheets for `Account` (including active Devices / sessions) and `ConfirmSignOut`.

use affine_client::{AccountAccess, SignOutChoice, SignOutGuard};
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px,
};
use ui_kit::LogicalStyled;

use crate::{
    state::{MobileAccountInfo, MobileAppState, device_sign_out_btn_id, is_current_device_session},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(super) fn hsla_rgb(r: u8, g: u8, b: u8) -> ui::Hsla {
    ui::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

pub(super) fn sheet_pill_button(
    id: &'static str,
    label: &str,
    fg: ui::Hsla,
    bg: ui::Hsla,
    bordered: bool,
    border: ui::Hsla,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    sheet_pill_button_opts(id, label, fg, bg, bordered, border, a11y_bounds, true)
}

#[allow(clippy::too_many_arguments)]
fn sheet_pill_button_opts(
    id: &'static str,
    label: &str,
    fg: ui::Hsla,
    bg: ui::Hsla,
    bordered: bool,
    border: ui::Hsla,
    a11y_bounds: &A11yBoundsMap,
    with_snapshot: bool,
) -> ui::Stateful<ui::Div> {
    let mut btn = div()
        .id(id)
        .relative()
        .w_full()
        .h(px(44.0))
        .min_w(px(44.0))
        .flex_shrink(0.0)
        .px(px(10.0))
        .rounded(px(12.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(a11y_bounds_probe(id, a11y_bounds.clone()))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.to_string()),
        );
    if with_snapshot {
        btn = btn.snapshot(id, Some("mobile.sheet.panel"));
    }
    if bordered {
        btn = btn.border_1().border_color(border);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_account_content(
    state: &MobileAppState,
    compact: bool,
    viewport_h: f32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut root = div().w_full().flex().flex_col().gap(px(10.0));
    let locale = state.locale();
    let Some(info) = state.cloud.active_account_info().cloned() else {
        let mut sign_in_btn = sheet_pill_button(
            "mobile.sheet.account.sign_in_btn",
            strings.sign_in_label,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            sign_in_btn = sign_in_btn.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_sign_in_sheet(
                    None,
                    Some(crate::state::MobileSheet::Account),
                    Some("mobile.sheet.account.sign_in_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        return root.child(sign_in_btn);
    };

    let access = state.cloud.effective_access(&info.scope);
    let server_label = state.cloud.server_label(&info.scope.origin, locale);
    let (status_text, dot_color) = match access {
        AccountAccess::Active => (strings.account_status_active, hsla_rgb(16, 185, 129)),
        AccountAccess::ReauthRequired => (strings.account_status_reauth, hsla_rgb(245, 158, 11)),
        AccountAccess::VaultLocked => (strings.account_status_vault_locked, palette.danger),
        AccountAccess::Sealed | AccountAccess::SignedOut => {
            (strings.account_signed_out, palette.text_secondary)
        }
    };

    let mut status_row = row_dir(dir)
        .w_full()
        .gap(px(8.0))
        .pt(px(8.0))
        .border_t(px(1.0))
        .border_color(palette.border)
        .child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .flex_shrink(0.0)
                .rounded(px(3.5))
                .bg(dot_color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(12.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(status_text),
        );
    if access == AccountAccess::VaultLocked {
        status_row = status_row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(strings.vault_locked_detail),
        );
    }

    let profile_card = div()
        .w_full()
        .p(px(12.0))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            row_dir(dir)
                .w_full()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .flex_shrink(0.0)
                        .rounded(px(20.0))
                        .bg(palette.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(palette.accent)
                        .child(info.initials()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(15.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(info.display_name.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(info.email.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink(0.0)
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(8.0))
                        .bg(palette.bg_pill)
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(server_label),
                ),
        )
        .child(status_row);

    let sessions = state
        .cloud
        .active_sessions
        .get(&info.scope)
        .filter(|sessions| !sessions.is_empty());
    let has_reauth = access == AccountAccess::ReauthRequired;
    let has_enable = !state.active_workspace().summary.is_cloud && access == AccountAccess::Active;
    let action_count = 1 + usize::from(has_reauth) + usize::from(has_enable);
    let devices_h = sessions.map_or(0.0, |list| {
        30.0 + (list.len() as f32) * 45.0
            + if state.cloud.pending_device_revoke_for(&info.scope).is_some() {
                54.0
            } else {
                0.0
            }
    });
    let err_h = if state.cloud.sign_out_error.is_some() {
        48.0
    } else {
        0.0
    };
    let est_content_h = 132.0 + devices_h + err_h + (action_count as f32) * 54.0;
    let snapshot_actions = compact
        || est_content_h <= state.sheet_scroll_y + state.sheet_list_viewport(viewport_h) - 8.0;

    let mut actions = div().w_full().flex().flex_col().gap(px(10.0));
    if has_reauth {
        let scope_for_reauth = info.scope.clone();
        let mut reauth_btn = sheet_pill_button_opts(
            "mobile.sheet.account.reauth_btn",
            strings.sign_in_to_resume,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
            snapshot_actions,
        );
        if accepts_input {
            reauth_btn = reauth_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_sign_in_sheet(
                    Some(&scope_for_reauth),
                    Some(crate::state::MobileSheet::Account),
                    Some("mobile.sheet.account.reauth_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        actions = actions.child(reauth_btn);
    }

    let ws = state.active_workspace();
    if has_enable {
        let ws_id = ws.summary.id.clone();
        let mut enable_btn = sheet_pill_button_opts(
            "mobile.sheet.account.enable_cloud_btn",
            strings.enable_cloud_start,
            palette.accent,
            palette.accent_soft,
            false,
            palette.border,
            a11y_bounds,
            snapshot_actions,
        );
        if accepts_input {
            enable_btn = enable_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.sheet.account.enable_cloud_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        actions = actions.child(enable_btn);
    }

    let pending_count = state.pending_updates_for_scope(&info.scope);
    let sign_out_scope = info.scope.clone();
    let mut sign_out_btn = sheet_pill_button_opts(
        "mobile.sheet.account.sign_out_btn",
        strings.sign_out_label,
        palette.danger,
        palette.danger_soft,
        false,
        palette.border,
        a11y_bounds,
        snapshot_actions,
    );
    if accepts_input {
        sign_out_btn = sign_out_btn.on_click(cx.listener(move |this, _, _, cx| {
            this.request_sign_out_action(&sign_out_scope, pending_count, cx);
            cx.notify();
        }));
    }
    actions = actions.child(sign_out_btn);

    let devices_card = sessions.map(|sessions| {
        render_devices_card(
            state,
            &info,
            sessions,
            accepts_input,
            palette,
            dir,
            strings,
            a11y_bounds,
            cx,
        )
    });

    let err_banner = state.cloud.sign_out_error.as_ref().map(|err| {
        div()
            .w_full()
            .p(px(10.0))
            .rounded(px(10.0))
            .bg(palette.danger_soft)
            .text_size(px(12.0))
            .text_color(palette.danger)
            .align_start_for(dir)
            .child(err.clone())
    });

    if compact {
        let mut left_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(profile_card);
        if let Some(devices) = devices_card {
            left_col = left_col.child(devices);
        }
        let mut right_col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(8.0));
        if let Some(err) = err_banner {
            right_col = right_col.child(err);
        }
        right_col = right_col.child(actions);
        return row_dir(dir)
            .w_full()
            .pb(px(8.0))
            .gap(px(10.0))
            .items_start()
            .child(left_col)
            .child(right_col);
    }

    root = root.child(profile_card);
    if let Some(devices) = devices_card {
        root = root.child(devices);
    }
    if let Some(err) = err_banner {
        root = root.child(err);
    }
    root.pb(px(8.0)).child(actions)
}

pub(super) fn render_confirm_sign_out_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let locale = state.locale();
    let pending_count = match state.cloud.pending_sign_out_guard {
        Some(SignOutGuard::UnsyncedChanges { pending_count, .. }) => pending_count,
        _ => 1,
    };
    let warning = strings.unsynced_sign_out_warning(locale, pending_count);

    let mut root = div().w_full().flex().flex_col().gap(px(10.0)).child(
        row_dir(dir)
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .gap(px(10.0))
            .child(
                div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .bg(hsla_rgb(245, 158, 11)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(warning),
            ),
    );

    if let Some(err) = &state.cloud.sign_out_error {
        root = root.child(
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(err.clone()),
        );
    }

    let choices = [
        (
            "mobile.sheet.sign_out.wait_btn",
            strings.sign_out_wait_sync,
            SignOutChoice::WaitUntilSynced,
            ui::white(),
            palette.accent,
            false,
        ),
        (
            "mobile.sheet.sign_out.save_local_btn",
            strings.sign_out_save_local,
            SignOutChoice::SaveLocalCopyThenSignOut,
            palette.text_primary,
            palette.bg_canvas,
            true,
        ),
        (
            "mobile.sheet.sign_out.discard_btn",
            strings.sign_out_discard,
            SignOutChoice::DiscardUnsyncedAndSignOut,
            palette.danger,
            palette.danger_soft,
            false,
        ),
    ];

    for (id, label, choice, fg, bg, bordered) in choices {
        let mut btn = sheet_pill_button(id, label, fg, bg, bordered, palette.border, a11y_bounds);
        if accepts_input {
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                this.resolve_sign_out_choice_action(choice, cx);
                cx.notify();
            }));
        }
        root = root.child(btn);
    }

    root.pb(px(8.0))
}

#[allow(clippy::too_many_arguments)]
fn render_devices_card(
    state: &MobileAppState,
    info: &MobileAccountInfo,
    sessions: &[affine_client::remote::SessionInfo],
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let locale = state.locale();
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
                        .child(strings.devices_heading),
                ),
        );
    for (idx, sess) in sessions.iter().enumerate() {
        let device_name = sess
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(strings.device_fallback_name);
        let is_current = is_current_device_session(sess, current_sid);
        let subtitle = sess
            .expires_at_ms
            .map(|ms| {
                strings.device_expires_label(
                    locale,
                    &super::format_local_ms(ms, state.utc_offset_minutes),
                )
            })
            .unwrap_or_else(|| strings.account_status_active.to_string());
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
                    .child(device_name.to_string()),
            );
        if is_current {
            line1 = line1.child(
                div()
                    .flex_shrink(0.0)
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(palette.bg_pill)
                    .text_size(px(11.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child(strings.device_current_label),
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
            .py(px(4.0))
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
                .child(strings.device_sign_out_label);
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
    if let Some(pending) = state.cloud.pending_device_revoke_for(&info.scope) {
        let prompt = strings.device_confirm_title(locale, &pending.device_name);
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
            .child(strings.cancel_label);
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
            .child(strings.device_sign_out_label);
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
