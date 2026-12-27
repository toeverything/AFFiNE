//! Drags of app tabs: one window listener reorders a tab inside its pinned or unpinned
//! section and, when the pointer leaves the strip, drops the document of the tab on a
//! sidebar target.

use std::{cell::Cell, ops::Range, rc::Rc};

use ui::{
    AnyElement, App, Bounds, DispatchPhase, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Styled, Window, canvas,
    div, point, px, size,
};

use crate::{
    dnd::{DropTarget, DropZone, app_tab_insert_index},
    split_view::{DesktopRoute, DocViewMode, PaneId, SplitLayout, TabItem},
};

use super::{
    APP_TABS_HEIGHT, DesktopPalette, DesktopShellView, StripLayout, TAB_GAP, TAB_HEIGHT, TAB_RING,
    TabStripScroll,
};

const DRAG_THRESHOLD: f32 = 6.0;
const DROP_INDICATOR_WIDTH: f32 = 2.0;

#[derive(Clone, Copy, Default)]
pub(super) struct StripBounds {
    pub(super) origin_x: f32,
    pub(super) width: f32,
    pub(super) window_width: f32,
    pub(super) window_height: f32,
    pub(super) top: f32,
    pub(super) bottom: f32,
}

impl StripBounds {
    pub(super) fn window_contains(self, x: f32, y: f32) -> bool {
        self.window_width > 0.0
            && self.window_height > 0.0
            && (0.0..=self.window_width).contains(&x)
            && (0.0..=self.window_height).contains(&y)
    }

    pub(super) fn viewport_width(self) -> f32 {
        (self.width - 2.0 * TAB_RING).max(0.0)
    }

    pub(super) fn contains_y(self, y: f32) -> bool {
        self.bottom > self.top && (self.top..=self.bottom).contains(&y)
    }
}

#[derive(Clone)]
pub(super) struct TabDrag {
    pub(super) tab_id: u64,
    /// The pane that holds the strip at the press. Tab IDs are local to a pane.
    pane: PaneId,
    origin_x: f32,
    pub(super) active: bool,
    pub(super) canceled: bool,
    pub(super) drop_index: Option<usize>,
    in_spacer: bool,
    previous_focus: Option<FocusHandle>,
}

