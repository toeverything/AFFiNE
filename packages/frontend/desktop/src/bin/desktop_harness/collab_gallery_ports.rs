//! Offscreen `1280x800` Light & Dark screenshot generator for desktop collaboration views.

use std::sync::{Arc, Mutex};

use affine_client::{
    WorkspaceSession,
    auth::{
        AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError, VaultFuture,
    },
    enable_cloud::SourceFuture,
    remote::{
        AccountProfile, CaptchaProof, CatalogPort, DocHistoryEntry, DocHistoryPage, DocHistoryPort,
        DocHistorySnapshot, DocPublicationPort, DocShareState, InviteEntryStatus, InviteLinkInfo,
        InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, LoginExchange, LoginMethod,
        LoginPreflight, MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, MentionInput,
        MentionOutcome, OAuthStart, PublicDocAddress, PublicDocBlob, PublicDocBundle,
        PublicDocHead, PublicDocReader, PublicDocSummary, PublicDocViewMode, PublicUser,
        PublicUserLookup, Quota, RefreshAttempt, RemoteError, RemoteFuture, RemoteWorkspace,
        ServerProbe, ServerProbePort, SessionGrant, SessionInfo, SessionPort,
        WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_desktop::{
    cloud::{DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration},
    doc_store::{DocHydrationState, LiveDocEntry, WorkspaceBucket},
};
use affine_store::{AccountScope, CanonicalOrigin, directory::DocMode};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

pub(super) fn demo_origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://app.affine.pro").expect("valid demo origin")
}

pub(super) fn demo_scope() -> AccountScope {
    AccountScope {
        origin: demo_origin(),
        user_id: "lin".into(),
    }
}

pub(super) fn build_snapshot(doc_id: &str, title: &str, lines: &[&str]) -> Vec<u8> {
    let mut page = PageDocSession::new(doc_id, 1).expect("page");
    page.add_block(
        "root",
        BlockSpec::Page {
            title: title.to_owned(),
        },
        None,
        None,
        10,
    )
    .expect("root");
    page.add_block(
        "note-1",
        BlockSpec::Note {
            xywh: Some("[60,80,500,260]".into()),
        },
        Some("root"),
        None,
        11,
    )
    .expect("note");
    for (idx, line) in lines.iter().enumerate() {
        let _ = page.add_block(
            &format!("p-{idx}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: (*line).to_owned(),
            },
            Some("note-1"),
            None,
            12 + idx as u64,
        );
    }
    page.encode_update_v1().expect("encode")
}

#[derive(Clone)]
pub(super) struct GalleryCloud {
    pub(super) signed_in: bool,
    pub(super) live_doc_bytes: Vec<u8>,
}

impl SessionPort for GalleryCloud {
    fn preflight<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async {
            Ok(LoginPreflight {
                attempt_id: "g".into(),
                methods: vec![LoginMethod::Password],
            })
        })
    }
    fn send_verification_code<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: &'a str,
        _: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Ok("c".into()) })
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
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn exchange<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        _: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn refresh<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async {
            Ok(vec![
                SessionInfo {
                    id: "sess-1".into(),
                    device_name: Some("MacBook Pro".into()),
                    platform: Some("macos".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_812_200_000),
                    expires_at_ms: Some(1_798_000_000_000),
                    current: true,
                },
                SessionInfo {
                    id: "sess-2".into(),
                    device_name: Some("iPhone 16 Pro".into()),
                    platform: Some("ios".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_790_000_000),
                    expires_at_ms: Some(1_797_500_000_000),
                    current: false,
                },
                SessionInfo {
                    id: "sess-3".into(),
                    device_name: None,
                    platform: Some("android".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: Some(1_796_725_200_000),
                    expires_at_ms: Some(1_797_400_000_000),
                    current: false,
                },
            ])
        })
    }
}

impl CatalogPort for GalleryCloud {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async {
            Ok(vec![RemoteWorkspace {
                id: "ws-collab".into(),
                name: "Product Design".into(),
                read_only: false,
            }])
        })
    }
    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn delete_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn account_profile<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async {
            Ok(AccountProfile {
                id: "lin".into(),
                email: Some("lin@example.com".into()),
                name: Some("Lin Chen".into()),
                avatar_url: None,
            })
        })
    }
    fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(async {
            Ok(Quota {
                storage_used_bytes: 1_556_925_644,
                storage_limit_bytes: Some(10_737_418_240),
            })
        })
    }
}

