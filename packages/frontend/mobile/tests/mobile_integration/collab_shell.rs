//! Collaboration sheets of the mobile shell against in-memory host ports: members, invitation
//! links, member actions, `Leave workspace` with unsynced changes, invitations, publication,
//! the anonymous public document reader, and document history with its restore.

use std::{
    cell::RefCell,
    collections::VecDeque,
    future::{Future, ready},
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};

use affine_client::{
    AccessibilityRole, Scope, WorkspaceSyncStatus,
    remote::{
        AcceptInviteOutcome, DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot,
        DocPublicationPort, DocShareState, InviteConfirmationReason, InviteEntryStatus,
        InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken,
        MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, MentionInput, MentionOutcome,
        PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
        PublicDocSummary, PublicDocViewMode, RemoteError, RemoteFuture, WorkspaceCapabilities,
        WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_i18n::Key;
use affine_mobile::{
    Locale, MobileA11yAction, MobileAppState, MobileSheet, MobileShellView, PublicReaderPhase,
    WorkspaceData, WorkspaceSummary, register_mobile_fonts, seed_showcase_state,
    state::{HostFuture, InviteResult, LeaveStep, MobileCloudHost},
};
use affine_store::{AccountScope, CanonicalOrigin};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    Application, ApplicationHandle, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const WS: &str = "ws-team";
const DOC: &str = "doc-plan";

/// A future that stays pending until the test opens it.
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

    fn wait(&self) -> GateWait {
        GateWait(self.clone())
    }
}

struct GateWait(Gate);

impl Future for GateWait {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let mut inner = (self.0).0.lock().unwrap();
        if inner.0 {
            Poll::Ready(())
        } else {
            inner.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// What the in-memory server holds and what the shell asked of it.
#[derive(Default)]
struct Server {
    capabilities: Option<WorkspaceCapabilities>,
    members: Vec<WorkspaceMember>,
    link: Option<InviteLinkInfo>,
    calls: Vec<String>,
    preview: Option<InvitePreview>,
    accept: Option<Result<MemberInviteStatus, RemoteError>>,
    accept_gate: Option<Gate>,
    leave_gate: Option<Gate>,
    accepted_scopes: Vec<AccountScope>,
    pending_reason: Option<InviteConfirmationReason>,
    confirmation_results: VecDeque<Result<AcceptInviteOutcome, RemoteError>>,
    share: Option<DocShareState>,
    history: Vec<DocHistoryEntry>,
    snapshots: Vec<(i64, Vec<u8>)>,
    archive_gate: Option<Gate>,
    snapshot_gate: Option<Gate>,
    mention_gate: Option<Gate>,
    mention_first_outcome: Option<MentionOutcome>,
    manage_mention_users: bool,
    fail_mention_grant: bool,
    fail_mention_resend: bool,
    require_mention_grant: bool,
    existing_mention_access: bool,
    mention_grant_gate: Option<Gate>,

    mention_grants: Vec<MentionInput>,
    mentions: Vec<MentionInput>,
    local_copies: Vec<String>,
}

#[derive(Clone)]
struct Ports(Arc<Mutex<Server>>);

impl Ports {
    fn call(&self, call: impl Into<String>) {
        self.0.lock().unwrap().calls.push(call.into());
    }
}

fn done<'a, T: 'a>(value: Result<T, RemoteError>) -> RemoteFuture<'a, T> {
    Box::pin(ready(value))
}

impl WorkspaceMembersPort for Ports {
    fn mention_user<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        let (first, gate, outcome, denied, fail) = {
            let mut server = self.0.lock().unwrap();
            let first = server.mentions.is_empty();
            server.mentions.push(input.clone());
            (
                first,
                server.mention_gate.clone(),
                server.mention_first_outcome.clone(),
                server.require_mention_grant
                    && !server.existing_mention_access
                    && server.mention_grants.is_empty(),
                server.fail_mention_resend,
            )
        };
        Box::pin(async move {
            if first {
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                Ok(outcome.unwrap_or(MentionOutcome::DocAccessDenied))
            } else if denied {
                Ok(MentionOutcome::DocAccessDenied)
            } else if fail {
                Err(RemoteError::TransientNetwork)
            } else {
                Ok(MentionOutcome::Sent("second-notice".into()))
            }
        })
    }

    fn public_user_by_id<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, affine_client::remote::PublicUserLookup> {
        done(Ok(affine_client::remote::PublicUserLookup::Found(
            affine_client::remote::PublicUser {
                id: id.to_owned(),
                name: Some(" ".into()),
                avatar_url: None,
            },
        )))
    }

    fn can_manage_doc_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        done(Ok(self.0.lock().unwrap().manage_mention_users))
    }

    fn grant_mention_reader<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        let mut server = self.0.lock().unwrap();
        server.mention_grants.push(input.clone());
        let gate = server.mention_grant_gate.clone();
        let fail = server.fail_mention_grant;
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            if fail {
                Err(RemoteError::PermissionRevoked)
            } else {
                Ok(())
            }
        })
    }

    fn workspace_capabilities<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        done(
            self.0
                .lock()
                .unwrap()
                .capabilities
                .clone()
                .ok_or(RemoteError::PermissionRevoked),
        )
    }

    fn list_members<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let server = self.0.lock().unwrap();
        let end = (query.skip + query.take).min(server.members.len() as u32);
        done(Ok(MemberPage {
            members: server.members[query.skip as usize..end as usize].to_vec(),
            total_count: server.members.len() as u32,
            has_more: end < server.members.len() as u32,
        }))
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        self.call(format!("invite {}", emails.join(",")));
        done(Ok(emails
            .iter()
            .map(|email| InviteOutcome {
                email: email.clone(),
                status: InviteEntryStatus::Invited,
            })
            .collect()))
    }

    fn get_invite_link<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        done(Ok(self.0.lock().unwrap().link.clone()))
    }

    fn create_invite_link<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        ttl: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        self.call(format!("create link {ttl:?}"));
        let link = InviteLinkInfo {
            link: "https://app.affine.pro/invite/link-token".into(),
            expire_at_ms: 1_765_000_000_000,
        };
        self.0.lock().unwrap().link = Some(link.clone());
        done(Ok(link))
    }

    fn revoke_invite_link<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.call("revoke link");
        self.0.lock().unwrap().link = None;
        done(Ok(()))
    }

    fn preview_invite<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        self.call(format!("preview {}", token.as_str()));
        done(
            self.0
                .lock()
                .unwrap()
                .preview
                .clone()
                .ok_or(RemoteError::InvalidOrExpiredInvite),
        )
    }

    fn accept_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        self.call(format!("accept {}", token.as_str()));
        let mut server = self.0.lock().unwrap();
        server.accepted_scopes.push(scope.clone());
        let gate = server.accept_gate.clone();
        let result = server
            .accept
            .clone()
            .unwrap_or(Err(RemoteError::TransientNetwork));
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            result
        })
    }

    fn accept_invite_outcome<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        workspace_id: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let pending = self.0.lock().unwrap().pending_reason.take();
        Box::pin(async move {
            let id = match workspace_id {
                Some(id) => id.to_owned(),
                None => self.preview_invite(scope, token).await?.workspace_id,
            };
            let status = self.accept_invite(scope, token).await?;
            Ok(match pending {
                Some(reason) => {
                    AcceptInviteOutcome::pending_confirmation(scope.clone(), id, reason, None)
                }
                None => AcceptInviteOutcome::from_status(id, status),
            })
        })
    }

    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        _: &'a InviteToken,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        self.call(format!("confirm {} {workspace_id}", scope.user_id));
        done(
            self.0
                .lock()
                .unwrap()
                .confirmation_results
                .pop_front()
                .unwrap(),
        )
    }

    fn approve_member<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("approve {}", user_id.0));
        done(Ok(()))
    }

    fn update_member_role<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        user_id: &'a MemberUserId,
        role: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("role {} {role:?}", user_id.0));
        done(Ok(()))
    }

    fn transfer_ownership<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("transfer {}", user_id.0));
        done(Ok(()))
    }

    fn revoke_member<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("remove {}", user_id.0));
        let mut server = self.0.lock().unwrap();
        server
            .members
            .retain(|m| m.user_id.as_deref() != Some(user_id.0.as_str()));
        done(Ok(()))
    }

    fn leave_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("leave {workspace_id}"));
        let gate = self.0.lock().unwrap().leave_gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            Ok(())
        })
    }
}

impl DocPublicationPort for Ports {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        done(
            self.0
                .lock()
                .unwrap()
                .share
                .clone()
                .ok_or(RemoteError::PermissionRevoked),
        )
    }

    fn publish_doc<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        self.call(format!("publish {doc_id} {mode:?}"));
        let mut server = self.0.lock().unwrap();
        let share = server.share.as_mut().map(|s| {
            s.public = true;
            s.mode = mode;
            s.clone()
        });
        done(share.ok_or(RemoteError::PermissionRevoked))
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        self.call(format!("unpublish {doc_id}"));
        let mut server = self.0.lock().unwrap();
        let share = server.share.as_mut().map(|s| {
            s.public = false;
            s.clone()
        });
        done(share.ok_or(RemoteError::PermissionRevoked))
    }

    fn list_public_docs<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        done(Ok(Vec::new()))
    }
}

impl DocHistoryPort for Ports {
    fn list_doc_histories<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        self.call(format!("history before {before:?}"));
        let server = self.0.lock().unwrap();
        // The cursor is the token of the last listed version: list the versions after it.
        let start = before.map_or(0, |token| {
            server
                .history
                .iter()
                .position(|e| e.opaque_version_token == token)
                .map_or(server.history.len(), |idx| idx + 1)
        });
        let older: Vec<_> = server.history[start..].to_vec();
        let has_more = older.len() > take as usize;
        done(Ok(DocHistoryPage {
            entries: older.into_iter().take(take as usize).collect(),
            has_more,
        }))
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        self.call(format!("snapshot {}", entry.timestamp_ms));
        let server = self.0.lock().unwrap();
        let bytes = server
            .snapshots
            .iter()
            .find(|(ts, _)| *ts == entry.timestamp_ms)
            .map(|(_, bytes)| bytes.clone());
        let gate = server.snapshot_gate.clone();
        let timestamp_ms = entry.timestamp_ms;
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            bytes
                .map(|update_v1| DocHistorySnapshot {
                    timestamp_ms,
                    update_v1,
                })
                .ok_or(RemoteError::Protocol("missing snapshot".into()))
        })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
        _doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        self.call(format!("archive {}", entry.timestamp_ms));
        let gate = self.0.lock().unwrap().archive_gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            Ok(())
        })
    }
}

struct Host(Ports);

impl MobileCloudHost for Host {
    fn members_port(&mut self) -> Option<&mut dyn WorkspaceMembersPort> {
        Some(&mut self.0)
    }

    fn publication_port(&mut self) -> Option<&mut dyn DocPublicationPort> {
        Some(&mut self.0)
    }

    fn history_port(&mut self) -> Option<&mut dyn DocHistoryPort> {
        Some(&mut self.0)
    }

    fn persist_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        copies: &'a [WorkspaceData],
    ) -> HostFuture<'a, Result<(), String>> {
        let mut server = (self.0).0.lock().unwrap();
        server
            .local_copies
            .extend(copies.iter().map(|ws| ws.summary.id.clone()));
        Box::pin(ready(Ok(())))
    }
}

