//! Offscreen `1280x800` Light & Dark screenshot generator for Desktop Settings panels.
//! Every captured frame also passes the frame audit.

use std::path::PathBuf;

use affine_client::{
    host::PlatformKind,
    remote::{
        AcceptInviteOutcome, AccountMail, AccountPort, AccountProfile, AccountSecurity,
        BlobManagementPort, BlobReceipt, InviteLinkInfo, InviteLinkTtl, InviteOutcome,
        InvitePreview, InviteToken, ManagedBlob, MemberInviteStatus, MemberPage, MemberQuery,
        MemberUserId, RemoteError, RemoteFuture, ServerDeployment, UserSettings, UserSettingsPatch,
        UserSettingsPort, WorkspaceCapabilities, WorkspaceMembersPort, WorkspaceQuota,
        WorkspaceRole, WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
    },
};
use affine_desktop::{
    DesktopAppState,
    cloud::{DesktopCloud, DesktopCollabPorts},
};
use affine_store::AccountScope;
use anyhow::{Result, bail};
use ui::{PlatformWindow as _, audit_frame_snapshot, px};
use ui_tokens::ThemeMode;

use super::{
    DesktopSession,
    collab_gallery_ports::{GalleryCloud, GalleryMembers, build_snapshot, demo_origin, demo_scope},
    start_session,
};

mod backup;
mod billing;

use billing::GalleryBilling;

const DEMO_EMAIL: &str = "lin@example.com";

impl UserSettingsPort for GalleryCloud {
    fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
        Box::pin(async {
            Ok(UserSettings {
                receive_comment_email: true,
                receive_invitation_email: true,
                receive_mention_email: false,
            })
        })
    }

    fn update_user_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: UserSettingsPatch,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl AccountPort for GalleryCloud {
    fn account_security<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountSecurity> {
        Box::pin(async {
            Ok(AccountSecurity {
                email: DEMO_EMAIL.into(),
                email_verified: true,
                has_password: false,
            })
        })
    }

    fn rename_account<'a>(
        &'a mut self,
        _: &'a AccountScope,
        name: &'a str,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async move {
            Ok(AccountProfile {
                id: "lin".into(),
                email: Some(DEMO_EMAIL.into()),
                name: Some(name.to_owned()),
                avatar_url: None,
            })
        })
    }

    fn upload_avatar<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Vec<u8>,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }

    fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn send_account_mail<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: AccountMail,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The demo account owns a team workspace, so the gallery shows the refusal.
    fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::OwnsTeamWorkspace) })
    }
}

impl WorkspaceSettingsPort for GalleryCloud {
    fn workspace_quota<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceQuota> {
        Box::pin(async {
            Ok(WorkspaceQuota {
                plan: "Team".into(),
                blob_limit_bytes: 500 * 1024 * 1024,
                storage_limit_bytes: 100 * 1024 * 1024 * 1024,
                storage_used_bytes: 38_654_705_664,
                history_period_seconds: 30 * 86_400,
                member_limit: 10,
                member_count: 4,
                overcapacity_member_count: 0,
            })
        })
    }

    fn workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        Box::pin(async {
            Ok(WorkspaceSharing {
                sharing_enabled: true,
                url_preview_enabled: false,
            })
        })
    }

    fn update_workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        patch: WorkspaceSharingPatch,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        Box::pin(async move {
            Ok(WorkspaceSharing {
                sharing_enabled: patch.sharing_enabled.unwrap_or(true),
                url_preview_enabled: patch.url_preview_enabled.unwrap_or(false),
            })
        })
    }
}

/// A server that manages the files of its workspaces. The Storage page of a cloud workspace
/// asks it for nothing.
struct GalleryBlobs;

impl BlobManagementPort for GalleryBlobs {
    fn list_workspace_blobs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn purge_blob<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}

/// The gallery members of a workspace that the demo account owns.
struct OwnerMembers(GalleryMembers);

