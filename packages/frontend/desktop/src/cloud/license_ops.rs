//! License changes of a self-hosted workspace that the signed-in account owns: activate a
//! license key, install a license file, and deactivate the license.
//!
//! A change runs on the cloud runtime, so only one change or read runs at a time. Its answer
//! applies only while the same sign-in of the account owns the same workspace. Only an expired
//! session or a deleted account ends the session. Every other refusal, also a revoked
//! permission, shows on the page and never fences the workspace.

use affine_client::{
    auth::AccountAccess,
    remote::{
        LicenseMutationError, LicenseMutationResult, LicensePort, RemoteError, WorkspaceLicense,
        validate_license_file, validate_license_key,
    },
};
use affine_store::AccountScope;
use ui::Context;

use super::{BillingKey, DesktopCloud};
use crate::DesktopShellView;

/// One license change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LicenseOp {
    Activate,
    Install,
    Deactivate,
}

/// What a license change gave, as the page tells it. No outcome holds the key or the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LicenseOutcome {
    Activated,
    Installed,
    Deactivated,
    EmptyKey,
    EmptyFile,
    FileTooLarge,
    UnreadableFile,
    AlreadyActive,
    Expired,
    Invalid,
    NotFound,
    PermissionDenied,
    Network,
    Failed,
}

impl LicenseOutcome {
    pub(crate) fn is_error(self) -> bool {
        !matches!(self, Self::Activated | Self::Installed | Self::Deactivated)
    }

    fn done(op: LicenseOp) -> Self {
        match op {
            LicenseOp::Activate => Self::Activated,
            LicenseOp::Install => Self::Installed,
            LicenseOp::Deactivate => Self::Deactivated,
        }
    }

    fn of_error(error: &LicenseMutationError) -> Self {
        match error {
            LicenseMutationError::EmptyLicenseKey => Self::EmptyKey,
            LicenseMutationError::EmptyLicenseFile => Self::EmptyFile,
            LicenseMutationError::LicenseFileTooLarge => Self::FileTooLarge,
            LicenseMutationError::AlreadyExists => Self::AlreadyActive,
            LicenseMutationError::Expired => Self::Expired,
            LicenseMutationError::InvalidLicense => Self::Invalid,
            LicenseMutationError::NotFound => Self::NotFound,
            LicenseMutationError::Remote(RemoteError::PermissionRevoked) => Self::PermissionDenied,
            LicenseMutationError::Remote(
                RemoteError::TransientNetwork | RemoteError::RateLimited { .. },
            ) => Self::Network,
            LicenseMutationError::EmptyWorkspaceId | LicenseMutationError::Remote(_) => {
                Self::Failed
            }
        }
    }
}

/// The license change of the `License` page. It belongs to one workspace key and one view of
/// the page: another workspace, a sign-out, a new sign-in, another page, or another opening of
/// the settings modal starts it again.
#[derive(Debug, Default)]
pub(crate) struct LicenseWriteState {
    key: Option<BillingKey>,
    /// The page view token that the state belongs to.
    view: u64,
    busy: Option<LicenseOp>,
    outcome: Option<LicenseOutcome>,
    /// Whether the deactivation confirmation is open.
    confirm: bool,
    /// The number of the key draft. The key input keys on it, so a new number starts an empty
    /// input and drops the typed key.
    draft: u64,
    request: u64,
}

impl LicenseWriteState {
    pub(super) fn key(&self) -> Option<&BillingKey> {
        self.key.as_ref()
    }

    /// Drop the change state and the key draft. A change that runs still ends, but its answer
    /// no longer shows.
    pub(super) fn reset(&mut self) {
        self.key = None;
        self.busy = None;
        self.outcome = None;
        self.confirm = false;
        self.draft += 1;
        self.request += 1;
    }

    /// Give the state to the page view `view` of `key`. A state of another key or view starts
    /// again.
    pub(crate) fn visit(&mut self, key: &BillingKey, view: u64) {
        if self.key.as_ref() != Some(key) || self.view != view {
            if self.key.is_some() {
                self.reset();
            }
            self.key = Some(key.clone());
            self.view = view;
        }
    }

    fn of(&self, key: &BillingKey) -> Option<&Self> {
        (self.key.as_ref() == Some(key)).then_some(self)
    }

    fn of_mut(&mut self, key: &BillingKey) -> Option<&mut Self> {
        (self.key.as_ref() == Some(key)).then_some(self)
    }

    /// The change that runs for `key`.
    pub(crate) fn busy(&self, key: &BillingKey) -> Option<LicenseOp> {
        self.of(key).and_then(|state| state.busy)
    }

    /// What the last change for `key` gave.
    pub(crate) fn outcome(&self, key: &BillingKey) -> Option<LicenseOutcome> {
        self.of(key).and_then(|state| state.outcome)
    }

    /// Whether the deactivation confirmation of `key` is open.
    pub(crate) fn confirm_open(&self, key: &BillingKey) -> bool {
        self.of(key).is_some_and(|state| state.confirm)
    }

