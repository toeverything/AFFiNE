//! Workspace selector and document creation controls.

use std::{cell::Cell, rc::Rc};

use affine_store::directory::DocMode;
use ui::{
    Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Stateful,
    StatefulInteractiveElement, Styled, anchored, canvas, deferred, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::ThemeMode;

use super::{SidebarState, TreeMenu, close_drawer};
use crate::{
    CHEVRON_DOWN_SVG, DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG,
    PLUS_ICON_SVG, SEARCH_ICON_SVG, SIDEBAR_TOGGLE_SVG,
    doc_store::{DesktopDocStore, WorkspaceKind},
    i18n::WorkbenchStrings,
    sidebar_tree::nav_row,
    workbench::DesktopShellView,
};

#[derive(Clone, Debug)]
pub(crate) enum Popup {
    NewDoc,
    Tree(TreeMenu),
    LinkPicker(super::link_picker::LinkPicker),
}

/// The workspace switcher, with the sidebar switch when `switch` is set and the sidebar does
/// not float.
pub(super) fn workspace_header(
    sidebar: &SidebarState,
    switch: bool,
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let trigger_bounds = sidebar
        .workspace_menu_open
        .then(PopupTriggerBounds::default);
    let workspace = store.active_workspace();
    let trigger = workspace_card(
        "desktop.sidebar.workspace_switcher".into(),
        &workspace.name,
        palette,
    )
    .flex_1()
    .min_w_0()
    .snapshot("desktop.sidebar.workspace_switcher", None)
    .when_some(trigger_bounds.clone(), |el, bounds| {
        el.relative()
            .child(trigger_hit_area(bounds))
            .child(dropdown(workspace_list(
                store,
                cloud,
                t,
                palette,
                trigger_bounds,
                cx,
            )))
    })
    .on_click(cx.listener(|this, _, _, cx| {
        this.state.sidebar.popup = None;
        this.state.sidebar.workspace_menu_open ^= true;
        cx.notify();
    }));
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(38.0))
        .flex_shrink(0.0)
        .child(trigger)
        .children((switch && !sidebar.hover_floating).then(|| {
            button("desktop.sidebar.switch", SIDEBAR_TOGGLE_SVG, 28.0, palette)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
        }))
}

fn workspace_card(id: ui::ElementId, name: &str, palette: DesktopPalette) -> Stateful<ui::Div> {
    let initial: String = name
        .trim()
        .chars()
        .next()
        .map_or_else(|| "?".into(), |ch| ch.to_uppercase().collect());
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(6.0))
        .h(px(32.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .child(
            div()
                .size(px(22.0))
                .flex_shrink(0.0)
                .rounded(px(4.0))
                .bg(palette.accent)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ui::rgb(0xffffff))
                .child(initial),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(name.to_owned()),
        )
}

fn caption(label: impl Into<ui::SharedString>, palette: DesktopPalette) -> ui::Div {
    div()
        .flex_shrink(0.0)
        .text_size(px(11.0))
        .text_color(palette.text_muted)
        .child(label.into())
}

