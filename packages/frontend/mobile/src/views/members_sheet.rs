//! `Members` sheet (members, invitations by email, the invitation link, member actions, and
//! `Leave workspace`) and the invitation sheet that an invitation link opens. Each control
//! appears only when the server capabilities allow it.

use ui::{Context, Direction, FocusHandle, IntoElement, ParentElement, Styled, Window, div, px};
use ui_kit::LogicalStyled;

use crate::state::{
    CLOUD_FIELD_TEXT_SIZE, INVITE_LINK_TTLS, InviteResult, LeaveStep, MembersPanel, MobileAppState,
    SignInField, avatar_initials, member_display_name, role_label, status_label, ttl_key,
    ttl_label,
};
use crate::strings::MobileStrings;

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{
        ButtonKind, Segment, avatar, badge, button, card, cell, column, heading, message_line,
        note, segmented, tappable,
    },
    field_text::LineText,
    format_utc_ms, row_dir,
    sign_in_sheet::{CloudFieldSpec, render_cloud_field},
};

const MEMBERS: &str = "mobile.sheet.members";

#[allow(clippy::too_many_arguments)]
pub(super) fn render_members_content(
    state: &MobileAppState,
    accepts_input: bool,
    (text_focus, focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let c = strings.collab;
    let Some(panel) = &state.collab.members else {
        return column().into_any_element();
    };
    let mut body = column().child(
        row_dir(dir)
            .w_full()
            .gap(px(8.0))
            .px(px(4.0))
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(15.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(panel.workspace_name.clone()),
            )
            .child(
                div()
                    .flex_shrink(0.0)
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(panel.count_label(c)),
            ),
    );

    if panel.can_invite() {
        let field = render_cloud_field(
            CloudFieldSpec {
                id: "mobile.sheet.members.invite_field",
                which: SignInField::Email,
                placeholder: c.invite_email_placeholder,
                focused,
                line: LineText::from_field_state(
                    &state.collab.invite_email,
                    CLOUD_FIELD_TEXT_SIZE,
                    focused,
                    false,
                ),
                scroll: state.collab.invite_email.scroll,
                scroll_slot: |s| &mut s.collab.invite_email.scroll,
            },
            accepts_input,
            text_focus,
            palette,
            dir,
            a11y_bounds,
            window,
            cx,
        );
        let invite = button(
            format!("{MEMBERS}.invite_btn"),
            c.invite_send,
            ButtonKind::Primary,
            state.collab.invite_email.text.trim().is_empty(),
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        )
        .w(px(88.0));
        body = body
            .child(heading(c.invite_heading, palette, dir))
            .child(
                row_dir(dir)
                    .w_full()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(0.0)).child(field))
                    .child(invite),
            )
            .child(heading(c.invite_link_heading, palette, dir))
            .child(invite_link_card(
                panel,
                accepts_input,
                palette,
                dir,
                strings,
                a11y_bounds,
                cx,
            ));
    }

    body = body.child(heading(c.members_title, palette, dir));
    let mut list = card(palette);
    for idx in 0..panel.members.len() {
        list = list.child(member_row(
            panel,
            idx,
            accepts_input,
            palette,
            dir,
            strings,
            a11y_bounds,
            cx,
        ));
    }
    if panel.has_more {
        list = list.child(tappable(
            div()
                .w_full()
                .h(px(44.0))
                .border_t(px(1.0))
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(palette.accent)
                .child(c.load_more),
            format!("{MEMBERS}.load_more"),
            accepts_input,
            a11y_bounds,
            cx,
        ));
    }
    body = body.child(list);

    if let Some(message) = &panel.message {
        body = body.child(message_line(
            "mobile.sheet.members.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    if panel.can_leave() {
        body = body.child(leave_section(
            panel,
            accepts_input,
            palette,
            dir,
            strings,
            a11y_bounds,
            cx,
        ));
    }
    body.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn invite_link_card(
    panel: &MembersPanel,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let c = strings.collab;
    let mut body = card(palette).p(px(12.0)).gap(px(10.0));
    match &panel.invite_link {
        Some(link) => {
            body = body
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(link.link.clone()),
                )
                .child(note(
                    &c.invite_link_expires
                        .replace("{date}", &format_utc_ms(link.expire_at_ms)),
                    palette,
                    dir,
                ))
                .child(
                    row_dir(dir)
                        .w_full()
                        .gap(px(8.0))
                        .child(cell(button(
                            format!("{MEMBERS}.link_copy"),
                            c.invite_link_copy,
                            ButtonKind::Primary,
                            false,
                            accepts_input,
                            palette,
                            a11y_bounds,
                            cx,
                        )))
                        .child(cell(button(
                            format!("{MEMBERS}.link_revoke"),
                            c.invite_link_revoke,
                            ButtonKind::Danger,
                            false,
                            accepts_input,
                            palette,
                            a11y_bounds,
                            cx,
                        ))),
                );
        }
        None => {
            let segments = INVITE_LINK_TTLS
                .into_iter()
                .map(|ttl| Segment {
                    id: format!("{MEMBERS}.ttl.{}", ttl_key(ttl)),
                    label: ttl_label(ttl, c),
                    selected: ttl == panel.link_ttl,
                })
                .collect();
            body = body
                .child(segmented(
                    segments,
                    accepts_input,
                    palette,
                    dir,
                    a11y_bounds,
                    cx,
                ))
                .child(button(
                    format!("{MEMBERS}.link_create"),
                    c.invite_link_create,
                    ButtonKind::Secondary,
                    false,
                    accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                ));
        }
    }
    body
}

#[allow(clippy::too_many_arguments)]
fn member_row(
    panel: &MembersPanel,
    idx: usize,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let c = strings.collab;
    let member = &panel.members[idx];
    let name = member_display_name(member, c);
    let id = format!("{MEMBERS}.member.{idx}");
    let mut badges = row_dir(dir)
        .flex_shrink(0.0)
        .pt(px(1.0))
        .gap(px(4.0))
        .child(badge(
            role_label(member.role, c),
            palette.text_secondary,
            palette.bg_pill,
        ));
    if let Some(status) = status_label(member.status, c) {
        badges = badges.child(badge(status, palette.accent, palette.accent_soft));
    }
    let mut text = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(name.to_string()),
        );
    if let Some(email) = member.email.as_deref().filter(|e| *e != name) {
        text = text.child(
            div()
                .w_full()
                .truncate()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(email.to_string()),
        );
    }
    let actions = panel.actions(idx);
    let row = row_dir(dir)
        .items_start()
        .w_full()
        .min_h(px(56.0))
        .ps(px(12.0), dir)
        .pe(px(12.0), dir)
        .py(px(8.0))
        .gap(px(10.0))
        .child(avatar(&avatar_initials(name), palette))
        .child(text)
        .child(badges);
    let mut wrap = div().w_full().flex().flex_col();
    if idx > 0 {
        wrap = wrap.border_t(px(1.0)).border_color(palette.border);
    }
    wrap = wrap.child(tappable(
        row,
        id.clone(),
        accepts_input && !actions.is_empty(),
        a11y_bounds,
        cx,
    ));
    if panel.selected != Some(idx) || actions.is_empty() {
        return wrap;
    }
    let mut strip = div()
        .w_full()
        .px(px(12.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));
    if let Some((_, action)) = panel.confirm.filter(|(i, _)| *i == idx) {
        let text = match action {
            crate::state::MemberAction::TransferOwner => c.confirm_transfer,
            _ => c.confirm_remove,
        };
        strip = strip
            .child(note(&text.replace("{name}", name), palette, dir))
            .child(button(
                format!("{id}.{}", action.key()),
                c.confirm_action,
                ButtonKind::Danger,
                false,
                accepts_input,
                palette,
                a11y_bounds,
                cx,
            ));
    } else {
        for action in actions {
            let kind = if action.danger() {
                ButtonKind::Danger
            } else {
                ButtonKind::Secondary
            };
            strip = strip.child(button(
                format!("{id}.{}", action.key()),
                action.label(c),
                kind,
                false,
                accepts_input,
                palette,
                a11y_bounds,
                cx,
            ));
        }
    }
    wrap.child(strip)
}

