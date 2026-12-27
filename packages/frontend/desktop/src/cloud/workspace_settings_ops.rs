//! The quota and the sharing switches of the active cloud workspace.

use affine_client::remote::{WorkspaceQuota, WorkspaceSharing, WorkspaceSharingPatch};
use affine_store::AccountScope;
use ui::Context;

use super::settings_ops::{CloudSettingsState, SettingsError};
use crate::DesktopShellView;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSettingsState {
    pub scope: AccountScope,
    pub workspace_id: String,
    pub quota: Option<WorkspaceQuota>,
    pub quota_loading: bool,
    pub quota_error: Option<SettingsError>,
    pub sharing: Option<WorkspaceSharing>,
    pub sharing_loading: bool,
    pub sharing_saving: bool,
    pub sharing_error: Option<SettingsError>,
}

impl WorkspaceSettingsState {
    pub fn empty(scope: AccountScope, workspace_id: String) -> Self {
        Self {
            scope,
            workspace_id,
            quota: None,
            quota_loading: false,
            quota_error: None,
            sharing: None,
            sharing_loading: false,
            sharing_saving: false,
            sharing_error: None,
        }
    }

    fn is(&self, scope: &AccountScope, workspace_id: &str) -> bool {
        &self.scope == scope && self.workspace_id == workspace_id
    }
}

impl CloudSettingsState {
    /// The workspace entry of `scope` and `workspace_id`, made anew for another workspace.
    pub(super) fn workspace_mut(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> &mut WorkspaceSettingsState {
        let current = self
            .workspace
            .take()
            .filter(|ws| ws.is(scope, workspace_id))
            .unwrap_or_else(|| {
                WorkspaceSettingsState::empty(scope.clone(), workspace_id.to_owned())
            });
        self.workspace.insert(current)
    }

    fn workspace_of(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> Option<&mut WorkspaceSettingsState> {
        self.workspace
            .as_mut()
            .filter(|ws| ws.is(scope, workspace_id))
    }
}

impl DesktopShellView {
    /// Load the quota and the sharing switches of the active cloud workspace when missing.
    pub fn fetch_workspace_settings(
        &mut self,
        want_quota: bool,
        want_sharing: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        if !self.settings_ready(&scope) {
            return;
        }
        let entry = self.cloud.settings.workspace_mut(&scope, &workspace_id);
        let need_quota = want_quota && !entry.quota_loading;
        let need_sharing = want_sharing && !entry.sharing_loading && !entry.sharing_saving;
        if !need_quota && !need_sharing {
            return;
        }
        let (key_scope, key_id) = (scope.clone(), workspace_id.clone());
        let task_id = workspace_id.clone();
        let started = self.run_settings_task(
            &scope,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    let services = cloud.settings_services(scope)?;
                    let quota = if need_quota {
                        Some(services.workspace_quota(scope, &task_id).await)
                    } else {
                        None
                    };
                    let sharing = if need_sharing {
                        Some(services.workspace_sharing(scope, &task_id).await)
                    } else {
                        None
                    };
                    Ok((quota, sharing))
                })
            }),
            move |state, result| {
                let Some(entry) = state.settings.workspace_of(&key_scope, &key_id) else {
                    return;
                };
                let (quota, sharing) = match result {
                    Ok(parts) => parts,
                    Err(error) => (
                        need_quota.then(|| Err(error.clone())),
                        need_sharing.then_some(Err(error)),
                    ),
                };
                if let Some(quota) = quota {
                    entry.quota_loading = false;
                    match quota {
                        Ok(quota) => {
                            entry.quota = Some(quota);
                            entry.quota_error = None;
                        }
                        Err(error) => entry.quota_error = Some(SettingsError::Remote(error)),
                    }
                }
                if let Some(sharing) = sharing {
                    entry.sharing_loading = false;
                    match sharing {
                        Ok(sharing) => {
                            entry.sharing = Some(sharing);
                            entry.sharing_error = None;
                        }
                        Err(error) => entry.sharing_error = Some(SettingsError::Remote(error)),
                    }
                }
            },
            cx,
        );
        // A busy runtime leaves the entry idle, and the page asks again after the runtime frees.
        let entry = self.cloud.settings.workspace_mut(&scope, &workspace_id);
        if !started {
            let quota_error = need_quota && entry.quota_error.take().is_some();
            let sharing_error = need_sharing && entry.sharing_error.take().is_some();
            if quota_error || sharing_error {
                cx.notify();
            }
            return;
        }
        if need_quota {
            entry.quota_loading = true;
            entry.quota_error = None;
        }
        if need_sharing {
            entry.sharing_loading = true;
            entry.sharing_error = None;
        }
        cx.notify();
    }

    /// Change the sharing switches of the active cloud workspace. Only its owner sees them.
    pub fn update_workspace_sharing(
        &mut self,
        patch: WorkspaceSharingPatch,
        cx: &mut Context<Self>,
    ) {
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        if !self.settings_ready(&scope) {
            return;
        }
        let entry = self.cloud.settings.workspace_mut(&scope, &workspace_id);
        let Some(previous) = entry
            .sharing
            .filter(|_| !entry.sharing_saving && !entry.sharing_loading)
        else {
            return;
        };
        let (key_scope, key_id) = (scope.clone(), workspace_id.clone());
        let task_id = workspace_id.clone();
        let started = self.run_settings_task(
            &scope,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    cloud
                        .settings_services(scope)?
                        .update_workspace_sharing(scope, &task_id, patch)
                        .await
                })
            }),
            move |state, result| {
                let Some(entry) = state.settings.workspace_of(&key_scope, &key_id) else {
                    return;
                };
                entry.sharing_saving = false;
                match result {
                    Ok(sharing) => {
                        entry.sharing = Some(sharing);
                        entry.sharing_error = None;
                    }
                    Err(error) => {
                        entry.sharing = Some(previous);
                        entry.sharing_error = Some(SettingsError::Remote(error));
                    }
                }
            },
            cx,
        );
        let entry = self.cloud.settings.workspace_mut(&scope, &workspace_id);
        if started {
            let mut next = previous;
            if let Some(value) = patch.sharing_enabled {
                next.sharing_enabled = value;
            }
            if let Some(value) = patch.url_preview_enabled {
                next.url_preview_enabled = value;
            }
            entry.sharing = Some(next);
            entry.sharing_saving = true;
            entry.sharing_error = None;
        } else {
            entry.sharing_error = Some(SettingsError::Busy);
        }
        cx.notify();
    }
}
