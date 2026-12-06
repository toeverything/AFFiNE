//! Same-origin cookie ports for the authenticated desktop shell.

use std::{cell::RefCell, rc::Rc};

use affine_client::remote::*;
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
    sessions(scope: &'a AccountScope) -> Vec<SessionInfo>;
}

forward! {
    CatalogPort;
    list_workspaces(scope: &'a AccountScope) -> Vec<RemoteWorkspace>;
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
