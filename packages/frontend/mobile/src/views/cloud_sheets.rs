//! Bottom sheet for `EnableCloud` resumable local-to-cloud migration and top `ReauthRequired`
//! non-blocking banner, plus re-exports of account and sign-out sheet views.

use affine_client::EnableCloudPhase;
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::{MobileAppState, enable_cloud_phase_step};

pub(super) use super::account_sheet::{render_account_content, render_confirm_sign_out_content};
use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    account_sheet::{hsla_rgb, sheet_pill_button},
    row_dir,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_enable_cloud_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut root = div().w_full().flex().flex_col().gap(px(10.0));
    let Some(ec) = state.cloud.enable_cloud.as_ref() else {
        return root.child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(palette.accent_soft)
                .text_size(px(13.0))
                .text_color(palette.accent)
                .align_start_for(dir)
                .child(Key::MobileShellEnableCloudDone.t(locale)),
        );
    };

    let phase = ec.phase();
    let active_step = enable_cloud_phase_step(phase);
    let mut step_bar = row_dir(dir).w_full().gap(px(4.0));
    for step in 1..=5 {
        step_bar = step_bar.child(div().flex_1().h(px(6.0)).rounded(px(3.0)).bg(
            if step <= active_step {
                palette.accent
            } else {
                palette.bg_pill
            },
        ));
    }

    let mut step_card = div()
        .w_full()
        .p(px(12.0))
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(Key::MobileShellEnableCloudDescription.t(locale)),
        )
        .child(step_bar);

    let err_box = state
        .cloud
        .enable_cloud_error
        .clone()
        .or_else(|| ec.failure().map(|f| format!("{f:?}")))
        .map(|err| {
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(err)
        });

    let mut list_box = None;
    let mut primary_btn = None;
    let has_terminal_failure = ec.failure().is_some();
    if !has_terminal_failure
        && matches!(phase, EnableCloudPhase::PendingConfirmation)
        && !state.cloud.enable_cloud_candidates.is_empty()
    {
        step_card = step_card.child(
            div()
                .w_full()
                .pt(px(8.0))
                .border_t(px(1.0))
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(Key::MobileShellEnableCloudConflictHint.t(locale)),
        );
        let mut list = div()
            .w_full()
            .rounded(px(12.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        for (idx, cand) in state.cloud.enable_cloud_candidates.iter().enumerate() {
            let selected = state.cloud.enable_cloud_selected_candidate.as_ref() == Some(cand);
            let cand_clone = cand.clone();
            let label = state.cloud.candidate_display_label(cand);
            let cid = format!("mobile.sheet.enable_cloud.candidate.{idx}");
            let mut row = row_dir(dir)
                .id(cid.clone())
                .snapshot(
                    ui::snap_id!("{cid}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
                .relative()
                .w_full()
                .h(px(44.0))
                .flex_shrink(0.0)
                .ps(px(12.0), dir)
                .pe(px(12.0), dir)
                .justify_between()
                .gap(px(8.0))
                .child(a11y_bounds_probe(cid, a11y_bounds.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(label),
                )
                .children(selected.then(|| {
                    svg()
                        .data(icons::DONE.svg.as_bytes())
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent)
                }));
            if idx > 0 {
                row = row.border_t(px(1.0)).border_color(palette.border);
            }
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    this.state.cloud.enable_cloud_selected_candidate = Some(cand_clone.clone());
                    cx.notify();
                }));
            }
            list = list.child(row);
        }
        list_box = Some(list);

        let mut adopt_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.adopt_btn",
            Key::MobileShellEnableCloudAdoptAction.t(locale),
            ui::white(),
            palette.button_primary,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            adopt_btn = adopt_btn.on_click(cx.listener(|this, _, _, cx| {
                this.adopt_enable_cloud_candidate_action(cx);
                cx.notify();
            }));
        }
        primary_btn = Some(adopt_btn);
    } else if !has_terminal_failure
        && matches!(
            phase,
            EnableCloudPhase::Local
                | EnableCloudPhase::Preparing
                | EnableCloudPhase::PendingConfirmation
        )
    {
        let label = if matches!(phase, EnableCloudPhase::Local) {
            Key::MobileShellEnableCloudStart.t(locale)
        } else {
            Key::MobileShellEnableCloudResume.t(locale)
        };
        let mut start_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.start_btn",
            label,
            ui::white(),
            palette.button_primary,
            false,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            start_btn = start_btn.on_click(cx.listener(|this, _, _, cx| {
                this.start_enable_cloud_migration_action(cx);
                cx.notify();
            }));
        }
        primary_btn = Some(start_btn);
    }

    let mut cancel_opt = None;
    if !matches!(phase, EnableCloudPhase::Cloud) {
        let mut cancel_btn = sheet_pill_button(
            "mobile.sheet.enable_cloud.cancel_btn",
            Key::MobileShellEnableCloudCancel.t(locale),
            palette.text_primary,
            palette.bg_pill,
            true,
            palette.border,
            a11y_bounds,
        );
        if accepts_input {
            cancel_btn = cancel_btn.on_click(cx.listener(|this, _, _, cx| {
                this.cancel_enable_cloud_migration_action(cx);
                cx.notify();
            }));
        }
        cancel_opt = Some(cancel_btn);
    }

    if compact {
        let mut left_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(step_card);
        if let Some(err) = err_box {
            left_col = left_col.child(err);
        }
        let mut right_col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(6.0));
        if let Some(list) = list_box {
            right_col = right_col.child(list);
        }
        if let Some(primary) = primary_btn {
            right_col = right_col.child(primary);
        }
        if let Some(cancel) = cancel_opt {
            right_col = right_col.child(cancel);
        }
        return row_dir(dir)
            .w_full()
            .pb(px(8.0))
            .gap(px(10.0))
            .items_start()
            .child(left_col)
            .child(right_col);
    }

    root = root.child(step_card);
    if let Some(err) = err_box {
        root = root.child(err);
    }
    if let Some(list) = list_box {
        root = root.child(list);
    }
    if let Some(primary) = primary_btn {
        root = root.child(primary);
    }
    if let Some(cancel) = cancel_opt {
        root = root.child(cancel);
    }
    root.pb(px(8.0))
}

