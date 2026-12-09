//! Bearer-token ports of the native desktop shell over the legacy cloud adapter.
//!
//! Every scoped request first binds the access token of its own account, so one account's
//! token never reaches another account's request. The account tokens come from the
//! `ResumeSync` effects that the host applies after each sign-in, restore, and refresh.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use affine_client::remote::*;
use affine_compat_v027::{
    CompatV027Adapter,
    http::{HttpClient, NativeClient, NativePlatform},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;

use super::transport::NativeHttp;
use crate::platform::unix_ms;

/// The access token of each signed-in account.
pub type AccountTokens = Arc<Mutex<BTreeMap<AccountScope, String>>>;

/// The session errors that collaboration requests met, for the next shell tick.
pub type SessionNotices = Arc<Mutex<Vec<(AccountScope, Option<String>, RemoteError)>>>;

pub(crate) fn token_of(tokens: &AccountTokens, scope: &AccountScope) -> Option<String> {
    tokens
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(scope)
        .cloned()
}

pub struct BearerPorts {
    adapter: CompatV027Adapter<NativeHttp>,
    tokens: AccountTokens,
    notices: SessionNotices,
}

impl BearerPorts {
    pub fn new(
        http: NativeHttp,
        installation_id: String,
        tokens: AccountTokens,
        notices: SessionNotices,
    ) -> Self {
        let client = HttpClient::Native(NativeClient {
            installation_id,
            platform: NativePlatform::Electron,
            device_name: None,
        });
        Self {
            adapter: CompatV027Adapter::new(http, client, unix_ms()),
            tokens,
            notices,
        }
    }

    fn prepare(&mut self, scope: Option<&AccountScope>) {
        let bearer = scope
            .and_then(|scope| token_of(&self.tokens, scope).map(|token| (scope.clone(), token)));
        self.adapter.bind_bearer(bearer);
        self.adapter.set_now_ms(unix_ms());
    }
}

impl ByteStreamPort for BearerPorts {
    fn open_stream<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let opened = self.adapter.open_stream(scope, request);
        Box::pin(async move {
            let opened = opened.await;
            if let Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted)) =
                &opened
            {
                notices
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push((scope.clone(), None, error.clone()));
            }
            opened
        })
    }
}

// Keep the adapter's sign-in flow across calls. Bind a scope before each scoped call.
macro_rules! forward {
    ($trait:ident; $($name:ident($first:ident: $first_ty:ty $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        impl $trait for BearerPorts {
            $(fn $name<'a>(
                &'a mut self, $first: $first_ty, $($arg: $ty),*
            ) -> RemoteFuture<'a, $ret> {
                let scope = forward!(@scope $first, $first);
                self.prepare(scope);
                let result = self.adapter.$name($first, $($arg),*);
                let notices = self.notices.clone();
                Box::pin(async move {
                    let result = result.await;
                    if forward!(@collab $trait)
                        && let (Some(scope), Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted))) = (scope, &result)
                    {
                        notices
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .push((scope.clone(), None, error.clone()));
                    }
                    result
                })
            })*
        }
    };
    (@scope scope, $value:ident) => { Some($value) };
    (@scope origin, $value:ident) => { None };
    (@collab WorkspaceMembersPort) => { true };
    (@collab DocPublicationPort) => { true };
    (@collab DocHistoryPort) => { true };
    (@collab CommentsPort) => { true };
    (@collab NotificationsPort) => { true };
    (@collab UserSettingsPort) => { true };
    (@collab AccountPort) => { true };
    (@collab WorkspaceSettingsPort) => { true };
    (@collab BlobManagementPort) => { true };
    (@collab BillingPort) => { true };
    (@collab $trait:ident) => { false };
}

