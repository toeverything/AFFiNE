//! Editor actions of contributions and the panel that an action anchors at the editor.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use playground::PlaygroundView;
use playground::{HostAction, HostActionEvent, HostActionSurface};
use ui::{
    AnyElement, AnyView, App, Bounds, ContentMask, Context, Display, Element, ElementId, Entity,
    EntityId, FlexDirection, FocusHandle, GlobalElementId, InspectorElementId, KeyDownEvent,
    LayoutId, Overflow, Pixels, Style, WeakEntity, Window, div, point, prelude::*, px,
};

use super::{DocScope, EditorHandle, ShellEditors};
use crate::{
    DesktopShellView, DocInspectorTab,
    split_view::{DocViewMode, PaneId},
    workbench::{APP_TABS_HEIGHT, HEADER_HEIGHT},
};

/// The gap between the anchor and the panel, and the least distance of the panel from the
/// window edges.
const PANEL_GAP: f32 = 8.0;
const PANEL_MARGIN: f32 = 16.0;

fn panel_chrome_top(shell: &DesktopShellView) -> f32 {
    if shell.state.web_chrome {
        HEADER_HEIGHT
    } else {
        APP_TABS_HEIGHT + HEADER_HEIGHT
    }
}

/// An action on the editor surfaces of each document pane. The shell shows it where the
/// surface flags ask for it, and only on a page that the action can edit.
#[derive(Clone)]
pub struct EditorAction {
    /// `id` starts with [`super::CONTRIBUTED_ID_PREFIX`].
    pub action: HostAction,
    /// A button at the start of the formatting toolbar over selected text.
    pub format_toolbar: bool,
    /// A Slash menu row before the built-in rows.
    pub slash_menu: bool,
    /// An unmodified `Space` at the caret of an empty paragraph, when no input method composes.
    /// The first action that asks for it gets it.
    pub empty_paragraph: bool,
    /// Leading button on the Edgeless element selection toolbar.
    pub edgeless_selection: bool,
    /// Leading button on the desktop `affine:code` hover toolbar.
    pub code_block_toolbar: bool,
    /// Leading button on the `affine:image` toolbar (`overlay.image_toolbar`).
    pub image_block_toolbar: bool,
    /// Whether the action shows for a document. `None` shows it for every document.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs when the user starts the action. A returned view shows in a panel anchored at the
    /// selection until the user presses outside it or `Escape`, the pane shows another
    /// document, a modal of the shell opens, or [`PanelHandle::close`] runs. `Escape` and
    /// [`PanelHandle::close`] give the focus back to the editor.
    pub run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>>,
}

impl EditorAction {
    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// An editor action that the user started.
pub struct EditorActionEvent {
    pub id: &'static str,
    pub surface: HostActionSurface,
    /// The block targeted by the action (such as a hovered code or image block, caret block, or
    /// selected block), when present.
    pub block_id: Option<String>,
    /// The editor of the page that the user started the action on.
    pub editor: EditorHandle,
    /// The selection or caret box in window coordinates.
    pub anchor: Bounds<Pixels>,
    /// Closes the panel of this start of the action.
    pub panel: PanelHandle,
}

/// Guard invoked before an outside-click dismisses an anchored panel.
///
/// Returning `true` allows the panel to close immediately. Returning `false` prevents the
/// outside-click dismissal so the panel can handle the request itself (for example, showing an
/// unsaved confirmation state).
pub type BeforeDismissCallback = Rc<dyn Fn(&mut App) -> bool>;

/// Controls the anchored panel of one start of an editor action and opens contributed
/// right sidebar tabs for that action's pane.
#[derive(Clone)]
pub struct PanelHandle {
    shell: WeakEntity<DesktopShellView>,
    id: u64,
    target: PaneTarget,
    before_dismiss: Rc<RefCell<Option<BeforeDismissCallback>>>,
}

impl PanelHandle {
    /// Register or clear an optional guard invoked before an outside-click dismisses this panel.
    /// When unset (`None`), outside clicks close the panel immediately.
    pub fn set_before_dismiss(&self, guard: Option<BeforeDismissCallback>) {
        *self.before_dismiss.borrow_mut() = guard;
    }

