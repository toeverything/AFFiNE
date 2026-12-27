//! Document view preferences and routes.

use affine_store::directory::DocMode;

use crate::split_view::{DesktopRoute, DocViewMode};

use super::{DesktopAppState, is_openable_doc};

impl DesktopAppState {
    pub fn effective_page_full_width(&self, doc_id: &str) -> bool {
        self.store.effective_page_full_width(doc_id)
    }

    pub fn full_width_layout(&self) -> bool {
        self.store.default_full_width
    }

    pub fn set_full_width_layout(&mut self, full_width: bool) {
        self.store.default_full_width = full_width;
    }

    pub(crate) fn open_header_doc_in_new_tab(&mut self, doc_id: &str) {
        let Some(mode) = self.openable_doc_mode(doc_id) else {
            return;
        };
        self.open_route_in_new_app_tab(DesktopRoute::Doc(doc_id.to_owned()), mode);
    }

    pub(crate) fn open_route_in_new_app_tab(&mut self, route: DesktopRoute, mode: DocViewMode) {
        let scope = self.current_scope();
        self.split.panes[0].push_tab(scope, route, mode);
        self.split.sync_app_tab();
        self.split.focus_pane(0);
    }

    pub(crate) fn open_header_doc_in_background_tab(&mut self, doc_id: &str) {
        let Some(mode) = self.openable_doc_mode(doc_id) else {
            return;
        };
        let scope = self.current_scope();
        self.split.panes[0].push_background_tab(scope, DesktopRoute::Doc(doc_id.to_owned()), mode);
        self.split.sync_app_tab();
    }

    pub fn go_back(&mut self) -> bool {
        if !self.split.active_mut().go_back() {
            return false;
        }
        if !self.web_chrome {
            self.split.sync_app_tab();
        }
        true
    }

    pub fn go_forward(&mut self) -> bool {
        if !self.split.active_mut().go_forward() {
            return false;
        }
        if !self.web_chrome {
            self.split.sync_app_tab();
        }
        true
    }

    /// Whether this workspace contains a document that can be opened outside Trash.
    pub fn is_openable_doc(&self, doc_id: &str) -> bool {
        is_openable_doc(&self.store, doc_id)
    }

    /// Default view mode of a document that a pane can show. A pane shows a trashed document as
    /// a read-only preview, so only a document that the workspace no longer holds has none.
    pub(crate) fn openable_doc_mode(&self, doc_id: &str) -> Option<DocViewMode> {
        self.store
            .get_doc(doc_id)
            .map(|entry| match entry.meta.default_mode {
                DocMode::Page => DocViewMode::Page,
                DocMode::Edgeless => DocViewMode::Edgeless,
            })
    }

    /// Drops the routes and the peek of documents that the workspace no longer holds once its
    /// metadata changes. The missing target of a link keeps its `DocNotFound` route.
    pub(crate) fn reconcile_doc_routes(&mut self) {
        // Only a document outside the trash has information to show.
        if (self.peek_view.doc_id.as_deref()).is_some_and(|id| !self.is_openable_doc(id)) {
            self.peek_view.info_open = false;
        }
        let revision = self.store.derived.meta_rev;
        if self.doc_routes_revision != Some(revision) {
            let scope = self.current_scope();
            let workspace = &self.store.active_workspace().id;
            let missing = self.missing_targets.entry(workspace.clone()).or_default();
            // A target that the workspace holds now opens as usual and leaves on deletion.
            missing.retain(|id| self.store.get_doc(id).is_none());
            let missing = &*missing;
            let keeps = |id: &str| self.store.get_doc(id).is_some() || missing.contains(id);
            if self
                .peek_view
                .doc_id
                .as_deref()
                .is_some_and(|id| !keeps(id))
            {
                self.peek_view.close();
            }
            self.split.retain_doc_routes(&scope, keeps);
            self.doc_routes_revision = Some(revision);
        }
        for index in 0..self.split.panes.len() {
            let pane = &self.split.panes[index];
            if pane.active_route() == &DesktopRoute::Journals
                && let Some(id) = self
                    .journal_doc_id(self.journal_date(pane))
                    .map(str::to_owned)
            {
                self.open_journal_doc(index, id, true);
            }
        }
    }

    pub fn navigate_active_pane(&mut self, route: DesktopRoute) {
        if route == DesktopRoute::Journals {
            self.select_journal_date(&self.today_date.clone());
            return;
        }
        let mode = if let Some(doc_id) = route.doc_id() {
            let Some(mode) = self.openable_doc_mode(doc_id) else {
                return;
            };
            Some(mode)
        } else {
            None
        };
        let scope = self.current_scope();
        self.split.active_mut().navigate(scope, route, mode);
    }

    pub fn open_doc_in_active_pane(&mut self, doc_id: &str) {
        self.open_doc_in_active_pane_with_mode(doc_id, None);
    }

    pub fn open_doc_in_active_pane_with_mode(
        &mut self,
        doc_id: &str,
        prefer_mode: Option<DocViewMode>,
    ) {
        let Some(default_mode) = self.openable_doc_mode(doc_id) else {
            return;
        };
        let mode = prefer_mode.unwrap_or(default_mode);
        let scope = self.current_scope();
        let route = DesktopRoute::Doc(doc_id.to_string());
        self.split.active_mut().navigate(scope, route, Some(mode));
        if !self.web_chrome {
            self.split.sync_app_tab();
        }
    }

    pub fn open_doc_in_split(&mut self, doc_id: &str) {
        if let Some(mode) = self.openable_doc_mode(doc_id) {
            self.open_doc_in_split_with_mode(doc_id.to_owned(), mode);
        }
    }

    pub(crate) fn open_app_tab(&mut self, mode: DocViewMode) {
        let scope = self.current_scope();
        self.split.panes[0].push_tab(scope, DesktopRoute::AllDocs, mode);
        self.split.sync_app_tab();
    }
}
