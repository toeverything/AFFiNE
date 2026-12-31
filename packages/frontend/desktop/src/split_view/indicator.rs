use affine_i18n::Key;
use ui::{
    App, AppContext as _, DispatchPhase, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, MouseUpEvent, ParentElement, Render, RenderOnce, SnapshotId,
    StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};
use ui_tokens::icons;

use super::PaneId;
use crate::{
    DesktopPalette,
    motion::anchored_overlay::{AnchoredOverlay, TriggerBounds},
    sidebar::popover::{measure_trigger, menu_panel},
    sidebar_tree::nav_row,
    workbench::DesktopShellView,
};

const MENU_WIDTH: f32 = 192.0;
const DOTS_BACKGROUND: &str = "--affine-v2-layer-background-primary";

pub(crate) struct SplitIndicator {
    pub(crate) shell: Entity<DesktopShellView>,
    pub(crate) pane: PaneId,
    pub(crate) element: ElementId,
    pub(crate) snapshot: SnapshotId,
    pub(crate) palette: DesktopPalette,
    pub(crate) right: f32,
    pub(crate) width: f32,
    pub(crate) folded: bool,
    pub(crate) top: f32,
}

#[derive(Default)]
struct Menu {
    focus: Option<FocusHandle>,
    return_focus: Option<FocusHandle>,
    marker_bounds: TriggerBounds,
}

impl Menu {
    fn close(&mut self, window: &mut Window, cx: &mut ui::Context<Self>) {
        if let Some(focus) = self.focus.take()
            && focus.is_focused(window)
        {
            if let Some(previous) = self.return_focus.take() {
                window.focus(&previous, cx);
            } else {
                window.blur(cx);
            }
        }
        self.return_focus = None;
        cx.notify();
    }
}

impl RenderOnce for SplitIndicator {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let layout = &shell.state.split;
        let Some(index) = layout.panes.iter().position(|pane| pane.id == self.pane) else {
            return div();
        };
        let tab = layout.panes[0].active_tab().id;
        let count = layout.panes.len();
        let widths = layout.pane_fractions();
        let locale = shell.state.locale();
        let palette = self.palette;
        let theme = shell.state.theme;
        let menu =
            window.use_keyed_state(("split-view-menu", self.pane), app, |_, _| Menu::default());
        let state = menu.clone();
        let marker_bounds = menu.read(app).marker_bounds.clone();
        let mut marker = div()
            .id(self.element)
            .snapshot(
                self.snapshot,
                Some(ui::snap_id!("desktop.workbench.topbar")),
            )
            .snapshot_text(Key::DesktopMenuSplitHint.t(locale))
            .relative()
            .w(px(60.0))
            .h(px(15.0))
            .cursor(ui::CursorStyle::OpenHand)
            .child(measure_trigger(marker_bounds.clone()))
            .on_click({
                let state = state.clone();
                move |_, window, app| {
                    state.update(app, |menu, cx| {
                        if menu.focus.is_some() {
                            menu.close(window, cx);
                        } else {
                            let focus = cx.focus_handle();
                            menu.return_focus = window.focused(cx);
                            window.focus(&focus, cx);
                            menu.focus = Some(focus);
                            cx.notify();
                        }
                    });
                }
            });
        if !self.folded {
            let direction = window.layout_direction();
            let total = self.width / widths[index];
            let left = if direction.is_rtl() {
                self.right + widths[..index].iter().sum::<f32>() * total - total
            } else {
                self.right - widths[..=index].iter().sum::<f32>() * total
            };
            let drag = PaneDrag {
                shell: self.shell.clone(),
                pane: self.pane,
                tab,
                left,
                top: self.top,
                total,
                widths,
                direction,
                dots_color: palette.accent,
                dots_background: dots_background(theme, palette),
            };
            marker
                .interactivity()
                .on_drag(drag, move |drag, _, window, app| {
                    state.update(app, |menu, cx| menu.close(window, cx));
                    app.new(|_| drag.clone())
                });
        }
        let focus = menu.read(app).focus.clone();
        let pane_id = self.pane;
        let panel = focus.zip(marker_bounds.get()).map(|(focus, bounds)| {
            let mut panel = div()
                .id(("desktop.split_view.menu", pane_id))
                .snapshot(ui::snap_id!("desktop.split_view.menu"), None)
                .w(px(MENU_WIDTH))
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
                .flex()
                .flex_col();
            let items = [
                (
                    index + 1 < count,
                    "desktop.split_view.move_right",
                    Key::DesktopMenuSplitRight.t(locale),
                    icons::INSERT_LEFT,
                    Action::Move(index + 1),
                ),
                (
                    index > 0,
                    "desktop.split_view.move_left",
                    Key::DesktopMenuSplitLeft.t(locale),
                    icons::INSERT_RIGHT,
                    Action::Move(index.saturating_sub(1)),
                ),
                (
                    true,
                    "desktop.split_view.keep",
                    Key::DesktopMenuSplitKeep.t(locale),
                    icons::EXPAND_FULL,
                    Action::Keep,
                ),
                (
                    true,
                    "desktop.split_view.close",
                    Key::DesktopMenuSplitClose.t(locale),
                    icons::CLOSE,
                    Action::Close,
                ),
            ];
            for (_, id, label, icon, action) in items.into_iter().filter(|item| item.0) {
                let shell = self.shell.clone();
                let menu = menu.clone();
                panel = panel.child(
                    nav_row(id, icon.svg.as_bytes(), label, false, palette)
                        .snapshot(
                            ui::snap_id!("{id}"),
                            Some(ui::snap_id!("desktop.split_view.menu")),
                        )
                        .snapshot_text(label)
                        .on_click(move |_, window, app| {
                            menu.update(app, |menu, cx| menu.close(window, cx));
                            shell.update(app, |shell, cx| {
                                apply(shell, tab, pane_id, action, window, cx)
                            });
                        }),
                );
            }
            let escape = menu.clone();
            AnchoredOverlay::at_point(
                point(bounds.center().x - px(MENU_WIDTH / 2.0), bounds.bottom()),
                menu_panel(panel, focus, move |window, app| {
                    escape.update(app, |menu, cx| menu.close(window, cx));
                }),
            )
            .on_dismiss(move |window, app| {
                if !marker_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&window.mouse_position()))
                {
                    menu.update(app, |menu, cx| menu.close(window, cx));
                }
            })
        });
        centered().child(marker).children(panel)
    }
}

