//! External abort handle methods for host-contributed Edgeless region-selection tools.

use ui::App;

use super::EditorHandle;

impl EditorHandle {
    /// Abort any active or pinned Edgeless region-selection session on this pane.
    ///
    /// Returns `false` with zero side effects and zero notifications when the handle is stale or
    /// no region-selection session is active on this pane.
    pub fn abort_edgeless_region_tool(&self, cx: &mut App) -> bool {
        self.abort_edgeless_region_tool_inner(None, cx)
    }

    /// Abort the active or pinned Edgeless region-selection session on this pane only if its
    /// `region_epoch` matches `expected_epoch`.
    ///
    /// Returns `false` with zero side effects when the handle is stale, idle, or the current
    /// session has a different epoch (preventing stale panels from clearing a newer selection).
    pub fn abort_edgeless_region_tool_epoch(&self, expected_epoch: u64, cx: &mut App) -> bool {
        self.abort_edgeless_region_tool_inner(Some(expected_epoch), cx)
    }

    fn abort_edgeless_region_tool_inner(&self, expected_epoch: Option<u64>, cx: &mut App) -> bool {
        if self.editors.live.borrow().rendering.get() {
            return false;
        }
        let Ok((view, _)) = self.view(cx) else {
            return false;
        };
        let aborted = view.update(cx, |editor, cx| {
            editor.abort_edgeless_region_tool(expected_epoch, None, cx)
        });
        if aborted && let Some(shell) = self.editors.shell.upgrade() {
            let pane_id = self.pane_id;
            let _ = shell.update(cx, |shell, cx| {
                let panel_id = shell
                    .contributions
                    .panel
                    .as_ref()
                    .filter(|panel| {
                        panel.target.pane_id == pane_id
                            && panel
                                .region_binding
                                .is_some_and(|(ep, _)| expected_epoch.is_none_or(|want| want == ep))
                    })
                    .map(|panel| panel.id);
                if let Some(id) = panel_id {
                    shell.close_anchored_panel(id, cx);
                }
            });
        }
        aborted
    }
}