fn leave_section(
    panel: &MembersPanel,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let c = strings.collab;
    let leave = |id: &str, label: &str, kind, cx: &mut Context<MobileShellView>| {
        button(
            format!("{MEMBERS}.{id}"),
            label,
            kind,
            false,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        )
    };
    let mut section = column();
    match panel.leave {
        None => {
            section = section.child(leave(
                "leave_btn",
                c.leave_workspace,
                ButtonKind::Danger,
                cx,
            ))
        }
        Some(LeaveStep::Confirm) => {
            section = section
                .child(note(
                    &c.leave_confirm
                        .replace("{workspace}", &panel.workspace_name),
                    palette,
                    dir,
                ))
                .child(leave(
                    "leave.confirm",
                    strings.collab.confirm_action,
                    ButtonKind::Danger,
                    cx,
                ))
                .child(leave(
                    "leave_btn",
                    strings.cancel_label,
                    ButtonKind::Secondary,
                    cx,
                ));
        }
        Some(LeaveStep::Unsynced { pending }) => {
            section = section
                .child(note(
                    &c.leave_unsynced.replace("{count}", &pending.to_string()),
                    palette,
                    dir,
                ))
                .child(leave("leave.wait", c.leave_wait, ButtonKind::Primary, cx))
                .child(leave(
                    "leave.save_local",
                    c.leave_save_local,
                    ButtonKind::Secondary,
                    cx,
                ))
                .child(leave(
                    "leave.discard",
                    c.leave_discard,
                    ButtonKind::Danger,
                    cx,
                ));
        }
    }
    section
}

