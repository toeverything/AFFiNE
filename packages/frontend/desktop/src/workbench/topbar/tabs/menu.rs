//! The context menu of an app tab, with the items of the web desktop tab menu.

use affine_i18n::Key;
use ui::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, MouseDownEvent,
    ParentElement, Pixels, Point, Size, StatefulInteractiveElement, Styled, Window, anchored,
    deferred, div, point, prelude::FluentBuilder as _, px,
};

use super::{DesktopPalette, DesktopShellView, SPLIT_BREAKPOINT, TabStripScroll};
use crate::{motion::anchored_overlay::AnchoredOverlay, widgets::menu_item::menu_label};

const MENU_WIDTH: f32 = 200.0;
const ROW_HEIGHT: f32 = 28.0;
const PADDING: f32 = 4.0;
/// The space that the menu keeps from the edges of the window.
const MARGIN: f32 = 8.0;

/// An open tab menu: the tab and the view that the pointer opened it on, and the size of the
/// window then. The menu stays at the point of the click, so a new window size closes it.
pub(super) struct TabMenu {
    tab: u64,
    view: usize,
    position: Point<Pixels>,
    viewport: Size<Pixels>,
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
                viewport: window.viewport_size(),
                focus,
            });
            cx.notify();
        });
        window.prevent_default();
        app.stop_propagation();
    }
}

/// Close the menu. A second close does nothing. The shell takes the focus back only from the
/// menu, so a close keeps a focus that moved to the editor or to a field.
fn close_menu(
    state: &Entity<TabStripScroll>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let Some(menu) = state.update(app, |stored, cx| {
        let menu = stored.menu.take();
        if menu.is_some() {
            cx.notify();
        }
        menu
    }) else {
        return;
    };
    if menu.focus.contains_focused(window, app) {
        let focus = shell.read(app).focus_handle.clone();
        window.focus(&focus, app);
    }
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
) -> Option<Vec<Vec<(Action, &'static str, Key)>>> {
    let split = &shell.state.split;
    let pane = &split.panes[0];
    let pinned = pane.tabs[pane.tab_index(tab)?].pinned;
    let split_view = if !split.app_tab_split_panes(tab).is_empty() {
        Some((Action::Separate, "separate", Key::DesktopTabMenuSeparate))
    } else {
        wide.then_some((
            Action::OpenInSplitView,
            "split",
            Key::ShellWorkbenchOpenInSplitView,
        ))
    };
    let mut groups = vec![
        vec![
            if pinned {
                (Action::Pin(false), "unpin", Key::DesktopTabMenuUnpin)
            } else {
                (Action::Pin(true), "pin", Key::DesktopTabMenuPin)
            },
            (Action::Duplicate, "duplicate", Key::DesktopTabMenuDuplicate),
        ],
        split_view.into_iter().collect(),
    ];
    if pane.tabs.len() > 1 {
        groups.push(vec![
            (Action::Close, "close", Key::DesktopTabMenuClose),
            (
                Action::CloseOthers,
                "close_others",
                Key::DesktopTabMenuCloseOthers,
            ),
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
    let accepts_input = true;
    let viewport = window.viewport_size();
    let resized = menu.viewport != viewport;
    let shell_entity = cx.entity();
    if resized {
        let (state, shell) = (state.clone(), shell_entity);
        window.defer(cx, move |window, app| {
            close_menu(&state, &shell, window, app)
        });
        return None;
    }
    let groups = groups(shell, tab, f32::from(viewport.width) >= SPLIT_BREAKPOINT)?;
    let locale = shell.state.locale();
    let mut panel = div()
        .id("desktop.app_tabs.menu")
        .snapshot(
            ui::snap_id!("desktop.app_tabs.menu"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .track_focus(&focus)
        .min_w(px(MENU_WIDTH))
        .overflow_hidden()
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
            let label = label.t(locale);
            let (state, shell) = (state.clone(), shell_entity.clone());
            panel = panel.child(
                div()
                    .id(id)
                    .snapshot(
                        ui::snap_id!("desktop.app_tabs.menu.{id}"),
                        Some(ui::snap_id!("desktop.app_tabs.menu")),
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
                    .when(accepts_input, |el| el.tab_index(0))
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
                    .child(menu_label(label)),
            );
        }
    }
    let dismiss = state;
    Some(
        div()
            .absolute()
            .size(px(0.0))
            .child(
                deferred(
                    anchored().position(point(px(0.0), px(0.0))).child(
                        div().w(viewport.width).h(viewport.height).child(
                            div()
                                .id("desktop.app_tabs.menu.dismiss")
                                .snapshot(
                                    ui::snap_id!("desktop.app_tabs.menu.dismiss"),
                                    Some(ui::snap_id!("desktop.shell.root")),
                                )
                                .absolute()
                                .inset_0()
                                .occlude()
                                .on_any_mouse_down(move |_, window, app| {
                                    close_menu(&dismiss, &shell_entity, window, app);
                                    app.stop_propagation();
                                }),
                        ),
                    ),
                )
                .priority(1),
            )
            .child(
                AnchoredOverlay::at_point(position, panel)
                    .margin(px(MARGIN))
                    .priority(1)
                    .enter_key("desktop.app_tabs.menu"),
            )
            .into_any_element(),
    )
}
