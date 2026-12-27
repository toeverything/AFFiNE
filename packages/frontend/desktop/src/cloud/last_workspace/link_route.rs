//! Desktop workspace link opening and pending cloud link-route application.

use affine_client::auth::AccountAccess;
use affine_store::CanonicalOrigin;
use ui::Context;

use crate::{
    DesktopRoute, DesktopShellView, WorkspaceKind,
    cloud::{WorkspaceLinkDestination, WorkspaceLinkRoute},
};

use super::{
    CloudLinkRoute, LinkAccount, NativeCloudLinkRoute, RESTORE_WAIT_MS, RestoreMode, RestoreTarget,
    WorkspaceRestore,
};

impl DesktopShellView {
    /// Open an allowlisted local workspace, or wait for a signed-in server to list the target.
    pub fn open_desktop_workspace_link(
        &mut self,
        id: &str,
        origin: Option<CanonicalOrigin>,
        route: WorkspaceLinkRoute,
        cx: &mut Context<Self>,
    ) -> bool {
        let input_protected = self.tab_input_needs_protection(cx);
        if input_protected && matches!(route.destination, WorkspaceLinkDestination::Settings) {
            return false;
        }
        let local =
            if input_protected {
                let active = self.state.store.active_workspace();
                (active.id == id && active.kind == WorkspaceKind::Local)
                    .then_some(self.state.store.active_workspace_idx)
            } else if self.ensure_stored_workspace(id) {
                self.state.store.workspaces.iter().position(|workspace| {
                    workspace.id == id && workspace.kind == WorkspaceKind::Local
                })
            } else {
                None
            };
        if let Some(index) = local {
            let changes_workspace = self.state.store.active_workspace_idx != index;
            if changes_workspace {
                self.select_local_workspace(index, false, cx);
            }
            if self.state.store.active_workspace().id != id {
                return false;
            }
            self.apply_active_stored_changes();
            let opened = self.apply_workspace_link_route(&route);
            if opened {
                if !changes_workspace {
                    self.note_user_navigation();
                }
                self.sync_editors(cx);
                cx.notify();
            }
            return opened;
        }

        let Some(origin) = origin.filter(|_| self.cloud_available()) else {
            return false;
        };
        let account = self.link_account(&origin);
        if input_protected
            && (!self.keeps_bound_link_context(id, account.as_ref())
                || self.has_stored_local_workspace(id))
        {
            return false;
        }
        let workspace = if self.cloud.busy {
            None
        } else {
            let Some(account) = &account else {
                return false;
            };
            let Some(workspace) = self.cloud.native_link_workspace(&account.scope, id) else {
                return false;
            };
            Some((account.scope.clone(), workspace.clone()))
        };
        self.note_user_navigation();
        let deadline = self.cloud_now_ms().saturating_add(RESTORE_WAIT_MS);
        self.cloud.restore = Some(WorkspaceRestore {
            target: RestoreTarget::Native {
                origin,
                id: id.to_owned(),
                account,
            },
            route: Some(CloudLinkRoute {
                native: Some(NativeCloudLinkRoute {
                    route,
                    deadline_ms: deadline,
                    selected_scope: None,
                }),
                ..Default::default()
            }),
            visit: self.workspace_link_visit(),
            deadline_ms: Some(deadline),
            opening: false,
            mode: RestoreMode::Waiting,
        });
        if let Some((scope, workspace)) = workspace {
            self.open_workspace_restore(scope, workspace, cx);
        }
        true
    }

    pub(super) fn link_account(&self, origin: &CanonicalOrigin) -> Option<LinkAccount> {
        let mut matches = self.cloud.access.iter().filter_map(|(scope, access)| {
            (&scope.origin == origin && *access == AccountAccess::Active).then_some(scope)
        });
        let selected = self.cloud.active_scope.as_ref();
        let scope = if let Some(scope) = selected.filter(|scope| {
            &scope.origin == origin && self.cloud.access(scope) == AccountAccess::Active
        }) {
            scope
        } else {
            let scope = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            scope
        };
        Some(LinkAccount {
            scope: scope.clone(),
            epoch: *self.cloud.session_epochs.get(scope)?,
            selected: selected.cloned(),
        })
    }

    fn keeps_bound_link_context(&self, id: &str, account: Option<&LinkAccount>) -> bool {
        account.is_some_and(|account| {
            self.cloud.active_scope.as_ref() == Some(&account.scope)
                && self.is_bound_to(&account.scope, id)
        })
    }

