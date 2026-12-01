use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    future::poll_fn,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    AccountAccess, HostKind, WorkspaceSession,
    remote::{
        DocPublicationPort, DocShareState, InviteLinkInfo, InviteLinkTtl, InviteOutcome,
        InvitePreview, InviteToken, MemberInviteStatus, MemberPage, MemberQuery, MemberUserId,
        PublicDocSummary, PublicDocViewMode, RemoteError, RemoteFuture, WorkspaceCapabilities,
        WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_store::AccountScope;
use ui::Context;
use ui_tokens::ThemeMode;

use super::{CloudBinding, DesktopCollabPorts, DocFactsPorts, collab::MemberConfirm};
use crate::{
    DesktopAppState, DesktopShellView, WorkspaceKind, editor_host::tests::open_test_shell,
};

/// The server of the test: its answers wait while `held` is set.
#[derive(Default)]
struct Server {
    held: Cell<bool>,
    wakers: RefCell<Vec<Waker>>,
    member_pages: Cell<u32>,
    lists: Cell<u32>,
    /// The number of list reads that fail before one succeeds.
    failing_lists: Cell<u32>,
    failing_member_page: Cell<Option<u32>>,
    /// The first answers name a stale published document and a stale member.
    stale_first: Cell<bool>,
    panel_fixture: bool,
    filter_fixture: bool,
    filter_queries: RefCell<Vec<(AccountScope, String, MemberQuery)>>,
    /// The requests in the order they reached the server.
    log: RefCell<Vec<String>>,
}

impl Server {
    fn answer(self: &Rc<Self>) -> impl Future<Output = ()> + use<> {
        let server = Rc::clone(self);
        poll_fn(move |cx| {
            if server.held.get() {
                server.wakers.borrow_mut().push(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
    }

    fn note(&self, request: String) {
        self.log.borrow_mut().push(request);
    }

    fn release(&self) {
        self.held.set(false);
        self.wakers.borrow_mut().drain(..).for_each(Waker::wake);
    }
}

/// Lists the members of `remote-a` (two with names, one pending) or `remote-b` in pages of one.
struct Members(Rc<Server>);

impl WorkspaceMembersPort for Members {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        Box::pin(async {
            Ok(WorkspaceCapabilities {
                users_read: true,
                users_manage: true,
                administrators_manage: true,
                transfer_owner: true,
                is_owner: true,
                is_admin: true,
                seat_limit: None,
                member_count: 3,
                is_team: false,
                is_selfhosted: false,
            })
        })
    }
    fn list_members<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let server = &self.0;
        server.member_pages.set(server.member_pages.get() + 1);
        server.note(format!("members:{}", query.skip));
        let filter_page = query.take == 8;
        if filter_page {
            server.filter_queries.borrow_mut().push((
                scope.clone(),
                workspace_id.to_owned(),
                query.clone(),
            ));
        }
        let stale = server.stale_first.get() && server.member_pages.get() == 1;
        let member = |user_id: Option<&str>, name: Option<&str>, email: &str| WorkspaceMember {
            user_id: user_id.map(Into::into),
            email: Some(email.into()),
            name: name.map(Into::into),
            avatar_url: None,
            role: WorkspaceRole::Collaborator,
            status: MemberInviteStatus::Accepted,
            created_at_ms: None,
            has_password: None,
        };
        let mut members = if stale {
            vec![member(Some("ghost"), Some("Ghost"), "ghost@example.com")]
        } else if workspace_id == "remote-a" {
            vec![
                member(Some("lin"), Some("Lin Chen"), "lin@example.com"),
                member(Some("mei"), Some(" "), "mei@example.com"),
                if server.filter_fixture {
                    member(Some("lin-work"), Some("Lin Chen"), "alias@example.com")
                } else if server.panel_fixture {
                    member(Some("bert"), Some("Bert"), "bert@example.com")
                } else {
                    member(None, Some("Pending"), "pending@example.com")
                },
            ]
        } else {
            vec![member(Some("bert"), Some("Bert"), "bert@example.com")]
        };
        if let Some(query) = &query.query {
            let query = query.to_lowercase();
            members.retain(|member| {
                [member.name.as_deref(), member.email.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&query))
            });
        }
        let (skip, total) = (query.skip as usize, members.len());
        let take = if filter_page { query.take as usize } else { 1 };
        let failed = server.failing_member_page.get() == Some(query.skip);
        if failed {
            server.failing_member_page.set(None);
        }
        let answer = server.answer();
        Box::pin(async move {
            answer.await;
            if failed {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(MemberPage {
                members: members.into_iter().skip(skip).take(take).collect(),
                total_count: total as u32,
                has_more: skip + take < total,
            })
        })
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        Box::pin(async {
            Ok(InvitePreview {
                workspace_id: "remote-b".into(),
                workspace_name: Some("Team".into()),
                inviter_name: Some("Lin Chen".into()),
                email: None,
                status: None,
            })
        })
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.0.note(format!("revoke:{}", user_id.0));
        Box::pin(async { Ok(()) })
    }
    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}

/// Publishes `doc-a` in `remote-a` and `doc-b` in `remote-b`.
struct Publication(Rc<Server>);

impl DocPublicationPort for Publication {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        Box::pin(async move {
            Ok(DocShareState {
                doc_id: doc_id.into(),
                public: doc_id == "doc-a",
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }
    fn publish_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        self.0.note(format!("publish:{doc_id}:{mode:?}"));
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
                public: true,
                mode,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }
    fn revoke_public_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        self.0.note(format!("unpublish:{doc_id}"));
        Box::pin(async move {
            Ok(DocShareState {
                doc_id: doc_id.into(),
                public: false,
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: true,
            })
        })
    }
    fn list_public_docs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        let server = &self.0;
        server.lists.set(server.lists.get() + 1);
        server.note("list".into());
        let stale = server.stale_first.get() && server.lists.get() == 1;
        let failing = server.failing_lists.get();
        server.failing_lists.set(failing.saturating_sub(1));
        let doc_id = if stale {
            "doc-stale"
        } else if workspace_id == "remote-a" {
            "doc-a"
        } else {
            "doc-b"
        };
        let answer = server.answer();
        Box::pin(async move {
            answer.await;
            if failing > 0 {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(vec![PublicDocSummary {
                doc_id: doc_id.into(),
                mode: PublicDocViewMode::Page,
                updated_at_ms: None,
            }])
        })
    }
}

/// A shell with two cloud workspaces of one account, `remote-a` and `remote-b`.
struct Shell {
    server: Rc<Server>,
    foreground: Rc<Server>,
    platform: Rc<ui::HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: ui::WindowHandle<DesktopShellView>,
    _window: ui::HeadlessWindow,
    shell_ids: [String; 2],
}

fn scope() -> AccountScope {
    AccountScope {
        origin: "https://example.com".parse().unwrap(),
        user_id: "lin".into(),
    }
}

fn shared(ids: &[&str]) -> Option<BTreeSet<String>> {
    Some(ids.iter().map(|id| (*id).to_owned()).collect())
}

impl Shell {
    /// Attach the ports while `held` keeps the first answers back.
    fn open(server: Server, held: bool) -> Self {
        Self::open_with_ports(server, held, true)
    }

    fn open_with_ports(server: Server, held: bool, attach_foreground: bool) -> Self {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        for workspace in &mut state.store.workspaces[..2] {
            workspace.kind = WorkspaceKind::Cloud;
        }
        let shell_ids = [0, 1].map(|index| state.store.workspaces[index].id.clone());
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let server = Rc::new(server);
        server.held.set(held);
        let shell = Self {
            server: Rc::clone(&server),
            foreground: Rc::new(Server {
                panel_fixture: true,
                ..Default::default()
            }),
            platform,
            app,
            handle,
            _window: window,
            shell_ids,
        };
        shell.update(|view, cx| {
            view.cloud.access.insert(scope(), AccountAccess::Active);
            shell.bind(view, 0);
            if attach_foreground {
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        members: Some(Box::new(Members(Rc::clone(&shell.foreground)))),
                        publication: Some(Box::new(Publication(Rc::clone(&shell.foreground)))),
                        ..Default::default()
                    },
                    cx,
                );
            }
            view.attach_doc_facts_ports(
                DocFactsPorts {
                    members: Some(Box::new(Members(Rc::clone(&server)))),
                    publication: Some(Box::new(Publication(Rc::clone(&server)))),
                },
                cx,
            );
        });
        shell
    }

    /// Show the cloud workspace `remote-a` (0) or `remote-b` (1).
    fn bind(&self, view: &mut DesktopShellView, index: usize) {
        let shell_id = self.shell_ids[index].clone();
        let session = WorkspaceSession::new(&shell_id, "lin", 1, HostKind::Native, "", "", 1);
        view.state.store.switch_workspace(index);
        view.cloud.binding = Some(CloudBinding {
            scope: scope(),
            remote_id: ["remote-a", "remote-b"][index].into(),
            shell_id,
            session: Arc::new(Mutex::new(session.unwrap())),
            editor_updates: Default::default(),
            doc_id: None,
            collaborators: Vec::new(),
        });
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        let output = (self.app).update(|cx| self.handle.update(cx, |view, _, cx| f(view, cx)));
        self.platform.run_until_parked();
        output.unwrap()
    }

    /// Let the held answers go and run until the reads end.
    fn release(&self) {
        self.server.release();
        self.platform.run_until_parked();
    }

    fn reads(&self) -> (u32, u32) {
        (self.server.member_pages.get(), self.server.lists.get())
    }
}

#[test]
fn document_facts_ports_alone_read_published_docs_and_members_once_per_sign_in() {
    let shell = Shell::open_with_ports(Server::default(), true, false);
    assert_eq!(shell.reads(), (1, 1));
    shell.update(|view, _| {
        assert!(!view.collab.share.is_busy() && !view.collab.members.is_busy());
        assert_eq!(view.state.store.shared_doc_ids(), None);
    });
    shell.release();
    shell.update(|view, _| {
        let store = &view.state.store;
        assert_eq!(store.shared_doc_ids(), shared(&["doc-a"]));
        assert_eq!(store.member_display_name("lin"), Some("Lin Chen"));
        assert_eq!(store.member_display_name("mei"), Some("mei@example.com"));
    });
    assert_eq!(shell.reads(), (3, 1));

    // Another frame reads nothing again.
    shell.update(|_, cx| cx.notify());
    assert_eq!(shell.reads(), (3, 1));

    // A new sign-in reads the facts again.
    shell.update(|view, cx| {
        view.cloud.session_epochs.insert(scope(), 1);
        cx.notify();
    });
    assert_eq!(shell.reads(), (6, 2));
    shell.update(|view, _| {
        assert_eq!(view.state.store.shared_doc_ids(), shared(&["doc-a"]));
    });
    // A manual sync reset reads them again too.
    shell.update(|view, cx| {
        view.cloud.doc_facts.forget_reads();
        view.sync_cloud_doc_facts(cx);
    });
    assert_eq!(shell.reads(), (9, 3));
    shell.update(|view, cx| {
        view.cloud.binding = None;
        cx.notify();
    });
    assert_eq!(shell.reads(), (9, 3));
}

#[test]
fn activating_shared_filter_rule_refreshes_published_docs_without_refetching_members() {
    use affine_store::workspace_db::{CollectionFilter, WorkspaceCollection};

    use crate::DesktopRoute;

    let server = Server::default();
    server.stale_first.set(true);
    let shell = Shell::open_with_ports(server, true, false);
    shell.release();
    shell.update(|view, _| {
        assert_eq!(view.state.store.shared_doc_ids(), shared(&["doc-stale"]));
    });
    let initial_members = shell.reads().0;
    assert_eq!(shell.reads().1, 1);

    // Normal redraws do not trigger extra publication or member requests.
    shell.update(|_, cx| cx.notify());
    assert_eq!(shell.reads(), (initial_members, 1));

    // Activating a collection with a `shared` rule refreshes only the published docs once.
    shell.update(|view, cx| {
        let col_id = view
            .state
            .store
            .create_collection_returning_id("Shared")
            .expect("created collection");
        assert!(view.state.store.update_collection(WorkspaceCollection {
            id: col_id.clone(),
            name: "Shared".into(),
            allow_list: Vec::new(),
            filters: vec![CollectionFilter {
                kind: "system".into(),
                key: "shared".into(),
                method: "is".into(),
                value: Some("true".into()),
            }],
        }));
        view.state
            .navigate_active_pane(DesktopRoute::Collection(col_id));
        cx.notify();
    });
    shell.release();
    shell.update(|view, _| {
        assert_eq!(view.state.store.shared_doc_ids(), shared(&["doc-a"]));
    });
    assert_eq!(shell.reads(), (initial_members, 2));

    // Subsequent redraws while the `shared` rule stays active do not re-fetch.
    shell.update(|_, cx| cx.notify());
    assert_eq!(shell.reads(), (initial_members, 2));
}

#[test]
fn a_late_answer_for_another_workspace_never_reaches_the_active_one() {
    let shell = Shell::open(Server::default(), true);
    shell.update(|view, cx| {
        shell.bind(view, 1);
        cx.notify();
    });
    shell.release();
    shell.update(|view, _| {
        let store = &view.state.store;
        assert_eq!(store.active_workspace().id, shell.shell_ids[1]);
        assert_eq!(store.shared_doc_ids(), shared(&["doc-b"]));
        assert_eq!(store.member_display_name("bert"), Some("Bert"));
        assert_eq!(store.member_display_name("lin"), None);
    });
    // The first answers for `remote-a` came first and dropped, and `remote-b` read right after.
    assert_eq!(shell.reads(), (2, 2));
}

#[test]
fn an_invite_preview_loads_in_a_local_workspace_while_both_facts_reads_wait() {
    let shell = Shell::open(Server::default(), true);
    assert_eq!(shell.reads(), (1, 1));
    shell.update(|view, cx| {
        let local = view.state.store.append_local_workspace("Local".into());
        view.state.switch_workspace(local);
        view.cloud.binding = None;
        assert_eq!(
            view.state.store.active_workspace().kind,
            WorkspaceKind::Local
        );
        view.open_invite(scope().origin, InviteToken::new("invite"), cx);
    });
    shell.update(|view, _| {
        let invite = view.collab.invite.as_ref().unwrap();
        assert!(!invite.loading);
        assert!(view.collab.pending_invite_preview.is_none());
        let preview = invite.preview.as_ref().unwrap();
        assert_eq!(preview.workspace_name.as_deref(), Some("Team"));
    });
    assert_eq!(shell.reads(), (1, 1));
    shell.release();
}

#[test]
fn a_failed_read_retries_on_the_same_workspace_a_minute_later() {
    let server = Server::default();
    server.failing_lists.set(1);
    let shell = Shell::open(server, false);
    shell.update(|view, _| assert_eq!(view.state.store.shared_doc_ids(), None));
    assert_eq!(shell.reads().1, 1);
    // Another frame waits for the retry instead of sending again.
    shell.update(|_, cx| cx.notify());
    assert_eq!(shell.reads().1, 1);
    shell.platform.advance_clock(Duration::from_secs(60));
    shell.platform.run_until_parked();
    assert_eq!(shell.reads().1, 2);
    shell.update(|view, _| {
        assert_eq!(view.state.store.shared_doc_ids(), shared(&["doc-a"]));
    });
}

#[test]
fn member_reads_keep_earlier_pages_after_a_failure_and_retry_after_a_minute() {
    let server = Server::default();
    server.failing_member_page.set(Some(1));
    let shell = Shell::open(server, false);
    shell.update(|view, _| {
        assert_eq!(
            view.state.store.member_display_name("lin"),
            Some("Lin Chen")
        );
        assert_eq!(view.state.store.member_display_name("mei"), None);
    });
    assert_eq!(shell.reads(), (2, 1));
    shell.platform.advance_clock(Duration::from_secs(59));
    shell.platform.run_until_parked();
    assert_eq!(shell.reads(), (2, 1));
    shell.platform.advance_clock(Duration::from_secs(1));
    shell.platform.run_until_parked();
    shell.update(|view, _| {
        assert_eq!(
            view.state.store.member_display_name("mei"),
            Some("mei@example.com")
        );
    });
    assert_eq!(shell.reads(), (5, 1));
}

#[test]
fn member_confirmation_runs_while_both_facts_reads_wait_and_keeps_its_target() {
    let shell = Shell::open(Server::default(), true);
    assert_eq!(shell.reads(), (1, 1));
    shell.update(|view, cx| view.load_workspace_members(true, cx));
    shell.update(|view, cx| view.load_workspace_members(false, cx));
    shell.update(|view, cx| view.load_workspace_members(false, cx));
    shell.update(|view, cx| {
        // The owner can remove these collaborators. The account that makes the request is Lin.
        assert!(
            view.collab
                .members
                .members
                .iter()
                .any(|member| { member.user_id.as_deref() == Some("bert") })
        );
        view.request_revoke_member("bert".into(), "Bert".into(), cx);
        view.confirm_member_action(cx);
        assert!(view.collab.members.is_busy());
    });
    let revocations = || {
        shell
            .foreground
            .log
            .borrow()
            .iter()
            .filter(|entry| entry.starts_with("revoke:"))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(revocations(), ["revoke:bert"]);
    assert_eq!(shell.reads(), (1, 1));
    shell.update(|view, cx| view.load_workspace_members(false, cx));
    shell.update(|view, cx| view.load_workspace_members(false, cx));
    shell.update(|view, cx| {
        view.request_revoke_member("bert".into(), "Bert".into(), cx);
        assert!(view.collab.members.confirm.is_some());
        view.cancel_member_confirm(cx);
        view.request_revoke_member("mei".into(), "Mei".into(), cx);
        assert!(matches!(
            &view.collab.members.confirm,
            Some(MemberConfirm::RevokeMember { user_id, .. }) if user_id == "mei"
        ));
    });
    shell.release();
    shell.update(|view, _| {
        assert!(matches!(
            &view.collab.members.confirm,
            Some(MemberConfirm::RevokeMember { user_id, .. }) if user_id == "mei"
        ));
    });
    assert_eq!(revocations(), ["revoke:bert"]);
}

#[test]
fn publication_actions_apply_during_both_facts_reads_and_survive_an_old_list() {
    for switch_doc in [false, true] {
        let shell = Shell::open(Server::default(), false);
        assert_eq!(shell.reads(), (3, 1));
        shell.server.held.set(true);
        shell.update(|view, cx| assert!(view.reset_active_workspace_sync(cx)));
        assert_eq!(shell.reads(), (4, 2));
        shell.update(|view, cx| view.load_doc_share_state("doc-b", cx));
        shell.update(|view, cx| {
            assert!(view.toggle_doc_publication_in_mode(Some(PublicDocViewMode::Page), cx));
        });
        shell.update(|view, cx| {
            assert_eq!(
                view.state.store.shared_doc_ids(),
                shared(&["doc-a", "doc-b"])
            );
            assert!(view.set_doc_publication_mode(PublicDocViewMode::Edgeless, cx));
        });
        shell.update(|view, cx| {
            let state = view.collab.share.state.as_ref().unwrap();
            assert_eq!(state.mode, PublicDocViewMode::Edgeless);
            assert_eq!(
                view.state.store.shared_doc_ids(),
                shared(&["doc-a", "doc-b"])
            );
            if switch_doc {
                view.load_doc_share_state("doc-a", cx);
            }
        });
        assert_eq!(shell.reads(), (4, 2));
        assert_eq!(
            *shell.foreground.log.borrow(),
            ["publish:doc-b:Page", "publish:doc-b:Edgeless"],
        );
        shell.release();
        shell.update(|view, _| {
            assert_eq!(
                view.state.store.shared_doc_ids(),
                shared(&["doc-a", "doc-b"])
            );
        });
    }
}

#[test]
fn the_first_list_keeps_a_publication_change_after_the_menu_switches_documents() {
    let shell = Shell::open(Server::default(), true);
    assert_eq!(shell.reads(), (1, 1));
    shell.update(|view, cx| view.load_doc_share_state("doc-a", cx));
    shell.update(|view, cx| assert!(view.toggle_doc_publication(cx)));
    shell.update(|view, cx| {
        assert_eq!(*shell.foreground.log.borrow(), ["unpublish:doc-a"]);
        assert!(!view.collab.share.state.as_ref().unwrap().public);
        view.load_doc_share_state("doc-b", cx);
    });
    shell.release();
    shell.update(|view, _| {
        assert_eq!(view.state.store.shared_doc_ids(), shared(&[]));
    });
}

#[test]
fn a_sync_reset_during_the_reads_drops_their_answers_and_reads_again() {
    let server = Server::default();
    server.stale_first.set(true);
    let shell = Shell::open(server, true);
    shell.update(|view, cx| assert!(view.reset_active_workspace_sync(cx)));
    shell.release();
    shell.update(|view, _| {
        let store = &view.state.store;
        assert_eq!(store.shared_doc_ids(), shared(&["doc-a"]));
        assert_eq!(store.member_display_name("ghost"), None);
        assert_eq!(store.member_display_name("lin"), Some("Lin Chen"));
    });
    assert_eq!(shell.reads(), (4, 2));
}

#[cfg(test)]
mod filter_picker {
    use super::{AccountAccess, Duration, MemberQuery, Server, Shell, scope};

    #[test]
    fn search_debounces_the_latest_term_and_keeps_distinct_member_ids() {
        let shell = Shell::open_with_ports(
            Server {
                filter_fixture: true,
                ..Server::default()
            },
            false,
            false,
        );
        let owner = ui::EntityId::from(1);
        assert!(shell.server.filter_queries.borrow().is_empty());
        shell.update(|view, cx| view.request_filter_members(owner, "", false, cx));
        shell.update(|view, _| {
            let (result, loading) = view.filter_members(owner);
            assert!(!loading);
            let members = result.unwrap();
            assert_eq!(members.len(), 3);
            assert_eq!(members[0].user_id.as_deref(), Some("lin"));
            assert_eq!(members[2].user_id.as_deref(), Some("lin-work"));
            assert_eq!(members[0].name, members[2].name);
        });
        assert_eq!(
            shell.server.filter_queries.borrow()[0].2,
            MemberQuery {
                skip: 0,
                take: 8,
                query: None,
            }
        );

        shell.server.held.set(true);
        shell.update(|view, cx| view.request_filter_members(owner, "Lin", true, cx));
        shell.platform.advance_clock(Duration::from_millis(300));
        shell.platform.run_until_parked();
        assert_eq!(shell.server.filter_queries.borrow().len(), 2);
        shell.update(|view, cx| {
            view.request_filter_members(owner, "discarded", true, cx);
            view.request_filter_members(owner, "ALIAS@example.com", true, cx);
        });
        shell.platform.advance_clock(Duration::from_millis(299));
        shell.platform.run_until_parked();
        assert_eq!(shell.server.filter_queries.borrow().len(), 2);
        shell.platform.advance_clock(Duration::from_millis(1));
        shell.platform.run_until_parked();
        {
            let queries = shell.server.filter_queries.borrow();
            assert_eq!(
                queries.len(),
                3,
                "latest term starts while the old answer is held"
            );
            assert_eq!(
                queries[2].2,
                MemberQuery {
                    skip: 0,
                    take: 8,
                    query: Some("ALIAS@example.com".into()),
                }
            );
        }
        shell.release();
        shell.update(|view, _| {
            let (result, loading) = view.filter_members(owner);
            assert!(!loading);
            let members = result.unwrap();
            assert_eq!(members.len(), 1);
            assert_eq!(members[0].user_id.as_deref(), Some("lin-work"));
            assert_eq!(
                view.state.store.member_display_name("lin"),
                Some("Lin Chen")
            );
        });
    }

    #[test]
    fn failed_search_keeps_labels_but_a_successful_empty_page_is_authoritative() {
        let shell = Shell::open_with_ports(Server::default(), false, false);
        let owner = ui::EntityId::from(1);
        shell.server.failing_member_page.set(Some(0));
        shell.update(|view, cx| view.request_filter_members(owner, "", false, cx));
        assert_eq!(shell.reads(), (4, 1));
        shell.update(|view, cx| {
            assert_eq!(
                view.state.store.member_display_name("lin"),
                Some("Lin Chen")
            );
            assert_eq!(view.filter_members(owner), (None, false));
            view.request_filter_members(owner, "no match", false, cx);
        });
        shell.update(|view, _| {
            let (result, loading) = view.filter_members(owner);
            assert!(!loading);
            assert!(result.unwrap().is_empty());
            assert_eq!(
                view.state.store.member_display_name("lin"),
                Some("Lin Chen")
            );
        });
    }

    #[test]
    fn switching_accounts_while_the_picker_holds_the_port_runs_the_new_workspace_query() {
        let shell = Shell::open_with_ports(Server::default(), false, false);
        let owner_a = ui::EntityId::from(1);
        let owner_b = ui::EntityId::from(2);
        let mut account_b = scope();
        account_b.user_id = "bert".into();
        shell.server.held.set(true);
        shell.update(|view, cx| view.request_filter_members(owner_a, "", false, cx));
        assert_eq!(shell.server.filter_queries.borrow().len(), 1);
        shell.update(|view, cx| {
            shell.bind(view, 1);
            view.cloud.binding.as_mut().unwrap().scope = account_b.clone();
            view.cloud
                .access
                .insert(account_b.clone(), AccountAccess::Active);
            view.sync_cloud_doc_facts(cx);
            view.request_filter_members(owner_b, "Bert", false, cx);
        });
        {
            let queries = shell.server.filter_queries.borrow();
            assert_eq!(queries.len(), 2, "B starts while A's answer is held");
            assert_eq!(queries[1].0, account_b);
            assert_eq!(queries[1].1, "remote-b");
            assert_eq!(queries[1].2.query.as_deref(), Some("Bert"));
        }
        shell.release();
        shell.update(|view, _| {
            assert_eq!(view.filter_members(owner_a), (None, false));
            let (result, loading) = view.filter_members(owner_b);
            assert!(!loading);
            let members = result.unwrap();
            assert_eq!(members.len(), 1);
            assert_eq!(members[0].user_id.as_deref(), Some("bert"));
            assert_eq!(view.state.store.member_display_name("lin"), None);
        });
    }
}
