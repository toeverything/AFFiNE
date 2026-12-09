//! Offscreen evidence of the collaboration sheets (`mobile-harness collab-gallery --out <dir>`):
//! `Members`, the invitation, `Share`, the public document reader, and `History` with its
//! preview and changes, the comments, and the notifications (`discussion_gallery.rs`), in
//! light and dark at `390×844 @ 2x`. The fixtures answer like host
//! ports: member pages, a published document with its root, and two history versions.

use std::future::ready;

use affine_client::{
    HistoryPreviewSession,
    remote::{
        DocHistoryEntry, DocHistorySnapshot, DocShareState, InviteLinkInfo, InviteLinkTtl,
        InvitePreview, InviteToken, MemberInviteStatus, PublicDocAddress, PublicDocBlob,
        PublicDocBundle, PublicDocHead, PublicDocReader, PublicDocViewMode, RemoteError,
        RemoteFuture, WorkspaceCapabilities, WorkspaceMember, WorkspaceRole,
    },
};
use affine_mobile::{
    MobileLocale, MobileShellView, seed_showcase_state,
    state::{CollabMessage, HistoryPanel, HistoryTab, MembersPanel, RestoreStep, SharePanel},
};
use affine_store::{
    AccountScope,
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::Context;
use ui_tokens::ThemeMode;

use super::{cloud_fixtures::seed_signed_in_alice, shell_gallery::GalleryArgs, start_session};

pub(super) const WS: &str = "ws-cloud-team";
pub(super) const DOC: &str = "cloud-doc-roadmap";

pub(super) type ViewSetup = fn(&mut MobileShellView, &mut Context<MobileShellView>) -> Result<()>;

/// The signed-in showcase with the cloud workspace open.
pub(super) fn cloud_view(view: &mut MobileShellView) -> AccountScope {
    let state = &mut view.state;
    let scope = seed_signed_in_alice(state);
    state.close_sheet(0.0);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 0.0);
    scope
}

fn member(
    id: &str,
    name: &str,
    role: WorkspaceRole,
    status: MemberInviteStatus,
) -> WorkspaceMember {
    WorkspaceMember {
        user_id: Some(id.into()),
        email: Some(format!("{id}@example.com")),
        name: Some(name.into()),
        avatar_url: None,
        role,
        status,
        created_at_ms: None,
        has_password: Some(true),
    }
}

fn members_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let scope = cloud_view(view);
    let state = &mut view.state;
    state.open_members_sheet(None, 0.0);
    state.collab.invite_email.set("dana@example.com");
    let panel = state.collab.members.as_mut().context("members panel")?;
    *panel = MembersPanel {
        workspace_id: WS.into(),
        workspace_name: "Product Cloud".into(),
        scope,
        capabilities: Some(WorkspaceCapabilities {
            users_read: true,
            users_manage: true,
            administrators_manage: true,
            transfer_owner: true,
            is_owner: true,
            is_admin: false,
            seat_limit: Some(10),
            member_count: 5,
            is_team: true,
            is_selfhosted: false,
        }),
        members: vec![
            member(
                "alice",
                "Alice",
                WorkspaceRole::Owner,
                MemberInviteStatus::Accepted,
            ),
            member(
                "lin",
                "Lin Park",
                WorkspaceRole::Admin,
                MemberInviteStatus::Accepted,
            ),
            member(
                "omar",
                "Omar Haddad",
                WorkspaceRole::Collaborator,
                MemberInviteStatus::Accepted,
            ),
            member(
                "sara",
                "Sara Kim",
                WorkspaceRole::Collaborator,
                MemberInviteStatus::UnderReview,
            ),
            member(
                "tomas",
                "Tomás Ruiz",
                WorkspaceRole::External,
                MemberInviteStatus::Accepted,
            ),
        ],
        total_count: 5,
        has_more: false,
        invite_link: Some(InviteLinkInfo {
            link: "https://app.affine.pro/invite/8f2c41d7".into(),
            expire_at_ms: 1_797_120_000_000,
        }),
        link_ttl: InviteLinkTtl::OneWeek,
        selected: Some(2),
        confirm: None,
        leave: None,
        message: Some(CollabMessage::info("Invitation sent to ben@example.com")),
    };
    state.settle_animations(500.0);
    Ok(())
}