    /// The number of the key draft. A sign-out, another workspace or page view, and each
    /// change that succeeds start a new draft.
    pub(crate) fn draft(&self) -> u64 {
        self.draft
    }
}

impl DesktopCloud {
    /// Give the `License` page the license port of the server. Without it the page shows the
    /// license and changes nothing.
    pub fn with_license(mut self, port: Box<dyn LicensePort>) -> Self {
        self.license = Some(port);
        self
    }

    fn license_port(
        &mut self,
        scope: &AccountScope,
    ) -> Result<&mut (dyn LicensePort + 'static), LicenseMutationError> {
        if self.coordinator.access(scope) != AccountAccess::Active {
            return Err(RemoteError::SessionExpired.into());
        }
        (self.license.as_deref_mut()).ok_or(LicenseMutationError::Remote(RemoteError::ReadOnly))
    }
}

impl DesktopShellView {
    /// The owned self-hosted workspace whose license this window can change.
    pub(crate) fn license_write_key(&self) -> Option<BillingKey> {
        self.license_key()
            .filter(|_| self.cloud.has_license_port && !self.active_workspace_is_free_oss())
    }

    /// Whether a license change can start now: the runtime is free and no change runs.
    pub(crate) fn license_write_ready(&self, key: &BillingKey) -> bool {
        self.cloud_runtime.is_some() && self.cloud.billing.license_write.busy(key).is_none()
    }

    /// Activate `license_key`. A blank key shows its error and sends nothing.
    pub(crate) fn activate_license(&mut self, license_key: &str, cx: &mut Context<Self>) {
        let Some(key) = self.license_write_key() else {
            return;
        };
        let license_key = match validate_license_key(license_key) {
            Ok(trimmed) => trimmed.to_owned(),
            Err(error) => return self.refuse_license_change(&key, &error, cx),
        };
        let (scope, workspace_id) = scope_and_workspace(&key);
        self.start_license_change(
            key,
            LicenseOp::Activate,
            async move |cloud| {
                (cloud.license_port(&scope)?)
                    .activate_workspace_license(&scope, &workspace_id, &license_key)
                    .await
                    .map(Some)
            },
            cx,
        );
    }

    /// Install the license file `filename` with `bytes` for `expected`, the workspace key of
    /// the page when its file picker opened. Another key by now drops the file. An empty file
    /// or a file over 1 MiB shows its error and sends nothing.
    pub(crate) fn install_license(
        &mut self,
        expected: BillingKey,
        filename: String,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if self.license_write_key().as_ref() != Some(&expected) {
            return;
        }
        if let Err(error) = validate_license_file(&bytes) {
            return self.refuse_license_change(&expected, &error, cx);
        }
        let (scope, workspace_id) = scope_and_workspace(&expected);
        self.start_license_change(
            expected,
            LicenseOp::Install,
            async move |cloud| {
                (cloud.license_port(&scope)?)
                    .install_workspace_license(&scope, &workspace_id, &filename, &bytes)
                    .await
                    .map(Some)
            },
            cx,
        );
    }

    /// Show that the license file picked for `expected` could not be read, unless the page
    /// shows another key by now.
    pub(crate) fn unreadable_license_file(&mut self, expected: BillingKey, cx: &mut Context<Self>) {
        if self.license_write_key().as_ref() != Some(&expected) {
            return;
        }
        if let Some(state) = self.cloud.billing.license_write.of_mut(&expected)
            && state.busy.is_none()
        {
            state.outcome = Some(LicenseOutcome::UnreadableFile);
            cx.notify();
        }
    }

    /// Open the deactivation confirmation.
    pub(crate) fn open_license_deactivation(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.license_write_key() else {
            return;
        };
        if let Some(state) = self.cloud.billing.license_write.of_mut(&key)
            && state.busy.is_none()
        {
            state.confirm = true;
            state.outcome = None;
            cx.notify();
        }
    }

    /// Close the deactivation confirmation, unless its deactivation runs.
    pub(crate) fn close_license_deactivation(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.cloud.billing.license_write;
        if state.busy.is_none() && std::mem::take(&mut state.confirm) {
            cx.notify();
        }
    }

    /// Deactivate the license from the open confirmation.
    pub(crate) fn deactivate_license(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.license_write_key() else {
            return;
        };
        if !self.cloud.billing.license_write.confirm_open(&key) {
            return;
        }
        let (scope, workspace_id) = scope_and_workspace(&key);
        self.start_license_change(
            key,
            LicenseOp::Deactivate,
            async move |cloud| {
                (cloud.license_port(&scope)?)
                    .deactivate_workspace_license(&scope, &workspace_id)
                    .await
                    .map(|()| None)
            },
            cx,
        );
    }

    fn refuse_license_change(
        &mut self,
        key: &BillingKey,
        error: &LicenseMutationError,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.cloud.billing.license_write.of_mut(key)
            && state.busy.is_none()
        {
            state.outcome = Some(LicenseOutcome::of_error(error));
            cx.notify();
        }
    }

