use ui::{Context, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, px};

use super::{
    OVERSCAN_PX, ROW_GAP, RowRef, SidebarRowIndex, TREE_BOTTOM, materialize_row, nav_row,
    rows::render_row,
};
use crate::{
    DesktopPalette,
    dnd::{DndState, prepare_sidebar_dnd, wrap_sidebar_dnd},
    doc_store::DesktopDocStore,
    sidebar::SidebarState,
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(crate) fn invite_members_available(shell: &DesktopShellView) -> bool {
    shell.active_cloud_workspace().is_some()
}

fn invite_row(
    label: &'static str,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> ui::Stateful<ui::Div> {
    let id = "desktop.sidebar.invite_members";
    nav_row(
        id,
        ui_tokens::icons::COLLABORATION.svg.as_bytes(),
        label,
        false,
        palette,
    )
    .snapshot(id, Some("desktop.sidebar.scroll"))
    .snapshot_text(label)
    .on_click(cx.listener(|shell, _, window, cx| {
        if invite_members_available(shell) {
            crate::sidebar::close_drawer(&mut shell.state.sidebar, window);
            shell.open_settings(window, cx);
            shell.state.open_workspace_members();
        }
    }))
}

/// Build the visible rows and use spacers for the rest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tree_rows(
    index: &mut SidebarRowIndex,
    sidebar: &mut SidebarState,
    store: &DesktopDocStore,
    dnd: &DndState,
    active_route: &DesktopRoute,
    (strings, learn_more, invite_members): (
        &'static crate::i18n::WorkbenchStrings,
        &'static str,
        &'static str,
    ),
    invite: bool,
    viewport_height: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    let views = store.views();
    index.sync_with_invite(sidebar, store, &views, invite);
    index.viewport_height = viewport_height;
    sidebar.scroll_y = sidebar.scroll_y.clamp(0.0, index.max_scroll());
    let Some(list) = &index.list else {
        return div();
    };
    let window = list.window(viewport_height, sidebar.scroll_y, OVERSCAN_PX);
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
    for row_ref in &index.rows[window.visible_range.clone()] {
        if matches!(row_ref, RowRef::InviteMembers) {
            col = col.child(invite_row(invite_members, palette, cx));
            continue;
        }
        let Some(row) = materialize_row(row_ref, index, &views, store) else {
            continue;
        };
        let row_dnd = prepare_sidebar_dnd(&row, dnd, store, &views, sidebar);
        let element = render_row(
            row,
            sidebar,
            store,
            &views,
            active_route,
            (strings, learn_more),
            palette,
            cx,
        );
        let row = wrap_sidebar_dnd(row_dnd, element, dnd, palette, cx);
        col = col.child(row);
    }
    if window.visible_range.end < index.rows.len() {
        col = col.child(div().w_full().h(px(window.trailing_spacer - ROW_GAP)));
    }
    index.last_window = Some(window);
    col
}
