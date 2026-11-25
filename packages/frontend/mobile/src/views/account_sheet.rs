//! Bottom sheets for `Account` (including active Devices / sessions) and `ConfirmSignOut`.

use affine_client::{AccountAccess, SignOutChoice, SignOutGuard};
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use ui_kit::LogicalStyled;

use crate::{state::MobileAppState, strings::MobileStrings};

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
    let mut btn = div()
        .id(id)
        .snapshot(id, Some("mobile.sheet.panel"))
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
    if bordered {
        btn = btn.border_1().border_color(border);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_account_content(
    state: &MobileAppState,
    compact: bool,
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

    let mut actions = div().w_full().flex().flex_col().gap(px(10.0));
    if access == AccountAccess::ReauthRequired {
        let scope_for_reauth = info.scope.clone();
        let mut reauth_btn = sheet_pill_button(
            "mobile.sheet.account.reauth_btn",
            strings.sign_in_to_resume,
            ui::white(),
            palette.accent,
            false,
            palette.border,
            a11y_bounds,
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
    if !ws.summary.is_cloud && access == AccountAccess::Active {
        let ws_id = ws.summary.id.clone();
        let mut enable_btn = sheet_pill_button(
            "mobile.sheet.account.enable_cloud_btn",
            strings.enable_cloud_start,
            palette.accent,
            palette.accent_soft,
            false,
            palette.border,
            a11y_bounds,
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
    let mut sign_out_btn = sheet_pill_button(
        "mobile.sheet.account.sign_out_btn",
        strings.sign_out_label,
        palette.danger,
        palette.danger_soft,
        false,
        palette.border,
        a11y_bounds,
    );
    if accepts_input {
        sign_out_btn = sign_out_btn.on_click(cx.listener(move |this, _, _, cx| {
            this.request_sign_out_action(&sign_out_scope, pending_count, cx);
            cx.notify();
        }));
    }
    actions = actions.child(sign_out_btn);

    let devices_card = state
        .cloud
        .active_sessions
        .get(&info.scope)
        .filter(|sessions| !sessions.is_empty())
        .map(|sessions| {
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
                        .h(px(32.0))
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
                let trailing: ui::AnyElement = if let Some(exp_ms) = sess.expires_at_ms {
                    div()
                        .flex_shrink(0.0)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(super::format_utc_ms(exp_ms))
                        .into_any_element()
                } else {
                    div()
                        .flex_shrink(0.0)
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(palette.accent_soft)
                        .text_size(px(11.0))
                        .font_weight(ui::FontWeight::MEDIUM)
                        .text_color(palette.accent)
                        .child(strings.device_current_label)
                        .into_any_element()
                };
                let mut row = row_dir(dir)
                    .w_full()
                    .h(px(44.0))
                    .flex_shrink(0.0)
                    .ps(px(12.0), dir)
                    .pe(px(12.0), dir)
                    .justify_between()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(ui::FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(device_name.to_string()),
                    )
                    .child(trailing);
                if idx > 0 {
                    row = row.border_t(px(1.0)).border_color(palette.border);
                }
                card = card.child(row);
            }
            card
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
