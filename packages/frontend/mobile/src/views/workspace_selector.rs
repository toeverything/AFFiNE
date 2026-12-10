//! Multi-server grouped `WorkspaceSelector` sheet (`Local Workspaces` + each `(Server, Account)`
//! section with live sync badges, `+ New Cloud Workspace`, `Enable AFFiNE Cloud`, and
//! native-only `+ Add Self-Hosted Server` per rule `F3`).

use std::{cell::RefCell, rc::Rc};

use affine_client::{AccountAccess, WorkspaceSyncStatus};
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::locale_format;
use crate::{
    Locale,
    state::{
        CLOUD_FIELD_TEXT_SIZE, MobileAppState, MobileSheet, SignInField, WorkspaceData,
        WorkspaceSelectorGroup, workspace_account_scope,
    },
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    field_text::LineText,
    row_dir,
    sign_in_sheet::{CloudFieldSpec, action_button, render_cloud_field},
    workspace_avatar::workspace_avatar,
};

type WsRowCache = (usize, SharedString, SharedString, WorkspaceSyncStatus);

enum CachedGroup {
    Local(Vec<WsRowCache>),
    Account(
        AccountScope,
        SharedString,
        AccountAccess,
        Option<SharedString>,
        Vec<WsRowCache>,
    ),
}

fn workspace_access_key(
    state: &MobileAppState,
    ws: &WorkspaceData,
) -> (Option<AccountAccess>, bool) {
    let scope = workspace_account_scope(ws);
    (
        scope.as_ref().map(|s| state.cloud.effective_access(s)),
        scope
            .as_ref()
            .is_some_and(|s| state.cloud.is_workspace_sealed(s, &ws.summary.id)),
    )
}

#[derive(Default)]
struct WorkspaceSelectorCache {
    locale: Option<Locale>,
    shadow_sealed: std::collections::BTreeSet<(AccountScope, Option<String>)>,
    workspaces: Vec<(
        String,
        String,
        bool,
        WorkspaceSyncStatus,
        String,
        String,
        Option<AccountAccess>,
        bool,
    )>,
    accounts: Vec<(AccountScope, String, String, AccountAccess)>,
    servers: Vec<(String, String, bool)>,
    groups: Rc<[CachedGroup]>,
    #[cfg(test)]
    builds: u64,
}

impl WorkspaceSelectorCache {
    fn matches(&self, state: &MobileAppState) -> bool {
        self.locale == Some(state.locale())
            && self.shadow_sealed == state.cloud.shadow_sealed
            && self.workspaces.len() == state.workspace_store.len()
            && self.accounts.len() == state.cloud.accounts.len()
            && self.servers.len() == state.cloud.registry.list().len()
            && self
                .workspaces
                .iter()
                .zip(&state.workspace_store)
                .all(|(k, ws)| {
                    let (acc, sealed) = workspace_access_key(state, ws);
                    (k.0 == ws.summary.id && k.1 == ws.summary.name && k.2 == ws.summary.is_cloud)
                        && (k.3 == ws.sync_status && k.4 == ws.scope.account_id)
                        && (k.5 == ws.scope.server_endpoint && k.6 == acc && k.7 == sealed)
                })
            && self
                .accounts
                .iter()
                .zip(&state.cloud.accounts)
                .all(|(k, (s, i))| {
                    k.0 == *s
                        && k.1 == i.server_id
                        && k.2 == i.email
                        && k.3 == state.cloud.effective_access(s)
                })
            && self
                .servers
                .iter()
                .zip(state.cloud.registry.list())
                .all(|(k, s)| k.0 == s.id && k.1 == s.base_url && k.2 == s.built_in)
    }

