use ui::{InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use ui_i18n::Locale;

use super::{
    OVERSCAN_PX, ROW_GAP, RowRef, SidebarRow, SidebarRowIndex, TREE_BOTTOM, materialize_row,
    nav_row, rows::render_row,
};
use crate::{
    DesktopPalette,
    dnd::{DndState, prepare_sidebar_dnd, wrap_sidebar_dnd},
    doc_store::DesktopDocStore,
    sidebar::{ShellRenderCx, SidebarState},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(crate) fn invite_members_available(shell: &DesktopShellView) -> bool {
    shell.active_cloud_workspace().is_some()
}

fn invite_row(
    label: &'static str,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> ui::Stateful<ui::Div> {
    let id = "desktop.sidebar.invite_members";
    nav_row(
        id,
        ui_tokens::icons::COLLABORATION.svg.as_bytes(),
        label,
        false,
        palette,
    )
    .snapshot(
        ui::snap_id!("{id}"),
        Some(ui::snap_id!("desktop.sidebar.scroll")),
    )
    .snapshot_text(label)
    .on_click(cx.listener(|shell, _, window, cx| {
        if invite_members_available(shell) {
            crate::sidebar::close_drawer(&mut shell.state.sidebar, window);
            shell.open_settings(window, cx);
            shell.state.open_workspace_members();
        }
    }))
}

enum VisibleSidebarItem {
    InviteMembers,
    Row(SidebarRow),
}

/// Build the visible rows and use spacers for the rest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tree_rows(
    index: &SidebarRowIndex,
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    dnd: &DndState,
    active_route: &DesktopRoute,
    (locale, learn_more, invite_members, today_date): (Locale, &'static str, &'static str, &str),
    (readonly, invite): (bool, bool),
    direction: ui::Direction,
    viewport_height: f32,
    palette: DesktopPalette,
    cx: &ShellRenderCx<'_>,
) -> ui::Div {
    let views = store.views();
    index.sync_with_invite(sidebar, store, &views, invite);
    let (window, rows_len, visible_items) = {
        let mut inner = index.0.borrow_mut();
        inner.viewport_height = viewport_height;
        let scroll_y = sidebar.scroll_y.clamp(0.0, inner.max_scroll());
        let Some(list) = &inner.list else {
            return div();
        };
        let window = list.window(viewport_height, scroll_y, OVERSCAN_PX);
        let mut visible_items = Vec::with_capacity(window.visible_range.len());
        for row_ref in &inner.rows[window.visible_range.clone()] {
            if matches!(row_ref, RowRef::InviteMembers) {
                visible_items.push(VisibleSidebarItem::InviteMembers);
            } else if let Some(row) = materialize_row(row_ref, &inner, &views, store) {
                visible_items.push(VisibleSidebarItem::Row(row));
            }
        }
        let rows_len = inner.rows.len();
        inner.last_window = Some(window.clone());
        (window, rows_len, visible_items)
    };
    let mut col = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(px(ROW_GAP))
        .pb(px(TREE_BOTTOM))
        .flex_1()
        .min_h_0();
    // The flex gap after each spacer is part of the extent of the rows it stands in for.
    if window.visible_range.start > 0 {
        col = col.child(div().w_full().h(px(window.leading_spacer - ROW_GAP)));
    }
    for item in visible_items {
        match item {
            VisibleSidebarItem::InviteMembers => {
                col = col.child(invite_row(invite_members, palette, cx));
            }
            VisibleSidebarItem::Row(row) => {
                let row_dnd = prepare_sidebar_dnd(&row, dnd, store, &views, sidebar);
                let element = render_row(
                    row,
                    sidebar,
                    store,
                    &views,
                    active_route,
                    (readonly, locale, learn_more, today_date),
                    direction,
                    palette,
                    cx,
                );
                let row = wrap_sidebar_dnd(row_dnd, element, dnd, palette, cx);
                col = col.child(row);
            }
        }
    }
    if window.visible_range.end < rows_len {
        col = col.child(div().w_full().h(px(window.trailing_spacer - ROW_GAP)));
    }
    col
}