    /// Run one license change for `key`. The change gives the license that it leaves.
    fn start_license_change(
        &mut self,
        key: BillingKey,
        op: LicenseOp,
        task: impl AsyncFnOnce(&mut DesktopCloud) -> LicenseMutationResult<Option<WorkspaceLicense>>
        + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.license_write_ready(&key) {
            return;
        }
        let Some(state) = self.cloud.billing.license_write.of_mut(&key) else {
            return;
        };
        state.request += 1;
        let request = state.request;
        state.busy = Some(op);
        state.outcome = None;
        self.run_cloud(
            async move |cloud| Ok(task(cloud).await),
            move |this, result, cx| this.finish_license_change(key, (op, request), result, cx),
            cx,
        );
    }

    /// Apply the answer of a license change. A change that succeeds shows the license that it
    /// left and reads the license and the workspace members again, so the seats and the roles
    /// follow the license. A refusal that tells that the page is out of date reads the license
    /// again. An answer of another sign-in only drops the change state.
    fn finish_license_change(
        &mut self,
        key: BillingKey,
        (op, request): (LicenseOp, u64),
        result: LicenseMutationResult<Option<WorkspaceLicense>>,
        cx: &mut Context<Self>,
    ) {
        let current = self.cloud.access(&key.scope) == AccountAccess::Active
            && self.cloud.auth_generation(&key.scope) == key.generation;
        let state = &mut self.cloud.billing.license_write;
        if !current {
            if state.key.as_ref() == Some(&key) {
                state.reset();
            }
            cx.notify();
            return;
        }
        let session_end = match &result {
            Err(LicenseMutationError::Remote(
                error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted),
            )) => Some(error.clone()),
            _ => None,
        };
        if let Some(state) = state.of_mut(&key).filter(|state| state.request == request) {
            state.busy = None;
            state.confirm = false;
            state.outcome = Some(match &result {
                Ok(_) => LicenseOutcome::done(op),
                Err(error) => LicenseOutcome::of_error(error),
            });
            if result.is_ok() {
                state.draft += 1;
            }
        }
        match result {
            Ok(license) => {
                self.cloud.billing.read_license_again(&key, Some(license));
                let members = &self.collab.members.workspace;
                if members.as_ref().map(|(scope, id)| (scope, Some(id)))
                    == Some((&key.scope, key.workspace_id.as_ref()))
                {
                    self.reload_workspace_members_preserving_feedback(cx);
                }
            }
            Err(LicenseMutationError::AlreadyExists | LicenseMutationError::NotFound) => {
                self.cloud.billing.read_license_again(&key, None);
            }
            Err(_) => {}
        }
        if let Some(error) = session_end {
            self.cloud_remote_error(key.scope, None, error, cx);
        }
        cx.notify();
    }
}

fn scope_and_workspace(key: &BillingKey) -> (AccountScope, String) {
    (
        key.scope.clone(),
        key.workspace_id.clone().unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn license_errors_map_to_page_outcomes_without_the_input() {
        let cases = [
            (
                LicenseMutationError::EmptyLicenseKey,
                LicenseOutcome::EmptyKey,
            ),
            (
                LicenseMutationError::EmptyLicenseFile,
                LicenseOutcome::EmptyFile,
            ),
            (
                LicenseMutationError::LicenseFileTooLarge,
                LicenseOutcome::FileTooLarge,
            ),
            (
                LicenseMutationError::AlreadyExists,
                LicenseOutcome::AlreadyActive,
            ),
            (LicenseMutationError::Expired, LicenseOutcome::Expired),
            (
                LicenseMutationError::InvalidLicense,
                LicenseOutcome::Invalid,
            ),
            (LicenseMutationError::NotFound, LicenseOutcome::NotFound),
            (
                LicenseMutationError::EmptyWorkspaceId,
                LicenseOutcome::Failed,
            ),
            (
                RemoteError::PermissionRevoked.into(),
                LicenseOutcome::PermissionDenied,
            ),
            (
                RemoteError::TransientNetwork.into(),
                LicenseOutcome::Network,
            ),
            (
                RemoteError::RateLimited {
                    retry_after_ms: None,
                }
                .into(),
                LicenseOutcome::Network,
            ),
            (
                RemoteError::Protocol("key AAAA-BBBB".into()).into(),
                LicenseOutcome::Failed,
            ),
            (RemoteError::SessionExpired.into(), LicenseOutcome::Failed),
        ];
        for (error, expected) in cases {
            let outcome = LicenseOutcome::of_error(&error);
            assert_eq!(outcome, expected, "{error:?}");
            assert!(outcome.is_error());
        }
        for op in [
            LicenseOp::Activate,
            LicenseOp::Install,
            LicenseOp::Deactivate,
        ] {
            assert!(!LicenseOutcome::done(op).is_error());
        }
    }
}
