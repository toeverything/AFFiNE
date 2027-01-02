//! `MobileAppState` cloud auth, server validation, EnableCloud, and revocation transitions.

use std::collections::BTreeMap;

use affine_client::{
    AccountAccess, AuthError, ClientError, CredentialVault, DEFAULT_CLOUD_SERVER_ID, EnableCloud,
    OAuthProvider, ServerEntry, SignInFlow, SignInStep, SignOutChoice, SignOutGuard,
    WorkspaceSyncStatus,
    remote::{CaptchaProof, ServerProbe, ServerProbePort, SessionGrant, SessionInfo, SessionPort},
};
use affine_i18n::Key;
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    MobileAppState, MobileSheet, PendingSignOutKind, SignInField, WorkspaceSelectorGroup, cloud::*,
};

impl CloudShellState {
    /// Resolves enabled OAuth providers for the currently selected server entry.
    pub fn resolve_oauth_providers(&self) -> Vec<MobileOAuthProvider> {
        Self::oauth_providers_for_entry(self.selected_server_entry())
    }

    /// Resolves enabled OAuth providers from the server entry's typed capabilities.
    pub fn oauth_providers_for_entry(entry: Option<&ServerEntry>) -> Vec<MobileOAuthProvider> {
        match entry.and_then(ServerEntry::oauth_providers) {
            Some(providers) => providers
                .iter()
                .map(|provider| match provider {
                    OAuthProvider::Google => MobileOAuthProvider::Google,
                    OAuthProvider::GitHub => MobileOAuthProvider::GitHub,
                    OAuthProvider::Apple => MobileOAuthProvider::Apple,
                    OAuthProvider::Oidc => MobileOAuthProvider::Oidc,
                })
                .collect(),
            None => MobileOAuthProvider::ALL.to_vec(),
        }
    }

    /// Records a server probe only when `server_id` still resolves to `expected_origin`.
    pub fn record_server_probe(
        &mut self,
        server_id: &str,
        expected_origin: &CanonicalOrigin,
        probe: &ServerProbe,
        clear_idle_flow: bool,
    ) -> bool {
        let origin_matches = self
            .registry
            .get_by_origin(expected_origin)
            .is_some_and(|entry| entry.id == server_id);
        if !origin_matches {
            return false;
        }
        self.record_server_version(server_id, probe.version.clone());
        self.registry.record_probe(server_id, probe);
        if clear_idle_flow
            && self.selected_server_id == server_id
            && matches!(
                self.sign_in_flow.as_ref().map(SignInFlow::step),
                Some(SignInStep::Idle)
            )
        {
            self.sign_in_flow = None;
        }
        true
    }

    /// Validates an email address matching AFFiNE `0.27.5` rules (rejecting control chars and
    /// domain labels over 63 bytes).
    pub fn is_valid_email(raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 254 {
            return false;
        }
        let Some((local, domain)) = trimmed.split_once('@') else {
            return false;
        };
        if domain.contains('@') || local.is_empty() || domain.is_empty() || local.len() > 64 {
            return false;
        }
        let local_ok = if local.len() >= 2 && local.starts_with('"') && local.ends_with('"') {
            let inner = &local[1..local.len() - 1];
            !inner.is_empty() && !inner.contains('"') && !inner.chars().any(char::is_control)
        } else {
            !local.starts_with('.')
                && !local.ends_with('.')
                && !local.contains("..")
                && local.chars().all(|c| {
                    !c.is_whitespace()
                        && !c.is_control()
                        && !matches!(
                            c,
                            '<' | '>' | '(' | ')' | '[' | ']' | '\\' | ',' | ';' | ':' | '@' | '"'
                        )
                })
        };
        if !local_ok {
            return false;
        }
        if domain.starts_with('[') && domain.ends_with(']') {
            let octets: Vec<&str> = domain[1..domain.len() - 1].split('.').collect();
            return octets.len() == 4
                && octets
                    .iter()
                    .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok());
        }
        let labels: Vec<&str> = domain.split('.').collect();
        if labels.len() < 2 {
            return false;
        }
        let Some(tld) = labels.last() else {
            return false;
        };
        if tld.len() < 2 || tld.len() > 63 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
            return false;
        }
        labels[..labels.len() - 1].iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    }
}

