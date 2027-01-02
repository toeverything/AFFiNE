//! Deterministic integration tests for mobile cloud auth error forwarding across
//! collaboration sheets, comments, notifications, device sessions/revocation, and
//! two-phase migration sign-out (`ReauthRequired`/cleanup + `WaitingForSync`).

use std::{
    future::{Future, ready},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, Waker},
};

use affine_client::{
    AccountAccess, CredentialVault, Scope, WorkspaceSyncStatus,
    auth::{AccountCredentials, VaultError, VaultFuture},
    remote::{
        CaptchaProof, Comment, CommentAuthor, CommentChangePage, CommentEntry, CommentTarget,
        CommentsPort, CreateCommentInput, CreateReplyInput, DocCommentPermissions, DocHistoryEntry,
        DocHistoryPage, DocHistoryPort, DocHistorySnapshot, DocPublicationPort, DocShareState,
        InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, LoginExchange,
        LoginPreflight, MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, Notification,
        NotificationsPort, OAuthStart, Page, PageQuery, PublicDocSummary, PublicDocViewMode,
        RefreshAttempt, RemoteError, RemoteFuture, Reply, SessionCredentials, SessionGrant,
        SessionInfo, SessionPort, WorkspaceCapabilities, WorkspaceMembersPort, WorkspaceRole,
        comment_body,
    },
};
use affine_mobile::{
    Locale, MobileA11yAction, MobileDocRecord, MobileSheet, MobileShellView, WorkspaceData,
    WorkspaceSummary, register_mobile_fonts, seed_showcase_state,
    state::{MobileCloudHost, PendingSignOutKind},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
use ui_tokens::ThemeMode;

const WS: &str = "ws-auth-fwd";
const DOC: &str = "doc-auth-fwd";

fn done<'a, T: 'a>(value: Result<T, RemoteError>) -> RemoteFuture<'a, T> {
    Box::pin(ready(value))
}

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio test runtime")
        .block_on(fut)
}

#[derive(Clone, Default)]
struct Gate(Arc<Mutex<(bool, Option<Waker>)>>);

impl Gate {
    fn open(&self) {
        let mut inner = self.0.lock().unwrap();
        inner.0 = true;
        if let Some(waker) = inner.1.take() {
            waker.wake();
        }
    }
}

impl Future for Gate {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let mut inner = self.0.lock().unwrap();
        if inner.0 {
            Poll::Ready(())
        } else {
            inner.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    }
}

fn cloud_state(pending_updates: usize) -> affine_mobile::MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12");
    let sc = scope();
    state.register_signed_in_account(sc.clone(), "alice@example.com", "Cloud", 0.0);
    let mut ws = WorkspaceData::empty(
        Scope::new(&sc.user_id, sc.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Auth Cloud".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    ws.sync_status = if pending_updates > 0 {
        WorkspaceSyncStatus::Syncing { pending_updates }
    } else {
        WorkspaceSyncStatus::Synced
    };
    ws.docs_mut().push(MobileDocRecord {
        id: DOC.into(),
        title: "Auth Spec".into(),
        body_preview: "Body".into(),
        tags: Vec::new(),
        updated_date_ms: Some(1_796_640_000_000),
        updated_at_ms: 1_796_640_000_000,
        is_favorite: false,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    });
    state.workspace_store.push(ws);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 10.0);
    state
}

#[derive(Clone, Default)]
struct AuthErrorServer {
    share_err: Option<RemoteError>,
    history_err: Option<RemoteError>,
    members_err: Option<RemoteError>,
    invite_err: Option<RemoteError>,
    comment_perm_err: Option<RemoteError>,
    comment_create_err: Option<RemoteError>,
    comments_list: Vec<Comment>,
    inbox_err: Option<RemoteError>,
    inbox_gate: Option<Gate>,
    sessions_err: Option<RemoteError>,
    sessions_gate: Option<Gate>,
    revoke_session_err: Option<RemoteError>,
    sign_out_err: Option<RemoteError>,
    sign_out_calls: usize,
    vault_fail_remove: bool,
    vault_records: std::collections::BTreeMap<AccountScope, AccountCredentials>,
    vault_signed_out: std::collections::BTreeSet<AccountScope>,
}

#[derive(Clone, Default)]
struct AuthErrorHost(Arc<Mutex<AuthErrorServer>>);

impl MobileCloudHost for AuthErrorHost {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        Some(self)
    }
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        None
    }
    fn members_port(&mut self) -> Option<&mut dyn WorkspaceMembersPort> {
        Some(self)
    }
    fn publication_port(&mut self) -> Option<&mut dyn DocPublicationPort> {
        Some(self)
    }
    fn history_port(&mut self) -> Option<&mut dyn DocHistoryPort> {
        Some(self)
    }
    fn comments_port(&mut self) -> Option<&mut dyn CommentsPort> {
        Some(self)
    }
    fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
        Some(self)
    }
}

struct SignOutHost {
    port: AuthErrorHost,
    vault: AuthErrorHost,
}

