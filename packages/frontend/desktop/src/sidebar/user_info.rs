//! Top-row user account avatar control and compact `0.27.5` workspace switcher menu.

use affine_client::{auth::AccountAccess, remote::Quota};
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;

use super::{
    Popup, SidebarState, close_drawer,
    controls::{PopupTriggerBounds, dropdown, popup_panel, trigger_hit_area, workspace_card},
    workspace_sync::WorkspaceCardSync,
};
use crate::{
    DesktopFlexExt, DesktopPalette, PLUS_ICON_SVG, SETTINGS_ICON_SVG,
    cloud::{
        DesktopCloudAccount, DesktopCloudState,
        workspace_avatar::{VisibleWorkspaceAvatars, WorkspaceAvatarRow},
    },
    doc_store::{DesktopDocStore, WorkspaceKind},
    settings_modal::WorkspaceAvatar,
    workbench::DesktopShellView,
};

fn unknown_user_avatar(palette: DesktopPalette) -> ui::Div {
    let fg = palette.text_muted;
    div()
        .size(px(20.0))
        .flex_shrink(0.0)
        .rounded(px(10.0))
        .bg(palette.bg_pill)
        .overflow_hidden()
        .relative()
        .child(
            div()
                .absolute()
                .left(px(6.5))
                .top(px(3.5))
                .size(px(7.0))
                .rounded(px(4.0))
                .bg(fg),
        )
        .child(
            div()
                .absolute()
                .left(px(3.0))
                .top(px(12.5))
                .w(px(14.0))
                .h(px(10.0))
                .rounded(px(7.0))
                .bg(fg),
        )
}

/// The account of the avatar and whether its session expired.
fn active_cloud_account(
    cloud: &DesktopCloudState,
) -> Option<(&AccountScope, &DesktopCloudAccount, bool)> {
    static NO_PROFILE: DesktopCloudAccount = DesktopCloudAccount {
        profile: None,
        workspaces: Vec::new(),
    };
    let scope = cloud.active_scope.as_ref()?;
    let expired = match cloud.access(scope) {
        AccountAccess::Active => false,
        AccountAccess::ReauthRequired => true,
        _ => return None,
    };
    let account = cloud.accounts.get(scope).unwrap_or(&NO_PROFILE);
    Some((scope, account, expired))
}

fn avatar_initial(label: &str) -> String {
    label
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "U".to_owned())
}