    pub fn close(&self, cx: &mut App) {
        let id = self.id;
        let _ = self.shell.update(cx, |shell, cx| {
            let pane = (shell.contributions.panel.as_ref()).map(|panel| panel.target.pane_id);
            if shell.close_anchored_panel(id, cx) {
                // The next render, which has the window, focuses the editor.
                shell.contributions.refocus = pane;
            }
        });
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.shell.upgrade().is_some_and(|shell| {
            (shell.read(cx).contributions.panel.as_ref()).is_some_and(|panel| panel.id == self.id)
        })
    }

    /// Focus the action's pane, expand the right sidebar, and switch to the registered
    /// contributed tab `id`. Returns `false` with no side effects when a shell modal is open,
    /// the pane no longer shows the action's writable document, or `id` is not registered or
    /// not visible for that document.
    pub fn open_sidebar_tab(&self, id: &'static str, cx: &mut App) -> bool {
        let Some(entity) = self.shell.upgrade() else {
            return false;
        };
        let (tab_id, visible) = {
            let shell = entity.read(cx);
            if shell.has_open_shell_overlay() || !shell.pane_matches_target(&self.target, cx) {
                return false;
            }
            let Some(tab) = shell.contributions.tab(id) else {
                return false;
            };
            (tab.id, tab.visible.clone())
        };
        if !visible.as_ref().is_none_or(|f| f(&self.target.scope, cx)) {
            return false;
        }
        entity.update(cx, |shell, cx| {
            if shell.has_open_shell_overlay()
                || !shell.pane_matches_target(&self.target, cx)
                || shell.contributions.tab(tab_id).is_none()
            {
                return false;
            }
            let Some(index) =
                (shell.state.split.panes.iter()).position(|pane| pane.id == self.target.pane_id)
            else {
                return false;
            };
            shell.state.split.focus_pane(index);
            shell.state.inspector_tab = Some(DocInspectorTab::Contributed(tab_id));
            cx.notify();
            true
        })
    }
}

#[derive(Clone)]
pub(crate) struct PaneTarget {
    pane_id: PaneId,
    scope: DocScope,
    editor_id: EntityId,
    visit: (u64, u64),
    mode: DocViewMode,
    page_generation: u64,
    epoch: Option<u64>,
}

pub(crate) struct AnchoredPanel {
    pub(super) id: u64,
    action_id: &'static str,
    target: PaneTarget,
    anchor: Bounds<Pixels>,
    view: AnyView,
    /// Holds the focus of the views inside the panel.
    focus: FocusHandle,
    /// Vertical scroll state used when the panel exceeds the available vertical space.
    scroll: Rc<Cell<ScrollAxis>>,
    before_dismiss: Rc<RefCell<Option<BeforeDismissCallback>>>,
}

pub(crate) fn pane_visit_and_mode(
    shell: &DesktopShellView,
    pane_id: PaneId,
) -> Option<((u64, u64), DocViewMode)> {
    let pane = (shell.state.split.panes.iter()).find(|pane| pane.id == pane_id)?;
    Some((
        (
            pane.active_tab().id,
            pane.history.current().map_or(0, |entry| entry.seq),
        ),
        pane.active_mode(),
    ))
}

impl DesktopShellView {
    /// Record the editor that `pane_id` shows, and give it the editor actions once for each
    /// editor and each set of actions.
    pub(crate) fn connect_editor_actions(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        if self.contributions.is_empty() {
            return;
        }
        if self.sync_live_pane(pane_id) {
            self.close_stale_panel(cx);
        }
        self.sync_pane_editor_actions(pane_id, cx);
    }

