//! Cloud settings of an account and of a cloud workspace: notification mails, the profile,
//! the security mails, account deletion, and the workspace quota and sharing switches.

use std::collections::BTreeMap;

use affine_client::{
    auth::AccountAccess,
    remote::{
        AccountMail, AccountProfile, AccountSecurity as AccountSignInMeta, RemoteError,
        UserSettings, UserSettingsPatch,
    },
};
use affine_store::AccountScope;
use ui::{App, Context};

pub use super::workspace_settings_ops::WorkspaceSettingsState;
use super::{DesktopCloud, DesktopCloudServices, DesktopCloudState, account_ops::services_mut};
use crate::DesktopShellView;

/// Why a settings action did not finish. The settings pages turn it into localized text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// Another account action holds the cloud runtime.
    Busy,
    Remote(RemoteError),
}

/// One of the three notification mails of `UserSettings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationMail {
    Mention,
    Invitation,
    Comment,
}

impl NotificationMail {
    pub const ALL: [Self; 3] = [Self::Mention, Self::Invitation, Self::Comment];

    pub fn get(self, settings: &UserSettings) -> bool {
        match self {
            Self::Mention => settings.receive_mention_email,
            Self::Invitation => settings.receive_invitation_email,
            Self::Comment => settings.receive_comment_email,
        }
    }

    fn set(self, settings: &mut UserSettings, value: bool) {
        match self {
            Self::Mention => settings.receive_mention_email = value,
            Self::Invitation => settings.receive_invitation_email = value,
            Self::Comment => settings.receive_comment_email = value,
        }
    }

    fn patch(self, value: bool) -> UserSettingsPatch {
        let mut patch = UserSettingsPatch::default();
        match self {
            Self::Mention => patch.receive_mention_email = Some(value),
            Self::Invitation => patch.receive_invitation_email = Some(value),
            Self::Comment => patch.receive_comment_email = Some(value),
        }
        patch
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationSettingsState {
    pub settings: Option<UserSettings>,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<SettingsError>,
}

/// Why the account was not deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteAccountError {
    /// The account owns a team workspace. The owner must transfer or delete it first.
    OwnsTeamWorkspace,
    Failed(SettingsError),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountSettingsState {
    pub sign_in: Option<AccountSignInMeta>,
    pub sign_in_loading: bool,
    pub sign_in_error: Option<SettingsError>,
    pub profile_busy: bool,
    pub profile_error: Option<SettingsError>,
    pub name_saved: bool,
    pub mail_sending: Option<AccountMail>,
    pub mail_sent: Option<AccountMail>,
    pub mail_error: Option<SettingsError>,
    pub deleting: bool,
    pub delete_error: Option<DeleteAccountError>,
}

/// The cloud settings that the settings pages show, for the signed-in accounts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudSettingsState {
    pub notifications: BTreeMap<AccountScope, NotificationSettingsState>,
    pub accounts: BTreeMap<AccountScope, AccountSettingsState>,
    pub workspace: Option<WorkspaceSettingsState>,
    /// The account that this window deleted last, until its confirmation closes.
    pub deleted_account: Option<AccountScope>,
}

impl CloudSettingsState {
    pub(super) fn forget(&mut self, scope: &AccountScope) {
        self.notifications.remove(scope);
        self.accounts.remove(scope);
        if self.workspace.as_ref().is_some_and(|ws| &ws.scope == scope) {
            self.workspace = None;
        }
    }

    pub(super) fn retain_active(&mut self, active: impl Fn(&AccountScope) -> bool) {
        self.notifications.retain(|scope, _| active(scope));
        self.accounts.retain(|scope, _| active(scope));
        if self.workspace.as_ref().is_some_and(|ws| !active(&ws.scope)) {
            self.workspace = None;
        }
    }
}

impl CloudSettingsState {
    /// Mark the sign-in facts of `scope` as loading. Returns `false` while they load already.
    pub(super) fn begin_sign_in(&mut self, scope: &AccountScope) -> bool {
        let entry = self.accounts.entry(scope.clone()).or_default();
        if entry.sign_in_loading {
            return false;
        }
        entry.sign_in_loading = true;
        entry.sign_in_error = None;
        true
    }

    pub(super) fn clear_sign_in_error(&mut self, scope: &AccountScope) -> bool {
        self.accounts
            .get_mut(scope)
            .is_some_and(|entry| entry.sign_in_error.take().is_some())
    }

