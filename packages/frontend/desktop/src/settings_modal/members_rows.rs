//! Member row and confirmation banner helpers for `settings_modal/members.rs`.

use affine_client::remote::{
    MemberActionPermissions, MemberInviteStatus, WorkspaceCapabilities, WorkspaceMember,
    WorkspaceRole,
};
use ui::{
    Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{MODAL_ID, SettingsModal, controls::section};
use crate::{
    DesktopFlexExt, DesktopPalette,
    cloud::{LeaveWorkspaceChoice, collab::MemberConfirm, view::action_button},
};

const AVATAR_SIZE: f32 = 28.0;
const ROW_PADDING: f32 = 12.0;
const ACTION_HEIGHT: f32 = 34.0;
const ACTION_GAP: f32 = 8.0;

fn row_permissions(
    member: &WorkspaceMember,
    caps: Option<&WorkspaceCapabilities>,
) -> MemberActionPermissions {
    let (Some(caps), Some(_)) = (caps, member.user_id.as_ref()) else {
        return MemberActionPermissions::default();
    };
    let changeable = matches!(
        member.role,
        WorkspaceRole::Admin | WorkspaceRole::Collaborator
    );
    MemberActionPermissions {
        can_approve: caps.users_manage
            && matches!(
                member.status,
                MemberInviteStatus::UnderReview | MemberInviteStatus::Pending
            ),
        can_make_admin: caps.administrators_manage && member.role == WorkspaceRole::Collaborator,
        can_make_collaborator: caps.administrators_manage && member.role == WorkspaceRole::Admin,
        can_transfer_owner: caps.transfer_owner && changeable,
        can_remove: caps.users_manage && member.role != WorkspaceRole::Owner,
    }
}

/// The empty action container still takes the gap above it.
pub(super) fn member_row_height(
    member: &WorkspaceMember,
    caps: Option<&WorkspaceCapabilities>,
) -> f32 {
    const LINE_HEIGHT: f32 = 22.0;
    let header = if member
        .email
        .as_deref()
        .is_some_and(|email| !email.is_empty())
    {
        2.0 * LINE_HEIGHT
    } else {
        AVATAR_SIZE
    };
    let actions = if row_permissions(member, caps).is_empty() {
        0.0
    } else {
        ACTION_HEIGHT
    };
    2.0 + 2.0 * ROW_PADDING + header + ACTION_GAP + actions
}

fn member_action_button(
    id: impl Into<SharedString>,
    label: &str,
    palette: DesktopPalette,
    primary: bool,
    disabled: bool,
) -> Stateful<Div> {
    action_button(id, label, palette, primary, disabled)
        .whitespace_nowrap()
        .flex_shrink(0.0)
        .h(px(ACTION_HEIGHT))
}

impl SettingsModal {
    pub(super) fn render_member_row(
        &self,
        idx: usize,
        member: &WorkspaceMember,
        caps: Option<&WorkspaceCapabilities>,
        busy: bool,
        palette: DesktopPalette,
    ) -> Div {
        let display_name = member
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(member.email.as_deref())
            .unwrap_or("Member")
            .to_owned();
        let subtitle = member.email.clone().unwrap_or_default();
        let initial = display_name
            .trim()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().collect::<String>())
            .unwrap_or_else(|| "?".to_owned());
        let role_label = match member.role {
            WorkspaceRole::Owner => "Owner",
            WorkspaceRole::Admin => "Admin",
            WorkspaceRole::Collaborator => "Collaborator",
            WorkspaceRole::External => "External",
        };
        let status_label = match member.status {
            MemberInviteStatus::Accepted => None,
            MemberInviteStatus::Pending => Some("Pending"),
            MemberInviteStatus::UnderReview => Some("Under review"),
            MemberInviteStatus::NeedMoreSeat => Some("Needs seat"),
            MemberInviteStatus::NeedMoreSeatAndReview => Some("Needs seat & review"),
            MemberInviteStatus::AllocatingSeat => Some("Allocating seat"),
        };

        let mut badges = div()
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.bg_pill)
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child(role_label),
            );
        if let Some(status) = status_label {
            badges = badges.child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.accent_soft)
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .text_color(palette.accent)
                    .child(status),
            );
        }

        let mut actions = div().flex().items_center().gap(px(6.0)).min_w_0();
        let permissions = row_permissions(member, caps);
        if let Some(user_id) = member.user_id.as_ref() {
            if permissions.can_approve {
                let uid = user_id.clone();
                let shell = self.shell.downgrade();
                actions = actions.child(
                    member_action_button(
                        format!("desktop.settings.members.approve.{idx}"),
                        "Approve",
                        palette,
                        true,
                        busy,
                    )
                    .on_click(move |_, _, app| {
                        let _ =
                            shell.update(app, |s, cx| s.approve_workspace_member(uid.clone(), cx));
                    }),
                );
            }
            if let Some(next_role) = permissions.role_update() {
                let label = if next_role == WorkspaceRole::Admin {
                    "Make admin"
                } else {
                    "Demote"
                };
                let uid = user_id.clone();
                let shell = self.shell.downgrade();
                actions = actions.child(
                    member_action_button(
                        format!("desktop.settings.members.role.{idx}"),
                        label,
                        palette,
                        false,
                        busy,
                    )
                    .on_click(move |_, _, app| {
                        let _ = shell.update(app, |s, cx| {
                            s.update_workspace_member_role(uid.clone(), next_role, cx)
                        });
                    }),
                );
            }
            if permissions.can_transfer_owner {
                let uid = user_id.clone();
                let target_label = display_name.clone();
                let shell = self.shell.downgrade();
                actions = actions.child(
                    member_action_button(
                        format!("desktop.settings.members.transfer.{idx}"),
                        "Transfer",
                        palette,
                        false,
                        busy,
                    )
                    .on_click(move |_, _, app| {
                        let _ = shell.update(app, |s, cx| {
                            s.request_transfer_ownership(uid.clone(), target_label.clone(), cx)
                        });
                    }),
                );
            }
            if permissions.can_remove {
                let uid = user_id.clone();
                let target_label = display_name.clone();
                let shell = self.shell.downgrade();
                actions = actions.child(
                    member_action_button(
                        format!("desktop.settings.members.remove.{idx}"),
                        "Remove",
                        palette,
                        false,
                        busy,
                    )
                    .text_color(palette.danger)
                    .on_click(move |_, _, app| {
                        let _ = shell.update(app, |s, cx| {
                            s.request_revoke_member(uid.clone(), target_label.clone(), cx)
                        });
                    }),
                );
            }
        }
        let actions = if permissions.is_empty() {
            actions.into_any_element()
        } else {
            let mut actions = actions.id(("member-actions", idx));
            actions.style().overflow.x = Some(ui::Overflow::Scroll);
            actions.style().restrict_scroll_to_axis = Some(true);
            actions.into_any_element()
        };

        div()
            .snapshot(
                ui::snap_id!("desktop.settings.members.row.{idx}"),
                Some(MODAL_ID),
            )
            .w_full()
            .p(px(ROW_PADDING))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .gap(px(ACTION_GAP))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.0))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(AVATAR_SIZE))
                                    .flex_shrink(0.0)
                                    .rounded(px(14.0))
                                    .bg(palette.accent_soft)
                                    .text_color(palette.text_primary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(initial),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(display_name),
                                    )
                                    .children((!subtitle.is_empty()).then(|| {
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(palette.text_secondary)
                                            .truncate()
                                            .child(subtitle)
                                    })),
                            ),
                    )
                    .child(badges),
            )
            .child(actions)
    }

    pub(super) fn render_member_confirm(
        &self,
        confirm: MemberConfirm,
        busy: bool,
        palette: DesktopPalette,
    ) -> Div {
        let cancel_shell = self.shell.downgrade();
        let card = div()
            .snapshot("desktop.settings.members.confirm", Some(MODAL_ID))
            .w_full()
            .p(px(14.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border_strong)
            .bg(palette.bg_surface)
            .flex()
            .flex_col()
            .gap(px(10.0));

        let body = match confirm {
            MemberConfirm::TransferOwnership { label, .. } => {
                let confirm_shell = self.shell.downgrade();
                card.child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Transfer workspace ownership"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "Make {label} the owner of this workspace? Your role will change to Admin."
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            action_button(
                                "desktop.settings.members.confirm_ok",
                                "Confirm transfer",
                                palette,
                                true,
                                busy,
                            )
                            .on_click(move |_, _, app| {
                                let _ = confirm_shell
                                    .update(app, |s, cx| s.confirm_member_action(cx));
                            }),
                        )
                        .child(
                            action_button(
                                "desktop.settings.members.confirm_cancel",
                                "Cancel",
                                palette,
                                false,
                                busy,
                            )
                            .on_click(move |_, _, app| {
                                let _ = cancel_shell
                                    .update(app, |s, cx| s.cancel_member_confirm(cx));
                            }),
                        ),
                )
            }
            MemberConfirm::RevokeMember { label, .. } => {
                let confirm_shell = self.shell.downgrade();
                card.child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Remove member"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "Remove {label} from this workspace? They will lose access immediately."
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            action_button(
                                "desktop.settings.members.confirm_ok",
                                "Confirm remove",
                                palette,
                                true,
                                busy,
                            )
                            .on_click(move |_, _, app| {
                                let _ =
                                    confirm_shell.update(app, |s, cx| s.confirm_member_action(cx));
                            }),
                        )
                        .child(
                            action_button(
                                "desktop.settings.members.confirm_cancel",
                                "Cancel",
                                palette,
                                false,
                                busy,
                            )
                            .on_click(move |_, _, app| {
                                let _ =
                                    cancel_shell.update(app, |s, cx| s.cancel_member_confirm(cx));
                            }),
                        ),
                )
            }
            MemberConfirm::LeaveGuard {
                pending_count,
                waiting,
                ..
            } => {
                let mut rows = div().flex().flex_col().gap(px(8.0));
                if !waiting {
                    for (id, label, primary, choice) in [
                        (
                            "desktop.settings.members.leave_wait",
                            "Wait until synced",
                            true,
                            LeaveWorkspaceChoice::WaitUntilSynced,
                        ),
                        (
                            "desktop.settings.members.leave_copy",
                            "Save local copy & leave",
                            false,
                            LeaveWorkspaceChoice::SaveLocalCopyThenLeave,
                        ),
                        (
                            "desktop.settings.members.leave_discard",
                            "Discard unsynced changes & leave",
                            false,
                            LeaveWorkspaceChoice::DiscardUnsyncedAndLeave,
                        ),
                    ] {
                        let shell = self.shell.downgrade();
                        rows =
                            rows.child(action_button(id, label, palette, primary, busy).on_click(
                                move |_, _, app| {
                                    let _ = shell
                                        .update(app, |s, cx| s.resolve_leave_workspace(choice, cx));
                                },
                            ));
                    }
                    rows = rows.child(
                        action_button(
                            "desktop.settings.members.confirm_cancel",
                            "Cancel",
                            palette,
                            false,
                            busy,
                        )
                        .on_click(move |_, _, app| {
                            let _ = cancel_shell.update(app, |s, cx| s.cancel_member_confirm(cx));
                        }),
                    );
                }
                card.child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Unsynced local edits"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(if waiting {
                            format!("Waiting for {pending_count} local changes to sync...")
                        } else {
                            format!(
                                "{pending_count} local changes have not synced yet. Choose how to proceed before leaving."
                            )
                        }),
                )
                .child(rows)
            }
        };

        section(None, [body], palette)
    }
}
