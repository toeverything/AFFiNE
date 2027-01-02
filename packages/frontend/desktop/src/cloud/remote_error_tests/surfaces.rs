//! v2 regression tests for P1-1..P1-5 + P2-1: `pending_errors` origin/eligibility guards,
//! `SessionExpired` never downgrading `Sealed`/`SignedOut`, `publish` cleanup after sign-out,
//! `revoke_ops`/`settings_ops`/`members_ops` non-oversealing on `PermissionRevoked`,
//! `notifications`/`share_ops`/`account_ops`/`doc_facts_ops`/`mentions` read forwarding, and
//! `comments` permission-error short-circuit + `most_severe_auth_error`.
#![cfg(not(target_family = "wasm"))]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use affine_client::{
    ClientError,
    auth::AccountAccess,
    host::PlatformKind,
    mention_members::{MentionMembers, MentionScope, mention_username_result},
    remote::{
        Comment, CommentChangePage, CommentTarget, CommentsPort, CreateCommentInput,
        CreateReplyInput, DocCommentPermissions, DocPublicationPort, DocShareState, Notification,
        NotificationsPort, Page, PageQuery, PublicDocSummary, PublicDocViewMode, RemoteError,
        RemoteFuture, Reply,
    },
};
use affine_store::AccountScope;

use super::{
    AuthErrorOrigin, DesktopCloud, DesktopCloudState, DesktopCollabPorts, ShellHarness,
    stubs::{StubMembersPort, TestCloudHost, TestServices, TestVault, block_on, origin, scope},
};

struct StubNotificationsPort(RemoteError);

impl NotificationsPort for StubNotificationsPort {
    fn list_notifications<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }

    fn read_notification<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, bool> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }

    fn read_all_notifications<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, bool> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }
}

struct StubPublicationPort(RemoteError);

impl DocPublicationPort for StubPublicationPort {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }

    fn publish_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        let err = self.0.clone();
        Box::pin(async move { Err(err) })
    }
}

struct CountingCommentsPort {
    perm_err: RemoteError,
    list_err: RemoteError,
    list_calls: Arc<AtomicUsize>,
}

impl CommentsPort for CountingCommentsPort {
    fn comment_permissions<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        let err = self.perm_err.clone();
        Box::pin(async move { Err(err) })
    }

    fn list_comments<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        let err = self.list_err.clone();
        Box::pin(async move { Err(err) })
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CommentTarget,
        _: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        let err = self.list_err.clone();
        Box::pin(async move { Err(err) })
    }

    fn create_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        let err = self.list_err.clone();
        Box::pin(async move { Err(err) })
    }

    fn update_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a serde_json::Value,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    fn delete_comment<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    fn resolve_comment<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: bool,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    fn create_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        let err = self.list_err.clone();
        Box::pin(async move { Err(err) })
    }

    fn update_reply<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a serde_json::Value,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    fn delete_reply<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(true) })
    }
}

#[test]
fn pending_errors_and_eligibility_block_stale_replays_and_downgrades() {
    let sc = scope();
    // 1. SessionExpired must never downgrade Sealed or SignedOut, and AccountDeleted must not
    //    re-seal a SignedOut account in either shell or DesktopCloud::on_remote_error.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), false);
    harness.shell(|view, cx| {
        view.cloud.access.insert(sc.clone(), AccountAccess::Sealed);
        view.cloud_remote_error(sc.clone(), None, RemoteError::SessionExpired, cx);
        assert_eq!(view.cloud.access(&sc), AccountAccess::Sealed);

        view.cloud
            .access
            .insert(sc.clone(), AccountAccess::SignedOut);
        view.cloud_remote_error(sc.clone(), None, RemoteError::AccountDeleted, cx);
        assert_eq!(view.cloud.access(&sc), AccountAccess::SignedOut);
    });

    // 2. DesktopCloud::on_remote_error ignores errors for SignedOut accounts, and publish does
    //    not resurrect stale Sealed keys from old DesktopCloudState after sign-out.
    let mut cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        origin(),
        Box::new(TestServices::default()),
        Box::new(TestVault::signed_in(&sc)),
        Box::new(TestCloudHost::default()),
    );
    block_on(cloud.restore(1)).expect("restore");
    block_on(cloud.on_remote_error(&sc, Some("ws-off"), RemoteError::PermissionRevoked, 2))
        .expect("seal ws");
    let mut state = DesktopCloudState::default();
    cloud.publish(&mut state);
    assert_eq!(
        state.workspace_access.get(&(sc.clone(), "ws-off".into())),
        Some(&AccountAccess::Sealed)
    );
    let _ = block_on(cloud.sign_out(&sc, None, 3)).expect("sign out");
    block_on(cloud.on_remote_error(&sc, None, RemoteError::AccountDeleted, 4))
        .expect("ignored after sign-out");
    cloud.publish(&mut state);
    assert_eq!(state.access(&sc), AccountAccess::SignedOut);
    assert_eq!(
        state.workspace_access.get(&(sc.clone(), "ws-off".into())),
        None
    );

    // 3. Stale pending_errors item with old session_epoch (same generation=1) is skipped.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        let stale = AuthErrorOrigin {
            generation: Some(1),
            session_epoch: Some(1),
        };
        view.cloud.session_epochs.insert(sc.clone(), 2);
        let accepted = view.cloud_remote_error_from_origin(
            sc.clone(),
            Some(stale),
            None,
            RemoteError::AccountDeleted,
            cx,
        );
        assert!(!accepted);
        assert_eq!(view.cloud.access(&sc), AccountAccess::Active);
    });
}

