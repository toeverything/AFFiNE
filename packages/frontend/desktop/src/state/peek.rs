use crate::{
    peek_view::{PeekAction, PeekSelection},
    split_view::{DesktopRoute, DocViewMode},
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

    /// Opens a document in the peek. The peek shows a trashed document read-only, as in
    /// `0.27.5`.
    pub fn open_peek_view_with_mode(&mut self, target_doc_id: &str, mode: Option<DocViewMode>) {
        if self.store.get_doc(target_doc_id).is_some() {
            self.open_peek_target(target_doc_id, mode);
        }
    }

    /// Opens any target of a reference in the peek. For a document that this workspace does
    /// not hold, the peek shows `DocNotFound`, as `0.27.5` `DocPeekPreview` does.
    pub(crate) fn open_peek_target(&mut self, target_doc_id: &str, mode: Option<DocViewMode>) {
        self.note_missing_target(target_doc_id);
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

    /// Records a link target that the workspace does not hold. Its route then keeps
    /// `DocNotFound` when the metadata of other documents changes.
    pub(crate) fn note_missing_target(&mut self, doc_id: &str) {
        if self.store.get_doc(doc_id).is_none() {
            let workspace = self.store.active_workspace().id.clone();
            let missing = self.missing_targets.entry(workspace).or_default();
            missing.insert(doc_id.to_owned());
        }
    }

    /// The documents of the workspace that the panes and the peek show, which the cloud sync
    /// fetches first. A missing target has nothing to fetch.
    pub(crate) fn visible_doc_ids(&self) -> Vec<String> {
        let mut visible: Vec<String> = Vec::new();
        let panes = self.split.panes.iter();
        let shown = panes.filter_map(|pane| pane.active_route().doc_id());
        for doc in shown.chain(self.peek_view.doc_id.as_deref()) {
            if self.store.get_doc(doc).is_some() && !visible.iter().any(|id| id == doc) {
                visible.push(doc.to_owned());
            }
        }
        visible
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
        let doc_id = target?;
        // A trashed or missing target opens in the pane as the peek shows it.
        let mode =
            (prefer_mode.or_else(|| self.openable_doc_mode(&doc_id))).unwrap_or(DocViewMode::Page);
        let (scope, route) = (self.current_scope(), DesktopRoute::Doc(doc_id.clone()));
        match action {
            PeekAction::OpenInCurrentPane => {
                self.split.active_mut().navigate(scope, route, Some(mode));
                if !self.web_chrome {
                    self.split.sync_app_tab();
                }
            }
            PeekAction::OpenInNewTab => self.open_route_in_new_app_tab(route, mode),
            PeekAction::OpenInSplitView => {
                self.split.open_in_split(scope, route, mode);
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
