//! Pane activation for pointer presses.

use ui::{Context, Window};

use super::DesktopShellView;
use crate::split_view::PaneId;

impl DesktopShellView {
    /// Let a document row handle the press before the pane takes focus.
    pub(super) fn activate_pane_after_press(
        &mut self,
        index: usize,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) {
        let active = self.state.split.active().id;
        if self.state.split.active_pane == index {
            return;
        }
        self.pending_pane_press = Some(pane);
        let shell = cx.entity();
        cx.defer(move |app| {
            shell.update(app, |this, cx| {
                if this.pending_pane_press.take() == Some(pane)
                    && this.state.split.active().id == active
                    && this
                        .state
                        .split
                        .panes
                        .get(index)
                        .is_some_and(|target| target.id == pane)
                {
                    this.state.split.focus_pane(index);
                    cx.notify();
                }
            });
        });
    }

    pub(crate) fn keep_focus_for_doc_press(&mut self, window: &mut Window) {
        self.pending_pane_press = None;
        window.prevent_default();
    }
}