#[test]
fn permission_revoked_does_not_overseal_in_revoke_settings_or_members_invite_link() {
    let sc = scope();
    // 1. revoke_ops: PermissionRevoked does not seal the whole account.
    let services = TestServices::default();
    *services.revoke_all_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    let mut cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        origin(),
        Box::new(services),
        Box::new(TestVault::signed_in(&sc)),
        Box::new(TestCloudHost::default()),
    );
    block_on(cloud.restore(1)).expect("restore");
    let err = block_on(cloud.revoke_guarded_sessions(&sc, Some(1), None, 2, true));
    assert!(err.is_err());
    assert_eq!(cloud.coordinator.access(&sc), AccountAccess::Active);

    // 2. members_ops: get_invite_link PermissionRevoked degrades to None without sealing ws-1.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(StubMembersPort {
                    error: RemoteError::PermissionRevoked,
                    invite_link_err_only: true,
                    mention_doc_denied: false,
                    list_bert_member: false,
                })),
                ..Default::default()
            },
            cx,
        );
        view.load_workspace_members(true, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::Active);
        assert_ne!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-1".into())),
            Some(&AccountAccess::Sealed)
        );
    });

    // 3. account_ops: apply_revoke_session_result forwards SessionExpired but not PermissionRevoked.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.apply_revoke_session_result(
            sc.clone(),
            "sess-2",
            Some(1),
            Err(RemoteError::PermissionRevoked),
            cx,
        );
        assert_eq!(view.cloud.access(&sc), AccountAccess::Active);
        view.apply_revoke_session_result(
            sc.clone(),
            "sess-2",
            Some(1),
            Err(RemoteError::SessionExpired),
            cx,
        );
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
    });
}

#[test]
fn comments_short_circuit_on_perm_auth_error_and_prefer_list_auth_error_over_transient() {
    let sc = scope();

    // 1. comment_permissions returns SessionExpired -> short-circuits list_comments (0 calls).
    let list_calls = Arc::new(AtomicUsize::new(0));
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                comments: Some(Box::new(CountingCommentsPort {
                    perm_err: RemoteError::SessionExpired,
                    list_err: RemoteError::TransientNetwork,
                    list_calls: list_calls.clone(),
                })),
                ..Default::default()
            },
            cx,
        );
        view.state.inspector_tab = Some(crate::DocInspectorTab::Comments);
        view.sync_comments_context(cx);
    });
    harness.run();
    assert_eq!(list_calls.load(Ordering::SeqCst), 0);
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
        assert!(!view.cloud.comments.busy);
    });

    // 2. comment_permissions returns TransientNetwork, list_comments returns AccountDeleted ->
    //    AccountDeleted is NOT shadowed by TransientNetwork.
    let list_calls = Arc::new(AtomicUsize::new(0));
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                comments: Some(Box::new(CountingCommentsPort {
                    perm_err: RemoteError::TransientNetwork,
                    list_err: RemoteError::AccountDeleted,
                    list_calls: list_calls.clone(),
                })),
                ..Default::default()
            },
            cx,
        );
        view.state.inspector_tab = Some(crate::DocInspectorTab::Comments);
        view.sync_comments_context(cx);
    });
    harness.run();
    assert_eq!(list_calls.load(Ordering::SeqCst), 1);
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::Sealed);
    });
}