impl MobileAppState {
    pub(crate) fn is_active_field_masked(&self) -> bool {
        if self.active_sheet != MobileSheet::SignIn || self.cloud.sign_in_password_visible {
            return false;
        }
        matches!(
            self.cloud.sign_in_step(),
            Some(SignInStep::EnteringPassword { .. })
        ) || self.cloud.sign_in_focused_field == SignInField::Password
    }

    /// Sync settings cache (`account_email`, `account_plan`) from `cloud.active_account`.
    pub fn sync_account_settings(&mut self) {
        let locale = self.locale();
        if let Some(info) = self.cloud.active_account_info().cloned() {
            if self.cloud.effective_access(&info.scope) == AccountAccess::Sealed {
                self.settings.account_email.clear();
                self.settings.account_plan = Key::MobileShellAccountSignedOut.t(locale).to_string();
            } else {
                self.settings.account_email = info.email;
                self.settings.account_plan = info.plan_label;
            }
        } else {
            self.settings.account_email.clear();
            self.settings.account_plan = "Free".to_string();
        }
    }

    /// Group workspaces as official `AFFiNE Cloud`, then `Local storage`, then self-hosted
    /// `(Server, Account)` sections (matching JS `0.27.5` `SelectorMenu`).
    pub fn workspace_groups(&self) -> Vec<WorkspaceSelectorGroup> {
        let locale = self.locale();
        let mut local_indices = Vec::new();
        let mut per_account: BTreeMap<AccountScope, Vec<usize>> = BTreeMap::new();

        for (idx, ws) in self.workspace_store.iter().enumerate() {
            let Some(scope) = workspace_account_scope(ws) else {
                local_indices.push(idx);
                continue;
            };
            if self.cloud.is_workspace_sealed(&scope, &ws.summary.id) {
                continue;
            }
            per_account.entry(scope).or_default().push(idx);
        }

        let mut official_groups = Vec::new();
        let mut selfhosted_groups = Vec::new();
        for (scope, info) in &self.cloud.accounts {
            let access = self.cloud.effective_access(scope);
            if access == AccountAccess::Sealed {
                continue;
            }
            let workspaces = per_account.remove(scope).unwrap_or_default();
            let server_label = self.cloud.server_label(&scope.origin, locale);
            let group = WorkspaceSelectorGroup::Account {
                scope: scope.clone(),
                server_id: info.server_id.clone(),
                server_label,
                email: info.email.clone(),
                access,
                workspaces,
            };
            if info.server_id == DEFAULT_CLOUD_SERVER_ID {
                official_groups.push(group);
            } else {
                selfhosted_groups.push(group);
            }
        }
        for (scope, workspaces) in per_account {
            let server_label = self.cloud.server_label(&scope.origin, locale);
            let server_id = self
                .cloud
                .registry
                .list()
                .iter()
                .find(|s| CanonicalOrigin::parse(&s.base_url).ok().as_ref() == Some(&scope.origin))
                .map_or_else(|| DEFAULT_CLOUD_SERVER_ID.to_string(), |s| s.id.clone());
            let is_official = server_id == DEFAULT_CLOUD_SERVER_ID;
            let group = WorkspaceSelectorGroup::Account {
                server_id,
                server_label,
                email: scope.user_id.clone(),
                access: self.cloud.effective_access(&scope),
                scope,
                workspaces,
            };
            if is_official {
                official_groups.push(group);
            } else {
                selfhosted_groups.push(group);
            }
        }
        let mut groups = official_groups;
        groups.push(WorkspaceSelectorGroup::Local {
            workspaces: local_indices,
        });
        groups.extend(selfhosted_groups);
        groups
    }

