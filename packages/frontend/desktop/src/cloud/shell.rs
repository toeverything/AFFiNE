//! Apply async host completions to the desktop shell.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    future::{Future, poll_fn},
    ops::AsyncFnOnce,
    pin::Pin,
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
    CloudDialog, DesktopAuthCallback, DesktopCloud, DesktopCloudState, DesktopReleaseChannel,
    DesktopSignInAction, DesktopSignOutMode,
};
use crate::{DesktopRoute, DesktopShellView, doc_store::WorkspaceKind};

type CloudComplete = Box<dyn FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>)>;
type BoxedCloudFuture =
    Pin<Box<dyn Future<Output = (DesktopCloud, anyhow::Result<CloudComplete>)>>>;

impl DesktopShellView {
    pub fn attach_cloud(&mut self, mut cloud: DesktopCloud, cx: &mut Context<Self>) {
        let web = self.state.web_chrome || cfg!(target_family = "wasm");
        if self.cloud_available() || web && cloud.registry.can_add_self_hosted() {
            return;
        }
        self.cloud.server_features_used = self.server_features_used();
        cloud.server_features_used = self.cloud.server_features_used.clone();
        cloud.publish(&mut self.cloud);
        if let Some(ports) = cloud.admin.take() {
            self.admin.attach(ports);
        }
        if let Some(request) = cloud.restore_request.take() {
            self.begin_workspace_restore(request, cx);
        }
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
    pub(super) fn dispatch_cloud<T: 'static>(
        &mut self,
        task: impl AsyncFnOnce(&mut DesktopCloud) -> anyhow::Result<T> + 'static,
        complete: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<ui::Task<bool>> {
        let mut cloud = self.cloud_runtime.take()?;
        let future: BoxedCloudFuture = Box::pin(async move {
            let result = task(&mut cloud).await.map(|value| -> CloudComplete {
                Box::new(move |this, cx| complete(this, value, cx))
            });
            (cloud, result)
        });
        Some(self.dispatch_cloud_boxed(future, cx))
    }

    #[inline(never)]
    fn dispatch_cloud_boxed(
        &mut self,
        future: BoxedCloudFuture,
        cx: &mut Context<Self>,
    ) -> ui::Task<bool> {
        let probe = self.cloud.cancel_provider_probe.take();
        let interrupted_probe = probe.is_some();
        probe.into_iter().for_each(|cancel| cancel());
        let revision = self.cloud.dialog_revision;
        self.cloud.busy = true;
        self.cloud.error = None;
        self.cloud.web_sign_out_committed = false;
        cx.notify();
        let receipt = Rc::new(RefCell::new((None, None::<Waker>)));
        let completed = receipt.clone();
        cx.spawn(async move |shell, cx| {
            let (mut cloud, result) = future.await;
            let succeeded = result.is_ok();
            let updated = shell.update(cx, |this, cx| {
                cloud.publish(&mut this.cloud);
                this.take_web_session_answer(&mut cloud, cx);
                let notice = cloud.notice.take();
                let current_dialog = this.cloud.dialog_revision == revision;
                let signing_in = std::mem::take(&mut this.cloud.sign_in_pending);
                if current_dialog {
                    this.cloud.error = notice;
                } else if signing_in {
                    this.begin_reopened_sign_in(&mut cloud);
                }
                this.cloud_runtime = Some(cloud);
                let pending_cancels = std::mem::take(&mut this.cloud.pending_cancel_sign_out);
                if !pending_cancels.is_empty()
                    && let Some(runtime) = this.cloud_runtime.as_mut()
                {
                    for scope in pending_cancels {
                        runtime.coordinator.cancel_pending_sign_out(&scope);
                    }
                }
                this.apply_cached_workspace_names();
                (this.cloud.busy, this.cloud.background_read) = (false, false);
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
                    Ok(complete) => complete(this, cx),
                    Err(error) if current_dialog => this.cloud.error = Some(error.to_string()),
                    Err(_) => {}
                }
                #[cfg(target_arch = "wasm32")]
                this.finish_web_sign_out();
                this.evacuate_cloud_workspace(cx);
                this.prune_cloud_workspaces();
                this.prune_cloud_workspace_names(cx);
                if let Some((scope, workspace, error)) = this.cloud.pending_errors.pop_front() {
                    this.cloud_remote_error(scope, workspace, error, cx);
                }
                this.resume_workspace_restore(cx);
                this.probe_restored_features(cx);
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
        cx.spawn(async move |_, _| {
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
        })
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
        // A background read makes no sign-in wait. The dialog opens now and starts its flow when
        // the read gives the runtime back.
        let reading = self.cloud.background_read && self.cloud_runtime.is_none();
        if self.cloud.busy
            && !reading
            && (!self.cloud.sign_in_pending || self.cloud.dialog.is_some())
        {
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
        self.cloud.sign_in_pending |= reading;
        self.probe_sign_in_providers(cx);
        self.check_admin_setup(cx);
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
                self.cloud.error = Some(
                    affine_i18n::Key::CloudSignInEmailError
                        .t(self.state.locale())
                        .to_owned(),
                );
                cx.notify();
                return None;
            }
        }
        let (now_ms, dialog_revision) = (self.cloud_now_ms(), self.cloud.dialog_revision);
        let receipt = self.dispatch_cloud(
            async move |cloud| cloud.sign_in(action, now_ms).await,
            move |this, scope, cx| {
                if let Some(scope) = scope {
                    this.note_sign_in(&scope);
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
        self.sync_editors(cx);
        #[cfg(target_arch = "wasm32")]
        if !self.begin_web_sign_out(&scope, choice, cx) {
            return;
        }
        self.note_user_navigation();
        self.cloud.pending_cancel_sign_out.remove(&scope);
        let (now_ms, task_scope) = (self.cloud_now_ms(), scope.clone());
        self.run_cloud(
            async move |cloud| cloud.sign_out(&task_scope, choice, now_ms).await,
            move |this, progress, cx| {
                this.cloud.sign_out_retry_task = None;
                match progress {
                    SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                        pending_count,
                        ..
                    }) => {
                        this.cloud.dialog = Some(CloudDialog::SignOut {
                            scope,
                            pending_count,
                            choice: None,
                            mode: DesktopSignOutMode::SignOut,
                            session_epoch: None,
                        });
                    }
                    SignOutProgress::WaitingForSync { pending_count } => {
                        this.cloud.dialog = Some(CloudDialog::SignOut {
                            scope: scope.clone(),
                            pending_count,
                            choice: Some(SignOutChoice::WaitUntilSynced),
                            mode: DesktopSignOutMode::SignOut,
                            session_epoch: None,
                        });
                        let retry = this.cloud_retry(cx, move |this, cx| {
                            if matches!(&this.cloud.dialog, Some(CloudDialog::SignOut {
                                scope: waiting,
                                choice: Some(SignOutChoice::WaitUntilSynced),
                                mode: DesktopSignOutMode::SignOut,
                                ..
                            }) if waiting == &scope)
                            {
                                this.sign_out_cloud(scope, None, cx);
                            }
                        });
                        this.cloud.sign_out_retry_task = Some(retry);
                    }
                    SignOutProgress::SignedOut { .. } => {
                        this.forget_cloud_workspace(|last| last.scope == scope);
                        this.cloud.web_sign_out_committed = true;
                        this.cloud.dialog = None;
                        this.cloud.workspace_error = None;
                        this.clear_cloud_workspace_names_for_scope(&scope, cx);
                        this.collab.history_recovery.clear();
                        this.stop_enable_cloud(&scope, AccountAccess::SignedOut);
                    }
                    _ => {}
                }
            },
            cx,
        );
    }
    /// Run `retry` one second later on the scheduler clock. Dropping the task stops it.
    pub(super) fn cloud_retry(
        &self,
        cx: &mut Context<Self>,
        retry: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) -> ui::Task<()> {
        let clock = self.cloud_clock.0.clone();
        cx.spawn(async move |shell, cx| {
            clock.timer(Duration::from_secs(1)).await;
            let _ = shell.update(cx, retry);
        })
    }
    pub fn cloud_remote_error(
        &mut self,
        scope: AccountScope,
        workspace_id: Option<String>,
        error: RemoteError,
        cx: &mut Context<Self>,
    ) {
        if error == RemoteError::SessionExpired && self.check_web_session_for_401(cx) {
            return;
        }
        // Evacuate and block export before waiting for host storage or transport.
        let access = match error {
            RemoteError::SessionExpired => Some(AccountAccess::ReauthRequired),
            RemoteError::PermissionRevoked | RemoteError::AccountDeleted => {
                Some(AccountAccess::Sealed)
            }
            _ => None,
        };
        if let Some(access) = access {
            if access == AccountAccess::ReauthRequired
                || workspace_id.is_none()
                || error == RemoteError::AccountDeleted
            {
                // Drop the waiting action now. The read can publish the old access again before
                // this error reaches the runtime.
                self.drop_deferred_account_action(&scope);
                self.stop_enable_cloud(&scope, access);
            }
            if access == AccountAccess::Sealed
                && let Some(id) = &workspace_id
            {
                self.cloud
                    .workspace_access
                    .insert((scope.clone(), id.clone()), access);
                if error == RemoteError::AccountDeleted {
                    self.clear_cloud_workspace_names_for_scope(&scope, cx);
                }
            } else {
                self.cloud.access.insert(scope.clone(), access);
                if error == RemoteError::AccountDeleted || access == AccountAccess::Sealed {
                    self.clear_cloud_workspace_names_for_scope(&scope, cx);
                }
            }
            // The server ended the account or the workspace: the record opens neither again.
            match (&workspace_id, access) {
                (_, AccountAccess::ReauthRequired) => {}
                (Some(id), _) if error != RemoteError::AccountDeleted => self
                    .forget_cloud_workspace(|last| last.scope == scope && last.workspace_id == *id),
                _ => self.forget_cloud_workspace(|last| last.scope == scope),
            }
            self.evacuate_cloud_workspace(cx);
            self.prune_cloud_workspaces();
            self.prune_cloud_workspace_names(cx);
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
        self.note_user_navigation();
        self.forget_cloud_workspace(|_| true);
        let previous = self.state.store.active_workspace_idx;
        self.cloud.workspace_error = None;
        self.state.switch_workspace(index);
        self.explorer_order_cache.borrow_mut().clear();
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
        if let Some(CloudDialog::SignOut { scope, .. }) = &self.cloud.dialog {
            self.cloud.sign_out_retry_task = None;
            if let Some(cloud) = self.cloud_runtime.as_mut() {
                cloud.coordinator.cancel_pending_sign_out(scope);
            } else {
                self.cloud.pending_cancel_sign_out.insert(scope.clone());
            }
        }
        self.cloud.dialog_revision = self.cloud.dialog_revision.wrapping_add(1);
        self.cloud.dialog = None;
        self.cloud.wake_sign_in_for_cloud = false;
        self.cloud.error = None;
        self.probe_restored_features(cx);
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
        self.start_server_probe(async move { Some(probe.await) }, false, cx);
    }

    pub(crate) fn request_server_features(&mut self, cx: &mut Context<Self>) {
        self.cloud.restored_features_pending = true;
        self.probe_restored_features(cx);
    }

    fn probe_restored_features(&mut self, cx: &mut Context<Self>) {
        if !self.cloud.server_features_used.get()
            || !self.cloud.restored_features_pending
            || self.cloud.cancel_provider_probe.is_some()
            || matches!(self.cloud.dialog, Some(CloudDialog::SignIn { .. }))
        {
            return;
        }
        let Some(cloud) = self.cloud_runtime.as_ref() else {
            return;
        };
        if let Some(probe) = cloud.restored_feature_probe() {
            self.start_server_probe(probe, true, cx);
        } else {
            self.cloud.restored_features_pending = false;
        }
    }

    fn start_server_probe(
        &mut self,
        probe: impl Future<Output = Option<affine_client::ServerRegistry>> + 'static,
        restored_features: bool,
        cx: &mut Context<Self>,
    ) {
        let probe = Rc::new(RefCell::new(Some(Box::pin(probe))));
        let pending = probe.clone();
        let task = cx.spawn(async move |shell, cx| {
            let registry = poll_fn(|cx| {
                let mut slot = pending.borrow_mut();
                match slot.as_mut() {
                    Some(probe) => probe.as_mut().poll(cx),
                    None => Poll::Ready(None),
                }
            })
            .await;
            pending.borrow_mut().take();
            let _ = shell.update(cx, |this, cx| {
                this.cloud.cancel_provider_probe.take();
                if restored_features {
                    this.cloud.restored_features_pending = false;
                }
                if let (Some(cloud), Some(registry)) = (this.cloud_runtime.as_mut(), registry) {
                    this.cloud.servers = registry.list().to_vec();
                    cloud.registry = registry;
                    cx.notify();
                }
                this.probe_restored_features(cx);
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
        self.cloud.workspace_error = None;
        self.state.switch_workspace(index);
        self.explorer_order_cache.borrow_mut().clear();
        self.state.store.workspace_buckets.remove(&previous);
        self.state.navigate_active_pane(DesktopRoute::AllDocs);
        self.state.peek_view.close();
        self.save_evacuated_workspace();
        self.sync_history_recovery_context();
        cx.notify();
    }
}