forward! {
    SessionPort;
    preflight(origin: &'a CanonicalOrigin, login: &'a str, captcha: Option<CaptchaProof>) -> LoginPreflight;
    send_verification_code(origin: &'a CanonicalOrigin, login: &'a str, captcha: Option<CaptchaProof>) -> String;
    send_magic_link(origin: &'a CanonicalOrigin, login: &'a str, client_nonce: Option<&'a str>, captcha: Option<CaptchaProof>) -> ();
    start_oauth(origin: &'a CanonicalOrigin, provider: &'a str, redirect_uri: &'a str) -> OAuthStart;
    exchange(origin: &'a CanonicalOrigin, exchange: LoginExchange) -> SessionGrant;
    refresh(scope: &'a AccountScope, attempt: RefreshAttempt) -> SessionGrant;
    sign_out(scope: &'a AccountScope, session_id: &'a str) -> ();
    revoke_all_sessions(scope: &'a AccountScope) -> ();
    sessions(scope: &'a AccountScope) -> Vec<SessionInfo>;
}

forward! {
    CatalogPort;
    list_workspaces(scope: &'a AccountScope) -> Vec<RemoteWorkspace>;
    workspace_root_snapshot(scope: &'a AccountScope, workspace_id: &'a str) -> Option<Vec<u8>>;
    create_workspace(scope: &'a AccountScope, name: &'a str, init_update_v1: Option<Vec<u8>>) -> RemoteWorkspace;
    delete_workspace(scope: &'a AccountScope, workspace_id: &'a str) -> ();
    account_profile(scope: &'a AccountScope) -> AccountProfile;
    quota(scope: &'a AccountScope) -> Quota;
}

forward! {
    ServerProbePort;
    probe(origin: &'a CanonicalOrigin) -> ServerProbe;
}

forward! {
    WorkspaceMembersPort;
    workspace_capabilities(scope: &'a AccountScope, workspace_id: &'a str) -> WorkspaceCapabilities;
    list_members(scope: &'a AccountScope, workspace_id: &'a str, query: MemberQuery) -> MemberPage;
    invite_by_emails(scope: &'a AccountScope, workspace_id: &'a str, emails: &'a [String]) -> Vec<InviteOutcome>;
    get_invite_link(scope: &'a AccountScope, workspace_id: &'a str) -> Option<InviteLinkInfo>;
    create_invite_link(scope: &'a AccountScope, workspace_id: &'a str, ttl: InviteLinkTtl) -> InviteLinkInfo;
    revoke_invite_link(scope: &'a AccountScope, workspace_id: &'a str) -> ();
    preview_invite(scope: &'a AccountScope, token: &'a InviteToken) -> InvitePreview;
    accept_invite(scope: &'a AccountScope, token: &'a InviteToken) -> MemberInviteStatus;
    accept_invite_outcome(scope: &'a AccountScope, token: &'a InviteToken, known_workspace_id: Option<&'a str>) -> AcceptInviteOutcome;
    confirm_invite_acceptance(scope: &'a AccountScope, token: &'a InviteToken, workspace_id: &'a str) -> AcceptInviteOutcome;
    approve_member(scope: &'a AccountScope, workspace_id: &'a str, user_id: &'a MemberUserId) -> ();
    update_member_role(scope: &'a AccountScope, workspace_id: &'a str, user_id: &'a MemberUserId, role: WorkspaceRole) -> ();
    transfer_ownership(scope: &'a AccountScope, workspace_id: &'a str, new_owner_user_id: &'a MemberUserId) -> ();
    revoke_member(scope: &'a AccountScope, workspace_id: &'a str, user_id: &'a MemberUserId) -> ();
    leave_workspace(scope: &'a AccountScope, workspace_id: &'a str) -> ();
}

forward! {
    DocHistoryPort;
    list_doc_histories(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str, before: Option<&'a str>, take: u32) -> DocHistoryPage;
    fetch_history_snapshot(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str, entry: &'a DocHistoryEntry) -> DocHistorySnapshot;
    archive_before_recover(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str, entry: &'a DocHistoryEntry) -> ();
}

forward! {
    DocPublicationPort;
    get_doc_share_state(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str) -> DocShareState;
    publish_doc(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str, mode: PublicDocViewMode) -> DocShareState;
    revoke_public_doc(scope: &'a AccountScope, workspace_id: &'a str, doc_id: &'a str) -> DocShareState;
    list_public_docs(scope: &'a AccountScope, workspace_id: &'a str) -> Vec<PublicDocSummary>;
}

forward! {
    CommentsPort;
    list_comments(scope: &'a AccountScope, target: &'a CommentTarget, query: &'a PageQuery) -> Page<Comment>;
    list_comment_changes(scope: &'a AccountScope, target: &'a CommentTarget, query: &'a PageQuery) -> CommentChangePage;
    create_comment(scope: &'a AccountScope, input: &'a CreateCommentInput) -> Comment;
    update_comment(scope: &'a AccountScope, id: &'a str, content: &'a Value) -> bool;
    delete_comment(scope: &'a AccountScope, id: &'a str) -> bool;
    resolve_comment(scope: &'a AccountScope, id: &'a str, resolved: bool) -> bool;
    create_reply(scope: &'a AccountScope, input: &'a CreateReplyInput) -> Reply;
    update_reply(scope: &'a AccountScope, id: &'a str, content: &'a Value) -> bool;
    delete_reply(scope: &'a AccountScope, id: &'a str) -> bool;
}

forward! {
    NotificationsPort;
    list_notifications(scope: &'a AccountScope, query: &'a PageQuery) -> Page<Notification>;
    read_notification(scope: &'a AccountScope, id: &'a str) -> bool;
    read_all_notifications(scope: &'a AccountScope) -> bool;
}

forward! {
    UserSettingsPort;
    user_settings(scope: &'a AccountScope) -> UserSettings;
    update_user_settings(scope: &'a AccountScope, patch: UserSettingsPatch) -> ();
}

forward! {
    AccountPort;
    account_security(scope: &'a AccountScope) -> AccountSecurity;
    rename_account(scope: &'a AccountScope, name: &'a str) -> AccountProfile;
    upload_avatar(scope: &'a AccountScope, mime: &'a str, bytes: Vec<u8>) -> AccountProfile;
    remove_avatar(scope: &'a AccountScope) -> ();
    send_account_mail(scope: &'a AccountScope, mail: AccountMail) -> ();
    delete_account(scope: &'a AccountScope) -> ();
}

forward! {
    WorkspaceSettingsPort;
    workspace_quota(scope: &'a AccountScope, workspace_id: &'a str) -> WorkspaceQuota;
    workspace_sharing(scope: &'a AccountScope, workspace_id: &'a str) -> WorkspaceSharing;
    update_workspace_sharing(scope: &'a AccountScope, workspace_id: &'a str, patch: WorkspaceSharingPatch) -> WorkspaceSharing;
}

forward! {
    BlobManagementPort;
    list_workspace_blobs(scope: &'a AccountScope, workspace_id: &'a str) -> Vec<ManagedBlob>;
    purge_blob(scope: &'a AccountScope, workspace_id: &'a str, key: &'a str) -> BlobReceipt;
}

forward! {
    BillingPort;
    server_capabilities(origin: &'a CanonicalOrigin) -> ServerCapabilities;
    plan_prices(origin: &'a CanonicalOrigin) -> Vec<PlanPrice>;
    account_billing(scope: &'a AccountScope, skip: u32, take: u32) -> AccountBilling;
    customer_portal_url(scope: &'a AccountScope) -> String;
    workspace_billing(scope: &'a AccountScope, workspace_id: &'a str, skip: u32, take: u32) -> WorkspaceBilling;
    workspace_license(scope: &'a AccountScope, workspace_id: &'a str) -> Option<WorkspaceLicense>;
    selfhost_customer_portal_url(scope: &'a AccountScope, workspace_id: &'a str) -> String;
}

fn record_license_session_notice<T>(
    notices: &SessionNotices,
    scope: &AccountScope,
    result: &LicenseMutationResult<T>,
) {
    if let Err(LicenseMutationError::Remote(
        error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted),
    )) = result
    {
        notices
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((scope.clone(), None, error.clone()));
    }
}

impl LicensePort for BearerPorts {
    fn activate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        license_key: &'a str,
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let result = self
            .adapter
            .activate_workspace_license(scope, workspace_id, license_key);
        Box::pin(async move {
            let result = result.await;
            record_license_session_notice(&notices, scope, &result);
            result
        })
    }

    fn install_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        filename: &'a str,
        license_bytes: &'a [u8],
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let result =
            self.adapter
                .install_workspace_license(scope, workspace_id, filename, license_bytes);
        Box::pin(async move {
            let result = result.await;
            record_license_session_notice(&notices, scope, &result);
            result
        })
    }

    fn deactivate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> LicenseMutationFuture<'a, ()> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let result = self
            .adapter
            .deactivate_workspace_license(scope, workspace_id);
        Box::pin(async move {
            let result = result.await;
            record_license_session_notice(&notices, scope, &result);
            result
        })
    }
}
