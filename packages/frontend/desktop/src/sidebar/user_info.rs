//! Top-row user account avatar control and account menu (`0.27.5` `<UserInfo />`).

use affine_client::{auth::AccountAccess, remote::Quota};
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;

use super::{
    Popup, SidebarState, close_drawer,
    controls::{PopupTriggerBounds, dropdown, popup_panel, trigger_hit_area},
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    cloud::{DesktopCloudAccount, DesktopCloudState, unknown_user_avatar, user_avatar_circle},
    widgets::menu_item::{MENU_PADDING, MenuRowKind, menu_divider, menu_row},
};

/// The account of the avatar and whether its session expired.
pub(super) fn active_cloud_account(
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

/// Top-row `<UserInfo />` avatar button beside the workspace switcher (`0.27.5`).
pub(super) fn user_info_button(
    sidebar: &SidebarState,
    cloud: &DesktopCloudState,
    locale: Locale,
    palette: DesktopPalette,
    cx: &super::ShellRenderCx<'_>,
) -> impl IntoElement + use<> {
    let menu_open = matches!(sidebar.popup, Some(Popup::UserMenu));
    let trigger_bounds = menu_open.then(PopupTriggerBounds::default);
    let active = active_cloud_account(cloud);
    let expired = active.is_some_and(|(_, _, expired)| expired);
    let avatar = match active {
        Some((scope, account, _)) => {
            let name = account.display_name(scope);
            user_avatar_circle(cloud, scope, name, 20.0, palette).into_any_element()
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
            let avatar = user_avatar_circle(cloud, scope, &name, 28.0, palette);
            user_info_menu(
                scope.clone(),
                name,
                email,
                avatar,
                (quota, cloud.is_server_admin(scope)),
                locale,
                palette,
                trigger_bounds.clone(),
                cx,
            )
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
        .snapshot(
            ui::snap_id!("sidebar-user-info"),
            Some(ui::snap_id!("desktop.sidebar")),
        )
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
        .on_click(cx.listener(|this, _, window, cx| {
            this.cloud.notifications.close();
            // Read live account state at click time so retained sidebar closures never use a
            // stale email or expired flag.
            if let Some((scope, account, expired)) = active_cloud_account(&this.cloud) {
                let scope = scope.clone();
                if expired {
                    let email = account.email().unwrap_or_default().to_owned();
                    close_drawer(&mut this.state.sidebar, window);
                    this.open_cloud_sign_in(None, Some(scope), email, cx);
                } else {
                    let open = !matches!(this.state.sidebar.popup, Some(Popup::UserMenu));
                    this.state.sidebar.dismiss_popups();
                    this.state.sidebar.popup = open.then_some(Popup::UserMenu);
                    if open {
                        this.fetch_account_quota(scope.clone(), cx);
                        this.read_admin_viewer(scope, cx);
                    }
                    cx.notify();
                }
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
    avatar: ui::Div,
    (quota, admin): (Option<&Quota>, bool),
    locale: Locale,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &super::ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    let header = div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(6.0))
        .child(avatar)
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

    popup_panel(
        ("sidebar-user-menu", ui::snap_id!("sidebar-user-menu")),
        240.0,
        palette,
        trigger_bounds,
        cx,
    )
    .p(px(MENU_PADDING))
    .text_size(px(14.0))
    .line_height(px(22.0))
    .child(header)
    .children(quota.map(|quota| cloud_usage(quota, locale, palette)))
    .child(menu_divider(palette))
    .child(
        menu_row(
            "sidebar-user-settings",
            Key::DesktopMenuAccountSettings.t(locale),
            Some(ui_tokens::icons::ACCOUNT.svg.as_bytes()),
            MenuRowKind::Normal,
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
        menu_row(
            "sidebar-user-admin",
            Key::SettingsAdminTitle.t(locale),
            Some(ui_tokens::icons::ADMIN.svg.as_bytes()),
            MenuRowKind::Normal,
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
        menu_row(
            "sidebar-user-sign-out",
            Key::DesktopMenuSignOut.t(locale),
            Some(ui_tokens::icons::SIGN_OUT.svg.as_bytes()),
            MenuRowKind::Normal,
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
        .snapshot(ui::snap_id!("desktop.sidebar.cloud_usage"), None)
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

#[cfg(test)]
mod tests {
    use affine_client::remote::AccountProfile;
    use affine_store::CanonicalOrigin;
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use crate::workbench::DesktopShellView;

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
                        let panel = frame.elements["sidebar-user-menu"].bounds;
                        let settings = frame.elements["sidebar-user-settings"].bounds;
                        let admin = frame.elements["sidebar-user-admin"].bounds;
                        let sign_out = frame.elements["sidebar-user-sign-out"].bounds;
                        assert_eq!(settings.x - panel.x, 8.0);
                        assert_eq!(
                            (settings.height, admin.height, sign_out.height),
                            (30.0, 30.0, 30.0)
                        );
                        assert_eq!(admin.y - settings.bottom(), 0.0);
                        assert_eq!(sign_out.y - admin.bottom(), 0.0);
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

    struct TestImportPort;

    impl crate::sidebar::import_workspace::ImportWorkspacePort for TestImportPort {
        fn import_workspace(
            &self,
            _: &'static str,
            _: &ui::App,
        ) -> crate::sidebar::import_workspace::ImportWorkspaceFuture {
            Box::pin(std::future::ready(Ok(None)))
        }
    }

    #[test]
    fn signed_out_workspace_menu_follows_the_0275_rows_and_enables_cloud_from_the_active_row() {
        for (tag, theme, native, import) in [
            ("light-web", ThemeMode::Light, false, false),
            ("dark-web", ThemeMode::Dark, false, false),
            ("native-without-import", ThemeMode::Light, true, false),
            ("light-native", ThemeMode::Light, true, true),
            ("dark-native", ThemeMode::Dark, true, true),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_desktop_fonts(cx).unwrap();
                if import {
                    crate::sidebar::import_workspace::set_import_workspace_port(
                        cx,
                        std::rc::Rc::new(TestImportPort),
                    );
                }
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let state = DesktopAppState::seed_showcase(theme, "2026-12-14");
                        let mut view = DesktopShellView::new(state, cx);
                        view.cloud.native = native;
                        view
                    })
                })
                .unwrap()
            });
            let window = platform.windows().remove(0);
            window.request_frame();
            let frame = || {
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| window.frame_snapshot().clone())
                        .unwrap()
                })
            };
            let click = |id: &str| {
                let bounds = frame().elements[id].bounds;
                window.simulate_click(point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.center_y()),
                ));
                window.request_frame();
            };
            let active = app.update(|cx| {
                shell
                    .update(cx, |view, _, _| {
                        view.state.store.active_workspace().id.clone()
                    })
                    .unwrap()
            });
            click("desktop.sidebar.workspace_switcher");
            let snapshot = frame();
            let text = |id: &str| snapshot.elements.get(id).and_then(|el| el.text.clone());
            for (id, label) in [
                ("desktop.sidebar.cloud_sign_in", "Sign in to AFFiNE"),
                ("desktop.sidebar.enable_cloud", "Enable Cloud"),
                ("desktop.sidebar.create_workspace", "Create workspace"),
            ] {
                assert_eq!(text(id).as_deref(), Some(label), "{tag} {id}");
            }
            let add_server = text("desktop.sidebar.add_server");
            assert_eq!(
                add_server.as_deref(),
                native.then_some("Add Server"),
                "{tag}"
            );
            let row =
                snapshot.elements[format!("desktop.sidebar.workspace.{active}").as_str()].bounds;
            let button = snapshot.elements["desktop.sidebar.enable_cloud"].bounds;
            assert!(
                button.x >= row.x
                    && button.x + button.width <= row.x + row.width
                    && button.y >= row.y
                    && button.y + button.height <= row.y + row.height,
                "{tag}: the button sits inside the active row"
            );
            let import_row = snapshot.elements.get("desktop.sidebar.import_workspace");
            assert_eq!(import_row.is_some(), import, "{tag}");
            if let Some(row) = import_row {
                assert_eq!(row.text.as_deref(), Some("Import workspace"), "{tag}");
                let create = snapshot.elements["desktop.sidebar.create_workspace"].bounds;
                assert!(
                    row.bounds.y < create.y,
                    "{tag}: Import workspace comes first"
                );
            }
            if native {
                let server = snapshot.elements["desktop.sidebar.add_server"].bounds;
                let create = snapshot.elements["desktop.sidebar.create_workspace"].bounds;
                assert!(server.y < create.y, "{tag}: Add Server comes first");
            }
            if let Some(dir) = std::env::var_os("AFFINE_DESKTOP_SETTINGS_EVIDENCE") {
                app.update(|cx| {
                    shell
                        .update(cx, |_, window, _| {
                            let image = window.render_to_image().unwrap();
                            let name = format!("workspace-menu-{tag}.png");
                            image.save(std::path::Path::new(&dir).join(name)).unwrap();
                        })
                        .unwrap()
                });
            }
            click("desktop.sidebar.enable_cloud");
            app.update(|cx| {
                shell
                    .update(cx, |view, _, _| {
                        assert!(
                            matches!(
                                view.cloud.dialog,
                                Some(crate::cloud::CloudDialog::SignIn { .. })
                            ),
                            "{tag}: a signed-out move asks for a sign-in"
                        );
                        assert_eq!(view.state.store.active_workspace().id, active, "{tag}");
                        assert!(!view.state.sidebar.workspace_menu_open, "{tag}");
                    })
                    .unwrap()
            });
        }
    }
}
