//! Workspace switcher popover (`0.27.5` `UserWithWorkspaceList` + `AFFiNEWorkspaceList`).

use affine_client::auth::AccountAccess;
use affine_i18n::Key;
use ui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;

use super::{
    close_drawer,
    controls::{PopupTriggerBounds, popup_panel, workspace_card},
    workspace_sync::WorkspaceCardSync,
};
use crate::{
    DesktopFlexExt, DesktopPalette, PLUS_ICON_SVG, SETTINGS_ICON_SVG,
    cloud::{
        DesktopCloudState,
        workspace_avatar::{VisibleWorkspaceAvatars, WorkspaceAvatarRow},
    },
    doc_store::{DesktopDocStore, WorkspaceKind},
    settings_modal::WorkspaceAvatar,
};

const MAX_MENU_HEIGHT: f32 = 800.0;
const VIEWPORT_HEIGHT_RESERVE: f32 = 200.0;
const MIN_MENU_HEIGHT: f32 = 160.0;

/// JS `0.27.5` `workspace-selector/index.tsx`: `maxHeight: min(800px, calc(100vh - 200px))`,
/// guarded against very short viewports so the popover still fits in the window.
fn workspace_menu_max_height(viewport_height: f32) -> f32 {
    let available = (viewport_height - 16.0).max(0.0);
    (viewport_height - VIEWPORT_HEIGHT_RESERVE)
        .clamp(MIN_MENU_HEIGHT, MAX_MENU_HEIGHT)
        .min(available)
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
        .px(px(8.0))
        .mb(px(6.0))
        .flex_shrink(0.0)
        .child(
            div()
                .size(px(30.0))
                .flex_shrink(0.0)
                .rounded(px(4.0))
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(icon)
                        .size(px(18.0))
                        .text_color(palette.icon_primary),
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
                        .text_size(px(ui_tokens::TYPOGRAPHY.font_xs_px))
                        .line_height(px(20.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(title.into()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(ui_tokens::TYPOGRAPHY.font_xs_px))
                            .line_height(px(20.0))
                            .text_color(palette.text_secondary)
                            .child(sub),
                    )
                }),
        )
}

/// Footer / list action row matching `0.27.5` `AddWorkspace` (`ItemContainer`), keeping `4px`
/// concentric corner radius per `desktop/AGENTS.md`.
#[allow(clippy::too_many_arguments)]
pub(super) fn menu_action_row(
    id: &'static str,
    icon: &'static [u8],
    label: &'static str,
    icon_color: ui::Hsla,
    label_color: ui::Hsla,
    disabled: bool,
    direction: ui::Direction,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(12.0))
        .w_full()
        .h(px(36.0))
        .flex_shrink(0.0)
        .ps(px(11.0), direction)
        .pe(px(16.0), direction)
        .rounded(px(4.0))
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .when(disabled, |el| el.opacity(0.5))
        .child(
            svg()
                .data(icon)
                .size(px(24.0))
                .flex_shrink(0.0)
                .text_color(icon_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(ui_tokens::TYPOGRAPHY.font_sm_px))
                .line_height(px(22.0))
                .text_color(label_color)
                .child(label),
        )
}

/// The `Enable Cloud` button of the active local workspace row (`0.27.5` `WorkspaceCard`),
/// keeping `4px` concentric corner radius per `desktop/AGENTS.md`.
fn enable_cloud_button(
    busy: bool,
    locale: Locale,
    palette: DesktopPalette,
    cx: &super::ShellRenderCx<'_>,
) -> Stateful<ui::Div> {
    let label = Key::ShellWorkbenchEnableCloudCard.t(locale);
    div()
        .id("desktop.sidebar.enable_cloud")
        .snapshot(
            ui::snap_id!("desktop.sidebar.enable_cloud"),
            Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
        )
        .snapshot_text(label)
        .flex()
        .items_center()
        .flex_shrink(0.0)
        .h(px(28.0))
        .px(px(12.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_size(px(12.0))
        .text_color(palette.text_primary)
        .child(label)
        .when(busy, |el| el.opacity(0.5))
        .when(!busy, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(palette.hover_color))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            // A press on the disabled button must not reach the row or close the menu.
            cx.stop_propagation();
            if busy {
                return;
            }
            close_drawer(&mut this.state.sidebar, window);
            this.open_enable_cloud(cx);
        }))
}

fn workspace_row_controls(
    settings_id: ui::ElementId,
    (selected, enable_cloud): (bool, Option<Stateful<ui::Div>>),
    palette: DesktopPalette,
    cx: &super::ShellRenderCx<'_>,
) -> ui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .flex_shrink(0.0)
        .children(enable_cloud)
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