    /// Push the visible editor actions of `pane_id` to its `PlaygroundView` when the editor,
    /// page generation, view mode, action set, or per-action visibility changed.
    pub(crate) fn sync_pane_editor_actions(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        if self.contributions.actions.is_empty() {
            self.clear_pane_bound_editor_actions(pane_id, cx);
            return;
        }
        let actions_revision = self.contributions.actions_revision;
        let sync_epoch = self.contributions.sync_epoch;
        let (editor, editor_id, editor_state, mode, scope_revision, unchanged) = {
            let live = self.contributions.live.borrow();
            let Some(pane) = live.panes.get(&pane_id) else {
                drop(live);
                self.clear_pane_bound_editor_actions(pane_id, cx);
                return;
            };
            if pane.readonly {
                drop(live);
                self.clear_pane_bound_editor_actions(pane_id, cx);
                return;
            }
            if let Some(bound) = self.contributions.bound.get(&pane_id)
                && bound.editor_id == pane.editor_id
                && bound.editor_state == pane.editor_state
                && bound.mode == pane.mode
                && bound.actions_revision == actions_revision
                && bound.scope_revision == pane.scope_revision
                && bound.synced_epoch == sync_epoch
            {
                return;
            }
            let Some(editor) = pane.editor.upgrade() else {
                drop(live);
                self.clear_pane_bound_editor_actions(pane_id, cx);
                return;
            };
            self.contributions.visible_buf.clear();
            for action in &self.contributions.actions {
                self.contributions
                    .visible_buf
                    .push(action.shows(&pane.scope, cx));
            }
            let unchanged = self.contributions.bound.get(&pane_id).is_some_and(|bound| {
                bound.editor_id == pane.editor_id
                    && bound.actions_revision == actions_revision
                    && bound.visible.as_slice() == self.contributions.visible_buf.as_slice()
            });
            (
                editor,
                pane.editor_id,
                pane.editor_state,
                pane.mode,
                pane.scope_revision,
                unchanged,
            )
        };
        if unchanged {
            if let Some(bound) = self.contributions.bound.get_mut(&pane_id) {
                bound.editor_state = editor_state;
                bound.mode = mode;
                bound.scope_revision = scope_revision;
                bound.synced_epoch = sync_epoch;
            }
            return;
        }
        self.apply_pane_editor_actions(
            pane_id,
            &editor,
            editor_id,
            editor_state,
            mode,
            actions_revision,
            scope_revision,
            sync_epoch,
            cx,
        );
    }

    /// Close the panel `id`. Returns whether it was open.
    pub(crate) fn close_anchored_panel(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let open = (self.contributions.panel.as_ref()).is_some_and(|panel| panel.id == id);
        if open {
            self.contributions.panel = None;
            cx.notify();
        }
        open
    }

    /// Whether `target`'s pane still shows the same writable document, editor, visit, view mode,
    /// page generation, and account session epoch.
    pub(crate) fn pane_matches_target(&self, target: &PaneTarget, cx: &App) -> bool {
        let Some(pane) = self.live_pane(target.pane_id) else {
            return false;
        };
        let Some((visit, mode)) = pane_visit_and_mode(self, target.pane_id) else {
            return false;
        };
        let Some(editor) = pane.editor.upgrade() else {
            return false;
        };
        !pane.readonly
            && pane.scope == target.scope
            && pane.editor_id == target.editor_id
            && visit == target.visit
            && mode == target.mode
            && editor.read(cx).page_generation() == target.page_generation
            && self.scope_epoch(&target.scope) == target.epoch
    }

    /// Close the panel when its pane no longer shows its document, became read-only,
    /// changed its editor, visit, page generation, or session epoch, its action is no longer
    /// visible, or a modal of the shell is open.
    pub(crate) fn close_stale_panel(&mut self, cx: &App) {
        let keep = !self.has_panel_blocking_overlay()
            && (self.contributions.panel.as_ref()).is_some_and(|panel| {
                self.pane_matches_target(&panel.target, cx)
                    && (self.contributions.actions.iter())
                        .find(|action| action.action.id == panel.action_id)
                        .is_some_and(|action| action.shows(&panel.target.scope, cx))
            });
        if !keep {
            self.contributions.panel = None;
        }
    }

