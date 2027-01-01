//! Bearer-token ports of the native desktop shell over the legacy cloud adapter.
//!
//! Every scoped request first binds the access token of its own account, so one account's
//! token never reaches another account's request. The account tokens come from the
//! `ResumeSync` effects that the host applies after each sign-in, restore, and refresh.

use std::rc::{Rc, Weak};

use affine_client::{
    admin::{
        AdminError, AdminFuture, AdminPort, AdminSettings, AdminSetupPort, AdminUser, AdminViewer,
        ConfigOutcome, ImportOutcome, InitialAdmin, InitialAdminCreated, MailDeliverySummary,
        MailerConfig, NewUser, ServerAbout, ServerSetupStatus, SettingsChange, SigningKeysSummary,
        UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    remote::*,
};
use affine_compat_v027::{
    CompatV027Adapter,
    http::{HttpClient, NativeClient, NativePlatform},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;

use super::{authenticated_http::AuthenticatedHttp, host::CloudShared, transport::NativeHttp};
use crate::platform::unix_ms;

pub(super) fn native_adapter<T>(
    http: T,
    installation_id: String,
    now_ms: i64,
) -> CompatV027Adapter<T> {
    CompatV027Adapter::new(
        http,
        HttpClient::Native(NativeClient {
            installation_id,
            platform: NativePlatform::Electron,
            device_name: None,
        }),
        now_ms,
    )
}

pub struct BearerPorts {
    adapter: CompatV027Adapter<AuthenticatedHttp>,
    cloud: Weak<CloudShared>,
}

struct BoundSession {
    cloud: Weak<CloudShared>,
    scope: AccountScope,
    epoch: Option<u64>,
}

impl BoundSession {
    fn classify(self, error: RemoteError) -> RemoteError {
        if matches!(
            error,
            RemoteError::SessionExpired | RemoteError::AccountDeleted
        ) && !self
            .cloud
            .upgrade()
            .is_some_and(|cloud| cloud.confirmed_failure(&self.scope, self.epoch, &error))
        {
            return RemoteError::TransientNetwork;
        }
        error
    }
}

impl BearerPorts {
    pub(super) fn new(http: NativeHttp, cloud: &Rc<CloudShared>) -> Self {
        let weak = Rc::downgrade(cloud);
        Self {
            adapter: native_adapter(
                AuthenticatedHttp::new(http, weak.clone()),
                cloud.installation_id.clone(),
                unix_ms(),
            ),
            cloud: weak,
        }
    }

    fn prepare(&mut self, scope: Option<&AccountScope>) -> Option<BoundSession> {
        let cloud = self.cloud.upgrade();
        let token = scope.and_then(|scope| cloud.as_ref()?.auth.token(scope));
        let epoch = scope.and_then(|scope| cloud.as_ref()?.account_epoch(scope));
        self.adapter.transport_mut().bind(scope, epoch);
        self.adapter.bind_bearer(
            scope
                .zip(token)
                .map(|(scope, token)| (scope.clone(), token.access_token)),
        );
        self.adapter.set_now_ms(unix_ms());
        scope.map(|scope| BoundSession {
            cloud: self.cloud.clone(),
            scope: scope.clone(),
            epoch,
        })
    }
}

fn classify(session: Option<BoundSession>, error: RemoteError) -> RemoteError {
    match session {
        Some(session) => session.classify(error),
        None => error,
    }
}

impl ByteStreamPort for BearerPorts {
    fn open_stream<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream> {
        let session = self.prepare(Some(scope));
        let opened = self.adapter.open_stream(scope, request);
        Box::pin(async move { opened.await.map_err(|error| classify(session, error)) })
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
                let session = self.prepare(scope);
                let result = self.adapter.$name($first, $($arg),*);
                Box::pin(async move { result.await.map_err(|error| classify(session, error)) })
            })*
            forward!(@additional $trait);
        }
    };
    (@additional SessionPort) => {
        fn refresh<'a>(&'a mut self, scope: &'a AccountScope, attempt: RefreshAttempt) -> RemoteFuture<'a, SessionGrant> {
            self.prepare(None);
            Box::pin(self.adapter.refresh_native_checked(scope, attempt))
        }
    };
    (@additional BlobPort) => {
        fn download<'a>(&'a mut self, source: &'a AuthorizedBlobSource, key: &'a str) -> RemoteFuture<'a, Vec<u8>> {
            let (AuthorizedBlobSource::Current(address) | AuthorizedBlobSource::History { address, .. }) = source;
            let session = self.prepare(Some(&address.scope));
            let result = self.adapter.download(source, key);
            Box::pin(async move { result.await.map_err(|error| classify(session, error)) })
        }
    };
    (@additional $trait:ident) => {};
    (@scope scope, $value:ident) => { Some($value) };
    (@scope origin, $value:ident) => { None };
}

