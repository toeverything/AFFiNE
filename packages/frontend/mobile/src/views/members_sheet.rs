//! `Members` sheet (members, invitations by email, the invitation link, member actions, and
//! `Leave workspace`) and the invitation sheet that an invitation link opens. Each control
//! appears only when the server capabilities allow it.
//!
//! The member list builds only the rows inside the sheet viewport and a quarter viewport above and
//! below it, and the selected row. Spacers in place of the other rows keep the content height,
//! so the scroll offset and the rows on screen do not move when rows mount or unmount.

use std::collections::HashMap;

use affine_i18n::Key;
use ui::{
    Context, Direction, EntityId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Styled, Window, canvas, div, px,
};
use ui_i18n::Locale;
use ui_kit::{LogicalStyled, VirtualList};

use crate::state::{
    CLOUD_FIELD_TEXT_SIZE, INVITE_LINK_TTLS, InviteResult, LeaveStep, MembersPanel, MobileAppState,
    SignInField, avatar_initials, member_display_name, role_label, status_label, ttl_key,
    ttl_label,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{
        ButtonKind, Segment, avatar, badge, button, card, cell, column, heading, message_line,
        note, segmented, tappable,
    },
    field_text::LineText,
    format_local_ms, row_dir,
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
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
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
                    .child(panel.count_label(locale)),
            ),
    );

    if panel.can_invite() {
        let field = render_cloud_field(
            CloudFieldSpec {
                id: "mobile.sheet.members.invite_field",
                which: SignInField::Email,
                placeholder: Key::MobileCollabInviteEmailPlaceholder.t(locale),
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
            Key::MobileCollabInviteSend.t(locale),
            ButtonKind::Primary,
            state.collab.invite_email.text.trim().is_empty(),
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        )
        .w(px(88.0));
        body = body
            .child(heading(
                Key::MobileCollabInviteHeading.t(locale),
                palette,
                dir,
            ))
            .child(
                row_dir(dir)
                    .w_full()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(0.0)).child(field))
                    .child(invite),
            )
            .child(heading(
                Key::MobileCollabInviteLinkHeading.t(locale),
                palette,
                dir,
            ))
            .child(invite_link_card(
                panel,
                state.utc_offset_minutes,
                accepts_input,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
    }

    body = body.child(heading(
        Key::MobileCollabMembersTitle.t(locale),
        palette,
        dir,
    ));
    let shell = cx.entity_id();
    let placements = &mut cx.default_global::<MemberRowsPlacement>().0;
    let used = if let Some(placement) = placements.get(&shell) {
        *placement
    } else {
        let placement = RowsPlacement::default();
        placements.insert(shell, placement);
        cx.on_release(move |_, app| {
            app.default_global::<MemberRowsPlacement>().0.remove(&shell);
        })
        .detach();
        placement
    };
    let selected = panel.selected.map(|index| SelectedRow {
        index,
        confirm: panel
            .confirm
            .filter(|(i, _)| *i == index)
            .map(|(_, action)| action),
        viewport_width: f32::from(window.viewport_size().width),
    });
    let measured = used.selected.filter(|(row, _)| Some(*row) == selected);
    let rows = VirtualList::variable(
        (0..panel.members.len())
            .map(|idx| match measured {
                Some((row, height)) if row.index == idx => height,
                _ => member_row_height(panel, idx, locale),
            })
            .collect(),
    );
    let viewport = if used.viewport > 0.0 {
        used.viewport
    } else {
        f32::from(window.viewport_size().height)
    };
    let scroll_y = state.sheet_scroll_y;
    let span = rows.window(viewport, scroll_y - used.top, viewport / 4.0);
    // The selected row stays mounted with its action buttons outside the window.
    let pinned = panel
        .selected
        .filter(|idx| *idx < panel.members.len() && !span.visible_range.contains(idx));
    let mut mounted: Vec<usize> = span.visible_range.collect();
    if let Some(idx) = pinned {
        let at = mounted.partition_point(|i| *i < idx);
        mounted.insert(at, idx);
    }
    let mut list = card(palette);
    let mut reached = 0.0;
    for idx in mounted {
        let top = rows.item_offset(idx).unwrap_or(reached);
        if top > reached {
            list = list.child(spacer(top - reached));
        }
        reached = top + rows.item_height(idx).unwrap_or(0.0);
        let mut row = member_row(
            panel,
            idx,
            accepts_input,
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        );
        if let Some(key) = selected.filter(|key| key.index == idx) {
            let probe = canvas(
                move |bounds, window, app| {
                    let height = f32::from(bounds.size.height);
                    if height > 0.0 && measured.is_none_or(|(_, old)| (height - old).abs() > 0.5) {
                        app.default_global::<MemberRowsPlacement>()
                            .0
                            .entry(shell)
                            .or_default()
                            .selected = Some((key, height));
                        window.request_animation_frame();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();
            row = div().relative().w_full().child(row).child(probe);
        }
        list = list.child(row);
    }
    if rows.total_height() > reached {
        list = list.child(spacer(rows.total_height() - reached));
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
                .child(Key::MobileCollabLoadMore.t(locale)),
            format!("{MEMBERS}.load_more"),
            accepts_input,
            a11y_bounds,
            cx,
        ));
    }
    // The probe reads where the rows start in the sheet content: the card border is 1 px.
    let probe = canvas(
        move |bounds, window, app| {
            let mask = window.content_mask().bounds;
            let top = f32::from(bounds.origin.y - mask.origin.y) + scroll_y + 1.0;
            let viewport = f32::from(mask.size.height);
            let placement = app
                .default_global::<MemberRowsPlacement>()
                .0
                .entry(shell)
                .or_default();
            placement.top = top;
            placement.viewport = viewport;
            if placement
                .selected
                .is_some_and(|(row, _)| Some(row) != selected)
            {
                placement.selected = None;
            }
            if (top - used.top).abs() > 0.5 || (viewport - used.viewport).abs() > 0.5 {
                window.request_animation_frame();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .inset_s(px(0.0), dir)
    .size(px(0.0));
    body = body.child(div().relative().w_full().child(list).child(probe));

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
            locale,
            a11y_bounds,
            cx,
        ));
    }
    body.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn invite_link_card(
    panel: &MembersPanel,
    utc_offset_minutes: i32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut body = card(palette).p(px(12.0)).gap(px(10.0));
    match &panel.invite_link {
        Some(link) => {
            let expires = affine_i18n::mobile_collab_invite_link_expires(
                locale,
                &format_local_ms(link.expire_at_ms, utc_offset_minutes),
            );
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
                .child(
                    note(&expires, palette, dir)
                        .snapshot(ui::snap_id!("{MEMBERS}.link_expires"), None)
                        .snapshot_text(expires),
                )
                .child(
                    row_dir(dir)
                        .w_full()
                        .gap(px(8.0))
                        .child(cell(button(
                            format!("{MEMBERS}.link_copy"),
                            Key::MobileCollabInviteLinkCopy.t(locale),
                            ButtonKind::Primary,
                            false,
                            accepts_input,
                            palette,
                            a11y_bounds,
                            cx,
                        )))
                        .child(cell(button(
                            format!("{MEMBERS}.link_revoke"),
                            Key::MobileCollabInviteLinkRevoke.t(locale),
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
                    label: ttl_label(ttl, locale),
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
                    Key::MobileCollabInviteLinkCreate.t(locale),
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

/// The list position in sheet content coordinates at the last prepaint.
#[derive(Clone, Copy, Default)]
struct RowsPlacement {
    top: f32,
    viewport: f32,
    selected: Option<(SelectedRow, f32)>,
}

#[derive(Clone, Copy, PartialEq)]
struct SelectedRow {
    index: usize,
    confirm: Option<crate::state::MemberAction>,
    viewport_width: f32,
}

#[derive(Default)]
struct MemberRowsPlacement(HashMap<EntityId, RowsPlacement>);

impl ui::Global for MemberRowsPlacement {}

fn spacer(height: f32) -> ui::Div {
    div().w_full().flex_shrink(0.0).h(px(height))
}

/// Height of the row that `member_row` builds: 8 px padding around the avatar, the name line,
/// the email line when it differs from the name, and the badges, at least 56 px.
/// Every row after the first has a 1 px top border. The selected row measures its action strip.
fn member_row_height(panel: &MembersPanel, idx: usize, locale: Locale) -> f32 {
    const NAME_LINE: f32 = 23.0;
    const EMAIL_LINE: f32 = 2.0 + 19.0;
    const BADGES: f32 = 1.0 + 4.0 + 18.0;
    const AVATAR: f32 = 32.0;
    let member = &panel.members[idx];
    let name = member_display_name(member, locale);
    let email = member.email.as_deref().is_some_and(|e| e != name);
    let text = NAME_LINE + if email { EMAIL_LINE } else { 0.0 };
    let row = (16.0 + text.max(AVATAR).max(BADGES)).max(56.0);
    let border = if idx > 0 { 1.0 } else { 0.0 };
    border + row
}

#[allow(clippy::too_many_arguments)]
fn member_row(
    panel: &MembersPanel,
    idx: usize,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let member = &panel.members[idx];
    let name = member_display_name(member, locale);
    let id = format!("{MEMBERS}.member.{idx}");
    let mut badges = row_dir(dir)
        .flex_shrink(0.0)
        .pt(px(1.0))
        .gap(px(4.0))
        .child(badge(
            role_label(member.role, locale),
            palette.text_secondary,
            palette.bg_pill,
        ));
    if let Some(status) = status_label(member.status, locale) {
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
    let has_actions = !panel.action_permissions(idx).is_empty();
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
        accepts_input && has_actions,
        a11y_bounds,
        cx,
    ));
    if panel.selected != Some(idx) || !has_actions {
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
            crate::state::MemberAction::TransferOwner => {
                affine_i18n::mobile_collab_confirm_transfer(locale, &name)
            }
            _ => affine_i18n::mobile_collab_confirm_remove(locale, &name),
        };
        strip = strip.child(note(&text, palette, dir)).child(button(
            format!("{id}.{}", action.key()),
            Key::MobileCollabConfirmAction.t(locale),
            ButtonKind::Danger,
            false,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    } else {
        for action in panel.actions(idx) {
            let kind = if action.danger() {
                ButtonKind::Danger
            } else {
                ButtonKind::Secondary
            };
            strip = strip.child(button(
                format!("{id}.{}", action.key()),
                action.label(locale),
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
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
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
                Key::MobileCollabLeaveWorkspace.t(locale),
                ButtonKind::Danger,
                cx,
            ))
        }
        Some(LeaveStep::Confirm) => {
            section = section
                .child(note(
                    &affine_i18n::mobile_collab_leave_confirm(locale, &panel.workspace_name),
                    palette,
                    dir,
                ))
                .child(leave(
                    "leave.confirm",
                    Key::MobileCollabConfirmAction.t(locale),
                    ButtonKind::Danger,
                    cx,
                ))
                .child(leave(
                    "leave_btn",
                    Key::MobileShellCancelLabel.t(locale),
                    ButtonKind::Secondary,
                    cx,
                ));
        }
        Some(LeaveStep::Unsynced { pending }) => {
            section = section
                .child(note(
                    &affine_i18n::mobile_collab_leave_unsynced(locale, pending as u64),
                    palette,
                    dir,
                ))
                .child(leave(
                    "leave.wait",
                    Key::MobileCollabLeaveWait.t(locale),
                    ButtonKind::Primary,
                    cx,
                ))
                .child(leave(
                    "leave.save_local",
                    Key::MobileCollabLeaveSaveLocal.t(locale),
                    ButtonKind::Secondary,
                    cx,
                ))
                .child(leave(
                    "leave.discard",
                    Key::MobileCollabLeaveDiscard.t(locale),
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
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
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
        Key::MobileCollabReaderLoading.t(locale).to_string()
    } else {
        let origin = panel.origin.as_str();
        let host = origin.split_once("://").map_or(origin, |(_, host)| host);
        affine_i18n::mobile_collab_invite_server(locale, &host)
    };
    let inviter = panel
        .preview
        .as_ref()
        .and_then(|p| p.inviter_name.clone())
        .map_or_else(
            || Key::MobileCollabInviteJoin.t(locale).to_string(),
            |name| affine_i18n::mobile_collab_invite_from(locale, &name),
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
                    Key::MobileCollabInviteJoin.t(locale).to_string()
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
            text: result.text(locale, &workspace),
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
            Key::MobileCollabInviteAccept.t(locale)
        } else {
            Key::MobileCollabInviteSignIn.t(locale)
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