impl WorkspaceMembersPort for OwnerMembers {
    fn workspace_capabilities<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let caps = self.0.workspace_capabilities(scope, workspace_id);
        Box::pin(async move {
            let mut caps = caps.await?;
            caps.is_owner = true;
            Ok(caps)
        })
    }
    fn list_members<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        q: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        self.0.list_members(s, w, q)
    }
    fn invite_by_emails<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        e: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        self.0.invite_by_emails(s, w, e)
    }
    fn get_invite_link<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        self.0.get_invite_link(s, w)
    }
    fn create_invite_link<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        t: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        self.0.create_invite_link(s, w, t)
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.0.revoke_invite_link(s, w)
    }
    fn preview_invite<'a>(
        &'a mut self,
        s: &'a AccountScope,
        t: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        self.0.preview_invite(s, t)
    }
    fn accept_invite<'a>(
        &'a mut self,
        s: &'a AccountScope,
        t: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        self.0.accept_invite(s, t)
    }
    fn accept_invite_outcome<'a>(
        &'a mut self,
        s: &'a AccountScope,
        t: &'a InviteToken,
        w: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        self.0.accept_invite_outcome(s, t, w)
    }
    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        s: &'a AccountScope,
        t: &'a InviteToken,
        w: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        self.0.confirm_invite_acceptance(s, t, w)
    }
    fn approve_member<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        u: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.0.approve_member(s, w, u)
    }
    fn update_member_role<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        u: &'a MemberUserId,
        r: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        self.0.update_member_role(s, w, u, r)
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        u: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.0.transfer_ownership(s, w, u)
    }
    fn revoke_member<'a>(
        &'a mut self,
        s: &'a AccountScope,
        w: &'a str,
        u: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.0.revoke_member(s, w, u)
    }
    fn leave_workspace<'a>(&'a mut self, s: &'a AccountScope, w: &'a str) -> RemoteFuture<'a, ()> {
        self.0.leave_workspace(s, w)
    }
}

pub(super) fn click_snap(session: &super::DesktopSession, id: &str) -> Result<()> {
    let snap = session.frame()?;
    if let Some(el) = snap.elements.get(id) {
        let b = el.bounds;
        session
            .headless_win
            .simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        session.platform.run_until_parked();
    }
    Ok(())
}

/// Clicks `id` once a frame shows it. The billing pages show after their capability read.
fn click_shown(session: &super::DesktopSession, id: &str) -> Result<()> {
    for _ in 0..5 {
        if session.frame()?.elements.contains_key(id) {
            return click_snap(session, id);
        }
        session
            .app
            .update(|cx| session.window_handle.update(cx, |_, _, cx| cx.notify()))?;
        session.platform.run_until_parked();
    }
    bail!("settings gallery: {id} never showed")
}

fn scroll_settings(session: &super::DesktopSession, delta: f32) -> Result<()> {
    let snap = session.frame()?;
    let Some(pane) = snap.elements.get("desktop.settings.scroll") else {
        bail!("settings gallery: missing desktop.settings.scroll");
    };
    let b = pane.bounds;
    let position = ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
    session
        .headless_win
        .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
    session
        .headless_win
        .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(-delta))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
    session.platform.run_until_parked();
    Ok(())
}

/// Scrolls the settings page down until `id` lies wholly inside the page viewport.
fn reveal(session: &super::DesktopSession, id: &str) -> Result<()> {
    for _ in 0..30 {
        let snap = session.frame()?;
        if let (Some(element), Some(pane)) = (
            snap.elements.get(id),
            snap.elements.get("desktop.settings.scroll"),
        ) {
            let (e, p) = (element.bounds, pane.bounds);
            if e.y >= p.y && e.y + e.height <= p.y + p.height {
                return Ok(());
            }
        }
        scroll_settings(session, 120.0)?;
    }
    bail!("settings gallery: {id} never came into view")
}

/// Saves one frame and adds its frame audit violations to `violations`.
pub(super) fn capture(
    session: &super::DesktopSession,
    out_dir: &std::path::Path,
    name: &str,
    violations: &mut Vec<String>,
) -> Result<()> {
    // A frame can start the loads of the page it shows, and the scroll range of the settings
    // page follows the layout of the frame before it: render, settle, and render again.
    let rerender = || {
        session
            .app
            .update(|cx| session.window_handle.update(cx, |_, _, cx| cx.notify()))
    };
    rerender()?;
    session.frame()?;
    session.platform.run_until_parked();
    rerender()?;
    session.frame()?;
    rerender()?;
    let snap = session.frame()?;
    violations.extend(
        audit_frame_snapshot(&snap)
            .into_iter()
            .map(|v| format!("{name}: frame-audit {v:?}")),
    );
    session.render_png(&out_dir.join(format!("{name}.png")))?;
    Ok(())
}