impl MobileCloudHost for SignOutHost {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        Some(&mut self.port)
    }
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        Some((&mut self.port, &mut self.vault))
    }
    fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
        Some(&mut self.port)
    }
}

impl CredentialVault for AuthErrorHost {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let keys = self
            .0
            .lock()
            .unwrap()
            .vault_records
            .keys()
            .cloned()
            .collect();
        Box::pin(ready(Ok(keys)))
    }
    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let res = self
            .0
            .lock()
            .unwrap()
            .vault_records
            .get(scope)
            .cloned()
            .ok_or(VaultError::NotFound);
        Box::pin(ready(res))
    }
    fn compare_and_swap<'a>(
        &'a mut self,
        _expected_generation: Option<u64>,
        record: AccountCredentials,
    ) -> VaultFuture<'a, ()> {
        self.0
            .lock()
            .unwrap()
            .vault_records
            .insert(record.scope.clone(), record);
        Box::pin(ready(Ok(())))
    }
    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let mut s = self.0.lock().unwrap();
        if s.vault_fail_remove {
            return Box::pin(ready(Err(VaultError::TemporarilyUnavailable)));
        }
        s.vault_records.remove(scope);
        Box::pin(ready(Ok(())))
    }
    fn set_signed_out<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        signed_out: bool,
    ) -> VaultFuture<'a, ()> {
        let mut s = self.0.lock().unwrap();
        if signed_out {
            s.vault_signed_out.insert(scope.clone());
        } else {
            s.vault_signed_out.remove(scope);
        }
        Box::pin(ready(Ok(())))
    }
    fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
        let out = self.0.lock().unwrap().vault_signed_out.contains(scope);
        Box::pin(ready(Ok(out)))
    }
}

impl SessionPort for AuthErrorHost {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn send_magic_link<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn start_oauth<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn sign_out<'a>(
        &'a mut self,
        _: &'a AccountScope,
        session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let mut s = self.0.lock().unwrap();
        s.sign_out_calls += 1;
        if session_id == "sess-remote" {
            return done(match s.revoke_session_err.clone() {
                Some(e) => Err(e),
                None => Ok(()),
            });
        }
        done(match s.sign_out_err.clone() {
            Some(e) => Err(e),
            None => Ok(()),
        })
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        done(Ok(()))
    }
    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        let (err, gate) = {
            let mut s = self.0.lock().unwrap();
            (s.sessions_err.clone(), s.sessions_gate.take())
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await;
            }
            match err {
                Some(e) => Err(e),
                None => Ok(vec![
                    SessionInfo {
                        id: "sess-current".into(),
                        current: true,
                        device_name: Some("Phone".into()),
                        platform: Some("iOS".into()),
                        app_version: None,
                        last_seen_at_ms: Some(100),
                        expires_at_ms: Some(9_000),
                    },
                    SessionInfo {
                        id: "sess-remote".into(),
                        current: false,
                        device_name: Some("Tablet".into()),
                        platform: Some("iPadOS".into()),
                        app_version: None,
                        last_seen_at_ms: Some(90),
                        expires_at_ms: Some(9_000),
                    },
                ]),
            }
        })
    }
}

impl DocPublicationPort for AuthErrorHost {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let err = self
            .0
            .lock()
            .unwrap()
            .share_err
            .clone()
            .unwrap_or(RemoteError::TransientNetwork);
        done(Err(err))
    }
    fn publish_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn revoke_public_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn list_public_docs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        done(Ok(Vec::new()))
    }
}

impl DocHistoryPort for AuthErrorHost {
    fn list_doc_histories<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        let err = self
            .0
            .lock()
            .unwrap()
            .history_err
            .clone()
            .unwrap_or(RemoteError::TransientNetwork);
        done(Err(err))
    }
    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn archive_before_recover<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
}

impl WorkspaceMembersPort for AuthErrorHost {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let err = self
            .0
            .lock()
            .unwrap()
            .members_err
            .clone()
            .unwrap_or(RemoteError::TransientNetwork);
        done(Err(err))
    }
    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        done(Ok(None))
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        let err = self
            .0
            .lock()
            .unwrap()
            .invite_err
            .clone()
            .unwrap_or(RemoteError::TransientNetwork);
        done(Err(err))
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        done(Err(RemoteError::TransientNetwork))
    }
}

impl CommentsPort for AuthErrorHost {
    fn comment_permissions<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        let err = self.0.lock().unwrap().comment_perm_err.clone();
        done(match err {
            Some(e) => Err(e),
            None => Ok(Some(DocCommentPermissions::ALL)),
        })
    }
    fn list_comments<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        let items = self.0.lock().unwrap().comments_list.clone();
        done(Ok(Page {
            total_count: items.len() as u32,
            start_cursor: None,
            has_next_page: false,
            end_cursor: None,
            items,
        }))
    }
    fn list_comment_changes<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        done(Ok(CommentChangePage::Changes(Page {
            total_count: 0,
            start_cursor: None,
            has_next_page: false,
            end_cursor: None,
            items: Vec::new(),
        })))
    }
    fn create_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        let err = self
            .0
            .lock()
            .unwrap()
            .comment_create_err
            .clone()
            .unwrap_or(RemoteError::TransientNetwork);
        done(Err(err))
    }
    fn update_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        done(Ok(false))
    }
    fn delete_comment<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, bool> {
        done(Ok(false))
    }
    fn resolve_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: bool,
    ) -> RemoteFuture<'a, bool> {
        done(Ok(false))
    }
    fn create_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        done(Err(RemoteError::TransientNetwork))
    }
    fn update_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        done(Ok(false))
    }
    fn delete_reply<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, bool> {
        done(Ok(false))
    }
}