fn invite_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let scope = cloud_view(view);
    let state = &mut view.state;
    state.open_invite_sheet(scope.origin, InviteToken::new("invite-8f2c41d7"), 0.0);
    let panel = state.collab.invite.as_mut().context("invite panel")?;
    panel.preview = Some(InvitePreview {
        workspace_id: "ws-design".into(),
        workspace_name: Some("Design Studio".into()),
        inviter_name: Some("Lin Park".into()),
        email: None,
        status: None,
    });
    state.settle_animations(500.0);
    Ok(())
}

/// The invitation before a sign-in: the card names the server of the link.
fn invite_signed_out(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let origin = affine_store::CanonicalOrigin::parse("https://app.affine.pro")?;
    view.state
        .open_invite_sheet(origin, InviteToken::new("invite-8f2c41d7"), 0.0);
    view.state.settle_animations(500.0);
    Ok(())
}

fn share_sheet(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    let scope = cloud_view(view);
    let state = &mut view.state;
    state.open_document(DOC, 0.0);
    state.open_share_sheet(DOC, Some("mobile.page.more_btn"), 0.0);
    state.collab.share = Some(SharePanel {
        workspace_id: WS.into(),
        doc_id: DOC.into(),
        scope,
        share: Some(DocShareState {
            doc_id: DOC.into(),
            public: true,
            mode: PublicDocViewMode::Page,
            can_publish: true,
            can_unpublish: true,
        }),
        access_menu_open: true,
        message: Some(CollabMessage::info("Link copied")),
    });
    state.settle_animations(500.0);
    Ok(())
}

/// The roadmap page as a history version: `edited` adds its later edits.
fn roadmap(edited: bool) -> Result<PageDocSession> {
    let mut page = PageDocSession::new(DOC, 7)?;
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Product Cloud Q4 Roadmap".into(),
        },
        None,
        None,
        1,
    )?;
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )?;
    let mut blocks = vec![
        ("h1", ParagraphType::H2, "Milestones"),
        (
            "p1",
            ParagraphType::Text,
            "Multi-server sync rollout to every workspace.",
        ),
        (
            "p2",
            ParagraphType::Text,
            "Passkey vault states on iOS and Android.",
        ),
    ];
    if edited {
        blocks[2].2 = "Passkey vault states on iOS, Android, and the web.";
        blocks.push((
            "p3",
            ParagraphType::Text,
            "Awareness cursors in Edgeless mode.",
        ));
    } else {
        blocks.push(("p4", ParagraphType::Text, "Offline cache verification."));
    }
    for (id, kind, text) in blocks {
        page.add_block(
            id,
            BlockSpec::Paragraph {
                paragraph_type: kind,
                text: text.into(),
            },
            Some("note"),
            None,
            1,
        )?;
    }
    page.add_block(
        "img",
        BlockSpec::Image {
            source_id: "roadmap-chart".into(),
            caption: String::new(),
            width: if edited { 640.0 } else { 480.0 },
            height: 320.0,
            xywh: None,
        },
        Some("note"),
        None,
        1,
    )?;
    Ok(page)
}

fn history_sheet(tab: HistoryTab, view: &mut MobileShellView) -> Result<()> {
    let scope = cloud_view(view);
    let state = &mut view.state;
    state.open_document(DOC, 0.0);
    state.open_history_sheet(DOC, Some("mobile.page.more_btn"), 0.0);
    let entries: Vec<_> = [
        (1_796_457_600_000, "Lin Park"),
        (1_796_371_200_000, "Alice"),
        (1_796_284_800_000, "Omar Haddad"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (timestamp_ms, name))| DocHistoryEntry {
        timestamp_ms,
        opaque_version_token: format!("v{i}"),
        editor_name: Some(name.into()),
        editor_avatar_url: None,
    })
    .collect();
    let snapshot = DocHistorySnapshot {
        timestamp_ms: entries[1].timestamp_ms,
        update_v1: roadmap(false)?.encode_update_v1()?,
    };
    let mut preview = HistoryPreviewSession::default();
    preview.open(DOC, &snapshot)?;
    let diff = preview.diff(&roadmap(true)?)?;
    state.collab.history = Some(HistoryPanel {
        workspace_id: WS.into(),
        doc_id: DOC.into(),
        scope,
        entries,
        has_more: true,
        loaded: true,
        selected: Some(1),
        preview,
        snapshot: Some(snapshot),
        diff,
        tab,
        restore: RestoreStep::Idle,
        message: None,
        queued: false,
    });
    state.settle_animations(500.0);
    Ok(())
}

