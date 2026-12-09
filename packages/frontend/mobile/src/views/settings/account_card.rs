//! Top Account profile card for Mobile Settings: signed-out direct sign-in card and signed-in
//! avatar + display name + plan badge + email card.

use affine_client::AccountAccess;
use affine_i18n::Key;
use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::{MobileAppState, SettingsGroupId};

use super::{MobileFlexExt, MobileShellView, a11y_bounds_probe, groups::GroupRenderCtx, row_dir};

pub(super) fn render_account_card(
    state: &MobileAppState,
    gctx: &GroupRenderCtx<'_>,
    y_top: f32,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let palette = gctx.palette;
    let dir = gctx.dir;
    let row_id = SettingsGroupId::Account.a11y_id();
    let in_viewport = gctx.row_in_viewport(y_top, 66.0);

    let active_info = state
        .cloud
        .active_account_info()
        .filter(|info| state.cloud.effective_access(&info.scope) != AccountAccess::Sealed);

    let (avatar_el, title_el, subtitle_text, subtitle_color) = if let Some(info) = active_info {
        let access = state.cloud.effective_access(&info.scope);
        let needs_attention = matches!(
            access,
            AccountAccess::ReauthRequired | AccountAccess::VaultLocked
        );
        let avatar = div()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .rounded(px(22.0))
            .bg(palette.accent_soft)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(15.0))
            .font_weight(ui::FontWeight::SEMIBOLD)
            .text_color(palette.accent)
            .child(info.initials());

        let name = if info.display_name.trim().is_empty() {
            info.email.clone()
        } else {
            info.display_name.clone()
        };
        let plan = if info.plan_label.trim().is_empty() {
            state.settings.account_plan.clone()
        } else {
            info.plan_label.clone()
        };

        let title = row_dir(dir)
            .w_full()
            .gap(px(6.0))
            .overflow_hidden()
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(name),
            )
            .child(
                div()
                    .flex_shrink(0.0)
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.accent_soft)
                    .text_size(px(11.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .child(plan),
            );

        let sub = match access {
            AccountAccess::ReauthRequired => {
                format!(
                    "{} ({})",
                    info.email,
                    Key::MobileShellReauthRequiredShort.t(gctx.locale)
                )
            }
            AccountAccess::VaultLocked => {
                format!(
                    "{} ({})",
                    info.email,
                    Key::MobileShellVaultLockedShort.t(gctx.locale)
                )
            }
            _ => info.email.clone(),
        };
        let sub_color = if needs_attention {
            palette.danger
        } else {
            palette.text_secondary
        };

        (
            avatar.into_any_element(),
            title.into_any_element(),
            sub,
            sub_color,
        )
    } else {
        let avatar = div()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .rounded(px(22.0))
            .bg(palette.accent_soft)
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(icons::LOGO_1.svg.as_bytes())
                    .w(px(22.0))
                    .h(px(22.0))
                    .text_color(palette.accent),
            );
        let title = div()
            .w_full()
            .truncate()
            .text_size(px(15.0))
            .font_weight(ui::FontWeight::SEMIBOLD)
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(Key::MobileAuthSignInOrSignUp.t(gctx.locale));

        (
            avatar.into_any_element(),
            title.into_any_element(),
            Key::MobileAuthSignInCardSubtitle.t(gctx.locale).to_string(),
            palette.text_secondary,
        )
    };

    let mut card = row_dir(dir)
        .id(row_id.clone())
        .relative()
        .w_full()
        .min_h(px(66.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(12.0), dir)
        .py(px(11.0))
        .gap(px(12.0))
        .rounded(px(14.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .overflow_hidden()
        .on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.activate_setting(SettingsGroupId::Account, t);
            if let Some(scope) = this.state.cloud.active_account.clone()
                && this.state.cloud.effective_access(&scope) != AccountAccess::Sealed
            {
                this.refresh_account_sessions_action(scope, cx);
            }
            cx.notify();
        }))
        .child(a11y_bounds_probe(row_id.clone(), gctx.a11y_bounds.clone()))
        .child(avatar_el)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(title_el)
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(subtitle_color)
                        .align_start_for(dir)
                        .child(subtitle_text),
                ),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(18.0))
                .h(px(18.0))
                .flex_shrink(0.0)
                .text_color(palette.text_muted),
        );

    if in_viewport {
        card = card.snapshot(row_id, Some("mobile.shell.root"));
    }
    card
}