/// Height of the banner that asks for a new sign-in, above the shell body.
pub(crate) const REAUTH_BANNER_H: f32 = 46.0;

pub(super) fn render_reauth_banner(
    email: &str,
    scope: affine_store::AccountScope,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let label_id = "mobile.banner.reauth";
    let btn_id = "mobile.banner.reauth_btn";
    row_dir(dir)
        .id(label_id)
        .snapshot(
            ui::snap_id!("{label_id}"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(REAUTH_BANNER_H))
        .flex_shrink(0.0)
        .ps(px(12.0), dir)
        .pe(px(8.0), dir)
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .justify_between()
        .gap(px(8.0))
        .overflow_hidden()
        .child(
            row_dir(dir)
                .flex_1()
                .min_w(px(0.0))
                .gap(px(8.0))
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
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .align_start_for(dir)
                                .child(Key::MobileShellSessionExpiredBanner.t(locale)),
                        )
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .align_start_for(dir)
                                .child(email.to_string()),
                        ),
                ),
        )
        .child(
            div()
                .id(btn_id)
                .snapshot(
                    ui::snap_id!("{btn_id}"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .h(px(44.0))
                .min_w(px(64.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state
                        .open_sign_in_sheet(Some(&scope), None, Some(btn_id), t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(btn_id, a11y_bounds.clone()))
                .child(
                    div()
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(15.0))
                        .bg(palette.button_primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(ui::FontWeight::SEMIBOLD)
                                .text_color(ui::white())
                                .child(Key::MobileShellSignInLabel.t(locale)),
                        ),
                ),
        )
}
