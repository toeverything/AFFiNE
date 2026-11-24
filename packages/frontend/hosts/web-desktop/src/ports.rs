//! Same-origin cookie ports for the authenticated desktop shell.

use std::{cell::RefCell, rc::Rc};

use affine_client::{
    admin::{
        AdminFuture, AdminPort, AdminSettings, AdminSetupPort, AdminUser, AdminViewer,
        ConfigOutcome, ImportOutcome, InitialAdmin, InitialAdminCreated, MailDeliverySummary,
        MailerConfig, NewUser, ServerAbout, ServerSetupStatus, SettingsChange, SigningKeysSummary,
        UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    remote::*,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::{HEADER_AFFINE_VERSION, HEADER_CLIENT_KIND},
    blob_api::{
        ReadableBlobManifestV1, build_readable_blob_manifest_request,
        decode_readable_blob_manifest_v1,
    },
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpTransport},
    sync::DEFAULT_CLIENT_VERSION,
};
use affine_desktop::cloud::{AccountScope, CanonicalOrigin, IdConverter};

use crate::http_transport::{WebHttp, WebHttpTransport};

pub(crate) type SessionNotices = Rc<RefCell<Vec<(AccountScope, Option<String>, RemoteError)>>>;

pub(crate) struct CookiePorts {
    adapter: CompatV027Adapter<WebHttp>,
    http: WebHttp,
    origin: CanonicalOrigin,
    notices: SessionNotices,
}

impl CookiePorts {
    pub(crate) fn new(
        transport: WebHttpTransport,
        origin: CanonicalOrigin,
        notices: SessionNotices,
    ) -> Self {
        let http = WebHttp {
            transport,
            account: Rc::new(RefCell::new(None)),
            abort_on_drop: false,
        };
        let adapter = CompatV027Adapter::new(
            http.clone(),
            HttpClient::Web {
                origin: origin.clone(),
            },
            0,
        );
        Self {
            adapter,
            http,
            origin,
            notices,
        }
    }

    pub(crate) fn abortable_blobs(mut self) -> Self {
        self.adapter.transport_mut().abort_on_drop = true;
        self
    }

    pub(crate) fn scoped(&mut self, scope: &AccountScope) -> &mut CompatV027Adapter<WebHttp> {
        self.prepare(Some(scope));
        &mut self.adapter
    }

    pub(crate) async fn readable_blobs(
        &mut self,
        scope: &AccountScope,
        id: &str,
        cursor: Option<&str>,
    ) -> RemoteResult<Option<ReadableBlobManifestV1>> {
        if scope.origin != self.origin {
            return Err(RemoteError::PermissionRevoked);
        }
        self.prepare(Some(scope));
        let wire = build_readable_blob_manifest_request(id, cursor, None);
        let mut headers = wire.headers;
        headers.push((HEADER_CLIENT_KIND.into(), "web".into()));
        headers.push((HEADER_AFFINE_VERSION.into(), DEFAULT_CLIENT_VERSION.into()));
        let response = self
            .http
            .send(RawHttpRequest {
                method: wire.method,
                url: format!("{}{}", scope.origin, wire.path_and_query),
                headers,
                body: wire.body,
                credentials_mode: CredentialsMode::SameOrigin,
            })
            .await?;
        match response.status {
            200 => decode_readable_blob_manifest_v1(&response.body, &IdConverter::new(id))
                .map(Some)
                .map_err(|err| RemoteError::Protocol(err.to_string())),
            404 | 405 if cursor.is_none() => Ok(None),
            401 => Err(RemoteError::SessionExpired),
            403 => Err(RemoteError::PermissionRevoked),
            429 => Err(RemoteError::RateLimited {
                retry_after_ms: None,
            }),
            500..=599 => Err(RemoteError::TransientNetwork),
            _ => Err(RemoteError::Protocol(
                "Cannot read the workspace file list".into(),
            )),
        }
    }

    fn prepare(&mut self, scope: Option<&AccountScope>) {
        self.http
            .account
            .replace(scope.map(|scope| scope.user_id.clone()));
        self.adapter.bind_cookie(scope.cloned());
        self.adapter.set_now_ms(js_sys::Date::now() as i64);
    }
}

impl ByteStreamPort for CookiePorts {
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
                    .borrow_mut()
                    .push((scope.clone(), None, error.clone()));
            }
            opened
        })
    }
}

/// The blob sync of the replicas. A refused account asks the session endpoint, as the
/// collaboration ports do.
impl BlobPort for CookiePorts {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let result = self.adapter.upload(scope, workspace_id, key, mime, bytes);
        noticed(notices, scope, result)
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        let (AuthorizedBlobSource::Current(address)
        | AuthorizedBlobSource::History { address, .. }) = source;
        self.prepare(Some(&address.scope));
        let notices = self.notices.clone();
        let result = self.adapter.download(source, key);
        noticed(notices, &address.scope, result)
    }

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        self.prepare(Some(scope));
        let notices = self.notices.clone();
        let result = self.adapter.delete(scope, workspace_id, key);
        noticed(notices, scope, result)
    }
}

fn noticed<'a, T: 'a>(
    notices: SessionNotices,
    scope: &'a AccountScope,
    result: RemoteFuture<'a, T>,
) -> RemoteFuture<'a, T> {
    Box::pin(async move {
        let result = result.await;
        if let Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted)) = &result {
            notices
                .borrow_mut()
                .push((scope.clone(), None, error.clone()));
        }
        result
    })
}

// Keep the adapter's sign-in flow across calls. Bind a scope before each scoped call.
macro_rules! forward {
    ($trait:ident; $($name:ident($first:ident: $first_ty:ty $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        impl $trait for CookiePorts {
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
                        notices.borrow_mut().push((scope.clone(), None, error.clone()));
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
    update_comment(scope: &'a AccountScope, id: &'a str, content: &'a affine_desktop::cloud::CommentContent) -> bool;
    delete_comment(scope: &'a AccountScope, id: &'a str) -> bool;
    resolve_comment(scope: &'a AccountScope, id: &'a str, resolved: bool) -> bool;
    create_reply(scope: &'a AccountScope, input: &'a CreateReplyInput) -> Reply;
    update_reply(scope: &'a AccountScope, id: &'a str, content: &'a affine_desktop::cloud::CommentContent) -> bool;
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
            .borrow_mut()
            .push((scope.clone(), None, error.clone()));
    }
}

impl LicensePort for CookiePorts {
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

macro_rules! forward_admin {
    ($trait:ident; $($name:ident($first:ident: $first_ty:ty $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        impl $trait for CookiePorts {
            $(fn $name<'a>(
                &'a mut self, $first: $first_ty, $($arg: $ty),*
            ) -> AdminFuture<'a, $ret> {
                self.prepare(forward!(@scope $first, $first));
                $trait::$name(&mut self.adapter, $first, $($arg),*)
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
