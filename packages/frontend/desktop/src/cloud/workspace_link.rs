//! Open a native desktop workspace link in the workbench.

use affine_client::{WorkspaceSyncProgress, auth::AccountAccess, remote::RemoteWorkspace};
use affine_store::AccountScope;

use super::{CloudLinkRoute, DesktopCloudState};
use crate::{DesktopRoute, DesktopShellView, DocViewMode, views_extra::Destination};

/// The destination within the workspace named by a native desktop link.
pub enum WorkspaceLinkDestination {
    Workspace,
    Workbench(DesktopRoute),
    Collections,
    Tags,
    Settings,
}

/// The route and selection parameters of a native desktop link.
pub struct WorkspaceLinkRoute {
    pub destination: WorkspaceLinkDestination,
    pub new_tab: bool,
    pub mode: Option<DocViewMode>,
    pub block_ids: Vec<String>,
    pub element_ids: Vec<String>,
}

/// The navigation that a workspace link waits on while its workspace opens.
pub struct WorkspaceLinkVisit {
    pub(super) nav_gen: u64,
    pub(super) start: Option<(String, DesktopRoute, Option<u64>)>,
}

impl WorkspaceLinkRoute {
    fn selection(&self, mode: DocViewMode) -> (&[String], &[String]) {
        if mode == DocViewMode::Edgeless && !self.element_ids.is_empty() {
            (&[], &self.element_ids)
        } else {
            (&self.block_ids, &[])
        }
    }
}

impl DesktopCloudState {
    pub(super) fn native_link_workspace(
        &self,
        scope: &AccountScope,
        id: &str,
    ) -> Option<&RemoteWorkspace> {
        if self.access(scope) != AccountAccess::Active || !self.loaded_catalogs.contains(scope) {
            return None;
        }
        self.accounts
            .get(scope)?
            .workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .filter(|_| {
                self.workspace_access.get(&(scope.clone(), id.to_owned()))
                    == Some(&AccountAccess::Active)
            })
    }
}

impl DesktopShellView {
    pub(super) fn is_bound_to(&self, scope: &AccountScope, id: &str) -> bool {
        self.cloud.binding.as_ref().is_some_and(|binding| {
            &binding.scope == scope
                && binding.remote_id == id
                && binding.shell_id == self.state.store.active_workspace().id
        })
    }

    pub(super) fn workspace_link_input_needs_protection(
        &self,
        link: &WorkspaceLinkRoute,
        changes_context: bool,
        cx: &ui::App,
    ) -> bool {
        (changes_context || matches!(link.destination, WorkspaceLinkDestination::Settings))
            && self.tab_input_needs_protection(cx)
    }

    /// Keep the current visit while the host imports a linked workspace.
    pub fn workspace_link_visit(&self) -> WorkspaceLinkVisit {
        let (workspace, route, visit_seq) = self.cloud_restore_navigation();
        WorkspaceLinkVisit {
            nav_gen: self.cloud.nav_gen,
            start: Some((workspace.to_owned(), route.clone(), visit_seq)),
        }
    }

    /// A newer link or a visit to another route ends the earlier wait.
    pub fn workspace_link_visit_is_current(&self, visit: &WorkspaceLinkVisit) -> bool {
        self.cloud.nav_gen == visit.nav_gen
            && visit
                .start
                .as_ref()
                .is_none_or(|(workspace, route, visit_seq)| {
                    self.cloud_restore_navigation() == (workspace.as_str(), route, *visit_seq)
                })
    }

    pub(super) fn cloud_restore_navigation(&self) -> (&str, &DesktopRoute, Option<u64>) {
        let pane = self.state.split.active();
        (
            self.state.store.active_workspace().id.as_str(),
            pane.active_route(),
            pane.history
                .current()
                .map(affine_client::NavEntry::visit_seq),
        )
    }

