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
    /// Whether the active cloud workspace has explicitly disabled sharing
    /// (`sharing_enabled == false`). Local workspaces and unloaded settings return `false`.
    pub(crate) fn workspace_sharing_disabled(&self) -> bool {
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return false;
        };
        self.cloud
            .settings
            .workspace
            .as_ref()
            .filter(|ws| ws.scope == scope && ws.workspace_id == workspace_id)
            .and_then(|ws| ws.sharing.as_ref())
            .is_some_and(|sharing| !sharing.sharing_enabled)
    }

    /// Whether the active cloud workspace still needs an initial sharing-settings fetch.
    pub(crate) fn workspace_sharing_needs_load(&self, retry_on_error: bool) -> bool {
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return false;
        };
        if !self.settings_ready(&scope) {
            return false;
        }
        match self
            .cloud
            .settings
            .workspace
            .as_ref()
            .filter(|ws| ws.scope == scope && ws.workspace_id == workspace_id)
        {
            Some(entry) => {
                entry.sharing.is_none()
                    && !entry.sharing_loading
                    && !entry.sharing_saving
                    && (retry_on_error || entry.sharing_error.is_none())
            }
            None => true,
        }
    }

    /// Idempotently load the active cloud workspace's sharing switches when missing.
    pub(crate) fn ensure_workspace_sharing_loaded(
        &mut self,
        retry_on_error: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_sharing_needs_load(retry_on_error) {
            self.fetch_workspace_settings(false, true, cx);
        }
    }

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
        let started = self.run_settings_task_scoped(
            &scope,
            super::RemoteErrorScope::Workspace(workspace_id.clone()),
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
            move |state, result, _| {
                let (quota, sharing) = match result {
                    Ok(parts) => parts,
                    Err(error) => (
                        need_quota.then(|| Err(error.clone())),
                        need_sharing.then_some(Err(error)),
                    ),
                };
                let forwarded = super::remote_error::most_severe_auth_error(
                    quota
                        .as_ref()
                        .and_then(|res| res.as_ref().err())
                        .into_iter()
                        .chain(sharing.as_ref().and_then(|res| res.as_ref().err())),
                )
                .cloned();
                let Some(entry) = state.settings.workspace_of(&key_scope, &key_id) else {
                    return forwarded;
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
                forwarded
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
        let started = self.run_settings_task_scoped(
            &scope,
            super::RemoteErrorScope::Workspace(workspace_id.clone()),
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    cloud
                        .settings_services(scope)?
                        .update_workspace_sharing(scope, &task_id, patch)
                        .await
                })
            }),
            move |state, result, _| {
                let forwarded = result.as_ref().err().cloned();
                let Some(entry) = state.settings.workspace_of(&key_scope, &key_id) else {
                    return forwarded;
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
                forwarded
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

#[cfg(all(test, not(target_family = "wasm")))]
mod sharing_gate_tests {
    use affine_client::{
        AccountAccess, HostKind, WorkspaceSession,
        remote::{RemoteWorkspace, WorkspaceSharing},
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        px, size,
    };
    use ui_tokens::ThemeMode;

    use super::WorkspaceSettingsState;
    use crate::{
        DesktopAppState, DesktopShellView, WorkspaceKind, cloud::DesktopCloudAccount,
        register_desktop_fonts,
    };

    #[test]
    fn share_button_respects_workspace_enable_sharing_false() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.open_doc_in_active_pane("doc-arch");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        platform.run_until_parked();

        // Local workspace: sharing is never disabled.
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://cloud.example.com/").unwrap(),
            user_id: "user-1".into(),
        };
        let share_pos = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    assert!(!shell.workspace_sharing_disabled());
                    let idx = shell.state.store.active_workspace_idx;
                    let ws_id = shell.state.store.workspaces[idx].id.clone();
                    shell.state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
                    let session = WorkspaceSession::new(
                        "ws-cloud",
                        "user-1",
                        1,
                        HostKind::Native,
                        "share-gate-test",
                        "https://cloud.example.com/",
                        1,
                    )
                    .unwrap();
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell.cloud.accounts.insert(
                        scope.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "ws-cloud".into(),
                                name: "Team".into(),
                                read_only: false,
                            }],
                        },
                    );
                    shell.cloud.binding = Some(crate::cloud::CloudBinding {
                        scope: scope.clone(),
                        remote_id: "ws-cloud".into(),
                        shell_id: ws_id,
                        session: std::sync::Arc::new(std::sync::Mutex::new(session)),
                        editor_updates: crate::doc_store::PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    let mut ws_settings =
                        WorkspaceSettingsState::empty(scope.clone(), "ws-cloud".into());
                    ws_settings.sharing = Some(WorkspaceSharing {
                        sharing_enabled: false,
                        url_preview_enabled: true,
                    });
                    shell.cloud.settings.workspace = Some(ws_settings);
                    assert!(shell.workspace_sharing_disabled());
                    cx.notify();
                    let b = window.frame_snapshot().elements["desktop.topbar.share"].bounds;
                    point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                })
                .unwrap()
        });
        headless.request_frame();
        platform.run_until_parked();

        // Clicking Share while sharing_enabled == false must not open the share menu.
        headless.simulate_click(share_pos);
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(
                        !shell.has_open_shell_overlay(),
                        "Share overlay must stay closed when sharing_enabled == false"
                    );
                    // Enabling sharing re-enables the Share button.
                    shell
                        .cloud
                        .settings
                        .workspace
                        .as_mut()
                        .unwrap()
                        .sharing
                        .as_mut()
                        .unwrap()
                        .sharing_enabled = true;
                    assert!(!shell.workspace_sharing_disabled());
                    cx.notify();
                })
                .unwrap()
        });
        headless.request_frame();
        platform.run_until_parked();
        headless.simulate_click(share_pos);
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.has_open_shell_overlay(),
                        "Share overlay must open once sharing_enabled == true"
                    );
                })
                .unwrap()
        });
    }
}