#[test]
fn notifications_share_doc_facts_and_mention_reads_forward_auth_errors() {
    let sc = scope();

    // 1. notifications: SessionExpired forwards and stops 60s refresh timer.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                notifications: Some(Box::new(StubNotificationsPort(RemoteError::SessionExpired))),
                ..Default::default()
            },
            cx,
        );
        view.sync_notification_inbox(cx);
        view.toggle_notifications(cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
        assert!(view.cloud.notifications.refresh_tick.is_none());
    });

    // 2. share_ops: PermissionRevoked keeps account/workspace Active; SessionExpired forwards.
    for (err, want) in [
        (RemoteError::PermissionRevoked, AccountAccess::Active),
        (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
    ] {
        let harness =
            ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
        harness.shell(|view, cx| {
            view.attach_collab_ports(
                DesktopCollabPorts {
                    publication: Some(Box::new(StubPublicationPort(err))),
                    ..Default::default()
                },
                cx,
            );
            view.load_doc_share_state("doc-arch", cx);
        });
        harness.run();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&sc), want);
            assert_ne!(
                view.cloud
                    .workspace_access
                    .get(&(sc.clone(), "ws-1".into())),
                Some(&AccountAccess::Sealed)
            );
        });
    }

    // 3. doc_facts_ops: read_shared_docs and read_member_names forward PermissionRevoked.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_doc_facts_ports(
            super::DocFactsPorts {
                members: Some(Box::new(StubMembersPort::failing(
                    RemoteError::PermissionRevoked,
                ))),
                publication: Some(Box::new(StubPublicationPort(RemoteError::TransientNetwork))),
            },
            cx,
        );
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-1".into())),
            Some(&AccountAccess::Sealed)
        );
    });

    // 4. client MentionRead::fetch_with_error & mention_username_result preserve RemoteError.
    let mut members = MentionMembers::default();
    let mention_scope = MentionScope {
        account: sc.clone(),
        workspace: "ws-1".into(),
        account_generation: Some(1),
        workspace_generation: 1,
        workspace_readonly: false,
    };
    members.set_scope(Some(mention_scope.clone()), None);
    members.set_demand(
        Default::default(),
        std::collections::BTreeMap::from([("".into(), 1)]),
    );
    let read = members.next_read().expect("capabilities read");
    let mut port = StubMembersPort::failing(RemoteError::SessionExpired);
    let (_, err) = block_on(read.fetch_with_error(Some(&mut port)));
    assert_eq!(err, Some(RemoteError::SessionExpired));
    let name_res = block_on(mention_username_result(&mut port, &mention_scope, "bert"));
    assert_eq!(name_res, Err(RemoteError::SessionExpired));
}