fn user_avatar_circle(initial: String, size: f32, palette: DesktopPalette) -> ui::Div {
    div()
        .size(px(size))
        .flex_shrink(0.0)
        .rounded(px(size / 2.0))
        .bg(palette.accent)
        .text_color(ui::white())
        .text_size(px((size * 0.5).clamp(10.0, 14.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(initial)
}

/// Top-row `<UserInfo />` avatar button beside the workspace switcher (`0.27.5`).
pub(super) fn user_info_button(
    sidebar: &SidebarState,
    cloud: &DesktopCloudState,
    locale: Locale,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let menu_open = matches!(sidebar.popup, Some(Popup::UserMenu));
    let trigger_bounds = menu_open.then(PopupTriggerBounds::default);
    let active = active_cloud_account(cloud);
    let expired = active.is_some_and(|(_, _, expired)| expired);
    let avatar = match active {
        Some((scope, account, _)) => {
            let name = account.display_name(scope);
            user_avatar_circle(avatar_initial(name), 20.0, palette).into_any_element()
        }
        None => unknown_user_avatar(palette).into_any_element(),
    };
    let signed_in_menu = active
        .filter(|_| menu_open && !expired)
        .map(|(scope, account, _)| {
            let name = account.display_name(scope).to_owned();
            let email = account.email().map(ToOwned::to_owned);
            let quota = cloud
                .account_security
                .get(scope)
                .and_then(|account| account.quota.as_ref());
            user_info_menu(
                scope.clone(),
                name,
                email,
                (quota, cloud.is_server_admin(scope)),
                locale,
                palette,
                trigger_bounds.clone(),
                cx,
            )
        });
    // An expired session keeps the account and signs in again with its email.
    let scope = active.map(|(scope, account, expired)| {
        let email = account.email().unwrap_or_default().to_owned();
        (scope.clone(), expired.then_some(email))
    });
    let expired_badge = div()
        .absolute()
        .right(px(3.0))
        .bottom(px(3.0))
        .size(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.bg_sidebar)
        .bg(palette.danger);

    div()
        .id("sidebar-user-info")
        .snapshot(ui::snap_id!("sidebar-user-info"), Some("desktop.sidebar"))
        .w(px(28.0))
        .h(px(28.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .flex()
        .items_center()
        .justify_center()
        .when_some(trigger_bounds, |el, bounds| {
            el.relative().child(trigger_hit_area(bounds))
        })
        .child(avatar)
        .when(expired, |el| {
            let notice = Key::CollabSurfacesSessionExpiredNotice.t(locale);
            el.relative().child(expired_badge).snapshot_text(notice)
        })
        .when_some(signed_in_menu, |el, menu| el.child(dropdown(menu)))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.cloud.notifications.close();
            if let Some((scope, Some(email))) = &scope {
                close_drawer(&mut this.state.sidebar, window);
                this.open_cloud_sign_in(None, Some(scope.clone()), email.clone(), cx);
            } else if let Some((scope, None)) = &scope {
                let open = !matches!(this.state.sidebar.popup, Some(Popup::UserMenu));
                this.state.sidebar.dismiss_popups();
                this.state.sidebar.popup = open.then_some(Popup::UserMenu);
                if open {
                    this.fetch_account_quota(scope.clone(), cx);
                    this.read_admin_viewer(scope.clone(), cx);
                }
                cx.notify();
            } else {
                close_drawer(&mut this.state.sidebar, window);
                this.open_cloud_sign_in(None, None, String::new(), cx);
            }
        }))
}

#[allow(clippy::too_many_arguments)]
fn user_info_menu(
    scope: AccountScope,
    name: String,
    email: Option<String>,
    (quota, admin): (Option<&Quota>, bool),
    locale: Locale,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    let initial = avatar_initial(&name);
    let header = div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(6.0))
        .child(user_avatar_circle(initial, 28.0, palette))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(name),
                )
                .when_some(email, |el, email| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(email),
                    )
                }),
        );

    popup_panel("sidebar-user-menu", 240.0, palette, trigger_bounds, cx)
        .p(px(6.0))
        .gap(px(2.0))
        .child(header)
        .children(quota.map(|quota| cloud_usage(quota, locale, palette)))
        .child(div().h(px(1.0)).w_full().my(px(4.0)).bg(palette.border))
        .child(
            menu_action_row(
                "sidebar-user-settings",
                ui_tokens::icons::ACCOUNT.svg.as_bytes(),
                Key::DesktopMenuAccountSettings.t(locale),
                palette.text_secondary,
                palette.text_primary,
                false,
                palette,
            )
            .snapshot(ui::snap_id!("sidebar-user-settings"), None)
            .snapshot_text(Key::DesktopMenuAccountSettings.t(locale))
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_account_settings(window, cx);
            })),
        )
        .children(admin.then(|| {
            menu_action_row(
                "sidebar-user-admin",
                ui_tokens::icons::ADMIN.svg.as_bytes(),
                Key::SettingsAdminTitle.t(locale),
                palette.text_secondary,
                palette.text_primary,
                false,
                palette,
            )
            .snapshot(ui::snap_id!("sidebar-user-admin"), None)
            .snapshot_text(Key::SettingsAdminTitle.t(locale))
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_admin_panel(cx);
            }))
        }))
        .child(
            menu_action_row(
                "sidebar-user-sign-out",
                ui_tokens::icons::SIGN_OUT.svg.as_bytes(),
                Key::DesktopMenuSignOut.t(locale),
                palette.text_secondary,
                palette.text_primary,
                false,
                palette,
            )
            .snapshot(ui::snap_id!("sidebar-user-sign-out"), None)
            .snapshot_text(Key::DesktopMenuSignOut.t(locale))
            .on_click(cx.listener(move |this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.sign_out_cloud(scope.clone(), None, cx);
            })),
        )
}

