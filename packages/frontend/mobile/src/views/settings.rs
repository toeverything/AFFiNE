//! Mobile `Settings` view covering all 10 required sections with a `>= 44×44pt` back button,
//! preferences that cycle in place, and rows that open the workspace and `Experimental` sheets.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::{LogicalStyled, bidi_isolate};
use ui_tokens::icons;

use crate::{
    state::{MobileAppState, MobileBackCoordinator, SettingRowInteraction, SettingsGroupId},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(super) fn render_settings(
    state: &mut MobileAppState,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let landscape = viewport_h < 520.0;

    let back_btn = row_dir(dir)
        .id("mobile.settings.back_btn")
        .snapshot("mobile.settings.back_btn", Some("mobile.shell.root"))
        .relative()
        .h(px(44.0))
        .min_w(px(64.0))
        .gap(px(4.0))
        .ps(px(4.0), dir)
        .pe(px(8.0), dir)
        .on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            MobileBackCoordinator::handle_back(&mut this.state, t);
            cx.notify();
        }))
        .child(a11y_bounds_probe(
            "mobile.settings.back_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::ARROW_LEFT_SMALL.svg.as_bytes())
                .mirror_in_rtl(true)
                .w(px(15.0))
                .h(px(15.0))
                .text_color(palette.accent),
        )
        .child(
            div()
                .text_size(px(14.0))
                .text_color(palette.accent)
                .child(strings.back_label),
        );

    let header = row_dir(dir)
        .id("mobile.settings.header")
        .snapshot("mobile.settings.header", Some("mobile.shell.root"))
        .w_full()
        .h(px(52.0))
        .flex_shrink(0.0)
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border)
        .ps(px(8.0), dir)
        .pe(px(14.0), dir)
        .justify_between()
        .child(
            row_dir(dir).gap(px(6.0)).child(back_btn).child(
                div()
                    .text_size(px(17.0))
                    .text_color(palette.text_primary)
                    .child(strings.settings_title),
            ),
        );

    let mut rows: Vec<ui::AnyElement> = Vec::with_capacity(SettingsGroupId::ALL.len());
    for (idx, group) in SettingsGroupId::ALL.iter().copied().enumerate() {
        let top_border = if landscape {
            idx != 0 && idx != 5
        } else {
            idx > 0
        };
        let value = state.setting_value(group);
        let display_value = if dir.is_rtl() {
            bidi_isolate(&value)
        } else {
            value
        };

        let interaction = group.interaction();
        let trailing: ui::AnyElement = match interaction {
            SettingRowInteraction::Cycle => div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .bg(palette.bg_pill)
                .border_1()
                .border_color(palette.border)
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(display_value)
                .into_any_element(),
            SettingRowInteraction::Sheet(_) => row_dir(dir)
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(
                            if group == SettingsGroupId::Account
                                && matches!(
                                    state
                                        .cloud
                                        .active_account_info()
                                        .map(|a| state.cloud.effective_access(&a.scope)),
                                    Some(
                                        affine_client::AccountAccess::ReauthRequired
                                            | affine_client::AccountAccess::VaultLocked
                                    )
                                )
                            {
                                palette.danger
                            } else {
                                palette.text_secondary
                            },
                        )
                        .child(display_value),
                )
                .child(
                    svg()
                        .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                        .mirror_in_rtl(true)
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .into_any_element(),
            SettingRowInteraction::Info => div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(display_value)
                .into_any_element(),
        };

        let row_id = group.a11y_id();
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .snapshot(row_id.clone(), Some("mobile.shell.root"))
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(14.0), dir)
            .pe(px(14.0), dir)
            .justify_between()
            .overflow_hidden()
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .child(strings.settings_groups[idx]),
            )
            .child(trailing)
            .child(a11y_bounds_probe(row_id, a11y_bounds.clone()));
        if interaction != SettingRowInteraction::Info {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.activate_setting(group, t);
                if group == SettingsGroupId::Account
                    && let Some(scope) = this.state.cloud.active_account.clone()
                {
                    this.refresh_account_sessions_action(scope, cx);
                }
                cx.notify();
            }));
        }
        if top_border {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        rows.push(row.into_any_element());
    }

    let body_content: ui::AnyElement = if landscape {
        let mut left_col = div()
            .flex_1()
            .min_w(px(0.0))
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        let mut right_col = div()
            .flex_1()
            .min_w(px(0.0))
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        for (idx, row) in rows.into_iter().enumerate() {
            if idx < 5 {
                left_col = left_col.child(row);
            } else {
                right_col = right_col.child(row);
            }
        }
        row_dir(dir)
            .w_full()
            .gap(px(12.0))
            .items_start()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    } else {
        let mut list = div()
            .w_full()
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        for row in rows {
            list = list.child(row);
        }
        list.into_any_element()
    };

    let avail_h = (viewport_h - 52.0).max(44.0);
    let pad = if landscape { 12.0 } else { 14.0 };
    let rows_per_col = if landscape { 5.0 } else { 10.0 };
    let content_h = pad * 2.0 + rows_per_col * 44.0 + 4.0;
    let max_scroll = (content_h - avail_h).max(0.0);
    state.settings_scroll_y = state.settings_scroll_y.clamp(0.0, max_scroll);
    let scroll_y = state.settings_scroll_y;

    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .id("mobile.settings.scroll_viewport")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .relative()
                .overflow_hidden()
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                    let dy: f32 = event.delta.pixel_delta(px(24.0)).y.into();
                    if dy.abs() > 0.01 {
                        this.state.settings_scroll_y =
                            (this.state.settings_scroll_y - dy).clamp(0.0, max_scroll);
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .w_full()
                        .mt(px(-scroll_y))
                        .p(px(pad))
                        .child(body_content),
                ),
        )
}
