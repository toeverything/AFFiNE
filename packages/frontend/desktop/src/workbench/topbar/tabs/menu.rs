//! The context menu of an app tab, with the items of the web desktop tab menu.

use ui::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, MouseDownEvent,
    ParentElement, Pixels, Point, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, point, px,
};

use super::{DesktopPalette, DesktopShellView, SPLIT_BREAKPOINT, TabStripScroll};

const MENU_WIDTH: f32 = 200.0;
const ROW_HEIGHT: f32 = 28.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const PADDING: f32 = 4.0;

/// An open tab menu: the tab and the view that the pointer opened it on.
pub(super) struct TabMenu {
    tab: u64,
    view: usize,
    position: Point<Pixels>,
    focus: FocusHandle,
}

#[derive(Clone, Copy)]
enum Action {
    Pin(bool),
    Duplicate,
    OpenInSplitView,
    Separate,
    Close,
    CloseOthers,
}

/// A right-click handler that opens the menu of view `view` of tab `tab`.
pub(super) fn open_listener(
    tab: u64,
    view: usize,
    state: Entity<TabStripScroll>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    move |event, window, app| {
        let focus = app.focus_handle();
        window.focus(&focus, app);
        state.update(app, |stored, cx| {
            stored.drag = None;
            stored.menu = Some(TabMenu {
                tab,
                view,
                position: event.position,
                focus,
            });
            cx.notify();
        });
        window.prevent_default();
        app.stop_propagation();
    }
}

fn close_menu(
    state: &Entity<TabStripScroll>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    state.update(app, |stored, cx| {
        stored.menu = None;
        cx.notify();
    });
    let focus = shell.read(app).focus_handle.clone();
    window.focus(&focus, app);
}

fn run(action: Action, tab: u64, view: usize, shell: &mut DesktopShellView) {
    let scope = shell.state.current_scope();
    let split = &mut shell.state.split;
    match action {
        Action::Pin(pinned) => split.set_app_tab_pinned(tab, pinned),
        Action::Duplicate => {
            split.duplicate_app_tab(scope, tab);
        }
        Action::OpenInSplitView => {
            split.open_all_docs_beside_app_tab(scope, tab);
        }
        Action::Separate => {
            split.separate_app_tab_view(scope, tab, view);
        }
        Action::Close => {
            split.close_app_tab(tab);
        }
        Action::CloseOthers => split.close_other_app_tabs(tab),
    }
}

/// The menu items in groups, as the web desktop tab menu lists them. It has no reload item:
/// a tab here is not a web page.
fn groups(
    shell: &DesktopShellView,
    tab: u64,
    wide: bool,
) -> Option<Vec<Vec<(Action, &'static str, &'static str)>>> {
    let split = &shell.state.split;
    let pane = &split.panes[0];
    let pinned = pane.tabs[pane.tab_index(tab)?].pinned;
    let split_view = if !split.app_tab_split_panes(tab).is_empty() {
        Some((Action::Separate, "separate", "Separate tabs"))
    } else {
        wide.then_some((Action::OpenInSplitView, "split", "Open in split view"))
    };
    let mut groups = vec![
        vec![
            if pinned {
                (Action::Pin(false), "unpin", "Unpin tab")
            } else {
                (Action::Pin(true), "pin", "Pin tab")
            },
            (Action::Duplicate, "duplicate", "Duplicate tab"),
        ],
        split_view.into_iter().collect(),
    ];
    if pane.tabs.len() > 1 {
        groups.push(vec![
            (Action::Close, "close", "Close tab"),
            (Action::CloseOthers, "close_others", "Close other tabs"),
        ]);
    }
    groups.retain(|group| !group.is_empty());
    Some(groups)
}

pub(super) fn render_tab_menu(
    shell: &DesktopShellView,
    state: Entity<TabStripScroll>,
    palette: DesktopPalette,
    window: &Window,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let stored = state.read(cx);
    let menu = stored.menu.as_ref()?;
    let (tab, view, position, focus) = (menu.tab, menu.view, menu.position, menu.focus.clone());
    let viewport = window.viewport_size();
    let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let groups = groups(shell, tab, width >= SPLIT_BREAKPOINT)?;
    let rows: usize = groups.iter().map(Vec::len).sum();
    let menu_height = 2.0 * PADDING
        + 2.0
        + rows as f32 * ROW_HEIGHT
        + (groups.len() - 1) as f32 * SEPARATOR_HEIGHT;
    let shell_entity = cx.entity();
    let mut panel = div()
        .id("desktop.app_tabs.menu")
        .snapshot(
            ui::snap_id!("desktop.app_tabs.menu"),
            Some("desktop.shell.root"),
        )
        .track_focus(&focus)
        .absolute()
        .left(px(f32::from(position.x)
            .min(width - MENU_WIDTH - 8.0)
            .max(8.0)))
        .top(px(f32::from(position.y)
            .min(height - menu_height - 8.0)
            .max(8.0)))
        .w(px(MENU_WIDTH))
        .flex()
        .flex_col()
        .p(px(PADDING))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-menu-shadow",
        ))
        .occlude()
        .on_key_down({
            let (state, shell) = (state.clone(), shell_entity.clone());
            move |event, window, app| {
                if event.keystroke.key == "escape" {
                    close_menu(&state, &shell, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            }
        });
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            panel = panel.child(
                div()
                    .h(px(1.0))
                    .my(px(4.0))
                    .flex_shrink(0.0)
                    .bg(palette.border),
            );
        }
        for (action, id, label) in group {
            let (state, shell) = (state.clone(), shell_entity.clone());
            panel = panel.child(
                div()
                    .id(id)
                    .snapshot(
                        ui::snap_id!("desktop.app_tabs.menu.{id}"),
                        Some("desktop.app_tabs.menu"),
                    )
                    .snapshot_text(label)
                    .h(px(ROW_HEIGHT))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(move |style| style.bg(palette.hover_color))
                    .focus_visible(move |style| style.bg(palette.hover_color))
                    .on_click(move |_, window, app| {
                        shell.update(app, |shell, cx| {
                            shell.sync_editors(cx);
                            run(action, tab, view, shell);
                            cx.notify();
                        });
                        close_menu(&state, &shell, window, app);
                    })
                    .child(label),
            );
        }
    }
    let dismiss = state;
    Some(
        deferred(
            anchored().position(point(px(0.0), px(0.0))).child(
                div()
                    .w(viewport.width)
                    .h(viewport.height)
                    .child(
                        div()
                            .id("desktop.app_tabs.menu.dismiss")
                            .snapshot(
                                ui::snap_id!("desktop.app_tabs.menu.dismiss"),
                                Some("desktop.shell.root"),
                            )
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_any_mouse_down(move |_, window, app| {
                                close_menu(&dismiss, &shell_entity, window, app);
                                app.stop_propagation();
                            }),
                    )
                    .child(panel),
            ),
        )
        .priority(1)
        .into_any_element(),
    )
}
