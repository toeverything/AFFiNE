//! Apply async host completions to the desktop shell.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    future::{Future, poll_fn},
    ops::AsyncFnOnce,
    rc::Rc,
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    auth::{AccountAccess, SignInStep, SignOutChoice, SignOutGuard, SignOutProgress},
    remote::RemoteError,
    space_sync::AwarenessBridge,
};
use affine_store::{AccountScope, CanonicalOrigin, DocRoute};
use ui::Context;

use super::{
    CloudBinding, CloudDialog, CloudMoveRequest, DesktopAuthCallback, DesktopCloud,
    DesktopCloudState, DesktopCloudWorkspace, DesktopReleaseChannel, DesktopSignInAction,
};
use crate::{
    DesktopRoute, DesktopShellView,
    doc_store::{SessionWriter, WorkspaceKind},
};

impl DesktopShellView {
    pub fn attach_cloud(&mut self, cloud: DesktopCloud, cx: &mut Context<Self>) {
        let web = self.state.web_chrome || cfg!(target_family = "wasm");
        if self.cloud_available() || web && cloud.registry.can_add_self_hosted() {
            return;
        }
        cloud.publish(&mut self.cloud);
        self.cloud_runtime = Some(cloud);
        if let Some(CloudDialog::SignIn {
            email,
            required_scope,
            oauth_error,
            ..
        }) = &self.cloud.dialog
        {
            self.open_cloud_sign_in_with_error(
                None,
                required_scope.clone(),
                email.clone(),
                *oauth_error,
                cx,
            );
        }
        let now_ms = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| cloud.restore(now_ms).await,
            |_, (), _| {},
            cx,
        );
    }
    pub fn cloud_state(&self) -> &DesktopCloudState {
        &self.cloud
    }
    pub(crate) fn cloud_available(&self) -> bool {
        self.cloud_runtime.is_some() || self.cloud.busy
    }
    pub(crate) fn cloud_now_ms(&self) -> i64 {
        let (clock, start) = &self.cloud_clock;
        let elapsed = clock.now().saturating_duration_since(*start);
        elapsed.as_millis().min(i64::MAX as u128) as i64
    }
    pub(super) fn run_cloud<T: 'static>(
        &mut self,
        task: impl AsyncFnOnce(&mut DesktopCloud) -> anyhow::Result<T> + 'static,
        complete: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(completion) = self.dispatch_cloud(task, complete, cx) {
            completion.detach();
        }
    }
    fn dispatch_cloud<T: 'static>(
        &mut self,
        task: impl AsyncFnOnce(&mut DesktopCloud) -> anyhow::Result<T> + 'static,
        complete: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<ui::Task<bool>> {
        let mut cloud = self.cloud_runtime.take()?;
        let probe = self.cloud.cancel_provider_probe.take();
        let interrupted_probe = probe.is_some();
        probe.into_iter().for_each(|cancel| cancel());
        let revision = self.cloud.dialog_revision;
        self.cloud.busy = true;
        self.cloud.error = None;
        cx.notify();
        let receipt = Rc::new(RefCell::new((None, None::<Waker>)));
        let completed = receipt.clone();
        cx.spawn(async move |shell, cx| {
            let result = task(&mut cloud).await;
            let succeeded = result.is_ok();
            let updated = shell.update(cx, |this, cx| {
                cloud.publish(&mut this.cloud);
                let notice = cloud.notice.take();
                let current_dialog = this.cloud.dialog_revision == revision;
                let signing_in = std::mem::take(&mut this.cloud.sign_in_pending);
                if current_dialog {
                    this.cloud.error = notice;
                } else if signing_in {
                    this.begin_reopened_sign_in(&mut cloud);
                }
                this.cloud_runtime = Some(cloud);
                this.cloud.busy = false;
                if current_dialog
                    && let Some(CloudDialog::SignIn { step, methods, .. }) = &mut this.cloud.dialog
                    && let Some((current_step, current_methods)) = this
                        .cloud_runtime
                        .as_ref()
                        .and_then(DesktopCloud::sign_in_step)
                {
                    *step = current_step.clone();
                    *methods = current_methods.to_vec();
                }
                if signing_in && !current_dialog || !signing_in && interrupted_probe {
                    this.probe_sign_in_providers(cx);
                }
                match result {
                    Ok(value) => complete(this, value, cx),
                    Err(error) if current_dialog => this.cloud.error = Some(error.to_string()),
                    Err(_) => {}
                }
                #[cfg(target_arch = "wasm32")]
                this.finish_web_sign_out();
                this.evacuate_cloud_workspace(cx);
                this.prune_cloud_workspaces();
                if let Some((scope, workspace, error)) = this.cloud.pending_errors.pop_front() {
                    this.cloud_remote_error(scope, workspace, error, cx);
                }
                cx.notify();
            });
            let wake = {
                let mut completed = completed.borrow_mut();
                completed.0 = Some(succeeded && updated.is_ok());
                completed.1.take()
            };
            if let Some(wake) = wake {
                wake.wake();
            }
        })
        .detach();
        // The detached operation publishes even if the callback receiver stops waiting.
        Some(cx.spawn(async move |_, _| {
            poll_fn(|cx| {
                let mut receipt = receipt.borrow_mut();
                match receipt.0 {
                    Some(accepted) => Poll::Ready(accepted),
                    None => {
                        receipt.1 = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }
            })
            .await
        }))
    }
    /// Open a login navigation intent inside the current desktop workbench.
    pub fn apply_sign_in_intent(
        &mut self,
        origin: Option<CanonicalOrigin>,
        intent: &crate::WebDesktopSignInIntent,
        oauth_error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.open_cloud_sign_in_with_error(
            origin,
            None,
            intent.email.clone().unwrap_or_default(),
            oauth_error.is_some(),
            cx,
        );
    }

    /// Await this task before marking the host callback as consumed. A callback that does
    /// not belong to a pending flow returns no task.
    pub fn apply_auth_callback(
        &mut self,
        callback: DesktopAuthCallback,
        cx: &mut Context<Self>,
    ) -> Option<ui::Task<bool>> {
        let Some(CloudDialog::SignIn { step, .. }) = &self.cloud.dialog else {
            return None;
        };
        let action = match (step, callback) {
            (SignInStep::WaitingOAuth { .. }, DesktopAuthCallback::OAuth { code, state }) => {
                DesktopSignInAction::OAuthCallback { code, state }
            }
            (
                SignInStep::WaitingMagicLink { .. } | SignInStep::EnteringCode { .. },
                DesktopAuthCallback::MagicLink { email, code },
            ) => DesktopSignInAction::MagicLinkCallback { email, code },
            (SignInStep::SolvingCaptcha { .. }, DesktopAuthCallback::Captcha(proof)) => {
                DesktopSignInAction::Captcha(proof)
            }
            _ => return None,
        };
        self.dispatch_sign_in(action, cx)
    }

    pub fn open_cloud_sign_in(
        &mut self,
        origin: Option<CanonicalOrigin>,
        scope: Option<AccountScope>,
        email: String,
        cx: &mut Context<Self>,
    ) {
        self.open_cloud_sign_in_with_error(origin, scope, email, false, cx);
    }
    fn open_cloud_sign_in_with_error(
        &mut self,
        origin: Option<CanonicalOrigin>,
        scope: Option<AccountScope>,
        email: String,
        oauth_error: bool,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.busy && (!self.cloud.sign_in_pending || self.cloud.dialog.is_some()) {
            return;
        }
        let default_origin = || {
            self.cloud
                .servers
                .first()
                .and_then(|entry| CanonicalOrigin::parse(&entry.base_url).ok())
                .or_else(|| {
                    CanonicalOrigin::parse(DesktopReleaseChannel::build().native_endpoint()).ok()
                })
        };
        let origin = origin
            .or_else(|| scope.as_ref().map(|scope| scope.origin.clone()))
            .or_else(default_origin);
        let Some(mut origin) = origin else {
            return;
        };
        let mut server_draft = None;
        let registered = self
            .cloud
            .servers
            .iter()
            .any(|entry| entry.base_url == origin.as_str());
        if self.cloud.native
            && scope.is_none()
            && !registered
            && let Some(default) = default_origin()
        {
            server_draft = Some(origin.to_string());
            origin = default;
        }
        if scope.as_ref().is_some_and(|scope| scope.origin != origin)
            || self.cloud.busy && !registered && server_draft.is_none()
            || self
                .cloud_runtime
                .as_mut()
                .is_some_and(|cloud| cloud.begin_sign_in(origin.clone(), scope.clone()).is_err())
        {
            return;
        }
        if let Some(cancel) = self.cloud.cancel_provider_probe.take() {
            cancel();
        }
        self.state.sidebar.dismiss_popups();
        self.cloud.dialog_revision = self.cloud.dialog_revision.wrapping_add(1);
        self.cloud.dialog = Some(CloudDialog::SignIn {
            origin,
            required_scope: scope,
            step: SignInStep::Idle,
            methods: Vec::new(),
            email,
            oauth_error,
            server_draft,
        });
        self.cloud.error = None;
        self.probe_sign_in_providers(cx);
        cx.notify();
    }
    pub fn submit_cloud_sign_in(&mut self, action: DesktopSignInAction, cx: &mut Context<Self>) {
        if let Some(completion) = self.dispatch_sign_in(action, cx) {
            completion.detach();
        }
    }
    fn dispatch_sign_in(
        &mut self,
        action: DesktopSignInAction,
        cx: &mut Context<Self>,
    ) -> Option<ui::Task<bool>> {
        self.cloud_runtime.as_ref()?;
        let Some(CloudDialog::SignIn {
            email,
            oauth_error,
            server_draft: None,
            ..
        }) = &mut self.cloud.dialog
        else {
            return None;
        };
        *oauth_error = false;
        if let DesktopSignInAction::Email(value) = &action {
            email.clone_from(value);
            if !super::valid_sign_in_email(value) {
                self.cloud.error = Some("Enter a valid email address.".into());
                cx.notify();
                return None;
            }
        }
        let (now_ms, dialog_revision) = (self.cloud_now_ms(), self.cloud.dialog_revision);
        let receipt = self.dispatch_cloud(
            async move |cloud| cloud.sign_in(action, now_ms).await,
            move |this, scope, cx| {
                if let Some(scope) = scope {
                    this.cloud.active_scope = Some(scope.clone());
                    if this.cloud.dialog_revision == dialog_revision {
                        this.cloud.dialog = this
                            .cloud
                            .wake_sign_in_for_cloud
                            .then_some(CloudDialog::EnableCloud);
                        this.cloud.wake_sign_in_for_cloud = false;
                        this.resume_pending_invite_after_sign_in(&scope, cx);
                    }
                } else if this.cloud.dialog_revision == dialog_revision
                    && let Some(CloudDialog::SignIn { step, .. }) = &this.cloud.dialog
                    && let SignInStep::EnteringCode { resend_at_ms, .. }
                    | SignInStep::WaitingMagicLink { resend_at_ms, .. } = step
                {
                    this.schedule_resend_countdown(*resend_at_ms, dialog_revision, cx);
                }
            },
            cx,
        );
        self.cloud.sign_in_pending = receipt.is_some();
        receipt
    }
    fn schedule_resend_countdown(&self, deadline: i64, revision: u64, cx: &mut Context<Self>) {
        let clock = self.cloud_clock.0.clone();
        let mut remaining = deadline.saturating_sub(self.cloud_now_ms());
        cx.spawn(async move |shell, cx| {
            while remaining > 0 {
                let delay = Duration::from_millis(remaining.min(1_000) as u64);
                clock.timer(delay).await;
                remaining = shell
                    .update(cx, |this, cx| {
                        if this.cloud.dialog_revision != revision
                            || !matches!(
                                &this.cloud.dialog,
                                Some(CloudDialog::SignIn {
                                    step: SignInStep::EnteringCode { resend_at_ms, .. }
                                        | SignInStep::WaitingMagicLink { resend_at_ms, .. },
                                    ..
                                }) if *resend_at_ms == deadline
                            )
                        {
                            return 0;
                        }
                        cx.notify();
                        deadline.saturating_sub(this.cloud_now_ms())
                    })
                    .unwrap_or_default();
            }
        })
        .detach();
    }
    pub(crate) fn sign_out_cloud(
        &mut self,
        scope: AccountScope,
        choice: Option<SignOutChoice>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_arch = "wasm32")]
        if !self.begin_web_sign_out(&scope, choice, cx) {
            return;
        }
        let (now_ms, task_scope) = (self.cloud_now_ms(), scope.clone());
        self.run_cloud(async move |cloud| cloud.sign_out(&task_scope, choice, now_ms).await, move |this, progress, cx| {
            match progress {
                SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges { pending_count, .. }) => {
                    this.cloud.dialog = Some(CloudDialog::SignOut { scope, pending_count, choice: None });
                }
                SignOutProgress::WaitingForSync { pending_count } => {
                    this.cloud.dialog = Some(CloudDialog::SignOut {
                        scope: scope.clone(), pending_count, choice: Some(SignOutChoice::WaitUntilSynced),
                    });
                    this.schedule_cloud_retry(cx, move |this, cx| {
                        if matches!(&this.cloud.dialog, Some(CloudDialog::SignOut { scope: waiting, choice: Some(SignOutChoice::WaitUntilSynced), .. }) if waiting == &scope) {
                            this.sign_out_cloud(scope, None, cx);
                        }
                    });
                }
                SignOutProgress::SignedOut { .. } => {
                    this.cloud.dialog = None;
                    this.collab.history_recovery.clear();
                }
                _ => {}
            }
        }, cx);
    }
    pub(crate) fn open_enable_cloud(&mut self, cx: &mut Context<Self>) {
        self.state.sidebar.dismiss_popups();
        if self.cloud.move_request.is_some()
            || self
                .cloud
                .active_scope
                .as_ref()
                .is_some_and(|scope| self.cloud.access(scope) == AccountAccess::Active)
        {
            self.cloud.dialog = Some(CloudDialog::EnableCloud);
            cx.notify();
        } else {
            self.cloud.wake_sign_in_for_cloud = true;
            self.open_cloud_sign_in(None, None, String::new(), cx);
        }
    }
    pub(crate) fn advance_enable_cloud(&mut self, cx: &mut Context<Self>) {
        if self.cloud.move_request.is_none() {
            let Some(scope) = self.cloud.active_scope.clone() else {
                return;
            };
            let local = self.state.store.active_workspace();
            self.cloud.move_request = Some(CloudMoveRequest {
                scope,
                local_id: local.id.clone(),
                name: local.name.clone(),
            });
        }
        let Some(request) = self.cloud.move_request.clone() else {
            return;
        };
        let (task_request, now_ms) = (request.clone(), self.cloud_now_ms());
        self.run_cloud(
            async move |cloud| {
                Ok(cloud
                    .advance_migration(
                        &task_request.scope,
                        &task_request.local_id,
                        &task_request.name,
                        now_ms,
                    )
                    .await?)
            },
            move |this, done, cx| {
                if let Some((id, replica)) = done {
                    let activate = this.state.store.active_workspace().id == request.local_id;
                    this.mount_cloud_workspace(
                        request.scope,
                        id,
                        request.name,
                        replica,
                        activate,
                        cx,
                    );
                    this.cloud.move_request = None;
                    if matches!(this.cloud.dialog, Some(CloudDialog::EnableCloud)) {
                        this.cloud.dialog = None;
                    }
                } else if matches!(
                    this.cloud.migration_phase,
                    Some(
                        affine_client::enable_cloud::EnableCloudPhase::Copying
                            | affine_client::enable_cloud::EnableCloudPhase::CatchingUp
                            | affine_client::enable_cloud::EnableCloudPhase::Switching
                            | affine_client::enable_cloud::EnableCloudPhase::Cloud
                    )
                ) {
                    this.schedule_cloud_retry(cx, |this, cx| {
                        if this.cloud.move_request.is_some() {
                            this.advance_enable_cloud(cx);
                        }
                    });
                }
            },
            cx,
        );
    }
    fn schedule_cloud_retry(
        &self,
        cx: &mut Context<Self>,
        retry: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let clock = self.cloud_clock.0.clone();
        cx.spawn(async move |shell, cx| {
            clock.timer(Duration::from_secs(1)).await;
            let _ = shell.update(cx, retry);
        })
        .detach();
    }
    pub(crate) fn adopt_enable_cloud(&mut self, candidate: String, cx: &mut Context<Self>) {
        self.run_cloud(
            async move |cloud| Ok(cloud.adopt_migration(&candidate).await?),
            |this, (), cx| this.advance_enable_cloud(cx),
            cx,
        );
    }
    pub(crate) fn cancel_enable_cloud(&mut self, cx: &mut Context<Self>) {
        self.run_cloud(
            async move |cloud| Ok(cloud.cancel_migration().await?),
            |this, (), _| {
                this.cloud.dialog = None;
                this.cloud.move_request = None;
            },
            cx,
        );
    }
    pub fn cloud_remote_error(
        &mut self,
        scope: AccountScope,
        workspace_id: Option<String>,
        error: RemoteError,
        cx: &mut Context<Self>,
    ) {
        // Evacuate and block export before waiting for host storage or transport.
        let access = match error {
            RemoteError::SessionExpired => Some(AccountAccess::ReauthRequired),
            RemoteError::PermissionRevoked | RemoteError::AccountDeleted => {
                Some(AccountAccess::Sealed)
            }
            _ => None,
        };
        if let Some(access) = access {
            if access == AccountAccess::Sealed
                && let Some(id) = &workspace_id
            {
                self.cloud
                    .workspace_access
                    .insert((scope.clone(), id.clone()), access);
            } else {
                self.cloud.access.insert(scope.clone(), access);
            }
            self.evacuate_cloud_workspace(cx);
            self.prune_cloud_workspaces();
            cx.notify();
        }
        if self.cloud.busy {
            let receipt = (scope, workspace_id, error);
            self.cloud.pending_errors.push_back(receipt);
            return;
        }
        let now_ms = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                Ok(cloud
                    .on_remote_error(&scope, workspace_id.as_deref(), error, now_ms)
                    .await?)
            },
            |_, (), _| {},
            cx,
        );
    }
    pub fn update_cloud_presence(&mut self, bridge: &AwarenessBridge, cx: &mut Context<Self>) {
        let Some(binding) = &mut self.cloud.binding else {
            return;
        };
        let Some(address) = bridge
            .active_address()
            .filter(|address| address.scope == binding.scope)
        else {
            if !binding.collaborators.is_empty() {
                binding.collaborators.clear();
                binding.doc_id = None;
                cx.notify();
            }
            return;
        };
        let DocRoute::Workspace {
            id,
            resource: affine_store::WorkspaceResource::Page(doc_id),
        } = &address.route
        else {
            return;
        };
        if *id != binding.remote_id {
            return;
        }
        let collaborators = bridge.collaborators();
        if binding.doc_id.as_ref() != Some(doc_id) || binding.collaborators != collaborators {
            binding.doc_id = Some(doc_id.clone());
            binding.collaborators = collaborators;
            cx.notify();
        }
    }
    pub fn select_cloud_workspace(
        &mut self,
        scope: AccountScope,
        id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let (task_scope, task_id) = (scope.clone(), id.clone());
        self.run_cloud(
            async move |cloud| Ok(cloud.open_workspace(&task_scope, &task_id).await?),
            move |this, replica, cx| {
                this.mount_cloud_workspace(scope, id, name, replica, true, cx);
            },
            cx,
        );
    }
    fn mount_cloud_workspace(
        &mut self,
        scope: AccountScope,
        id: String,
        name: String,
        replica: DesktopCloudWorkspace,
        activate: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .cloud
            .pending_errors
            .iter()
            .any(|(pending_scope, pending_id, error)| {
                pending_scope == &scope
                    && pending_id
                        .as_ref()
                        .is_none_or(|pending_id| pending_id == &id)
                    && matches!(
                        error,
                        RemoteError::PermissionRevoked | RemoteError::AccountDeleted
                    )
            })
        {
            return;
        }
        let state = &mut self.state.store;
        let (index, shell_id) = self.cloud.register_workspace(state, &scope, &id, name);
        if !activate {
            crate::workbench::show_workspace_move_complete(cx);
            return;
        }
        self.sync_editors(cx);
        self.save_local_workspaces();
        #[cfg(not(target_family = "wasm"))]
        if let Err(error) = self.disconnect_workspace() {
            self.cloud.error = Some(error.to_string());
            return;
        }
        let binding = self.cloud.binding.take();
        let former = binding.map(|_| self.state.store.active_workspace_idx);
        let store = &mut self.state.store;
        if store.active_workspace_idx != index {
            store.workspace_buckets.insert(index, replica.bucket);
            self.state.switch_workspace(index);
        }
        if let Some(former) = former.filter(|former| *former != index) {
            self.state.store.workspace_buckets.remove(&former);
        }
        let (now_ms, editor_updates) =
            (self.state.logical_clock_ms, replica.editor_updates.clone());
        self.state.store.bind_writer(SessionWriter::new(
            shell_id.clone(),
            replica.session.clone(),
            replica.editor_updates,
            now_ms,
        ));
        self.cloud.active_scope = Some(scope.clone());
        self.cloud.binding = Some(CloudBinding {
            scope,
            remote_id: id,
            shell_id,
            session: replica.session,
            editor_updates,
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
        self.state.sidebar.dismiss_popups();
        self.sync_history_recovery_context();
    }
    pub(crate) fn select_local_workspace(
        &mut self,
        index: usize,
        create: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        #[cfg(not(target_family = "wasm"))]
        if self.disconnect_workspace().is_err() {
            return;
        }
        let previous = self.state.store.active_workspace_idx;
        self.state.switch_workspace(index);
        if self.cloud.binding.take().is_some() {
            self.state.store.workspace_buckets.remove(&previous);
            self.state.store.unbind_writer();
        }
        if let Err(error) = self.ensure_cloud_local_workspace_session(create) {
            self.cloud.error = Some(error.to_string());
            cx.notify();
            return;
        }
        self.save_local_workspaces();
        self.state.sidebar.expanded_groups.clear();
        self.state.sidebar.expanded_favorites.clear();
        self.sync_history_recovery_context();
        cx.notify();
    }
    pub(crate) fn leave_cloud_dialog(&mut self, cx: &mut Context<Self>) {
        self.cloud.dialog_revision = self.cloud.dialog_revision.wrapping_add(1);
        self.cloud.dialog = None;
        self.cloud.wake_sign_in_for_cloud = false;
        self.cloud.error = None;
        cx.notify();
    }
    fn probe_sign_in_providers(&mut self, cx: &mut Context<Self>) {
        let Some(CloudDialog::SignIn { origin, .. }) = &self.cloud.dialog else {
            return;
        };
        let Some(cloud) = &self.cloud_runtime else {
            return;
        };
        let Some(probe) = cloud.provider_probe(origin) else {
            return;
        };
        let probe = Rc::new(RefCell::new(Some(Box::pin(probe))));
        let pending = probe.clone();
        let task = cx.spawn(async move |shell, cx| {
            let registry = poll_fn(|cx| {
                let mut slot = pending.borrow_mut();
                match slot.as_mut() {
                    Some(probe) => probe.as_mut().poll(cx).map(Some),
                    None => Poll::Ready(None),
                }
            })
            .await;
            pending.borrow_mut().take();
            let _ = shell.update(cx, |this, cx| {
                this.cloud.cancel_provider_probe.take();
                if let (Some(cloud), Some(registry)) = (this.cloud_runtime.as_mut(), registry) {
                    this.cloud.servers = registry.list().to_vec();
                    cloud.registry = registry;
                    cx.notify();
                }
            });
        });
        self.cloud.cancel_provider_probe = Some(Box::new(move || {
            probe.borrow_mut().take();
            drop(task);
        }));
    }
    fn prune_cloud_workspaces(&mut self) {
        let cloud = &mut self.cloud;
        let access = &cloud.access;
        let scoped = &cloud.workspace_access;
        let mut removed = BTreeSet::new();
        cloud.mounted_keys.retain(|(scope, id), key| {
            let account = access
                .get(scope)
                .copied()
                .unwrap_or(AccountAccess::SignedOut);
            let keep = !matches!(account, AccountAccess::SignedOut | AccountAccess::Sealed)
                && scoped.get(&(scope.clone(), id.clone())) != Some(&AccountAccess::Sealed);
            if !keep {
                removed.insert(key.clone());
            }
            keep
        });
        if !removed.is_empty() {
            self.state.store.remove_cloud_workspaces(&removed);
            self.state
                .parked_layouts
                .retain(|key, _| !removed.contains(key));
        }
    }
    pub(crate) fn evacuate_cloud_workspace(&mut self, cx: &mut Context<Self>) {
        let active = self.state.store.active_workspace().id.clone();
        if !matches!(
            self.cloud.active_access(&active),
            Some(AccountAccess::SignedOut | AccountAccess::Sealed)
        ) {
            return;
        }
        self.state.store.unbind_writer();
        self.cloud.binding = None;
        let index = self
            .state
            .store
            .workspaces
            .iter()
            .position(|entry| entry.kind == WorkspaceKind::Local);
        let index = index.unwrap_or_else(|| {
            self.state
                .store
                .append_local_workspace("Local Workspace".into())
        });
        let previous = self.state.store.active_workspace_idx;
        self.state.switch_workspace(index);
        self.state.store.workspace_buckets.remove(&previous);
        self.state.navigate_active_pane(DesktopRoute::AllDocs);
        self.state.peek_view.close();
        self.save_evacuated_workspace();
        self.sync_history_recovery_context();
        cx.notify();
    }
}