fn workspace_list(
    store: &DesktopDocStore,
    cloud: &crate::cloud::DesktopCloudState,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let mut list = popup_panel(
        "desktop.sidebar.workspace_menu",
        300.0,
        palette,
        trigger_bounds,
        cx,
    );
    list.style().max_size.height = Some(px(360.0).into());
    list.style().overflow.y = Some(ui::Overflow::Scroll);
    use affine_client::auth::AccountAccess;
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
        if previous_server != Some(&scope.origin) {
            let heading = cloud
                .servers
                .iter()
                .find(|entry| entry.base_url == scope.origin.as_str())
                .filter(|entry| !entry.is_self_hosted)
                .map_or_else(|| scope.origin.to_string(), |_| "AFFiNE Cloud".to_owned());
            list = list.child(caption(heading, palette).p(px(6.0)));
            previous_server = Some(&scope.origin);
        }
        if cloud
            .accounts
            .keys()
            .filter(|candidate| candidate.origin == scope.origin)
            .count()
            > 1
        {
            let label = account
                .profile
                .as_ref()
                .and_then(|profile| profile.email.as_deref())
                .unwrap_or(&scope.user_id);
            list = list.child(caption(label.to_owned(), palette).p(px(6.0)));
        }
        for workspace in workspaces {
            let scope = scope.clone();
            let id = workspace.id.clone();
            let name = workspace.name.clone();
            let selected = cloud
                .binding
                .as_ref()
                .is_some_and(|binding| binding.scope == scope && binding.remote_id == id);
            list = list.child(
                workspace_card(
                    ui::ElementId::NamedInteger("cloud-workspace".into(), ui::hash(&(&scope, &id))),
                    &name,
                    palette,
                )
                .snapshot(
                    ui::snap_id!(
                        "desktop.sidebar.cloud_workspace.{}",
                        ui::hash(&(&scope, &id))
                    ),
                    Some("desktop.sidebar.workspace_menu"),
                )
                .flex_shrink(0.0)
                .when(selected, |el| {
                    el.child(div().text_color(palette.text_primary).child("✓"))
                })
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

    list = list.child(caption(t.local_workspaces, palette).p(px(6.0)));
    for (index, workspace) in store
        .workspaces
        .iter()
        .enumerate()
        .filter(|(_, workspace)| workspace.kind == WorkspaceKind::Local)
    {
        let selected = store.active_workspace_idx == index;
        list = list.child(
            workspace_card(
                (ui::SharedString::from(workspace.id.clone()), 0usize).into(),
                &workspace.name,
                palette,
            )
            .snapshot(
                ui::snap_id!("desktop.sidebar.workspace.{}", workspace.id),
                Some("desktop.sidebar.workspace_menu"),
            )
            .flex_shrink(0.0)
            .when(selected, |el| {
                el.child(div().text_color(palette.text_primary).child("✓"))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if !selected {
                    this.select_local_workspace(index, false, cx);
                }
                close_drawer(&mut this.state.sidebar, window);
                cx.notify();
            })),
        );
    }

    let footer = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(4.0))
        .border_t_1()
        .border_color(palette.border)
        .child(
            crate::cloud::view::action_button(
                "desktop.sidebar.cloud_sign_in",
                if cloud.active_scope.is_some() {
                    t.add_account
                } else {
                    t.sign_in
                },
                palette,
                false,
                cloud.busy,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.open_cloud_sign_in(None, None, String::new(), cx);
            })),
        )
        .child(
            crate::cloud::view::action_button(
                "desktop.sidebar.create_workspace",
                t.new_workspace,
                palette,
                false,
                false,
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
            crate::cloud::view::action_button(
                "desktop.sidebar.add_server",
                t.add_server,
                palette,
                false,
                cloud.busy,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                close_drawer(&mut this.state.sidebar, window);
                this.cloud.dialog = Some(crate::cloud::CloudDialog::AddServer);
                this.cloud.error = None;
                cx.notify();
            }))
        }))
        .children(
            (store.active_workspace().kind == WorkspaceKind::Local && !store.is_readonly_sqlite())
                .then(|| {
                    crate::cloud::view::action_button(
                        "desktop.sidebar.enable_cloud",
                        t.enable_cloud,
                        palette,
                        false,
                        cloud.busy,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        close_drawer(&mut this.state.sidebar, window);
                        this.open_enable_cloud(cx);
                    }))
                }),
        );
    list = list.child(footer);
    list
}

