//! Accessibility nodes of the collaboration sheets (`Members`, the invitation, `Share`, and
//! `History`). The IDs match the controls that `MobileShellView::perform_collab_a11y_action`
//! activates.

use affine_client::AccessibilityRole;

use crate::{
    state::{
        INVITE_LINK_TTLS, LeaveStep, MobileAppState, MobileSheet, RestoreStep, member_display_name,
        role_label, ttl_key, ttl_label,
    },
    strings::MobileStrings,
};

type Row = (String, String, bool, f32);

fn row(id: impl Into<String>, name: impl Into<String>, selected: bool) -> Row {
    (id.into(), name.into(), selected, 44.0)
}

pub(super) fn append_collab_sheet_a11y_nodes(
    state: &MobileAppState,
    strings: &MobileStrings,
    intro_nodes: &mut Vec<(String, AccessibilityRole, String, f32)>,
    cols: &mut Vec<Vec<Row>>,
) -> Vec<String> {
    let c = strings.collab;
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
                    c.invite_email_placeholder.into(),
                    44.0,
                ));
                rows.push(row("mobile.sheet.members.invite_btn", c.invite_send, false));
                if panel.invite_link.is_some() {
                    rows.push(row(
                        "mobile.sheet.members.link_copy",
                        c.invite_link_copy,
                        false,
                    ));
                    rows.push(row(
                        "mobile.sheet.members.link_revoke",
                        c.invite_link_revoke,
                        false,
                    ));
                } else {
                    for ttl in INVITE_LINK_TTLS {
                        rows.push(row(
                            format!("mobile.sheet.members.ttl.{}", ttl_key(ttl)),
                            ttl_label(ttl, c),
                            ttl == panel.link_ttl,
                        ));
                    }
                    rows.push(row(
                        "mobile.sheet.members.link_create",
                        c.invite_link_create,
                        false,
                    ));
                }
            }
            // Leave space for member actions, pagination, and the leave controls.
            rows.reserve_exact(panel.members.len() + 8);
            for (idx, member) in panel.members.iter().enumerate() {
                let id = format!("mobile.sheet.members.member.{idx}");
                let name = member_display_name(member, c);
                let role = role_label(member.role, c);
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
                            action.label(c),
                            false,
                        ));
                    }
                }
            }
            if panel.has_more {
                rows.push(row("mobile.sheet.members.load_more", c.load_more, false));
            }
            if panel.can_leave() {
                match panel.leave {
                    None => rows.push(row(
                        "mobile.sheet.members.leave_btn",
                        c.leave_workspace,
                        false,
                    )),
                    Some(LeaveStep::Confirm) => {
                        rows.push(row(
                            "mobile.sheet.members.leave.confirm",
                            c.confirm_action,
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.members.leave_btn",
                            strings.cancel_label,
                            false,
                        ));
                    }
                    Some(LeaveStep::Unsynced { .. }) => {
                        rows.push(row("mobile.sheet.members.leave.wait", c.leave_wait, false));
                        rows.push(row(
                            "mobile.sheet.members.leave.save_local",
                            c.leave_save_local,
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.members.leave.discard",
                            c.leave_discard,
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
                    result.text(c, &panel.workspace_label()),
                    40.0,
                ));
            }
            if panel.result.as_ref().is_none_or(|r| !r.is_final()) {
                let label = if state.account_for_origin(&panel.origin).is_some() {
                    c.invite_accept
                } else {
                    c.invite_sign_in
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
                    c.anyone_with_link,
                    if share.public {
                        c.access_read_only
                    } else {
                        c.access_no_access
                    }
                ),
                panel.access_menu_open,
                44.0,
            ));
            if panel.access_menu_open {
                rows.push(row(
                    "mobile.sheet.share.access.no_access",
                    c.access_no_access,
                    !share.public,
                ));
                rows.push(row(
                    "mobile.sheet.share.access.read_only",
                    c.access_read_only,
                    share.public,
                ));
            }
            rows.push(row("mobile.sheet.share.copy_link", c.copy_link, false));
        }
        MobileSheet::History => {
            let Some(panel) = &state.collab.history else {
                return disabled;
            };
            if busy {
                disabled.extend(
                    [
                        "load_more",
                        "restore_btn",
                        "restore_cancel",
                        "restore_confirm",
                    ]
                    .map(|id| format!("mobile.sheet.history.{id}")),
                );
            }
            for (idx, entry) in panel.entries.iter().enumerate() {
                rows.push(row(
                    format!("mobile.sheet.history.entry.{idx}"),
                    crate::views::format_utc_ms(entry.timestamp_ms),
                    panel.selected == Some(idx),
                ));
            }
            if panel.has_more {
                rows.push(row("mobile.sheet.history.load_more", c.load_more, false));
            }
            if panel.preview.current().is_some() {
                rows.push(row(
                    "mobile.sheet.history.tab.preview",
                    c.history_preview,
                    panel.tab == crate::state::HistoryTab::Preview,
                ));
                rows.push(row(
                    "mobile.sheet.history.tab.changes",
                    c.history_changes,
                    panel.tab == crate::state::HistoryTab::Changes,
                ));
                match panel.restore {
                    RestoreStep::Idle => rows.push(row(
                        "mobile.sheet.history.restore_btn",
                        c.history_restore,
                        false,
                    )),
                    RestoreStep::Confirm | RestoreStep::Restoring => {
                        rows.push(row(
                            "mobile.sheet.history.restore_cancel",
                            strings.cancel_label,
                            false,
                        ));
                        rows.push(row(
                            "mobile.sheet.history.restore_confirm",
                            c.history_restore,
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