/// The anonymous reader: it takes an address and nothing else.
struct Reader {
    doc: Option<PublicDocBundle>,
    blob_reads: Arc<Mutex<Vec<String>>>,
    /// Hold the load of one document until the gate opens.
    gate: Option<(String, Gate)>,
}

impl PublicDocReader for Reader {
    fn head_public_doc<'a>(
        &'a mut self,
        _address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        done(Err(RemoteError::PermissionRevoked))
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        let gate = self
            .gate
            .clone()
            .filter(|(doc, _)| *doc == address.doc_id)
            .map(|(_, gate)| gate);
        let doc = self
            .doc
            .clone()
            .map(|mut doc| {
                doc.address = address.clone();
                doc
            })
            .ok_or(RemoteError::PermissionRevoked);
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            doc
        })
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        _address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        self.blob_reads.lock().unwrap().push(key.to_string());
        done(Ok(PublicDocBlob {
            bytes: vec![1, 2, 3],
            content_type: Some("image/png".into()),
        }))
    }
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: Rc<ApplicationHandle>,
    view: WindowHandle<MobileShellView>,
}

impl Shell {
    fn new(state: MobileAppState, ports: Option<&Ports>) -> Self {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let out = cell.clone();
        let host = ports.map(|p| Host(p.clone()));
        let state = RefCell::new(Some(state));
        let host = RefCell::new(host);
        let app = Rc::new(
            Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let win = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(390.0), px(844.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                let mut view =
                                    MobileShellView::new(state.borrow_mut().take().unwrap(), cx);
                                if let Some(host) = host.borrow_mut().take() {
                                    view.set_cloud_host(Box::new(host));
                                }
                                view
                            })
                        },
                    )
                    .unwrap();
                *out.borrow_mut() = Some(win);
            }),
        );
        let view = cell.borrow_mut().take().unwrap();
        let shell = Self {
            platform,
            app,
            view,
        };
        shell.settle();
        shell
    }

    /// Draw, let sheet transitions finish, and run ready work.
    fn settle(&self) {
        self.platform.windows()[0].request_frame();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.platform.windows()[0].request_frame();
        self.platform.run_until_parked();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| {
                self.view.update(cx, |v, _, cx| {
                    let out = f(v, cx);
                    cx.notify();
                    out
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        out
    }

    /// Activate `id` as a screen reader does.
    fn activate(&self, id: &str) {
        if id == "mobile.sheet.ws.members_btn"
            && self.read(|v| v.state.active_sheet != MobileSheet::WorkspaceSelector)
        {
            self.update(|v, _| {
                v.state.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
            });
            self.settle();
        }
        let handled =
            self.update(|v, cx| v.perform_a11y_action(id, MobileA11yAction::Activate, cx));
        assert!(handled, "{id}");
        self.settle();
    }

    /// Tap the center of the element `id` of the last frame.
    fn tap(&self, id: &str) {
        let win = self.platform.windows()[0].clone();
        win.request_frame();
        let pt = self
            .app
            .update(|cx| {
                self.view.update(cx, |_, window, _| {
                    let el = window
                        .frame_snapshot()
                        .elements
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| panic!("no element {id}"));
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .unwrap();
        win.simulate_click(pt);
        self.settle();
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.view.update(cx, |v, _, _| f(v)))
            .unwrap()
    }

    fn a11y_names(&self) -> Vec<String> {
        self.read(|v| {
            v.published_a11y_tree()
                .nodes
                .values()
                .map(|n| n.name.clone())
                .collect()
        })
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "alice".into(),
    }
}

/// The showcase with Alice signed in and her cloud workspace `ws-team` open.
fn cloud_state(pending_updates: usize) -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let scope = scope();
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let mut ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Team Space".into(),
            doc_count: 0,
            is_cloud: true,
        },
        Locale::En,
    );
    ws.sync_status = if pending_updates > 0 {
        WorkspaceSyncStatus::Syncing { pending_updates }
    } else {
        WorkspaceSyncStatus::Synced
    };
    state.workspace_store.push(ws);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 0.0);
    state.settle_animations(1_000.0);
    state
}

fn member(id: &str, role: WorkspaceRole, status: MemberInviteStatus) -> WorkspaceMember {
    WorkspaceMember {
        user_id: Some(id.into()),
        email: Some(format!("{id}@example.com")),
        name: Some(id.to_uppercase()),
        avatar_url: None,
        role,
        status,
        created_at_ms: None,
        has_password: None,
    }
}

fn capabilities(owner: bool, seat_limit: Option<u32>, member_count: u32) -> WorkspaceCapabilities {
    WorkspaceCapabilities {
        users_read: true,
        users_manage: true,
        administrators_manage: owner,
        transfer_owner: owner,
        is_owner: owner,
        is_admin: !owner,
        seat_limit,
        member_count,
        is_team: false,
        is_selfhosted: true,
    }
}

fn team(count: usize) -> Vec<WorkspaceMember> {
    let mut members = vec![
        member("alice", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
        member("owner", WorkspaceRole::Owner, MemberInviteStatus::Accepted),
        member(
            "bob",
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Accepted,
        ),
        member(
            "cyd",
            WorkspaceRole::Collaborator,
            MemberInviteStatus::UnderReview,
        ),
    ];
    for i in members.len()..count {
        members.push(member(
            &format!("user{i:02}"),
            WorkspaceRole::Collaborator,
            MemberInviteStatus::Accepted,
        ));
    }
    members
}

#[test]
fn members_sheet_pages_invites_manages_links_and_members_from_capabilities() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        capabilities: Some(capabilities(false, None, 25)),
        members: team(25),
        ..Default::default()
    })));
    let shell = Shell::new(cloud_state(0), Some(&ports));
    shell.update(|v, _| {
        v.state
            .open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0)
    });
    shell.settle();
    shell.tap("mobile.sheet.ws.members_btn");

    let panel = |shell: &Shell| {
        shell.read(|v| {
            let p = v.state.collab.members.as_ref().unwrap();
            (p.members.len(), p.has_more, p.count_label(Locale::En))
        })
    };
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Members);
    // A self-hosted server without a seat limit shows the count, and no plan or upgrade copy.
    assert_eq!(panel(&shell), (20, true, "25 members".into()));
    let names = shell.a11y_names().join("\n");
    assert!(
        !names.contains("Upgrade") && !names.contains("seats"),
        "{names}"
    );

    shell.activate("mobile.sheet.members.load_more");
    assert_eq!(panel(&shell), (25, false, "25 members".into()));

    // Invite by email through the field.
    shell.update(|v, _| v.state.collab.invite_email.set("dan@example.com"));
    shell.tap("mobile.sheet.members.invite_btn");
    // Choose a one-day link, create it, copy it, and revoke it.
    shell.activate("mobile.sheet.members.ttl.1d");
    shell.tap("mobile.sheet.members.link_create");
    assert!(shell.read(|v| {
        v.state
            .collab
            .members
            .as_ref()
            .unwrap()
            .invite_link
            .is_some()
    }));
    shell.activate("mobile.sheet.members.link_copy");
    assert_eq!(
        shell.read(|v| v
            .state
            .collab
            .members
            .as_ref()
            .unwrap()
            .message
            .clone()
            .unwrap()
            .text),
        "Link copied"
    );
    shell.activate("mobile.sheet.members.link_revoke");
    assert!(shell.read(|v| {
        v.state
            .collab
            .members
            .as_ref()
            .unwrap()
            .invite_link
            .is_none()
    }));

    // An admin approves a request and removes a collaborator after a confirmation. An admin
    // has no role or ownership actions, and the owner and the admin's own row have none.
    let actions =
        |shell: &Shell, idx| shell.read(|v| v.state.collab.members.as_ref().unwrap().actions(idx));
    assert!(actions(&shell, 0).is_empty() && actions(&shell, 1).is_empty());
    shell.tap("mobile.sheet.members.member.3");
    shell.tap("mobile.sheet.members.member.3.approve");
    shell.tap("mobile.sheet.members.member.2");
    shell.tap("mobile.sheet.members.member.2.remove");
    assert!(shell.read(|v| v.state.collab.members.as_ref().unwrap().confirm.is_some()));
    shell.tap("mobile.sheet.members.member.2.remove");

    assert_eq!(
        ports.0.lock().unwrap().calls,
        [
            "invite dan@example.com",
            "create link OneDay",
            "revoke link",
            "approve cyd",
            "remove bob",
        ]
    );
    assert!(shell.read(|v| v.state.collab.invite_email.text.is_empty()));
    assert_eq!(
        panel(&shell).0,
        20,
        "the sheet reads the members again after a change"
    );
}

#[test]
fn invitation_email_drops_pasted_line_breaks_and_a_return_sends_nothing() {
    use ui::EntityInputHandler;

    let ports = Ports(Arc::new(Mutex::new(Server {
        capabilities: Some(capabilities(false, None, 3)),
        members: team(3),
        ..Default::default()
    })));
    let shell = Shell::new(cloud_state(0), Some(&ports));
    shell.update(|v, _| {
        v.state
            .open_sheet_from(MobileSheet::WorkspaceSelector, None, 0.0)
    });
    shell.settle();
    shell.tap("mobile.sheet.ws.members_btn");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Members);
    let calls_before = ports.0.lock().unwrap().calls.len();
    // `(typed text, replaces the field, email in the field)`.
    for (typed, replace, expected) in [
        ("dan@\r\nexample.com\n", true, "dan@example.com"),
        ("\n", false, "dan@example.com"),
        ("\r\n", false, "dan@example.com"),
    ] {
        let email = shell
            .app
            .update(|cx| {
                shell.view.update(cx, |v, window, cx| {
                    let len = v.text_length_utf16(window, cx).unwrap();
                    let range = if replace { 0..len } else { len..len };
                    v.replace_text_in_range(Some(range), typed, window, cx);
                    v.state.collab.invite_email.text.clone()
                })
            })
            .unwrap();
        shell.platform.run_until_parked();
        assert_eq!(email, expected, "{typed:?}");
    }
    let calls = ports.0.lock().unwrap().calls.clone();
    assert!(
        !calls[calls_before..]
            .iter()
            .any(|call| call.starts_with("invite ")),
        "{calls:?}"
    );
}

#[test]
fn owner_with_a_seat_limit_sees_seats_and_role_and_ownership_actions() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        capabilities: Some(capabilities(true, Some(10), 4)),
        members: team(4),
        ..Default::default()
    })));
    let shell = Shell::new(cloud_state(0), Some(&ports));
    shell.update(|v, cx| {
        v.state.open_sheet(MobileSheet::WorkspaceSelector, 0.0);
        v.perform_a11y_action(
            "mobile.sheet.ws.members_btn",
            MobileA11yAction::Activate,
            cx,
        )
    });
    shell.settle();
    let label = shell.read(|v| {
        v.state
            .collab
            .members
            .as_ref()
            .unwrap()
            .count_label(Locale::En)
    });
    assert_eq!(label, "4 of 10 seats");
    shell.activate("mobile.sheet.members.member.2");
    for (id, call) in [
        ("mobile.sheet.members.member.2.make_admin", "role bob Admin"),
        ("mobile.sheet.members.member.2.transfer_owner", ""),
        (
            "mobile.sheet.members.member.2.transfer_owner",
            "transfer bob",
        ),
    ] {
        shell.activate(id);
        if !call.is_empty() {
            assert_eq!(
                ports.0.lock().unwrap().calls.last().map(String::as_str),
                Some(call)
            );
        }
        shell.update(|v, _| {
            if let Some(p) = &mut v.state.collab.members {
                p.selected = Some(2);
            }
        });
    }
    // The owner transfers ownership before leaving, so the sheet offers no `Leave`.
    assert!(!shell.read(|v| v.state.collab.members.as_ref().unwrap().can_leave()));
}

