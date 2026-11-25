//! Fixed Home actions and the workspace and search controls in the scroll area.

use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    contributions::{DocScope, HeaderAction, HeaderActionSurface},
    home_model::{HEADER_H, HomeGeometry, TOP_H},
    state::{MobileAppState, MobileSheet},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
    workspace_avatar::workspace_avatar,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn floating_header(
    state: &MobileAppState,
    header_actions: &[HeaderAction],
    scope: Option<&DocScope>,
    dense: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let workspace = if dense {
        workspace_button(state, true, true, palette, dir, bounds, cx).into_any_element()
    } else {
        div().flex_1().into_any_element()
    };
    let button = |id: &'static str, icon| {
        div()
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.home.header")),
            )
            .relative()
            .size(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(id, bounds.clone()))
            .child(
                svg()
                    .data(icon)
                    .size(px(28.0))
                    .text_color(palette.icon_primary),
            )
    };
    let settings = button("mobile.home.settings_btn", icons::SETTINGS.svg.as_bytes()).on_click(
        cx.listener(|this, _, _, cx| {
            this.state.open_settings();
            cx.notify();
        }),
    );
    // The bell shows always; only the signed-in cloud account has an unread count.
    let inbox = &state.discussion.inbox;
    let badge = inbox.available().then(|| inbox.badge()).flatten();
    let bell = button(
        "mobile.home.notifications_btn",
        icons::NOTIFICATION.svg.as_bytes(),
    )
    .when_some(badge, |bell, badge| {
        bell.child(
            div()
                .absolute()
                .top(px(4.0))
                .inset_e(px(2.0), dir)
                .min_w(px(18.0))
                .h(px(18.0))
                .px(px(5.0))
                .rounded(px(9.0))
                .bg(palette.button_primary)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(ui::white())
                .child(badge),
        )
    })
    .on_click(cx.listener(|this, _, _, cx| {
        this.open_notifications_action(cx);
        cx.notify();
    }));
    let mut header = row_dir(dir)
        .id("mobile.home.header")
        .snapshot(
            ui::snap_id!("mobile.home.header"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(HEADER_H))
        .flex_shrink(0.0)
        .ps(px(16.0), dir)
        .pe(px(10.0), dir)
        .gap(px(4.0))
        .when(dense, |header| {
            header
                .bg(palette.bg_canvas)
                .border_b(px(0.5))
                .border_color(palette.mobile_border)
        })
        .child(workspace);
    if !header_actions.is_empty()
        && let Some(scope) = scope
    {
        for action in header_actions {
            if action.surface != HeaderActionSurface::Home || !action.shows(scope, cx) {
                continue;
            }
            let action_id = action.id;
            header = header.child(
                div()
                    .id(action_id)
                    .snapshot(
                        ui::snap_id!("{action_id}"),
                        Some(ui::snap_id!("mobile.home.header")),
                    )
                    .relative()
                    .size(px(44.0))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_header_action(HeaderActionSurface::Home, action_id, "", cx);
                    }))
                    .child(a11y_bounds_probe(action_id, bounds.clone()))
                    .child(
                        svg()
                            .data(action.icon.svg.as_bytes())
                            .size(px(24.0))
                            .text_color(palette.icon_primary),
                    ),
            );
        }
    }
    header.child(bell).child(settings)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn scrolling_header(
    state: &MobileAppState,
    dense: bool,
    geometry: HomeGeometry,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut header = div()
        .w_full()
        .h(px(TOP_H))
        .flex_shrink(0.0)
        .pt(px(4.0))
        .px(px(16.0))
        .flex()
        .flex_col()
        .gap(px(15.0));
    if dense {
        header = header.child(div().h(px(48.0)).flex_shrink(0.0));
    } else {
        header = header.child(workspace_button(
            state,
            false,
            geometry.contains(4.0, 48.0),
            palette,
            dir,
            bounds,
            cx,
        ));
    }
    header.child(
        row_dir(dir)
            .id("mobile.home.quick_search")
            .when(geometry.contains(67.0, 44.0), |el| {
                el.snapshot(
                    ui::snap_id!("mobile.home.quick_search"),
                    Some(ui::snap_id!("mobile.home.scroll")),
                )
            })
            .relative()
            .w_full()
            .h(px(44.0))
            .flex_shrink(0.0)
            .rounded(px(12.0))
            .bg(palette.bg_pill)
            .px(px(12.0))
            .gap(px(8.0))
            .text_color(palette.text_secondary)
            .on_click(cx.listener(|this, _, window, cx| {
                this.state.open_home_search();
                window.focus(&this.search_focus, cx);
                cx.notify();
            }))
            .child(a11y_bounds_probe(
                "mobile.home.quick_search",
                bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::SEARCH.svg.as_bytes())
                    .size(px(20.0))
                    .text_color(palette.icon_primary),
            )
            .child(
                div()
                    .text_size(px(16.0))
                    .child(Key::MobileHomeQuickSearch.t(state.locale())),
            ),
    )
}

fn workspace_button(
    state: &MobileAppState,
    compact: bool,
    visible: bool,
    palette: MobilePalette,
    dir: Direction,
    bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let name = &state.active_workspace().summary.name;
    row_dir(dir)
        .id("mobile.home.workspace_btn")
        .when(visible, |el| {
            el.snapshot(
                ui::snap_id!("mobile.home.workspace_btn"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
        })
        .relative()
        .min_w(px(0.0))
        .h(px(if compact { 44.0 } else { 48.0 }))
        .when(compact, |row| row.flex_1())
        .gap(px(8.0))
        .on_click(cx.listener(|this, _, _, cx| {
            let now = this.now_ms(cx);
            this.state.open_sheet_from(
                MobileSheet::WorkspaceSelector,
                Some("mobile.home.workspace_btn"),
                now,
            );
            cx.notify();
        }))
        .child(a11y_bounds_probe(
            "mobile.home.workspace_btn",
            bounds.clone(),
        ))
        .child(workspace_avatar(name, 40.0, 3.0, palette))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .align_start_for(dir)
                .text_size(px(if compact { 16.0 } else { 22.0 }))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .child(name.clone()),
        )
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.icon_primary),
        )
}