pub(super) fn quick_actions(
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let readonly = store.is_readonly_sqlite();
    let menu_open = matches!(sidebar.popup, Some(Popup::NewDoc)) && !readonly;
    let trigger_bounds = menu_open.then(PopupTriggerBounds::default);
    let add = div()
        .flex()
        .h(px(30.0))
        .flex_shrink(0.0)
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .when(readonly, |el| el.opacity(0.3))
        .child(
            button("desktop.sidebar.new_page", PLUS_ICON_SVG, 30.0, palette).when(
                !readonly,
                |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.state
                            .create_new_doc(crate::settings_modal::new_doc_default_mode(
                                &this.state,
                            ));
                        close_drawer(&mut this.state.sidebar, window);
                        cx.notify();
                    }))
                },
            ),
        )
        .child(
            button(
                "desktop.sidebar.new_doc_options",
                CHEVRON_DOWN_SVG,
                24.0,
                palette,
            )
            .when_some(trigger_bounds.clone(), |el, bounds| {
                el.relative().child(trigger_hit_area(bounds))
            })
            .when(!readonly, |el| {
                el.on_click(cx.listener(|this, _, _, cx| {
                    let open = !matches!(this.state.sidebar.popup, Some(Popup::NewDoc));
                    this.state.sidebar.dismiss_popups();
                    this.state.sidebar.popup = open.then_some(Popup::NewDoc);
                    cx.notify();
                }))
            })
            .when(menu_open, |el| {
                el.child(dropdown(new_doc_menu(t, palette, trigger_bounds, cx)))
            }),
        );
    div()
        .h(px(36.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            nav_row(
                "desktop.sidebar.quick_search",
                SEARCH_ICON_SVG,
                t.search,
                false,
                palette,
            )
            .snapshot("desktop.sidebar.quick_search", Some("desktop.sidebar"))
            .snapshot_text(t.search)
            .flex_1()
            .min_w_0()
            .on_mouse_down(ui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.state.sidebar.dismiss_popups();
                this.open_search(window, cx);
            })),
        )
        .child(add)
}

fn new_doc_menu(
    t: &'static WorkbenchStrings,
    palette: DesktopPalette,
    trigger_bounds: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    let id = "desktop.sidebar.new_doc_menu";
    let menu_palette = DesktopPalette {
        hover_overlay: palette.hover_color,
        ..palette
    };
    popup_panel(id, 164.0, palette, trigger_bounds, cx).children(
        [
            (
                "desktop.sidebar.menu_new_page",
                DOC_ICON_SVG,
                t.new_page,
                DocMode::Page,
            ),
            (
                "desktop.sidebar.new_edgeless",
                EDGELESS_ICON_SVG,
                t.new_edgeless,
                DocMode::Edgeless,
            ),
        ]
        .into_iter()
        .map(|(action, icon, label, mode)| {
            nav_row(action, icon, label, false, menu_palette)
                .snapshot(action, Some(id))
                .snapshot_text(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.state.sidebar.dismiss_popups();
                    this.state.create_new_doc(mode);
                    close_drawer(&mut this.state.sidebar, window);
                    cx.notify();
                }))
        }),
    )
}

fn dropdown(panel: impl IntoElement) -> impl IntoElement {
    div()
        .absolute()
        .top(ui::relative(1.0))
        .left(px(0.0))
        .mt(px(4.0))
        .child(deferred(anchored().child(panel)))
}

fn button(
    id: &'static str,
    icon: &'static [u8],
    width: f32,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot(id, Some("desktop.sidebar"))
        .w(px(width))
        .h(px(28.0))
        .flex_shrink(0.0)
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .data(icon)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
}

pub(super) type PopupTriggerBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

fn trigger_hit_area(bounds: PopupTriggerBounds) -> impl IntoElement {
    canvas(move |area, _, _| bounds.set(Some(area)), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

pub(super) fn popup_panel(
    id: &'static str,
    width: f32,
    palette: DesktopPalette,
    trigger: Option<PopupTriggerBounds>,
    cx: &Context<DesktopShellView>,
) -> Stateful<ui::Div> {
    let mode = if palette.bg_canvas.l < 0.5 {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    div()
        .id(id)
        .snapshot(id, Some("desktop.sidebar"))
        .occlude()
        .on_click(|_, _, app| app.stop_propagation())
        .w(px(width))
        .flex()
        .flex_col()
        .p(px(4.0))
        .rounded(px(8.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(palette.border)
        .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"))
        .on_mouse_down_out(cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
            if !trigger
                .as_ref()
                .and_then(|bounds| bounds.get())
                .is_some_and(|bounds| bounds.contains(&event.position))
            {
                this.state.sidebar.dismiss_popups();
                cx.notify();
            }
        }))
}