impl TabDrag {
    pub(super) fn new(tab_id: u64, origin_x: f32, pane: PaneId) -> Self {
        Self {
            tab_id,
            pane,
            origin_x,
            active: false,
            canceled: false,
            drop_index: None,
            in_spacer: false,
            previous_focus: None,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.active && !self.canceled
    }
}

fn section_bounds(tabs: &[TabItem], tab_index: usize) -> Range<usize> {
    let pinned_count = tabs.iter().take_while(|tab| tab.pinned).count();
    if tabs[tab_index].pinned {
        0..pinned_count
    } else {
        pinned_count..tabs.len()
    }
}

/// Computes the insertion index within the dragged tab's pinned or unpinned section,
/// or `None` when dropping at `insert_at` would leave the tab order unchanged.
pub(super) fn drop_insertion_index(
    layout: &StripLayout,
    tabs: &[TabItem],
    from_index: usize,
    content_x: f32,
) -> Option<usize> {
    let section = section_bounds(tabs, from_index);
    if section.len() <= 1 {
        return None;
    }
    let (mut low, mut high) = (section.start, section.end);
    while low < high {
        let mid = (low + high) / 2;
        let (x, width) = layout.span(mid);
        if content_x < x + width * 0.5 {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    if low == from_index || low == from_index + 1 {
        None
    } else {
        Some(low)
    }
}

/// Computes the `left` offset of the `2px` drop indicator inside `desktop.app_tabs.labels`
/// (before subtracting `scroll_x`).
pub(super) fn drop_indicator_x(layout: &StripLayout, from_pinned: bool, insert_at: usize) -> f32 {
    let total = layout.count();
    let pinned_count = layout.pinned.len();
    if insert_at == 0 {
        0.0
    } else if insert_at == total {
        let (x, width) = layout.span(total - 1);
        TAB_RING + x + width - DROP_INDICATOR_WIDTH / 2.0
    } else if insert_at == pinned_count && !from_pinned {
        let (x, _) = layout.span(pinned_count);
        TAB_RING + x - TAB_GAP + (TAB_GAP - DROP_INDICATOR_WIDTH) / 2.0
    } else {
        let (x, width) = layout.span(insert_at - 1);
        TAB_RING + x + width + (TAB_GAP - DROP_INDICATOR_WIDTH) / 2.0
    }
}

/// Moves `tab_id` to `insert_at` (clamped inside its pinned/unpinned section) while keeping
/// the active tab ID and split panes unchanged. Returns `true` if the order changed.
pub(super) fn move_app_tab(
    split: &mut SplitLayout,
    (pane_id, tab_id): (PaneId, u64),
    insert_at: usize,
) -> bool {
    let pane = &mut split.panes[0];
    if pane.id != pane_id {
        return false;
    }
    let Some(from_index) = pane.tab_index(tab_id) else {
        return false;
    };
    let section = section_bounds(&pane.tabs, from_index);
    let insert_at = insert_at.clamp(section.start, section.end);
    if insert_at == from_index || insert_at == from_index + 1 {
        return false;
    }
    let active_id = pane.active_tab().id;
    let tab = pane.tabs.remove(from_index);
    let target_index = if from_index < insert_at {
        insert_at - 1
    } else {
        insert_at
    };
    pane.tabs.insert(target_index, tab);
    pane.active_tab = pane.tab_index(active_id).unwrap_or(0);
    true
}

pub(super) fn render_drop_indicator(
    layout: &StripLayout,
    drag: &TabDrag,
    tabs: &[TabItem],
    scroll_x: f32,
    viewport: f32,
    palette: DesktopPalette,
) -> Option<AnyElement> {
    if !drag.is_active() {
        return None;
    }
    let insert_at = drag.drop_index?;
    let from_pinned = tabs.iter().find(|tab| tab.id == drag.tab_id)?.pinned;
    let left = drop_indicator_x(layout, from_pinned, insert_at) - scroll_x;
    let left = if drag.in_spacer {
        left.min((TAB_RING + viewport - DROP_INDICATOR_WIDTH).max(0.0))
    } else {
        left
    };
    Some(drop_indicator(left, 0.0, palette))
}

fn drop_indicator(left: f32, top: f32, palette: DesktopPalette) -> AnyElement {
    div()
        .id("desktop.app_tabs.drop_indicator")
        .snapshot(
            ui::snap_id!("desktop.app_tabs.drop_indicator"),
            Some(ui::snap_id!("desktop.app_tabs")),
        )
        .absolute()
        .top(px(top))
        .left(px(left))
        .w(px(DROP_INDICATOR_WIDTH))
        .h(px(TAB_HEIGHT + 2.0 * TAB_RING))
        .rounded(px(DROP_INDICATOR_WIDTH))
        .bg(palette.accent)
        .into_any_element()
}

impl DesktopShellView {
    pub(crate) fn open_dragged_app_tab(
        &mut self,
        index: usize,
        route: DesktopRoute,
        mode: DocViewMode,
    ) {
        let scope = self.state.current_scope();
        let pane = &mut self.state.split.panes[0];
        pane.push_tab(scope, route, mode);
        let source = (pane.id, pane.active_tab().id);
        move_app_tab(&mut self.state.split, source, index);
        self.state.split.sync_app_tab();
    }
}

pub(super) fn entity_drop_hits(
    shell: &DesktopShellView,
    layout: &StripLayout,
    range: Range<usize>,
    scroll_x: f32,
) -> Option<impl IntoElement + use<>> {
    if !shell.dnd.is_dragging() {
        return None;
    }
    let pane = &shell.state.split.panes[0];
    let tabs: Vec<_> = range
        .map(|index| (pane.tabs[index].id, layout.span(index)))
        .collect();
    let hits = shell.dnd.hits.clone();
    Some(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let clip = bounds.intersect(&window.content_mask().bounds);
                for (tab, (x, width)) in tabs {
                    let bounds = Bounds::new(
                        point(
                            bounds.left() + px(TAB_RING + x - scroll_x - TAB_GAP / 2.0),
                            bounds.top(),
                        ),
                        size(px(width + TAB_GAP), bounds.size.height),
                    );
                    hits.push(bounds, clip, DropZone::AppTab(tab), None);
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

pub(super) fn entity_drop_indicator(
    shell: &DesktopShellView,
    layout: &StripLayout,
    scroll_x: f32,
    palette: DesktopPalette,
) -> Option<AnyElement> {
    let DropTarget {
        zone: DropZone::AppTab(id),
        edge,
        ..
    } = shell.dnd.session.as_ref()?.target.as_ref()?
    else {
        return None;
    };
    let pane = &shell.state.split.panes[0];
    let at = app_tab_insert_index(&pane.tabs, *id, *edge)?;
    let left = drop_indicator_x(layout, false, at) - scroll_x;
    Some(drop_indicator(left, 0.0, palette))
}

pub(super) fn entity_drop_spacer(
    shell: &DesktopShellView,
    palette: DesktopPalette,
) -> Option<impl IntoElement + use<>> {
    if !shell.dnd.is_dragging() {
        return None;
    }
    let hits = shell.dnd.hits.clone();
    let targeted = shell
        .dnd
        .session
        .as_ref()
        .and_then(|session| session.target.as_ref())
        .is_some_and(|target| target.zone == DropZone::AppTabsSpacer);
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        hits.push(
                            bounds,
                            window.content_mask().bounds,
                            DropZone::AppTabsSpacer,
                            None,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(targeted.then(|| {
                let top = (APP_TABS_HEIGHT - TAB_HEIGHT - 2.0 * TAB_RING) / 2.0;
                drop_indicator(-TAB_GAP, top, palette)
            })),
    )
}

fn restore_focus(
    previous_focus: Option<FocusHandle>,
    drag_focus: &FocusHandle,
    shell_entity: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    if drag_focus.is_focused(window) {
        let target = previous_focus.unwrap_or_else(|| shell_entity.read(app).focus_handle.clone());
        window.focus(&target, app);
    }
}

pub(super) fn cancel_on_escape(
    event: &KeyDownEvent,
    state: &Entity<TabStripScroll>,
    shell_entity: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    if event.keystroke.key != "escape"
        || !state
            .read(app)
            .drag
            .as_ref()
            .is_some_and(TabDrag::is_active)
    {
        return;
    }
    let (drag_focus, previous_focus) = state.update(app, |stored, cx| {
        let previous = stored.drag.as_mut().and_then(|drag| {
            drag.active = false;
            drag.canceled = true;
            drag.drop_index = None;
            drag.in_spacer = false;
            drag.previous_focus.take()
        });
        cx.notify();
        (stored.drag_focus.clone(), previous)
    });
    shell_entity.update(app, |shell, cx| shell.cancel_drag(cx));
    restore_focus(previous_focus, &drag_focus, shell_entity, window, app);
    window.prevent_default();
    app.stop_propagation();
}

/// Updates `(drop_index, in_spacer)` following JS `0.27.5-beta.4` `useDropTarget` rules:
/// tabs are `isSticky: true`, the trailing spacer is non-sticky, and moving outside the strip
/// never recalculates `drop_index` from `pointer_x`.
#[allow(clippy::too_many_arguments)]
fn next_drop_target(
    split: &SplitLayout,
    (pane_id, tab_id): (PaneId, u64),
    pointer_x: f32,
    pointer_y: f32,
    bounds: StripBounds,
    scroll_x: f32,
    current_drop: Option<usize>,
    was_in_spacer: bool,
) -> Option<(Option<usize>, bool)> {
    if !bounds.window_contains(pointer_x, pointer_y) {
        return Some((None, false));
    }
    let pane = split.panes.first().filter(|pane| pane.id == pane_id)?;
    let from_index = pane.tab_index(tab_id)?;
    let viewport_x = pointer_x - bounds.origin_x - TAB_RING;
    if !bounds.contains_y(pointer_y) || viewport_x < 0.0 {
        return Some(if was_in_spacer {
            (None, false)
        } else {
            (current_drop, false)
        });
    }
    let layout = StripLayout::new(split);
    let content_width = layout.content_width();
    let content_x = viewport_x + scroll_x;
    let in_spacer = viewport_x > bounds.viewport_width() || content_x > content_width;
    let content_x = if in_spacer {
        content_width + 1.0
    } else {
        content_x
    };
    let drop_index = drop_insertion_index(&layout, &pane.tabs, from_index, content_x);
    Some((drop_index, in_spacer))
}

pub(super) fn register_window_drag_listeners(
    window: &mut Window,
    state: Entity<TabStripScroll>,
    shell_entity: Entity<DesktopShellView>,
    strip_bounds: Rc<Cell<StripBounds>>,
) {
    let move_state = state.clone();
    let move_shell = shell_entity.clone();
    let move_bounds = strip_bounds.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, app| {
        if phase != DispatchPhase::Capture || move_state.read(app).drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            let (drag_focus, previous_focus) = move_state.update(app, |stored, cx| {
                let previous = stored.drag.take().and_then(|drag| drag.previous_focus);
                cx.notify();
                (stored.drag_focus.clone(), previous)
            });
            move_shell.update(app, |shell, cx| shell.end_tab_drag(None, window, cx));
            restore_focus(previous_focus, &drag_focus, &move_shell, window, app);
            return;
        }
        let pointer_x = f32::from(event.position.x);
        let pointer_y = f32::from(event.position.y);
        let bounds = move_bounds.get();
        if move_shell.read(app).tab_drag_canceled() {
            move_state.update(app, |stored, cx| {
                if let Some(drag) = stored.drag.as_mut().filter(|drag| !drag.canceled) {
                    (drag.active, drag.canceled) = (false, true);
                    (drag.drop_index, drag.in_spacer) = (None, false);
                    cx.notify();
                }
            });
        }
        let (drag, scroll_x, drag_focus) = {
            let stored = move_state.read(app);
            let Some(drag) = &stored.drag else {
                return;
            };
            (drag.clone(), stored.scroll_x, stored.drag_focus.clone())
        };
        if drag.canceled {
            app.stop_propagation();
            return;
        }
        // Leaving the strip starts a drag too, so a straight vertical drag can drop outside.
        let escaped = !bounds.contains_y(pointer_y);
        let active = drag.active || (pointer_x - drag.origin_x).abs() > DRAG_THRESHOLD || escaped;
        if !active {
            return;
        }
        let pane = drag.pane;
        let Some((drop_index, in_spacer)) = next_drop_target(
            &move_shell.read(app).state.split,
            (pane, drag.tab_id),
            pointer_x,
            pointer_y,
            bounds,
            scroll_x,
            drag.drop_index,
            drag.in_spacer,
        ) else {
            let previous = move_state.update(app, |stored, cx| {
                cx.notify();
                stored.drag.take().and_then(|drag| drag.previous_focus)
            });
            move_shell.update(app, |shell, cx| shell.end_tab_drag(None, window, cx));
            restore_focus(previous, &drag_focus, &move_shell, window, app);
            return;
        };
        let previous_focus = if !drag.active {
            let prev = window.focused(app);
            window.focus(&drag_focus, app);
            prev
        } else {
            None
        };
        // A target outside the strip takes the drop over the sticky tab target.
        let active_window = window.is_window_active();
        let outside = move_shell.update(app, |shell, cx| {
            shell.move_tab_drag(event.position, escaped, active_window, cx)
        });
        let (drop_index, in_spacer) = if outside {
            (None, false)
        } else {
            (drop_index, in_spacer)
        };
        move_state.update(app, |stored, cx| {
            if let Some(drag) = &mut stored.drag {
                let changed =
                    !drag.active || drag.drop_index != drop_index || drag.in_spacer != in_spacer;
                if !drag.active {
                    drag.previous_focus = previous_focus;
                }
                drag.active = true;
                drag.drop_index = drop_index;
                drag.in_spacer = in_spacer;
                if changed {
                    cx.notify();
                }
            }
        });
        app.stop_propagation();
    });

    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
        if phase != DispatchPhase::Capture
            || event.button != MouseButton::Left
            || state.read(app).drag.is_none()
        {
            return;
        }
        let (drag, drag_focus, scroll_x) = state.update(app, |stored, _| {
            (
                stored.drag.take(),
                stored.drag_focus.clone(),
                stored.scroll_x,
            )
        });
        let Some(mut drag) = drag else {
            return;
        };
        if !drag.active && !drag.canceled {
            shell_entity.update(app, |shell, cx| shell.end_tab_drag(None, window, cx));
            return;
        }
        let previous_focus = drag.previous_focus.take();
        restore_focus(previous_focus, &drag_focus, &shell_entity, window, app);
        let pointer_x = f32::from(event.position.x);
        let pointer_y = f32::from(event.position.y);
        let bounds = strip_bounds.get();
        // A cancel since the last move (a lost window focus, a modal dialog) holds too.
        let shell = shell_entity.read(app);
        let live = drag.active
            && !drag.canceled
            && window.is_window_active()
            && !shell.tab_drag_canceled()
            && !shell.workbench_input_blocked(window, app);
        let outside = (live && !bounds.contains_y(pointer_y)).then_some(event.position);
        let dropped_outside =
            shell_entity.update(app, |shell, cx| shell.end_tab_drag(outside, window, cx));
        if live && !dropped_outside && bounds.window_contains(pointer_x, pointer_y) {
            shell_entity.update(app, |shell, cx| {
                if let Some((Some(insert_at), _)) = next_drop_target(
                    &shell.state.split,
                    (drag.pane, drag.tab_id),
                    pointer_x,
                    pointer_y,
                    bounds,
                    scroll_x,
                    drag.drop_index,
                    drag.in_spacer,
                ) && move_app_tab(&mut shell.state.split, (drag.pane, drag.tab_id), insert_at)
                {
                    shell.save_local_workspaces();
                    cx.notify();
                }
            });
        }
        state.update(app, |stored, cx| {
            stored.suppressed_click_tab = Some(drag.tab_id);
            cx.notify();
        });
        app.stop_propagation();
    });
}

#[cfg(test)]
mod tests {
    use affine_client::Scope;

    use super::*;
    use crate::split_view::{DesktopRoute, DocViewMode};

    fn test_layout(pinned_count: usize, unpinned_count: usize) -> SplitLayout {
        let doc = |i: usize| DesktopRoute::Doc(format!("doc-{i}"));
        let mut layout = SplitLayout::single(
            Scope::new("u", "https://app.affine.pro", "ws"),
            doc(0),
            DocViewMode::Page,
        );
        for i in 1..(pinned_count + unpinned_count) {
            layout.panes[0].push_tab(
                Scope::new("u", "https://app.affine.pro", "ws"),
                doc(i),
                DocViewMode::Page,
            );
        }
        for i in 0..pinned_count {
            layout.panes[0].set_tab_pinned(i, true);
        }
        layout.sync_app_tab();
        layout
    }

    #[test]
    fn tab_moves_match_the_strip_pane_and_the_local_tab_id() {
        let mut split = test_layout(0, 3);
        let scope = Scope::new("u", "https://app.affine.pro", "ws");
        split.open_in_split(scope, DesktopRoute::AllDocs, DocViewMode::Page);
        let (strip, other) = (split.panes[0].id, split.panes[1].id);
        // Each pane numbers its tabs from 1, so both panes hold a tab 1.
        assert_eq!(split.panes[1].tabs[0].id, split.panes[0].tabs[0].id);
        let tab = split.panes[0].tabs[0].id;
        assert!(!move_app_tab(&mut split, (other, tab), 3));
        assert!(move_app_tab(&mut split, (strip, tab), 3));
        let ids: Vec<_> = split.panes[0].tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 3, 1]);
        // Closing the first pane moves the strip to another pane: the old pane ID misses.
        assert!(split.close_pane(0));
        assert!(!move_app_tab(&mut split, (strip, tab), 0));
        assert!(move_app_tab(&mut split, (other, tab), 0));
    }