fn cloud_session(
    theme: ThemeMode,
    cloud: &GalleryCloud,
    owner: bool,
    billing: Option<GalleryBilling>,
) -> Result<super::DesktopSession> {
    let mut cloud_state = DesktopAppState::seed_showcase(theme, "2026-12-08");
    cloud_state.editor_settings.auto_title_new_doc = true;
    let session = start_session(1280, 800, 1.0, cloud_state)?;
    session.app.update(|cx| {
        session.window_handle.update(cx, |view, _, cx| {
            let desktop_cloud = DesktopCloud::new(
                PlatformKind::Desktop,
                demo_origin(),
                Box::new(cloud.clone()),
                Box::new(cloud.clone()),
                Box::new(cloud.clone()),
            );
            let desktop_cloud = match billing {
                Some(billing) => desktop_cloud.with_billing(Box::new(billing)),
                None => desktop_cloud,
            };
            view.attach_cloud(desktop_cloud, cx);
            view.attach_collab_ports(
                DesktopCollabPorts {
                    members: Some(if owner {
                        Box::new(OwnerMembers(GalleryMembers))
                    } else {
                        Box::new(GalleryMembers)
                    }),
                    blob_management: Some(std::rc::Rc::new(|| {
                        Box::new(GalleryBlobs) as Box<dyn BlobManagementPort>
                    })),
                    ..Default::default()
                },
                cx,
            );
        })
    })?;
    session.platform.run_until_parked();
    session.app.update(|cx| {
        session.window_handle.update(cx, |view, _, cx| {
            view.select_cloud_workspace(
                demo_scope(),
                "ws-collab".into(),
                "Product Design".into(),
                cx,
            );
        })
    })?;
    session.platform.run_until_parked();
    session.app.update(|cx| {
        session.window_handle.update(cx, |view, _, cx| {
            view.state_mut().open_settings();
            view.load_workspace_members(true, cx);
            cx.notify();
        })
    })?;
    session.platform.run_until_parked();
    Ok(session)
}