    pub(super) fn workspace_link_doc_to_hydrate<'a>(
        &self,
        link: &'a WorkspaceLinkRoute,
    ) -> Option<&'a str> {
        let WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(doc)) = &link.destination else {
            return None;
        };
        let mode = link.mode.or_else(|| self.state.openable_doc_mode(doc))?;
        let (blocks, elements) = link.selection(mode);
        let entry = self.state.store.get_doc(doc)?;
        (!entry.is_hydrated() && (!blocks.is_empty() || !elements.is_empty()))
            .then_some(doc.as_str())
    }

    /// Open a start link to a document that the workspace does not hold. The link waits until
    /// the replica synced. Only a synced replica tells that the document does not exist. Then
    /// the route shows `DocNotFound`. The link keeps its blocks and elements for the document.
    /// Returns `None` for any other link.
    pub(super) fn open_missing_link_doc(&mut self, route: &mut CloudLinkRoute) -> Option<bool> {
        let (doc, mode, new_tab) = match &route.native {
            Some(native) => match &native.route.destination {
                WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(doc)) => {
                    (doc, native.route.mode, native.route.new_tab)
                }
                _ => return None,
            },
            None => (route.doc.as_ref()?, route.mode, false),
        };
        let doc = doc.clone();
        if self.state.store.get_doc(&doc).is_some() {
            return None;
        }
        let Some(binding) = self.cloud.binding.as_ref().filter(|binding| {
            self.cloud
                .workspace_sync_progress(&binding.scope, &binding.remote_id)
                == Some(WorkspaceSyncProgress::Synced)
        }) else {
            return Some(false);
        };
        // A native link selects the account of the workspace that it opened, as any other does.
        let account = route.native.is_some().then(|| binding.scope.clone());
        self.state.note_missing_target(&doc);
        let target = DesktopRoute::Doc(doc.clone());
        let mode = mode.unwrap_or(DocViewMode::Page);
        if new_tab {
            self.state.open_route_in_new_app_tab(target, mode);
        } else {
            let scope = self.state.current_scope();
            self.state
                .split
                .active_mut()
                .navigate(scope, target, Some(mode));
        }
        if account.is_some() {
            self.cloud.active_scope = account;
        }
        let workspace = self.state.store.active_workspace().id.clone();
        match &route.native {
            Some(native) => {
                let (blocks, elements) = native.route.selection(mode);
                if !blocks.is_empty() || !elements.is_empty() {
                    let (blocks, elements) = (blocks.to_vec(), elements.to_vec());
                    let edgeless = mode == DocViewMode::Edgeless;
                    self.reveal_link_targets(workspace, doc, blocks, elements, edgeless);
                }
            }
            None => {
                if let Some(reveal) = route.reveal.take() {
                    self.queue_block_reveal(workspace, doc, reveal);
                }
            }
        }
        Some(true)
    }

    /// Include a linked selection in the replica's document requests before it has a pane.
    pub(super) fn pending_native_link_doc_to_hydrate(&mut self) -> Option<String> {
        let (_, _, route) = self.cloud.pending_link_route.as_ref()?;
        route.native.as_ref()?;
        self.cancel_cloud_link_route_if_left();
        let (_, _, route) = self.cloud.pending_link_route.as_ref()?;
        let native = route.native.as_ref()?;
        self.workspace_link_doc_to_hydrate(&native.route)
            .map(str::to_owned)
    }

    pub(super) fn apply_workspace_link_route(&mut self, link: &WorkspaceLinkRoute) -> bool {
        use WorkspaceLinkDestination as Link;

        let route = match &link.destination {
            Link::Workspace if !link.new_tab => return true,
            Link::Workbench(route) => route.clone(),
            _ => DesktopRoute::AllDocs,
        };
        let doc_mode = match route.doc_id() {
            Some(doc) => {
                let Some(default) = self.state.openable_doc_mode(doc) else {
                    return false;
                };
                Some(link.mode.unwrap_or(default))
            }
            None => None,
        };
        if link.new_tab {
            self.state
                .open_route_in_new_app_tab(route.clone(), doc_mode.unwrap_or(DocViewMode::Page));
        }
        if let (Some(doc), Some(mode)) = (route.doc_id(), doc_mode) {
            if !link.new_tab {
                self.state
                    .open_doc_in_active_pane_with_mode(doc, Some(mode));
            }
            let (blocks, elements) = link.selection(mode);
            if !blocks.is_empty() || !elements.is_empty() {
                self.reveal_link_targets(
                    self.state.store.active_workspace().id.clone(),
                    doc.to_owned(),
                    blocks.to_vec(),
                    elements.to_vec(),
                    mode == DocViewMode::Edgeless,
                );
            }
        } else {
            let journal_exists = route == DesktopRoute::Journals
                && self.state.journal_doc_id(&self.state.today_date).is_some();
            if !link.new_tab || journal_exists {
                self.state.navigate_active_pane(route);
            }
            match link.destination {
                Link::Collections => self.show_explorer_overview(Destination::Collections),
                Link::Tags => self.show_explorer_overview(Destination::Tags),
                Link::Settings => self.state.open_settings(),
                _ => {}
            }
        }
        true
    }
}