    fn resolve(&mut self, state: &MobileAppState) -> Rc<[CachedGroup]> {
        if self.matches(state) {
            return Rc::clone(&self.groups);
        }
        #[cfg(test)]
        {
            self.builds += 1;
        }
        self.locale = Some(state.locale());
        self.shadow_sealed.clone_from(&state.cloud.shadow_sealed);
        self.workspaces = state
            .workspace_store
            .iter()
            .map(|ws| {
                let (acc, sealed) = workspace_access_key(state, ws);
                (
                    ws.summary.id.clone(),
                    ws.summary.name.clone(),
                    ws.summary.is_cloud,
                    ws.sync_status,
                    ws.scope.account_id.clone(),
                    ws.scope.server_endpoint.clone(),
                    acc,
                    sealed,
                )
            })
            .collect();
        self.accounts = state
            .cloud
            .accounts
            .iter()
            .map(|(s, i)| {
                (
                    s.clone(),
                    i.server_id.clone(),
                    i.email.clone(),
                    state.cloud.effective_access(s),
                )
            })
            .collect();
        self.servers = state
            .cloud
            .registry
            .list()
            .iter()
            .map(|s| (s.id.clone(), s.base_url.clone(), s.built_in))
            .collect();
        let map_rows = |ids: Vec<usize>| -> Vec<WsRowCache> {
            ids.into_iter()
                .map(|i| {
                    let ws = &state.workspace_store[i];
                    (
                        i,
                        SharedString::from(format!("mobile.sheet.ws.{}", ws.summary.id)),
                        SharedString::from(ws.summary.name.as_str()),
                        ws.sync_status,
                    )
                })
                .collect()
        };
        self.groups = state
            .workspace_groups()
            .into_iter()
            .map(|g| match g {
                WorkspaceSelectorGroup::Local { workspaces } => {
                    CachedGroup::Local(map_rows(workspaces))
                }
                WorkspaceSelectorGroup::Account {
                    scope,
                    server_id,
                    server_label,
                    email,
                    access,
                    workspaces,
                } => CachedGroup::Account(
                    scope,
                    SharedString::from(format!("{server_label} ({email})")),
                    access,
                    (access == AccountAccess::Active).then(|| {
                        SharedString::from(format!("mobile.sheet.ws.new_cloud.{server_id}"))
                    }),
                    map_rows(workspaces),
                ),
            })
            .collect::<Vec<_>>()
            .into();
        Rc::clone(&self.groups)
    }
}