forward! {
    SessionPort;
    preflight(origin: &'a CanonicalOrigin, login: &'a str, captcha: Option<CaptchaProof>) -> LoginPreflight;
    send_verification_code(origin: &'a CanonicalOrigin, login: &'a str, captcha: Option<CaptchaProof>) -> String;
    send_magic_link(origin: &'a CanonicalOrigin, login: &'a str, client_nonce: Option<&'a str>, captcha: Option<CaptchaProof>) -> ();
    start_oauth(origin: &'a CanonicalOrigin, provider: &'a str, redirect_uri: &'a str) -> OAuthStart;
    exchange(origin: &'a CanonicalOrigin, exchange: LoginExchange) -> SessionGrant;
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
    public_user_by_id(scope: &'a AccountScope, id: &'a str) -> PublicUserLookup;
    mention_user(scope: &'a AccountScope, input: &'a MentionInput) -> MentionOutcome;
    can_manage_doc_users(scope: &'a AccountScope, input: &'a MentionInput) -> bool;
    grant_mention_reader(scope: &'a AccountScope, input: &'a MentionInput) -> ();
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
    comment_permissions(scope: &'a AccountScope, target: &'a CommentTarget) -> Option<DocCommentPermissions>;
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
    BlobPort;
    upload(scope: &'a AccountScope, workspace_id: &'a str, key: &'a str, mime: &'a str, bytes: Vec<u8>) -> BlobReceipt;
    delete(scope: &'a AccountScope, workspace_id: &'a str, key: &'a str) -> BlobReceipt;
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

fn license_error(
    session: Option<BoundSession>,
    error: LicenseMutationError,
) -> LicenseMutationError {
    match error {
        LicenseMutationError::Remote(error) => classify(session, error).into(),
        other => other,
    }
}

impl LicensePort for BearerPorts {
    fn activate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        license_key: &'a str,
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        let session = self.prepare(Some(scope));
        let result = self
            .adapter
            .activate_workspace_license(scope, workspace_id, license_key);
        Box::pin(async move { result.await.map_err(|error| license_error(session, error)) })
    }

    fn install_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        filename: &'a str,
        license_bytes: &'a [u8],
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        let session = self.prepare(Some(scope));
        let result =
            self.adapter
                .install_workspace_license(scope, workspace_id, filename, license_bytes);
        Box::pin(async move { result.await.map_err(|error| license_error(session, error)) })
    }

    fn deactivate_workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> LicenseMutationFuture<'a, ()> {
        let session = self.prepare(Some(scope));
        let result = self
            .adapter
            .deactivate_workspace_license(scope, workspace_id);
        Box::pin(async move { result.await.map_err(|error| license_error(session, error)) })
    }
}

/// Map a refusal of an administration request. An expired session that the account's own
/// refresh does not confirm is a network failure, as for the other ports.
fn admin_error(session: Option<BoundSession>, error: AdminError) -> AdminError {
    match error {
        AdminError::SessionExpired => match classify(session, RemoteError::SessionExpired) {
            RemoteError::SessionExpired => AdminError::SessionExpired,
            other => other.into(),
        },
        other => other,
    }
}

macro_rules! forward_admin {
    ($trait:ident; $($name:ident($first:ident: $first_ty:ty $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        impl $trait for BearerPorts {
            $(fn $name<'a>(
                &'a mut self, $first: $first_ty, $($arg: $ty),*
            ) -> AdminFuture<'a, $ret> {
                let session = self.prepare(forward!(@scope $first, $first));
                let result = $trait::$name(&mut self.adapter, $first, $($arg),*);
                Box::pin(async move { result.await.map_err(|error| admin_error(session, error)) })
            })*
        }
    };
}

forward_admin! {
    AdminSetupPort;
    server_status(origin: &'a CanonicalOrigin) -> ServerSetupStatus;
    create_initial_admin(origin: &'a CanonicalOrigin, admin: &'a InitialAdmin) -> InitialAdminCreated;
}

forward_admin! {
    AdminPort;
    viewer(scope: &'a AccountScope) -> AdminViewer;
    list_users(scope: &'a AccountScope, query: &'a UserQuery) -> UserPage;
    user_by_email(scope: &'a AccountScope, email: &'a str) -> Option<AdminUser>;
    create_user(scope: &'a AccountScope, user: &'a NewUser) -> String;
    update_user(scope: &'a AccountScope, user_id: &'a str, patch: &'a UserPatch) -> ();
    suspend_user(scope: &'a AccountScope, user_id: &'a str) -> ();
    restore_user(scope: &'a AccountScope, user_id: &'a str) -> ();
    ban_user(scope: &'a AccountScope, user_id: &'a str) -> ();
    delete_user(scope: &'a AccountScope, user_id: &'a str) -> ();
    import_users(scope: &'a AccountScope, users: &'a [NewUser]) -> Vec<ImportOutcome>;
    password_reset_link(scope: &'a AccountScope, user_id: &'a str) -> String;
    set_admin(scope: &'a AccountScope, user_id: &'a str, admin: bool) -> ();
    settings(scope: &'a AccountScope) -> AdminSettings;
    validate_settings(scope: &'a AccountScope, change: &'a SettingsChange) -> Vec<ValidationIssue>;
    apply_settings(scope: &'a AccountScope, change: &'a SettingsChange) -> ConfigOutcome;
    send_test_email(scope: &'a AccountScope, mailer: &'a MailerConfig) -> ();
    mail_delivery_summary(scope: &'a AccountScope) -> MailDeliverySummary;
    signing_keys(scope: &'a AccountScope) -> SigningKeysSummary;
    rotate_signing_key(scope: &'a AccountScope, expected_active_key_id: &'a str) -> SigningKeysSummary;
    delete_signing_key(scope: &'a AccountScope, key_id: &'a str) -> SigningKeysSummary;
    about(scope: &'a AccountScope) -> ServerAbout;
}