    #[test]
    fn drop_insertion_enforces_section_boundaries_and_ignores_no_ops() {
        // [P0, P1, U2, U3]: pinned tabs stay in 0..2, unpinned tabs stay in 2..4.
        let split = test_layout(2, 2);
        let tabs = &split.panes[0].tabs;
        let strip = StripLayout::new(&split);
        let mid = |idx: usize| {
            let (x, w) = strip.span(idx);
            x + w * 0.5
        };

        for (from, content_x, expected, desc) in [
            (
                3,
                0.0,
                Some(2),
                "unpinned far left clamps to unpinned start",
            ),
            (
                3,
                mid(1),
                Some(2),
                "unpinned over pinned clamps to unpinned start",
            ),
            (3, mid(2) - 1.0, Some(2), "unpinned before U2 midpoint"),
            (3, mid(2) + 1.0, None, "unpinned in own left slot is no-op"),
            (3, mid(3) + 50.0, None, "unpinned past end is no-op"),
            (2, mid(3) + 1.0, Some(4), "unpinned U2 past U3 midpoint"),
            (2, 0.0, None, "first unpinned far left is no-op"),
            (1, 0.0, Some(0), "second pinned before first pinned"),
            (
                1,
                mid(3) + 50.0,
                None,
                "second pinned far right stays clamped",
            ),
            (
                0,
                mid(3) + 50.0,
                Some(2),
                "first pinned dragged right moves to pinned end",
            ),
            (
                0,
                mid(0) + 1.0,
                None,
                "first pinned between P0 and P1 is no-op",
            ),
        ] {
            assert_eq!(
                drop_insertion_index(&strip, tabs, from, content_x),
                expected,
                "{desc}"
            );
        }
    }
}
