//! Deterministic table-driven tests for Desktop cloud auth error forwarding,
//! `AccountDeleted` account-wide sealing, and off-catalog `Sealed` retention.
#![cfg(not(target_family = "wasm"))]

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use affine_client::{
    ClientError,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    remote::{
        AcceptInviteOutcome, AccountMail, AccountPort, AccountProfile, AccountSecurity,
        CaptchaProof, CatalogPort, DocHistoryEntry, DocHistoryPage, DocHistoryPort,
        DocHistorySnapshot, InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview,
        InviteToken, LoginExchange, LoginPreflight, MemberInviteStatus, MemberPage, MemberQuery,
        MemberUserId, MentionInput, MentionOutcome, OAuthStart, Quota, RefreshAttempt, RemoteError,
        RemoteFuture, RemoteWorkspace, ServerProbe, ServerProbePort, SessionGrant, SessionInfo,
        SessionPort, UserSettings, UserSettingsPatch, UserSettingsPort, WorkspaceCapabilities,
        WorkspaceMember, WorkspaceMembersPort, WorkspaceQuota, WorkspaceRole,
        WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
    },
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration};

pub(super) fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://cloud.example.com").expect("origin")
}

pub(super) fn scope() -> AccountScope {
    AccountScope {
        origin: origin(),
        user_id: "lin".into(),
    }
}

pub(super) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

#[derive(Default)]
pub(super) struct TestVault {
    pub(super) records: BTreeMap<AccountScope, AccountCredentials>,
}

impl TestVault {
    pub(super) fn signed_in(scope: &AccountScope) -> Self {
        let mut records = BTreeMap::new();
        records.insert(
            scope.clone(),
            AccountCredentials {
                scope: scope.clone(),
                generation: 1,
                session_epoch: 1,
                session: SessionInfo {
                    id: "sess-1".into(),
                    device_name: None,
                    expires_at_ms: None,
                    ..Default::default()
                },
                credential: StoredCredential::Tokens {
                    access_token: "tok".into(),
                    refresh_token: "ref".into(),
                    access_expires_at_ms: Some(10_000_000),
                },
                session_expired: false,
                pending_refresh: None,
            },
        );
        Self { records }
    }
}

impl CredentialVault for TestVault {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self.records.keys().cloned().collect();
        Box::pin(async move { Ok(keys) })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let value = self.records.get(scope).cloned();
        Box::pin(async move { value.ok_or(VaultError::NotFound) })
    }

    fn compare_and_swap(
        &mut self,
        _expected_generation: Option<u64>,
        record: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        self.records.insert(record.scope.clone(), record);
        Box::pin(async { Ok(()) })
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        self.records.remove(scope);
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
pub(super) struct TestCloudHost {
    pub(super) effects: Rc<RefCell<Vec<AuthEffect>>>,
    pub(super) open_error: Rc<RefCell<Option<RemoteError>>>,
    pub(super) open_calls: Rc<RefCell<usize>>,
}

impl DesktopCloudHost for TestCloudHost {
    fn apply_account_effect<'a>(
        &'a mut self,
        effect: AuthEffect,
        _now_ms: i64,
    ) -> SourceFuture<'a, ()> {
        self.effects.borrow_mut().push(effect);
        Box::pin(async { Ok(()) })
    }

    fn pending_changes<'a>(&'a mut self, _scope: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }

    fn open_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        *self.open_calls.borrow_mut() += 1;
        let err = self.open_error.borrow().clone();
        Box::pin(async move {
            Err(match err {
                Some(remote) => ClientError::Remote(remote),
                None => ClientError::Host("not configured".into()),
            })
        })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _local_workspace_id: &'a str,
        _name: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(ClientError::Host("not configured".into())) })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok("http://127.0.0.1/callback".into()) })
    }

    fn open_authorization_url<'a>(
        &'a mut self,
        _url: &'a str,
        _expected_state: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Clone, Default)]
pub(super) struct TestServices {
    pub(super) revoke_all_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) quota_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) sessions_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) user_settings_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) workspace_quota_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) workspace_sharing_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) root_snapshot_err: Rc<RefCell<Option<RemoteError>>>,
    pub(super) workspaces: Rc<RefCell<Vec<RemoteWorkspace>>>,
}

impl SessionPort for TestServices {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Ok(String::new()) })
    }
    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::SessionExpired) })
    }
    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        let err = self.revoke_all_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        })
    }
    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        let err = self.sessions_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Ok(Vec::new()),
            }
        })
    }
}

