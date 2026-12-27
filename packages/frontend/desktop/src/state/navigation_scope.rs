//! The account and shell workspace that own a navigation entry.

use affine_client::Scope;
use affine_store::AccountScope;

use super::DesktopAppState;
use crate::WorkspaceKind;

#[derive(Clone, Copy)]
pub(crate) struct NavigationScope<'a> {
    account_id: &'a str,
    server_endpoint: &'a str,
    workspace_id: &'a str,
}

impl<'a> From<&'a Scope> for NavigationScope<'a> {
    fn from(scope: &'a Scope) -> Self {
        Self {
            account_id: &scope.account_id,
            server_endpoint: &scope.server_endpoint,
            workspace_id: &scope.workspace_id,
        }
    }
}

impl<'a> NavigationScope<'a> {
    pub(crate) fn local(workspace_id: &'a str) -> Self {
        Self {
            account_id: affine_store::LOCAL_USER_ID,
            server_endpoint: "https://app.affine.pro",
            workspace_id,
        }
    }

    pub(crate) fn matches(self, scope: &Scope) -> bool {
        scope.account_id == self.account_id
            && scope.server_endpoint == self.server_endpoint
            && scope.workspace_id == self.workspace_id
    }

    pub(crate) fn owned(self) -> Scope {
        Scope::new(self.account_id, self.server_endpoint, self.workspace_id)
    }
}

impl DesktopAppState {
    pub(crate) fn current_scope(&self) -> Scope {
        self.navigation_scope().owned()
    }

    pub(crate) fn navigation_scope(&self) -> NavigationScope<'_> {
        let workspace = self.store.active_workspace();
        let workspace_id = workspace.id.as_str();
        match &self.cloud_nav_scope {
            Some((id, account)) if workspace.kind == WorkspaceKind::Cloud && id == workspace_id => {
                NavigationScope {
                    account_id: &account.user_id,
                    server_endpoint: account.origin.as_str(),
                    workspace_id,
                }
            }
            _ => NavigationScope::local(workspace_id),
        }
    }

    pub(crate) fn bind_cloud_navigation(&mut self, shell_id: &str, scope: &AccountScope) {
        self.cloud_nav_scope = Some((shell_id.to_owned(), scope.clone()));
        if self.store.active_workspace().id == shell_id {
            self.quick_search.clear_block_matches();
        }
    }
}
