//! Multi-server grouped `WorkspaceSelector` sheet (`Local Workspaces` + each `(Server, Account)`
//! section with live sync badges, `+ New Cloud Workspace`, `Enable AFFiNE Cloud`, and
//! native-only `+ Add Self-Hosted Server` per rule `F3`).

use affine_client::AccountAccess;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    state::{
        CLOUD_FIELD_TEXT_SIZE, MobileAppState, MobileSheet, SignInField, WorkspaceSelectorGroup,
    },
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::LineText,
    row_dir,
    sign_in_sheet::{CloudFieldSpec, action_button, render_cloud_field},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_workspace_selector_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let groups = state.workspace_groups();
    let mut sections: Vec<ui::Div> = Vec::new();
    let sec_gap = 3.0;

    for group in groups {
        match group {
            WorkspaceSelectorGroup::Local { workspaces } => {
                if workspaces.is_empty() {
                    continue;
                }
                let sec = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(sec_gap))
                    .child(
                        div()
                            .w_full()
                            .ps(px(4.0), dir)
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(strings.local_workspaces_heading),
                    )
                    .child(render_workspace_group_box(
                        state,
                        &workspaces,
                        None,
                        accepts_input,
                        palette,
                        dir,
                        strings,
                        a11y_bounds,
                        cx,
                    ));
                sections.push(sec);
            }
            WorkspaceSelectorGroup::Account {
                scope,
                server_id,
                server_label,
                email,
                access,
                workspaces,
            } => {
                let mut header = row_dir(dir)
                    .w_full()
                    .ps(px(4.0), dir)
                    .pe(px(4.0), dir)
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(format!("{server_label} ({email})")),
                    );
                if matches!(
                    access,
                    AccountAccess::ReauthRequired | AccountAccess::VaultLocked
                ) {
                    let badge_text = if access == AccountAccess::VaultLocked {
                        strings.vault_locked_short
                    } else {
                        strings.reauth_required_short
                    };
                    header = header.child(
                        div()
                            .flex_shrink(0.0)
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(palette.danger_soft)
                            .text_size(px(10.0))
                            .text_color(palette.danger)
                            .child(badge_text),
                    );
                }
                let new_cloud = (access == AccountAccess::Active).then_some((server_id, scope));
                let mut sec = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(sec_gap))
                    .child(header);
                if !workspaces.is_empty() || new_cloud.is_some() {
                    sec = sec.child(render_workspace_group_box(
                        state,
                        &workspaces,
                        new_cloud,
                        accepts_input,
                        palette,
                        dir,
                        strings,
                        a11y_bounds,
                        cx,
                    ));
                }
                sections.push(sec);
            }
        }
    }

    let ws = state.active_workspace();
    let mut enable_opt = None;
    if !ws.summary.is_cloud {
        let ws_id = ws.summary.id.clone();
        let mut enable_btn = row_dir(dir)
            .id("mobile.sheet.ws.enable_cloud_btn")
            .snapshot(
                "mobile.sheet.ws.enable_cloud_btn",
                Some("mobile.sheet.panel"),
            )
            .relative()
            .w_full()
            .h(px(44.0))
            .min_w(px(44.0))
            .flex_shrink(0.0)
            .px(px(10.0))
            .rounded(px(10.0))
            .bg(palette.accent_soft)
            .justify_center()
            .gap(px(6.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(
                "mobile.sheet.ws.enable_cloud_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::PLUS.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_shrink(0.0)
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .align_start_for(dir)
                    .child(strings.enable_cloud_start),
            );
        if accepts_input {
            enable_btn = enable_btn.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.start_enable_cloud_for_workspace(
                    &ws_id,
                    Some("mobile.sheet.ws.enable_cloud_btn"),
                    t,
                );
                cx.notify();
            }));
        }
        enable_opt = Some(enable_btn);
    }

    let mut add_srv_opt = None;
    if state.cloud.can_add_self_hosted() {
        let mut add_srv = row_dir(dir)
            .id("mobile.sheet.ws.add_server_btn")
            .snapshot("mobile.sheet.ws.add_server_btn", Some("mobile.sheet.panel"))
            .relative()
            .flex_1()
            .min_w(px(44.0))
            .h(px(44.0))
            .px(px(10.0))
            .rounded(px(10.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .gap(px(6.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(
                "mobile.sheet.ws.add_server_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::PLUS.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_shrink(0.0)
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(strings.add_self_hosted_server),
            );
        if accepts_input {
            add_srv = add_srv.on_click(cx.listener(|this, _, window, cx| {
                let t = this.now_ms(cx);
                if this
                    .state
                    .open_add_server_sheet(Some("mobile.sheet.ws.add_server_btn"), t)
                {
                    window.focus(&this.search_focus, cx);
                }
                cx.notify();
            }));
        }
        add_srv_opt = Some(add_srv);
    }

    let mut sign_in_btn = row_dir(dir)
        .id("mobile.sheet.ws.sign_in_btn")
        .snapshot("mobile.sheet.ws.sign_in_btn", Some("mobile.sheet.panel"))
        .relative()
        .min_w(px(44.0))
        .h(px(44.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(palette.bg_pill)
        .border_1()
        .border_color(palette.border)
        .justify_center()
        .overflow_hidden()
        .child(a11y_bounds_probe(
            "mobile.sheet.ws.sign_in_btn",
            a11y_bounds.clone(),
        ))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(if state.cloud.active_account_info().is_some() {
                    strings.account_title
                } else {
                    strings.sign_in_label
                }),
        );
    if accepts_input {
        sign_in_btn = sign_in_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            if this.state.cloud.active_account_info().is_some() {
                this.state.open_sheet_from(
                    MobileSheet::Account,
                    Some("mobile.sheet.ws.sign_in_btn"),
                    t,
                );
            } else {
                this.state.open_sign_in_sheet(
                    None,
                    Some(MobileSheet::WorkspaceSelector),
                    Some("mobile.sheet.ws.sign_in_btn"),
                    t,
                );
            }
            cx.notify();
        }));
    }

    let members = ws.summary.is_cloud.then(|| {
        super::collab_widgets::tappable(
            div()
                .w_full()
                .h(px(44.0))
                .px(px(12.0))
                .rounded(px(10.0))
                .bg(palette.bg_surface)
                .flex()
                .items_center()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(strings.collab.members_title),
            "mobile.sheet.ws.members_btn".to_string(),
            accepts_input,
            a11y_bounds,
            cx,
        )
    });
    if compact {
        let sec_count = sections.len();
        let mut cols: Vec<ui::Div> = (0..sec_count.clamp(2, 3))
            .map(|_| div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(4.0)))
            .collect();
        for (i, sec) in sections.into_iter().enumerate() {
            let target = i % cols.len();
            let col = cols.remove(target).child(sec);
            cols.insert(target, col);
        }
        let footer_col = usize::from(sec_count < 2);
        let mut target = cols.remove(footer_col);
        if let Some(enable_btn) = enable_opt {
            target = target.child(enable_btn);
        }
        let mut actions_row = row_dir(dir).w_full().gap(px(6.0));
        if let Some(add_srv) = add_srv_opt {
            actions_row = actions_row.child(add_srv);
        }
        actions_row = actions_row.child(sign_in_btn.flex_1());
        target = target.children(members).child(actions_row);
        cols.insert(footer_col, target);
        let mut row = row_dir(dir).w_full().gap(px(8.0)).items_start();
        for col in cols {
            row = row.child(col);
        }
        return row;
    }

    let mut root = div().w_full().flex().flex_col().gap(px(4.0));
    for sec in sections {
        root = root.child(sec);
    }
    if let Some(enable_btn) = enable_opt {
        root = root.child(enable_btn);
    }
    let mut actions_row = row_dir(dir).w_full().gap(px(8.0));
    if let Some(add_srv) = add_srv_opt {
        actions_row = actions_row
            .child(add_srv)
            .child(sign_in_btn.w(px(108.0)).flex_shrink(0.0));
    } else {
        actions_row = actions_row.child(sign_in_btn.flex_1());
    }
    root.children(members).child(actions_row)
}