    /// Entry 1 / 2 / 4: open `SignInSheet` (optionally targeted to an expired account & return sheet).
    pub fn open_sign_in_sheet(
        &mut self,
        target_account: Option<&AccountScope>,
        return_sheet: Option<MobileSheet>,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        self.cloud.sign_in_error = None;
        self.cloud.sign_in_flow = None;
        self.cloud.sign_in_return_sheet = return_sheet;
        if let Some(scope) = target_account {
            if let Some(info) = self.cloud.accounts.get(scope).cloned() {
                self.cloud.selected_server_id = info.server_id;
                self.cloud.email_field.set(info.email);
            }
        }
        self.cloud.password_field.clear();
        self.cloud.code_field.clear();
        self.cloud.captcha_field.clear();
        self.cloud.sign_in_password_visible = false;
        self.cloud.sign_in_focused_field = SignInField::Email;
        self.cloud.ensure_sign_in_flow();
        self.show_sign_in_sheet(trigger_a11y_id, now_ms);
    }

    fn show_sign_in_sheet(&mut self, trigger_a11y_id: Option<&str>, now_ms: f64) {
        self.cloud.sign_in_session_gen = self.cloud.sign_in_session_gen.wrapping_add(1);
        self.open_sheet_from(MobileSheet::SignIn, trigger_a11y_id, now_ms);
    }

    pub(crate) fn finish_sign_in_request(&mut self, req_gen: u64, session_gen: u64) -> bool {
        self.cloud.finish_cloud_request(req_gen)
            && self.active_sheet == MobileSheet::SignIn
            && self.cloud.sign_in_session_gen == session_gen
    }

    pub fn open_add_server_sheet(&mut self, trigger_a11y_id: Option<&str>, now_ms: f64) -> bool {
        if !self.cloud.can_add_self_hosted() {
            return false;
        }
        self.cloud.add_server_error = None;
        self.cloud.server_url_field.clear();
        self.cloud.sign_in_focused_field = SignInField::ServerUrl;
        self.open_sheet_from(MobileSheet::AddServer, trigger_a11y_id, now_ms);
        true
    }

    /// Entry 3: start `Enable AFFiNE Cloud` for `ws_id`; if signed out, route through `SignInSheet` first.
    pub fn start_enable_cloud_for_workspace(
        &mut self,
        ws_id: &str,
        trigger_a11y_id: Option<&str>,
        now_ms: f64,
    ) {
        let Some(ws) = self.workspace_store.iter().find(|w| w.summary.id == ws_id) else {
            return;
        };
        if ws.summary.is_cloud {
            return;
        }
        let ws_name = ws.summary.name.clone();
        if let Some(account) = self.cloud.active_account_info().cloned()
            && self.cloud.effective_access(&account.scope) == AccountAccess::Active
        {
            self.cloud.pending_enable_cloud_ws_id = None;
            self.cloud.enable_cloud = Some(EnableCloud::new(account.scope, ws_id, ws_name));
            self.cloud.enable_cloud_snapshot = None;
            self.cloud.enable_cloud_candidates.clear();
            self.cloud.enable_cloud_candidate_labels.clear();
            self.cloud.enable_cloud_selected_candidate = None;
            self.cloud.enable_cloud_error = None;
            self.open_sheet_from(MobileSheet::EnableCloud, trigger_a11y_id, now_ms);
            return;
        }
        self.cloud.pending_enable_cloud_ws_id = Some(ws_id.to_string());
        self.open_sign_in_sheet(None, None, trigger_a11y_id, now_ms);
    }