#[test]
fn leave_workspace_asks_about_unsynced_changes_before_it_leaves() {
    for (choice, leaves, copy) in [
        ("mobile.sheet.members.leave.wait", false, false),
        ("mobile.sheet.members.leave.save_local", true, true),
        ("mobile.sheet.members.leave.discard", true, false),
    ] {
        let ports = Ports(Arc::new(Mutex::new(Server {
            capabilities: Some(capabilities(false, None, 4)),
            members: team(4),
            ..Default::default()
        })));
        let shell = Shell::new(cloud_state(3), Some(&ports));
        shell.activate("mobile.sheet.ws.members_btn");
        shell.tap("mobile.sheet.members.leave_btn");
        shell.tap("mobile.sheet.members.leave.confirm");
        assert_eq!(
            shell.read(|v| v.state.collab.members.as_ref().unwrap().leave),
            Some(LeaveStep::Unsynced { pending: 3 })
        );
        shell.tap(choice);
        let server = ports.0.lock().unwrap();
        assert_eq!(
            server.calls.contains(&format!("leave {WS}")),
            leaves,
            "{choice}"
        );
        assert_eq!(
            server.local_copies == [format!("{WS}-local")],
            copy,
            "{choice}"
        );
        drop(server);
        let (has_cloud, has_copy, sheet) = shell.read(|v| {
            let ids: Vec<_> = v
                .state
                .workspace_store
                .iter()
                .map(|w| w.summary.id.clone())
                .collect();
            (
                ids.contains(&WS.to_string()),
                ids.contains(&format!("{WS}-local")),
                v.state.active_sheet,
            )
        });
        assert_eq!((has_cloud, has_copy), (!leaves, copy), "{choice}");
        assert_eq!(sheet == MobileSheet::Members, !leaves, "{choice}");
    }
}

#[test]
fn invitations_preview_and_accept_with_every_outcome() {
    let preview = |status| InvitePreview {
        workspace_id: "ws-invited".into(),
        workspace_name: Some("Design".into()),
        inviter_name: Some("Lin".into()),
        email: None,
        status,
    };
    let cases: [(
        Option<MemberInviteStatus>,
        Option<Result<MemberInviteStatus, RemoteError>>,
        Option<InviteResult>,
        InviteResult,
    ); 6] = [
        // `0.27.5` sends no status for a first visit to a public link.
        (
            None,
            Some(Ok(MemberInviteStatus::Accepted)),
            None,
            InviteResult::Accepted,
        ),
        (
            None,
            Some(Ok(MemberInviteStatus::UnderReview)),
            None,
            InviteResult::UnderReview,
        ),
        (
            None,
            Some(Ok(MemberInviteStatus::NeedMoreSeat)),
            None,
            InviteResult::SeatLimitReached,
        ),
        (
            None,
            Some(Err(RemoteError::SeatLimitExceeded)),
            None,
            InviteResult::SeatLimitReached,
        ),
        (
            None,
            Some(Err(RemoteError::InvalidOrExpiredInvite)),
            None,
            InviteResult::ExpiredOrRevoked,
        ),
        (
            Some(MemberInviteStatus::Accepted),
            None,
            Some(InviteResult::AlreadyMember),
            InviteResult::AlreadyMember,
        ),
    ];
    for (status, accept, after_preview, after_accept) in cases {
        let ports = Ports(Arc::new(Mutex::new(Server {
            preview: Some(preview(status)),
            accept: accept.clone(),
            ..Default::default()
        })));
        let shell = Shell::new(cloud_state(0), Some(&ports));
        shell.update(|v, cx| v.open_invite(scope().origin, InviteToken::new("tok-1"), cx));
        shell.settle();
        assert_eq!(
            shell.read(|v| v.state.collab.invite.as_ref().unwrap().result.clone()),
            after_preview
        );
        if after_preview.is_none() {
            shell.tap("mobile.sheet.invite.accept_btn");
        }
        let (result, joined) = shell.read(|v| {
            (
                v.state.collab.invite.as_ref().unwrap().result.clone(),
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.summary.id == "ws-invited"),
            )
        });
        assert_eq!(result, Some(after_accept.clone()), "{status:?} {accept:?}");
        assert_eq!(joined, after_accept == InviteResult::Accepted);
        let accepted = ports
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|c| c == "accept tok-1");
        assert_eq!(accepted, after_preview.is_none());
    }
}

fn open_page(state: &mut MobileAppState) {
    let ws = state.active_workspace_mut();
    ws.docs_mut().push(affine_mobile::MobileDocRecord {
        id: DOC.into(),
        title: "Plan".into(),
        body_preview: "Draft".into(),
        tags: Vec::new(),
        updated_date_ms: Some(1_764_310_000_000),
        updated_at_ms: 1_764_310_000_000,
        is_favorite: false,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    });
    state.open_document(DOC, 0.0);
    state.open_sheet(MobileSheet::DocActions, 0.0);
    state.settle_animations(1_000.0);
}

fn insert_two_mentions(shell: &Shell, ports: &Ports) {
    use ui::PlatformWindow as _;

    shell.tap("page.block.body-p-0");
    let at = || {
        let mut window = shell.platform.windows()[0].clone();
        let mut input = window.take_input_handler().expect("focused document input");
        input.replace_text_in_range(None, "@");
        window.set_input_handler(input);
        shell.settle();
    };
    at();
    shell.tap("overlay.linked_doc_menu.item.member.1");
    assert_eq!(ports.0.lock().unwrap().mentions.len(), 1);
    at();
    shell.tap("overlay.linked_doc_menu.item.member.1");
    assert_eq!(ports.0.lock().unwrap().mentions.len(), 1);
}

fn mention_receipts(page: &PageDocSession) -> Vec<Option<String>> {
    let (_, delta) = page.read_editable_text("body-p-0").unwrap();
    delta
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|op| {
            let mention = op.pointer("/attributes/mention")?;
            assert_eq!(mention["member"], "bob");
            let text = op["insert"].as_str().unwrap();
            assert!(text.bytes().all(|byte| byte == b' '));
            let receipt = mention
                .get("notification")
                .and_then(serde_json::Value::as_str);
            Some(std::iter::repeat_n(receipt.map(str::to_owned), text.len()))
        })
        .flatten()
        .collect()
}