impl CatalogPort for TestServices {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let list = self.workspaces.borrow().clone();
        Box::pin(async move { Ok(list) })
    }
    fn workspace_root_snapshot<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<Vec<u8>>> {
        let err = self.root_snapshot_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Ok(None),
            }
        })
    }
    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        let id = scope.user_id.clone();
        Box::pin(async move {
            Ok(AccountProfile {
                id,
                email: Some("lin@example.com".into()),
                name: Some("Lin".into()),
                avatar_url: None,
            })
        })
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        let err = self.quota_err.borrow().clone();
        Box::pin(async move { Err(err.unwrap_or(RemoteError::TransientNetwork)) })
    }
}

impl ServerProbePort for TestServices {
    fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async {
            Ok(ServerProbe {
                name: "AFFiNE Cloud".into(),
                version: "0.27.5".into(),
                captcha_required: false,
                capabilities: None,
                oauth_providers: None,
                config: None,
            })
        })
    }
}

impl UserSettingsPort for TestServices {
    fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
        let err = self.user_settings_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Ok(UserSettings {
                    receive_comment_email: false,
                    receive_invitation_email: false,
                    receive_mention_email: false,
                }),
            }
        })
    }
    fn update_user_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: UserSettingsPatch,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl AccountPort for TestServices {
    fn account_security<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountSecurity> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn rename_account<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn upload_avatar<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Vec<u8>,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
    fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn send_account_mail<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: AccountMail,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl WorkspaceSettingsPort for TestServices {
    fn workspace_quota<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceQuota> {
        let err = self.workspace_quota_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Err(RemoteError::TransientNetwork),
            }
        })
    }
    fn workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        let err = self.workspace_sharing_err.borrow().clone();
        Box::pin(async move {
            match err {
                Some(e) => Err(e),
                None => Ok(WorkspaceSharing {
                    sharing_enabled: true,
                    url_preview_enabled: true,
                }),
            }
        })
    }
    fn update_workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: WorkspaceSharingPatch,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
}

pub(super) struct StubMembersPort {
    pub(super) error: RemoteError,
    pub(super) invite_link_err_only: bool,
    pub(super) mention_doc_denied: bool,
    pub(super) list_bert_member: bool,
}

impl StubMembersPort {
    pub(super) fn failing(error: RemoteError) -> Self {
        Self {
            error,
            invite_link_err_only: false,
            mention_doc_denied: false,
            list_bert_member: false,
        }
    }
}

impl WorkspaceMembersPort for StubMembersPort {
    fn mention_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        if self.mention_doc_denied {
            return Box::pin(async { Ok(MentionOutcome::DocAccessDenied) });
        }
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn can_manage_doc_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn grant_mention_reader<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn public_user_by_id<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, affine_client::remote::PublicUserLookup> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        if self.invite_link_err_only || self.list_bert_member {
            return Box::pin(async {
                Ok(WorkspaceCapabilities {
                    users_read: true,
                    users_manage: true,
                    administrators_manage: true,
                    transfer_owner: true,
                    is_owner: true,
                    is_admin: true,
                    is_team: false,
                    is_selfhosted: false,
                    seat_limit: Some(10),
                    member_count: 1,
                })
            });
        }
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        if self.list_bert_member {
            return Box::pin(async {
                Ok(MemberPage {
                    members: vec![WorkspaceMember {
                        user_id: Some("bert".into()),
                        name: Some("Bert".into()),
                        email: Some("bert@example.com".into()),
                        avatar_url: None,
                        role: WorkspaceRole::Collaborator,
                        status: MemberInviteStatus::Accepted,
                        created_at_ms: None,
                        has_password: None,
                    }],
                    total_count: 1,
                    has_more: false,
                })
            });
        }
        if self.invite_link_err_only {
            return Box::pin(async {
                Ok(MemberPage {
                    members: Vec::new(),
                    total_count: 0,
                    has_more: false,
                })
            });
        }
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn accept_invite_outcome<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
        _: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        let err = self.error.clone();
        Box::pin(async move { Err(err) })
    }
}

pub(super) struct StubHistoryPort(pub(super) RemoteError);

impl DocHistoryPort for StubHistoryPort {
    fn list_doc_histories<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }
    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }
    fn archive_before_recover<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }
}