impl ServerProbePort for GalleryCloud {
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

impl CredentialVault for GalleryCloud {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let accounts = if self.signed_in {
            vec![demo_scope()]
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(accounts) })
    }
    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        if !self.signed_in {
            return Box::pin(async { Err(VaultError::NotFound) });
        }
        let s = scope.clone();
        Box::pin(async move {
            Ok(AccountCredentials {
                scope: s,
                generation: 1,
                session_epoch: 1,
                session: SessionInfo {
                    id: "sess-1".into(),
                    device_name: None,
                    platform: Some("macos".into()),
                    app_version: Some("0.27.5".into()),
                    last_seen_at_ms: None,
                    expires_at_ms: None,
                    current: true,
                },
                credential: StoredCredential::Tokens {
                    access_token: "a".into(),
                    refresh_token: "r".into(),
                    access_expires_at_ms: None,
                },
                session_expired: false,
                pending_refresh: None,
            })
        })
    }
    fn compare_and_swap(&mut self, _: Option<u64>, _: AccountCredentials) -> VaultFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl DesktopCloudHost for GalleryCloud {
    fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async { Ok(0) })
    }
    fn open_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        ws_id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        let bytes = self.live_doc_bytes.clone();
        let ws_id = ws_id.to_owned();
        Box::pin(async move {
            let mut session = WorkspaceSession::new(
                &ws_id,
                "lin",
                1,
                affine_client::HostKind::Native,
                "srv",
                "https://app.affine.pro",
                100,
            )
            .expect("session");
            let mut live = PageDocSession::new("doc-spec", 1).expect("page");
            live.apply_remote_update_v1(&bytes).expect("apply");
            session.register_loaded_doc("doc-spec", live);

            let mut bucket = WorkspaceBucket::empty_for_workspace(&ws_id).expect("bucket");
            let mut doc = PageDocSession::new("doc-spec", 1).expect("page");
            doc.apply_remote_update_v1(&bytes).expect("apply");
            let _ = bucket.directory.db_mut().create_page(
                affine_store::workspace_db::PageIdSource::Explicit("doc-spec"),
                "Release Spec",
                100,
            );
            let snapshot = doc
                .read_page_snapshot_arc()
                .map_err(|error| affine_client::ClientError::Host(error.to_string()))?;
            let revision = doc.revision();
            let mut entry = LiveDocEntry::loaded(
                affine_desktop::DesktopDocMeta {
                    id: "doc-spec".into(),
                    title: "Release Spec".into(),
                    summary: String::new(),
                    default_mode: DocMode::Page,
                    page_width: None,
                    is_favorite: false,
                    trashed: false,
                    tags: Vec::new(),
                    journal_date: None,
                    updated_date_ms: None,
                    updated_at_ms: 1_765_000_000_000,
                    outgoing_refs: Vec::new(),
                },
                doc,
                snapshot,
                DocHydrationState::Hydrated,
            );
            entry.revision = revision;
            bucket.docs.insert("doc-spec".into(), entry);
            let _ = bucket.directory.db_mut().drain_pending_updates();
            Ok(DesktopCloudWorkspace {
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                bucket,
            })
        })
    }
    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async { Err(affine_client::ClientError::Store("unused".into())) })
    }
    fn oauth_redirect_uri<'a>(&'a mut self) -> SourceFuture<'a, String> {
        Box::pin(async { Ok("http://127.0.0.1/cb".into()) })
    }
    fn open_authorization_url<'a>(&'a mut self, _: &'a str, _: &'a str) -> SourceFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(super) struct GalleryMembers;
impl WorkspaceMembersPort for GalleryMembers {
    fn public_user_by_id<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, PublicUserLookup> {
        Box::pin(async move {
            let name = match id {
                "u-1" => "Lin Chen",
                "u-2" => "Maya Patel",
                "u-3" => "Soren Lind",
                "u-4" => "External Reviewer",
                _ => return Ok(PublicUserLookup::Removed),
            };
            Ok(PublicUserLookup::Found(PublicUser {
                id: id.into(),
                name: Some(name.into()),
                avatar_url: None,
            }))
        })
    }

