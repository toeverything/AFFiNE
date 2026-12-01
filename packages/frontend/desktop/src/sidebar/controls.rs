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
    doc_store::{DesktopDocStore, DesktopWorkspace, WorkspaceKind},
    sidebar_tree::nav_row,
    workbench::DesktopShellView,
};

#[derive(Clone, Debug)]
pub(crate) enum Popup {
    NewDoc,
    Tree(TreeMenu),
}

pub(super) fn workspace_header(
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let trigger_bounds = sidebar
        .workspace_menu_open
        .then(PopupTriggerBounds::default);
    let workspace = store.active_workspace();
    let trigger = workspace_card(
        "desktop.sidebar.workspace_switcher".into(),
        workspace,
        palette,
    )
    .flex_1()
    .min_w_0()
    .snapshot("desktop.sidebar.workspace_switcher", None)
    .when_some(trigger_bounds.clone(), |el, bounds| {
        el.relative()
            .child(trigger_hit_area(bounds))
            .child(dropdown(workspace_list(store, palette, trigger_bounds, cx)))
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
        .children((!sidebar.hover_floating).then(|| {
            button("desktop.sidebar.switch", SIDEBAR_TOGGLE_SVG, 28.0, palette)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
        }))
}

fn workspace_card(
    id: ui::ElementId,
    workspace: &DesktopWorkspace,
    palette: DesktopPalette,
) -> Stateful<ui::Div> {
    let initial: String = workspace
        .name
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
                .child(workspace.name.clone()),
        )
}

fn caption(label: &'static str, palette: DesktopPalette) -> ui::Div {
    div()
        .flex_shrink(0.0)
        .text_size(px(11.0))
        .text_color(palette.text_muted)
        .child(label)
}

fn workspace_list(
    store: &DesktopDocStore,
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
    for (kind, heading) in [
        (WorkspaceKind::Cloud, "CLOUD WORKSPACES"),
        (WorkspaceKind::Local, "LOCAL WORKSPACES"),
    ] {
        list = list.child(caption(heading, palette).p(px(6.0)));
        for (index, workspace) in store
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, w)| w.kind == kind)
        {
            let selected = store.active_workspace_idx == index;
            list = list.child(
                workspace_card(
                    (ui::SharedString::from(workspace.id.clone()), 0usize).into(),
                    workspace,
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
                    if index != this.state.store.active_workspace_idx {
                        this.sync_editors(cx);
                        #[cfg(not(target_family = "wasm"))]
                        if this.disconnect_workspace().is_err() {
                            return;
                        }
                        this.state.switch_workspace(index);
                        this.save_local_workspaces();
                        this.state.sidebar.expanded_groups.clear();
                        this.state.sidebar.expanded_favorites.clear();
                    }
                    close_drawer(&mut this.state.sidebar, window);
                    cx.notify();
                })),
            );
        }
    }
    list
}

pub(super) fn quick_actions(
    sidebar: &SidebarState,
    store: &DesktopDocStore,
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
                el.child(dropdown(new_doc_menu(palette, trigger_bounds, cx)))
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
                "Search",
                false,
                palette,
            )
            .snapshot("desktop.sidebar.quick_search", Some("desktop.sidebar"))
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
                "New Page",
                DocMode::Page,
            ),
            (
                "desktop.sidebar.new_edgeless",
                EDGELESS_ICON_SVG,
                "New Edgeless",
                DocMode::Edgeless,
            ),
        ]
        .into_iter()
        .map(|(action, icon, label, mode)| {
            nav_row(action, icon, label, false, menu_palette)
                .snapshot(action, Some(id))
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