/// Body of the invitation sheet.
pub(super) fn render_invite_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let c = strings.collab;
    let Some(panel) = &state.collab.invite else {
        return column().into_any_element();
    };
    let workspace = panel.workspace_label();
    let signed_in = state.account_for_origin(&panel.origin).is_some();
    // Before a preview, the card names the server of the link. It shows `Loading…` only while
    // the preview request runs.
    let heading = if !workspace.is_empty() {
        workspace.clone()
    } else if signed_in && state.collab.is_busy() && panel.preview.is_none() {
        c.reader_loading.to_string()
    } else {
        let origin = panel.origin.as_str();
        let host = origin.split_once("://").map_or(origin, |(_, host)| host);
        c.invite_server.replace("{server}", host)
    };
    let inviter = panel
        .preview
        .as_ref()
        .and_then(|p| p.inviter_name.clone())
        .map_or_else(
            || c.invite_join.to_string(),
            |name| c.invite_from.replace("{inviter}", &name),
        );
    let summary = card(palette)
        .p(px(16.0))
        .gap(px(10.0))
        .items_center()
        .child(
            avatar(&avatar_initials(&heading), palette)
                .w(px(48.0))
                .h(px(48.0))
                .rounded(px(24.0)),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(if panel.preview.is_some() {
                    inviter
                } else {
                    c.invite_join.to_string()
                }),
        )
        .child(
            div()
                .text_size(px(17.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(heading),
        );
    let mut body = column().child(summary);
    if let Some(result) = &panel.result {
        let message = crate::state::CollabMessage {
            text: result.text(c, &workspace),
            error: !matches!(
                result,
                InviteResult::Accepted | InviteResult::UnderReview | InviteResult::AlreadyMember
            ),
        };
        body = body.child(message_line(
            "mobile.sheet.invite.result",
            &message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    if panel.result.as_ref().is_none_or(|r| !r.is_final()) {
        let label = if signed_in {
            c.invite_accept
        } else {
            c.invite_sign_in
        };
        body = body.child(button(
            "mobile.sheet.invite.accept_btn".to_string(),
            label,
            ButtonKind::Primary,
            state.collab.is_busy(),
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    body.into_any_element()
}
