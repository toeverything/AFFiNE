//! Sign-in navigation and server registration actions on `DesktopShellView`.

use ui::Context;

use super::CloudDialog;
use crate::DesktopShellView;

impl DesktopShellView {
    pub(super) fn continue_with_local(&mut self, cx: &mut Context<Self>) {
        self.leave_cloud_dialog(cx);
        if self.state.store.active_workspace().kind == crate::WorkspaceKind::Cloud
            && let Some(index) = self
                .state
                .store
                .workspaces
                .iter()
                .position(|entry| entry.kind == crate::WorkspaceKind::Local)
        {
            self.select_local_workspace(index, false, cx);
        }
    }

    pub(super) fn sign_in_email(&self) -> String {
        match &self.cloud.dialog {
            Some(CloudDialog::SignIn { email, .. }) => email.clone(),
            _ => String::new(),
        }
    }

    pub(super) fn open_sign_in_add_server(&mut self, cx: &mut Context<Self>) {
        if !self.cloud.native || self.cloud.busy {
            return;
        }
        if let Some(CloudDialog::SignIn { server_draft, .. }) = &mut self.cloud.dialog {
            *server_draft = Some(String::new());
            self.cloud.dialog_revision = self.cloud.dialog_revision.wrapping_add(1);
            self.cloud.error = None;
            cx.notify();
        }
    }

    pub(super) fn restart_cloud_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(CloudDialog::SignIn {
            origin,
            required_scope,
            email,
            ..
        }) = &self.cloud.dialog
        {
            self.open_cloud_sign_in(
                Some(origin.clone()),
                required_scope.clone(),
                email.clone(),
                cx,
            );
        }
    }

    pub(super) fn add_cloud_server(&mut self, endpoint: String, cx: &mut Context<Self>) {
        let Some(runtime) = self.cloud_runtime.as_ref() else {
            return;
        };
        if !runtime.registry.can_add_self_hosted() {
            return;
        }
        let origin = match runtime.registry.validate_endpoint(&endpoint) {
            Ok(origin) => origin,
            Err(error) => {
                self.cloud.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let email = self.sign_in_email();
        let scoped = matches!(
            &self.cloud.dialog,
            Some(CloudDialog::SignIn {
                required_scope: Some(_),
                ..
            })
        );
        if self
            .cloud
            .servers
            .iter()
            .any(|server| server.base_url == origin.as_str())
        {
            if scoped {
                self.restart_cloud_sign_in(cx);
            } else {
                self.open_cloud_sign_in(Some(origin), None, email, cx);
            }
            return;
        }
        let probe_origin = origin.clone();
        let revision = self.cloud.dialog_revision;
        self.run_cloud(
            async move |cloud| cloud.probe_server(&probe_origin).await,
            move |this, probe, cx| {
                if this.cloud.dialog_revision != revision {
                    return;
                }
                let Some(runtime) = this.cloud_runtime.as_mut() else {
                    return;
                };
                if let Err(error) = runtime.register_server(&origin, probe) {
                    this.cloud.error = Some(error.to_string());
                    return;
                }
                runtime.publish(&mut this.cloud);
                if scoped {
                    this.restart_cloud_sign_in(cx);
                } else {
                    this.open_cloud_sign_in(Some(origin), None, email, cx);
                }
            },
            cx,
        );
    }
}