fn cloud_usage(quota: &Quota, locale: Locale, palette: DesktopPalette) -> ui::Div {
    let format = |bytes: u64| {
        let mut size = bytes as f64;
        for unit in ["B", "KB", "MB", "GB"] {
            if size < 1024.0 {
                return format!("{size:.1} {unit}");
            }
            size /= 1024.0;
        }
        format!("{size:.1} TB")
    };
    let used = format(quota.storage_used_bytes);
    let limit = quota.storage_limit_bytes.filter(|limit| *limit != 0);
    let title = Key::DesktopMenuCloudUsage.t(locale);
    let summary = limit.map_or_else(
        || used.clone(),
        |limit| format!("{used} / {}", format(limit)),
    );
    div()
        .snapshot("desktop.sidebar.cloud_usage", None)
        .snapshot_text(summary.clone())
        .px(px(8.0))
        .py(px(6.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .child(title)
        .child(summary)
        .children(limit.map(|limit| {
            let ratio = (quota.storage_used_bytes as f64 / limit as f64).min(1.0) as f32;
            div()
                .h(px(4.0))
                .w_full()
                .rounded(px(2.0))
                .bg(palette.bg_pill)
                .child(
                    div()
                        .h_full()
                        .w(ui::relative(ratio))
                        .rounded(px(2.0))
                        .bg(palette.accent),
                )
        }))
}

fn server_header(
    icon: &'static [u8],
    title: impl Into<ui::SharedString>,
    subtitle: Option<ui::SharedString>,
    palette: DesktopPalette,
) -> ui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(6.0))
        .py(px(4.0))
        .flex_shrink(0.0)
        .child(
            div()
                .size(px(26.0))
                .flex_shrink(0.0)
                .rounded(px(5.0))
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(icon)
                        .size(px(15.0))
                        .text_color(palette.text_primary),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(title.into()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(sub),
                    )
                }),
        )
}

fn menu_action_row(
    id: &'static str,
    icon: &'static [u8],
    label: &'static str,
    icon_color: ui::Hsla,
    label_color: ui::Hsla,
    disabled: bool,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.0))
        .w_full()
        .h(px(32.0))
        .flex_shrink(0.0)
        .px(px(8.0))
        .rounded(px(4.0))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .when(disabled, |el| el.opacity(0.5))
        .child(
            svg()
                .data(icon)
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(icon_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(label_color)
                .child(label),
        )
}

fn workspace_row_controls(
    settings_id: ui::ElementId,
    selected: bool,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> ui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .flex_shrink(0.0)
        .when(selected, |el| {
            el.child(
                div()
                    .id(settings_id)
                    .size(px(24.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .data(SETTINGS_ICON_SVG)
                            .size(px(14.0))
                            .text_color(palette.text_secondary),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.state.sidebar.dismiss_popups();
                        this.open_settings(window, cx);
                    })),
            )
            .child(
                svg()
                    .data(ui_tokens::icons::DONE.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.accent),
            )
        })
}