    pub(super) fn apply_sign_in(
        &mut self,
        scope: &AccountScope,
        result: Result<AccountSignInMeta, RemoteError>,
    ) {
        let entry = self.accounts.entry(scope.clone()).or_default();
        entry.sign_in_loading = false;
        match result {
            Ok(meta) => {
                entry.sign_in = Some(meta);
                entry.sign_in_error = None;
            }
            Err(error) => entry.sign_in_error = Some(SettingsError::Remote(error)),
        }
    }
}

impl DesktopCloud {
    pub(super) async fn sign_in_meta(
        &mut self,
        scope: &AccountScope,
    ) -> Result<AccountSignInMeta, RemoteError> {
        self.settings_services(scope)?.account_security(scope).await
    }

    pub(super) fn settings_services(
        &mut self,
        scope: &AccountScope,
    ) -> Result<&mut (dyn DesktopCloudServices + 'static), RemoteError> {
        if self.coordinator.access(scope) != AccountAccess::Active {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)
    }

    fn store_profile(&mut self, scope: &AccountScope, profile: AccountProfile) {
        self.accounts.entry(scope.clone()).or_default().profile = Some(profile);
    }

    /// Delete the account on the server, then seal its local data as the server deleted it.
    async fn delete_account_and_seal(
        &mut self,
        scope: &AccountScope,
        now_ms: i64,
    ) -> Result<(), RemoteError> {
        self.settings_services(scope)?.delete_account(scope).await?;
        if let Err(error) = self
            .on_remote_error(scope, None, RemoteError::AccountDeleted, now_ms)
            .await
        {
            self.notice = Some(error.to_string());
        }
        Ok(())
    }
}

/// What a settings action does on the cloud runtime.
pub(super) type SettingsTask<T> = Box<
    dyn for<'a> FnOnce(
        &'a mut DesktopCloud,
        &'a AccountScope,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<T, RemoteError>> + 'a>>,
>;

impl DesktopShellView {
    /// Run `task` for the active account `scope`. `apply` gets the result only while the same
    /// sign-in of `scope` is active, so a sign-out or an account switch drops a late answer.
    /// Returns `false` without a call when another account action holds the cloud runtime.
    pub(super) fn run_settings_task<T: 'static>(
        &mut self,
        scope: &AccountScope,
        task: SettingsTask<T>,
        apply: impl FnOnce(&mut DesktopCloudState, Result<T, RemoteError>) + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        self.run_settings_task_scoped(
            scope,
            super::RemoteErrorScope::SessionOnly,
            task,
            move |state, result, _| {
                let forwarded = result.as_ref().err().cloned();
                apply(state, result);
                forwarded
            },
            cx,
        )
    }