#[allow(clippy::too_many_arguments)]
fn render_workspace_group_box(
    state: &MobileAppState,
    indices: &[usize],
    new_cloud: Option<(String, affine_store::AccountScope)>,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut ws_box = div()
        .w_full()
        .rounded(px(10.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (pos, &idx) in indices.iter().enumerate() {
        let ws = &state.workspace_store[idx];
        let selected = idx == state.active_workspace_idx;
        let ws_row_id = format!("mobile.sheet.ws.{}", ws.summary.id);
        let sync_label = strings.sync_status_label(ws.sync_status);
        let mut row = row_dir(dir)
            .id(ws_row_id.clone())
            .snapshot(ws_row_id.clone(), Some("mobile.sheet.panel"))
            .relative()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .justify_between()
            .gap(px(8.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(ws_row_id, a11y_bounds.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(ws.summary.name.clone()),
            )
            .child(
                row_dir(dir)
                    .flex_shrink(0.0)
                    .gap(px(6.0))
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(palette.bg_pill)
                            .text_size(px(10.0))
                            .text_color(palette.text_secondary)
                            .child(sync_label),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(palette.accent)
                            .child(if selected { "✓" } else { "" }),
                    ),
            );
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.select_workspace(idx, t);
                #[cfg(not(target_family = "wasm"))]
                this.detach_inactive_workspace(t);
                cx.notify();
            }));
        }
        if pos > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        ws_box = ws_box.child(row);
    }
    if let Some((server_id, scope_clone)) = new_cloud {
        let btn_id = format!("mobile.sheet.ws.new_cloud.{server_id}");
        let mut new_cloud_btn = row_dir(dir)
            .id(btn_id.clone())
            .snapshot(btn_id.clone(), Some("mobile.sheet.panel"))
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .gap(px(8.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(btn_id, a11y_bounds.clone()))
            .child(
                svg()
                    .data(icons::PLUS.svg.as_bytes())
                    .w(px(14.0))
                    .h(px(14.0))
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
                    .child(strings.new_cloud_workspace),
            );
        if !indices.is_empty() {
            new_cloud_btn = new_cloud_btn.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            new_cloud_btn = new_cloud_btn.on_click(cx.listener(move |this, _, _, cx| {
                this.new_cloud_workspace_action(&scope_clone, cx);
                cx.notify();
            }));
        }
        ws_box = ws_box.child(new_cloud_btn);
    }
    ws_box
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_add_server_content(
    state: &MobileAppState,
    accepts_input: bool,
    (text_focus, window_focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let locale = state.locale();
    let live_err = state
        .cloud
        .add_server_error
        .clone()
        .or_else(|| state.cloud.validate_server_url_error(locale));

    let mut back_btn = row_dir(dir)
        .id("mobile.sheet.add_server.back_btn")
        .snapshot(
            "mobile.sheet.add_server.back_btn",
            Some("mobile.sheet.panel"),
        )
        .relative()
        .h(px(44.0))
        .min_w(px(64.0))
        .px(px(8.0))
        .gap(px(4.0))
        .flex_shrink(0.0)
        .child(a11y_bounds_probe(
            "mobile.sheet.add_server.back_btn",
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
    if accepts_input {
        back_btn = back_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.open_sign_in_sheet(None, None, None, t);
            cx.notify();
        }));
    }

    let url_field = render_cloud_field(
        CloudFieldSpec {
            id: "mobile.sheet.add_server.url_field",
            which: SignInField::ServerUrl,
            placeholder: strings.server_url_placeholder,
            focused: window_focused,
            line: LineText::from_field_state(
                &state.cloud.server_url_field,
                CLOUD_FIELD_TEXT_SIZE,
                window_focused,
                false,
            ),
            scroll: state.cloud.server_url_field.scroll,
            scroll_slot: |s| &mut s.cloud.server_url_field.scroll,
        },
        accepts_input,
        text_focus,
        palette,
        dir,
        a11y_bounds,
        window,
        cx,
    );

    let can_connect = live_err.is_none() && !state.cloud.server_url_field.text.trim().is_empty();
    let mut connect_btn = action_button(
        "mobile.sheet.add_server.connect_btn",
        strings.server_add_action,
        true,
        !can_connect,
        palette,
        a11y_bounds,
    );
    if accepts_input {
        connect_btn = connect_btn.on_click(cx.listener(|this, _, _, cx| {
            this.submit_add_server_action(cx);
            cx.notify();
        }));
    }

    let mut out = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(row_dir(dir).w_full().child(back_btn))
        .child(url_field);
    if let Some(err) = live_err {
        out = out.child(
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(palette.danger_soft)
                .text_size(px(12.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(err),
        );
    }
    out.child(connect_btn)
}