    /// Take an `Escape` for the open panel while the focus is outside it: close the panel and
    /// focus its editor again, which keeps its selection. An editor that composes keeps the
    /// key, and a focus inside the panel gets it first.
    pub(crate) fn take_panel_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.has_contributed_confirm() {
            return false;
        }
        let Some(panel) = self.contributions.panel.as_ref() else {
            return false;
        };
        if panel.focus.contains_focused(window, cx) {
            return false;
        }
        let editor = self.editor_host.pane_entity(panel.target.pane_id);
        if editor.as_ref().is_some_and(|editor| {
            (editor.read(cx).editor_selection(cx)).is_some_and(|s| s.composing)
        }) {
            return false;
        }
        self.close_panel_to_editor(window, cx);
        true
    }

    /// Close the panel and focus its editor again.
    fn close_panel_to_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self
            .contributions
            .panel
            .take()
            .map(|panel| panel.target.pane_id);
        if let Some(editor) = pane.and_then(|pane| self.editor_host.pane_entity(pane)) {
            focus_editor(&editor, window, cx);
        }
        cx.notify();
    }
}

/// Focus `editor` on the text selection or the block selection that it keeps.
fn focus_editor(editor: &Entity<PlaygroundView>, window: &mut Window, cx: &mut App) {
    editor.update(cx, |view, cx| match view.document_selection().cloned() {
        Some(selection) => view.select_document_range(selection, window, cx),
        None => view.focus_editor(window, cx),
    });
}

/// Run the editor action of `event` outside every shell update, so the action can read and
/// edit through its handle, then show the panel that it returns.
pub(crate) fn run_editor_action(
    shell: &WeakEntity<DesktopShellView>,
    pane_id: PaneId,
    event: HostActionEvent,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let (visible, target) = {
        let view = entity.read(cx);
        if view.has_open_shell_overlay() {
            return;
        }
        let Some(pane) = view.live_pane(pane_id) else {
            return;
        };
        if pane.readonly || pane.scope.doc_id != event.page_id {
            return;
        }
        let Some((visit, mode)) = pane_visit_and_mode(view, pane_id) else {
            return;
        };
        let Some(editor_entity) = pane.editor.upgrade() else {
            return;
        };
        let page_generation = editor_entity.read(cx).page_generation();
        let epoch = view.scope_epoch(&pane.scope);
        let Some(action) =
            (view.contributions.actions.iter()).find(|action| action.action.id == event.id)
        else {
            return;
        };
        let target = PaneTarget {
            pane_id,
            scope: pane.scope,
            editor_id: pane.editor_id,
            visit,
            mode,
            page_generation,
            epoch,
        };
        (action.visible.clone(), target)
    };
    if !visible.as_ref().is_none_or(|f| f(&target.scope, cx)) {
        return;
    }
    let prepared = entity.update(cx, |view, cx| {
        if view.has_open_shell_overlay() || !view.pane_matches_target(&target, cx) {
            return None;
        }
        let contributions = &mut view.contributions;
        let action = (contributions.actions.iter()).find(|action| action.action.id == event.id)?;
        let run = action.run.clone();
        contributions.panel_ids += 1;
        let editors = ShellEditors::new(shell.clone(), contributions.live.clone());
        Some((run, editors, contributions.panel_ids))
    });
    let Some((run, editors, id)) = prepared else {
        return;
    };
    let Some(editor) = editors.pane(pane_id, cx) else {
        return;
    };
    if editor.scope().doc_id != event.page_id {
        return;
    }
    let Ok(sel) = editor.selection_snapshot(cx) else {
        return;
    };
    if sel.readonly || sel.composing {
        return;
    }
    let before_dismiss = Rc::new(RefCell::new(None));
    let started = EditorActionEvent {
        id: event.id,
        surface: event.surface,
        block_id: event.block_id,
        editor,
        anchor: event.anchor,
        panel: PanelHandle {
            shell: shell.clone(),
            id,
            target: target.clone(),
            before_dismiss: before_dismiss.clone(),
        },
    };
    let Some(view) = run(&started, cx) else {
        return;
    };
    let Ok(sel) = started.editor.selection_snapshot(cx) else {
        return;
    };
    if sel.readonly || sel.composing {
        return;
    }
    let post_visible = {
        let shell = entity.read(cx);
        if shell.contributions.panel_ids != id
            || shell.has_open_shell_overlay()
            || !shell.pane_matches_target(&target, cx)
        {
            return;
        }
        let Some(action) =
            (shell.contributions.actions.iter()).find(|action| action.action.id == event.id)
        else {
            return;
        };
        action.visible.clone()
    };
    if !post_visible.as_ref().is_none_or(|f| f(&target.scope, cx)) {
        return;
    }
    entity.update(cx, |shell, cx| {
        if shell.contributions.panel_ids != id
            || shell.has_open_shell_overlay()
            || !shell.pane_matches_target(&target, cx)
            || !(shell.contributions.actions.iter()).any(|action| action.action.id == event.id)
        {
            return;
        }
        shell.contributions.panel = Some(AnchoredPanel {
            id,
            action_id: event.id,
            target,
            anchor: started.anchor,
            view,
            focus: cx.focus_handle(),
            scroll: Rc::new(Cell::new(ScrollAxis::default())),
            before_dismiss,
        });
        cx.notify();
    });
}

