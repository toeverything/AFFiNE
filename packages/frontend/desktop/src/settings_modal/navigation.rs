//! Fixed account header and settings navigation.

use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use super::{
    MODAL_ID, Page, SettingsModal,
    account_page::AccountCard,
    controls::{FocusStops, ScrollRegion, button, focus_stop, scroll_area},
    i18n::strings_for,
    workspace_profile::{WorkspaceAvatar, workspace_avatar},
};
use crate::{DesktopFlexExt, DesktopPalette, WorkspaceKind};

pub(super) fn action(
    id: &'static str,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let stop = focus_stop(id, stops, window, app);
    focused_action(id, palette, stop, window, activate)
}

pub(super) fn focused_action(
    id: &'static str,
    palette: DesktopPalette,
    stop: super::controls::FocusStop,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let handle = stop.handle.clone();
    let click = activate.clone();
    button(id)
        .relative()
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(window))
        .border_1()
        .border_color(ui::transparent_black())
        .focus_visible(move |style| style.border_color(palette.accent))
        .hover(move |style| style.bg(palette.hover_color))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&handle, app);
        })
        .on_click(move |_, window, app| click(window, app))
        .child(stop.probe())
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                stop.reveal(window);
                activate(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}

pub(super) fn select(selection: &Entity<Page>, page: Page, app: &mut App) {
    selection.update(app, |current, cx| {
        if *current != page {
            *current = page;
            cx.notify();
        }
    });
}

impl SettingsModal {
    pub(super) fn navigation(
        &self,
        page: Page,
        selection: &Entity<Page>,
        account: AccountCard,
        width: f32,
        scroll: Option<&ScrollRegion>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let state = self.shell.read(app).state();
        let t = strings_for(&state.display_language);
        let workspace = state.store.active_workspace().clone();
        let is_cloud = workspace.kind == WorkspaceKind::Cloud;
        let palette = self.palette;
        let tokens = crate::theme_tokens_for(state.theme);
        let icon_color =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
        let title = div()
            .px(px(8.0))
            .text_size(px(18.0))
            .line_height(px(26.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(t.settings);
        let card = account.render(self, page, selection, stops, window, app);
        let avatar = workspace_avatar(&workspace, &self.shell, app);
        stops.set_scroll(scroll.cloned());
        let compact = scroll.is_none();
        let mut item = |tab: Page| {
            let selection = selection.clone();
            let row = action(tab.id(), palette, stops, window, app, move |_, app| {
                select(&selection, tab, app);
            })
            .snapshot_text(tab.nav_label(t))
            .bg(if page == tab {
                palette.hover_color
            } else {
                ui::transparent_black()
            })
            .min_w_0()
            .px(px(if compact { 5.0 } else { 7.0 }))
            .h(px(30.0))
            .flex_shrink(0.0)
            .text_size(px(if compact { 13.0 } else { 14.0 }))
            .gap(px(10.0));
            (if compact {
                row
            } else {
                row.child(
                    svg()
                        .data(tab.icon().svg.as_bytes())
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(icon_color),
                )
            })
            .child(div().min_w_0().truncate().child(tab.nav_label(t)))
        };
        let nav = div()
            .snapshot("desktop.settings.navigation", Some(MODAL_ID))
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .bg(palette.bg_surface)
            .px(px(12.0))
            .gap(px(if compact { 6.0 } else { 16.0 }))
            .child(title)
            .children(card);
        if let Some(scroll) = scroll {
            let general_header = div().px(px(8.0)).child(t.general_group);
            let workspace_name = if workspace.name.trim().is_empty() {
                t.workspace_group
            } else {
                &workspace.name
            };
            let workspace_header = workspace_header(workspace_name, avatar, palette);
            let mut group = |header: Div, tabs: &[Page]| {
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink(0.0)
                    .gap(px(4.0))
                    .child(
                        header
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .text_color(palette.text_secondary),
                    )
                    .children(tabs.iter().copied().map(&mut item))
            };
            let tabs: &[Page] = if is_cloud {
                &Page::WORKSPACE_CLOUD
            } else {
                &Page::WORKSPACE
            };
            let body = div()
                .flex()
                .flex_col()
                .flex_shrink(0.0)
                .min_h(ui::relative(1.0))
                .gap(px(16.0))
                .pb(px(12.0))
                .child(group(general_header, &Page::GENERAL))
                .child(group(workspace_header, tabs))
                .child(div().flex_1())
                .child(item(Page::About));
            nav.w(px(width))
                .pt(px(20.0))
                .on_scroll(scroll.scroll_handler())
                .child(scroll_area("desktop.settings.navigation.scroll", scroll, body).flex_1())
        } else {
            let tabs: &[Page] = if is_cloud {
                &Page::ALL_CLOUD
            } else {
                &Page::ALL
            };
            nav.pt(px(12.0)).pb(px(6.0)).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(tabs.iter().copied().map(&mut item)),
            )
        }
    }
}

fn workspace_header(name: &str, avatar: WorkspaceAvatar, palette: DesktopPalette) -> Div {
    div()
        .snapshot("desktop.settings.navigation.workspace", Some(MODAL_ID))
        .snapshot_text(name.to_owned())
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(avatar.render(20.0, 4.0, palette))
        .child(div().min_w_0().truncate().child(name.to_owned()))
}
