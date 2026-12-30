use std::{cell::Cell, collections::HashMap, ops::Range, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, dominant_axis_delta, wheel_delta};
use ui::prelude::FluentBuilder as _;
use ui::{
    App, Context, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, SharedString, Stateful, Styled, ViewElement, Window, canvas, div,
    px,
};
use ui_tokens::{Rgba, ThemeMode};

use crate::{
    CHEVRON_LEFT_SVG, CHEVRON_RIGHT_SVG, DesktopFlexExt, PLUS_ICON_SVG,
    split_view::{DocViewMode, PaneId, SplitLayout},
};

use super::{
    APP_TABS_HEIGHT, ControlId, DesktopPalette, DesktopShellView, SPLIT_BREAKPOINT,
    custom_icon_element, icon_button, resize::ResizeTarget, sidebar_switch,
};

mod dividers;
mod drag;
mod label;
mod menu;
mod saved;

use label::render_tab_range;

pub(in crate::workbench) use dividers::{ThreePaneDrag, render_split_dividers};
pub(in crate::workbench) use saved::SavedTabs;

pub(in crate::workbench) fn render_app_tabs(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ViewElement::new(AppTabs {
        shell: cx.entity(),
        pane: shell.state.split.panes[0].id,
        palette,
    })
}

struct AppTabs {
    shell: Entity<DesktopShellView>,
    pane: PaneId,
    palette: DesktopPalette,
}

impl RenderOnce for AppTabs {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("desktop.app_tabs.scroll"),
                self.pane,
            ),
            app,
            |_, cx| TabStripScroll::new(cx),
        );
        self.shell.update(app, |shell, cx| {
            render_strip(shell, self.palette, state, window, cx)
        })
    }
}