    /// Add a self-hosted server locally (after validating via `ServerRegistry::validate_endpoint`).
    pub fn submit_add_server_local(&mut self, now_ms: f64) -> Result<String, String> {
        let locale = self.locale();
        let raw = self.cloud.server_url_field.text.trim().to_string();
        if !self.cloud.can_add_self_hosted() {
            let msg = Key::MobileShellSelfHostedWebForbidden.t(locale).to_string();
            self.cloud.add_server_error = Some(msg.clone());
            return Err(msg);
        }
        let origin = self
            .cloud
            .registry
            .validate_endpoint(&raw)
            .map_err(|e| format_client_error(&e, locale))?;
        let id = format!("srv-{}", self.cloud.registry.list().len() + 1);
        match self
            .cloud
            .registry
            .add_self_hosted_server(&id, origin.as_str(), None)
        {
            Ok(entry) => {
                let server_id = entry.id.clone();
                self.cloud.selected_server_id = server_id.clone();
                self.cloud.sign_in_flow = None;
                self.cloud.add_server_error = None;
                self.cloud.ensure_sign_in_flow();
                self.show_sign_in_sheet(None, now_ms);
                Ok(server_id)
            }
            Err(err) => {
                let msg = format_client_error(&err, locale);
                self.cloud.add_server_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn probe_and_add_server_with_port(
        &mut self,
        port: &mut dyn ServerProbePort,
        now_ms: f64,
    ) -> Result<String, String> {
        let raw = self.cloud.server_url_field.text.trim().to_string();
        let id = self.next_self_hosted_server_id();
        let res = self
            .cloud
            .registry
            .probe_and_add(port, &id, &raw)
            .await
            .map(|(probe, entry)| (probe.version, entry.id.clone()));
        match res {
            Ok((version, entry_id)) => {
                let added = self.apply_add_server_result(Ok(entry_id), now_ms)?;
                self.cloud.record_server_version(&added, version);
                Ok(added)
            }
            Err(err) => self.apply_add_server_result(Err(err), now_ms),
        }
    }

    pub(crate) fn next_self_hosted_server_id(&self) -> String {
        let mut idx = self.cloud.registry.list().len() + 1;
        loop {
            let candidate = format!("srv-{idx}");
            if self.cloud.registry.get(&candidate).is_none() {
                return candidate;
            }
            idx += 1;
        }
    }

    pub(crate) fn apply_add_server_result(
        &mut self,
        res: Result<String, ClientError>,
        now_ms: f64,
    ) -> Result<String, String> {
        let locale = self.locale();
        match res {
            Ok(server_id) => {
                self.cloud.selected_server_id = server_id.clone();
                self.cloud.sign_in_flow = None;
                self.cloud.add_server_error = None;
                self.cloud.ensure_sign_in_flow();
                self.show_sign_in_sheet(None, now_ms);
                Ok(server_id)
            }
            Err(err) => {
                let msg = format_client_error(&err, locale);
                self.cloud.add_server_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn submit_sign_in_email_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), String> {
        let locale = self.locale();
        if let Err(msg) = self.cloud.check_selected_server_supported(locale) {
            self.cloud.sign_in_error = Some(msg.clone());
            return Err(msg);
        }
        let email = self.cloud.email_field.text.trim().to_string();
        if !email.contains('@') {
            let msg = Key::MobileShellInvalidEmailError.t(locale).to_string();
            self.cloud.sign_in_error = Some(msg.clone());
            return Err(msg);
        }
        self.cloud.sign_in_flow = None;
        if self.cloud.ensure_sign_in_flow().is_none() {
            return Err(Key::CloudSignInSelectServer.t(self.locale()).to_owned());
        }
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err(Key::CloudSignInSelectServer.t(self.locale()).to_owned());
        };
        let res = flow.submit_email(port, &email, now_ms).await;
        let next_field = match flow.step() {
            SignInStep::EnteringPassword { .. } => Some(SignInField::Password),
            SignInStep::EnteringCode { .. } => Some(SignInField::Code),
            SignInStep::SolvingCaptcha { .. } => Some(SignInField::Captcha),
            _ => None,
        };
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, next_field, now_ms)
    }

    pub(crate) fn apply_sign_in_step_result(
        &mut self,
        res: Result<(), AuthError>,
        next_field: Option<SignInField>,
        now_ms: i64,
    ) -> Result<(), String> {
        let locale = self.locale();
        match res {
            Ok(()) => {
                self.cloud.sign_in_error = None;
                if let Some(f) = next_field {
                    self.cloud.sign_in_focused_field = f;
                }
                if !matches!(
                    self.cloud.sign_in_step(),
                    Some(SignInStep::EnteringPassword { .. })
                ) {
                    self.cloud.sign_in_password_visible = false;
                }
                Ok(())
            }
            Err(err) => {
                let msg = format_auth_error(&err, now_ms, locale);
                self.cloud.sign_in_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn resend_code_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err(Key::CloudSignInSignInFailed.t(self.locale()).to_owned());
        };
        let res = flow.request_code(port, now_ms).await;
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, None, now_ms)
    }

    pub async fn resend_magic_link_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err(Key::CloudSignInSignInFailed.t(self.locale()).to_owned());
        };
        let res = flow
            .request_magic_link_for_host(port, self.cloud.registry.platform().host_kind(), now_ms)
            .await;
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, None, now_ms)
    }

