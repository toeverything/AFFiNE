//! Mobile `Settings` view organized around a top Account profile card and native grouped
//! preference cards (`General`, `Workspace`, `Editor`, `About`, and signed-in `Sign out`).

mod account_card;
mod groups;

use affine_client::AccountAccess;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{MobileAppState, MobileBackCoordinator},
    strings::{MobileStrings, auth_settings::AuthSettingsStrings},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

use self::{
    account_card::render_account_card,
    groups::{
        GroupRenderCtx, render_about_group, render_editor_group, render_general_group,
        render_others_group, render_sign_out_card, render_workspace_group,
    },
};

pub(in crate::views) fn render_settings(
    state: &mut MobileAppState,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let locale = state.locale();
    let auth_strings = AuthSettingsStrings::for_locale(locale);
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
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(strings.settings_title),
            ),
        );

    let is_signed_in = state
        .cloud
        .active_account_info()
        .is_some_and(|info| state.cloud.effective_access(&info.scope) != AccountAccess::Sealed);
    let is_cloud_ws = state.active_workspace().summary.is_cloud;

    let avail_h = (viewport_h - 52.0).max(44.0);
    let pad = if landscape { 10.0 } else { 14.0 };
    let gap = if landscape { 10.0 } else { 12.0 };
    let ws_rows = if is_cloud_ws { 3 } else { 2 };
    let account_h = 68.0;
    let general_h = 26.0 + 3.0 * 44.0 + 2.0;
    let workspace_h = 26.0 + 54.0 + (ws_rows as f32) * 44.0 + 2.0;
    let editor_h = 26.0 + 2.0 * 44.0 + 2.0;
    let about_h = 26.0 + 2.0 * 44.0 + 2.0;
    let others_h = 26.0 + 5.0 * 44.0 + 2.0;
    let sign_out_h = if is_signed_in { 46.0 + gap } else { 0.0 };

    let content_h = if landscape {
        let left_h = account_h + gap + general_h + gap + editor_h;
        let right_h = workspace_h + gap + about_h + gap + others_h + sign_out_h;
        pad * 2.0 + left_h.max(right_h) + 8.0
    } else {
        pad * 2.0
            + account_h
            + general_h
            + workspace_h
            + editor_h
            + about_h
            + others_h
            + sign_out_h
            + gap * 5.0
            + 8.0
    };
    let max_scroll = (content_h - avail_h).max(0.0);
    state.settings_scroll_y = state.settings_scroll_y.clamp(0.0, max_scroll);
    let scroll_y = state.settings_scroll_y;

    let gctx = GroupRenderCtx {
        locale,
        palette,
        dir,
        strings,
        auth_strings,
        a11y_bounds,
        scroll_y,
        avail_h,
    };

    let body_content: ui::AnyElement = if landscape {
        let left_y0 = pad;
        let account = render_account_card(state, &gctx, left_y0, cx);
        let left_y1 = left_y0 + account_h + gap;
        let general = render_general_group(state, &gctx, left_y1, cx);
        let left_y2 = left_y1 + general_h + gap;
        let editor = render_editor_group(state, &gctx, left_y2, cx);

        let right_y0 = pad;
        let workspace = render_workspace_group(state, &gctx, right_y0, cx);
        let right_y1 = right_y0 + workspace_h + gap;
        let about = render_about_group(state, &gctx, right_y1);
        let right_y2 = right_y1 + about_h + gap;
        let others = render_others_group(&gctx, right_y2, cx);

        let left_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(gap))
            .child(account)
            .child(general)
            .child(editor);

        let mut right_col = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(gap))
            .child(workspace)
            .child(about)
            .child(others);
        if is_signed_in {
            let right_y3 = right_y2 + others_h + gap;
            right_col = right_col.child(render_sign_out_card(state, &gctx, right_y3, cx));
        }

        row_dir(dir)
            .w_full()
            .gap(px(12.0))
            .items_start()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    } else {
        let y0 = pad;
        let account = render_account_card(state, &gctx, y0, cx);
        let y1 = y0 + account_h + gap;
        let general = render_general_group(state, &gctx, y1, cx);
        let y2 = y1 + general_h + gap;
        let workspace = render_workspace_group(state, &gctx, y2, cx);
        let y3 = y2 + workspace_h + gap;
        let editor = render_editor_group(state, &gctx, y3, cx);
        let y4 = y3 + editor_h + gap;
        let about = render_about_group(state, &gctx, y4);
        let y5 = y4 + about_h + gap;
        let others = render_others_group(&gctx, y5, cx);

        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(gap))
            .child(account)
            .child(general)
            .child(workspace)
            .child(editor)
            .child(about)
            .child(others);
        if is_signed_in {
            let y6 = y5 + others_h + gap;
            col = col.child(render_sign_out_card(state, &gctx, y6, cx));
        }
        col.into_any_element()
    };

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