    pub(super) fn run_settings_task_scoped<T: 'static>(
        &mut self,
        scope: &AccountScope,
        target: super::RemoteErrorScope,
        task: SettingsTask<T>,
        apply: impl FnOnce(
            &mut DesktopCloudState,
            Result<T, RemoteError>,
            &mut App,
        ) -> Option<RemoteError>
        + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cloud_runtime.is_none() || self.cloud.access(scope) != AccountAccess::Active {
            return false;
        }
        let expected = self.cloud.auth_origin(scope);
        let scope = scope.clone();
        let task_scope = scope.clone();
        self.run_cloud(
            async move |cloud| Ok(task(cloud, &task_scope).await),
            move |this, result, cx| {
                if this.cloud.access(&scope) != AccountAccess::Active
                    || this.cloud.auth_origin(&scope) != expected
                {
                    this.cloud.settings.forget(&scope);
                } else if let Some(error) = apply(&mut this.cloud, result, cx) {
                    this.forward_cloud_remote_error(&scope, expected, target, &error, cx);
                }
                cx.notify();
            },
            cx,
        );
        true
    }

    pub(super) fn settings_ready(&self, scope: &AccountScope) -> bool {
        self.cloud_available() && self.cloud.access(scope) == AccountAccess::Active
    }

    /// Load the notification mails of `scope` unless they are loading.
    pub fn fetch_notification_settings(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        if !self.settings_ready(&scope) {
            return;
        }
        let entry = self
            .cloud
            .settings
            .notifications
            .entry(scope.clone())
            .or_default();
        if entry.loading {
            return;
        }
        let key = scope.clone();
        let started = self.run_settings_task(
            &scope,
            Box::new(|cloud, scope| {
                Box::pin(async move { cloud.settings_services(scope)?.user_settings(scope).await })
            }),
            move |state, result| {
                let entry = state.settings.notifications.entry(key).or_default();
                entry.loading = false;
                match result {
                    Ok(settings) => {
                        entry.settings = Some(settings);
                        entry.error = None;
                    }
                    Err(error) => entry.error = Some(SettingsError::Remote(error)),
                }
            },
            cx,
        );
        // A busy runtime leaves the entry idle, and the page asks again after the runtime frees.
        if started {
            let entry = self.cloud.settings.notifications.entry(scope).or_default();
            entry.loading = true;
            entry.error = None;
            cx.notify();
        } else if let Some(entry) = self.cloud.settings.notifications.get_mut(&scope)
            && entry.error.take().is_some()
        {
            cx.notify();
        }
    }

    /// Turn one notification mail on or off. The switch shows the new value at once and
    /// returns to the previous value when the server refuses the change.
    pub fn set_notification_mail(
        &mut self,
        scope: AccountScope,
        mail: NotificationMail,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_ready(&scope) {
            return;
        }
        let Some(previous) = self
            .cloud
            .settings
            .notifications
            .get(&scope)
            .filter(|entry| !entry.saving && !entry.loading)
            .and_then(|entry| entry.settings)
        else {
            return;
        };
        if mail.get(&previous) == value {
            return;
        }
        let key = scope.clone();
        let started = self.run_settings_task_scoped(
            &scope,
            super::RemoteErrorScope::SessionOnly,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    let services = cloud.settings_services(scope)?;
                    services
                        .update_user_settings(scope, mail.patch(value))
                        .await?;
                    // The change returns nothing, so the switches read the stored settings back.
                    // A failed read keeps the changed value that the server accepted, while auth
                    // errors still forward to account lifecycle handling.
                    Ok(services.user_settings(scope).await)
                })
            }),
            move |state, result, _| {
                let entry = state.settings.notifications.entry(key).or_default();
                entry.saving = false;
                match result {
                    Ok(Ok(settings)) => {
                        entry.settings = Some(settings);
                        None
                    }
                    Ok(Err(read_error)) => Some(read_error),
                    Err(error) => {
                        if let Some(settings) = &mut entry.settings {
                            mail.set(settings, mail.get(&previous));
                        }
                        entry.error = Some(SettingsError::Remote(error.clone()));
                        Some(error)
                    }
                }
            },
            cx,
        );
        let entry = self.cloud.settings.notifications.entry(scope).or_default();
        if started {
            if let Some(settings) = &mut entry.settings {
                mail.set(settings, value);
            }
            entry.saving = true;
            entry.error = None;
        } else {
            entry.error = Some(SettingsError::Busy);
        }
        cx.notify();
    }

    /// Load the email and password state of `scope` again, for the Retry button.
    pub fn fetch_account_sign_in(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.fetch_account_security(scope, false, false, true, cx);
    }

    fn start_profile_task(
        &mut self,
        scope: AccountScope,
        task: SettingsTask<()>,
        name_change: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_ready(&scope)
            || self
                .cloud
                .settings
                .accounts
                .get(&scope)
                .is_some_and(|entry| entry.profile_busy)
        {
            return;
        }
        let key = scope.clone();
        let started = self.run_settings_task_scoped(
            &scope,
            super::RemoteErrorScope::SessionOnly,
            task,
            move |state, result, cx| {
                if result.is_ok() && !name_change {
                    state.account_avatar.invalidate(&key, cx);
                }
                let entry = state.settings.accounts.entry(key).or_default();
                entry.profile_busy = false;
                match result {
                    Ok(()) => {
                        entry.name_saved = name_change;
                        None
                    }
                    Err(error) => {
                        entry.profile_error = Some(SettingsError::Remote(error.clone()));
                        Some(error)
                    }
                }
            },
            cx,
        );
        let entry = self.cloud.settings.accounts.entry(scope).or_default();
        entry.name_saved = false;
        if started {
            entry.profile_busy = true;
            entry.profile_error = None;
        } else {
            entry.profile_error = Some(SettingsError::Busy);
        }
        cx.notify();
    }

    /// Change the display name of `scope`. The page refuses an empty name before it calls this.
    pub fn rename_account(&mut self, scope: AccountScope, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.start_profile_task(
            scope,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    let profile = cloud
                        .settings_services(scope)?
                        .rename_account(scope, &name)
                        .await?;
                    cloud.store_profile(scope, profile);
                    Ok(())
                })
            }),
            true,
            cx,
        );
    }

    /// Replace the avatar of `scope`. The page checks the image type and size before it calls this.
    pub fn upload_account_avatar(
        &mut self,
        scope: AccountScope,
        mime: &'static str,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        self.start_profile_task(
            scope,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    let profile = cloud
                        .settings_services(scope)?
                        .upload_avatar(scope, mime, bytes)
                        .await?;
                    cloud.store_profile(scope, profile);
                    Ok(())
                })
            }),
            false,
            cx,
        );
    }

    pub fn remove_account_avatar(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.start_profile_task(
            scope,
            Box::new(|cloud, scope| {
                Box::pin(async move {
                    cloud.settings_services(scope)?.remove_avatar(scope).await?;
                    if let Some(profile) = cloud
                        .accounts
                        .get_mut(scope)
                        .and_then(|account| account.profile.as_mut())
                    {
                        profile.avatar_url = None;
                    }
                    Ok(())
                })
            }),
            false,
            cx,
        );
    }

    /// Ask the server to send `mail` to the account email. One mail goes at a time.
    pub fn send_account_mail(
        &mut self,
        scope: AccountScope,
        mail: AccountMail,
        cx: &mut Context<Self>,
    ) {
        if !self.settings_ready(&scope)
            || self
                .cloud
                .settings
                .accounts
                .get(&scope)
                .is_some_and(|entry| entry.mail_sending.is_some())
        {
            return;
        }
        let key = scope.clone();
        let started = self.run_settings_task(
            &scope,
            Box::new(move |cloud, scope| {
                Box::pin(async move {
                    cloud
                        .settings_services(scope)?
                        .send_account_mail(scope, mail)
                        .await
                })
            }),
            move |state, result| {
                let entry = state.settings.accounts.entry(key).or_default();
                entry.mail_sending = None;
                match result {
                    Ok(()) => entry.mail_sent = Some(mail),
                    Err(error) => entry.mail_error = Some(SettingsError::Remote(error)),
                }
            },
            cx,
        );
        let entry = self.cloud.settings.accounts.entry(scope).or_default();
        entry.mail_sent = None;
        if started {
            entry.mail_sending = Some(mail);
            entry.mail_error = None;
        } else {
            entry.mail_error = Some(SettingsError::Busy);
        }
        cx.notify();
    }

    /// Delete the account `scope` on its server. On success the account data on this device is
    /// sealed as for an account that the server deleted, and the shell leaves its workspaces.
    pub fn delete_cloud_account(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        if !self.settings_ready(&scope)
            || self
                .cloud
                .settings
                .accounts
                .get(&scope)
                .is_some_and(|entry| entry.deleting)
        {
            return;
        }
        let entry = self
            .cloud
            .settings
            .accounts
            .entry(scope.clone())
            .or_default();
        if self.cloud_runtime.is_none() {
            entry.delete_error = Some(DeleteAccountError::Failed(SettingsError::Busy));
            cx.notify();
            return;
        }
        entry.deleting = true;
        entry.delete_error = None;
        let now_ms = self.cloud_now_ms();
        let expected = self.cloud.auth_origin(&scope);
        let task_scope = scope.clone();
        self.run_cloud(
            async move |cloud| Ok(cloud.delete_account_and_seal(&task_scope, now_ms).await),
            move |this, result, cx| {
                // A deletion seals the account, so a success needs only the same sign-in. A
                // failure needs the same active sign-in, or it belongs to no open confirmation.
                let same_sign_in = this.cloud.auth_origin(&scope) == expected;
                let active = this.cloud.access(&scope) == AccountAccess::Active;
                match result {
                    Ok(()) => {
                        this.cloud.settings.forget(&scope);
                        this.forget_cloud_workspace(|last| last.scope == scope);
                        if same_sign_in {
                            this.cloud.settings.deleted_account = Some(scope);
                        }
                    }
                    Err(_) if !same_sign_in || !active => this.cloud.settings.forget(&scope),
                    Err(error) => {
                        let entry = this
                            .cloud
                            .settings
                            .accounts
                            .entry(scope.clone())
                            .or_default();
                        entry.deleting = false;
                        entry.delete_error = Some(match &error {
                            RemoteError::OwnsTeamWorkspace => DeleteAccountError::OwnsTeamWorkspace,
                            _ => DeleteAccountError::Failed(SettingsError::Remote(error.clone())),
                        });
                        this.forward_cloud_remote_error(
                            &scope,
                            expected,
                            super::RemoteErrorScope::SessionOnly,
                            &error,
                            cx,
                        );
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    /// Clear the result of the last account deletion when its confirmation closes.
    pub fn reset_account_deletion(&mut self, scope: &AccountScope, cx: &mut Context<Self>) {
        if self.cloud.settings.deleted_account.as_ref() == Some(scope) {
            self.cloud.settings.deleted_account = None;
        }
        if let Some(entry) = self.cloud.settings.accounts.get_mut(scope)
            && !entry.deleting
        {
            entry.delete_error = None;
        }
        cx.notify();
    }
}
