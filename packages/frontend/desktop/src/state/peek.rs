use crate::{
    peek_view::{PeekAction, PeekSelection},
    split_view::DocViewMode,
};

use super::DesktopAppState;

/// Resolved target and preserved selection returned when promoting Center Peek into the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeekPromotion {
    pub(crate) workspace_id: String,
    pub(crate) doc_id: String,
    pub(crate) mode: DocViewMode,
    pub(crate) selection: Option<PeekSelection>,
}

impl DesktopAppState {
    pub fn open_peek_view(&mut self, target_doc_id: &str) {
        self.open_peek_view_with_mode(target_doc_id, None);
    }

    pub fn open_peek_view_with_mode(&mut self, target_doc_id: &str, mode: Option<DocViewMode>) {
        if !self.is_openable_doc(target_doc_id) {
            return;
        }
        self.modal = None;
        self.quick_search.close();
        let source = self
            .split
            .active()
            .active_route()
            .doc_id()
            .map(ToOwned::to_owned);
        self.peek_view.open_with_mode(target_doc_id, source, mode);
    }

    pub fn apply_peek_action(&mut self, action: PeekAction) {
        let _ = self.promote_peek(action);
    }

    /// Applies `action` to the open Center Peek and returns the promoted target and selection.
    pub(crate) fn promote_peek(&mut self, action: PeekAction) -> Option<PeekPromotion> {
        let target = self.peek_view.doc_id.clone();
        let prefer_mode = self.peek_view.mode;
        let selection = self.peek_view.retained_selection();
        self.peek_view.close();
        let doc_id = target.filter(|id| self.is_openable_doc(id))?;
        let default_mode = self.openable_doc_mode(&doc_id)?;
        let mode = prefer_mode.unwrap_or(default_mode);
        match action {
            PeekAction::OpenInCurrentPane => {
                self.open_doc_in_active_pane_with_mode(&doc_id, prefer_mode);
            }
            PeekAction::OpenInNewTab => {
                self.open_header_doc_in_new_tab(&doc_id);
                if let Some(explicit) = prefer_mode {
                    self.split.active_mut().set_mode(explicit);
                    if !self.web_chrome {
                        self.split.sync_app_tab();
                    }
                }
            }
            PeekAction::OpenInSplitView => {
                self.open_doc_in_split_with_mode(doc_id.clone(), mode);
            }
            PeekAction::Close => return None,
        }
        self.peek_view.focus_pane = Some(self.split.active().id);
        Some(PeekPromotion {
            workspace_id: self.store.active_workspace().id.clone(),
            doc_id,
            mode,
            selection,
        })
    }
}