impl NotificationsPort for AuthErrorHost {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        let (err, gate) = {
            let mut s = self.0.lock().unwrap();
            (s.inbox_err.clone(), s.inbox_gate.take())
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await;
            }
            match err {
                Some(e) => Err(e),
                None => Ok(Page {
                    total_count: 0,
                    start_cursor: None,
                    has_next_page: false,
                    end_cursor: None,
                    items: Vec::new(),
                }),
            }
        })
    }
    fn read_notification<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, bool> {
        done(Ok(true))
    }
    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        done(Ok(true))
    }
}

#[test]
fn collab_actions_forward_auth_errors_across_share_history_members_and_invite() {
    let cases = [
        (
            "share",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
            false,
        ),
        (
            "share",
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
            true,
        ),
        (
            "share",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
            true,
        ),
        (
            "history",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
            false,
        ),
        (
            "history",
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
            true,
        ),
        (
            "history",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
            true,
        ),
        (
            "members",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
            false,
        ),
        (
            "members",
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
            true,
        ),
        (
            "members",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
            true,
        ),
        (
            "invite",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
            false,
        ),
        (
            "invite",
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
            true,
        ),
        (
            "invite",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
            false,
        ),
    ];

    for (surface, err, expected_access, expected_ws_sealed) in cases {
        let server = Arc::new(Mutex::new(AuthErrorServer::default()));
        {
            let mut s = server.lock().unwrap();
            match surface {
                "share" => s.share_err = Some(err.clone()),
                "history" => s.history_err = Some(err.clone()),
                "members" => s.members_err = Some(err.clone()),
                "invite" => s.invite_err = Some(err.clone()),
                _ => unreachable!(),
            }
        }
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_mobile_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = cloud_state(0);
                    if surface == "share" || surface == "history" {
                        state.open_doc(
                            DOC,
                            affine_client::Origin::Direct(affine_client::DirectKind::Home),
                        );
                    }
                    let mut view = MobileShellView::new(state, cx);
                    view.set_cloud_host(Box::new(AuthErrorHost(Arc::clone(&server))));
                    view
                })
            })
            .unwrap()
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, cx| match surface {
                "share" => {
                    view.state
                        .open_sheet_from(MobileSheet::DocActions, None, 0.0);
                    assert!(view.perform_a11y_action(
                        "mobile.sheet.doc_action.share",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                }
                "history" => {
                    view.state
                        .open_sheet_from(MobileSheet::DocActions, None, 0.0);
                    assert!(view.perform_a11y_action(
                        "mobile.sheet.doc_action.history",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                }
                "members" => {
                    view.state
                        .open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0);
                    assert!(view.perform_a11y_action(
                        "mobile.sheet.ws.members_btn",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                }
                "invite" => {
                    view.open_invite(scope().origin, InviteToken::new("tok-1"), cx);
                }
                _ => unreachable!(),
            })
            .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.state.cloud.effective_access(&scope()),
                    expected_access,
                    "{surface} {err:?}"
                );
                assert_eq!(
                    view.state.cloud.is_workspace_sealed(&scope(), WS),
                    expected_ws_sealed,
                    "{surface} {err:?}"
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn comments_and_notifications_forward_auth_errors_and_write_denial_clears_panel() {
    // 1. comment_permissions() returning SessionExpired / AccountDeleted forwards auth error.
    for (err, expected) in [
        (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
        (RemoteError::AccountDeleted, AccountAccess::Sealed),
    ] {
        let server = Arc::new(Mutex::new(AuthErrorServer {
            comment_perm_err: Some(err.clone()),
            ..Default::default()
        }));
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_mobile_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = cloud_state(0);
                    state.open_doc(
                        DOC,
                        affine_client::Origin::Direct(affine_client::DirectKind::Home),
                    );
                    let mut view = MobileShellView::new(state, cx);
                    view.set_cloud_host(Box::new(AuthErrorHost(Arc::clone(&server))));
                    view
                })
            })
            .unwrap()
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.state
                    .open_sheet_from(MobileSheet::DocActions, None, 0.0);
                assert!(view.perform_a11y_action(
                    "mobile.sheet.doc_action.comments",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.state.cloud.effective_access(&scope()),
                    expected,
                    "comment_permissions {err:?}"
                );
                assert!(!view.state.discussion.comments.busy);
                assert_eq!(view.state.active_sheet, MobileSheet::None);
            })
            .unwrap();
        });
    }

    // 2. Write PermissionRevoked on Comments clears old threads, focus, confirm_delete, and field.
    {
        let server = Arc::new(Mutex::new(AuthErrorServer {
            comments_list: vec![Comment {
                entry: CommentEntry {
                    id: "c-1".into(),
                    author: Some(CommentAuthor {
                        id: "alice".into(),
                        name: "Alice".into(),
                        avatar_url: None,
                    }),
                    content: comment_body(
                        "Existing thread",
                        None,
                        affine_client::remote::CommentDocMode::Page,
                    ),
                    created_at_ms: 1_796_640_000_000,
                    updated_at_ms: 1_796_640_000_000,
                },
                resolved: false,
                replies: Vec::new(),
            }],
            comment_create_err: Some(RemoteError::PermissionRevoked),
            ..Default::default()
        }));
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_mobile_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = cloud_state(0);
                    state.open_doc(
                        DOC,
                        affine_client::Origin::Direct(affine_client::DirectKind::Home),
                    );
                    let mut view = MobileShellView::new(state, cx);
                    view.set_cloud_host(Box::new(AuthErrorHost(Arc::clone(&server))));
                    view
                })
            })
            .unwrap()
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.state
                    .open_sheet_from(MobileSheet::DocActions, None, 0.0);
                assert!(view.perform_a11y_action(
                    "mobile.sheet.doc_action.comments",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert_eq!(view.state.discussion.comments.rows.threads.len(), 1);
                view.state.discussion.comments.focused = Some("c-1".into());
                view.state.discussion.comments.confirm_delete = Some(("c-1".into(), None));
                view.state
                    .discussion
                    .comment_field
                    .set("Write denied draft");
                assert!(view.perform_a11y_action(
                    "mobile.sheet.comments.send",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert!(view.state.discussion.comments.rows.threads.is_empty());
                assert!(view.state.discussion.comments.focused.is_none());
                assert!(view.state.discussion.comments.confirm_delete.is_none());
                assert!(view.state.discussion.comment_field.text.is_empty());
                // Doc-level comment write denial must not seal the whole workspace.
                assert_eq!(
                    view.state.cloud.effective_access(&scope()),
                    AccountAccess::Active
                );
            })
            .unwrap();
        });
    }

    // 3. Notifications inbox list & silent refresh forward SessionExpired / AccountDeleted,
    // while PermissionRevoked does not seal the account.
    for (err, expected) in [
        (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
        (RemoteError::AccountDeleted, AccountAccess::Sealed),
        (RemoteError::PermissionRevoked, AccountAccess::Active),
    ] {
        let server = Arc::new(Mutex::new(AuthErrorServer {
            inbox_err: Some(err.clone()),
            ..Default::default()
        }));
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_mobile_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = MobileShellView::new(cloud_state(0), cx);
                    view.set_cloud_host(Box::new(AuthErrorHost(Arc::clone(&server))));
                    view
                })
            })
            .unwrap()
        });
        // Opening notifications triggers list_notifications.
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert!(view.perform_a11y_action(
                    "mobile.home.notifications_btn",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.state.cloud.effective_access(&scope()),
                    expected,
                    "notifications {err:?}"
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn device_sessions_and_revoke_forward_auth_errors() {
    for (kind, err, expected) in [
        (
            "sessions",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
        (
            "sessions",
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
        ),
        (
            "sessions",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
        ),
        (
            "revoke",
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
        ("revoke", RemoteError::AccountDeleted, AccountAccess::Sealed),
        (
            "revoke",
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
        ),
    ] {
        let server = Arc::new(Mutex::new(AuthErrorServer::default()));
        {
            let mut s = server.lock().unwrap();
            if kind == "sessions" {
                s.sessions_err = Some(err.clone());
            } else {
                s.revoke_session_err = Some(err.clone());
            }
        }
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_mobile_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = cloud_state(0);
                    state.open_settings();
                    let mut view = MobileShellView::new(state, cx);
                    view.set_cloud_host(Box::new(AuthErrorHost(Arc::clone(&server))));
                    view
                })
            })
            .unwrap()
        });
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                assert!(view.perform_a11y_action(
                    "mobile.settings.row.account",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
            .unwrap();
        });
        platform.run_until_parked();
        if kind == "revoke" {
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert!(view.perform_a11y_action(
                        "mobile.sheet.account.device_sign_out.1",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                    assert!(view.perform_a11y_action(
                        "mobile.sheet.account.device_revoke_confirm",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                })
                .unwrap();
            });
            platform.run_until_parked();
        }
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.state.cloud.effective_access(&scope()),
                    expected,
                    "device {kind} {err:?}"
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn migration_sign_out_preserves_reauth_cleanup_and_waiting_for_sync_resumes() {
    let sc = scope();
    let server = Arc::new(Mutex::new(AuthErrorServer::default()));
    let grant = SessionGrant {
        scope: sc.clone(),
        session: SessionInfo {
            id: "sess-1".into(),
            current: true,
            device_name: Some("Phone".into()),
            platform: Some("iOS".into()),
            app_version: None,
            last_seen_at_ms: Some(100),
            expires_at_ms: Some(9_000),
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-1".into(),
            refresh_token: "ref-1".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        register_mobile_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut state = cloud_state(0);
                let mut vault = AuthErrorHost(Arc::clone(&server));
                let _ = block_on(state.complete_sign_in_grant(&mut vault, grant, 0.0));
                for ws in &mut state.workspace_store {
                    if ws.summary.is_cloud {
                        ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
                    }
                }
                state.open_sheet_from(
                    MobileSheet::Account,
                    Some("mobile.settings.row.account"),
                    0.0,
                );
                state.settle_animations(600.0);
                let mut view = MobileShellView::new(state, cx);
                view.set_cloud_host(Box::new(SignOutHost {
                    port: AuthErrorHost(Arc::clone(&server)),
                    vault: AuthErrorHost(Arc::clone(&server)),
                }));
                view
            })
        })
        .unwrap()
    });
    platform.run_until_parked();

    // 1. Choose WaitUntilSynced with 2 pending updates -> sets pending_wait_for_sync_sign_out.
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
            assert_eq!(view.state.active_sheet, MobileSheet::ConfirmSignOut);
            assert!(view.perform_a11y_action(
                "mobile.sheet.sign_out.wait_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
        .unwrap();
    });
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            let waiting = view
                .state
                .cloud
                .pending_wait_for_sync_sign_out
                .as_ref()
                .expect("WaitingForSync must set pending_wait_for_sync_sign_out");
            assert_eq!(waiting.scope, sc);
            assert_eq!(waiting.kind, PendingSignOutKind::SignOut);
            assert_eq!(view.state.active_sheet, MobileSheet::None);
        })
        .unwrap();
    });

    // 2. Pending updates reach 0 -> maybe_resume_waiting_sign_out fires spawn_sign_out and signs out.
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.state.set_sync_status(WorkspaceSyncStatus::Synced);
            assert!(view.maybe_resume_waiting_sign_out(cx));
        })
        .unwrap();
    });
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert!(!view.state.cloud.accounts.contains_key(&sc));
            assert_eq!(
                view.state.cloud.effective_access(&sc),
                AccountAccess::SignedOut
            );
        })
        .unwrap();
    });

    // 3. Re-sign in and trigger a confirmed revoke whose vault cleanup fails (pending_local_cleanup).
    // Retrying via spawn_sign_out while vault still fails must preserve ReauthRequired + cleanup.
    let grant2 = SessionGrant {
        scope: sc.clone(),
        session: SessionInfo {
            id: "sess-2".into(),
            current: true,
            device_name: Some("Phone".into()),
            platform: Some("iOS".into()),
            app_version: None,
            last_seen_at_ms: Some(200),
            expires_at_ms: Some(9_000),
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-2".into(),
            refresh_token: "ref-2".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };
    server.lock().unwrap().vault_fail_remove = true;
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let mut vault = AuthErrorHost(Arc::clone(&server));
            let mut port = AuthErrorHost(Arc::clone(&server));
            let _ = block_on(view.state.complete_sign_in_grant(&mut vault, grant2, 50.0));
            // Create pending_local_cleanup via confirmed revoke_current_session with failing vault.
            let _ = block_on(
                view.state
                    .cloud
                    .auth
                    .revoke_current_session(&mut vault, &mut port, &sc, 0, None),
            );
            let pending = view
                .state
                .cloud
                .auth
                .pending_local_cleanup(&sc)
                .expect("pending cleanup");
            view.state
                .cloud
                .pending_revoke_all_cleanup
                .insert(sc.clone(), pending.epoch);
            // Reset UI access to Active to verify spawn_sign_out re-applies ReauthRequired.
            view.state.cloud.accounts.get_mut(&sc).unwrap().access = AccountAccess::Active;
            view.state
                .open_sheet_from(MobileSheet::Account, None, 100.0);
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
        .unwrap();
    });
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert_eq!(
                view.state.cloud.effective_access(&sc),
                AccountAccess::ReauthRequired
            );
            assert_eq!(
                view.state.cloud.accounts[&sc].access,
                AccountAccess::ReauthRequired
            );
            assert!(view.state.cloud.auth.pending_local_cleanup(&sc).is_some());
            assert!(view.state.cloud.pending_sign_out_scope.is_some());
        })
        .unwrap();
    });

    // 4. Vault recovers -> retrying sign_out runs retry_local_cleanup without re-sending remote sign_out.
    server.lock().unwrap().vault_fail_remove = false;
    let calls_before = server.lock().unwrap().sign_out_calls;
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.state
                .open_sheet_from(MobileSheet::Account, None, 120.0);
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
        .unwrap();
    });
    platform.run_until_parked();
    assert_eq!(
        server.lock().unwrap().sign_out_calls,
        calls_before,
        "retry_local_cleanup must not re-send remote sign_out"
    );
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert!(!view.state.cloud.accounts.contains_key(&sc));
            assert_eq!(
                view.state.cloud.effective_access(&sc),
                AccountAccess::SignedOut
            );
        })
        .unwrap();
    });
}