pub(super) fn workspace_list(
    store: &DesktopDocStore,
    cloud: &DesktopCloudState,
    (locale, theme): (Locale, ui_tokens::ThemeMode),
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let mut list = popup_panel(
        "desktop.sidebar.workspace_menu",
        300.0,
        palette,
        trigger_bounds,
        cx,
    )
    .p(px(8.0))
    .gap(px(2.0));
    list.style().max_size.height = Some(px(420.0).into());
    list.style().overflow.y = Some(ui::Overflow::Scroll);
    let visible_avatars = VisibleWorkspaceAvatars::default();

    let mut has_cloud_section = false;
    let mut previous_server = None;
    for (scope, account) in &cloud.accounts {
        if !matches!(
            cloud.access(scope),
            AccountAccess::Active | AccountAccess::ReauthRequired
        ) {
            continue;
        }
        let mut workspaces = account
            .workspaces
            .iter()
            .filter(|workspace| {
                cloud
                    .workspace_access
                    .get(&(scope.clone(), workspace.id.clone()))
                    != Some(&AccountAccess::Sealed)
            })
            .peekable();
        if workspaces.peek().is_none() {
            continue;
        }
        has_cloud_section = true;
        if previous_server != Some(&scope.origin) {
            let official = cloud
                .servers
                .iter()
                .find(|entry| entry.base_url == scope.origin.as_str())
                .is_some_and(|entry| !entry.is_self_hosted);
            let (icon, heading) = if official {
                (ui_tokens::icons::CLOUD_WORKSPACE, "AFFiNE Cloud".to_owned())
            } else {
                (ui_tokens::icons::SELFHOST, scope.origin.to_string())
            };
            let subtitle = if cloud.access(scope) == AccountAccess::ReauthRequired {
                Some(Key::CollabSurfacesSessionExpiredNotice.t(locale).into())
            } else {
                account.email().map(|email| email.to_owned().into())
            };
            list = list.child(server_header(
                icon.svg.as_bytes(),
                heading,
                subtitle,
                palette,
            ));
            previous_server = Some(&scope.origin);
        } else if cloud
            .accounts
            .keys()
            .filter(|candidate| candidate.origin == scope.origin)
            .count()
            > 1
        {
            let label = account.email().unwrap_or(&scope.user_id);
            list = list.child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(label.to_owned()),
            );
        }
        for workspace in workspaces {
            let image = cloud.catalog_workspace_avatar_image(store, scope, workspace);
            let scope = scope.clone();
            let id = workspace.id.clone();
            let name = workspace.name.clone();
            let selected = cloud
                .binding
                .as_ref()
                .is_some_and(|binding| binding.scope == scope && binding.remote_id == id);
            let needs_avatar = image.is_none();
            let key = ui::hash(&(&scope, &id));
            list = list.child(
                workspace_card(
                    ui::ElementId::NamedInteger("cloud-workspace".into(), key),
                    &name,
                    WorkspaceAvatar::new(&name, image),
                    WorkspaceCardSync::for_replica(cloud, &scope, &id, None, (locale, theme)),
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.sidebar.cloud_workspace.{}", key),
                    Some("desktop.sidebar.workspace_menu"),
                )
                .flex_shrink(0.0)
                .when(needs_avatar, |row| {
                    row.relative().child(visible_avatars.probe(
                        WorkspaceAvatarRow::Cloud(scope.clone(), id.clone()),
                        cx.weak_entity(),
                    ))
                })
                .child(workspace_row_controls(
                    ("ws-cloud-settings", key).into(),
                    selected,
                    palette,
                    cx,
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !selected {
                        this.select_cloud_workspace(scope.clone(), id.clone(), name.clone(), cx);
                    }
                    close_drawer(&mut this.state.sidebar, window);
                    cx.notify();
                })),
            );
        }
    }

    if !has_cloud_section && cloud.active_scope.is_none() {
        list = list
            .child(server_header(
                ui_tokens::icons::CLOUD_WORKSPACE.svg.as_bytes(),
                "AFFiNE Cloud",
                Some(Key::ShellUserInfoNotSignedIn.t(locale).into()),
                palette,
            ))
            .child(
                menu_action_row(
                    "desktop.sidebar.cloud_sign_in",
                    ui_tokens::icons::ACCOUNT.svg.as_bytes(),
                    Key::ShellWorkbenchSignIn.t(locale),
                    palette.text_primary,
                    palette.text_primary,
                    cloud.busy,
                    palette,
                )
                .snapshot(
                    "desktop.sidebar.cloud_sign_in",
                    Some("desktop.sidebar.workspace_menu"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    close_drawer(&mut this.state.sidebar, window);
                    this.open_cloud_sign_in(None, None, String::new(), cx);
                })),
            );
    }

    if has_cloud_section || cloud.active_scope.is_none() {
        list = list.child(div().h(px(1.0)).w_full().my(px(4.0)).bg(palette.border));
    }
    list = list.child(server_header(
        ui_tokens::icons::LOCAL_WORKSPACE.svg.as_bytes(),
        Key::ShellWorkbenchLocalWorkspaces.t(locale),
        None,
        palette,
    ));

    for (index, workspace) in store
        .workspaces
        .iter()
        .enumerate()
        .filter(|(_, workspace)| workspace.kind == WorkspaceKind::Local)
    {
        let selected = store.active_workspace_idx == index;
        let image = cloud.workspace_avatar_image(store, None, &workspace.id);
        let key = ui::hash(&workspace.id);
        list = list.child(
            workspace_card(
                (ui::SharedString::from(workspace.id.clone()), 0usize).into(),
                &workspace.name,
                WorkspaceAvatar::new(&workspace.name, image),
                None,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.workspace.{}", workspace.id),
                Some("desktop.sidebar.workspace_menu"),
            )
            .flex_shrink(0.0)
            .when(!selected, |row| {
                row.relative().child(visible_avatars.probe(
                    WorkspaceAvatarRow::Local(index, workspace.id.clone()),
                    cx.weak_entity(),
                ))
            })
            .child(workspace_row_controls(
                ("ws-local-settings", key).into(),
                selected,
                palette,
                cx,
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !selected {
                    this.select_local_workspace(index, false, cx);
                }
                close_drawer(&mut this.state.sidebar, window);
                cx.notify();
            })),
        );
    }

    let show_enable_cloud =
        store.active_workspace().kind == WorkspaceKind::Local && !store.is_readonly_sqlite();
    let show_add_account = has_cloud_section || cloud.active_scope.is_some();

    let footer = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pt(px(4.0))
        .mt(px(4.0))
        .border_t_1()
        .border_color(palette.border)
        .children(show_enable_cloud.then(|| {
            menu_action_row(
                "desktop.sidebar.enable_cloud",
                ui_tokens::icons::PUBLISH.svg.as_bytes(),
                Key::ShellWorkbenchEnableCloud.t(locale),
                palette.accent,
                palette.accent,
                cloud.busy,
                palette,
            )
            .snapshot(
                "desktop.sidebar.enable_cloud",
                Some("desktop.sidebar.workspace_menu"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_enable_cloud(cx);
            }))
        }))
        .children(show_add_account.then(|| {
            menu_action_row(
                "desktop.sidebar.cloud_sign_in",
                ui_tokens::icons::ACCOUNT.svg.as_bytes(),
                Key::ShellWorkbenchAddAccount.t(locale),
                palette.text_secondary,
                palette.text_primary,
                cloud.busy,
                palette,
            )
            .snapshot(
                "desktop.sidebar.cloud_sign_in",
                Some("desktop.sidebar.workspace_menu"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_cloud_sign_in(None, None, String::new(), cx);
            }))
        }))
        .child(
            menu_action_row(
                "desktop.sidebar.create_workspace",
                PLUS_ICON_SVG,
                Key::ShellWorkbenchNewWorkspace.t(locale),
                palette.text_secondary,
                palette.text_primary,
                false,
                palette,
            )
            .snapshot(
                "desktop.sidebar.create_workspace",
                Some("desktop.sidebar.workspace_menu"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let index = this
                    .state
                    .store
                    .append_local_workspace("Local Workspace".to_owned());
                this.select_local_workspace(index, true, cx);
                close_drawer(&mut this.state.sidebar, window);
                cx.notify();
            })),
        )
        .children(cloud.native.then(|| {
            menu_action_row(
                "desktop.sidebar.add_server",
                PLUS_ICON_SVG,
                Key::ShellWorkbenchAddServer.t(locale),
                palette.text_secondary,
                palette.text_primary,
                cloud.busy,
                palette,
            )
            .snapshot(
                "desktop.sidebar.add_server",
                Some("desktop.sidebar.workspace_menu"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.cloud.dialog = Some(crate::cloud::CloudDialog::AddServer);
                this.cloud.error = None;
                cx.notify();
            }))
        }));
    list.child(footer)
}