impl SplitIndicator {
    pub(crate) fn capsule(
        theme: ui_tokens::ThemeMode,
        palette: DesktopPalette,
        active: bool,
    ) -> ui::Div {
        let color = if active {
            palette.accent
        } else {
            palette.text_muted
        };
        centered()
            .h(px(15.0))
            .items_center()
            .child(dots(color, dots_background(theme, palette)))
    }
}

fn centered() -> ui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right(px(0.0))
        .flex()
        .justify_center()
}

fn dots_background(theme: ui_tokens::ThemeMode, palette: DesktopPalette) -> ui::Hsla {
    crate::theme_tokens_for(theme)
        .color(DOTS_BACKGROUND)
        .map_or(palette.bg_canvas, crate::rgba_to_hsla)
}

fn dots(color: ui::Hsla, background: ui::Hsla) -> ui::Div {
    div()
        .flex()
        .items_center()
        .px(px(4.0))
        .py(px(3.0))
        .rounded(px(8.0))
        .bg(background)
        .gap(px(2.0))
        .children((0..3).map(|_| div().size(px(4.0)).rounded(px(2.0)).bg(color)))
}

#[derive(Clone, Copy)]
enum Action {
    Move(usize),
    Keep,
    Close,
}

fn apply(
    shell: &mut DesktopShellView,
    tab: u64,
    pane: PaneId,
    action: Action,
    window: &mut Window,
    cx: &mut ui::Context<DesktopShellView>,
) {
    let layout = &shell.state.split;
    if layout.panes[0].active_tab().id != tab
        || !layout.is_split()
        || shell.workbench_input_blocked(window, cx)
    {
        return;
    }
    let Some(index) = layout.panes.iter().position(|view| view.id == pane) else {
        return;
    };
    shell.sync_editors(cx);
    let layout = &mut shell.state.split;
    match action {
        Action::Move(to) => layout.move_pane(index, to),
        Action::Keep => {
            for other in (0..layout.panes.len())
                .rev()
                .filter(|other| *other != index)
            {
                layout.close_pane(other);
            }
        }
        Action::Close => {
            layout.close_pane(index);
            window.focus(&shell.focus_handle, cx);
        }
    }
    shell.flush_persistence();
    cx.notify();
}

#[derive(Clone)]
struct PaneDrag {
    shell: Entity<DesktopShellView>,
    pane: PaneId,
    tab: u64,
    left: f32,
    top: f32,
    total: f32,
    widths: [f32; 3],
    direction: ui::Direction,
    dots_color: ui::Hsla,
    dots_background: ui::Hsla,
}

impl Render for PaneDrag {
    fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        let drag = self.clone();
        let indicator = dots(self.dots_color, self.dots_background);
        div().child(indicator).child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                            return;
                        }
                        let x = if drag.direction.is_rtl() {
                            drag.left + drag.total - f32::from(event.position.x)
                        } else {
                            f32::from(event.position.x) - drag.left
                        };
                        if x < 0.0 || x >= drag.total || f32::from(event.position.y) < drag.top {
                            return;
                        }
                        let mut edge = 0.0;
                        if let Some(target) = drag.widths.iter().position(|width| {
                            edge += width * drag.total;
                            x < edge
                        }) {
                            drag.shell.update(app, |shell, cx| {
                                apply(shell, drag.tab, drag.pane, Action::Move(target), window, cx);
                            });
                            app.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .size(px(0.0)),
        )
    }
}