    fn mention_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        Box::pin(async move {
            if input.user_id == "u-2" {
                Ok(MentionOutcome::DocAccessDenied)
            } else {
                Ok(MentionOutcome::Sent("gallery-notice".into()))
            }
        })
    }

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
                is_owner: false,
                is_admin: true,
                seat_limit: Some(10),
                member_count: 4,
                is_team: true,
                is_selfhosted: false,
            })
        })
    }
    fn list_members<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        Box::pin(async {
            Ok(MemberPage {
                members: vec![
                    WorkspaceMember {
                        user_id: Some("u-1".into()),
                        email: Some("lin@example.com".into()),
                        name: Some("Lin Chen".into()),
                        avatar_url: None,
                        role: WorkspaceRole::Owner,
                        status: MemberInviteStatus::Accepted,
                        created_at_ms: Some(1_760_000_000_000),
                        has_password: Some(true),
                    },
                    WorkspaceMember {
                        user_id: Some("u-2".into()),
                        email: Some("maya@example.com".into()),
                        name: Some("Maya Patel".into()),
                        avatar_url: None,
                        role: WorkspaceRole::Admin,
                        status: MemberInviteStatus::Accepted,
                        created_at_ms: Some(1_761_000_000_000),
                        has_password: Some(true),
                    },
                    WorkspaceMember {
                        user_id: Some("u-3".into()),
                        email: Some("soren@example.com".into()),
                        name: Some("Soren Lind".into()),
                        avatar_url: None,
                        role: WorkspaceRole::Collaborator,
                        status: MemberInviteStatus::UnderReview,
                        created_at_ms: Some(1_762_000_000_000),
                        has_password: Some(true),
                    },
                    WorkspaceMember {
                        user_id: Some("u-4".into()),
                        email: Some("guest@example.com".into()),
                        name: Some("External Reviewer".into()),
                        avatar_url: None,
                        role: WorkspaceRole::External,
                        status: MemberInviteStatus::Accepted,
                        created_at_ms: Some(1_763_000_000_000),
                        has_password: Some(false),
                    },
                ],
                total_count: 4,
                has_more: false,
            })
        })
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        let out = emails
            .iter()
            .map(|email| InviteOutcome {
                email: email.clone(),
                status: InviteEntryStatus::Invited,
            })
            .collect();
        Box::pin(async move { Ok(out) })
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async {
            Ok(Some(InviteLinkInfo {
                link: "https://app.affine.pro/invite/ws-collab/demo-token".into(),
                expire_at_ms: 1_799_000_000_000,
            }))
        })
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        Box::pin(async {
            Ok(InviteLinkInfo {
                link: "https://app.affine.pro/invite/ws-collab/demo-token".into(),
                expire_at_ms: 1_799_000_000_000,
            })
        })
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        Box::pin(async {
            Ok(InvitePreview {
                workspace_id: "ws-collab".into(),
                workspace_name: Some("Product Design".into()),
                inviter_name: Some("Lin Chen".into()),
                email: Some("maya@example.com".into()),
                status: None,
            })
        })
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        Box::pin(async { Ok(MemberInviteStatus::Accepted) })
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub(super) struct GalleryPublication;
impl DocPublicationPort for GalleryPublication {
    fn get_doc_share_state<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
                public: true,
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
        let doc_id = doc_id.to_owned();
        Box::pin(async move {
            Ok(DocShareState {
                doc_id,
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
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

pub(super) struct GalleryPublicReader {
    pub(super) doc_bytes: Vec<u8>,
}
impl PublicDocReader for GalleryPublicReader {
    fn head_public_doc<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        Box::pin(async {
            Ok(PublicDocHead {
                mode: PublicDocViewMode::Page,
                etag: None,
            })
        })
    }
    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        if address.doc_id == "doc-missing" {
            return Box::pin(async { Err(RemoteError::PermissionRevoked) });
        }
        let bundle = PublicDocBundle {
            address: address.clone(),
            mode: PublicDocViewMode::Page,
            doc_update_v1: self.doc_bytes.clone(),
            public_root_update_v1: None,
        };
        Box::pin(async move { Ok(bundle) })
    }
    fn fetch_public_blob<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
        _: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        Box::pin(async { Err(RemoteError::PermissionRevoked) })
    }
}

pub(super) struct GalleryHistory {
    pub(super) v1_bytes: Vec<u8>,
    pub(super) v2_bytes: Vec<u8>,
}
impl DocHistoryPort for GalleryHistory {
    fn list_doc_histories<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        Box::pin(async {
            Ok(DocHistoryPage {
                entries: vec![
                    DocHistoryEntry {
                        timestamp_ms: 1_765_000_200_000,
                        opaque_version_token: "v2".into(),
                        editor_name: Some("Lin Chen".into()),
                        editor_avatar_url: None,
                    },
                    DocHistoryEntry {
                        timestamp_ms: 1_765_000_100_000,
                        opaque_version_token: "v1".into(),
                        editor_name: Some("Maya Patel".into()),
                        editor_avatar_url: None,
                    },
                ],
                has_more: false,
            })
        })
    }
    fn fetch_history_snapshot<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        let bytes = if entry.opaque_version_token == "v1" {
            self.v1_bytes.clone()
        } else {
            self.v2_bytes.clone()
        };
        let ts = entry.timestamp_ms;
        Box::pin(async move {
            Ok(DocHistorySnapshot {
                timestamp_ms: ts,
                update_v1: bytes,
            })
        })
    }
    fn archive_before_recover<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
        _: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}
