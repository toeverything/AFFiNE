//! Read-only billing of the settings pages: the subscriptions and invoices of an account, the
//! team billing of a cloud workspace, and the license of a self-hosted workspace.
//!
//! Each page shows only for the account or workspace whose server allows it, so no request
//! goes to a server, an account, or a role that would refuse it.

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};

use affine_client::{
    auth::AccountAccess,
    remote::{
        AccountBilling, BillingPort, MAX_BILLING_INVOICE_PAGE_SIZE, RemoteError,
        ServerCapabilities, ServerDeployment, WorkspaceBilling, WorkspaceLicense,
    },
    server::ServerEntry,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::Context;

use super::{
    DesktopCloud, DesktopCloudState, license_ops::LicenseWriteState, settings_ops::SettingsTask,
};
use crate::DesktopShellView;

/// The invoices on one page of a billing history, as the web `0.27.5` pages show them.
pub const INVOICE_PAGE_SIZE: u32 = 8;
const _: () = assert!(INVOICE_PAGE_SIZE <= MAX_BILLING_INVOICE_PAGE_SIZE);

/// The time after a failed capability or first billing read before the settings pages ask
/// again on their own.
const PROBE_RETRY_MS: i64 = 60_000;

static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

/// A new view token, larger than every earlier one. The settings modal takes one when it opens
/// and one each time it shows another page. A read made for an earlier token is read again
/// once, so a reopened page shows current billing.
pub(crate) fn next_billing_view() -> u64 {
    NEXT_VIEW.fetch_add(1, Ordering::Relaxed)
}

/// Whether the capabilities of a server must be read from the billing port: only for a
/// registry entry that no probe ever stored, which has neither capabilities nor a captcha flag.
/// A probed entry without capabilities stays unknown, and its billing pages stay hidden.
pub(crate) fn needs_capability_read(entry: Option<&ServerEntry>) -> bool {
    entry.is_some_and(|entry| {
        entry.cached_capabilities().is_none() && entry.captcha_required.is_none()
    })
}

/// The account, its sign-in, and the workspace that one billing answer belongs to. An answer
/// for another key never shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BillingKey {
    pub(crate) scope: AccountScope,
    pub(crate) generation: Option<u64>,
    pub(crate) workspace_id: Option<String>,
}

/// One billing read and what it gave. `data` keeps the page that it is for, so a page change
/// or a refresh keeps the shown page until the next answer arrives.
#[derive(Clone, Debug)]
pub(crate) struct BillingEntry<T> {
    pub(crate) key: BillingKey,
    pub(crate) data: Option<(u32, T)>,
    /// The page of the last read, which a retry reads again.
    pub(crate) requested_page: u32,
    pub(crate) loading: bool,
    pub(crate) error: Option<super::SettingsError>,
    /// When the last read failed, on the cloud clock.
    failed_at_ms: Option<i64>,
    /// The view token of the last read.
    view: u64,
    request: u64,
}

impl<T> BillingEntry<T> {
    /// The entry, while it belongs to `key`.
    pub(crate) fn of<'a>(entry: &'a Option<Self>, key: &BillingKey) -> Option<&'a Self> {
        entry.as_ref().filter(|entry| &entry.key == key)
    }

    /// Whether a page for `key` and view token `view` reads again: no read for this key or this
    /// view yet, or a read that gave no data failed `PROBE_RETRY_MS` ago.
    pub(crate) fn needs_read(
        entry: &Option<Self>,
        key: &BillingKey,
        view: u64,
        now_ms: i64,
    ) -> bool {
        let Some(entry) = Self::of(entry, key) else {
            return true;
        };
        !entry.loading
            && (entry.view < view
                || entry.data.is_none()
                    && entry
                        .failed_at_ms
                        .is_some_and(|at| now_ms - at >= PROBE_RETRY_MS))
    }
}

#[derive(Clone, Copy, Debug)]
enum Probe {
    Loading,
    Known(ServerCapabilities),
    Failed { at_ms: i64 },
}

#[derive(Debug, Default)]
pub struct BillingState {
    pub(crate) account: Option<BillingEntry<AccountBilling>>,
    pub(crate) workspace: Option<BillingEntry<WorkspaceBilling>>,
    pub(crate) license: Option<BillingEntry<Option<WorkspaceLicense>>>,
    pub(crate) license_write: LicenseWriteState,
    probes: BTreeMap<String, Probe>,
    next_request: u64,
}