fn mention_test_page(id: &str, client_id: u64, title: &str, body: &str) -> PageDocSession {
    let mut page = PageDocSession::new(id, client_id).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: title.into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    page.add_block(
        "body-p-0",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: body.into(),
        },
        Some("note"),
        None,
        3,
    )
    .unwrap();
    page
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mentions_follow_the_original_document_across_mobile_navigation_and_persist_receipts() {
    use affine_client::{DirectKind, HostKind, NavTarget, Origin, SqliteWorkspaceStore};
    use affine_mobile::MobileWorkspaceBridge;
    use affine_store::workspace_db::PageIdSource;

    const OTHER: &str = "doc-other";
    for (route, denied) in [
        ("stay", false),
        ("home", false),
        ("other", false),
        ("return", false),
        ("other", true),
        ("trash", false),
        ("switch", false),
    ] {
        let saved = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-mention-{saved}"));
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "affine-cloud", WS)
            .await
            .unwrap();
        let mut session = sqlite
            .load_workspace_session(
                "alice",
                41,
                HostKind::Native,
                "affine-cloud",
                scope().origin.as_str(),
                1_000,
            )
            .await
            .unwrap();
        let a = mention_test_page(DOC, 172, "Plan", "Draft");
        let b = mention_test_page(OTHER, 173, "Other", "Unchanged");
        let original_a = a.encode_update_v1().unwrap();
        let original_b = b.encode_update_v1().unwrap();
        for (id, title, page) in [(DOC, "Plan", a), (OTHER, "Other", b)] {
            session
                .directory()
                .lock_directory()
                .db_mut()
                .create_page(PageIdSource::Explicit(id), title, 1)
                .unwrap();
            sqlite
                .persist_doc_update(id, &page.encode_update_v1().unwrap(), 1_000)
                .await
                .unwrap();
            session.register_loaded_doc(id, page);
        }

        let gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            members: vec![
                member("alice", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
                member(
                    "bob",
                    WorkspaceRole::Collaborator,
                    MemberInviteStatus::Pending,
                ),
            ],
            mention_gate: Some(gate.clone()),
            mention_first_outcome: Some(if denied {
                MentionOutcome::DocAccessDenied
            } else {
                MentionOutcome::Sent("first-notice".into())
            }),
            ..Default::default()
        })));
        let shell = Shell::new(cloud_state(0), Some(&ports));
        shell.update(|view, _| {
            view.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 1_000)
                .unwrap();
            let ws = view.state.active_workspace_mut();
            ws.set_doc_crdt_update(DOC, original_a);
            ws.set_doc_crdt_update(OTHER, original_b.clone());
            view.state.open_document(DOC, 0.0);
        });
        shell.settle();
        let baseline_b =
            shell.read(|view| view.state.active_workspace().doc_crdt_updates()[OTHER].clone());
        insert_two_mentions(&shell, &ports);

        match route {
            "home" => shell.update(|v, _| {
                v.state
                    .navigate_target(NavTarget::Home, Origin::Direct(DirectKind::Home))
            }),
            "other" | "return" | "trash" => {
                shell.update(|v, _| v.state.open_document(OTHER, 3_000.0));
                shell.settle();
                assert_eq!(
                    shell
                        .read(|v| v.state.page_doc_id().map(str::to_owned))
                        .as_deref(),
                    Some(OTHER)
                );
                if route == "return" {
                    shell.update(|v, _| v.state.open_document(DOC, 4_000.0));
                    shell.settle();
                } else if route == "trash" {
                    shell.update(|v, _| {
                        v.state.active_workspace_mut().doc_mut(DOC).unwrap().trashed = true
                    });
                }
            }
            "switch" => shell.update(|v, _| {
                let current = v
                    .state
                    .workspace_store
                    .iter()
                    .position(|ws| ws.summary.id == WS)
                    .unwrap();
                v.state.select_workspace(0, 3_000.0);
                v.state.select_workspace(current, 4_000.0);
                v.state.open_document(DOC, 4_000.0);
            }),
            _ => {}
        }
        shell.settle();
        let stale = matches!(route, "trash" | "switch");
        let expected = if stale {
            vec![None, None]
        } else {
            vec![
                (!denied).then(|| "first-notice".into()),
                Some("second-notice".into()),
            ]
        };
        let doc_from_update = |id: &str, update: &[u8]| {
            let mut page = PageDocSession::new(id, 999).unwrap();
            page.apply_remote_update_v1(update).unwrap();
            page
        };
        gate.open();
        shell.settle();
        let requests = ports.0.lock().unwrap().mentions.clone();
        assert_eq!(
            requests.len(),
            if stale { 1 } else { 2 },
            "{route}, denied={denied}"
        );
        for input in requests {
            assert_eq!(
                (input.doc_id.as_str(), input.user_id.as_str()),
                (DOC, "bob")
            );
        }
        assert_eq!(
            shell.read(|view| view.state.notifications.active_count()),
            usize::from(denied),
            "{route}"
        );
        shell.read(|view| {
            let updates = view.state.active_workspace().doc_crdt_updates();
            assert_eq!(
                mention_receipts(&doc_from_update(DOC, &updates[DOC])),
                expected,
                "{route}, denied={denied}"
            );
            assert_eq!(updates[OTHER], baseline_b, "{route}");
            let bridge = view.workspace_bridge().unwrap();
            let a = bridge.session().doc_update_v1(DOC).unwrap();
            let b = bridge.session().doc_update_v1(OTHER).unwrap();
            assert_eq!(
                mention_receipts(&doc_from_update(DOC, &a)),
                expected,
                "bridge {route}, denied={denied}"
            );
            assert_eq!(b, original_b, "bridge {route}");
        });

        let mut bridge =
            shell.update(|view, _| view.take_workspace_bridge(5_000).unwrap().unwrap());
        sqlite
            .flush_session_mutations(bridge.session_mut(), None, 5_000)
            .await
            .unwrap();
        let stored_a = sqlite.load_doc_session(DOC, 1001).await.unwrap().unwrap();
        assert_eq!(
            mention_receipts(&stored_a),
            expected,
            "SQLite {route}, denied={denied}"
        );
        let stored_b = sqlite.load_doc_session(OTHER, 1002).await.unwrap().unwrap();
        assert_eq!(
            stored_b.encode_update_v1().unwrap(),
            original_b,
            "SQLite {route}"
        );
        drop(bridge);
        drop(sqlite);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn mentions_keep_an_unnotified_chip_and_send_a_second_insertion_after_the_host_returns() {
    let gate = Gate::default();
    let ports = Ports(Arc::new(Mutex::new(Server {
        members: vec![
            member("alice", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
            member(
                "bob",
                WorkspaceRole::Collaborator,
                MemberInviteStatus::Pending,
            ),
        ],
        mention_gate: Some(gate.clone()),
        ..Default::default()
    })));
    let mut state = cloud_state(0);
    open_page(&mut state);
    state.close_sheet(1_001.0);
    state.settle_animations(2_000.0);
    let shell = Shell::new(state, Some(&ports));
    insert_two_mentions(&shell, &ports);

    gate.open();
    shell.settle();
    let requests = ports.0.lock().unwrap().mentions.clone();
    assert_eq!(requests.len(), 2);
    for input in requests {
        assert_eq!(input.user_id, "bob");
        assert_eq!(input.workspace_id, WS);
        assert_eq!(input.doc_id, DOC);
        assert_eq!(input.title, "Plan");
        assert_eq!(input.block_id, "body-p-0");
    }
    shell.read(|view| {
        assert_eq!(view.state.notifications.active_count(), 1);
        let update = &view.state.active_workspace().doc_crdt_updates()[DOC];
        let mut page = PageDocSession::new(DOC, 999).unwrap();
        page.apply_remote_update_v1(update).unwrap();
        assert_eq!(
            mention_receipts(&page),
            [None, Some("second-notice".into())]
        );
    });
}

#[test]
fn mention_invite_rechecks_access_before_grant_and_preserves_the_anchor_after_grant() {
    use affine_client::{DirectKind, NavTarget, Origin};
    use ui::PlatformWindow as _;

    for case in [
        "success",
        "no permission",
        "grant fails",
        "access changed",
        "resend fails",
        "leave after grant",
        "locked",
        "left page",
        "signed out",
        "signed out before denial",
    ] {
        let grant_gate = Gate::default();
        let mention_gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            members: vec![
                member("alice", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
                member(
                    "bob",
                    WorkspaceRole::Collaborator,
                    MemberInviteStatus::Pending,
                ),
            ],
            manage_mention_users: case != "no permission",
            fail_mention_grant: case == "grant fails",
            fail_mention_resend: case == "resend fails",
            require_mention_grant: true,
            mention_gate: (case == "signed out before denial").then(|| mention_gate.clone()),
            mention_grant_gate: (case == "leave after grant").then(|| grant_gate.clone()),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        open_page(&mut state);
        state.close_sheet(1_001.0);
        state.settle_animations(2_000.0);
        let shell = Shell::new(state, Some(&ports));
        shell.tap("page.block.body-p-0");
        let mut window = shell.platform.windows()[0].clone();
        let mut input = window.take_input_handler().expect("focused document input");
        input.replace_text_in_range(None, "@");
        window.set_input_handler(input);
        shell.settle();
        shell.tap("overlay.linked_doc_menu.item.member.1");
        assert_eq!(ports.0.lock().unwrap().mentions.len(), 1);
        if case == "signed out before denial" {
            shell.read(|view| assert_eq!(view.state.notifications.active_count(), 0));
            shell.update(|view, _| view.state.request_sign_out(&scope(), 0, 3_000.0));
            shell.settle();
            mention_gate.open();
            shell.settle();
            shell.read(|view| assert_eq!(view.state.notifications.active_count(), 0));
            assert!(ports.0.lock().unwrap().mention_grants.is_empty());
            continue;
        }
        shell.read(|view| {
            let pills = view
                .state
                .notifications
                .pills(2_000.0, ui_kit::MotionPolicy::INSTANT);
            assert_eq!(pills.len(), 1, "{case}");
            let notice = pills[0].notification;
            if case == "no permission" {
                assert_eq!(notice.title.as_ref(), "Member not notified");
                assert!(notice.actions.is_empty());
            } else {
                assert_eq!(notice.title.as_ref(), "Access needed");
                assert_eq!(notice.message.as_ref().unwrap().as_ref(),
                    "Unknown does not have access to this doc, do you want to invite and notify them?");
            }
        });
        if case == "no permission" {
            assert!(ports.0.lock().unwrap().mention_grants.is_empty());
            continue;
        }
        let commits = || {
            shell
                .app
                .update(|cx| {
                    shell.view.update(cx, |view, _, cx| {
                        view.page_editor().unwrap().read(cx).local_commits()
                    })
                })
                .unwrap()
        };
        let before = commits();
        shell.tap("mobile.notify.pill");
        let position = shell
            .app
            .update(|cx| {
                shell.view.update(cx, |_, window, _| {
                    let action =
                        window.frame_snapshot().elements["mobile.notify.detail.action.invite"]
                            .bounds;
                    point(
                        px(action.x + action.width / 2.0),
                        px(action.y + action.height / 2.0),
                    )
                })
            })
            .unwrap();
        shell.update(|view, _| match case {
            "locked" => assert!(view.state.toggle_page_readonly()),
            "left page" => view
                .state
                .navigate_target(NavTarget::Home, Origin::Direct(DirectKind::Home)),
            "signed out" => {
                view.state.request_sign_out(&scope(), 0, 3_000.0);
            }
            _ => {}
        });
        ports.0.lock().unwrap().existing_mention_access = case == "access changed";
        shell.settle();
        window.simulate_click(position);
        shell.settle();
        if case == "leave after grant" {
            assert_eq!(ports.0.lock().unwrap().mention_grants.len(), 1);
            shell.update(|view, _| {
                view.state
                    .navigate_target(NavTarget::Home, Origin::Direct(DirectKind::Home))
            });
            shell.settle();
            grant_gate.open();
            shell.settle();
        } else {
            window.simulate_click(position);
            shell.settle();
        }

        let server = ports.0.lock().unwrap();
        let (calls, grants, expected_title) = match case {
            "success" | "leave after grant" => (3, 1, Some("Invited and notified")),
            "access changed" => (2, 0, Some("Invited and notified")),
            "grant fails" => (2, 1, Some("Document access could not be granted")),
            "resend fails" => (
                3,
                1,
                Some("Access granted. The notification could not be sent."),
            ),
            _ => (1, 0, None),
        };
        assert_eq!(server.mention_grants.len(), grants, "{case}");
        assert_eq!(server.mentions.len(), calls, "{case}");
        for input in server.mention_grants.iter().chain(&server.mentions) {
            assert_eq!(input, &server.mentions[0], "{case}");
        }
        drop(server);
        if let Some(title) = expected_title {
            shell.read(|view| {
                let pills = view
                    .state
                    .notifications
                    .pills(2_000.0, ui_kit::MotionPolicy::INSTANT);
                assert_eq!(pills[0].notification.title.as_ref(), title, "{case}");
            });
        }
        if matches!(case, "success" | "access changed") {
            assert_eq!(commits(), before);
        }
        if matches!(
            case,
            "success" | "access changed" | "leave after grant" | "resend fails"
        ) {
            shell.read(|view| {
                let update = &view.state.active_workspace().doc_crdt_updates()[DOC];
                let mut page = PageDocSession::new(DOC, 999).unwrap();
                page.apply_remote_update_v1(update).unwrap();
                assert_eq!(
                    mention_receipts(&page),
                    [(case != "resend fails").then(|| "second-notice".into())],
                    "{case}"
                );
            });
        }
    }
}

#[test]
fn share_sheet_publishes_switches_mode_and_revokes_only_in_cloud_workspaces() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        share: Some(DocShareState {
            doc_id: DOC.into(),
            public: false,
            mode: PublicDocViewMode::Page,
            can_publish: true,
            can_unpublish: true,
        }),
        ..Default::default()
    })));
    let mut state = cloud_state(0);
    open_page(&mut state);
    let shell = Shell::new(state, Some(&ports));
    shell.tap("mobile.sheet.doc_action.share");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Share);
    let trigger_bounds =
        shell.read(|v| v.published_a11y_tree().nodes["mobile.sheet.share.access_trigger"].bounds);
    assert!(
        trigger_bounds.width >= 36.0 && trigger_bounds.height >= 36.0,
        "share access trigger hit target too small: {trigger_bounds:?}"
    );
    shell.tap("mobile.sheet.share.copy_link");
    shell.tap("mobile.sheet.share.access_trigger");
    shell.tap("mobile.sheet.share.access.read_only");
    shell.tap("mobile.sheet.share.copy_link");
    shell.tap("mobile.sheet.share.access_trigger");
    shell.tap("mobile.sheet.share.access.no_access");
    assert_eq!(
        ports.0.lock().unwrap().calls,
        [format!("publish {DOC} Page"), format!("unpublish {DOC}"),]
    );
    assert!(!shell.read(|v| {
        v.state
            .collab
            .share
            .as_ref()
            .unwrap()
            .share
            .as_ref()
            .unwrap()
            .public
    }));

    // A local workspace offers neither `Share` nor `History`.
    let mut local = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    local.open_document("doc-arch", 0.0);
    let actions: Vec<_> = local
        .doc_actions("doc-arch")
        .iter()
        .map(|a| a.a11y_id())
        .collect();
    assert!(
        !actions
            .iter()
            .any(|id| id.ends_with(".share") || id.ends_with(".history"))
    );
}