fn render_strip(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    state: Entity<TabStripScroll>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let active = shell.state.split.active();
    let locale = shell.state.locale();
    let theme = shell.state.theme;
    let new = state.read(cx).new.clone();
    let mut previous = None;
    let mut strip = div()
        .id("desktop.app_tabs")
        .snapshot(
            ui::snap_id!("desktop.app_tabs"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .h(px(APP_TABS_HEIGHT))
        .flex_shrink(0.0)
        .w_full()
        .flex()
        .items_center()
        .gap(px(STRIP_GAP))
        .px(px(STRIP_PADDING))
        .bg(palette.bg_sidebar);
    let inset = shell.window_controls_inset;
    if inset > 0.0 {
        let room = (inset - STRIP_PADDING - STRIP_GAP).max(0.0);
        strip = strip.child(window_drag_region("desktop.app_tabs.window_controls").w(px(room)));
    }
    if shell.tab_strip_has_sidebar_switch() {
        let focus = window.use_state(cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus = focus.read(cx).clone();
        strip = strip
            .child(sidebar_switch("desktop.sidebar.collapse", palette, cx).track_focus(&focus));
        previous = Some(focus);
    }
    for (back, id, snap, tooltip_snap, tooltip_label, icon, disabled) in [
        (
            true,
            "topbar-nav-back",
            ui::snap_id!("desktop.topbar.nav_back"),
            ui::snap_id!("desktop.topbar.nav_back.tooltip"),
            Key::SettingsGeneralShortcutGoBack.t(locale),
            CHEVRON_LEFT_SVG,
            !active.can_go_back(),
        ),
        (
            false,
            "topbar-nav-forward",
            ui::snap_id!("desktop.topbar.nav_forward"),
            ui::snap_id!("desktop.topbar.nav_forward.tooltip"),
            Key::SettingsGeneralShortcutGoForward.t(locale),
            CHEVRON_RIGHT_SVG,
            !active.can_go_forward(),
        ),
    ] {
        let key = if back {
            "app-tab-back-focus"
        } else {
            "app-tab-forward-focus"
        };
        let focus = window.use_keyed_state(key, cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus = focus.read(cx).clone();
        let mut button = icon_button(
            ControlId::new((id, usize::from(disabled)), snap.clone()),
            icon,
            disabled,
            palette,
            cx.listener(move |shell, _, _, cx| {
                shell.sync_editors(cx);
                let pane = shell.state.split.active_mut();
                if if back {
                    pane.go_back()
                } else {
                    pane.go_forward()
                } {
                    cx.notify();
                }
            }),
        )
        .snapshot(snap, Some(ui::snap_id!("desktop.workbench.topbar")));
        if !disabled {
            button = crate::peek_view::anchored_tooltip(
                button,
                tooltip_label,
                theme,
                tooltip_snap,
                Some(ui::snap_id!("desktop.workbench.topbar")),
            );
        }
        strip = strip.child(if disabled {
            button
        } else {
            previous = Some(focus.clone());
            button.track_focus(&focus)
        });
    }
    let labels = render_tab_labels(shell, palette, state.clone(), window, cx);
    let menu = menu::render_tab_menu(shell, state.clone(), palette, window, cx);
    let new_is_focused = new.is_focused(window);
    let new_button_focus = new.clone();
    let drag_focus = state.read(cx).drag_focus.clone();
    let count = shell.state.split.panes[0].tabs.len();
    let escape_state = state.clone();
    let escape_shell = cx.entity();
    let spacer = drag::entity_drop_spacer(shell, palette);
    let fill_spacer = inset > 0.0 || spacer.is_some();
    strip
        .track_focus(&drag_focus)
        .capture_key_down(move |event, window, app| {
            drag::cancel_on_escape(event, &escape_state, &escape_shell, window, app);
        })
        .on_key_down(move |event, window, app| {
            let key = &event.keystroke;
            if key.key != "tab"
                || key.modifiers.number_of_modifiers() != u8::from(key.modifiers.shift)
            {
                return;
            }
            let entry = if key.modifiers.shift {
                new.is_focused(window).then_some(&new)
            } else {
                previous
                    .as_ref()
                    .filter(|focus| focus.is_focused(window) && state.read(app).scroll_x > 0.0)
            };
            if let Some(from) = entry.filter(|_| count > 0) {
                state.update(app, |stored, cx| {
                    stored.entry = Some(TabEntry {
                        from: from.clone(),
                        reverse: key.modifiers.shift,
                    });
                    cx.notify();
                });
            } else if !key.modifiers.shift {
                window.focus_next(app);
            } else {
                let stored = state.read(app);
                let Some(focus) = window.focused(app) else {
                    return;
                };
                let Some(tab) = stored
                    .tabs
                    .values()
                    .find(|tab| tab.scope.contains(&focus, window))
                else {
                    return;
                };
                // Step back through the controls of the tab, then to the last control of the
                // tab before it.
                let controls = tab.controls();
                let position = controls.iter().position(|control| **control == focus);
                if let Some(control) = position
                    .and_then(|position| position.checked_sub(1))
                    .map(|position| controls[position].clone())
                {
                    window.focus(&control, app);
                } else if let Some(last) = stored
                    .tabs
                    .values()
                    .find(|other| other.index + 1 == tab.index)
                    .map(|previous_tab| previous_tab.last().clone())
                {
                    window.focus(&last, app);
                } else if tab.index == 0
                    && let Some(previous) = &previous
                {
                    window.focus(previous, app);
                } else {
                    return;
                }
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(labels)
        .children(menu)
        .child(
            div()
                .relative()
                .when(fill_spacer, |spacer| spacer.flex_1())
                .h_full()
                .flex()
                .items_center()
                .gap(px(STRIP_GAP))
                .children(spacer)
                .child(crate::peek_view::anchored_tooltip(
                    icon_button(
                        ControlId::new(
                            (
                                "desktop.app_tabs.new",
                                shell.state.split.panes[0].tabs.len(),
                            ),
                            ui::snap_id!("desktop.app_tabs.new"),
                        ),
                        PLUS_ICON_SVG,
                        false,
                        palette,
                        cx.listener(|shell, _, window, cx| {
                            shell.sync_editors(cx);
                            shell.state.open_app_tab(DocViewMode::Page);
                            window.focus(&shell.focus_handle, cx);
                            cx.notify();
                        }),
                    )
                    .track_focus(&new_button_focus)
                    .snapshot_focused(new_is_focused),
                    Key::SettingsGeneralShortcutNewTab.t(locale),
                    theme,
                    ui::snap_id!("desktop.app_tabs.new.tooltip"),
                    Some(ui::snap_id!("desktop.app_tabs")),
                ))
                .when(inset > 0.0, |spacer| {
                    spacer.child(window_drag_region("desktop.app_tabs.drag_region").flex_1())
                }),
        )
}

impl DesktopShellView {
    /// As in the Electron app, the native app tab strip holds the one sidebar switch, with the
    /// sidebar open or closed. Web chrome and the compact drawer keep the switch in the sidebar
    /// and in the pane header.
    pub(crate) fn tab_strip_has_sidebar_switch(&self) -> bool {
        !self.state.web_chrome && self.docked_sidebar_open.is_none()
    }
}

/// Empty strip area of a window without a system titlebar: a press moves the window and a
/// double click zooms it, as on a system titlebar.
fn window_drag_region(id: &'static str) -> Stateful<ui::Div> {
    div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("desktop.app_tabs")))
        .h_full()
        .flex_shrink(0.0)
        .on_mouse_down(MouseButton::Left, |event, window, app| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
            app.stop_propagation();
        })
}

const STRIP_PADDING: f32 = 8.0;
const STRIP_GAP: f32 = 4.0;
const TAB_WIDTH: f32 = 200.0;
const TAB_GAP: f32 = 4.0;
const TAB_OVERSCAN: usize = 2;
/// The active tab ring lies outside the tab: the clipped label area keeps this margin for it.
const TAB_RING: f32 = 1.0;
const TAB_HEIGHT: f32 = 26.0;
/// A pinned tab is as wide as its views, at least this width.
const PINNED_TAB_WIDTH: f32 = 64.0;
const PINNED_VIEW_WIDTH: f32 = 52.0;
/// The divider between the pinned tabs and the other tabs.
const PIN_SEPARATOR_WIDTH: f32 = 1.0;

/// Horizontal geometry of the strip: the pinned tabs at their own widths, the divider, and
/// the other tabs at `TAB_WIDTH`.
#[derive(Clone, Debug, PartialEq)]
struct StripLayout {
    pinned: Vec<f32>,
    unpinned: usize,
}

impl StripLayout {
    fn new(split: &SplitLayout) -> Self {
        let tabs = &split.panes[0].tabs;
        let pinned: Vec<f32> = tabs
            .iter()
            .take_while(|tab| tab.pinned)
            .map(|tab| {
                let views = 1 + split.app_tab_split_panes(tab.id).len();
                (views as f32 * PINNED_VIEW_WIDTH).max(PINNED_TAB_WIDTH)
            })
            .collect();
        Self {
            unpinned: tabs.len() - pinned.len(),
            pinned,
        }
    }

    fn count(&self) -> usize {
        self.pinned.len() + self.unpinned
    }

    /// The x of the divider, when pinned and unpinned tabs both exist.
    fn separator(&self) -> Option<f32> {
        (!self.pinned.is_empty() && self.unpinned > 0)
            .then(|| self.pinned.iter().map(|width| width + TAB_GAP).sum())
    }

    /// The x and the width of tab `index`.
    fn span(&self, index: usize) -> (f32, f32) {
        if let Some(&width) = self.pinned.get(index) {
            let x: f32 = self.pinned[..index].iter().map(|w| w + TAB_GAP).sum();
            return (x, width);
        }
        let start = self
            .separator()
            .map_or(0.0, |x| x + PIN_SEPARATOR_WIDTH + TAB_GAP);
        let unpinned = (index - self.pinned.len()) as f32;
        (start + unpinned * (TAB_WIDTH + TAB_GAP), TAB_WIDTH)
    }

    fn content_width(&self) -> f32 {
        self.count().checked_sub(1).map_or(0.0, |last| {
            let (x, width) = self.span(last);
            x + width
        })
    }

    /// The first tab index for which `before` is false; `before` must hold for a prefix.
    fn partition(&self, before: impl Fn(f32, f32) -> bool) -> usize {
        let (mut low, mut high) = (0, self.count());
        while low < high {
            let middle = (low + high) / 2;
            let (x, width) = self.span(middle);
            if before(x, width) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// Clamps `scroll_x` to the content and, for `reveal`, moves the least distance
    /// that shows that whole tab in `viewport`.
    fn clamp_scroll(&self, scroll_x: f32, viewport: f32, reveal: Option<usize>) -> f32 {
        let mut scroll_x = scroll_x;
        if let Some(index) = reveal.filter(|index| *index < self.count()) {
            let (start, width) = self.span(index);
            if start < scroll_x {
                scroll_x = start;
            } else if start + width > scroll_x + viewport {
                scroll_x = start + width - viewport;
            }
        }
        scroll_x.clamp(0.0, (self.content_width() - viewport).max(0.0))
    }

    /// Tabs that intersect `[scroll_x, scroll_x + viewport]`, with `TAB_OVERSCAN` tabs on each
    /// side.
    fn visible(&self, scroll_x: f32, viewport: f32) -> Range<usize> {
        if self.count() == 0 || viewport <= 0.0 {
            return 0..0;
        }
        let first = self.partition(|x, width| x + width <= scroll_x);
        let end = self.partition(|x, _| x < scroll_x + viewport);
        first.saturating_sub(TAB_OVERSCAN).min(self.count())
            ..end.saturating_add(TAB_OVERSCAN).min(self.count())
    }
}

struct TabFocus {
    index: usize,
    scope: FocusHandle,
    /// The control of the first view.
    title: FocusHandle,
    /// The controls of the other views.
    views: Vec<FocusHandle>,
    close: Option<FocusHandle>,
}

impl TabFocus {
    /// The focusable controls of the tab in order.
    fn controls(&self) -> Vec<&FocusHandle> {
        std::iter::once(&self.title)
            .chain(&self.views)
            .chain(&self.close)
            .collect()
    }

    fn last(&self) -> &FocusHandle {
        self.close
            .as_ref()
            .or(self.views.last())
            .unwrap_or(&self.title)
    }
}

#[derive(Clone)]
struct TabEntry {
    from: FocusHandle,
    reverse: bool,
}

struct TabStripScroll {
    scroll_x: f32,
    /// The content width and available width from the last layout.
    measured: Option<(f32, f32)>,
    active: Option<u64>,
    scrolled_away: bool,
    focused_tab: Option<u64>,
    tabs: HashMap<u64, TabFocus>,
    new: FocusHandle,
    drag_focus: FocusHandle,
    entry: Option<TabEntry>,
    menu: Option<menu::TabMenu>,
    /// The tab and view button under the middle button press.
    middle_down: Option<(u64, Option<usize>)>,
    drag: Option<drag::TabDrag>,
    suppressed_click_tab: Option<u64>,
    strip_bounds: Rc<Cell<drag::StripBounds>>,
}

impl TabStripScroll {
    fn new(app: &App) -> Self {
        Self {
            scroll_x: 0.0,
            measured: None,
            active: None,
            scrolled_away: false,
            focused_tab: None,
            tabs: HashMap::new(),
            new: app.focus_handle().tab_stop(true),
            drag_focus: app.focus_handle(),
            entry: None,
            menu: None,
            middle_down: None,
            drag: None,
            suppressed_click_tab: None,
            strip_bounds: Rc::new(Cell::new(drag::StripBounds::default())),
        }
    }

    fn take_suppressed_click(&mut self, tab_id: u64) -> bool {
        self.suppressed_click_tab
            .take_if(|suppressed| *suppressed == tab_id)
            .is_some()
    }
}

/// Mount the tabs in the viewport and the overscan.
fn render_tab_labels(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    state: Entity<TabStripScroll>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    let pane = &shell.state.split.panes[0];
    let count = pane.tabs.len();
    let active = pane.active_tab;
    let active_id = pane.active_tab().id;
    let layout = StripLayout::new(&shell.state.split);
    let content = layout.content_width();
    let stored = state.read(cx);
    let viewport = match stored.measured {
        Some((measured_content, width)) if width < measured_content => width.min(content),
        Some((measured_content, _)) if content <= measured_content => content,
        _ => content.min(window.viewport_size().width.into()),
    };
    let focused = window.focused(cx).and_then(|focus| {
        stored.tabs.iter().find_map(|(&id, tab)| {
            tab.scope
                .contains(&focus, window)
                .then_some((id, tab.index))
        })
    });
    let focused_id = focused.map(|(id, _)| id);
    let focused_index = focused.and_then(|(id, index)| {
        if pane.tabs.get(index).is_some_and(|tab| tab.id == id) {
            Some(index)
        } else {
            pane.tabs.iter().position(|tab| tab.id == id)
        }
    });
    let active_changed = stored.active != Some(active_id);
    let focus_changed = focused_id != stored.focused_tab && focused_index.is_some();
    let scrolled_away = stored.scrolled_away && !active_changed && !focus_changed;
    let entry = stored
        .entry
        .clone()
        .filter(|entry| entry.from.is_focused(window));
    let entry_index = entry.as_ref().map(|entry| {
        if entry.reverse {
            count.saturating_sub(1)
        } else {
            0
        }
    });
    let reveal = entry_index
        .or(active_changed.then_some(active))
        .or(focused_index.filter(|_| focus_changed));
    let scroll_x = layout.clamp_scroll(stored.scroll_x, viewport, reveal);
    let resize_reveal =
        reveal.or_else(|| (!scrolled_away).then_some(focused_index.unwrap_or(active)));
    let range = layout.visible(scroll_x, viewport);
    // Keep the same handles while a tab stays mounted.
    let tabs = range
        .clone()
        .map(|index| {
            let tab = &pane.tabs[index];
            let stop = |cx: &Context<DesktopShellView>| cx.focus_handle().tab_stop(true);
            let (scope, title, mut views, close) = match stored.tabs.get(&tab.id) {
                Some(focus) => (
                    focus.scope.clone(),
                    focus.title.clone(),
                    focus.views.clone(),
                    focus.close.clone(),
                ),
                None => (cx.focus_handle(), stop(cx), Vec::new(), None),
            };
            views.resize_with(shell.state.split.app_tab_split_panes(tab.id).len(), || {
                stop(cx)
            });
            let close = (count > 1 && !tab.pinned).then(|| close.unwrap_or_else(|| stop(cx)));
            (
                tab.id,
                TabFocus {
                    index,
                    scope,
                    title,
                    views,
                    close,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let drag_tab_id = stored
        .drag
        .as_ref()
        .filter(|drag| drag.is_active())
        .map(|drag| drag.tab_id);
    let drop_indicator = stored
        .drag
        .as_ref()
        .and_then(|drag| {
            drag::render_drop_indicator(&layout, drag, &pane.tabs, scroll_x, viewport, palette)
        })
        .or_else(|| drag::entity_drop_indicator(shell, &layout, scroll_x, palette));
    let entity_drop_hits = drag::entity_drop_hits(shell, &layout, range.clone(), scroll_x);
    let labels = render_tab_range(
        shell,
        &layout,
        range,
        &tabs,
        &state,
        drag_tab_id,
        scroll_x,
        palette,
        window,
        cx,
    );
    let pending_entry = entry.and_then(|entry| {
        let Some(tab) = entry_index
            .and_then(|index| pane.tabs.get(index))
            .and_then(|tab| tabs.get(&tab.id))
        else {
            return Some(entry);
        };
        let TabEntry { from, reverse } = entry;
        let target = if reverse { tab.last() } else { &tab.title }.clone();
        // Mount the entry tab before it receives focus.
        window.defer(cx, move |window, app| {
            if from.is_focused(window) {
                window.focus(&target, app);
            }
        });
        None
    });
    state.update(cx, |stored, _| {
        stored.scroll_x = scroll_x;
        stored.active = Some(active_id);
        stored.scrolled_away = scrolled_away;
        stored.focused_tab = focused_id;
        stored.tabs = tabs;
        stored.entry = pending_entry;
    });

    let measure_state = state.clone();
    let measure_layout = layout.clone();
    let strip_bounds = state.read(cx).strip_bounds.clone();
    let drag_state = state.clone();
    let drag_shell = cx.entity();
    let drag_bounds = strip_bounds.clone();
    let measure = canvas(
        move |bounds, window, app| {
            let strip_top = f32::from(bounds.origin.y)
                - (APP_TABS_HEIGHT - (TAB_HEIGHT + 2.0 * TAB_RING)) * 0.5;
            let window_size = window.viewport_size();
            let bounds = drag::StripBounds {
                origin_x: f32::from(bounds.origin.x),
                width: f32::from(bounds.size.width),
                window_width: f32::from(window_size.width),
                window_height: f32::from(window_size.height),
                top: strip_top,
                bottom: strip_top + APP_TABS_HEIGHT,
            };
            strip_bounds.set(bounds);
            let width = bounds.viewport_width();
            if measure_state.read(app).measured != Some((content, width)) {
                window.defer(app, move |_, app| {
                    measure_state.update(app, |stored, cx| {
                        stored.measured = Some((content, width));
                        if width != viewport {
                            let reveal = resize_reveal.filter(|_| width < viewport);
                            stored.scroll_x =
                                measure_layout.clamp_scroll(stored.scroll_x, width, reveal);
                            cx.notify();
                        }
                    });
                });
            }
        },
        move |_, (), window, _| {
            drag::register_window_drag_listeners(window, drag_state, drag_shell, drag_bounds);
        },
    )
    .absolute()
    .inset_0();

    div()
        .id("desktop.app_tabs.labels")
        .relative()
        .w(px(content + 2.0 * TAB_RING))
        .h(px(26.0 + 2.0 * TAB_RING))
        .min_w_0()
        .overflow_hidden()
        .on_scroll(move |event, _, app| {
            state.update(app, |stored, cx| {
                let (dx, dy) = wheel_delta(event, 0.0);
                let mut axis = ScrollAxis::new(stored.scroll_x, content - viewport);
                if axis.apply(dominant_axis_delta(dx, dy)) {
                    stored.scroll_x = axis.offset;
                    stored.scrolled_away =
                        layout.clamp_scroll(axis.offset, viewport, Some(active)) != axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .children(labels)
        .children(drop_indicator)
        .children(entity_drop_hits)
        .child(measure)
}

fn app_tab_background(mode: ThemeMode, active: bool) -> ui::Hsla {
    let (token, fallback) = if active {
        (
            "--affine-v2-tab-tabBackground-active",
            match mode {
                ThemeMode::Light => 0xffffff,
                ThemeMode::Dark => 0x414141,
            },
        )
    } else {
        (
            "--affine-v2-tab-tabBackground-default",
            match mode {
                ThemeMode::Light => 0xf3f3f3,
                ThemeMode::Dark => 0x252525,
            },
        )
    };
    crate::theme_tokens_for(mode)
        .color(token)
        .map_or_else(|| ui::rgb(fallback).into(), crate::rgba_to_hsla)
}

/// The `button/innerBlackBorder` ring around the active tab.
fn app_tab_border(mode: ThemeMode) -> ui::Hsla {
    let fallback = match mode {
        ThemeMode::Light => Rgba::new(0, 0, 0, 26),
        ThemeMode::Dark => Rgba::new(255, 255, 255, 13),
    };
    crate::theme_color(
        crate::theme_tokens_for(mode),
        "--affine-v2-button-innerBlackBorder",
        fallback,
    )
}

#[cfg(test)]
mod tests {
    use super::{dividers::RESIZE_HIT_WIDTH, *};
    use crate::{DesktopAppState, register_desktop_fonts};
    use ui::{
        AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
        Keystroke, MouseButton, MouseMoveEvent, MouseUpEvent, PlatformInput, PlatformWindow,
        ScrollDelta, ScrollEvent, WindowBounds, WindowHandle, WindowOptions, point, size,
    };

    const TABS: usize = 1_001;

    #[test]
    fn tab_backgrounds_match_the_web_tokens_in_both_themes() {
        for (mode, default, active) in [
            (ThemeMode::Light, 0xf3f3f3, 0xffffff),
            (ThemeMode::Dark, 0x252525, 0x414141),
        ] {
            assert_eq!(app_tab_background(mode, false), ui::rgb(default).into());
            assert_eq!(app_tab_background(mode, true), ui::rgb(active).into());
        }
    }

    #[test]
    fn tab_strip_geometry_clamps_reveals_and_bounds_the_mounted_range() {
        let unpinned = |count| StripLayout {
            pinned: Vec::new(),
            unpinned: count,
        };
        assert_eq!(unpinned(0).content_width(), 0.0);
        assert_eq!(unpinned(1).content_width(), 200.0);
        assert_eq!(unpinned(3).content_width(), 608.0);
        for (scroll_x, count, viewport, reveal, expected) in [
            (0.0, 3, 1000.0, None, 0.0),
            (500.0, 3, 1000.0, None, 0.0),
            (-20.0, 10, 500.0, None, 0.0),
            (9_000.0, 10, 500.0, None, 1536.0),
            (0.0, 10, 500.0, Some(9), 1536.0),
            (0.0, 10, 500.0, Some(2), 108.0),
            (1000.0, 10, 500.0, Some(2), 408.0),
            (300.0, 10, 500.0, Some(2), 300.0),
        ] {
            assert_eq!(
                unpinned(count).clamp_scroll(scroll_x, viewport, reveal),
                expected,
                "{scroll_x} {count} {viewport} {reveal:?}"
            );
        }
        for (count, scroll_x, viewport, expected) in [
            (0, 0.0, 800.0, 0..0),
            (5, 0.0, 0.0, 0..0),
            (3, 0.0, 800.0, 0..3),
            (TABS, 0.0, 1000.0, 0..7),
            (TABS, 204.0 * 500.0 + 10.0, 1000.0, 498..507),
            (
                TABS,
                unpinned(TABS).content_width() - 1000.0,
                1000.0,
                994..TABS,
            ),
        ] {
            assert_eq!(
                unpinned(count).visible(scroll_x, viewport),
                expected,
                "{count} {scroll_x} {viewport}"
            );
        }

        // Pinned tabs keep the width of their views and a divider precedes the other tabs.
        let mixed = StripLayout {
            pinned: vec![64.0, 104.0],
            unpinned: TABS,
        };
        for (index, expected) in [
            (0, (0.0, 64.0)),
            (1, (68.0, 104.0)),
            (2, (181.0, 200.0)),
            (3, (385.0, 200.0)),
        ] {
            assert_eq!(mixed.span(index), expected, "{index}");
        }
        assert_eq!(mixed.separator(), Some(176.0));
        assert_eq!(mixed.visible(0.0, 300.0), 0..5);
        assert_eq!(mixed.visible(400.0, 100.0), 1..6);
        assert_eq!(mixed.clamp_scroll(0.0, 300.0, Some(3)), 285.0);
        let pinned_only = StripLayout {
            pinned: vec![64.0, 64.0],
            unpinned: 0,
        };
        assert_eq!(pinned_only.separator(), None);
        assert_eq!(pinned_only.content_width(), 132.0);
    }

    struct Shell {
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn with_tabs(count: usize) -> Self {
            Self::with_tabs_in(ThemeMode::Light, count, 0)
        }

        fn with_tabs_in(theme: ThemeMode, count: usize, active: usize) -> Self {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            while state.split.panes[0].tabs.len() < count {
                state.open_app_tab(DocViewMode::Page);
            }
            state.split.panes[0].select_tab(active);
            Self::with_state(state)
        }

        fn with_state(state: DesktopAppState) -> Self {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .expect("desktop window")
            });
            let window = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            let shell = Self {
                app,
                handle,
                window,
            };
            shell.frame();
            shell
        }

        fn frame(&self) {
            // The second frame shows the visible width that the first frame measured.
            self.window.request_frame();
            self.window.request_frame();
        }

        fn update<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("desktop view"))
        }

        fn bounds(&self, id: &str) -> Option<ui::SnapshotRect> {
            self.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .map(|element| element.bounds)
            })
        }

        fn mounted_tabs(&self) -> Vec<usize> {
            let mut tabs: Vec<usize> = self.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .filter_map(|id| id.strip_prefix("desktop.app_tabs.tab.")?.parse().ok())
                    .collect()
            });
            tabs.sort_unstable();
            tabs
        }

        fn click(&self, id: &str) {
            let b = self.bounds(id).expect(id);
            self.window
                .simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
            self.frame();
        }

        fn wheel(&self, dx: f32, dy: f32) {
            // Overscan tabs lie under the buttons beside the visible area: aim inside its end.
            let b = self.bounds("desktop.app_tabs").expect("tab strip");
            let x = self.strip_end() - TAB_WIDTH / 2.0;
            self.window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position: point(px(x), px(b.y + b.height / 2.0)),
                    delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                    modifiers: ui::Modifiers::default(),
                    touch_phase: ui::TouchPhase::Moved,
                    source: ui::ScrollSource::Pointer,
                }));
            self.frame();
        }

        fn active(&self) -> (usize, usize) {
            self.update(|shell, _, _| {
                let pane = &shell.state.split.panes[0];
                (pane.active_tab, pane.tabs.len())
            })
        }

        fn pointer(&self, position: ui::Point<ui::Pixels>, pressed: Option<MouseButton>) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: pressed,
                    modifiers: ui::Modifiers::default(),
                }));
            self.frame();
        }

        fn button(&self, position: ui::Point<ui::Pixels>, down: bool) {
            self.window.dispatch_input(if down {
                PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                })
            } else {
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                })
            });
            self.frame();
        }

        fn image(&self) -> image::RgbaImage {
            self.update(|_, window, _| window.render_to_image().expect("frame image"))
        }

        fn focused_tab(&self) -> Option<String> {
            self.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find_map(|(id, item)| {
                        (item.focused && id.starts_with("desktop.app_tabs.tab."))
                            .then(|| id.to_string())
                    })
            })
        }

        fn tab_ids(&self) -> Vec<u64> {
            self.update(|shell, _, _| {
                shell.state.split.panes[0]
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .collect()
            })
        }

        /// Right edge of the visible tab area: the new tab button follows it after one gap.
        fn strip_end(&self) -> f32 {
            self.bounds("desktop.app_tabs.new").expect("new tab").x - TAB_GAP
        }
    }

    #[test]
    fn thousand_tabs_mount_a_bounded_range_scroll_close_by_pane_index_and_reveal_the_active_tab() {
        let shell = Shell::with_tabs(TABS);
        let first = shell.bounds("desktop.app_tabs.tab.0").expect("first tab");
        let start = first.x;
        assert!(
            shell.mounted_tabs().len() <= 16,
            "{:?}",
            shell.mounted_tabs()
        );
        assert_eq!(shell.mounted_tabs()[0], 0);

        // A vertical wheel and a horizontal trackpad delta both scroll the strip.
        for (dx, dy) in [(0.0, -1_000_000.0), (1_000_000.0, 0.0), (-1_000_000.0, 0.0)] {
            shell.wheel(dx, dy);
            let mounted = shell.mounted_tabs();
            assert!(mounted.len() <= 16, "{mounted:?}");
            let last = mounted.last() == Some(&(TABS - 1));
            assert_eq!(last, dx <= 0.0, "{dx} {dy}: {mounted:?}");
            assert_eq!(mounted[0] == 0, dx > 0.0, "{dx} {dy}: {mounted:?}");
        }
        let last = shell
            .bounds(&format!("desktop.app_tabs.tab.{}", TABS - 1))
            .expect("last tab");
        assert!(last.x >= start);
        assert_eq!(last.x + last.width + 24.0 + TAB_RING, shell.strip_end());

        // A mounted tab far from the start keeps its index in the pane: its close
        // button removes that tab and no other.
        let ids = |shell: &Shell| -> Vec<u64> {
            shell.update(|shell, _, _| {
                shell.state.split.panes[0]
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .collect()
            })
        };
        let mut expected = ids(&shell);
        let closed = expected.remove(TABS - 3);
        shell.click(&format!("desktop.pane.0.tab.{}.close", TABS - 3));
        assert_eq!(ids(&shell), expected);
        assert!(!ids(&shell).contains(&closed));
        assert_eq!(shell.active(), (0, TABS - 1));

        shell.click(&format!("desktop.app_tabs.tab.{}", TABS - 2));
        assert_eq!(shell.active(), (TABS - 2, TABS - 1));

        // Closing the last tab clamps the scroll: no empty space after the new last tab.
        shell.click(&format!("desktop.pane.0.tab.{}.close", TABS - 2));
        assert_eq!(shell.active(), (TABS - 3, TABS - 2));
        let end = shell
            .bounds(&format!("desktop.app_tabs.tab.{}", TABS - 3))
            .expect("new last tab");
        assert_eq!(end.x + end.width + 24.0 + TAB_RING, shell.strip_end());

        // Selecting a tab outside the visible range scrolls it into view.
        shell.update(|shell, _, cx| {
            shell.state.split.panes[0].select_tab(0);
            cx.notify();
        });
        shell.frame();
        assert_eq!(shell.active(), (0, TABS - 2));
        assert_eq!(
            shell.bounds("desktop.app_tabs.tab.0").expect("first tab").x,
            start
        );
        shell.update(|shell, _, cx| {
            shell.state.split.panes[0].select_tab(500);
            cx.notify();
        });
        shell.frame();
        let middle = shell
            .bounds("desktop.app_tabs.tab.500")
            .expect("middle tab");
        assert!(middle.x >= start && middle.x + middle.width + 24.0 <= shell.strip_end());
        assert!(
            shell.mounted_tabs().len() <= 16,
            "{:?}",
            shell.mounted_tabs()
        );
    }

    #[test]
    fn a_window_controls_inset_clears_the_window_buttons_and_adds_drag_regions() {
        let shell = Shell::with_tabs(3);
        let regions = [
            "desktop.app_tabs.window_controls",
            "desktop.app_tabs.drag_region",
        ];
        assert!(regions.iter().all(|id| shell.bounds(id).is_none()));
        shell.update(|shell, _, cx| {
            shell.set_window_controls_inset(82.0);
            cx.notify();
        });
        shell.frame();
        let span = |id: &str| {
            let bounds = shell.bounds(id).unwrap_or_else(|| panic!("{id}"));
            (bounds.x, bounds.x + bounds.width)
        };
        assert_eq!(span(regions[0]), (8.0, 78.0));
        assert_eq!(span("desktop.sidebar.collapse").0, 82.0);
        let (_, new_end) = span("desktop.app_tabs.new");
        let (drag_start, drag_end) = span(regions[1]);
        assert!(
            drag_start >= new_end && drag_end == 1272.0,
            "{drag_start}..{drag_end}"
        );
    }

    #[test]
    fn the_native_strip_holds_the_one_sidebar_switch_beside_the_window_buttons() {
        let shell = Shell::with_tabs(3);
        shell.update(|shell, _, cx| {
            shell.set_window_controls_inset(82.0);
            cx.notify();
        });
        shell.frame();
        let switches = [
            "desktop.sidebar.collapse",
            "desktop.sidebar.switch",
            "desktop.topbar.sidebar_toggle",
        ];
        for open in [true, false, true] {
            assert_eq!(shell.update(|shell, _, _| shell.state.sidebar.open), open);
            let shown: Vec<_> = switches
                .into_iter()
                .filter(|id| shell.bounds(id).is_some())
                .collect();
            assert_eq!(shown, [switches[0]], "sidebar open: {open}");
            assert_eq!(shell.bounds(switches[0]).map(|b| b.x), Some(82.0));
            shell.click(switches[0]);
        }
    }

    #[test]
    fn narrowing_the_window_reveals_the_active_tab_until_the_user_scrolls_away() {
        let shell = Shell::with_tabs(TABS);
        let first = "desktop.app_tabs.tab.0";
        let start = shell.bounds(first).expect("first tab").x;
        shell.update(|shell, _, cx| {
            shell.state.split.panes[0].select_tab(800);
            cx.notify();
        });
        let mut window = shell.window.clone();
        window.resize(size(px(900.0), px(800.0)));
        shell.frame();

        assert_eq!(shell.active(), (800, TABS));
        let active = shell
            .bounds("desktop.app_tabs.tab.800")
            .expect("active tab");
        assert!(
            active.x >= start && active.x + TAB_WIDTH <= shell.strip_end() + 0.5,
            "active tab at {}..{}, strip at {}..{}",
            active.x,
            active.x + TAB_WIDTH,
            start,
            shell.strip_end(),
        );

        shell.wheel(1_000_000.0, 0.0);
        assert_eq!(shell.bounds(first).expect("first tab").x, start);
        window.resize(size(px(860.0), px(800.0)));
        shell.frame();

        assert_eq!(shell.active(), (800, TABS));
        assert_eq!(shell.bounds(first).expect("first tab").x, start);
        assert!(shell.bounds("desktop.app_tabs.tab.800").is_none());
        assert!(shell.mounted_tabs().len() <= 16);
    }

    #[test]
    fn tab_from_sidebar_toggle_visits_every_title_and_close_button_after_scrolling_away() {
        let shell = Shell::with_tabs(20);
        let toggle = shell
            .bounds("desktop.sidebar.collapse")
            .expect("sidebar toggle");
        let position = point(
            px(toggle.x + toggle.width / 2.0),
            px(toggle.y + toggle.height / 2.0),
        );
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: ui::Modifiers::default(),
            }));
        shell
            .window
            .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: ui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        let outside = point(px(1.0), px(1.0));
        shell
            .window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                modifiers: ui::Modifiers::default(),
            }));
        shell
            .window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: outside,
                modifiers: ui::Modifiers::default(),
                click_count: 1,
            }));
        shell.frame();
        let before = shell.update(|_, window, cx| window.focused(cx).expect("toggle focus"));
        let strip_start = shell.bounds("desktop.app_tabs.tab.0").expect("first tab").x;
        shell.wheel(-1_000_000.0, 0.0);
        assert!(!shell.mounted_tabs().contains(&0));
        assert_eq!(shell.mounted_tabs().last(), Some(&19));
        assert!(shell.update(|_, window, _| before.is_focused(window)));

        let press_tab = || {
            shell
                .window
                .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: Keystroke::parse("tab").expect("tab key"),
                    is_held: false,
                    prefer_character_input: false,
                }));
            shell.frame();
        };
        let focused = |id: &str| {
            shell.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get(id)
                    .is_some_and(|element| element.focused)
            })
        };
        let close_focus = crate::palette_for(ThemeMode::Light).bg_active.into();
        for index in 0..20 {
            let title = format!("desktop.app_tabs.tab.{index}");
            press_tab();
            assert!(focused(&title), "expected focus on {title}");
            let bounds = shell.bounds(&title).expect("focused title bounds");
            assert!(
                bounds.x >= strip_start - 0.5 && bounds.x + TAB_WIDTH <= shell.strip_end() + 0.5
            );

            press_tab();
            let close = format!("desktop.pane.0.tab.{index}.close");
            let bounds = shell.bounds(&close).expect("close button bounds");
            assert!(!focused(&title), "focus stayed on {title}");
            assert!(
                shell.update(|_, window, _| {
                    window.rendered_scene().quads.iter().any(|quad| {
                        quad.background == close_focus
                            && (f64::from(quad.bounds.origin.x) - f64::from(bounds.x)).abs() < 0.5
                            && (f64::from(quad.bounds.origin.y) - f64::from(bounds.y)).abs() < 0.5
                            && f64::from(quad.bounds.size.width) == f64::from(bounds.width)
                            && f64::from(quad.bounds.size.height) == f64::from(bounds.height)
                    })
                }),
                "expected focus on {close}"
            );
        }
        press_tab();
        assert!(focused("desktop.app_tabs.new"));
        assert_eq!(shell.active(), (0, 20));
    }

    impl Shell {
        /// The focused control of the strip: a view, a close button, or the new tab button.
        fn focused_control(&self) -> Option<String> {
            self.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find_map(|(id, item)| {
                        let control = id.starts_with("desktop.app_tabs.tab.")
                            || (id.starts_with("desktop.pane.0.tab.") && id.ends_with(".close"))
                            || id == "desktop.app_tabs.new";
                        (item.focused && control).then(|| id.to_string())
                    })
            })
        }

        fn press_key(&self, key: &'static str) {
            let keystroke = Keystroke::parse(key).expect("key");
            self.window
                .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }));
            self.window
                .dispatch_input(PlatformInput::KeyUp(ui::KeyUpEvent { keystroke }));
            self.frame();
        }

        /// Move the focus forward until `id` has it.
        fn focus_control(&self, id: &str) {
            for _ in 0..32 {
                if self.focused_control().as_deref() == Some(id) {
                    return;
                }
                self.update(|_, window, cx| window.focus_next(cx));
                self.frame();
            }
            panic!("{id} never took the focus");
        }
    }

    #[test]
    fn shift_tab_steps_back_through_views_close_buttons_and_pinned_tabs() {
        let tab = |index: usize| format!("desktop.app_tabs.tab.{index}");
        let close = |index: usize| format!("desktop.pane.0.tab.{index}.close");
        // (pinned tabs of two, focus order back from the new tab button)
        for (pinned, expected) in [
            (vec![true], vec![close(1), tab(1), tab(0)]),
            (vec![true, true], vec![tab(1), tab(0)]),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_app_tab(DocViewMode::Page);
            for (index, pin) in pinned.iter().enumerate() {
                state.split.panes[0].set_tab_pinned(index, *pin);
            }
            let shell = Shell::with_state(state);
            shell.focus_control("desktop.app_tabs.new");
            let mut order = Vec::new();
            for _ in &expected {
                shell.press_key("shift-tab");
                order.extend(shell.focused_control());
            }
            assert_eq!(order, expected, "{pinned:?}");
            // The first tab leads out of the strip instead of back into it.
            shell.press_key("shift-tab");
            assert_eq!(shell.focused_control(), None, "{pinned:?}");
        }

        // A split tab steps back from its close button to its second view, and Enter shows
        // the pane of that view.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_app_tab(DocViewMode::Page);
        let scope = state.current_scope();
        let owner = state.split.panes[0].active_tab().id;
        state.split.open_all_docs_beside_app_tab(scope, owner);
        let shell = Shell::with_state(state);
        shell.focus_control(&tab(1));
        for (key, expected) in [
            ("tab", "desktop.app_tabs.tab.1.view.1".to_owned()),
            ("tab", close(1)),
            ("shift-tab", "desktop.app_tabs.tab.1.view.1".to_owned()),
        ] {
            shell.press_key(key);
            assert_eq!(shell.focused_control().as_deref(), Some(expected.as_str()));
        }
        shell.press_key("enter");
        assert_eq!(shell.update(|shell, _, _| shell.state.split.active_pane), 1);
    }

    #[test]
    fn the_middle_button_closes_a_tab_only_on_release_over_the_pressed_view() {
        let pinned = "desktop.app_tabs.tab.0";
        let left = "desktop.app_tabs.tab.1";
        let right = "desktop.app_tabs.tab.1.view.1";
        let single = "desktop.app_tabs.tab.2";
        for (down, up, closed) in [
            (left, left, Some(1)),
            (right, right, Some(1)),
            (left, right, None),
            (left, single, None),
            (pinned, pinned, Some(0)),
            (single, single, Some(2)),
        ] {
            let shell = Shell::with_tabs_in(ThemeMode::Light, 3, 0);
            shell.press(single, MouseButton::Right);
            shell.click("desktop.app_tabs.menu.pin");
            shell.press(left, MouseButton::Right);
            shell.click("desktop.app_tabs.menu.split");
            let mut expected = shell.tab_ids();
            if let Some(index) = closed {
                expected.remove(index);
            }
            let position = |id| {
                let b = shell
                    .bounds(id)
                    .unwrap_or_else(|| panic!("missing tab view {id}"));
                point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
            };
            for (position, pressed) in [(position(down), true), (position(up), false)] {
                shell.pointer(position, (!pressed).then_some(MouseButton::Middle));
                shell.window.dispatch_input(if pressed {
                    PlatformInput::MouseDown(ui::MouseDownEvent {
                        button: MouseButton::Middle,
                        position,
                        modifiers: ui::Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    })
                } else {
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Middle,
                        position,
                        modifiers: ui::Modifiers::default(),
                        click_count: 1,
                    })
                });
            }
            shell.frame();
            assert_eq!(shell.tab_ids(), expected, "{down} -> {up}");
        }
    }

    #[test]
    fn tab_and_shift_tab_visit_every_tab_in_order() {
        let shell = Shell::with_tabs(20);
        let tab_id = |index| format!("desktop.app_tabs.tab.{index}");
        let new = "desktop.app_tabs.new";
        let focused = || {
            shell.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .iter()
                    .find_map(|(id, item)| {
                        (item.focused && (id.starts_with("desktop.app_tabs.tab.") || id == new))
                            .then(|| id.to_string())
                    })
            })
        };
        let press = |key| {
            shell
                .window
                .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: Keystroke::parse(key).expect("tab key"),
                    is_held: false,
                    prefer_character_input: false,
                }));
            shell.frame();
        };

        for _ in 0..32 {
            shell.update(|_, window, cx| window.focus_next(cx));
            shell.frame();
            if focused().as_deref() == Some("desktop.app_tabs.tab.0") {
                break;
            }
        }
        let mut forward = Vec::new();
        for _ in 0..41 {
            if let Some(id) = focused() {
                if id == new {
                    break;
                }
                forward.push(id);
            }
            press("tab");
        }
        assert_eq!(forward, (0..20).map(tab_id).collect::<Vec<_>>());
        assert_eq!(focused().as_deref(), Some(new));

        // Enter from the new tab button while the last tab is outside the mounted range.
        shell.wheel(1_000_000.0, 0.0);
        assert_eq!(focused().as_deref(), Some(new));
        assert!(!shell.mounted_tabs().contains(&19));

        let mut reverse = Vec::new();
        for _ in 0..40 {
            press("shift-tab");
            if let Some(id) = focused() {
                reverse.push(id);
            }
        }
        assert_eq!(reverse, (0..20).rev().map(tab_id).collect::<Vec<_>>());
        assert_eq!(shell.active(), (0, 20));
    }

    fn rgb(color: ui::Hsla) -> [f32; 3] {
        let color = ui::Rgba::from(color);
        [color.r * 255.0, color.g * 255.0, color.b * 255.0]
    }

    /// `top` with its alpha over the opaque `bottom`.
    fn over(top: ui::Hsla, bottom: [f32; 3]) -> [f32; 3] {
        let alpha = ui::Rgba::from(top).a;
        let top = rgb(top);
        std::array::from_fn(|i| top[i] * alpha + bottom[i] * (1.0 - alpha))
    }

    fn assert_pixel(image: &image::RgbaImage, (x, y): (f32, f32), expected: [f32; 3], what: &str) {
        let pixel = image.get_pixel(x as u32, y as u32).0;
        let close = (0..3).all(|i| (f32::from(pixel[i]) - expected[i]).abs() <= 2.0);
        assert!(
            close,
            "{what} at ({x}, {y}): {pixel:?}, expected {expected:?}"
        );
    }

    #[test]
    fn active_tab_ring_lies_outside_the_tab_in_both_themes() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let shell = Shell::with_tabs_in(theme, 3, 1);
            let image = shell.image();
            let strip = rgb(crate::palette_for(theme).bg_sidebar);
            let ring = over(app_tab_border(theme), strip);
            let active = rgb(app_tab_background(theme, true));
            let inactive = rgb(app_tab_background(theme, false));
            let title = shell.bounds("desktop.app_tabs.tab.1").expect("active tab");
            // The close button fills the last 24px of the tab.
            let (left, right) = (title.x, title.x + title.width + 24.0);
            let (top, bottom) = (title.y, title.y + title.height);
            let middle = top + title.height / 2.0;
            let center = left + 100.0;
            for (point, expected, what) in [
                ((left, middle), active, "inner start edge"),
                ((right - 1.0, top + 6.0), active, "inner end edge"),
                ((center, top), active, "inner top edge"),
                ((left - 1.0, middle), ring, "outer start edge"),
                ((right, middle), ring, "outer end edge"),
                ((center, top - 1.0), ring, "outer top edge"),
                ((center, bottom), ring, "outer bottom edge"),
                ((left - 2.0, middle), strip, "gap before the tab"),
                ((right + 1.0, middle), strip, "gap after the tab"),
                ((center, top - 2.0), strip, "strip above the tab"),
                ((left - TAB_GAP - 1.0, middle), inactive, "inactive tab end"),
                (
                    (left - TAB_GAP, middle),
                    strip,
                    "no ring after the inactive tab",
                ),
            ] {
                assert_pixel(&image, point, expected, &format!("{theme:?} {what}"));
            }
        }
    }

    impl Shell {
        fn press(&self, id: &str, button: MouseButton) {
            let b = self.bounds(id).expect(id);
            let position = point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
            self.pointer(position, None);
            self.window
                .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
                    button,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
            self.frame();
        }

        fn key(&self, key: &'static str) {
            self.app.update(|cx| {
                ui::AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    })
                    .expect("desktop window");
            });
            self.frame();
        }

        fn has(&self, id: &str) -> bool {
            self.bounds(id).is_some()
        }

        /// Whether the close glyph paints: its center differs from the corner of its button.
        fn close_glyph(&self, index: usize) -> bool {
            let b = self
                .bounds(&format!("desktop.pane.0.tab.{index}.close"))
                .expect("close button");
            let image = self.image();
            let pixel = |x: f32, y: f32| *image.get_pixel(x as u32, y as u32);
            pixel(b.x + b.width / 2.0, b.y + b.height / 2.0) != pixel(b.x + 1.0, b.y + 1.0)
        }

        fn pinned(&self) -> Vec<bool> {
            self.update(|shell, _, _| {
                shell.state.split.panes[0]
                    .tabs
                    .iter()
                    .map(|tab| tab.pinned)
                    .collect()
            })
        }
    }

    #[test]
    fn tab_menu_pins_splits_separates_and_closes_while_hover_shows_the_close_button() {
        let shell = Shell::with_tabs_in(ThemeMode::Light, 3, 0);
        let tab = |index: usize| format!("desktop.app_tabs.tab.{index}");
        // The close button of an inactive tab shows only under the pointer.
        assert!(shell.close_glyph(0));
        assert!(!shell.close_glyph(2));
        let inactive = shell.bounds(&tab(2)).unwrap();
        shell.pointer(
            point(px(inactive.x + 4.0), px(inactive.y + inactive.height / 2.0)),
            None,
        );
        assert!(shell.close_glyph(2));

        // Escape and a click outside dismiss the menu.
        shell.press(&tab(2), MouseButton::Right);
        assert!(shell.has("desktop.app_tabs.menu"));
        for item in ["pin", "duplicate", "split", "close", "close_others"] {
            assert!(
                shell.has(&format!("desktop.app_tabs.menu.{item}")),
                "{item}"
            );
        }
        shell.key("escape");
        assert!(!shell.has("desktop.app_tabs.menu"));
        shell.press(&tab(2), MouseButton::Right);
        shell.click("desktop.app_tabs.menu.dismiss");
        assert!(!shell.has("desktop.app_tabs.menu"));

        // A pinned tab moves first, shrinks to its icon width, and has no close button.
        shell.press(&tab(2), MouseButton::Right);
        shell.click("desktop.app_tabs.menu.pin");
        assert_eq!(shell.pinned(), [true, false, false]);
        assert_eq!(shell.bounds(&tab(0)).unwrap().width, PINNED_TAB_WIDTH);
        assert!(!shell.has("desktop.pane.0.tab.0.close"));
        shell.press(&tab(0), MouseButton::Right);
        assert!(shell.has("desktop.app_tabs.menu.unpin"));
        shell.key("escape");

        // Open in split view adds a view to the tab; a click on it focuses that pane.
        shell.press(&tab(1), MouseButton::Right);
        shell.click("desktop.app_tabs.menu.split");
        assert!(shell.has("desktop.app_tabs.tab.1.view.1"));
        shell.click("desktop.app_tabs.tab.1.view.1");
        assert_eq!(shell.update(|shell, _, _| shell.state.split.active_pane), 1);
        assert_eq!(shell.active(), (1, 3));
        shell.press("desktop.app_tabs.tab.1.view.1", MouseButton::Right);
        assert!(shell.has("desktop.app_tabs.menu.separate"));
        shell.click("desktop.app_tabs.menu.separate");
        assert!(!shell.has("desktop.app_tabs.tab.1.view.1"));
        assert_eq!(shell.active(), (3, 4));

        // The middle button closes any tab, the pinned one too.
        shell.press(&tab(0), MouseButton::Middle);
        assert_eq!(shell.pinned(), [false, false, false]);
        shell.press(&tab(0), MouseButton::Right);
        shell.click("desktop.app_tabs.menu.close_others");
        assert_eq!(shell.active(), (0, 1));
        shell.press(&tab(0), MouseButton::Right);
        assert!(!shell.has("desktop.app_tabs.menu.close"));
    }

    #[test]
    fn tab_menu_labels_follow_the_shell_language() {
        use affine_i18n::Key;
        use ui_i18n::Locale;
        for (language, locale) in [("zh-Hans", Locale::ZhHans), ("en", Locale::En)] {
            let shell = Shell::with_tabs(3);
            shell.update(|shell, _, cx| {
                shell.state.display_language = language.into();
                cx.notify();
            });
            shell.frame();
            let check = |item, key: Key| {
                let id = format!("desktop.app_tabs.menu.{item}");
                let text = shell.update(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(&id)
                        .and_then(|element| element.text.clone())
                });
                assert_eq!(text.as_deref(), Some(key.t(locale)), "{id} {language}");
            };
            let tab = "desktop.app_tabs.tab.0";
            shell.press(tab, MouseButton::Right);
            for (item, key) in [
                ("pin", Key::DesktopTabMenuPin),
                ("duplicate", Key::DesktopTabMenuDuplicate),
                ("split", Key::ShellWorkbenchOpenInSplitView),
                ("close", Key::DesktopTabMenuClose),
                ("close_others", Key::DesktopTabMenuCloseOthers),
            ] {
                check(item, key);
            }
            shell.click("desktop.app_tabs.menu.pin");
            shell.press(tab, MouseButton::Right);
            check("unpin", Key::DesktopTabMenuUnpin);
            shell.click("desktop.app_tabs.menu.unpin");
            shell.press(tab, MouseButton::Right);
            shell.click("desktop.app_tabs.menu.split");
            shell.press("desktop.app_tabs.tab.0.view.1", MouseButton::Right);
            check("separate", Key::DesktopTabMenuSeparate);
        }
    }

    #[test]
    fn tab_menu_rows_keep_one_line_and_a_resize_closes_it_without_taking_the_focus() {
        let mut shell = Shell::with_tabs(3);
        let tab = "desktop.app_tabs.tab.0";
        let shell_focused =
            |shell: &Shell| shell.update(|shell, window, _| shell.focus_handle.is_focused(window));

        // A resize closes the menu, and the shell takes the focus back from the menu.
        shell.press(tab, MouseButton::Right);
        assert!(shell.has("desktop.app_tabs.menu"));
        shell.window.resize(size(px(1400.0), px(820.0)));
        shell.frame();
        assert!(!shell.has("desktop.app_tabs.menu"));
        assert!(shell_focused(&shell));

        // A focus that moved away from the menu stays where it is.
        shell.press(tab, MouseButton::Right);
        assert!(shell.has("desktop.app_tabs.menu"));
        let field = shell.update(|_, window, cx| {
            let field = cx.focus_handle();
            window.focus(&field, cx);
            field
        });
        shell.window.resize(size(px(1280.0), px(800.0)));
        shell.frame();
        assert!(!shell.has("desktop.app_tabs.menu"));
        assert!(shell.update(|_, window, _| field.is_focused(window)));
        assert!(!shell_focused(&shell));

        // Each row keeps one line inside the panel, which keeps its 0.27.5 Menu metrics.
        shell.press(tab, MouseButton::Right);
        let menu = shell.bounds("desktop.app_tabs.menu").expect("tab menu");
        assert_eq!(
            menu.width,
            crate::widgets::menu_item::MENU_MIN_WIDTH,
            "{menu:?}"
        );
        for item in ["pin", "duplicate", "close", "close_others"] {
            let row = shell
                .bounds(&format!("desktop.app_tabs.menu.{item}"))
                .expect(item);
            assert_eq!(
                row.height,
                crate::widgets::menu_item::MENU_ROW_HEIGHT,
                "{item}"
            );
            assert!(
                row.x + row.width <= menu.x + menu.width,
                "{item}: {row:?} {menu:?}"
            );
        }
    }

    #[test]
    fn app_tab_focus_follows_its_tab_when_an_earlier_tab_closes_and_after_scrolling() {
        let shell = Shell::with_tabs(20);
        for _ in 0..32 {
            shell.update(|_, window, cx| window.focus_next(cx));
            shell.frame();
            if shell.focused_tab().as_deref() == Some("desktop.app_tabs.tab.5") {
                break;
            }
        }
        assert_eq!(
            shell.focused_tab().as_deref(),
            Some("desktop.app_tabs.tab.5")
        );
        let focused = shell.tab_ids()[5];

        // Close an earlier tab: the focus stays on the same tab at its new position.
        shell.update(|shell, _, cx| {
            assert!(shell.state.split.panes[0].close_tab(2));
            cx.notify();
        });
        shell.frame();
        assert_eq!(shell.tab_ids()[4], focused);
        assert_eq!(
            shell.focused_tab().as_deref(),
            Some("desktop.app_tabs.tab.4")
        );
        shell.update(|_, window, cx| window.focus_next(cx));
        shell.frame();
        shell.update(|_, window, cx| window.focus_next(cx));
        shell.frame();
        assert_eq!(
            shell.focused_tab().as_deref(),
            Some("desktop.app_tabs.tab.5")
        );

        // A tab that scrolls out and back keeps its identity: a click selects that tab.
        shell.wheel(-1_000_000.0, 0.0);
        assert!(!shell.mounted_tabs().contains(&4));
        shell.wheel(1_000_000.0, 0.0);
        shell.click("desktop.app_tabs.tab.4");
        let (active, count) = shell.active();
        assert_eq!((active, count), (4, 19));
        assert_eq!(shell.tab_ids()[active], focused);
    }

    #[test]
    fn three_pane_dividers_show_a_primary_line_and_glow_on_hover_and_while_resizing() {
        // `button/primary` of the web theme, the same in both themes.
        const PRIMARY: [f32; 3] = [30.0, 150.0, 235.0];
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_split("doc-sync");
            state.open_doc_in_split("doc-arch");
            assert_eq!(state.split.panes.len(), 3);
            let shell = Shell::with_state(state);
            let handle = shell.bounds("desktop.split.resize.0").expect("divider");
            assert_eq!(handle.width, RESIZE_HIT_WIDTH);
            let row = handle.y + 200.0;
            let center = point(px(handle.x + handle.width / 2.0), px(row));
            let pixel = |image: &image::RgbaImage, x: f32| image.get_pixel(x as u32, row as u32).0;
            let is_primary =
                |p: [u8; 4]| (0..3).all(|i| (f32::from(p[i]) - PRIMARY[i]).abs() <= 3.0);
            // Columns of the divider hit area that show the primary color.
            let line = |image: &image::RgbaImage, left: f32| {
                (0..RESIZE_HIT_WIDTH as u32)
                    .filter(|&dx| is_primary(pixel(image, left + dx as f32)))
                    .count()
            };
            // Whether the glow tints the column `dx` pixels past the hit area.
            let glow = |rest: &image::RgbaImage, image: &image::RgbaImage, left: f32, dx: f32| {
                let x = left + RESIZE_HIT_WIDTH + dx;
                let (a, b) = (pixel(rest, x), pixel(image, x));
                (0..3).any(|i| a[i] != b[i])
            };
            let changed = |a: &image::RgbaImage, b: &image::RgbaImage, left: f32| {
                (-30..38).any(|dx| pixel(a, left + dx as f32) != pixel(b, left + dx as f32))
            };

            shell.pointer(point(px(handle.x - 200.0), px(row)), None);
            let rest = shell.image();
            assert_eq!(line(&rest, handle.x), 0, "{theme:?} at rest");
            shell.pointer(center, None);
            let hovered = shell.image();
            let width = line(&hovered, handle.x);
            assert!((2..=3).contains(&width), "{theme:?} hover: {width} columns");
            assert!(glow(&rest, &hovered, handle.x, 4.0), "{theme:?} hover glow");

            // While the drag runs the capture layer covers the divider: the line stays.
            shell.button(center, true);
            let target = point(px(handle.x + handle.width / 2.0 + 40.0), px(row));
            shell.pointer(target, Some(MouseButton::Left));
            let moved = shell
                .bounds("desktop.split.resize.0")
                .expect("moved divider");
            assert!(moved.x > handle.x + 30.0, "{moved:?}");
            let dragging = shell.image();
            shell.button(target, false);
            shell.pointer(point(px(moved.x - 200.0), px(row)), None);
            let released = shell.image();
            let width = line(&dragging, moved.x);
            assert!((2..=3).contains(&width), "{theme:?} drag: {width} columns");
            assert!(
                glow(&released, &dragging, moved.x, 4.0),
                "{theme:?} drag glow"
            );
            assert_eq!(line(&released, moved.x), 0, "{theme:?} released");
            assert!(
                !changed(&released, &dragging, moved.x - 200.0),
                "{theme:?} glow bounds"
            );
            let beside = shell
                .bounds("desktop.split.resize.1")
                .expect("second divider");
            assert_eq!(line(&dragging, beside.x), 0, "{theme:?} second divider");
            assert!(
                !changed(&released, &dragging, beside.x),
                "{theme:?} the second divider stays plain"
            );
        }
    }

    struct MemoryTabStore(std::cell::RefCell<std::collections::BTreeMap<String, String>>);

    impl crate::workbench::LocalDocStore for MemoryTabStore {
        fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
        fn delete_doc(&self, _: &str, _: &str) {}
        fn set_route(&self, _: &str, _: Option<&str>) {}
        fn set_tabs(&self, workspace_id: &str, tabs: &str) {
            self.0
                .borrow_mut()
                .insert(workspace_id.to_owned(), tabs.to_owned());
        }
        fn tabs(&self, workspace_id: &str) -> Option<String> {
            self.0.borrow().get(workspace_id).cloned()
        }
    }

    fn seeded_tab_shell(theme: ThemeMode, routes: &[&str], active: usize) -> Shell {
        use crate::split_view::DesktopRoute;

        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        for doc_id in routes.iter().skip(1) {
            state.open_app_tab(DocViewMode::Page);
            state.navigate_active_pane(DesktopRoute::Doc((*doc_id).to_owned()));
        }
        state.split.panes[0].select_tab(active);
        state.split.sync_app_tab();
        Shell::with_state(state)
    }

    fn drag_tab_step(shell: &Shell, from: &str, to_x: f32) {
        let start = shell.bounds(from).expect(from);
        let y = start.y + start.height / 2.0;
        let down = point(px(start.x + start.width / 2.0), px(y));
        shell.pointer(down, None);
        shell.button(down, true);
        shell.pointer(point(px(to_x), px(y)), Some(MouseButton::Left));
    }

    #[test]
    fn dragging_unpinned_tab_reorders_strip_preserves_active_tab_and_updates_saved_tabs() {
        use crate::{split_view::DesktopRoute, workbench::local_workspace::LocalDocStore};

        let store = std::rc::Rc::new(MemoryTabStore(Default::default()));
        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-02", 1_000)
                .expect("open local showcase");
        let ws_id = state.store.active_workspace().id.clone();
        state.navigate_active_pane(DesktopRoute::AllDocs);
        for doc_id in ["doc-arch", "doc-sync"] {
            state.open_app_tab(DocViewMode::Page);
            state.navigate_active_pane(DesktopRoute::Doc(doc_id.to_owned()));
        }
        state.split.panes[0].select_tab(1);
        state.split.sync_app_tab();
        let shell = Shell::with_state(state);
        shell.update(|view, _, cx| {
            view.bind_local_workspaces(sessions, store.clone(), 1_000, cx);
        });
        shell.frame();

        let ids_before = shell.tab_ids();
        let active_id = ids_before[1];
        let b_bounds = shell.bounds("desktop.app_tabs.tab.1").expect("tab 1");
        let target_x = b_bounds.x + b_bounds.width * 0.75;
        drag_tab_step(&shell, "desktop.app_tabs.tab.0", target_x);

        let indicator = shell
            .bounds("desktop.app_tabs.drop_indicator")
            .expect("drop indicator");
        assert_eq!(indicator.width, 2.0);
        assert!(
            indicator.x > b_bounds.x + b_bounds.width
                && indicator.x < shell.bounds("desktop.app_tabs.tab.2").expect("tab 2").x,
            "indicator at {:?} should sit in gap after tab 1",
            indicator
        );
        let drag_img = shell.image();
        let accent = rgb(crate::palette_for(ThemeMode::Light).accent);
        assert_pixel(
            &drag_img,
            (indicator.x + 1.0, indicator.y + indicator.height / 2.0),
            accent,
            "drop indicator accent",
        );
        let a_bounds = shell.bounds("desktop.app_tabs.tab.0").expect("dragged tab");
        let strip_bg = rgb(crate::palette_for(ThemeMode::Light).bg_sidebar);
        let faded = over(
            app_tab_background(ThemeMode::Light, false).opacity(0.6),
            strip_bg,
        );
        assert_pixel(
            &drag_img,
            (a_bounds.x + a_bounds.width - 2.0, a_bounds.y + 4.0),
            faded,
            "dragged tab reduced opacity",
        );

        let y = b_bounds.y + b_bounds.height / 2.0;
        shell.button(point(px(target_x), px(y)), false);

        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        assert_eq!(
            shell.tab_ids(),
            [ids_before[1], ids_before[0], ids_before[2]]
        );
        assert_eq!(
            shell.update(|view, _, _| view.state.split.panes[0].active_tab().id),
            active_id
        );
        assert_eq!(shell.active(), (0, 3));

        let saved_json = store.tabs(&ws_id).expect("saved tabs written on drop");
        assert_eq!(
            Some(saved_json.clone()),
            shell.update(|view, _, _| SavedTabs::json(&view.state.split))
        );
        let mut restored = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        restored.restore_saved_tabs(|id| (id == ws_id).then(|| saved_json.clone()));
        let routes: Vec<_> = restored.split.panes[0]
            .tabs
            .iter()
            .map(|tab| tab.route.clone())
            .collect();
        assert_eq!(
            routes,
            vec![
                DesktopRoute::Doc("doc-arch".into()),
                DesktopRoute::AllDocs,
                DesktopRoute::Doc("doc-sync".into()),
            ]
        );
        assert_eq!(restored.split.panes[0].active_tab, 0);

        if let Some(dir) = std::env::var_os("AFFINE_TAB_DRAG_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).expect("evidence dir");
            for theme in [ThemeMode::Light, ThemeMode::Dark] {
                let tag = match theme {
                    ThemeMode::Light => "light",
                    ThemeMode::Dark => "dark",
                };
                let mut ev_state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                ev_state.navigate_active_pane(DesktopRoute::AllDocs);
                for doc_id in ["doc-arch", "doc-sync"] {
                    ev_state.open_app_tab(DocViewMode::Page);
                    ev_state.navigate_active_pane(DesktopRoute::Doc(doc_id.to_owned()));
                }
                ev_state.split.panes[0].select_tab(1);
                ev_state.split.sync_app_tab();
                let ev = Shell::with_state(ev_state);
                ev.image()
                    .save(dir.join(format!("before-{tag}.png")))
                    .expect("save before");
                let b = ev.bounds("desktop.app_tabs.tab.1").expect("tab 1");
                let tx = b.x + b.width * 0.75;
                drag_tab_step(&ev, "desktop.app_tabs.tab.0", tx);
                ev.image()
                    .save(dir.join(format!("dragging-{tag}.png")))
                    .expect("save dragging");
                ev.button(point(px(tx), px(b.y + b.height / 2.0)), false);
                ev.image()
                    .save(dir.join(format!("after-{tag}.png")))
                    .expect("save after");
            }
        }
    }

    #[test]
    fn dragging_tabs_enforces_pinned_and_unpinned_partition_boundaries() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let shell = seeded_tab_shell(theme, &["a", "doc-arch", "doc-sync", "doc-board"], 2);
            shell.update(|view, _, cx| {
                view.state.split.panes[0].set_tab_pinned(0, true);
                view.state.split.panes[0].set_tab_pinned(1, true);
                cx.notify();
            });
            shell.frame();
            let [p1, p2, u1, u2] = shell.tab_ids()[..] else {
                panic!("expected 4 tabs");
            };

            // Drag U2 all the way left over P1 -> clamped to start of unpinned section.
            let p1_b = shell.bounds("desktop.app_tabs.tab.0").expect("p1");
            let u1_b = shell.bounds("desktop.app_tabs.tab.2").expect("u1");
            drag_tab_step(&shell, "desktop.app_tabs.tab.3", p1_b.x + 8.0);
            let indicator = shell
                .bounds("desktop.app_tabs.drop_indicator")
                .expect("unpinned start indicator");
            assert!(
                indicator.x > p1_b.x + p1_b.width && indicator.x < u1_b.x,
                "{theme:?} indicator {indicator:?} must follow pin separator before u1 {u1_b:?}"
            );
            assert_pixel(
                &shell.image(),
                (indicator.x + 1.0, indicator.y + indicator.height / 2.0),
                rgb(crate::palette_for(theme).accent),
                "themed drop indicator",
            );
            shell.button(
                point(px(p1_b.x + 8.0), px(p1_b.y + p1_b.height / 2.0)),
                false,
            );
            assert_eq!(shell.tab_ids(), [p1, p2, u2, u1]);
            assert_eq!(shell.pinned(), [true, true, false, false]);

            // Drag P2 to the right over unpinned tabs -> clamped at pinned end (no-op).
            let u2_b = shell.bounds("desktop.app_tabs.tab.2").expect("u2");
            drag_tab_step(&shell, "desktop.app_tabs.tab.1", u2_b.x + u2_b.width * 0.8);
            assert!(!shell.has("desktop.app_tabs.drop_indicator"));
            shell.button(
                point(
                    px(u2_b.x + u2_b.width * 0.8),
                    px(u2_b.y + u2_b.height / 2.0),
                ),
                false,
            );
            assert_eq!(shell.tab_ids(), [p1, p2, u2, u1]);

            // Drag P2 left over P1 -> [P2, P1, U2, U1], then drag P2 right over U1 -> [P1, P2, U2, U1].
            drag_tab_step(&shell, "desktop.app_tabs.tab.1", p1_b.x + 8.0);
            shell.button(
                point(px(p1_b.x + 8.0), px(p1_b.y + p1_b.height / 2.0)),
                false,
            );
            assert_eq!(shell.tab_ids(), [p2, p1, u2, u1]);

            let u1_b = shell.bounds("desktop.app_tabs.tab.3").expect("u1");
            drag_tab_step(&shell, "desktop.app_tabs.tab.0", u1_b.x + u1_b.width * 0.8);
            let pin_end_ind = shell
                .bounds("desktop.app_tabs.drop_indicator")
                .expect("pinned end indicator");
            assert!(pin_end_ind.x < u2_b.x, "pinned drop stays before unpinned");
            shell.button(
                point(
                    px(u1_b.x + u1_b.width * 0.8),
                    px(u1_b.y + u1_b.height / 2.0),
                ),
                false,
            );
            assert_eq!(shell.tab_ids(), [p1, p2, u2, u1]);
            assert_eq!(shell.pinned(), [true, true, false, false]);
        }
    }

    #[test]
    fn sub_threshold_click_switches_tab_and_split_view_and_escape_cancels_drag() {
        let shell = seeded_tab_shell(ThemeMode::Light, &["a", "doc-arch", "doc-sync"], 2);
        let [t0, t1, t2] = shell.tab_ids()[..] else {
            panic!("expected 3 tabs");
        };
        shell.update(|view, _, cx| {
            let scope = view.state.current_scope();
            view.state.split.open_all_docs_beside_app_tab(scope, t1);
            cx.notify();
        });
        shell.frame();

        // < 6px jitter on a split view still activates that tab and pane.
        let view1 = shell
            .bounds("desktop.app_tabs.tab.1.view.1")
            .expect("split view 1");
        let y = view1.y + view1.height / 2.0;
        let down = point(px(view1.x + view1.width / 2.0), px(y));
        shell.pointer(down, None);
        shell.button(down, true);
        let jitter = point(px(f32::from(down.x) + 4.0), px(y));
        shell.pointer(jitter, Some(MouseButton::Left));
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(jitter, false);
        assert_eq!(shell.active(), (1, 3));
        assert_eq!(shell.update(|view, _, _| view.state.split.active_pane), 1);
        assert_eq!(shell.tab_ids(), [t0, t1, t2]);

        // < 6px click on tab 0 selects tab 0.
        let tab0 = shell.bounds("desktop.app_tabs.tab.0").expect("tab 0");
        let tab0_down = point(px(tab0.x + 20.0), px(tab0.y + tab0.height / 2.0));
        shell.pointer(tab0_down, None);
        shell.button(tab0_down, true);
        shell.pointer(
            point(
                px(f32::from(tab0_down.x) + 4.0),
                px(tab0.y + tab0.height / 2.0),
            ),
            Some(MouseButton::Left),
        );
        shell.button(
            point(
                px(f32::from(tab0_down.x) + 4.0),
                px(tab0.y + tab0.height / 2.0),
            ),
            false,
        );
        assert_eq!(shell.active(), (0, 3));

        // Pressing on close button and dragging > 6px does not start tab drag.
        let close0 = shell.bounds("desktop.pane.0.tab.0.close").expect("close 0");
        let close_down = point(
            px(close0.x + close0.width / 2.0),
            px(close0.y + close0.height / 2.0),
        );
        shell.pointer(close_down, None);
        shell.button(close_down, true);
        shell.pointer(
            point(
                px(f32::from(close_down.x) + 40.0),
                px(close0.y + close0.height / 2.0),
            ),
            Some(MouseButton::Left),
        );
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(
            point(
                px(f32::from(close_down.x) + 40.0),
                px(close0.y + close0.height / 2.0),
            ),
            false,
        );
        assert_eq!(shell.tab_ids(), [t0, t1, t2]);

        // Dragging a split composite tab past tab 0 moves all its views together.
        let tab0 = shell.bounds("desktop.app_tabs.tab.0").expect("tab 0");
        drag_tab_step(&shell, "desktop.app_tabs.tab.1", tab0.x + 8.0);
        assert!(shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(
            point(px(tab0.x + 8.0), px(tab0.y + tab0.height / 2.0)),
            false,
        );
        assert_eq!(shell.tab_ids(), [t1, t0, t2]);
        assert!(shell.has("desktop.app_tabs.tab.0.view.1"));
        assert_eq!(shell.active(), (1, 3));

        // Dragging past threshold and pressing Escape cancels drag and preserves order.
        let tab0_after = shell.bounds("desktop.app_tabs.tab.0").expect("tab 0 after");
        drag_tab_step(&shell, "desktop.app_tabs.tab.1", tab0_after.x + 8.0);
        assert!(shell.has("desktop.app_tabs.drop_indicator"));
        shell.key("escape");
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.pointer(
            point(
                px(tab0_after.x + 2.0),
                px(tab0_after.y + tab0_after.height / 2.0),
            ),
            Some(MouseButton::Left),
        );
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(
            point(
                px(tab0_after.x + 2.0),
                px(tab0_after.y + tab0_after.height / 2.0),
            ),
            false,
        );
        assert_eq!(shell.tab_ids(), [t1, t0, t2]);
        assert_eq!(shell.active(), (1, 3));
    }

    #[test]
    fn dragging_outside_vertical_strip_bounds_keeps_sticky_tab_target_and_clears_spacer_or_untargeted()
     {
        use crate::{split_view::DesktopRoute, workbench::local_workspace::LocalDocStore};

        let store = std::rc::Rc::new(MemoryTabStore(Default::default()));
        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-02", 1_000)
                .expect("open local showcase");
        let ws_id = state.store.active_workspace().id.clone();
        state.navigate_active_pane(DesktopRoute::AllDocs);
        for doc_id in ["doc-arch", "doc-sync"] {
            state.open_app_tab(DocViewMode::Page);
            state.navigate_active_pane(DesktopRoute::Doc(doc_id.to_owned()));
        }
        state.split.panes[0].select_tab(1);
        state.split.sync_app_tab();
        let shell = Shell::with_state(state);
        shell.update(|view, _, cx| {
            view.bind_local_workspaces(sessions, store.clone(), 1_000, cx);
        });
        shell.frame();

        let ids_before = shell.tab_ids();
        let saved_before = store.tabs(&ws_id).expect("initial saved tabs");
        let tab0 = shell.bounds("desktop.app_tabs.tab.0").expect("tab 0");
        let tab1 = shell.bounds("desktop.app_tabs.tab.1").expect("tab 1");
        let tab2 = shell.bounds("desktop.app_tabs.tab.2").expect("tab 2");
        let strip_y = tab1.y + tab1.height / 2.0;
        let b_right_x = tab1.x + tab1.width * 0.75;
        let c_right_x = tab2.x + tab2.width * 0.75;
        let spacer_x = tab2.x + tab2.width + 60.0;

        // 1. Drag straight down from tab A into body, then horizontally under C and release:
        // no target was ever hit, so order stays [A, B, C] and SavedTabs is unchanged.
        let a_down = point(px(tab0.x + tab0.width / 2.0), px(strip_y));
        shell.pointer(a_down, None);
        shell.button(a_down, true);
        shell.pointer(point(a_down.x, px(300.0)), Some(MouseButton::Left));
        shell.pointer(point(px(c_right_x), px(300.0)), Some(MouseButton::Left));
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(point(px(c_right_x), px(300.0)), false);
        assert_eq!(shell.tab_ids(), ids_before);
        assert_eq!(store.tabs(&ws_id).as_deref(), Some(saved_before.as_str()));

        // 2. Drag into trailing spacer (non-sticky), leave into body (clears), return to strip
        // (recovers), then leave again and release in body: leaves [A, B, C] unchanged.
        drag_tab_step(&shell, "desktop.app_tabs.tab.0", spacer_x);
        assert!(shell.has("desktop.app_tabs.drop_indicator"));
        shell.pointer(point(px(spacer_x), px(300.0)), Some(MouseButton::Left));
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.pointer(point(px(spacer_x), px(strip_y)), Some(MouseButton::Left));
        assert!(shell.has("desktop.app_tabs.drop_indicator"));
        shell.pointer(point(px(c_right_x), px(300.0)), Some(MouseButton::Left));
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        shell.button(point(px(c_right_x), px(300.0)), false);
        assert_eq!(shell.tab_ids(), ids_before);
        assert_eq!(store.tabs(&ws_id).as_deref(), Some(saved_before.as_str()));

        // 3. Drag A over B's right half (sticky tab target after B), then move down into body
        // and horizontally under C and release: body horizontal motion does not overwrite the
        // sticky target, so A drops after B -> [B, A, C] and persists to SavedTabs.
        drag_tab_step(&shell, "desktop.app_tabs.tab.0", b_right_x);
        let sticky_ind = shell
            .bounds("desktop.app_tabs.drop_indicator")
            .expect("sticky indicator after B");
        assert!(sticky_ind.x > tab1.x + tab1.width && sticky_ind.x < tab2.x);
        shell.pointer(point(px(b_right_x), px(300.0)), Some(MouseButton::Left));
        shell.pointer(point(px(c_right_x), px(300.0)), Some(MouseButton::Left));
        let kept_ind = shell
            .bounds("desktop.app_tabs.drop_indicator")
            .expect("sticky indicator preserved in body");
        assert_eq!(kept_ind.x, sticky_ind.x);
        shell.button(point(px(c_right_x), px(300.0)), false);
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        assert_eq!(
            shell.tab_ids(),
            [ids_before[1], ids_before[0], ids_before[2]]
        );
        assert_eq!(
            store.tabs(&ws_id),
            shell.update(|view, _, _| SavedTabs::json(&view.state.split))
        );
    }

    fn saved_tab_shell(
        count: usize,
    ) -> anyhow::Result<(Shell, std::rc::Rc<MemoryTabStore>, String)> {
        use crate::split_view::DesktopRoute;

        let store = std::rc::Rc::new(MemoryTabStore(Default::default()));
        let (mut state, sessions) = DesktopAppState::open_local(
            &Default::default(),
            ThemeMode::Light,
            "2026-12-02",
            1_000,
        )?;
        let ws_id = state.store.active_workspace().id.clone();
        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".to_owned()));
        for index in 1..count {
            state.open_app_tab(DocViewMode::Page);
            if index == 3 {
                state.navigate_active_pane(DesktopRoute::Doc("doc-sync".to_owned()));
            }
        }
        state.split.panes[0].select_tab(0);
        state.split.sync_app_tab();
        let shell = Shell::with_state(state);
        shell.update(|view, _, cx| {
            view.bind_local_workspaces(sessions, store.clone(), 1_000, cx);
        });
        shell.frame();
        Ok((shell, store, ws_id))
    }

    #[test]
    fn dragging_left_of_scrolled_tab_viewport_keeps_only_sticky_targets() -> anyhow::Result<()> {
        use anyhow::Context as _;

        use crate::workbench::LocalDocStore;

        let (shell, store, ws_id) = saved_tab_shell(12)?;
        let ids_before = shell.tab_ids();
        let saved_before = Some(store.tabs(&ws_id).context("initial saved tabs")?);
        let first = shell
            .bounds("desktop.app_tabs.tab.0")
            .context("first tab")?;
        shell.wheel(-300.0, 0.0);
        let scrolled_first = shell
            .bounds("desktop.app_tabs.tab.0")
            .context("overscan tab")?;
        assert_eq!(scrolled_first.x, first.x - 300.0);

        let back = shell
            .bounds("desktop.topbar.nav_back")
            .context("back button")?;
        let nav_x = back.x + back.width / 2.0;
        let target = shell
            .bounds("desktop.app_tabs.tab.4")
            .context("visible tab")?;
        let nav = point(px(nav_x), px(target.y + target.height / 2.0));
        assert!(nav_x < first.x - 20.0);

        for target_x in [
            nav_x,
            shell.bounds("desktop.app_tabs.new").context("new tab")?.x + 8.0,
        ] {
            drag_tab_step(&shell, "desktop.app_tabs.tab.3", target_x);
            shell.pointer(nav, Some(MouseButton::Left));
            assert!(!shell.has("desktop.app_tabs.drop_indicator"));
            shell.button(nav, false);
            assert_eq!(shell.tab_ids(), ids_before);
            assert_eq!(store.tabs(&ws_id), saved_before);
        }

        drag_tab_step(
            &shell,
            "desktop.app_tabs.tab.3",
            target.x + target.width * 0.75,
        );
        let before = shell
            .bounds("desktop.app_tabs.drop_indicator")
            .context("sticky target")?;
        shell.pointer(nav, Some(MouseButton::Left));
        assert_eq!(
            shell
                .bounds("desktop.app_tabs.drop_indicator")
                .map(|bounds| bounds.x),
            Some(before.x)
        );
        shell.button(nav, false);
        let mut expected = ids_before;
        expected.swap(3, 4);
        assert_eq!(shell.tab_ids(), expected);
        let saved_after = store.tabs(&ws_id);
        assert_ne!(saved_after, saved_before);
        assert_eq!(
            saved_after,
            shell.update(|view, _, _| SavedTabs::json(&view.state.split))
        );
        Ok(())
    }

    #[test]
    fn sticky_tab_drop_survives_in_window_body_but_clears_outside_window() -> anyhow::Result<()> {
        use anyhow::Context as _;

        use crate::workbench::LocalDocStore;

        let (shell, store, ws_id) = saved_tab_shell(12)?;
        let ids_before = shell.tab_ids();
        let saved_before = Some(store.tabs(&ws_id).context("initial saved tabs")?);
        let target = shell
            .bounds("desktop.app_tabs.tab.4")
            .context("fifth tab")?;
        let target_x = px(target.x + target.width * 0.75);
        let body = point(target_x, px(150.0));
        let viewport = shell.update(|_, window, _| window.viewport_size());
        let outside_right = point(viewport.width + px(80.0), body.y);
        let drag_into_body = || -> anyhow::Result<()> {
            drag_tab_step(&shell, "desktop.app_tabs.tab.3", f32::from(target_x));
            let indicator = shell
                .bounds("desktop.app_tabs.drop_indicator")
                .context("sticky target")?;
            shell.pointer(body, Some(MouseButton::Left));
            assert_eq!(
                shell
                    .bounds("desktop.app_tabs.drop_indicator")
                    .map(|bounds| bounds.x),
                Some(indicator.x)
            );
            Ok(())
        };

        for outside in [
            outside_right,
            point(px(-40.0), body.y),
            point(px(300.0), px(-20.0)),
            point(px(300.0), viewport.height + px(40.0)),
        ] {
            drag_into_body()?;
            shell.pointer(outside, Some(MouseButton::Left));
            assert!(!shell.has("desktop.app_tabs.drop_indicator"));
            shell.button(outside, false);
            assert_eq!(shell.tab_ids(), ids_before);
            assert_eq!(store.tabs(&ws_id), saved_before);
        }

        drag_into_body()?;
        shell.button(outside_right, false);
        assert!(!shell.has("desktop.app_tabs.drop_indicator"));
        assert_eq!(shell.tab_ids(), ids_before);
        assert_eq!(store.tabs(&ws_id), saved_before);

        drag_into_body()?;
        shell.button(body, false);
        let mut expected = ids_before;
        expected.swap(3, 4);
        assert_eq!(shell.tab_ids(), expected);
        let saved_after = store.tabs(&ws_id);
        assert_ne!(saved_after, saved_before);
        assert_eq!(
            saved_after,
            shell.update(|view, _, _| SavedTabs::json(&view.state.split))
        );
        Ok(())
    }

    #[test]
    fn dragging_to_new_tab_button_moves_to_end_unless_pointer_leaves_strip() -> anyhow::Result<()> {
        use anyhow::Context as _;

        use crate::workbench::LocalDocStore;

        for (count, source, overflow) in [(3, 0, false), (12, 3, true)] {
            let (shell, store, ws_id) = saved_tab_shell(count)?;
            let ids_before = shell.tab_ids();
            let saved_before = Some(store.tabs(&ws_id).context("initial saved tabs")?);
            let first = shell
                .bounds("desktop.app_tabs.tab.0")
                .context("first tab")?;
            let content_width =
                shell.update(|view, _, _| StripLayout::new(&view.state.split).content_width());
            let viewport_width = shell.strip_end() - first.x - TAB_RING;
            assert_eq!(content_width > viewport_width, overflow);

            let source_id = format!("desktop.app_tabs.tab.{source}");
            let plus = shell.bounds("desktop.app_tabs.new").context("new tab")?;
            let plus_x = plus.x + plus.width / 2.0;
            let to = point(px(plus_x), px(plus.y + plus.height / 2.0));
            let window_right = shell.update(|_, window, _| window.viewport_size().width);
            let outside_right = point(window_right + px(80.0), to.y);
            for release in [point(to.x, px(300.0)), outside_right] {
                drag_tab_step(&shell, &source_id, plus_x);
                assert!(shell.has("desktop.app_tabs.drop_indicator"));
                shell.pointer(release, Some(MouseButton::Left));
                assert!(!shell.has("desktop.app_tabs.drop_indicator"));
                shell.button(release, false);
                assert_eq!(shell.tab_ids(), ids_before);
                assert_eq!(store.tabs(&ws_id), saved_before);
            }

            drag_tab_step(&shell, &source_id, plus_x);
            let indicator = shell
                .bounds("desktop.app_tabs.drop_indicator")
                .context("end indicator")?;
            if overflow {
                assert_eq!(indicator.x + indicator.width, shell.strip_end() - TAB_RING);
                let accent = rgb(crate::palette_for(ThemeMode::Light).accent);
                assert_pixel(
                    &shell.image(),
                    (indicator.x + 1.0, indicator.y + indicator.height / 2.0),
                    accent,
                    "overflow drop indicator accent",
                );
            }
            shell.button(to, false);
            let mut expected = ids_before;
            expected[source..].rotate_left(1);
            assert_eq!(shell.tab_ids(), expected);
            let saved_after = store.tabs(&ws_id);
            assert_ne!(saved_after, saved_before);
            assert_eq!(
                saved_after,
                shell.update(|view, _, _| SavedTabs::json(&view.state.split))
            );
        }
        Ok(())
    }

    #[test]
    fn hovering_nav_and_new_tab_buttons_shows_tooltips() {
        use std::time::Duration;
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, MouseMoveEvent, PlatformInput,
            WindowBounds, WindowOptions, point, size,
        };

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            let state = crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        platform.run_until_parked();

        let hover_assert = |target: &str, tip_id: &str, expected: &str| {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[target].bounds
                    })
                    .unwrap()
            });
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ),
                ..Default::default()
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let els = &window.frame_snapshot().elements;
                        let target_bounds = els[target].bounds;
                        let tip = els
                            .get(tip_id)
                            .unwrap_or_else(|| panic!("{tip_id} should render when hovering {target}"));
                        assert_eq!(tip.text.as_deref(), Some(expected));
                        let tb = tip.bounds;
                        assert!(tb.width > 0.0 && tb.height > 0.0);
                        assert!(tb.x >= -0.5 && tb.right() <= 1280.5);
                        assert!(tb.y >= -0.5 && tb.bottom() <= 800.5);
                        let overlaps = tb.x < target_bounds.x + target_bounds.width
                            && tb.x + tb.width > target_bounds.x
                            && tb.y < target_bounds.y + target_bounds.height
                            && tb.y + tb.height > target_bounds.y;
                        assert!(
                            !overlaps,
                            "{tip_id} {tb:?} must not overlap {target} {target_bounds:?}"
                        );
                        let gap_below = tb.y - (target_bounds.y + target_bounds.height);
                        let gap_above = target_bounds.y - (tb.y + tb.height);
                        assert!(
                            gap_below >= 4.0 || gap_above >= 4.0,
                            "{tip_id} must sit >= 4px outside {target}: tip={tb:?}, target={target_bounds:?}"
                        );
                    })
                    .unwrap();
            });
        };

        // Disabled nav_back / nav_forward suppress hover tooltips (native `<button disabled>`);
        // enabled new_tab shows its tooltip.
        for (target, tip_id) in [
            ("desktop.topbar.nav_back", "desktop.topbar.nav_back.tooltip"),
            (
                "desktop.topbar.nav_forward",
                "desktop.topbar.nav_forward.tooltip",
            ),
        ] {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[target].bounds
                    })
                    .unwrap()
            });
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                ),
                ..Default::default()
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        assert!(
                            !window.frame_snapshot().elements.contains_key(tip_id),
                            "disabled {target} must not render {tip_id}"
                        );
                    })
                    .unwrap();
            });
        }
        hover_assert(
            "desktop.app_tabs.new",
            "desktop.app_tabs.new.tooltip",
            "New tab",
        );

        // Enabled nav_back & nav_forward after building navigation history also show tooltips.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell
                        .state
                        .navigate_active_pane(crate::DesktopRoute::AllDocs);
                    shell.state.navigate_active_pane(crate::DesktopRoute::Trash);
                    assert!(shell.state.split.active_mut().go_back());
                    assert!(shell.state.split.active().can_go_back());
                    assert!(shell.state.split.active().can_go_forward());
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();

        hover_assert(
            "desktop.topbar.nav_back",
            "desktop.topbar.nav_back.tooltip",
            "Go back",
        );
        hover_assert(
            "desktop.topbar.nav_forward",
            "desktop.topbar.nav_forward.tooltip",
            "Go forward",
        );

        // Astra P1 regression: 100ms in-flight hover click on `+` shifts `+` right for the new tab;
        // staying at the old coordinates past 600ms must NOT surface a stale `New tab` tooltip,
        // and hovering the moved `+` button still shows `New tab`.
        let old_new_bounds = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.app_tabs.new"].bounds
                })
                .unwrap()
        });
        let old_pos = point(
            px(old_new_bounds.x + old_new_bounds.width * 0.5),
            px(old_new_bounds.y + old_new_bounds.height * 0.5),
        );
        headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: old_pos,
            ..Default::default()
        }));
        platform.run_until_parked();
        platform.advance_clock(Duration::from_millis(100));
        platform.run_until_parked();
        headless.dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position: old_pos,
            click_count: 1,
            ..Default::default()
        }));
        headless.dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position: old_pos,
            click_count: 1,
            ..Default::default()
        }));
        platform.run_until_parked();
        headless.request_frame();
        platform.advance_clock(Duration::from_millis(650));
        platform.run_until_parked();
        headless.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    assert!(
                        els["desktop.app_tabs.new"].bounds.x > old_new_bounds.x,
                        "`+` button should shift right after opening a second tab"
                    );
                    assert!(
                        !els.contains_key("desktop.app_tabs.new.tooltip"),
                        "stale New tab tooltip must not fire at old coordinates after `+` shifts"
                    );
                })
                .unwrap();
        });
        hover_assert(
            "desktop.app_tabs.new",
            "desktop.app_tabs.new.tooltip",
            "New tab",
        );
    }
}