impl BillingState {
    /// Drop the billing of every account that `active` refuses, such as one that signed out,
    /// was deleted, or lost its session.
    pub(super) fn retain_active(&mut self, active: impl Fn(&AccountScope) -> bool) {
        if self.account.as_ref().is_some_and(|e| !active(&e.key.scope)) {
            self.account = None;
        }
        if self
            .workspace
            .as_ref()
            .is_some_and(|e| !active(&e.key.scope))
        {
            self.workspace = None;
        }
        if self.license.as_ref().is_some_and(|e| !active(&e.key.scope)) {
            self.license = None;
        }
        if self
            .license_write
            .key()
            .is_some_and(|key| !active(&key.scope))
        {
            self.license_write.reset();
        }
    }

    /// Mark the license read of `key` out of date, so the page reads it again. Until that read
    /// gives an answer, the page shows `changed`, the license that a change left, or else what
    /// it showed before. A license change leaves the server capabilities and the workspace
    /// billing as they are.
    pub(super) fn read_license_again(
        &mut self,
        key: &BillingKey,
        changed: Option<Option<WorkspaceLicense>>,
    ) {
        if let Some(entry) = self.license.as_mut().filter(|entry| &entry.key == key) {
            if let Some(license) = changed {
                entry.data = Some((0, license));
                entry.error = None;
            }
            entry.view = 0;
        }
    }
}

/// Which billing read a settings page asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BillingTarget {
    Account,
    Workspace,
    License,
}

impl DesktopCloud {
    /// Give the settings pages the billing port of the server. Without it they show no billing.
    pub fn with_billing(mut self, port: Box<dyn BillingPort>) -> Self {
        self.billing = Some(port);
        self
    }

    fn billing_port(
        &mut self,
        scope: &AccountScope,
    ) -> Result<&mut (dyn BillingPort + 'static), RemoteError> {
        if self.coordinator.access(scope) != AccountAccess::Active {
            return Err(RemoteError::SessionExpired);
        }
        self.billing.as_deref_mut().ok_or(RemoteError::ReadOnly)
    }
}

impl DesktopCloudState {
    /// The capabilities of the server at `origin`: the ones that its registry entry cached from
    /// the last probe, else the ones that this session read for an entry without them.
    pub(crate) fn server_capabilities(
        &self,
        origin: &CanonicalOrigin,
    ) -> Option<ServerCapabilities> {
        let cached = self
            .servers
            .iter()
            .find(|entry| entry.base_url == origin.as_str())
            .and_then(|entry| entry.cached_capabilities().copied());
        cached.or(match self.billing.probes.get(origin.as_str()) {
            Some(Probe::Known(caps)) => Some(*caps),
            _ => None,
        })
    }
}

impl DesktopShellView {
    /// The signed-in account whose server takes payments, which has an account `Billing` page.
    pub(crate) fn account_billing_key(&self) -> Option<BillingKey> {
        let scope = self.cloud.active_scope.clone()?;
        let caps = self.cloud.server_capabilities(&scope.origin)?;
        (self.cloud.has_billing_port
            && caps.has_payment
            && self.cloud.access(&scope) == AccountAccess::Active)
            .then(|| self.billing_key(scope, None))
    }

    /// The active cloud workspace when the signed-in account owns it and its server runs as
    /// `deployment`. Unknown capabilities or an unknown role give `None`.
    fn owned_workspace_key(&self, deployment: ServerDeployment) -> Option<BillingKey> {
        let (scope, workspace_id, _, _) = self.active_cloud_workspace()?;
        let caps = self.cloud.server_capabilities(&scope.origin)?;
        let members = &self.collab.members;
        let owner = members.workspace.as_ref() == Some(&(scope.clone(), workspace_id.clone()))
            && members.capabilities().is_some_and(|caps| caps.is_owner);
        let payment = deployment == ServerDeployment::Selfhosted || caps.has_payment;
        (self.cloud.has_billing_port
            && owner
            && payment
            && caps.deployment == deployment
            && self.cloud.access(&scope) == AccountAccess::Active)
            .then(|| self.billing_key(scope, Some(workspace_id)))
    }

    /// The owned workspace of a managed cloud server that takes payments. Its billing read
    /// tells whether it is a team workspace.
    pub(crate) fn workspace_billing_key(&self) -> Option<BillingKey> {
        self.owned_workspace_key(ServerDeployment::Cloud)
    }