#[test]
fn share_copy_link_tracks_page_vs_edgeless_mode_and_preserves_segment_encoding() {
    let ws_id = "workspace a";
    let doc_id = "文/%?#";
    let ports = Ports(Arc::new(Mutex::new(Server {
        share: Some(DocShareState {
            doc_id: doc_id.into(),
            public: false,
            mode: PublicDocViewMode::Page,
            can_publish: true,
            can_unpublish: true,
        }),
        ..Default::default()
    })));
    let mut state = cloud_state(0);
    {
        let ws = state.active_workspace_mut();
        ws.summary.id = ws_id.into();
        ws.scope.workspace_id = ws_id.into();
        ws.docs_mut().push(affine_mobile::MobileDocRecord {
            id: doc_id.into(),
            title: "Encoded Plan".into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: Some(1_764_310_000_000),
            updated_at_ms: 1_764_310_000_000,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: affine_mobile::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        });
    }
    state.open_document(doc_id, 0.0);
    state.open_sheet(MobileSheet::DocActions, 0.0);
    state.settle_animations(1_000.0);

    let shell = Shell::new(state, Some(&ports));
    let clipboard = || {
        shell
            .app
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("clipboard text")
    };
    let expected_page = format!(
        "{}/workspace/workspace%20a/%E6%96%87%2F%25%3F%23",
        shell.read(|v| v.state.active_workspace().scope.server_endpoint.clone())
    );
    let expected_edgeless = format!("{expected_page}?mode=edgeless");

    shell.tap("mobile.sheet.doc_action.share");
    shell.tap("mobile.sheet.share.copy_link");
    assert_eq!(clipboard(), expected_page);

    shell.update(|v, cx| {
        v.state
            .set_page_view_mode(doc_id, affine_mobile::state::DocMode::Edgeless, 10.0);
        cx.notify();
    });
    shell.settle();
    shell.tap("mobile.page.more_btn");
    shell.tap("mobile.sheet.doc_action.share");
    shell.tap("mobile.sheet.share.copy_link");
    assert_eq!(clipboard(), expected_edgeless);
    assert!(ports.0.lock().unwrap().calls.is_empty());
}

fn published_bundle() -> PublicDocBundle {
    let mut page = PageDocSession::new(DOC, 5).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Block title".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Shared with everyone".into(),
        },
        Some("note"),
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "img",
        BlockSpec::Image {
            source_id: "blob-1".into(),
            caption: String::new(),
            width: 1.0,
            height: 1.0,
            xywh: None,
        },
        Some("note"),
        None,
        1,
    )
    .unwrap();
    let mut root = affine_store::workspace_db::WorkspaceRootDoc::new(WS, 9);
    root.initialize_meta().unwrap();
    root.create_page(
        affine_store::workspace_db::PageIdSource::Explicit(DOC),
        "Published plan",
        1,
    )
    .unwrap();
    PublicDocBundle {
        address: address(),
        mode: PublicDocViewMode::Page,
        doc_update_v1: page.encode_update_v1().unwrap(),
        public_root_update_v1: Some(root.encode_update_v1().unwrap()),
    }
}

fn address() -> PublicDocAddress {
    PublicDocAddress {
        origin: scope().origin,
        workspace_id: WS.into(),
        doc_id: DOC.into(),
    }
}

#[test]
fn public_reader_shows_published_text_read_only_to_screen_readers_and_an_empty_state_when_not_public()
 {
    for published in [true, false] {
        let blob_reads = Arc::new(Mutex::new(Vec::new()));
        // A local workspace and no account: the reader needs neither.
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        let workspaces = state.workspace_store.len();
        let shell = Shell::new(state, None);
        shell.update(|v, _| {
            v.set_public_reader(Box::new(Reader {
                doc: published.then(published_bundle),
                blob_reads: blob_reads.clone(),
                gate: None,
            }));
        });
        let url = address().to_share_url().unwrap();
        assert!(shell.update(|v, cx| v.open_public_doc_url(&url, cx)));
        shell.settle();
        let phase = shell.read(|v| v.public_doc_viewer().unwrap().phase.clone());
        let (readonly, text) = shell
            .app
            .update(|cx| {
                shell.view.update(cx, |v, _, cx| {
                    v.public_doc_viewer()
                        .and_then(|viewer| viewer.editor().cloned())
                        .map(|editor| {
                            let pv = editor.read(cx);
                            let text = pv
                                .page_snapshot()
                                .map(|s| format!("{s:?}"))
                                .unwrap_or_default();
                            (pv.page_readonly(), text)
                        })
                })
            })
            .unwrap()
            .unwrap_or((false, String::new()));
        if published {
            assert_eq!(
                phase,
                PublicReaderPhase::Ready {
                    title: "Published plan".into(),
                    mode: PublicDocViewMode::Page,
                }
            );
            assert!(readonly);
            assert!(text.contains("Shared with everyone"), "{text}");
            assert_eq!(*blob_reads.lock().unwrap(), ["blob-1"]);
            // A screen reader reads the title and the text, and finds no edit control.
            let nodes = shell.read(|v| {
                v.published_a11y_tree()
                    .nodes
                    .values()
                    .map(|n| (n.role, n.name.clone()))
                    .collect::<Vec<_>>()
            });
            for (role, name) in [
                (AccessibilityRole::Heading, "Published plan"),
                (AccessibilityRole::Region, "Shared with everyone"),
            ] {
                assert!(nodes.contains(&(role, name.into())), "{nodes:?}");
            }
            let controls: Vec<_> = nodes
                .iter()
                .filter(|(role, _)| {
                    matches!(
                        role,
                        AccessibilityRole::Button | AccessibilityRole::TextField
                    )
                })
                .collect();
            assert_eq!(controls, [&(AccessibilityRole::Button, "Back".to_string())]);
        } else {
            assert_eq!(phase, PublicReaderPhase::Unavailable { not_public: true });
            assert!(
                shell
                    .a11y_names()
                    .iter()
                    .any(|n| n == "This document is not available")
            );
        }
        // The reader opened no account, session, store, or workspace.
        shell.read(|v| {
            assert!(v.workspace_bridge().is_none());
            assert!(v.state.cloud.accounts.is_empty());
            assert_eq!(v.state.workspace_store.len(), workspaces);
        });
        shell.tap("mobile.public_doc.back_btn");
        assert!(shell.read(|v| v.public_doc_viewer().is_none()));
    }
}

#[cfg(not(target_family = "wasm"))]
mod memory_peer {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../client/tests/support/document_peer.rs"
    ));
}

/// A vault with Alice's stored session, so the account has a credential generation.
#[cfg(not(target_family = "wasm"))]
struct Vault(Option<affine_client::auth::AccountCredentials>);

#[cfg(not(target_family = "wasm"))]
impl affine_client::CredentialVault for Vault {
    fn accounts(&mut self) -> affine_client::auth::VaultFuture<'_, Vec<AccountScope>> {
        Box::pin(ready(Ok(self.0.iter().map(|r| r.scope.clone()).collect())))
    }

    fn load(
        &mut self,
        _scope: &AccountScope,
    ) -> affine_client::auth::VaultFuture<'_, affine_client::auth::AccountCredentials> {
        Box::pin(ready(
            self.0.clone().ok_or(affine_client::VaultError::NotFound),
        ))
    }

    fn compare_and_swap(
        &mut self,
        _expected_generation: Option<u64>,
        next: affine_client::auth::AccountCredentials,
    ) -> affine_client::auth::VaultFuture<'_, ()> {
        self.0 = Some(next);
        Box::pin(ready(Ok(())))
    }

    fn remove<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _expected_generation: u64,
    ) -> affine_client::auth::VaultFuture<'a, ()> {
        self.0 = None;
        Box::pin(ready(Ok(())))
    }
}

