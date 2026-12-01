//! Persistent retained sidebar views, invalidation signals, and projection state owned by
//! `DesktopShellView`.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui::{AppContext as _, Context, Entity, WeakEntity};

use super::DesktopShellView;
use crate::{
    sidebar::{SidebarPanelSlot, SidebarPanelView, SidebarProjectionKey},
    views_extra::{
        OutlineHeaderState, OutlineProjectionCache, OutlineScrollMap, RightSidebarProjection,
        RightSidebarProjectionKey, RightSidebarView,
    },
};

/// Persistent retained child views and projection keys for the docked left and right sidebars.
pub(crate) struct RetainedSidebars {
    pub(crate) sidebar_view: Entity<SidebarPanelView>,
    pub(crate) sidebar_signal: Entity<()>,
    pub(crate) sidebar_slot: Rc<RefCell<SidebarPanelSlot>>,
    pub(crate) sidebar_key: Option<SidebarProjectionKey>,
    pub(crate) sidebar_needs_clean_rebuild: Rc<Cell<bool>>,
    pub(crate) right_view: Entity<RightSidebarView>,
    pub(crate) right_signal: Entity<()>,
    pub(crate) right_key: Option<RightSidebarProjectionKey>,
    pub(crate) right_slot: Rc<RefCell<Option<RightSidebarProjection>>>,
    pub(crate) outline_cache: OutlineProjectionCache,
    pub(crate) outline_header_state: Entity<OutlineHeaderState>,
    outline_sorting_enabled: Rc<Cell<bool>>,
    pub(crate) outline_scroll_map: Entity<OutlineScrollMap>,
    #[cfg(test)]
    pub(crate) retain_sidebars: bool,
}

impl RetainedSidebars {
    pub(crate) fn new(
        weak_shell: WeakEntity<DesktopShellView>,
        cx: &mut Context<DesktopShellView>,
    ) -> Self {
        let sidebar_signal = cx.new(|_| ());
        let sidebar_slot = Rc::new(RefCell::new(SidebarPanelSlot::default()));
        let sidebar_needs_clean_rebuild = Rc::new(Cell::new(false));
        let sidebar_view = cx.new(|_| {
            SidebarPanelView::new(
                weak_shell.clone(),
                sidebar_signal.clone(),
                Rc::clone(&sidebar_slot),
                Rc::clone(&sidebar_needs_clean_rebuild),
            )
        });
        let right_signal = cx.new(|_| ());
        let right_slot = Rc::new(RefCell::new(None));
        let right_view = cx.new(|_| {
            RightSidebarView::new(weak_shell, right_signal.clone(), Rc::clone(&right_slot))
        });
        let outline_sorting_enabled = Rc::new(Cell::new(false));
        let outline_header_state =
            cx.new(|cx| OutlineHeaderState::new(Rc::clone(&outline_sorting_enabled), cx));
        let outline_scroll_map = cx.new(|_| OutlineScrollMap::new());
        Self {
            sidebar_view,
            sidebar_signal,
            sidebar_slot,
            sidebar_key: None,
            sidebar_needs_clean_rebuild,
            right_view,
            right_signal,
            right_key: None,
            right_slot,
            outline_cache: OutlineProjectionCache::default(),
            outline_header_state,
            outline_sorting_enabled,
            outline_scroll_map,
            #[cfg(test)]
            retain_sidebars: true,
        }
    }

    /// Clear left-sidebar retention state when the docked left sidebar is hidden or fail-open.
    pub(crate) fn clear_left(&mut self) {
        self.sidebar_key = None;
        self.sidebar_needs_clean_rebuild.set(false);
        self.sidebar_slot.borrow_mut().prebuilt = None;
    }

    /// Clear right-sidebar retention state when the docked right sidebar is hidden or fail-open.
    pub(crate) fn clear_right(&mut self) {
        self.right_key = None;
        *self.right_slot.borrow_mut() = None;
    }

    pub(crate) fn outline_sorting_enabled(&self) -> bool {
        self.outline_sorting_enabled.get()
    }
}

impl DesktopShellView {
    pub(super) fn shows_doc_excerpts(&self) -> bool {
        !self.page_footer_expanded.is_empty()
            || self.state.peek_view.is_open()
            || !self.contributions.is_empty()
            || (self.state.inspector_tab.is_some() && self.retained_sidebars.right_key.is_none())
    }

    pub(crate) fn notify_sidebar_hover(&self, cx: &mut Context<Self>) {
        if self.retained_sidebars.sidebar_key.is_some()
            && self.state.sidebar.popup.is_none()
            && !self.state.sidebar.workspace_menu_open
            && !self.dnd.is_dragging()
            && !self.is_resizing_panels()
        {
            ui::App::notify(cx, self.retained_sidebars.sidebar_view.entity_id());
        } else {
            cx.notify();
        }
    }
}