    /// Whether the workspace `Billing` page shows: the owner of a team workspace on a managed
    /// cloud server that takes payments.
    pub(crate) fn workspace_billing_visible(&self) -> bool {
        self.workspace_billing_key().is_some_and(|key| {
            BillingEntry::of(&self.cloud.billing.workspace, &key)
                .and_then(|entry| entry.data.as_ref())
                .is_some_and(|(_, billing)| billing.is_team)
        })
    }

    /// The owned workspace of a self-hosted server, which has a `License` page.
    pub(crate) fn license_key(&self) -> Option<BillingKey> {
        self.owned_workspace_key(ServerDeployment::Selfhosted)
    }

    /// Whether the active cloud workspace sits on a free OSS self-hosted server (`SelfhostedOss` without `SelfhostedPro`).
    pub(crate) fn active_workspace_is_free_oss(&self) -> bool {
        self.active_cloud_workspace()
            .and_then(|(scope, _, _, _)| self.cloud.server_capabilities(&scope.origin))
            .is_some_and(ServerCapabilities::is_free_oss)
    }

    fn billing_key(&self, scope: AccountScope, workspace_id: Option<String>) -> BillingKey {
        BillingKey {
            generation: self.cloud.auth_generation(&scope),
            scope,
            workspace_id,
        }
    }

    /// Whether this session should read the server capabilities for `scope` now.
    pub(crate) fn needs_capability_read_for(&self, scope: &AccountScope) -> bool {
        if !self.cloud.has_billing_port {
            return false;
        }
        let now_ms = self.cloud_now_ms();
        let entry = (self.cloud.servers.iter()).find(|e| e.base_url == scope.origin.as_str());
        let due = match self.cloud.billing.probes.get(scope.origin.as_str()) {
            None => true,
            Some(Probe::Failed { at_ms }) => now_ms.saturating_sub(*at_ms) >= PROBE_RETRY_MS,
            Some(Probe::Loading | Probe::Known(_)) => false,
        };
        due && needs_capability_read(entry) && self.cloud.access(scope) == AccountAccess::Active
    }

    /// The first signed-in account, of the active account and the account of the active cloud
    /// workspace, whose server capabilities this session has to read now.
    pub(crate) fn capability_read_scope(&self) -> Option<AccountScope> {
        if !self.cloud.has_billing_port {
            return None;
        }
        let workspace = self.active_cloud_workspace().map(|(scope, ..)| scope);
        self.cloud
            .active_scope
            .clone()
            .into_iter()
            .chain(workspace)
            .find(|scope| self.needs_capability_read_for(scope))
    }

    /// Clear a recorded failed capability probe for `origin` so an explicit navigation
    /// (such as switching administration tabs) can retry before the 60s same-page cooldown.
    pub(crate) fn clear_failed_capability_probe(&mut self, origin: &CanonicalOrigin) {
        if matches!(
            self.cloud.billing.probes.get(origin.as_str()),
            Some(Probe::Failed { .. })
        ) {
            self.cloud.billing.probes.remove(origin.as_str());
        }
    }

    /// Read the server capabilities of `capability_read_scope` from the billing port.
    ///
    /// Only registry entries that were stored before the client cached the probe result lack
    /// them. A probe stores them when the account signs in again or the server config is
    /// refreshed, so this read can go when no stored entry is older than that cache.
    pub(crate) fn request_server_capabilities(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.capability_read_scope() else {
            return;
        };
        self.request_server_capabilities_for(scope, cx);
    }

    /// Read the server capabilities of `scope` from the billing port when it is due and the
    /// cloud runtime is idle.
    pub(crate) fn request_server_capabilities_for(
        &mut self,
        scope: AccountScope,
        cx: &mut Context<Self>,
    ) {
        if !self.needs_capability_read_for(&scope) || self.cloud_runtime.is_none() {
            return;
        }
        let origin = scope.origin.clone();
        let key = origin.as_str().to_owned();
        let expected = self.cloud.auth_generation(&scope);
        self.cloud
            .billing
            .probes
            .insert(key.clone(), Probe::Loading);
        let task_scope = scope.clone();
        self.cloud.background_read = true;
        self.run_cloud(
            async move |cloud| {
                Ok(match cloud.billing_port(&task_scope) {
                    Ok(port) => port.server_capabilities(&origin).await,
                    Err(error) => Err(error),
                })
            },
            move |this, result, cx| {
                let session_end = this.billing_session_end(&scope, expected, &result);
                let known = result.as_ref().ok().copied();
                let probe = match result {
                    Ok(caps) => Probe::Known(caps),
                    Err(_) => {
                        let at_ms = this.cloud_now_ms();
                        this.render_at_retry(cx);
                        Probe::Failed { at_ms }
                    }
                };
                this.cloud.billing.probes.insert(key, probe);
                if let Some(caps) = known {
                    this.on_admin_capabilities_known(&scope, caps, cx);
                }
                this.finish_billing_read(scope, session_end, cx);
            },
            cx,
        );
    }