/// Dismiss the anchored panel `id` on an outside click, invoking its optional `before_dismiss`
/// guard outside any shell borrow first.
fn dismiss_anchored_panel_outside(shell: &WeakEntity<DesktopShellView>, id: u64, cx: &mut App) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let guard = {
        let view = entity.read(cx);
        if view.has_contributed_confirm() {
            return;
        }
        let Some(panel) = view
            .contributions
            .panel
            .as_ref()
            .filter(|panel| panel.id == id)
        else {
            return;
        };
        panel.before_dismiss.borrow().clone()
    };
    if let Some(guard) = guard
        && !guard(cx)
    {
        return;
    }
    entity.update(cx, |shell, cx| {
        shell.close_anchored_panel(id, cx);
    });
}

/// The anchored panel of an editor action, placed below the anchor or above it when the window
/// has less room below than above, and toward the start edge when the anchor is in the end half
/// of the window.
///
/// Placement stays below the top chrome (`APP_TABS_HEIGHT + HEADER_HEIGHT` on native, or
/// `HEADER_HEIGHT` under web chrome) plus `PANEL_MARGIN` and clamps vertical height to the
/// available space on the chosen side. Outer shadows remain unclipped when the panel fits; when
/// clamped, [`AnchoredPanelViewport`] clips only the scrolling vertical bounds and wheel input
/// scrolls the panel without propagating to the editor below.
pub(crate) fn render_anchored_panel(
    shell: &mut DesktopShellView,
    (vp_w, vp_h): (f32, f32),
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    if let Some(pane) = shell.contributions.refocus.take()
        && let Some(editor) = shell.editor_host.pane_entity(pane)
    {
        focus_editor(&editor, window, cx);
    }
    let panel = shell.contributions.panel.as_ref()?;
    let id = panel.id;
    let anchor = panel.anchor;
    let anchor_top = f32::from(anchor.origin.y);
    let anchor_bottom = anchor_top + f32::from(anchor.size.height);
    let anchor_start = f32::from(anchor.origin.x);
    let anchor_end = anchor_start + f32::from(anchor.size.width);
    let chrome_top = panel_chrome_top(shell);
    let safe_top = (chrome_top + PANEL_MARGIN).min((vp_h - PANEL_MARGIN).max(0.0));
    let safe_bottom = (vp_h - PANEL_MARGIN).max(safe_top);
    let space_below = (safe_bottom - (anchor_bottom + PANEL_GAP)).max(0.0);
    let space_above = (anchor_top - PANEL_GAP - safe_top).max(0.0);
    let clamp =
        |value: f32, size: f32| value.clamp(PANEL_MARGIN, (size - PANEL_MARGIN).max(PANEL_MARGIN));
    let (max_h, place_below, edge_offset) = if space_below >= space_above {
        let top = (anchor_bottom + PANEL_GAP).clamp(safe_top, safe_bottom);
        ((safe_bottom - top).max(0.0), true, top)
    } else {
        let bottom = (anchor_top - PANEL_GAP).clamp(safe_top, safe_bottom);
        (
            (bottom - safe_top).max(0.0),
            false,
            (vp_h - bottom).max(PANEL_MARGIN),
        )
    };
    let shell_weak = cx.weak_entity();
    let wheel_scroll = panel.scroll.clone();
    let viewport = AnchoredPanelViewport {
        content: panel.view.clone().into_any_element(),
        scroll: panel.scroll.clone(),
        max_height: px(max_h),
    };
    let el = div()
        .id("anchored-panel")
        .absolute()
        .flex()
        .flex_col()
        .occlude()
        .snapshot(
            ui::snap_id!("desktop.anchored_panel"),
            Some(ui::snap_id!("desktop.shell.root")),
        )
        .track_focus(&panel.focus)
        .on_mouse_down_out(move |_, _, cx| {
            dismiss_anchored_panel_outside(&shell_weak, id, cx);
        })
        // Scroll events bubble after any inner view listener; if unhandled inside the panel,
        // drive the clamped viewport scroll and stop propagation so the editor stays still.
        .on_scroll(move |event, window, cx| {
            let mut current = wheel_scroll.get();
            if current.apply(wheel_delta(event, 0.0).1) {
                wheel_scroll.set(current);
                window.refresh();
            }
            cx.stop_propagation();
        })
        // An `Escape` that no view inside the panel took closes it.
        .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
            if shell.has_contributed_confirm() {
                return;
            }
            let keystroke = &event.keystroke;
            if keystroke.key == "escape" && keystroke.modifiers.number_of_modifiers() == 0 {
                shell.close_panel_to_editor(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(viewport);
    let el = if anchor_start <= vp_w / 2.0 {
        el.left(px(clamp(anchor_start, vp_w)))
    } else {
        el.right(px(clamp(vp_w - anchor_end, vp_w)))
    };
    let mut el = if place_below {
        el.top(px(edge_offset))
    } else {
        el.bottom(px(edge_offset))
    };
    el.style().max_size.height = Some(px(max_h).into());
    Some(el.into_any_element())
}

/// Measures a contributed anchored panel at its natural vertical height while capping the shell
/// box at `max_height`. Leaves painting unclipped when the panel fits (so outer shadows render
/// intact) and applies a vertical scroll mask only when content exceeds `max_height`.
struct AnchoredPanelViewport {
    content: AnyElement,
    scroll: Rc<Cell<ScrollAxis>>,
    max_height: Pixels,
}

impl Element for AnchoredPanelViewport {
    type RequestLayoutState = LayoutId;
    type PrepaintState = Option<ContentMask<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let child_layout = self.content.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..Default::default()
        };
        style.max_size.height = self.max_height.into();
        style.overflow.y = Overflow::Scroll;
        let layout_id = window.request_layout(style, [child_layout], cx);
        (layout_id, child_layout)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child_layout: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<ContentMask<Pixels>> {
        let content_bounds = window.layout_bounds(*child_layout);
        let max_scroll = f32::from(content_bounds.size.height - bounds.size.height).max(0.0);
        let axis = ScrollAxis::new(self.scroll.get().offset, max_scroll);
        self.scroll.set(axis);
        if max_scroll <= 0.5 {
            self.content.prepaint(window, cx);
            return None;
        }
        let parent_mask = window.content_mask().bounds;
        let clip = ContentMask {
            bounds: Bounds::from_corners(
                point(parent_mask.origin.x, bounds.origin.y),
                point(parent_mask.bottom_right().x, bounds.bottom()),
            ),
        };
        window.with_content_mask(Some(clip), |window| {
            window.with_element_offset(point(px(0.0), px(-axis.offset)), |window| {
                self.content.prepaint(window, cx);
            });
        });
        Some(clip)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        clip: &mut Option<ContentMask<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mask) = *clip {
            window.with_content_mask(Some(mask), |window| {
                self.content.paint(window, cx);
            });
        } else {
            self.content.paint(window, cx);
        }
    }
}