#[test]
fn non_resignin_active_events_preserve_sealed_and_reauth_while_fresh_signin_restores() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    Application::with_platform(platform).run_embedded(|cx| {
        register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
                    let mut shell = MobileShellView::new(state, cx);
                    shell.set_native_auth_dispatch(|_, _| Some(77));
                    shell
                })
            })
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                let origin =
                    CanonicalOrigin::parse(shell.state.cloud.official_cloud_url()).unwrap();
                let sc = AccountScope {
                    origin: origin.clone(),
                    user_id: "alice-1564".into(),
                };
                shell.state.register_signed_in_account(
                    sc.clone(),
                    "alice@example.com",
                    "Cloud",
                    0.0,
                );
                shell.state.workspace_store.push(WorkspaceData::empty(
                    Scope::new(&sc.user_id, origin.as_str(), "ws-1564"),
                    WorkspaceSummary {
                        id: "ws-1564".into(),
                        name: "Cloud 1564".into(),
                        doc_count: 0,
                        is_cloud: true,
                    },
                    Locale::En,
                ));

                // 1. ReauthRequired must not be overwritten to Active by non-re-sign-in events.
                shell.state.mark_account_reauth_required(&sc);
                for (kind, restored) in [
                    ("account", false),
                    ("account", true),
                    ("accessChanged", false),
                    ("signedIn", false),
                ] {
                    let ev = serde_json::json!({
                        "type": kind,
                        "origin": origin.as_str(),
                        "userId": sc.user_id,
                        "access": "active",
                        "restored": restored,
                    });
                    assert!(shell.apply_native_cloud_event(&ev.to_string(), cx));
                    assert_eq!(
                        shell.state.cloud.accounts[&sc].access,
                        AccountAccess::ReauthRequired,
                        "{kind} restored={restored} must not overwrite ReauthRequired"
                    );
                    assert_eq!(
                        shell.state.cloud.effective_access(&sc),
                        AccountAccess::ReauthRequired
                    );
                }

                // 2. Sealed must not be overwritten to Active by non-re-sign-in events.
                shell.state.revoke_access(&sc, None, 10.0);
                assert!(
                    shell
                        .state
                        .cloud
                        .shadow_sealed
                        .contains(&(sc.clone(), None))
                );
                for kind in ["account", "accessChanged"] {
                    let ev = serde_json::json!({
                        "type": kind,
                        "origin": origin.as_str(),
                        "userId": sc.user_id,
                        "access": "active",
                    });
                    assert!(shell.apply_native_cloud_event(&ev.to_string(), cx));
                    assert_eq!(
                        shell.state.cloud.accounts[&sc].access,
                        AccountAccess::Sealed,
                        "{kind} must not overwrite Sealed"
                    );
                    assert_eq!(
                        shell.state.cloud.effective_access(&sc),
                        AccountAccess::Sealed
                    );
                    assert!(
                        shell
                            .state
                            .cloud
                            .shadow_sealed
                            .contains(&(sc.clone(), None))
                    );
                }

                // 3. A fresh explicit native sign-in atomically clears seal and restores Active
                // across shadow_sealed, cloud.auth, and accounts with zero split-brain.
                shell.state.open_sign_in_sheet(Some(&sc), None, None, 20.0);
                shell.state.cloud.email_field.set("alice@example.com");
                assert!(shell.perform_a11y_action(
                    "mobile.sheet.sign_in.continue_btn",
                    MobileA11yAction::Activate,
                    cx,
                ));
                let signed_in = serde_json::json!({
                    "type": "signedIn",
                    "attempt": 77,
                    "origin": origin.as_str(),
                    "userId": sc.user_id,
                    "access": "active",
                });
                assert!(shell.apply_native_cloud_event(&signed_in.to_string(), cx));
                assert!(
                    !shell
                        .state
                        .cloud
                        .shadow_sealed
                        .contains(&(sc.clone(), None))
                );
                assert_ne!(shell.state.cloud.auth.access(&sc), AccountAccess::Sealed);
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::Active
                );
                assert_eq!(
                    shell.state.cloud.effective_access(&sc),
                    AccountAccess::Active
                );
                assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&sc));
                for ws in &shell.state.workspace_store {
                    if ws.summary.is_cloud && ws.scope.account_id == sc.user_id {
                        assert_eq!(ws.sync_status, WorkspaceSyncStatus::Synced);
                    }
                }
            })
            .unwrap();
    });
}