fn history_changes(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    history_sheet(HistoryTab::Changes, view)
}

fn history_preview(view: &mut MobileShellView, _: &mut Context<MobileShellView>) -> Result<()> {
    history_sheet(HistoryTab::Preview, view)
}

/// A published copy of the roadmap and its root, as the anonymous reader receives them.
struct FixtureReader(Option<PublicDocBundle>);

impl PublicDocReader for FixtureReader {
    fn head_public_doc<'a>(
        &'a mut self,
        _address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        Box::pin(ready(Err(RemoteError::PermissionRevoked)))
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        _address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        Box::pin(ready(self.0.clone().ok_or(RemoteError::PermissionRevoked)))
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        _address: &'a PublicDocAddress,
        _key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        Box::pin(ready(Err(RemoteError::PermissionRevoked)))
    }
}

fn published(
    view: &mut MobileShellView,
    cx: &mut Context<MobileShellView>,
    public: bool,
) -> Result<()> {
    let address = PublicDocAddress {
        origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro")?,
        workspace_id: WS.into(),
        doc_id: DOC.into(),
    };
    let bundle = if public {
        let mut root = WorkspaceRootDoc::new(WS, 9);
        root.initialize_meta()?;
        root.create_page(PageIdSource::Explicit(DOC), "Product Cloud Q4 Roadmap", 1)?;
        let mut page = roadmap(true)?;
        page.delete_block_subtree("note", "img", 2)?;
        Some(PublicDocBundle {
            address: address.clone(),
            mode: PublicDocViewMode::Page,
            doc_update_v1: page.encode_update_v1()?,
            public_root_update_v1: Some(root.encode_update_v1()?),
        })
    } else {
        None
    };
    view.set_public_reader(Box::new(FixtureReader(bundle)));
    view.open_public_doc(address, cx);
    Ok(())
}

fn public_reader(view: &mut MobileShellView, cx: &mut Context<MobileShellView>) -> Result<()> {
    published(view, cx, true)
}

fn public_unavailable(view: &mut MobileShellView, cx: &mut Context<MobileShellView>) -> Result<()> {
    published(view, cx, false)
}

const SHOTS: [(&str, ViewSetup); 8] = [
    ("members-sheet", members_sheet),
    ("invite-accept", invite_sheet),
    ("invite-signed-out", invite_signed_out),
    ("share-publish", share_sheet),
    ("public-doc-reader", public_reader),
    ("public-doc-unavailable", public_unavailable),
    ("history-sheet-preview-diff", history_changes),
    ("history-sheet-preview", history_preview),
];

/// Render every collaboration shot in both themes with one phone session.
pub(super) fn run_collab_gallery(args: GalleryArgs) -> Result<()> {
    std::fs::create_dir_all(&args.out_dir)?;
    for &(name, setup) in SHOTS.iter().chain(&super::discussion_gallery::SHOTS) {
        if args
            .only
            .as_deref()
            .is_some_and(|only| !name.contains(only))
        {
            continue;
        }
        for (theme, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let session = start_session(
                390,
                844,
                2.0,
                seed_showcase_state(MobileLocale::En, theme, "2026-12-06"),
            )?;
            session.update_view(setup)??;
            session.draw();
            let path = args.out_dir.join(format!("{name}-{suffix}.png"));
            let glyphs = session.render_png(&path, args.fast_png)?;
            println!(
                "collab-gallery: rendered {} (780x1688, {glyphs} glyphs)",
                path.display()
            );
        }
    }
    Ok(())
}