thread_local! {
    static WORKSPACE_SELECTOR_CACHE: RefCell<WorkspaceSelectorCache> = RefCell::default();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_workspace_selector_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let groups = WORKSPACE_SELECTOR_CACHE.with(|cache| cache.borrow_mut().resolve(state));
    let mut sections: Vec<ui::Div> = Vec::new();
    let sec_gap = 3.0;

    for group in groups.iter() {
        let (header, workspaces, new_cloud) = match group {
            CachedGroup::Local(workspaces) if workspaces.is_empty() => continue,
            CachedGroup::Local(workspaces) => (
                div()
                    .w_full()
                    .ps(px(4.0), dir)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(Key::MobileShellLocalWorkspacesHeading.t(locale)),
                workspaces,
                None,
            ),
            CachedGroup::Account(scope, header_label, access, new_cloud_id, workspaces) => {
                let badge = match access {
                    AccountAccess::VaultLocked => Some(Key::MobileShellVaultLockedShort.t(locale)),
                    AccountAccess::ReauthRequired => {
                        Some(Key::MobileShellReauthRequiredShort.t(locale))
                    }
                    _ => None,
                };
                let header = row_dir(dir)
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
                            .child(header_label.clone()),
                    )
                    .children(badge.map(|text| {
                        div()
                            .flex_shrink(0.0)
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(palette.danger_soft)
                            .text_size(px(10.0))
                            .text_color(palette.danger)
                            .child(text)
                    }));
                (
                    header,
                    workspaces,
                    new_cloud_id.as_ref().map(|id| (id.clone(), scope.clone())),
                )
            }
        };
        let mut sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(sec_gap))
            .child(header);
        if !workspaces.is_empty() || new_cloud.is_some() {
            sec = sec.child(render_workspace_group_box(
                state,
                workspaces,
                new_cloud,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        sections.push(sec);
    }

    let ws = state.active_workspace();
    let mut enable_opt = None;
    if !ws.summary.is_cloud {
        let ws_id = ws.summary.id.clone();
        let mut enable_btn = row_dir(dir)
            .id("mobile.sheet.ws.enable_cloud_btn")
            .snapshot(
                ui::snap_id!("mobile.sheet.ws.enable_cloud_btn"),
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
                    .size(px(14.0))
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
                    .child(Key::MobileShellEnableCloudStart.t(locale)),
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
            .snapshot(
                ui::snap_id!("mobile.sheet.ws.add_server_btn"),
                Some("mobile.sheet.panel"),
            )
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
                    .data(icons::SELFHOST.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(Key::MobileShellAddSelfHostedServer.t(locale)),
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
        .snapshot(
            ui::snap_id!("mobile.sheet.ws.sign_in_btn"),
            Some("mobile.sheet.panel"),
        )
        .relative()
        .min_w(px(44.0))
        .h(px(44.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(palette.bg_pill)
        .border_1()
        .border_color(palette.border)
        .justify_center()
        .gap(px(6.0))
        .overflow_hidden()
        .child(a11y_bounds_probe(
            "mobile.sheet.ws.sign_in_btn",
            a11y_bounds.clone(),
        ))
        .child(
            svg()
                .data(icons::ACCOUNT.svg.as_bytes())
                .size(px(20.0))
                .flex_shrink(0.0)
                .text_color(palette.icon_primary),
        )
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .child(if state.cloud.active_account_info().is_some() {
                    Key::MobileShellAccountTitle.t(locale)
                } else {
                    Key::MobileShellSignInLabel.t(locale)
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
                .child(Key::MobileCollabMembersTitle.t(locale)),
            "mobile.sheet.ws.members_btn",
            accepts_input,
            a11y_bounds,
            cx,
        )
    });
    let sign_in = if !compact && add_srv_opt.is_some() {
        sign_in_btn.w(px(108.0)).flex_shrink(0.0)
    } else {
        sign_in_btn.flex_1()
    };
    let actions_row = row_dir(dir)
        .w_full()
        .gap(px(if compact { 6.0 } else { 8.0 }))
        .children(add_srv_opt)
        .child(sign_in);
    let append_footer = |col: ui::Div| {
        col.children(enable_opt)
            .children(members)
            .child(actions_row)
    };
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
        let col = append_footer(cols.remove(footer_col));
        cols.insert(footer_col, col);
        return row_dir(dir)
            .w_full()
            .gap(px(8.0))
            .items_start()
            .children(cols);
    }

    append_footer(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(sections),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_workspace_group_box(
    state: &MobileAppState,
    workspaces: &[WsRowCache],
    new_cloud: Option<(SharedString, affine_store::AccountScope)>,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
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
    for (pos, &(idx, ref row_id, ref name, sync_status)) in workspaces.iter().enumerate() {
        let selected = idx == state.active_workspace_idx;
        let sync_label = locale_format::sync_status_label(locale, sync_status);
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .snapshot(ui::snap_id!("{row_id}"), Some("mobile.sheet.panel"))
            .relative()
            .h(px(44.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .justify_between()
            .gap(px(8.0))
            .overflow_hidden()
            .child(a11y_bounds_probe(row_id.clone(), a11y_bounds.clone()))
            .child(workspace_avatar(name, 32.0, 6.0, palette))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(name.clone()),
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
                    .children(selected.then(|| {
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent)
                    })),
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
    if let Some((btn_id, scope_clone)) = new_cloud {
        let mut new_cloud_btn = row_dir(dir)
            .id(btn_id.clone())
            .snapshot(ui::snap_id!("{btn_id}"), Some("mobile.sheet.panel"))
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
                    .size(px(14.0))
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
                    .child(Key::MobileShellNewCloudWorkspace.t(locale)),
            );
        if !workspaces.is_empty() {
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
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let live_err = state
        .cloud
        .add_server_error
        .clone()
        .or_else(|| state.cloud.validate_server_url_error(locale));

    let mut back_btn = row_dir(dir)
        .id("mobile.sheet.add_server.back_btn")
        .snapshot(
            ui::snap_id!("mobile.sheet.add_server.back_btn"),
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
                .size(px(15.0))
                .text_color(palette.accent),
        )
        .child(
            div()
                .text_size(px(14.0))
                .text_color(palette.accent)
                .child(Key::MobileShellBackLabel.t(locale)),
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
            placeholder: Key::MobileShellServerUrlPlaceholder.t(locale),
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
        Key::MobileShellServerAddAction.t(locale),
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

#[cfg(test)]
mod tests {
    use affine_client::{AccountAccess, Scope, WorkspaceSyncStatus};
    use affine_store::AccountScope;
    use affine_store::CanonicalOrigin;
    use ui_tokens::ThemeMode;

    use super::{CachedGroup, MobileSheet, MobileShellView, WorkspaceSelectorCache};
    use crate::{
        Locale, seed_showcase_state,
        state::{MobileAccountInfo, WorkspaceData, WorkspaceSummary},
    };

    #[test]
    fn workspace_selector_paints_colorful_avatars_and_account_icon() {
        use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.workspace_store[1].summary.name = "Design".into();
        state.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
        state.settle_animations(1_000.0);
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap()
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    let snapshot = window.frame_snapshot();
                    let image = window.render_to_image().unwrap();
                    let colors = ["ws-mobile-rust", "ws-personal"].map(|id| {
                        let row = snapshot.elements[&format!("mobile.sheet.ws.{id}")].bounds;
                        let x = (row.x + 12.0).round() as u32;
                        let y = (row.center_y() - 16.0).round() as u32;
                        let center = image.get_pixel(x + 16, y + 16).0;
                        assert_eq!(image.get_pixel(x, y), image.get_pixel(x - 1, y));
                        assert_ne!(center, image.get_pixel(x + 9, y + 9).0);
                        center
                    });
                    assert!(
                        colors[0]
                            .iter()
                            .zip(colors[1])
                            .any(|(a, b)| a.abs_diff(b) > 20)
                    );

                    let button = snapshot.elements["mobile.sheet.ws.sign_in_btn"].bounds;
                    let y = (button.center_y() - 10.0).round() as u32;
                    let left = (button.x + 10.0).ceil() as u32;
                    let center = (button.x + button.width * 0.5).floor() as u32;
                    let background = image.get_pixel(left, y).0;
                    let ink = |x, dy| {
                        image.get_pixel(x, y + dy).0[..3]
                            .iter()
                            .zip(background)
                            .any(|(a, b)| a.abs_diff(b) > 35)
                    };
                    assert!((left..center).any(|x| ink(x, 3) && ink(x, 17) && !ink(x, 10)));
                })
                .unwrap();
        });
    }

    #[test]
    fn workspace_selector_cache_invalidates_on_account_workspace_and_locale_changes() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let mut cache = WorkspaceSelectorCache::default();

        let first = cache.resolve(&state);
        assert_eq!(cache.builds, 1);
        let second = cache.resolve(&state);
        assert_eq!(cache.builds, 1);
        assert!(std::rc::Rc::ptr_eq(&first, &second));

        state.workspace_store[0].summary.name = "Renamed".into();
        state.workspace_store[0].sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
        cache.resolve(&state);
        assert_eq!(cache.builds, 2);

        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "u1".into(),
        };
        state.cloud.accounts.insert(
            scope.clone(),
            MobileAccountInfo {
                scope: scope.clone(),
                display_name: "Test".into(),
                email: "user@example.com".into(),
                server_id: "affine-cloud".into(),
                plan_label: "Free".into(),
                access: AccountAccess::Active,
            },
        );
        let groups = cache.resolve(&state);
        assert_eq!(cache.builds, 3);
        assert!(groups.iter().any(|g| matches!(
            g,
            CachedGroup::Account(_, _, access, _, _) if *access == AccountAccess::Active
        )));

        state.cloud.accounts.get_mut(&scope).unwrap().access = AccountAccess::ReauthRequired;
        let groups = cache.resolve(&state);
        assert_eq!(cache.builds, 4);
        assert!(groups.iter().any(|g| matches!(
            g,
            CachedGroup::Account(_, _, access, _, _) if *access == AccountAccess::ReauthRequired
        )));

        state.settings.locale = Locale::ZhHans;
        cache.resolve(&state);
        assert_eq!(cache.builds, 5);
    }

    #[test]
    fn workspace_selector_cache_invalidates_on_single_workspace_seal() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "u1".into(),
        };
        state.cloud.accounts.insert(
            scope.clone(),
            MobileAccountInfo {
                scope: scope.clone(),
                display_name: "Test".into(),
                email: "user@example.com".into(),
                server_id: "affine-cloud".into(),
                plan_label: "Free".into(),
                access: AccountAccess::Active,
            },
        );
        for (id, name) in [("ws-cloud-1", "Cloud One"), ("ws-cloud-2", "Cloud Two")] {
            state.workspace_store.push(WorkspaceData::empty(
                Scope::new("u1", "https://app.affine.pro", id),
                WorkspaceSummary {
                    id: id.into(),
                    name: name.into(),
                    doc_count: 0,
                    is_cloud: true,
                },
                Locale::En,
            ));
        }

        let mut cache = WorkspaceSelectorCache::default();
        let initial = cache.resolve(&state);
        assert_eq!(cache.builds, 1);
        assert!(initial.iter().any(|g| matches!(
            g,
            CachedGroup::Account(s, _, AccountAccess::Active, _, rows)
                if s == &scope
                    && rows.iter().any(|r| r.2.as_ref() == "Cloud One")
                    && rows.iter().any(|r| r.2.as_ref() == "Cloud Two")
        )));

        assert!(!state.cloud.auth_in_flight);
        state.revoke_access(&scope, Some("ws-cloud-1"), 10.0);
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Active);
        let after_revoke = cache.resolve(&state);
        assert_eq!(cache.builds, 2);
        assert!(after_revoke.iter().any(|g| matches!(
            g,
            CachedGroup::Account(s, _, AccountAccess::Active, _, rows)
                if s == &scope
                    && rows.iter().all(|r| r.2.as_ref() != "Cloud One")
                    && rows.iter().any(|r| r.2.as_ref() == "Cloud Two")
        )));

        // Direct auth-level single-workspace seal with empty shadow_sealed / unchanged workspace_store.
        let _ = state
            .cloud
            .auth
            .on_permission_revoked(&scope, Some("ws-cloud-2"));
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Active);
        let after_auth_seal = cache.resolve(&state);
        assert_eq!(cache.builds, 3);
        assert!(after_auth_seal.iter().any(|g| matches!(
            g,
            CachedGroup::Account(s, _, AccountAccess::Active, _, rows)
                if s == &scope && rows.is_empty()
        )));
    }
}
