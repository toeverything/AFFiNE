//! Fixed account header and settings navigation.

use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_kit::LogicalStyled as _;

#[cfg(not(target_arch = "wasm32"))]
use super::backup_page;
use super::{
    MODAL_ID, Page, SettingsModal,
    account_page::AccountCard,
    billing_page::BillingPages,
    controls::{FocusStops, ScrollRegion, focus_stop, scroll_area_snap},
};
use crate::{DesktopFlexExt, DesktopPalette};

pub(super) fn button_with_snapshot(id: &'static str, snapshot: ui::SnapshotId) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("{MODAL_ID}")))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .cursor_pointer()
}

pub(super) fn action(
    id: &'static str,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    action_with_snapshot(
        id,
        ui::snap_id!("{id}"),
        palette,
        stops,
        window,
        app,
        activate,
    )
}

pub(super) fn action_with_snapshot(
    id: &'static str,
    snapshot: ui::SnapshotId,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let stop = focus_stop(id, stops, window, app);
    focused_action_with_snapshot(id, snapshot, palette, stop, window, activate)
}

pub(super) fn focused_action(
    id: &'static str,
    palette: DesktopPalette,
    stop: super::controls::FocusStop,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    focused_action_with_snapshot(id, ui::snap_id!("{id}"), palette, stop, window, activate)
}

pub(super) fn focused_action_with_snapshot(
    id: &'static str,
    snapshot: ui::SnapshotId,
    palette: DesktopPalette,
    stop: super::controls::FocusStop,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let button = button_with_snapshot(id, snapshot)
        .border_1()
        .border_color(ui::transparent_black())
        .focus_visible(move |style| style.border_color(palette.accent))
        .hover(move |style| style.bg(palette.hover_color));
    bind_action(button, stop, window, activate)
}

pub(super) fn bind_action(
    button: Stateful<Div>,
    stop: super::controls::FocusStop,
    window: &Window,
    activate: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let handle = stop.handle.clone();
    let click = activate.clone();
    button
        .relative()
        .track_focus(&stop.handle)
        .snapshot_focused(stop.handle.is_focused(window))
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
        billing: BillingPages,
        width: f32,
        scroll: Option<&ScrollRegion>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        #[cfg(not(target_arch = "wasm32"))]
        let backup_visible = backup_page::is_visible(&self.shell, app);
        let state = self.shell.read(app).state();
        let locale = state.locale();
        let palette = self.palette;
        let tokens = crate::theme_tokens_for(state.theme);
        let icon_color =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
        let compact = scroll.is_none();
        let direction = window.layout_direction();
        let title = div()
            .ps(px(8.0), direction)
            .pe(px(if compact { 8.0 } else { 20.0 }), direction)
            .text_size(px(18.0))
            .line_height(px(26.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(Key::SettingsGeneralSettings.t(locale));
        let notifications = account.shows_notifications();
        let card = account
            .render(self, page, selection, stops, window, app)
            .map(|card| {
                div()
                    .pe(px(if compact { 0.0 } else { 12.0 }), direction)
                    .child(card)
            });
        stops.set_scroll(scroll.cloned());
        let mut item = |tab: Page| {
            let selection = selection.clone();
            let label = tab.nav_label(locale);
            let row = action_with_snapshot(
                tab.runtime_key(),
                ui::snap_id!("{}", tab.id()),
                palette,
                stops,
                window,
                app,
                move |_, app| {
                    select(&selection, tab, app);
                },
            )
            .snapshot_text(label)
            .bg(if page == tab {
                palette.hover_color
            } else {
                ui::transparent_black()
            })
            .min_w_0()
            .px(px(if compact { 5.0 } else { 8.0 }))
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
            .child(div().min_w_0().truncate().child(label))
        };
        let nav = div()
            .snapshot(
                ui::snap_id!("desktop.settings.navigation"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .bg(palette.bg_surface)
            .ps(px(12.0), direction)
            .when(compact, |nav| nav.pe(px(12.0), direction))
            .gap(px(if compact { 6.0 } else { 16.0 }))
            .child(title)
            .children(card);
        let general: &[Page] = if notifications {
            &Page::GENERAL_SIGNED_IN
        } else {
            &Page::GENERAL
        };
        #[cfg(not(target_arch = "wasm32"))]
        let general: Vec<Page> = general
            .iter()
            .copied()
            .chain(billing.account.then_some(Page::Billing))
            .chain(backup_visible.then_some(Page::Backup))
            .chain([Page::About])
            .collect();
        #[cfg(target_arch = "wasm32")]
        let general: Vec<Page> = general
            .iter()
            .copied()
            .chain(billing.account.then_some(Page::Billing))
            .chain([Page::About])
            .collect();
        let workspace: Vec<Page> = Page::WORKSPACE
            .iter()
            .copied()
            .chain(billing.workspace.then_some(Page::WorkspaceBilling))
            .chain(billing.license.then_some(Page::License))
            .collect();
        if let Some(scroll) = scroll {
            let general_header = div()
                .px(px(8.0))
                .child(Key::SettingsGeneralGeneralGroup.t(locale));
            let workspace_header = workspace_header(Key::SettingsGeneralWorkspaceGroup.t(locale));
            let mut group = |header: Div, tabs: &[Page]| {
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink(0.0)
                    .gap(px(4.0))
                    .child(
                        header
                            .py(px(4.0))
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .text_color(palette.text_secondary),
                    )
                    .children(tabs.iter().copied().map(&mut item))
            };
            let body = div()
                .flex()
                .flex_col()
                .flex_shrink(0.0)
                .min_h(ui::relative(1.0))
                .gap(px(16.0))
                .pb(px(12.0))
                .pe(px(12.0), direction)
                .child(group(general_header, &general))
                .child(group(workspace_header, &workspace));
            nav.w(px(width)).pt(px(20.0)).child(
                scroll_area_snap(
                    "settings-nav-scroll",
                    ui::snap_id!("desktop.settings.navigation.scroll"),
                    scroll,
                    body,
                )
                .relative()
                .flex_1()
                .child(scroll.scrollbar(
                    "settings-nav-scrollbar",
                    ui::snap_id!("desktop.settings.navigation.scroll.thumb"),
                    tokens,
                    app,
                )),
            )
        } else {
            let tabs = general.into_iter().chain(workspace);
            nav.pt(px(12.0)).pb(px(6.0)).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(tabs.map(&mut item)),
            )
        }
    }
}

fn workspace_header(name: &str) -> Div {
    div()
        .snapshot(
            ui::snap_id!("desktop.settings.navigation.workspace"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(name.to_owned())
        .px(px(8.0))
        .child(name.to_owned())
}