/// A page with a heading, two lines of text, and an image.
fn history_page() -> PageDocSession {
    let mut page = PageDocSession::new(DOC, 17).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Plan".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )
    .unwrap();
    for (id, kind, text) in [
        ("p1", ParagraphType::H1, "Goals"),
        ("p2", ParagraphType::Text, "first\nsecond"),
    ] {
        page.add_block(
            id,
            BlockSpec::Paragraph {
                paragraph_type: kind,
                text: text.into(),
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
    }
    page.add_block(
        "img",
        BlockSpec::Image {
            source_id: "blob-1".into(),
            caption: String::new(),
            width: 1.0,
            height: 1.0,
            xywh: None,
        },
        Some("note"),
        None,
        1,
    )
    .unwrap();
    page
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_previews_restores_once_and_rejects_conflicts_or_unsynced_edits() {
    use affine_client::{HistoryBlockChange, HostKind, MemoryHostBridge, SqliteWorkspaceStore};
    use affine_mobile::{
        MobileWorkspaceBridge,
        state::{HistoryTab, RestoreStep},
    };
    use affine_store::workspace_db::PageIdSource;

    const WS_URL: &str = "https://app.affine.pro";
    for case in ["restore", "conflict", "unsynced"] {
        let conflict = case == "conflict";
        let dir =
            std::env::temp_dir().join(format!("mobile-history-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(
            SqliteWorkspaceStore::open(&dir, "workspace", "affine-cloud", WS)
                .await
                .unwrap(),
        );
        let mut page = history_page();
        let old = page.encode_update_v1().unwrap();
        let old_json = page.export_doc_json().unwrap();
        page.insert_text("p2", "prop:text", 0, "edited ", 2)
            .unwrap();
        page.add_block(
            "p3",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "only now".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.set_image_size("img", 2.0, 3.0, 4).unwrap();
        let live = page.encode_update_v1().unwrap();

        let mut session = store
            .load_workspace_session("alice", 41, HostKind::Native, "affine-cloud", WS_URL, 1_000)
            .await
            .unwrap();
        session
            .bind_document_peer(Box::new(
                memory_peer::MemoryDocumentPeer::with_empty_server(),
            ))
            .unwrap();
        session
            .directory()
            .lock_directory()
            .db_mut()
            .create_page(PageIdSource::Explicit(DOC), "Plan", 1)
            .unwrap();
        session.register_loaded_doc(DOC, page);

        // 21 versions, newest first: the newest is the live state, the oldest the first one.
        let history: Vec<_> = (0..21)
            .map(|i| DocHistoryEntry {
                timestamp_ms: 3_000 - i,
                opaque_version_token: format!("v{i}"),
                editor_name: Some("Lin".into()),
                editor_avatar_url: None,
            })
            .collect();
        let gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            snapshots: vec![(3_000, live), (2_980, old)],
            history,
            archive_gate: conflict.then(|| gate.clone()),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        let credentials = affine_client::auth::AccountCredentials {
            scope: scope(),
            generation: 3,
            session_epoch: 1,
            session: affine_client::remote::SessionInfo {
                id: "sess-1".into(),
                ..Default::default()
            },
            credential: affine_client::auth::StoredCredential::Tokens {
                access_token: "tok".into(),
                refresh_token: "ref".into(),
                access_expires_at_ms: Some(2_000_000_000_000),
            },
            pending_refresh: None,
            session_expired: false,
        };
        state
            .cloud
            .auth
            .restore(&mut Vault(Some(credentials)))
            .await
            .unwrap();
        let shell = Shell::new(state, Some(&ports));
        // The bridge mounts without a sync timer, so no tick acknowledges a push while the
        // test runs: every step follows from the test's own actions.
        shell.update(|v, _| {
            v.attach_workspace_bridge(MobileWorkspaceBridge::new(session), 1_000)
                .unwrap();
            v.state.open_document(DOC, 0.0);
            v.state.open_sheet(MobileSheet::DocActions, 0.0);
        });
        shell.platform.run_until_parked();

        let panel = |shell: &Shell| {
            shell.read(|v| {
                let p = v.state.collab.history.as_ref().unwrap();
                (
                    p.entries.len(),
                    p.has_more,
                    p.selected,
                    p.preview.current().is_some(),
                )
            })
        };
        shell.activate("mobile.sheet.doc_action.history");
        assert_eq!(panel(&shell), (20, true, None, false));
        shell.activate("mobile.sheet.history.load_more");
        assert_eq!(panel(&shell), (21, false, None, false));

        let rows = store.storage().get_doc_updates(DOC).await.unwrap().len();
        // The newest version equals the live page.
        shell.activate("mobile.sheet.history.entry.0");
        let same = shell.read(|v| {
            v.state
                .collab
                .history
                .as_ref()
                .unwrap()
                .diff
                .clone()
                .unwrap()
        });
        assert!(same.blocks.is_empty(), "{same:?}");
        // Selecting another version replaces the one preview.
        shell.activate("mobile.sheet.history.entry.20");
        assert_eq!(panel(&shell), (21, false, Some(20), true));
        shell.activate("mobile.sheet.history.tab.changes");
        let (diff, tab) = shell.read(|v| {
            let p = v.state.collab.history.as_ref().unwrap();
            (p.diff.clone().unwrap(), p.tab)
        });
        assert_eq!(tab, HistoryTab::Changes);
        let summary: Vec<_> = diff
            .blocks
            .iter()
            .map(|change| match change {
                HistoryBlockChange::Added(b) => format!("added {}", b.id),
                HistoryBlockChange::Removed(b) => format!("removed {}", b.id),
                HistoryBlockChange::Modified { after, .. } => format!(
                    "modified {} {:?}",
                    after.id,
                    after.properties.keys().collect::<Vec<_>>()
                ),
            })
            .collect();
        assert!(summary.contains(&"removed p3".to_string()), "{summary:?}");
        assert!(
            summary.iter().any(|s| s.starts_with("modified img")
                && s.contains("prop:width")
                && s.contains("prop:height")),
            "{summary:?}"
        );
        assert!(
            summary.iter().any(|s| s.starts_with("modified p2")),
            "{summary:?}"
        );
        // Previews write nothing to SQLite.
        assert_eq!(
            store.storage().get_doc_updates(DOC).await.unwrap().len(),
            rows
        );

        if case == "unsynced" {
            // A local edit that has not reached the server yet.
            shell.update(|v, _| {
                let mut bridge = v.workspace_bridge().unwrap();
                let live = bridge.session().doc_update_v1(DOC).unwrap();
                let mut copy = PageDocSession::new(DOC, 77).unwrap();
                copy.apply_remote_update_v1(&live).unwrap();
                let sv = copy.encode_state_vector_v1().unwrap();
                copy.insert_text("p1", "prop:text", 0, "Awaiting upload ", 9)
                    .unwrap();
                let diff = copy.encode_diff_v1(&sv).unwrap();
                assert!(bridge.merge_local_doc_diff(DOC, &diff, 4_000).unwrap());
                assert!(bridge.session().has_pending_push(DOC));
            });
        }
        shell.activate("mobile.sheet.history.restore_btn");
        assert_eq!(
            shell.read(|v| v.state.collab.history.as_ref().unwrap().restore),
            RestoreStep::Confirm
        );
        shell.activate("mobile.sheet.history.restore_confirm");
        if conflict {
            assert_eq!(
                shell.read(|v| v.state.collab.history.as_ref().unwrap().restore),
                RestoreStep::Restoring
            );
            // The selection stays while the restore runs.
            shell.activate("mobile.sheet.history.entry.0");
            assert_eq!(
                shell.read(|v| v.state.collab.history.as_ref().unwrap().selected),
                Some(20)
            );
            // A concurrent edit lands after the archive request left.
            shell.update(|v, _| {
                let mut bridge = v.workspace_bridge().unwrap();
                let page = bridge.session_mut().active_doc_mut().unwrap();
                page.insert_text("p1", "prop:text", 0, "New ", 9).unwrap();
            });
            gate.open();
            shell.settle();
        }
        let (message, restore) = shell.read(|v| {
            let p = v.state.collab.history.as_ref().unwrap();
            (p.message.clone().unwrap(), p.restore)
        });
        assert_eq!(restore, RestoreStep::Idle);
        let archives = ports
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with("archive "))
            .count();
        let restored = shell.read(|v| {
            let bridge = v.workspace_bridge().unwrap();
            bridge.session().doc_update_v1(DOC).map(|bytes| {
                let mut copy = PageDocSession::new(DOC, 99).unwrap();
                copy.apply_remote_update_v1(&bytes).unwrap();
                copy.export_doc_json().unwrap()
            })
        });
        match case {
            "restore" => {
                assert!(!message.error, "{message:?}");
                assert_eq!(archives, 1);
                assert_eq!(restored.as_ref(), Some(&old_json));
                shell.update(|v, _| {
                    let mut bridge = v.workspace_bridge_mut().unwrap();
                    let session = bridge.session_mut();
                    let mut transport = MemoryHostBridge::new(HostKind::Native, "mobile");
                    session.on_ws_open(&mut transport, WS_URL, 4_100).unwrap();
                    // The peer reports the missing page, then acknowledges the queued restore.
                    session.on_tick(&mut transport, WS_URL, 4_101).unwrap();
                    session.on_tick(&mut transport, WS_URL, 4_102).unwrap();
                    assert!(!session.has_pending_push(DOC));
                });
                ports.0.lock().unwrap().calls.clear();
                shell.activate("mobile.sheet.history.entry.20");
                shell.activate("mobile.sheet.history.restore_btn");
                shell.activate("mobile.sheet.history.restore_confirm");
                shell.read(|v| {
                    let panel = v.state.collab.history.as_ref().unwrap();
                    assert_eq!(panel.restore, RestoreStep::Idle);
                    assert!(panel.selected.is_none());
                    assert!(panel.preview.current().is_none());
                    let message = panel.message.as_ref().unwrap();
                    assert!(!message.error);
                    assert_eq!(message.text, Key::MobileCollabHistorySame.t(Locale::En));
                });
                assert!(
                    !ports
                        .0
                        .lock()
                        .unwrap()
                        .calls
                        .iter()
                        .any(|c| c.starts_with("archive "))
                );
            }
            "conflict" => {
                assert!(message.error, "{message:?}");
                assert_eq!(
                    message.text,
                    "The document changed during the restore. Refresh and try again."
                );
                assert_eq!(archives, 1);
                assert_ne!(restored.as_ref(), Some(&old_json));
            }
            _ => {
                // No archive request leaves, and the unsynced edit stays.
                assert_eq!(
                    message.text,
                    "Wait until your changes reach the server, then restore."
                );
                assert_eq!(archives, 0);
                assert!(restored.unwrap().to_string().contains("Awaiting upload"));
            }
        }

        // Closing the sheet drops the preview at once.
        shell.activate("mobile.sheet.done_btn");
        let closed = shell.read(|v| {
            v.state
                .collab
                .history
                .as_ref()
                .is_some_and(|p| p.preview.current().is_none() && p.snapshot.is_none())
        });
        assert!(closed);
        shell.update(|v, _| v.disconnect_workspace(5_000).unwrap());
        store.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_last_history_selection_loads_after_the_request_in_flight() {
    for overlap in [false, true] {
        let gate = Gate::default();
        if !overlap {
            gate.open();
        }
        let bytes = history_page().encode_update_v1().unwrap();
        let entries = [3_000, 2_000].map(|timestamp_ms| DocHistoryEntry {
            timestamp_ms,
            opaque_version_token: timestamp_ms.to_string(),
            editor_name: None,
            editor_avatar_url: None,
        });
        let ports = Ports(Arc::new(Mutex::new(Server {
            history: entries.to_vec(),
            snapshots: vec![(3_000, bytes.clone()), (2_000, bytes)],
            snapshot_gate: Some(gate.clone()),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        open_page(&mut state);
        let shell = Shell::new(state, Some(&ports));
        shell.activate("mobile.sheet.doc_action.history");
        shell.tap("mobile.sheet.history.entry.0");
        shell.tap("mobile.sheet.history.entry.1");
        gate.open();
        shell.settle();
        let selected = shell.read(|v| {
            let p = v.state.collab.history.as_ref().unwrap();
            (
                p.selected,
                p.snapshot.as_ref().map(|s| s.timestamp_ms),
                p.preview.current().is_some(),
                v.state.collab.is_busy(),
            )
        });
        assert_eq!(selected, (Some(1), Some(2_000), true, false), "{overlap}");
        let snapshots: Vec<_> = ports
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with("snapshot "))
            .cloned()
            .collect();
        assert_eq!(snapshots, ["snapshot 3000", "snapshot 2000"], "{overlap}");
    }
}

#[test]
fn leaving_a_workspace_keeps_another_account_with_the_same_workspace_id() {
    for same_id in [false, true] {
        let ports = Ports(Arc::new(Mutex::new(Server {
            capabilities: Some(capabilities(false, None, 4)),
            members: team(4),
            ..Default::default()
        })));
        let mut state = cloud_state(3);
        let bob = AccountScope {
            origin: scope().origin,
            user_id: "bob".into(),
        };
        state.register_signed_in_account(bob.clone(), "bob@example.com", "Cloud", 0.0);
        state.close_sheet(0.0);
        let id = if same_id { WS } else { "ws-other" };
        let mut other = WorkspaceData::empty(
            Scope::new("bob", bob.origin.as_str(), id),
            WorkspaceSummary {
                id: id.into(),
                name: "Bob workspace".into(),
                doc_count: 0,
                is_cloud: true,
            },
            Locale::En,
        );
        // Bob's copy has no unsynced changes; Alice's has three.
        other.sync_status = WorkspaceSyncStatus::Synced;
        state.workspace_store.push(other);
        let alice = state
            .workspace_store
            .iter()
            .position(|w| w.summary.name == "Team Space")
            .unwrap();
        state.select_workspace(alice, 0.0);
        state.settle_animations(2_000.0);
        let shell = Shell::new(state, Some(&ports));
        shell.activate("mobile.sheet.ws.members_btn");
        assert_eq!(
            shell.read(|v| v.state.collab.members.as_ref().unwrap().scope.clone()),
            scope()
        );
        shell.tap("mobile.sheet.members.leave_btn");
        shell.tap("mobile.sheet.members.leave.confirm");
        assert_eq!(
            shell.read(|v| v.state.collab.members.as_ref().unwrap().leave),
            Some(LeaveStep::Unsynced { pending: 3 }),
            "{same_id}"
        );
        shell.tap("mobile.sheet.members.leave.save_local");
        let (alice_left, bob_kept, copies) = shell.read(|v| {
            let has = |user: &str, name: &str| {
                v.state
                    .workspace_store
                    .iter()
                    .any(|w| w.scope.account_id == user && w.summary.name == name)
            };
            (
                !has("alice", "Team Space"),
                has("bob", "Bob workspace"),
                ports.0.lock().unwrap().local_copies.clone(),
            )
        });
        assert!(alice_left && bob_kept, "{same_id}");
        assert_eq!(copies, [format!("{WS}-local")], "{same_id}");
        let leaves = ports
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.starts_with("leave "))
            .count();
        assert_eq!(leaves, 1);
    }
}

#[test]
fn share_controls_without_permission_send_nothing() {
    for public in [false, true] {
        let ports = Ports(Arc::new(Mutex::new(Server {
            share: Some(DocShareState {
                doc_id: DOC.into(),
                public,
                mode: PublicDocViewMode::Page,
                can_publish: false,
                can_unpublish: false,
            }),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        open_page(&mut state);
        let shell = Shell::new(state, Some(&ports));
        shell.tap("mobile.sheet.doc_action.share");
        let trigger = "mobile.sheet.share.access_trigger";
        shell.tap(trigger);
        shell.update(|v, cx| v.perform_a11y_action(trigger, MobileA11yAction::Activate, cx));
        assert!(ports.0.lock().unwrap().calls.is_empty(), "{public}");
        let disabled = shell.read(|v| {
            let tree = v.published_a11y_tree();
            tree.node(trigger).is_some_and(|n| n.state.disabled)
        });
        assert!(disabled, "{public}");
    }
}

#[test]
fn an_invitation_opened_before_sign_in_previews_after_the_sign_in_and_joins() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        preview: Some(InvitePreview {
            workspace_id: "ws-invited".into(),
            workspace_name: None,
            inviter_name: None,
            email: None,
            status: None,
        }),
        accept: Some(Ok(MemberInviteStatus::Accepted)),
        ..Default::default()
    })));
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let shell = Shell::new(state, Some(&ports));
    shell.update(|v, cx| v.open_invite(scope().origin, InviteToken::new("tok-2"), cx));
    shell.settle();
    // Signed out: the card names the server and offers a sign-in, and nothing loads.
    let names = shell.a11y_names().join("\n");
    assert!(names.contains("Sign in to accept"), "{names}");
    assert!(ports.0.lock().unwrap().calls.is_empty());
    shell.tap("mobile.sheet.invite.accept_btn");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::SignIn);

    // The sign-in returns to the invitation, which previews and accepts.
    shell.update(|v, _| {
        v.state
            .register_signed_in_account(scope(), "alice@example.com", "Cloud", 0.0)
    });
    shell.settle();
    assert_eq!(
        shell.read(|v| v.state.active_sheet),
        MobileSheet::InviteAccept
    );
    assert_eq!(ports.0.lock().unwrap().calls, ["preview tok-2"]);
    shell.tap("mobile.sheet.invite.accept_btn");
    let (result, joined) = shell.read(|v| {
        (
            v.state.collab.invite.as_ref().unwrap().result.clone(),
            v.state.workspace_store.iter().any(|w| {
                w.summary.id == "ws-invited" && w.scope.account_id == "alice" && w.summary.is_cloud
            }),
        )
    });
    assert_eq!(result, Some(InviteResult::Accepted));
    assert!(joined);
    // A preview without a name still reads as a sentence.
    let names = shell.a11y_names().join("\n");
    assert!(
        names.contains("You joined") && !names.contains("Joined ."),
        "{names}"
    );
}

#[test]
fn public_reader_fails_closed_on_broken_bytes_and_loads_the_last_link_opened() {
    // Bytes that do not decode show the error state, never an empty page.
    let shell = Shell::new(
        seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06"),
        None,
    );
    let mut broken = published_bundle();
    broken.doc_update_v1 = vec![0xFF, 0x01, 0x02];
    shell.update(|v, _| {
        v.set_public_reader(Box::new(Reader {
            doc: Some(broken),
            blob_reads: Default::default(),
            gate: None,
        }))
    });
    shell.update(|v, cx| v.open_public_doc(address(), cx));
    shell.settle();
    assert_eq!(
        shell.read(|v| v.public_doc_viewer().unwrap().phase.clone()),
        PublicReaderPhase::Unavailable { not_public: false }
    );

    // Link B opens while link A still loads: B loads once A returns, and A is dropped.
    let gate = Gate::default();
    shell.update(|v, _| {
        v.set_public_reader(Box::new(Reader {
            doc: Some(published_bundle()),
            blob_reads: Default::default(),
            gate: Some(("doc-a".into(), gate.clone())),
        }))
    });
    let link = |doc: &str| PublicDocAddress {
        doc_id: doc.into(),
        ..address()
    };
    shell.update(|v, cx| v.open_public_doc(link("doc-a"), cx));
    shell.update(|v, cx| v.open_public_doc(link("doc-b"), cx));
    shell.settle();
    assert_eq!(
        shell.read(|v| v.public_doc_viewer().unwrap().phase.clone()),
        PublicReaderPhase::Loading
    );
    gate.open();
    shell.settle();
    let (doc, ready) = shell.read(|v| {
        let viewer = v.public_doc_viewer().unwrap();
        (
            viewer.address.doc_id.clone(),
            matches!(viewer.phase, PublicReaderPhase::Ready { .. }),
        )
    });
    assert_eq!((doc.as_str(), ready), ("doc-b", true));
}

#[test]
fn two_accounts_save_separate_local_copies_of_the_same_workspace() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        capabilities: Some(capabilities(false, None, 4)),
        members: team(4),
        ..Default::default()
    })));
    let draft = |title: &str| affine_mobile::MobileDocRecord {
        id: format!("doc-{title}"),
        title: title.into(),
        body_preview: String::new(),
        tags: Vec::new(),
        updated_date_ms: Some(1_764_310_000_000),
        updated_at_ms: 1_764_310_000_000,
        is_favorite: false,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    };
    let mut state = cloud_state(3);
    state
        .active_workspace_mut()
        .docs_mut()
        .push(draft("Alice draft"));
    let bob = AccountScope {
        origin: scope().origin,
        user_id: "bob".into(),
    };
    state.register_signed_in_account(bob.clone(), "bob@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let mut other = WorkspaceData::empty(
        Scope::new("bob", bob.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Team Space".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    other.docs_mut().push(draft("Bob draft"));
    other.sync_status = WorkspaceSyncStatus::Syncing { pending_updates: 2 };
    state.workspace_store.push(other);
    let alice = state
        .workspace_store
        .iter()
        .position(|w| w.scope.account_id == "alice" && w.summary.id == WS)
        .unwrap();
    state.select_workspace(alice, 0.0);
    state.settle_animations(2_000.0);
    let shell = Shell::new(state, Some(&ports));

    for user in ["alice", "bob"] {
        shell.update(|v, _| {
            let idx = v
                .state
                .workspace_store
                .iter()
                .position(|w| w.scope.account_id == user && w.summary.id == WS)
                .unwrap();
            v.state.select_workspace(idx, 3_000.0);
        });
        shell.settle();
        shell.activate("mobile.sheet.ws.members_btn");
        shell.tap("mobile.sheet.members.leave_btn");
        shell.tap("mobile.sheet.members.leave.confirm");
        shell.tap("mobile.sheet.members.leave.save_local");
    }

    // The host stores two copies under different IDs, and the shell keeps both drafts.
    let stored = ports.0.lock().unwrap().local_copies.clone();
    assert_eq!(stored, [format!("{WS}-local"), format!("{WS}-local-2")]);
    let copies = shell.read(|v| {
        stored
            .iter()
            .map(|id| {
                let ws = v
                    .state
                    .workspace_store
                    .iter()
                    .find(|w| w.summary.id == *id && !w.summary.is_cloud)
                    .unwrap();
                ws.docs()
                    .iter()
                    .map(|d| d.title.clone())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    });
    assert!(copies[0].contains(&"Alice draft".to_string()), "{copies:?}");
    assert!(copies[1].contains(&"Bob draft".to_string()), "{copies:?}");
}

#[test]
fn public_reader_pages_long_documents_for_screen_readers() {
    let mut page = PageDocSession::new(DOC, 5).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Long read".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )
    .unwrap();
    for i in 1..=405 {
        page.add_block(
            &format!("p{i}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: if i == 405 {
                    "The last paragraph".into()
                } else {
                    format!("Paragraph {i}")
                },
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
    }
    let bundle = PublicDocBundle {
        address: address(),
        mode: PublicDocViewMode::Page,
        doc_update_v1: page.encode_update_v1().unwrap(),
        public_root_update_v1: None,
    };
    let shell = Shell::new(
        seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06"),
        None,
    );
    shell.update(|v, _| {
        v.set_public_reader(Box::new(Reader {
            doc: Some(bundle),
            blob_reads: Default::default(),
            gate: None,
        }))
    });
    shell.update(|v, cx| v.open_public_doc(address(), cx));
    shell.settle();
    let tree = |shell: &Shell| {
        shell.read(|v| {
            v.published_a11y_tree()
                .nodes
                .values()
                .map(|n| (n.role, n.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    let regions = |nodes: &[(AccessibilityRole, String)]| {
        nodes
            .iter()
            .filter(|(role, _)| *role == AccessibilityRole::Region)
            .count()
    };
    let buttons = |nodes: &[(AccessibilityRole, String)]| {
        let mut names: Vec<_> = nodes
            .iter()
            .filter(|(role, _)| {
                matches!(
                    role,
                    AccessibilityRole::Button | AccessibilityRole::TextField
                )
            })
            .map(|(_, name)| name.clone())
            .collect();
        names.sort();
        names
    };
    // Each window publishes at most 200 paragraphs and only navigation buttons.
    let first = tree(&shell);
    assert_eq!(regions(&first), 200);
    assert_eq!(buttons(&first), ["Back", "Next section"]);
    shell.activate("mobile.public_doc.next_section");
    let second = tree(&shell);
    assert_eq!(regions(&second), 200);
    assert_eq!(
        buttons(&second),
        ["Back", "Next section", "Previous section"]
    );
    shell.activate("mobile.public_doc.next_section");
    let last = tree(&shell);
    assert_eq!(regions(&last), 5);
    assert!(last.contains(&(AccessibilityRole::Region, "The last paragraph".into())));
    assert_eq!(buttons(&last), ["Back", "Previous section"]);
    let handled = shell.update(|v, cx| {
        v.perform_a11y_action(
            "mobile.public_doc.next_section",
            MobileA11yAction::Activate,
            cx,
        )
    });
    assert!(!handled, "the last window has no next section");
}

fn invite_preview() -> InvitePreview {
    InvitePreview {
        workspace_id: "ws-invited".into(),
        workspace_name: Some("Design".into()),
        inviter_name: None,
        email: None,
        status: None,
    }
}

fn add_bob_workspace(state: &mut MobileAppState) -> usize {
    let bob = AccountScope {
        user_id: "bob".into(),
        ..scope()
    };
    state.register_signed_in_account(bob.clone(), "bob@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let idx = state.workspace_store.len();
    state.workspace_store.push(WorkspaceData::empty(
        Scope::new(&bob.user_id, bob.origin.as_str(), WS),
        WorkspaceSummary {
            id: WS.into(),
            name: "Bob workspace".into(),
            doc_count: 0,
            is_cloud: true,
        },
        Locale::En,
    ));
    idx
}

#[test]
fn committed_invite_updates_its_account_after_sheet_close_or_account_change() {
    for change in ["close", "switch", "sign out"] {
        let gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            preview: Some(invite_preview()),
            accept: Some(Ok(MemberInviteStatus::Accepted)),
            accept_gate: Some(gate.clone()),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        let alice_idx = state.active_workspace_idx;
        let bob_idx = add_bob_workspace(&mut state);
        state.select_workspace(bob_idx, 0.0);
        state.select_workspace(alice_idx, 0.0);
        state.cloud.active_account = Some(scope());
        let shell = Shell::new(state, Some(&ports));
        shell.update(|v, cx| v.open_invite(scope().origin, InviteToken::new("tok"), cx));
        shell.activate("mobile.sheet.invite.accept_btn");
        assert_eq!(ports.0.lock().unwrap().accepted_scopes, [scope()]);
        shell.update(|v, _| {
            v.state.close_sheet(500.0);
            if change == "sign out" {
                v.state.request_sign_out(&scope(), 0, 500.0);
            } else if change == "switch" {
                v.state.select_workspace(bob_idx, 500.0);
                v.state.cloud.active_account = Some(AccountScope {
                    user_id: "bob".into(),
                    ..scope()
                });
            }
        });
        gate.open();
        shell.settle();
        shell.read(|v| {
            assert_eq!(v.state.active_sheet, MobileSheet::None);
            let accounts: Vec<_> = v
                .state
                .workspace_store
                .iter()
                .filter(|ws| ws.summary.id == "ws-invited")
                .map(|ws| ws.scope.account_id.as_str())
                .collect();
            if change == "sign out" {
                assert!(accounts.is_empty());
            } else {
                assert_eq!(accounts, ["alice"]);
            }
        });
    }
}

#[test]
fn invite_confirmation_remains_read_only_after_transient_reads_and_sheet_reopen() {
    for reason in [
        InviteConfirmationReason::RateLimited,
        InviteConfirmationReason::TransientNetwork,
    ] {
        let ports = Ports(Arc::new(Mutex::new(Server {
            preview: Some(invite_preview()),
            accept: Some(Ok(MemberInviteStatus::Accepted)),
            pending_reason: Some(reason),
            confirmation_results: VecDeque::from([
                Err(RemoteError::TransientNetwork),
                Ok(AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-invited".into(),
                }),
            ]),
            ..Default::default()
        })));
        let shell = Shell::new(cloud_state(0), Some(&ports));
        shell.update(|v, cx| v.open_invite(scope().origin, InviteToken::new("tok"), cx));
        shell.activate("mobile.sheet.invite.accept_btn");
        shell.read(|v| {
            assert!(matches!(
                &v.state.collab.invite.as_ref().unwrap().result,
                Some(InviteResult::PendingConfirmation { scope: owner, workspace_id })
                    if owner == &scope() && workspace_id == "ws-invited"
            ))
        });
        shell.update(|v, cx| {
            v.state.close_sheet(500.0);
            v.open_invite(scope().origin, InviteToken::new("tok"), cx);
        });
        shell.activate("mobile.sheet.invite.accept_btn");
        shell.activate("mobile.sheet.invite.accept_btn");
        shell.read(|v| {
            assert_eq!(
                v.state.collab.invite.as_ref().unwrap().result,
                Some(InviteResult::Accepted)
            );
            assert!(
                v.state
                    .workspace_store
                    .iter()
                    .any(|ws| { ws.summary.id == "ws-invited" && ws.scope.account_id == "alice" })
            );
        });
        let server = ports.0.lock().unwrap();
        assert_eq!(server.accepted_scopes, [scope()]);
        assert_eq!(
            server
                .calls
                .iter()
                .filter(|call| call.starts_with("confirm "))
                .collect::<Vec<_>>(),
            ["confirm alice ws-invited"; 2]
        );
    }
}

#[test]
fn committed_leave_keeps_the_other_accounts_workspace_and_new_sheet() {
    for change in ["close", "switch", "sign out"] {
        let gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            capabilities: Some(capabilities(false, None, 4)),
            members: team(4),
            leave_gate: Some(gate.clone()),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        let alice_idx = state.active_workspace_idx;
        let bob_idx = add_bob_workspace(&mut state);
        state.select_workspace(bob_idx, 0.0);
        state.select_workspace(alice_idx, 0.0);
        state.cloud.active_account = Some(scope());
        let shell = Shell::new(state, Some(&ports));
        shell.activate("mobile.sheet.ws.members_btn");
        shell.activate("mobile.sheet.members.leave_btn");
        shell.activate("mobile.sheet.members.leave.confirm");
        shell.update(|v, _| {
            v.state.close_sheet(500.0);
            if change == "switch" {
                v.state.select_workspace(bob_idx, 500.0);
                v.state.cloud.active_account = Some(AccountScope {
                    user_id: "bob".into(),
                    ..scope()
                });
                v.state
                    .open_sheet_from(MobileSheet::WorkspaceSelector, None, 500.0);
            } else if change == "sign out" {
                v.state.request_sign_out(&scope(), 0, 500.0);
            }
        });
        gate.open();
        shell.settle();
        shell.read(|v| {
            let accounts: Vec<_> = v
                .state
                .workspace_store
                .iter()
                .filter(|ws| ws.summary.id == WS)
                .map(|ws| ws.scope.account_id.as_str())
                .collect();
            assert_eq!(accounts, ["bob"]);
            if change == "switch" {
                assert_eq!(v.state.active_workspace().scope.account_id, "bob");
                assert_eq!(v.state.active_sheet, MobileSheet::WorkspaceSelector);
            } else {
                assert_eq!(v.state.active_sheet, MobileSheet::None);
            }
        });
        assert_eq!(
            ports
                .0
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|c| c.starts_with("leave "))
                .count(),
            1
        );
    }
}

#[test]
fn member_actions_recheck_actor_and_target_permissions_before_mutation() {
    let ports = Ports(Arc::new(Mutex::new(Server {
        capabilities: Some(capabilities(false, None, 4)),
        members: vec![
            member("alice", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
            member("owner", WorkspaceRole::Owner, MemberInviteStatus::Accepted),
            member("bob", WorkspaceRole::Admin, MemberInviteStatus::Accepted),
            member(
                "pending",
                WorkspaceRole::Collaborator,
                MemberInviteStatus::Pending,
            ),
        ],
        ..Default::default()
    })));
    let shell = Shell::new(cloud_state(0), Some(&ports));
    shell.activate("mobile.sheet.ws.members_btn");
    for idx in 0..4 {
        for action in [
            "approve",
            "make_admin",
            "make_collaborator",
            "transfer_owner",
        ] {
            let id = format!("mobile.sheet.members.member.{idx}.{action}");
            shell.update(|v, cx| {
                v.perform_a11y_action(&id, MobileA11yAction::Activate, cx);
            });
        }
        if idx != 3 {
            let id = format!("mobile.sheet.members.member.{idx}.remove");
            for _ in 0..2 {
                shell.update(|v, cx| {
                    v.perform_a11y_action(&id, MobileA11yAction::Activate, cx);
                });
            }
        }
    }
    let mutations = |calls: &[String]| {
        calls
            .iter()
            .filter(|c| {
                ["approve ", "role ", "transfer ", "remove "]
                    .iter()
                    .any(|prefix| c.starts_with(prefix))
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(mutations(&ports.0.lock().unwrap().calls).is_empty());
    for _ in 0..2 {
        shell.activate("mobile.sheet.members.member.3.remove");
    }
    assert_eq!(
        mutations(&ports.0.lock().unwrap().calls),
        ["remove pending"]
    );
}

#[test]
fn terminal_invite_confirmation_errors_close_the_retry_and_clear_its_receipt() {
    for (error, expected) in [
        (
            RemoteError::InvalidOrExpiredInvite,
            InviteResult::ExpiredOrRevoked,
        ),
        (
            RemoteError::InviteAccountMismatch,
            InviteResult::OtherAccount,
        ),
        (RemoteError::AlreadyMember, InviteResult::AlreadyMember),
        (
            RemoteError::SeatLimitExceeded,
            InviteResult::SeatLimitReached,
        ),
    ] {
        let ports = Ports(Arc::new(Mutex::new(Server {
            preview: Some(invite_preview()),
            accept: Some(Ok(MemberInviteStatus::Accepted)),
            pending_reason: Some(InviteConfirmationReason::TransientNetwork),
            confirmation_results: VecDeque::from([Err(error)]),
            ..Default::default()
        })));
        let shell = Shell::new(cloud_state(0), Some(&ports));
        shell.update(|v, cx| v.open_invite(scope().origin, InviteToken::new("tok"), cx));
        shell.activate("mobile.sheet.invite.accept_btn");
        shell.activate("mobile.sheet.invite.accept_btn");
        shell.read(|v| {
            let result = v.state.collab.invite.as_ref().unwrap().result.as_ref();
            assert_eq!(result, Some(&expected));
            assert!(result.is_some_and(InviteResult::is_final));
        });
        shell.update(|v, cx| {
            v.state.close_sheet(500.0);
            v.open_invite(scope().origin, InviteToken::new("tok"), cx);
        });
        shell.read(|v| assert!(v.state.collab.invite.as_ref().unwrap().result.is_none()));
        shell.activate("mobile.sheet.invite.accept_btn");
        let server = ports.0.lock().unwrap();
        assert_eq!(server.accepted_scopes, [scope(), scope()]);
        assert_eq!(
            server
                .calls
                .iter()
                .filter(|call| call.starts_with("confirm "))
                .count(),
            1
        );
    }
}

#[test]
fn leaving_one_account_resumes_the_new_members_share_and_history_sheets() {
    for (trigger, sheet) in [
        ("mobile.sheet.ws.members_btn", MobileSheet::Members),
        ("mobile.sheet.doc_action.share", MobileSheet::Share),
        ("mobile.sheet.doc_action.history", MobileSheet::History),
    ] {
        let gate = Gate::default();
        let ports = Ports(Arc::new(Mutex::new(Server {
            capabilities: Some(capabilities(false, None, 4)),
            members: team(4),
            leave_gate: Some(gate.clone()),
            share: Some(DocShareState {
                doc_id: DOC.into(),
                public: false,
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: false,
            }),
            ..Default::default()
        })));
        let mut state = cloud_state(0);
        let bob_idx = add_bob_workspace(&mut state);
        state.cloud.active_account = Some(scope());
        let shell = Shell::new(state, Some(&ports));
        shell.activate("mobile.sheet.ws.members_btn");
        shell.activate("mobile.sheet.members.leave_btn");
        shell.activate("mobile.sheet.members.leave.confirm");
        shell.update(|v, _| {
            v.state.select_workspace(bob_idx, 500.0);
            v.state.cloud.active_account = Some(AccountScope {
                user_id: "bob".into(),
                ..scope()
            });
            if sheet != MobileSheet::Members {
                open_page(&mut v.state);
            }
        });
        shell.activate(trigger);
        let loaded = |v: &MobileShellView| {
            assert_eq!(v.state.active_sheet, sheet);
            let (owner, loaded) = match sheet {
                MobileSheet::Members => {
                    let panel = v.state.collab.members.as_ref().unwrap();
                    (
                        &panel.scope,
                        panel.capabilities.is_some() && panel.members.len() == 4,
                    )
                }
                MobileSheet::Share => {
                    let panel = v.state.collab.share.as_ref().unwrap();
                    (
                        &panel.scope,
                        panel
                            .share
                            .as_ref()
                            .is_some_and(|value| value.doc_id == DOC),
                    )
                }
                MobileSheet::History => {
                    let panel = v.state.collab.history.as_ref().unwrap();
                    (&panel.scope, panel.loaded)
                }
                _ => unreachable!(),
            };
            assert_eq!(owner.user_id, "bob");
            loaded
        };
        assert!(!shell.read(loaded));
        gate.open();
        shell.settle();
        assert!(shell.read(loaded));
    }
}
