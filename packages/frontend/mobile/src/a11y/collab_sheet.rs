//! Accessibility nodes of the collaboration sheets (`Members`, the invitation, `Share`, and
//! `History`). The IDs match the controls that `MobileShellView::perform_collab_a11y_action`
//! activates.

use affine_client::AccessibilityRole;
use affine_i18n::Key;
use ui_i18n::Locale;

use crate::state::{
    INVITE_LINK_TTLS, LeaveStep, MobileAppState, MobileSheet, RestoreStep, member_display_name,
    role_label, ttl_key, ttl_label,
};

type Row = (String, String, bool, f32);

fn row(id: impl Into<String>, name: impl Into<String>, selected: bool) -> Row {
    (id.into(), name.into(), selected, 44.0)
}

pub(super) fn append_collab_sheet_a11y_nodes(
    state: &MobileAppState,
    locale: Locale,
    intro_nodes: &mut Vec<(String, AccessibilityRole, String, f32)>,
    cols: &mut Vec<Vec<Row>>,
) -> Vec<String> {
    let busy = state.collab.is_busy();
    let mut rows = Vec::new();
    let mut disabled = Vec::new();
    match state.active_sheet {
        MobileSheet::Members => {
            let Some(panel) = &state.collab.members else {
                return disabled;
            };
            if panel.can_invite() {
                intro_nodes.push((
                    "mobile.sheet.members.invite_field".into(),
                    AccessibilityRole::TextField,
                    Key::MobileCollabInviteEmailPlaceholder.t(locale).into(),
                    44.0,
                ));
                rows.push(row(
                    "mobile.sheet.members.invite_btn",
                    Key::MobileCollabInviteSend.t(locale),
                    false,
                ));
                if panel.invite_link.is_some() {
                    rows.push(row(
                        "mobile.sheet.members.link_copy",
                        Key::MobileCollabInviteLinkCopy.t(locale),
                        false,
                    ));
                    rows.push(row(
                        "mobile.sheet.members.link_revoke",
                        Key::MobileCollabInviteLinkRevoke.t(locale),
                        false,
                    ));
                } else {
                    for ttl in INVITE_LINK_TTLS {
                        rows.push(row(
                            format!("mobile.sheet.members.ttl.{}", ttl_key(ttl)),
                            ttl_label(ttl, locale),
                            ttl == panel.link_ttl,
                        ));
                    }
                    rows.push(row(
                        "mobile.sheet.members.link_create",
                        Key::MobileCollabInviteLinkCreate.t(locale),
                        false,
                    ));
                }
            }
            // Leave space for member actions, pagination, and the leave controls.
            rows.reserve_exact(panel.members.len() + 8);
            for (idx, member) in panel.members.iter().enumerate() {
                let id = format!("mobile.sheet.members.member.{idx}");
                let name = member_display_name(member, locale);
                let role = role_label(member.role, locale);
                let selected = panel.selected == Some(idx);
                let mut label = String::with_capacity(name.len() + " · ".len() + role.len());
                label.push_str(name);
                label.push_str(" · ");
                label.push_str(role);
                rows.push(row(id, label, selected));
                if selected {
                    for action in panel.actions(idx) {
                        rows.push(row(
                            format!("mobile.sheet.members.member.{idx}.{}", action.key()),
                            action.label(locale),
                            false,
                        ));
                    }
                }
            }
            if panel.has_more {
                rows.push(row(
                    "mobile.sheet.members.load_more",
                    Key::MobileCollabLoadMore.t(locale),
                    false,
                ));
            }
            if panel.can_leave() {
                match panel.leave {
                    None => rows.push(row(
                        "mobile.sheet.members.leave_btn",
                        Key::MobileCollabLeaveWorkspace.t(locale),
                        false,
                    )),
                    Some(LeaveStep::Confirm) => {
                        rows.push(row(
                            "mobile.sheet.members.leave.confirm",
                            Key::MobileCollabConfirmAction.t(locale),
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.members.leave_btn",
                            Key::MobileShellCancelLabel.t(locale),
                            false,
                        ));
                    }
                    Some(LeaveStep::Unsynced { .. }) => {
                        rows.push(row(
                            "mobile.sheet.members.leave.wait",
                            Key::MobileCollabLeaveWait.t(locale),
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.members.leave.save_local",
                            Key::MobileCollabLeaveSaveLocal.t(locale),
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.members.leave.discard",
                            Key::MobileCollabLeaveDiscard.t(locale),
                            false,
                        ));
                    }
                }
            }
        }
        MobileSheet::InviteAccept => {
            let Some(panel) = &state.collab.invite else {
                return disabled;
            };
            if let Some(result) = &panel.result {
                intro_nodes.push((
                    "mobile.sheet.invite.result".into(),
                    AccessibilityRole::Status,
                    result.text(locale, &panel.workspace_label()),
                    40.0,
                ));
            }
            if panel.result.as_ref().is_none_or(|r| !r.is_final()) {
                let label = if state.account_for_origin(&panel.origin).is_some() {
                    Key::MobileCollabInviteAccept.t(locale)
                } else {
                    Key::MobileCollabInviteSignIn.t(locale)
                };
                rows.push(row("mobile.sheet.invite.accept_btn", label, false));
            }
        }
        MobileSheet::Share => {
            let Some(panel) = &state.collab.share else {
                return disabled;
            };
            let Some(share) = &panel.share else {
                return disabled;
            };
            let can_toggle = if share.public {
                share.can_unpublish
            } else {
                share.can_publish
            };
            if busy || !can_toggle {
                disabled.push("mobile.sheet.share.access_trigger".to_string());
            }
            if busy || !share.can_unpublish {
                disabled.push("mobile.sheet.share.access.no_access".to_string());
            }
            if busy || !share.can_publish {
                disabled.push("mobile.sheet.share.access.read_only".to_string());
            }
            if busy {
                disabled.push("mobile.sheet.share.copy_link".to_string());
            }
            rows.push((
                "mobile.sheet.share.access_trigger".into(),
                format!(
                    "{}: {}",
                    Key::MobileCollabAnyoneWithLink.t(locale),
                    if share.public {
                        Key::MobileCollabAccessReadOnly.t(locale)
                    } else {
                        Key::MobileCollabAccessNoAccess.t(locale)
                    }
                ),
                panel.access_menu_open,
                44.0,
            ));
            if panel.access_menu_open {
                rows.push(row(
                    "mobile.sheet.share.access.no_access",
                    Key::MobileCollabAccessNoAccess.t(locale),
                    !share.public,
                ));
                rows.push(row(
                    "mobile.sheet.share.access.read_only",
                    Key::MobileCollabAccessReadOnly.t(locale),
                    share.public,
                ));
            }
            rows.push(row(
                "mobile.sheet.share.copy_link",
                Key::MobileCollabCopyLink.t(locale),
                false,
            ));
        }
        MobileSheet::History => {
            let Some(panel) = &state.collab.history else {
                return disabled;
            };
            let can_restore = state.can_restore_history();
            if busy {
                disabled.extend(
                    ["load_more", "restore_cancel"].map(|id| format!("mobile.sheet.history.{id}")),
                );
            }
            if busy || !can_restore {
                disabled.extend(
                    ["restore_btn", "restore_confirm"]
                        .map(|id| format!("mobile.sheet.history.{id}")),
                );
            }
            for (idx, entry) in panel.entries.iter().enumerate() {
                rows.push(row(
                    format!("mobile.sheet.history.entry.{idx}"),
                    crate::views::format_local_ms(entry.timestamp_ms, state.utc_offset_minutes),
                    panel.selected == Some(idx),
                ));
            }
            if panel.has_more {
                rows.push(row(
                    "mobile.sheet.history.load_more",
                    Key::MobileCollabLoadMore.t(locale),
                    false,
                ));
            }
            if panel.preview.current().is_some() {
                rows.push(row(
                    "mobile.sheet.history.tab.preview",
                    Key::MobileCollabHistoryPreview.t(locale),
                    panel.tab == crate::state::HistoryTab::Preview,
                ));
                rows.push(row(
                    "mobile.sheet.history.tab.changes",
                    Key::MobileCollabHistoryChanges.t(locale),
                    panel.tab == crate::state::HistoryTab::Changes,
                ));
                match panel.restore {
                    RestoreStep::Idle => rows.push(row(
                        "mobile.sheet.history.restore_btn",
                        Key::MobileCollabHistoryRestore.t(locale),
                        false,
                    )),
                    RestoreStep::Confirm | RestoreStep::Restoring => {
                        rows.push(row(
                            "mobile.sheet.history.restore_cancel",
                            Key::MobileShellCancelLabel.t(locale),
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.history.restore_confirm",
                            Key::MobileCollabHistoryRestore.t(locale),
                            false,
                        ));
                    }
                }
            }
        }
        _ => return disabled,
    }
    if busy
        && matches!(
            state.active_sheet,
            MobileSheet::Members | MobileSheet::InviteAccept
        )
    {
        disabled.extend(
            rows.iter()
                .map(|(id, ..)| id.clone())
                .filter(|id| !id.contains(".ttl.")),
        );
    }
    cols.push(rows);
    disabled
}