    pub async fn submit_sign_in_captcha_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        proof: CaptchaProof,
        now_ms: i64,
    ) -> Result<(), String> {
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err(Key::CloudSignInSignInFailed.t(self.locale()).to_owned());
        };
        let res = flow.provide_captcha(port, proof, now_ms).await;
        let next_field =
            matches!(flow.step(), SignInStep::EnteringCode { .. }).then_some(SignInField::Code);
        self.cloud.sign_in_flow = Some(flow);
        self.apply_sign_in_step_result(res, next_field, now_ms)
    }

    pub async fn submit_sign_in_secret_with_port(
        &mut self,
        port: &mut dyn SessionPort,
        vault: &mut dyn CredentialVault,
        now_ms: f64,
    ) -> Result<(), String> {
        let locale = self.locale();
        let password = self.cloud.password_field.text.clone();
        let code = self.cloud.code_field.text.trim().to_string();
        let Some(mut flow) = self.cloud.sign_in_flow.take() else {
            return Err(Key::CloudSignInSignInFailed.t(self.locale()).to_owned());
        };
        let step = flow.step().clone();
        let res = match step {
            SignInStep::EnteringPassword { .. } => flow.submit_password(port, password).await,
            SignInStep::EnteringCode { .. } => flow.submit_code(port, code).await,
            _ => {
                self.cloud.sign_in_flow = Some(flow);
                return Err(format_auth_error(
                    &AuthError::InvalidStep,
                    now_ms as i64,
                    locale,
                ));
            }
        };
        self.cloud.sign_in_flow = Some(flow);
        match res {
            Ok(grant) => self.complete_sign_in_grant(vault, grant, now_ms).await,
            Err(err) => {
                let msg = format_auth_error(&err, now_ms as i64, locale);
                self.cloud.sign_in_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    pub async fn complete_sign_in_grant(
        &mut self,
        vault: &mut dyn CredentialVault,
        grant: SessionGrant,
        now_ms: f64,
    ) -> Result<(), String> {
        let locale = self.locale();
        let scope = grant.scope.clone();
        let session = grant.session.clone();
        self.cloud
            .auth
            .complete_sign_in(vault, grant)
            .await
            .map_err(|e| format_auth_error(&e, now_ms as i64, locale))?;
        self.cloud.native_signed_in_scopes.remove(&scope);
        self.cloud.reauth_required_scopes.remove(&scope);
        let email = self.cloud.email_field.text.trim().to_string();
        self.apply_signed_in_account(scope, &email, "Cloud", Some(session), now_ms, true);
        Ok(())
    }

    /// Update state after sign-in finishes, resuming any suspended `Enable AFFiNE Cloud` flow.
    pub fn register_signed_in_account(
        &mut self,
        scope: affine_store::AccountScope,
        email: &str,
        plan_label: &str,
        now_ms: f64,
    ) {
        self.apply_signed_in_account(scope, email, plan_label, None, now_ms, true);
    }

    pub(crate) fn apply_signed_in_account(
        &mut self,
        scope: affine_store::AccountScope,
        email: &str,
        plan_label: &str,
        session: Option<SessionInfo>,
        now_ms: f64,
        finish_sign_in: bool,
    ) {
        let resolved_email = if email.trim().is_empty() {
            scope.user_id.clone()
        } else {
            email.trim().to_string()
        };
        let display_name = resolved_email
            .split('@')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&scope.user_id)
            .to_string();
        let server_id = self
            .cloud
            .registry
            .list()
            .iter()
            .find(|s| CanonicalOrigin::parse(&s.base_url).ok().as_ref() == Some(&scope.origin))
            .map_or_else(|| self.cloud.selected_server_id.clone(), |s| s.id.clone());
        let existing_access = self.cloud.accounts.get(&scope).map(|a| a.access);
        let native_override = self.cloud.native_signed_in_scopes.contains(&scope);
        let is_sealed = self.cloud.shadow_sealed.contains(&(scope.clone(), None))
            || self.cloud.auth.access(&scope) == AccountAccess::Sealed
            || (!finish_sign_in && existing_access == Some(AccountAccess::Sealed));
        let is_expired = !is_sealed
            && ((!native_override
                && self.cloud.auth.access(&scope) == AccountAccess::ReauthRequired)
                || (!finish_sign_in
                    && (existing_access == Some(AccountAccess::ReauthRequired)
                        || self.cloud.reauth_required_scopes.contains(&scope))));
        if finish_sign_in && !is_sealed && !is_expired {
            self.cloud.reauth_required_scopes.remove(&scope);
        }
        let access = if is_sealed {
            AccountAccess::Sealed
        } else if is_expired {
            AccountAccess::ReauthRequired
        } else {
            AccountAccess::Active
        };
        self.cloud.accounts.insert(
            scope.clone(),
            MobileAccountInfo {
                scope: scope.clone(),
                display_name,
                email: resolved_email,
                server_id,
                plan_label: plan_label.to_string(),
                access,
            },
        );
        if let Some(sess) = session {
            let list = self.cloud.active_sessions.entry(scope.clone()).or_default();
            list.retain(|existing| existing.id != sess.id);
            list.insert(0, sess);
        }
        if !is_sealed {
            if finish_sign_in {
                self.cloud.record_account_session_epoch(&scope);
                self.cloud.active_account = Some(scope.clone());
                self.cloud.pending_device_revoke = None;
                self.cloud.clear_pending_sign_out_prompt();
                self.cloud.cancel_waiting_sign_out_for_scope(&scope);
                self.cloud.pending_revoke_all_cleanup.remove(&scope);
                if self
                    .cloud
                    .saved_local_copy_cache
                    .as_ref()
                    .is_some_and(|(s, _, _)| s == &scope)
                {
                    self.cloud.saved_local_copy_cache = None;
                }
            } else if !native_override && let Some(epoch) = self.cloud.auth.session_epoch(&scope) {
                self.cloud
                    .account_session_epochs
                    .insert(scope.clone(), epoch);
            } else if !self.cloud.account_session_epochs.contains_key(&scope) {
                self.cloud.record_account_session_epoch(&scope);
            }
            for ws in &mut self.workspace_store {
                if workspace_account_scope(ws).as_ref() == Some(&scope) && ws.summary.is_cloud {
                    ws.sync_status = if is_expired {
                        WorkspaceSyncStatus::AuthRequired
                    } else {
                        WorkspaceSyncStatus::Synced
                    };
                }
            }
        }
        self.sync_account_settings();
        if !finish_sign_in || is_sealed {
            return;
        }

        self.cloud.sign_in_flow = None;
        self.cloud.sign_in_error = None;
        self.cloud.password_field.clear();
        self.cloud.code_field.clear();
        if let Some(pending_ws_id) = self.cloud.pending_enable_cloud_ws_id.take()
            && let Some(ws) = self
                .workspace_store
                .iter()
                .find(|w| w.summary.id == pending_ws_id && !w.summary.is_cloud)
        {
            let ws_name = ws.summary.name.clone();
            self.cloud.enable_cloud = Some(EnableCloud::new(scope, pending_ws_id, ws_name));
            self.cloud.enable_cloud_snapshot = None;
            self.cloud.enable_cloud_candidates.clear();
            self.cloud.enable_cloud_candidate_labels.clear();
            self.cloud.enable_cloud_selected_candidate = None;
            self.cloud.enable_cloud_error = None;
            self.open_sheet_from(MobileSheet::EnableCloud, None, now_ms);
            return;
        }
        if let Some(ret) = self.cloud.sign_in_return_sheet.take() {
            self.open_sheet_from(ret, None, now_ms);
        } else {
            self.close_sheet(now_ms);
        }
    }

    /// Initiate sign-out for `scope`; if `pending_count > 0`, open the 3-choice confirmation sheet.
    pub fn request_sign_out(
        &mut self,
        scope: &affine_store::AccountScope,
        pending_count: usize,
        now_ms: f64,
    ) {
        self.cloud.pending_device_revoke = None;
        self.cloud.pending_sign_out_kind = PendingSignOutKind::SignOut;
        self.cloud.pending_sign_out_epoch = self.cloud.session_epoch_for(scope);
        self.cloud.sign_out_error = None;
        match affine_client::AuthCoordinator::sign_out_guard(pending_count) {
            SignOutGuard::Clear => {
                self.remove_account_and_cloud_workspaces(scope, false, now_ms);
                self.close_sheet(now_ms);
            }
            guard @ SignOutGuard::UnsyncedChanges { .. } => {
                self.cloud.pending_sign_out_scope = Some(scope.clone());
                self.cloud.pending_sign_out_guard = Some(guard);
                self.open_sheet_from(
                    MobileSheet::ConfirmSignOut,
                    Some("mobile.sheet.account.sign_out_btn"),
                    now_ms,
                );
            }
        }
    }

    pub fn resolve_sign_out_choice(&mut self, choice: SignOutChoice, now_ms: f64) {
        let Some(scope) = self.cloud.pending_sign_out_scope.clone() else {
            self.close_sheet(now_ms);
            return;
        };
        let kind = self.cloud.pending_sign_out_kind;
        if kind != PendingSignOutKind::SignOut {
            if matches!(choice, SignOutChoice::WaitUntilSynced) {
                self.cloud.clear_pending_sign_out_prompt();
                self.cloud.sign_out_error = None;
                self.close_sheet(now_ms);
            } else {
                // Keep pending_sign_out_* intact so the sheet stays retryable and never degrades
                // to single-device offline sign-out on subsequent taps.
                let locale = self.locale();
                self.cloud.sign_out_error = Some(Key::CloudSignInServerError.t(locale).to_owned());
            }
            return;
        }
        self.cloud.clear_pending_sign_out_prompt();
        self.cloud.sign_out_error = None;
        match choice {
            SignOutChoice::WaitUntilSynced => {
                self.close_sheet(now_ms);
            }
            SignOutChoice::SaveLocalCopyThenSignOut => {
                self.remove_account_and_cloud_workspaces(&scope, true, now_ms);
                self.close_sheet(now_ms);
            }
            SignOutChoice::DiscardUnsyncedAndSignOut => {
                self.remove_account_and_cloud_workspaces(&scope, false, now_ms);
                self.close_sheet(now_ms);
            }
        }
    }
}