    /// Render again once a failed read may go again, so an open settings page reads again on
    /// its own.
    fn render_at_retry(&self, cx: &mut Context<Self>) {
        let timer =
            (self.cloud_clock.0).timer(std::time::Duration::from_millis(PROBE_RETRY_MS as u64));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The error that ends the same sign-in of `scope` that a billing read started under.
    fn billing_session_end<T>(
        &self,
        scope: &AccountScope,
        expected: Option<u64>,
        result: &Result<T, RemoteError>,
    ) -> Option<RemoteError> {
        match result {
            Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted))
                if self.cloud.access(scope) == AccountAccess::Active
                    && self.cloud.auth_generation(scope) == expected =>
            {
                Some(error.clone())
            }
            _ => None,
        }
    }

    /// Give the runtime to the account action that waited for a billing read, or end the
    /// session that the read found ended, which drops that action.
    fn finish_billing_read(
        &mut self,
        scope: AccountScope,
        session_end: Option<RemoteError>,
        cx: &mut Context<Self>,
    ) {
        if session_end.is_some() {
            self.drop_deferred_account_action(&scope);
        }
        self.run_deferred_account_action(cx);
        if let Some(error) = session_end {
            self.cloud_remote_error(scope, None, error, cx);
        }
        cx.notify();
    }

    /// Load `page` of the billing read of `target` when its page shows. A busy runtime starts
    /// nothing, and the page asks again after the runtime frees.
    pub(crate) fn fetch_billing(
        &mut self,
        target: BillingTarget,
        page: u32,
        view: u64,
        cx: &mut Context<Self>,
    ) {
        let skip = page.saturating_mul(INVOICE_PAGE_SIZE);
        match target {
            BillingTarget::Account => {
                let Some(key) = self.account_billing_key() else {
                    return;
                };
                self.start_billing(
                    key,
                    (page, view),
                    |state| &mut state.account,
                    Box::new(move |cloud, scope| {
                        Box::pin(async move {
                            (cloud.billing_port(scope)?)
                                .account_billing(scope, skip, INVOICE_PAGE_SIZE)
                                .await
                        })
                    }),
                    cx,
                );
            }
            BillingTarget::Workspace => {
                let Some(key) = self.workspace_billing_key() else {
                    return;
                };
                let workspace_id = key.workspace_id.clone().unwrap_or_default();
                self.start_billing(
                    key,
                    (page, view),
                    |state| &mut state.workspace,
                    Box::new(move |cloud, scope| {
                        Box::pin(async move {
                            (cloud.billing_port(scope)?)
                                .workspace_billing(scope, &workspace_id, skip, INVOICE_PAGE_SIZE)
                                .await
                        })
                    }),
                    cx,
                );
            }
            BillingTarget::License => {
                if self.active_workspace_is_free_oss() {
                    return;
                }
                let Some(key) = self.license_key() else {
                    return;
                };
                let workspace_id = key.workspace_id.clone().unwrap_or_default();
                self.start_billing(
                    key,
                    (0, view),
                    |state| &mut state.license,
                    Box::new(move |cloud, scope| {
                        Box::pin(async move {
                            (cloud.billing_port(scope)?)
                                .workspace_license(scope, &workspace_id)
                                .await
                        })
                    }),
                    cx,
                );
            }
        }
    }

    /// Run one billing read for `key`. Its answer applies only while it is the last read of
    /// its slot and the same sign-in of the account is active.
    fn start_billing<T: 'static>(
        &mut self,
        key: BillingKey,
        (page, view): (u32, u64),
        slot: fn(&mut BillingState) -> &mut Option<BillingEntry<T>>,
        task: SettingsTask<T>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud_runtime.is_none() {
            return;
        }
        let entry = slot(&mut self.cloud.billing);
        if entry
            .as_ref()
            .is_some_and(|entry| entry.key == key && entry.loading)
        {
            return;
        }
        self.cloud.billing.next_request += 1;
        let request = self.cloud.billing.next_request;
        let entry = slot(&mut self.cloud.billing);
        let data = entry
            .take()
            .filter(|entry| entry.key == key)
            .and_then(|entry| entry.data);
        *entry = Some(BillingEntry {
            key: key.clone(),
            data,
            requested_page: page,
            loading: true,
            error: None,
            failed_at_ms: None,
            view,
            request,
        });
        cx.notify();
        let scope = key.scope.clone();
        // No account action waits for this read: a sign-out waits for it and then runs.
        self.cloud.background_read = true;
        self.run_cloud(
            async move |cloud| Ok(task(cloud, &scope).await),
            move |this, result, cx| {
                let session_end = this.billing_session_end(&key.scope, key.generation, &result);
                let current = this.cloud.access(&key.scope) == AccountAccess::Active
                    && this.cloud.auth_generation(&key.scope) == key.generation;
                let now_ms = this.cloud_now_ms();
                let failed = result.is_err();
                let entry = slot(&mut this.cloud.billing);
                if entry.as_ref().is_some_and(|entry| entry.request == request) {
                    if !current {
                        *entry = None;
                    } else if let Some(entry) = entry {
                        entry.loading = false;
                        match result {
                            Ok(data) => {
                                entry.data = Some((page, data));
                                entry.error = None;
                            }
                            Err(error) => {
                                entry.error = Some(super::SettingsError::Remote(error));
                                entry.failed_at_ms = Some(now_ms);
                            }
                        }
                    }
                }
                if failed && current {
                    this.render_at_retry(cx);
                }
                this.finish_billing_read(key.scope, session_end, cx);
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_license_change_marks_only_the_license_of_its_workspace_out_of_date() {
        use affine_client::remote::BillingInterval;

        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://affine.example.com").expect("origin"),
            user_id: "lin".into(),
        };
        let key = |workspace: &str| BillingKey {
            scope: scope.clone(),
            generation: Some(1),
            workspace_id: Some(workspace.into()),
        };
        let before = WorkspaceLicense {
            quantity: 5,
            interval: BillingInterval::Month,
            installed_at_ms: 0,
            validated_at_ms: 0,
            expired_at_ms: None,
            variant: None,
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        };
        let after = WorkspaceLicense {
            quantity: 10,
            ..before.clone()
        };
        // (changed workspace, what the change left, (view, shown license) after it)
        let cases = [
            ("ws", Some(Some(after.clone())), (0, (0, Some(after)))),
            ("ws", Some(None), (0, (0, None))),
            ("ws", None, (0, (1, Some(before.clone())))),
            ("ws-other", Some(None), (7, (1, Some(before.clone())))),
        ];
        for (changed, left, expected) in cases {
            let mut state = BillingState {
                license: Some(BillingEntry {
                    key: key("ws"),
                    data: Some((1, Some(before.clone()))),
                    requested_page: 1,
                    loading: false,
                    error: None,
                    failed_at_ms: None,
                    view: 7,
                    request: 1,
                }),
                ..BillingState::default()
            };
            let caps = ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            };
            state
                .probes
                .insert(scope.origin.as_str().into(), Probe::Known(caps));
            state.read_license_again(&key(changed), left.clone());
            let entry = state.license.as_ref().expect("license entry");
            let shown = (entry.view, entry.data.clone().expect("shown license"));
            assert_eq!(shown, expected, "{changed} {left:?}");
            // The capabilities of the server stay, so the page never closes for a moment.
            assert!(
                matches!(state.probes.values().next(), Some(Probe::Known(_))),
                "{changed}"
            );
        }
    }

    #[test]
    fn only_registry_entries_that_no_probe_stored_read_capabilities() {
        let entry = |capabilities, captcha_required| ServerEntry {
            id: "server".into(),
            base_url: "https://app.affine.pro".into(),
            is_self_hosted: false,
            built_in: true,
            capabilities,
            captcha_required,
            oauth_providers: None,
            config: None,
        };
        let caps = ServerCapabilities {
            deployment: ServerDeployment::Cloud,
            has_payment: true,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        };
        for (entry, expected) in [
            (None, false),
            (Some(entry(None, None)), true),
            (Some(entry(None, Some(false))), false),
            (Some(entry(Some(caps), None)), false),
            (Some(entry(Some(caps), Some(true))), false),
        ] {
            assert_eq!(needs_capability_read(entry.as_ref()), expected, "{entry:?}");
        }
    }
}