#[test]
fn pending_errors_survive_reentrant_busy_and_optimistic_state_without_loop_or_drop() {
    let sc = scope();

    // A: complete() immediately starts a second run_cloud (cloud.busy = true) while
    //    PermissionRevoked(Some("ws-1")), AccountDeleted, and SessionExpired are queued.
    //    Must neither infinite-loop nor drop them; after the second run_cloud ends, host
    //    on_remote_error is deterministically invoked.
    for (ws, err, want_acct, want_ws) in [
        (
            Some("ws-1".to_owned()),
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
            Some(AccountAccess::Sealed),
        ),
        (
            None,
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
            None,
        ),
        (
            None,
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
            None,
        ),
    ] {
        let host = TestCloudHost::default();
        let effects = host.effects.clone();
        let harness = ShellHarness::new_cloud_bound(TestServices::default(), host, true);
        harness.shell(|view, cx| {
            let ws_in = ws.clone();
            let err_in = err.clone();
            let sc_in = sc.clone();
            view.run_cloud(
                async move |_| Ok(()),
                move |this, (), cx| {
                    // Start a second run_cloud right inside complete() so cloud.busy becomes true.
                    this.run_cloud(async move |_| Ok(()), |_, (), _| {}, cx);
                },
                cx,
            );
            assert!(view.cloud.busy);
            let origin = view.cloud.auth_origin(&sc_in);
            let dispatched =
                view.cloud_remote_error_from_origin(sc_in, Some(origin), ws_in, err_in, cx);
            assert!(!dispatched);
            assert_eq!(view.cloud.pending_errors.len(), 1);
        });
        harness.run();
        harness.shell(|view, _| {
            assert!(view.cloud.pending_errors.is_empty());
            assert_eq!(view.cloud.access(&sc), want_acct);
            if let Some(expected_ws) = want_ws {
                assert_eq!(
                    view.cloud
                        .workspace_access
                        .get(&(sc.clone(), "ws-1".into())),
                    Some(&expected_ws)
                );
            }
            let rt = view.cloud_runtime.as_ref().expect("runtime back");
            assert_eq!(rt.coordinator.access(&sc), want_acct);
        });
        assert!(
            !effects.borrow().is_empty(),
            "host effect must fire for {err:?}"
        );
    }

    // B: busy == true enqueues AccountDeleted / SessionExpired (optimistically writing
    //    Sealed / ReauthRequired into UI state), and the in-flight run_cloud returns Err
    //    without resetting UI access back to Active. Draining must STILL invoke host
    //    on_remote_error instead of dropping via remote_error_eligible.
    for (err, want_acct) in [
        (RemoteError::AccountDeleted, AccountAccess::Sealed),
        (RemoteError::SessionExpired, AccountAccess::ReauthRequired),
    ] {
        let host = TestCloudHost::default();
        let effects = host.effects.clone();
        let harness = ShellHarness::new_cloud_bound(TestServices::default(), host, true);
        harness.shell(|view, cx| {
            view.run_cloud(
                async move |_| Err::<(), _>(ClientError::Host("transient".into()).into()),
                |_, (), _| {},
                cx,
            );
            assert!(view.cloud.busy);
            let origin = view.cloud.auth_origin(&sc);
            let _ = view.cloud_remote_error_from_origin(
                sc.clone(),
                Some(origin),
                None,
                err.clone(),
                cx,
            );
            assert_eq!(view.cloud.access(&sc), want_acct);
        });
        harness.run();
        harness.shell(|view, _| {
            assert!(view.cloud.pending_errors.is_empty());
            let rt = view.cloud_runtime.as_ref().expect("runtime back");
            assert_eq!(rt.coordinator.access(&sc), want_acct);
        });
        assert!(
            !effects.borrow().is_empty(),
            "host effect must fire after failing task for {err:?}"
        );
    }
}

#[test]
fn fetch_account_security_prefers_account_deleted_over_session_expired() {
    let sc = scope();
    let services = TestServices::default();
    *services.quota_err.borrow_mut() = Some(RemoteError::SessionExpired);
    *services.sessions_err.borrow_mut() = Some(RemoteError::AccountDeleted);
    let harness = ShellHarness::new_cloud_bound(services, TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.fetch_account_security(sc.clone(), true, true, false, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::Sealed);
        let rt = view.cloud_runtime.as_ref().expect("runtime back");
        assert_eq!(rt.coordinator.access(&sc), AccountAccess::Sealed);
    });
}

#[test]
fn committed_migration_open_workspace_permission_revoked_seals_target_and_blocks_retry() {
    let sc = scope();
    let host = TestCloudHost::default();
    *host.open_error.borrow_mut() = Some(RemoteError::PermissionRevoked);
    let open_calls = host.open_calls.clone();
    let harness = ShellHarness::new_cloud_bound(TestServices::default(), host, true);
    harness.shell(|view, cx| {
        view.cloud.move_request = Some(super::CloudMoveRequest {
            local_id: "local-1".into(),
            name: "Migrated".into(),
            scope: sc.clone(),
        });
        view.cloud_runtime
            .as_mut()
            .expect("runtime")
            .committed_workspace = Some(affine_client::enable_cloud::SwitchCommit {
            scope: sc.clone(),
            local_workspace_id: "local-1".into(),
            remote_workspace_id: "ws-migrated".into(),
        });
        view.advance_enable_cloud(cx);
    });
    harness.run();
    assert_eq!(*open_calls.borrow(), 1);
    harness.shell(|view, cx| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::Active);
        assert_ne!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-1".into())),
            Some(&AccountAccess::Sealed)
        );
        assert_eq!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-migrated".into())),
            Some(&AccountAccess::Sealed)
        );
        // Retry must be blocked by open_workspace seal check without calling host.open_workspace.
        view.cloud.move_request = Some(super::CloudMoveRequest {
            local_id: "local-1".into(),
            name: "Migrated".into(),
            scope: sc.clone(),
        });
        view.advance_enable_cloud(cx);
    });
    harness.run();
    assert_eq!(*open_calls.borrow(), 1);
}