#[allow(clippy::too_many_arguments)]
pub(super) fn workspace_list(
    store: &DesktopDocStore,
    cloud: &DesktopCloudState,
    (locale, theme): (Locale, ui_tokens::ThemeMode),
    direction: ui::Direction,
    viewport_height: f32,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &super::ShellRenderCx<'_>,
) -> impl IntoElement + use<> {
    let mut panel = popup_panel(
        (
            "desktop.sidebar.workspace_menu",
            ui::snap_id!("desktop.sidebar.workspace_menu"),
        ),
        300.0,
        palette,
        trigger_bounds,
        cx,
    )
    .p(px(0.0))
    .overflow_hidden();
    panel.style().max_size.height = Some(px(workspace_menu_max_height(viewport_height)).into());

    let mut scroll = div()
        .id("desktop.sidebar.workspace_menu.scroll")
        .snapshot(
            ui::snap_id!("desktop.sidebar.workspace_menu.scroll"),
            Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
        )
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .pt(px(10.0))
        .px(px(8.0))
        .gap(px(2.0));
    scroll.style().overflow.y = Some(ui::Overflow::Scroll);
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
            scroll = scroll.child(server_header(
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
            scroll = scroll.child(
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
            scroll = scroll.child(
                workspace_card(
                    ui::ElementId::NamedInteger("cloud-workspace".into(), key),
                    &name,
                    WorkspaceAvatar::new(&name, image),
                    WorkspaceCardSync::for_replica(cloud, &scope, &id, None, (locale, theme)),
                    palette,
                )
                .h(px(36.0))
                .px(px(12.0))
                .gap(px(12.0))
                .snapshot(
                    ui::snap_id!("desktop.sidebar.cloud_workspace.{}", key),
                    Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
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
                    (selected, None),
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
        scroll = scroll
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
                    Key::CloudSignInSignInTitle.t(locale),
                    palette.icon_primary,
                    palette.text_primary,
                    cloud.busy,
                    direction,
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.sidebar.cloud_sign_in"),
                    Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
                )
                .snapshot_text(Key::CloudSignInSignInTitle.t(locale))
                .on_click(cx.listener(|this, _, window, cx| {
                    close_drawer(&mut this.state.sidebar, window);
                    this.open_cloud_sign_in(None, None, String::new(), cx);
                })),
            );
    }

    if has_cloud_section || cloud.active_scope.is_none() {
        scroll = scroll.child(
            div()
                .h(px(1.0))
                .w_full()
                .mt(px(8.0))
                .mb(px(12.0))
                .flex_shrink(0.0)
                .bg(palette.border),
        );
    }
    scroll = scroll.child(server_header(
        ui_tokens::icons::LOCAL_WORKSPACE.svg.as_bytes(),
        Key::ShellWorkbenchLocalWorkspaces.t(locale),
        None,
        palette,
    ));

    // `0.27.5` shows `Enable Cloud` on hover in every local row. The shell shows it only in the
    // row of the active local workspace, because `open_enable_cloud` moves that workspace.
    let can_enable_cloud = store.can_enable_cloud();
    for (index, workspace) in store
        .workspaces
        .iter()
        .enumerate()
        .filter(|(_, workspace)| workspace.kind == WorkspaceKind::Local)
    {
        let selected = store.active_workspace_idx == index;
        let image = cloud.workspace_avatar_image(store, None, &workspace.id);
        let key = ui::hash(&workspace.id);
        scroll = scroll.child(
            workspace_card(
                (ui::SharedString::from(workspace.id.clone()), 0usize).into(),
                &workspace.name,
                WorkspaceAvatar::new(&workspace.name, image),
                None,
                palette,
            )
            .h(px(36.0))
            .px(px(12.0))
            .gap(px(12.0))
            .snapshot(
                ui::snap_id!("desktop.sidebar.workspace.{}", workspace.id),
                Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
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
                (
                    selected,
                    (selected && can_enable_cloud)
                        .then(|| enable_cloud_button(cloud.busy, locale, palette, cx)),
                ),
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

    // `0.27.5` (`workspace-list/index.tsx` + `add-server/index.tsx`): `Add Server` (with its
    // inset top divider) and the trailing full-width divider live at the bottom of the scroll
    // viewport; the pinned footer holds only workspace-creation actions (`Import` / `Create`).
    if cloud.native {
        scroll = scroll
            .child(
                div()
                    .px(px(12.0))
                    .my(px(4.0))
                    .flex_shrink(0.0)
                    .child(div().h(px(1.0)).w_full().bg(palette.border)),
            )
            .child(
                menu_action_row(
                    "desktop.sidebar.add_server",
                    PLUS_ICON_SVG,
                    Key::ShellWorkbenchAddServer.t(locale),
                    palette.icon_secondary,
                    palette.text_secondary,
                    cloud.busy,
                    direction,
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.sidebar.add_server"),
                    Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
                )
                .snapshot_text(Key::ShellWorkbenchAddServer.t(locale))
                .on_click(cx.listener(|this, _, window, cx| {
                    close_drawer(&mut this.state.sidebar, window);
                    this.cloud.dialog = Some(crate::cloud::CloudDialog::AddServer);
                    this.cloud.error = None;
                    cx.notify();
                })),
            );
    }
    scroll = scroll.child(
        div()
            .h(px(1.0))
            .w_full()
            .my(px(4.0))
            .flex_shrink(0.0)
            .bg(palette.border),
    );

    let show_add_account = has_cloud_section || cloud.active_scope.is_some();

    let footer = div()
        .snapshot(
            ui::snap_id!("desktop.sidebar.workspace_menu.footer"),
            Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
        )
        .flex()
        .flex_col()
        .flex_shrink(0.0)
        .gap(px(2.0))
        .px(px(8.0))
        .pb(px(10.0))
        .children(show_add_account.then(|| {
            menu_action_row(
                "desktop.sidebar.cloud_sign_in",
                ui_tokens::icons::ACCOUNT.svg.as_bytes(),
                Key::ShellWorkbenchAddAccount.t(locale),
                palette.icon_secondary,
                palette.text_secondary,
                cloud.busy,
                direction,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.cloud_sign_in"),
                Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
            )
            .snapshot_text(Key::ShellWorkbenchAddAccount.t(locale))
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_cloud_sign_in(None, None, String::new(), cx);
            }))
        }))
        .children(super::import_workspace::menu_row(
            locale, direction, palette, cx,
        ))
        .child(
            menu_action_row(
                "desktop.sidebar.create_workspace",
                PLUS_ICON_SVG,
                Key::ShellWorkbenchCreateWorkspace.t(locale),
                palette.icon_secondary,
                palette.text_secondary,
                false,
                direction,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.create_workspace"),
                Some(ui::snap_id!("desktop.sidebar.workspace_menu")),
            )
            .snapshot_text(Key::ShellWorkbenchCreateWorkspace.t(locale))
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_create_workspace(cx);
            })),
        );
    panel.child(scroll).child(footer)
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, DesktopWorkspace, register_desktop_fonts, workbench::DesktopShellView,
    };

    #[test]
    fn workspace_menu_uses_0275_zero_panel_padding_split_scroll_and_viewport_max_height() {
        assert_eq!(workspace_menu_max_height(800.0), 600.0);
        assert_eq!(workspace_menu_max_height(1200.0), 800.0);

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
                        let mut state =
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-14");
                        // Add enough local workspaces to exceed 600px and hit maxHeight.
                        for idx in 0..20 {
                            state.store.workspaces.push(DesktopWorkspace {
                                id: format!("ws-extra-{idx}"),
                                name: format!("Workspace {idx}"),
                                kind: WorkspaceKind::Local,
                            });
                        }
                        DesktopShellView::new(state, cx)
                    })
                },
            )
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
        let switcher = frame().elements["desktop.sidebar.workspace_switcher"].bounds;
        window.simulate_click(point(
            px(switcher.x + switcher.width / 2.0),
            px(switcher.center_y()),
        ));
        window.request_frame();

        let snap = frame();
        let panel = snap.elements["desktop.sidebar.workspace_menu"].bounds;
        let scroll = snap.elements["desktop.sidebar.workspace_menu.scroll"].bounds;
        let footer = snap.elements["desktop.sidebar.workspace_menu.footer"].bounds;
        let create = snap.elements["desktop.sidebar.create_workspace"].bounds;

        assert_eq!(panel.width, 300.0);
        // `padding: 0` on outer panel; scroll starts flush at panel top/left/right.
        assert_eq!((scroll.x - panel.x, scroll.y - panel.y), (0.0, 0.0));
        assert_eq!(scroll.width, panel.width);
        // Footer sits pinned at the bottom of the panel with `pb(10)` and `px(8)`.
        assert_eq!(footer.x, panel.x);
        assert_eq!(footer.width, panel.width);
        assert_eq!(footer.bottom(), panel.bottom());
        assert_eq!(create.x - panel.x, 8.0);
        assert_eq!(panel.bottom() - create.bottom(), 10.0);
        assert_eq!(create.height, 36.0);
        // `Add Server` lives inside the scrollable workspace list, so the pinned footer holds
        // only the workspace-creation rows (`Import` / `Create`).
        assert_eq!(footer.height, 46.0);
        let sidebar = snap.elements["desktop.sidebar"].bounds;
        // `maxHeight: min(800, 100vh - 200)` using the sidebar content viewport height.
        let expected_h = workspace_menu_max_height(sidebar.height);
        assert!(
            (panel.height - expected_h).abs() <= 1.0,
            "expected panel height {expected_h}px (sidebar.height={}), got {panel:?}",
            sidebar.height
        );
    }

    #[test]
    fn workspace_menu_action_row_mirrors_asymmetric_padding_in_rtl() {
        let palette = crate::palette_for(ThemeMode::Light);
        let mut ltr = menu_action_row(
            "row.ltr",
            PLUS_ICON_SVG,
            "Create",
            palette.icon_secondary,
            palette.text_secondary,
            false,
            ui::Direction::Ltr,
            palette,
        );
        let mut rtl = menu_action_row(
            "row.rtl",
            PLUS_ICON_SVG,
            "Create",
            palette.icon_secondary,
            palette.text_secondary,
            false,
            ui::Direction::Rtl,
            palette,
        );
        assert_eq!(ltr.style().padding.left, Some(px(11.0).into()));
        assert_eq!(ltr.style().padding.right, Some(px(16.0).into()));
        assert_eq!(rtl.style().padding.right, Some(px(11.0).into()));
        assert_eq!(rtl.style().padding.left, Some(px(16.0).into()));
    }
}