#[test]
fn native_signin_recovers_cloud_auth_account_bumps_epoch_and_vault_lock_keeps_reauth() {
    let sc = scope();
    let server = Arc::new(Mutex::new(AuthErrorServer::default()));
    let grant = SessionGrant {
        scope: sc.clone(),
        session: SessionInfo {
            id: "sess-coord".into(),
            current: true,
            device_name: Some("Phone".into()),
            platform: Some("iOS".into()),
            app_version: None,
            last_seen_at_ms: Some(100),
            expires_at_ms: Some(9_000),
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-coord".into(),
            refresh_token: "ref-coord".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    Application::with_platform(platform).run_embedded(move |cx| {
        register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = cloud_state(0);
                    let mut vault = AuthErrorHost(Arc::clone(&server));
                    let _ = block_on(state.complete_sign_in_grant(&mut vault, grant, 0.0));
                    let mut shell = MobileShellView::new(state, cx);
                    shell.set_native_auth_dispatch(|_, _| Some(88));
                    shell
                })
            })
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                let old_epoch = shell.state.cloud.session_epoch_for(&sc).expect("epoch");

                // 1. Account in `cloud.auth` becomes ReauthRequired -> vault_locked -> non-resignin
                // account(active) MUST NOT erase ReauthRequired.
                shell.state.mark_account_reauth_required(&sc);
                let ev_locked = serde_json::json!({
                    "type": "accessChanged",
                    "origin": sc.origin.as_str(),
                    "userId": sc.user_id,
                    "access": "vault_locked",
                });
                assert!(shell.apply_native_cloud_event(&ev_locked.to_string(), cx));
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::VaultLocked
                );
                let ev_active = serde_json::json!({
                    "type": "account",
                    "origin": sc.origin.as_str(),
                    "userId": sc.user_id,
                    "access": "active",
                });
                assert!(shell.apply_native_cloud_event(&ev_active.to_string(), cx));
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::ReauthRequired
                );
                assert_eq!(
                    shell.state.cloud.effective_access(&sc),
                    AccountAccess::ReauthRequired
                );

                // 2. Fresh native `signedIn` MUST recover Active even when `cloud.auth` held
                // ReauthRequired/Sealed, and bump `session_epoch` so stale errors are rejected.
                shell.state.revoke_access(&sc, None, 10.0);
                shell.state.open_sign_in_sheet(Some(&sc), None, None, 20.0);
                shell.state.cloud.email_field.set("alice@example.com");
                assert!(shell.perform_a11y_action(
                    "mobile.sheet.sign_in.continue_btn",
                    MobileA11yAction::Activate,
                    cx,
                ));
                let signed_in = serde_json::json!({
                    "type": "signedIn",
                    "attempt": 88,
                    "origin": sc.origin.as_str(),
                    "userId": sc.user_id,
                    "access": "active",
                });
                assert!(shell.apply_native_cloud_event(&signed_in.to_string(), cx));
                assert_eq!(
                    shell.state.cloud.effective_access(&sc),
                    AccountAccess::Active
                );
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::Active
                );
                let new_epoch = shell.state.cloud.session_epoch_for(&sc).expect("new epoch");
                assert!(
                    new_epoch > old_epoch,
                    "native re-sign-in must bump session_epoch"
                );

                // 3. Normal Active -> vault_locked -> account(active) unlocks cleanly back to Active.
                assert!(shell.apply_native_cloud_event(&ev_locked.to_string(), cx));
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::VaultLocked
                );
                assert!(shell.apply_native_cloud_event(&ev_active.to_string(), cx));
                assert_eq!(
                    shell.state.cloud.accounts[&sc].access,
                    AccountAccess::Active
                );
                assert_eq!(
                    shell.state.cloud.effective_access(&sc),
                    AccountAccess::Active
                );
                assert_eq!(
                    shell.state.cloud.session_epoch_for(&sc),
                    Some(new_epoch),
                    "VaultLocked -> account(active) unlock must not regress session_epoch to old_epoch"
                );
            })
            .unwrap();
    });
}