pub(super) fn run_settings_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    let live_doc = build_snapshot(
        "doc-spec",
        "Settings Preview Doc",
        &["Settings verification document."],
    );
    let mut violations = Vec::new();

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let cloud = GalleryCloud {
            signed_in: true,
            live_doc_bytes: live_doc.clone(),
        };
        // 1. A member of a cloud workspace: Account, Notifications, Editor, Shortcuts, Preference.
        let session = cloud_session(theme, &cloud, false, None)?;
        let shot = |name: &str, violations: &mut Vec<String>| {
            capture(
                &session,
                &out_dir,
                &format!("settings-{name}-{tag}"),
                violations,
            )
        };

        click_snap(&session, "desktop.settings.appearance")?;
        session.platform.run_until_parked();
        shot("appearance", &mut violations)?;
        click_snap(&session, "desktop.settings.account")?;
        session.platform.run_until_parked();
        shot("account", &mut violations)?;
        reveal(&session, "desktop.settings.account.delete")?;
        shot("account-bottom", &mut violations)?;

        // The deletion confirmation, filled in, and the team workspace refusal.
        click_snap(&session, "desktop.settings.account.delete")?;
        session.platform.run_until_parked();
        shot("delete-account", &mut violations)?;
        let mut window = session.headless_win.clone();
        if let Some(mut input) = window.take_input_handler() {
            input.replace_text_in_range(None, DEMO_EMAIL);
            window.set_input_handler(input);
        }
        session.platform.run_until_parked();
        shot("delete-account-filled", &mut violations)?;
        click_snap(&session, "desktop.settings.account.delete_confirm.confirm")?;
        session.platform.run_until_parked();
        shot("delete-account-team-owner", &mut violations)?;
        click_snap(&session, "desktop.settings.account.delete_confirm.confirm")?;

        click_snap(&session, "desktop.settings.notifications")?;
        session.platform.run_until_parked();
        shot("notifications", &mut violations)?;

        click_snap(&session, "desktop.settings.editor")?;
        shot("editor", &mut violations)?;
        reveal(
            &session,
            "desktop.settings.editor.edgeless_note.border_size",
        )?;
        shot("editor-edgeless-note", &mut violations)?;
        reveal(&session, "desktop.settings.editor.edgeless_text.align")?;
        shot("editor-edgeless-text", &mut violations)?;
        reveal(&session, "desktop.settings.editor.edgeless_frame.bg")?;
        shot("editor-edgeless-note-text-frame", &mut violations)?;
        reveal(&session, "desktop.settings.editor.edgeless_mindmap.layout")?;
        shot("editor-edgeless-pen-mindmap", &mut violations)?;
        for style in ["1", "2", "3", "4"] {
            click_shown(&session, "desktop.settings.editor.edgeless_mindmap.style")?;
            click_shown(
                &session,
                &format!("desktop.settings.editor.edgeless_mindmap.style.{style}"),
            )?;
            shot(&format!("editor-mindmap-style-{style}"), &mut violations)?;
        }
        reveal(&session, "desktop.settings.editor.edgeless_shape.align")?;
        click_shown(
            &session,
            "desktop.settings.editor.edgeless_shape.font_family",
        )?;
        shot("editor-edgeless-shape-dropdown", &mut violations)?;
        click_shown(
            &session,
            "desktop.settings.editor.edgeless_shape.font_family",
        )?;
        reveal(&session, "desktop.settings.editor.edgeless_connector.align")?;
        click_shown(
            &session,
            "desktop.settings.editor.edgeless_connector.style.general",
        )?;
        shot("editor-edgeless-connector", &mut violations)?;

        click_snap(&session, "desktop.settings.shortcuts")?;
        shot("shortcuts", &mut violations)?;

        click_snap(&session, "desktop.settings.preference")?;
        session.platform.run_until_parked();
        shot("preference-cloud", &mut violations)?;

        // 2. The owner of a cloud workspace: storage quota and sharing switches.
        let owner = cloud_session(theme, &cloud, true, None)?;
        click_snap(&owner, "desktop.settings.preference")?;
        owner.platform.run_until_parked();
        reveal(&owner, "desktop.settings.preference.storage.details")?;
        capture(
            &owner,
            &out_dir,
            &format!("settings-preference-owner-{tag}"),
            &mut violations,
        )?;
        // The Storage page of a cloud workspace lists and deletes no blob.
        click_snap(&owner, "desktop.settings.storage")?;
        owner.platform.run_until_parked();
        reveal(&owner, "desktop.settings.storage.unused_blobs.blocked")?;
        capture(
            &owner,
            &out_dir,
            &format!("settings-storage-cloud-{tag}"),
            &mut violations,
        )?;

        // 4. Billing: an account with a plan and a paged history in several currencies, an
        // account on the Free plan with past invoices, a team workspace, and the license of a
        // self-hosted workspace with and without an installed license.
        let paid = GalleryBilling {
            deployment: ServerDeployment::Cloud,
            subscribed: true,
            licensed: true,
        };
        let billing = cloud_session(theme, &cloud, true, Some(paid))?;
        let shot = |name: &str, violations: &mut Vec<String>| {
            capture(
                &billing,
                &out_dir,
                &format!("settings-{name}-{tag}"),
                violations,
            )
        };
        click_shown(&billing, "desktop.settings.billing")?;
        billing.platform.run_until_parked();
        shot("billing-account", &mut violations)?;
        reveal(&billing, "desktop.settings.billing.pagination")?;
        shot("billing-account-history", &mut violations)?;
        click_shown(&billing, "desktop.settings.billing.next")?;
        billing.platform.run_until_parked();
        reveal(&billing, "desktop.settings.billing.pagination")?;
        shot("billing-account-page-2", &mut violations)?;
        click_shown(&billing, "desktop.settings.workspace_billing")?;
        billing.platform.run_until_parked();
        shot("billing-team-workspace", &mut violations)?;

        for (config, page, name) in [
            (
                GalleryBilling {
                    subscribed: false,
                    ..paid
                },
                "desktop.settings.billing",
                "billing-account-free",
            ),
            (
                GalleryBilling {
                    deployment: ServerDeployment::Selfhosted,
                    ..paid
                },
                "desktop.settings.license",
                "license-active",
            ),
            (
                GalleryBilling {
                    deployment: ServerDeployment::Selfhosted,
                    licensed: false,
                    ..paid
                },
                "desktop.settings.license",
                "license-none",
            ),
        ] {
            let session = cloud_session(theme, &cloud, true, Some(config))?;
            click_shown(&session, page)?;
            session.platform.run_until_parked();
            let name = format!("settings-{name}-{tag}");
            capture(&session, &out_dir, &name, &mut violations)?;
        }

        // 3. Local Workspace Preference page (Enable AFFiNE Cloud)
        let local = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        local.app.update(|cx| {
            local.window_handle.update(cx, |view, _, cx| {
                view.state_mut().open_settings();
                cx.notify();
            })
        })?;
        local.platform.run_until_parked();
        click_snap(&local, "desktop.settings.preference")?;
        capture(
            &local,
            &out_dir,
            &format!("settings-preference-local-{tag}"),
            &mut violations,
        )?;
        // The storage of a local workspace: its use, the backup export, and the unused blobs.
        click_snap(&local, "desktop.settings.storage")?;
        local.platform.run_until_parked();
        capture(
            &local,
            &out_dir,
            &format!("settings-storage-local-{tag}"),
            &mut violations,
        )?;
        // The same page in Simplified Chinese.
        local.app.update(|cx| {
            local.window_handle.update(cx, |view, _, cx| {
                view.state_mut().display_language = "zh-Hans".to_owned();
                cx.notify();
            })
        })?;
        local.platform.run_until_parked();
        capture(
            &local,
            &out_dir,
            &format!("settings-storage-local-zh-hans-{tag}"),
            &mut violations,
        )?;

        backup::capture_backup_gallery(&out_dir, theme, tag, &mut violations)?;
    }

    if !violations.is_empty() {
        for violation in &violations {
            eprintln!("{violation}");
        }
        bail!(
            "settings gallery: {} frame audit violations",
            violations.len()
        );
    }
    Ok(())
}
