//! Server selector card, signed-in email banner, and inline error banner for `SignInSheet`.

use affine_client::DEFAULT_CLOUD_SERVER_ID;
use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::{MobileAppState, SignInField};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

pub(super) fn render_server_selector(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut server_list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();

    let servers = state.cloud.registry.list();
    for (idx, entry) in servers.iter().enumerate() {
        let selected = entry.id == state.cloud.selected_server_id;
        let server_id = entry.id.clone();
        let row_id = format!("mobile.sheet.sign_in.server.{}", entry.id);
        let label = if entry.id == DEFAULT_CLOUD_SERVER_ID || !entry.is_self_hosted {
            Key::MobileShellOfficialCloudName.t(locale).to_string()
        } else {
            entry
                .base_url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .to_string()
        };
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .snapshot(
                ui::snap_id!("{row_id}"),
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
            .overflow_hidden()
            .child(a11y_bounds_probe(row_id, a11y_bounds.clone()))
            .child(
                row_dir(dir)
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(8.0))
                    .child(
                        svg()
                            .data(if entry.is_self_hosted {
                                icons::SELFHOST.svg.as_bytes()
                            } else {
                                icons::CLOUD_WORKSPACE.svg.as_bytes()
                            })
                            .w(px(15.0))
                            .h(px(15.0))
                            .flex_shrink(0.0)
                            .text_color(if selected {
                                palette.accent
                            } else {
                                palette.text_secondary
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(label),
                    ),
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
                if this.state.cloud.selected_server_id != server_id {
                    this.cancel_native_auth();
                }
                this.state.cloud.select_server(&server_id);
                this.state.cloud.sign_in_password_visible = false;
                this.state.cloud.ensure_sign_in_flow();
                cx.notify();
            }));
        }
        server_list = server_list.child(row);
    }

    if state.cloud.can_add_self_hosted() {
        let mut add_row = row_dir(dir)
            .id("mobile.sheet.sign_in.add_server_btn")
            .snapshot(
                ui::snap_id!("mobile.sheet.sign_in.add_server_btn"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .gap(px(8.0))
            .border_t(px(1.0))
            .border_color(palette.border)
            .overflow_hidden()
            .child(a11y_bounds_probe(
                "mobile.sheet.sign_in.add_server_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::SELFHOST.svg.as_bytes())
                    .w(px(15.0))
                    .h(px(15.0))
                    .flex_shrink(0.0)
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .align_start_for(dir)
                    .child(Key::MobileShellAddSelfHostedServer.t(locale)),
            );
        if accepts_input {
            add_row = add_row.on_click(cx.listener(|this, _, window, cx| {
                let t = this.now_ms(cx);
                if this
                    .state
                    .open_add_server_sheet(Some("mobile.sheet.sign_in.add_server_btn"), t)
                {
                    window.focus(&this.search_focus, cx);
                }
                cx.notify();
            }));
        }
        server_list = server_list.child(add_row);
    }

    server_list
}

pub(super) fn error_banner(
    err: &str,
    palette: MobilePalette,
    dir: Direction,
) -> ui::Stateful<ui::Div> {
    div()
        .id("mobile.sheet.sign_in.error_banner")
        .w_full()
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(10.0))
        .bg(palette.danger_soft)
        .text_size(px(12.0))
        .text_color(palette.danger)
        .align_start_for(dir)
        .child(err.to_string())
}

pub(super) fn email_banner(
    email: &str,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut change_btn = div()
        .id("mobile.sheet.sign_in.change_email_btn")
        .snapshot(
            ui::snap_id!("mobile.sheet.sign_in.change_email_btn"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .h(px(44.0))
        .min_w(px(64.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .text_size(px(12.0))
        .text_color(palette.accent)
        .child(a11y_bounds_probe(
            "mobile.sheet.sign_in.change_email_btn",
            a11y_bounds.clone(),
        ))
        .child(Key::MobileShellUseAnotherEmail.t(locale));
    if accepts_input {
        change_btn = change_btn.on_click(cx.listener(|this, _, _, cx| {
            this.cancel_native_auth();
            this.state.cloud.bump_cloud_generation();
            if let Some(flow) = this.state.cloud.sign_in_flow.as_mut() {
                flow.cancel();
            }
            this.state.cloud.sign_in_error = None;
            this.state.cloud.sign_in_password_visible = false;
            this.state.cloud.sign_in_focused_field = SignInField::Email;
            cx.notify();
        }));
    }

    row_dir(dir)
        .w_full()
        .h(px(46.0))
        .flex_shrink(0.0)
        .ps(px(12.0), dir)
        .pe(px(4.0), dir)
        .rounded(px(12.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .justify_between()
        .gap(px(8.0))
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(email.to_string()),
        )
        .child(change_btn)
}