#[test]
fn waiting_sign_out_survives_session_expired_false_zero_and_busy_host_checkout() {
    let sc = scope();
    let server = Arc::new(Mutex::new(AuthErrorServer::default()));
    let grant = SessionGrant {
        scope: sc.clone(),
        session: SessionInfo {
            id: "sess-wait".into(),
            current: true,
            device_name: Some("Phone".into()),
            platform: Some("iOS".into()),
            app_version: None,
            last_seen_at_ms: Some(100),
            expires_at_ms: Some(9_000),
        },
        credentials: SessionCredentials::Tokens {
            access_token: "tok-wait".into(),
            refresh_token: "ref-wait".into(),
            access_expires_at_ms: Some(1_900_000_000_000),
        },
    };
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        register_mobile_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|cx| {
                let mut state = cloud_state(0);
                let mut vault = AuthErrorHost(Arc::clone(&server));
                let _ = block_on(state.complete_sign_in_grant(&mut vault, grant, 0.0));
                for ws in &mut state.workspace_store {
                    if ws.summary.is_cloud {
                        ws.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 3 };
                    }
                }
                state.open_sheet_from(
                    MobileSheet::Account,
                    Some("mobile.settings.row.account"),
                    0.0,
                );
                state.settle_animations(600.0);
                let mut view = MobileShellView::new(state, cx);
                view.set_cloud_host(Box::new(SignOutHost {
                    port: AuthErrorHost(Arc::clone(&server)),
                    vault: AuthErrorHost(Arc::clone(&server)),
                }));
                view
            })
        })
        .unwrap()
    });
    platform.run_until_parked();

    // 1. Choose WaitUntilSynced with 3 pending updates.
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
            assert!(view.perform_a11y_action(
                "mobile.sheet.sign_out.wait_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
        .unwrap();
    });
    platform.run_until_parked();

    // 2. SessionExpired overwrites sync_status to AuthRequired: pending count must NOT become 0,
    // and maybe_resume_waiting_sign_out must NOT prematurely sign out.
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.state.mark_account_reauth_required(&sc);
            assert_eq!(view.state.pending_updates_for_scope(&sc), 3);
            assert!(!view.maybe_resume_waiting_sign_out(cx));
            assert!(view.state.cloud.pending_wait_for_sync_sign_out.is_some());
            // Regular sign-out button must still open ConfirmSignOut instead of skipping prompt.
            view.state.open_sheet_from(MobileSheet::Account, None, 10.0);
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
            assert_eq!(view.state.active_sheet, MobileSheet::ConfirmSignOut);
            view.state.close_sheet(20.0);
        })
        .unwrap();
    });
    platform.run_until_parked();

    // 3. Re-sign in and sync to 0 while HostCheckout is held by a gated notifications read
    // (cloud_request_in_flight == false): maybe_resume_waiting_sign_out must keep
    // pending_wait_for_sync_sign_out and retry once HostCheckout is released.
    let gate = Gate::default();
    server.lock().unwrap().inbox_gate = Some(gate.clone());
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let mut vault = AuthErrorHost(Arc::clone(&server));
            let grant_recover = SessionGrant {
                scope: sc.clone(),
                session: SessionInfo {
                    id: "sess-wait".into(),
                    current: true,
                    device_name: Some("Phone".into()),
                    platform: Some("iOS".into()),
                    app_version: None,
                    last_seen_at_ms: Some(100),
                    expires_at_ms: Some(9_000),
                },
                credentials: SessionCredentials::Tokens {
                    access_token: "tok-wait-2".into(),
                    refresh_token: "ref-wait-2".into(),
                    access_expires_at_ms: Some(1_900_000_000_000),
                },
            };
            let _ = block_on(
                view.state
                    .complete_sign_in_grant(&mut vault, grant_recover, 30.0),
            );
            view.state
                .set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 3 });
            // Connecting overwrites sync_status without carrying pending_updates: must preserve 3,
            // block maybe_resume_waiting_sign_out, and keep ConfirmSignOut on manual sign-out.
            view.state.set_sync_status(WorkspaceSyncStatus::Connecting);
            assert_eq!(view.state.pending_updates_for_scope(&sc), 3);
            let new_epoch = view.state.cloud.session_epoch_for(&sc);
            view.state.cloud.pending_wait_for_sync_sign_out =
                Some(affine_mobile::state::PendingWaitForSyncSignOut {
                    scope: sc.clone(),
                    session_epoch: new_epoch,
                    kind: PendingSignOutKind::SignOut,
                });
            assert!(!view.maybe_resume_waiting_sign_out(cx));
            view.state.open_sheet_from(MobileSheet::Account, None, 31.0);
            assert!(view.perform_a11y_action(
                "mobile.sheet.account.sign_out_btn",
                MobileA11yAction::Activate,
                cx,
            ));
            assert_eq!(view.state.active_sheet, MobileSheet::ConfirmSignOut);
            view.state.close_sheet(32.0);
            // ReconnectScheduled(0) and Syncing(0) must also never trigger waiting sign-out.
            view.state.set_sync_status(WorkspaceSyncStatus::Synced);
            view.state
                .set_sync_status(WorkspaceSyncStatus::ReconnectScheduled {
                    next_attempt_at_ms: 1_000,
                    pending_updates: 0,
                });
            assert!(!view.maybe_resume_waiting_sign_out(cx));
            view.state
                .set_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 0 });
            assert!(!view.maybe_resume_waiting_sign_out(cx));
            view.state.set_sync_status(WorkspaceSyncStatus::Synced);
            // Trigger notifications refresh which holds HostCheckout without cloud_request_in_flight.
            assert!(view.perform_a11y_action(
                "mobile.home.notifications_btn",
                MobileA11yAction::Activate,
                cx,
            ));
        })
        .unwrap();
    });
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            assert!(!view.state.cloud.cloud_request_in_flight);
            assert!(!view.maybe_resume_waiting_sign_out(cx));
            assert!(
                view.state.cloud.pending_wait_for_sync_sign_out.is_some(),
                "busy HostCheckout must NOT drop pending_wait_for_sync_sign_out"
            );
        })
        .unwrap();
    });
    // Release the gate; next tick resumes waiting sign-out and signs out cleanly.
    gate.open();
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            assert!(view.maybe_resume_waiting_sign_out(cx));
        })
        .unwrap();
    });
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |view, _, _| {
            assert!(!view.state.cloud.accounts.contains_key(&sc));
            assert!(view.state.cloud.pending_wait_for_sync_sign_out.is_none());
        })
        .unwrap();
    });
}