#[cfg(test)]
mod tests {
    use affine_client::remote::AccountProfile;
    use affine_store::CanonicalOrigin;
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, register_desktop_fonts};

    #[test]
    fn avatar_menu_localizes_actions_and_opens_account_settings() {
        for (tag, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let state = DesktopAppState::seed_showcase(theme, "2026-12-04");
                            let mut view = DesktopShellView::new(state, cx);
                            let scope = AccountScope {
                                origin: CanonicalOrigin::parse("https://example.com").unwrap(),
                                user_id: "lin".into(),
                            };
                            view.cloud.active_scope = Some(scope.clone());
                            view.cloud
                                .access
                                .insert(scope.clone(), AccountAccess::Active);
                            view.cloud.session_epochs.insert(scope.clone(), 1);
                            view.cloud.admin_viewers.insert(scope.clone(), (1, true));
                            view.cloud.accounts.entry(scope).or_default().profile =
                                Some(AccountProfile {
                                    id: "lin".into(),
                                    name: Some("Lin".into()),
                                    email: Some("lin@example.com".into()),
                                    avatar_url: None,
                                });
                            view
                        })
                    },
                )
                .unwrap()
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            let click = |id| {
                let position = app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            let bounds = window.frame_snapshot().elements[id].bounds;
                            point(px(bounds.x + bounds.width / 2.0), px(bounds.center_y()))
                        })
                        .unwrap()
                });
                window.simulate_click(position);
                window.request_frame();
            };
            click("sidebar-user-info");
            app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        for (id, label) in [
                            ("sidebar-user-settings", "Account Settings"),
                            ("sidebar-user-admin", "Admin Panel"),
                            ("sidebar-user-sign-out", "Sign out"),
                        ] {
                            assert_eq!(frame.elements[id].text.as_deref(), Some(label));
                        }
                        if let Some(dir) = std::env::var_os("AFFINE_DESKTOP_SETTINGS_EVIDENCE") {
                            window
                                .render_to_image()
                                .unwrap()
                                .save(
                                    std::path::Path::new(&dir)
                                        .join(format!("account-menu-{tag}.png")),
                                )
                                .unwrap();
                        }
                    })
                    .unwrap();
            });
            click("sidebar-user-settings");
            app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        assert!(
                            window
                                .frame_snapshot()
                                .elements
                                .contains_key("desktop.settings.account.title")
                        );
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn an_expired_session_keeps_the_account_and_signs_in_again_with_its_email() {
        for (tag, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://example.com").unwrap(),
                user_id: "lin".into(),
            };
            let shell = app.update(|cx| {
                register_desktop_fonts(cx).unwrap();
                let scope = scope.clone();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(theme, "2026-12-09");
                        let mut view = DesktopShellView::new(state, cx);
                        view.cloud.active_scope = Some(scope.clone());
                        (view.cloud.access).insert(scope.clone(), AccountAccess::ReauthRequired);
                        view.cloud.accounts.entry(scope).or_default().profile =
                            Some(AccountProfile {
                                id: "lin".into(),
                                name: Some("Lin".into()),
                                email: Some("lin@example.com".into()),
                                avatar_url: None,
                            });
                        view
                    })
                })
                .unwrap()
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            let notice = Key::CollabSurfacesSessionExpiredNotice.t(Locale::En);
            let position = app.update(|cx| {
                shell
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let button = &frame.elements["sidebar-user-info"];
                        assert_eq!(button.text.as_deref(), Some(notice), "{tag}");
                        if let Some(dir) = std::env::var_os("AFFINE_DESKTOP_SETTINGS_EVIDENCE") {
                            let path = std::path::Path::new(&dir);
                            let image = window.render_to_image().unwrap();
                            image
                                .save(path.join(format!("expired-avatar-{tag}.png")))
                                .unwrap();
                        }
                        let bounds = button.bounds;
                        point(px(bounds.x + bounds.width / 2.0), px(bounds.center_y()))
                    })
                    .unwrap()
            });
            window.simulate_click(position);
            window.request_frame();
            app.update(|cx| {
                shell
                    .update(cx, |view, _, _| {
                        let Some(crate::cloud::CloudDialog::SignIn {
                            email,
                            required_scope,
                            ..
                        }) = &view.cloud.dialog
                        else {
                            panic!("no sign-in dialog ({tag})");
                        };
                        assert_eq!(email, "lin@example.com");
                        assert_eq!(required_scope.as_ref(), Some(&scope));
                    })
                    .unwrap();
            });
        }
    }
}