    pub(super) fn workspace_restore_input_needs_protection(
        &self,
        restore: &WorkspaceRestore,
        cx: &ui::App,
    ) -> bool {
        let (RestoreTarget::Native { id, account, .. }, Some(native)) = (
            &restore.target,
            restore
                .route
                .as_ref()
                .and_then(|route| route.native.as_ref()),
        ) else {
            return false;
        };
        let keeps_context = self.keeps_bound_link_context(id, account.as_ref());
        self.workspace_link_input_needs_protection(&native.route, !keeps_context, cx)
    }

    /// Open the route of the link of the start in the cloud workspace that it mounted. A route
    /// whose document the replica does not hold yet waits for the replica.
    pub(in crate::cloud) fn open_cloud_link_route(&mut self, restore: WorkspaceRestore) {
        let Some(mut route) = restore.route else {
            return;
        };
        if !self.apply_cloud_link_route(&mut route) {
            if let Some(native) = &mut route.native {
                native.selected_scope = self.cloud.active_scope.clone();
            }
            let (workspace, shown, visit_seq) = self.cloud_restore_navigation();
            route.visit_seq = visit_seq;
            self.cloud.pending_link_route = Some((workspace.to_owned(), shown.clone(), route));
        }
    }

    /// Open the route of the link that waits for the replica, while the user stays on the route
    /// of the mount. Returns `true` when it opened the route.
    pub(in crate::cloud) fn retry_cloud_link_route(&mut self, cx: &ui::App) -> bool {
        self.cancel_cloud_link_route_if_left();
        let Some((workspace, shown, mut route)) = self.cloud.pending_link_route.take() else {
            return false;
        };
        if let Some(native) = &route.native {
            let changes_scope =
                self.cloud.binding.as_ref().is_some_and(|binding| {
                    self.cloud.active_scope.as_ref() != Some(&binding.scope)
                });
            if self.workspace_link_input_needs_protection(&native.route, changes_scope, cx) {
                return false;
            }
        }
        if self.apply_cloud_link_route(&mut route) {
            return true;
        }
        self.cloud.pending_link_route = Some((workspace, shown, route));
        false
    }

    pub(in crate::cloud) fn cancel_cloud_link_route_if_left(&mut self) {
        if self
            .cloud
            .pending_link_route
            .as_ref()
            .is_some_and(|(workspace, shown, route)| {
                self.cloud_restore_navigation() != (workspace.as_str(), shown, route.visit_seq)
                    || route.native.as_ref().is_some_and(|native| {
                        self.cloud_now_ms() >= native.deadline_ms
                            || self.cloud.active_scope != native.selected_scope
                            || self.cloud.active_access(workspace) != Some(AccountAccess::Active)
                    })
            })
        {
            self.cloud.pending_link_route = None;
        }
    }

    fn apply_cloud_link_route(&mut self, route: &mut CloudLinkRoute) -> bool {
        if let Some(opened) = self.open_missing_link_doc(route) {
            return opened;
        }
        if let Some(native) = &route.native {
            let link = &native.route;
            if self.workspace_link_doc_to_hydrate(link).is_some() {
                return false;
            }
            match &link.destination {
                WorkspaceLinkDestination::Workbench(DesktopRoute::Tag(tag))
                    if self.state.store.views().tag(tag).is_none() =>
                {
                    return false;
                }
                WorkspaceLinkDestination::Workbench(DesktopRoute::Collection(id))
                    if !self
                        .state
                        .store
                        .collections
                        .iter()
                        .any(|collection| collection.id == *id) =>
                {
                    return false;
                }
                _ => {}
            }
            let opened = self.apply_workspace_link_route(link);
            if opened && let Some(binding) = &self.cloud.binding {
                self.cloud.active_scope = Some(binding.scope.clone());
            }
            return opened;
        }
        if let Some(doc) = &route.doc {
            let Some(default_mode) = self.state.openable_doc_mode(doc) else {
                return false;
            };
            let scope = self.state.current_scope();
            let target = DesktopRoute::Doc(doc.clone());
            let mode = route.mode.unwrap_or(default_mode);
            self.state
                .split
                .active_mut()
                .navigate(scope, target, Some(mode));
            if let Some(reveal) = route.reveal.take() {
                let workspace = self.state.store.active_workspace().id.clone();
                self.queue_block_reveal(workspace, doc.clone(), reveal);
            }
            return true;
        }
        if let Some(tag) = &route.tag {
            if self.state.store.views().tag(tag).is_none() {
                return false;
            }
            self.state
                .navigate_active_pane(DesktopRoute::Tag(tag.clone()));
            return true;
        }
        if let Some(id) = &route.collection {
            if !(self.state.store.collections.iter()).any(|collection| collection.id == *id) {
                return false;
            }
            self.state
                .navigate_active_pane(DesktopRoute::Collection(id.clone()));
        }
        true
    }
}
