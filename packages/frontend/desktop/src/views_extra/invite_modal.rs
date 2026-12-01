//! Workspace invitation accept modal.

use affine_client::remote::MemberInviteStatus;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::{InviteOutcomeKind, collab::format_invite_accepted_message, view::action_button},
    workbench::backdrop,
};

const MODAL_ID: &str = "invite-modal";
const MODAL_SNAPSHOT_ID: &str = "desktop.invite.modal";

pub(crate) fn render_invite_modal(
    shell: &DesktopShellView,
    size: (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let invite = shell.collab.invite.as_ref()?;
    let signed_in = shell.active_scope_for_origin(&invite.origin).is_some();
    let host = invite
        .origin
        .as_str()
        .split_once("://")
        .map_or(invite.origin.as_str(), |(_, rest)| rest);

    let (width, height) = size;
    let card_w = (width - 32.0).clamp(0.0, 440.0);

    let close = div()
        .id("invite-close")
        .snapshot(
            ui::snap_id!("desktop.invite.close"),
            Some(MODAL_SNAPSHOT_ID),
        )
        .snapshot_text("Close")
        .size(px(30.0))
        .rounded(px(15.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color))
        .on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx)))
        .child(
            svg()
                .data(CLOSE_ICON_SVG)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        );

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child("Workspace invitation"),
        )
        .child(close);

    let mut body = div().flex().flex_col().gap(px(12.0));

    if !signed_in {
        body = body
            .child(
                div()
                    .id("invite-signed-out-card")
                    .snapshot(
                        ui::snap_id!("desktop.invite.signed_out_card"),
                        Some(MODAL_SNAPSHOT_ID),
                    )
                    .snapshot_text(format!("A workspace on {host}"))
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(format!("A workspace on {host}")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child("Sign in to preview and accept this workspace invitation."),
                    ),
            )
            .child(
                action_button(
                    "invite-sign-in",
                    "Sign in to accept",
                    palette,
                    true,
                    shell.cloud.busy,
                )
                .snapshot(ui::snap_id!("desktop.invite.sign_in"), None)
                .on_click(cx.listener(|shell, _, _, cx| shell.start_sign_in_for_invite(cx))),
            );
    } else if invite.show_loading() {
        body = body.child(
            div()
                .id("invite-loading")
                .snapshot(
                    ui::snap_id!("desktop.invite.loading"),
                    Some(MODAL_SNAPSHOT_ID),
                )
                .snapshot_text("Loading...")
                .py(px(16.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child("Loading..."),
        );
    } else if let Some(outcome) = &invite.outcome {
        let (msg, is_error) = match outcome {
            InviteOutcomeKind::Accepted(name) => {
                (format_invite_accepted_message(name.as_deref()), false)
            }
            InviteOutcomeKind::Status(MemberInviteStatus::UnderReview) => (
                "Request submitted. Waiting for workspace admin approval.".to_owned(),
                false,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::Pending) => {
                ("Invitation is pending confirmation.".to_owned(), false)
            }
            InviteOutcomeKind::Status(
                MemberInviteStatus::NeedMoreSeat | MemberInviteStatus::NeedMoreSeatAndReview,
            ) => (
                "This workspace has reached its member seat limit.".to_owned(),
                true,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::AllocatingSeat) => {
                ("Allocating a seat for your account...".to_owned(), false)
            }
            InviteOutcomeKind::Status(MemberInviteStatus::Accepted) => {
                ("Joined workspace.".to_owned(), false)
            }
            InviteOutcomeKind::AlreadyMember => (
                "You are already a member of this workspace.".to_owned(),
                false,
            ),
            InviteOutcomeKind::SeatLimitReached => (
                "This workspace has reached its member seat limit.".to_owned(),
                true,
            ),
            InviteOutcomeKind::ExpiredOrRevoked => (
                "This invitation has expired or been revoked.".to_owned(),
                true,
            ),
            InviteOutcomeKind::OtherAccount => (
                "This invitation belongs to a different account.".to_owned(),
                true,
            ),
        };
        body = body
            .child(
                div()
                    .id("invite-outcome")
                    .snapshot(
                        ui::snap_id!("desktop.invite.outcome"),
                        Some(MODAL_SNAPSHOT_ID),
                    )
                    .snapshot_text(msg.clone())
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .bg(palette.bg_surface)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(px(13.0))
                    .text_color(if is_error {
                        palette.danger
                    } else {
                        palette.text_primary
                    })
                    .child(msg),
            )
            .child(
                action_button("invite-done", "Close", palette, true, false)
                    .snapshot(ui::snap_id!("desktop.invite.done"), None)
                    .on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx))),
            );
    } else if let Some(preview) = &invite.preview {
        let ws_name = preview
            .workspace_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled workspace")
            .to_owned();
        let inviter = preview
            .inviter_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| format!("Invited by {name}"));
        let target_email = preview
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|email| format!("For {email}"));

        let mut card = div()
            .id("invite-preview")
            .snapshot(
                ui::snap_id!("desktop.invite.preview"),
                Some(MODAL_SNAPSHOT_ID),
            )
            .snapshot_text(ws_name.clone())
            .p(px(14.0))
            .rounded(px(8.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(ws_name),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(host.to_owned()),
            );
        if let Some(inviter) = inviter {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(inviter),
            );
        }
        if let Some(target_email) = target_email {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(target_email),
            );
        }
        body = body.child(card).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_button(
                        "invite-accept",
                        if invite.accepting {
                            "Accepting..."
                        } else {
                            "Accept invitation"
                        },
                        palette,
                        true,
                        invite.is_busy(),
                    )
                    .snapshot(ui::snap_id!("desktop.invite.accept"), None)
                    .flex_1()
                    .on_click(cx.listener(|shell, _, _, cx| shell.accept_current_invite(cx))),
                )
                .child(
                    action_button("invite-cancel", "Cancel", palette, false, invite.is_busy())
                        .snapshot(ui::snap_id!("desktop.invite.cancel"), None)
                        .on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx))),
                ),
        );
    }

    if let Some(err) = &invite.error {
        body = body.child(
            div()
                .id("invite-error")
                .snapshot(
                    ui::snap_id!("desktop.invite.error"),
                    Some(MODAL_SNAPSHOT_ID),
                )
                .snapshot_text(err.clone())
                .text_size(px(12.0))
                .text_color(palette.danger)
                .child(err.clone()),
        );
    }

    let mut panel = div()
        .id(MODAL_ID)
        .snapshot(
            ui::snap_id!("{MODAL_SNAPSHOT_ID}"),
            Some("desktop.shell.root"),
        )
        .occlude()
        .w(px(card_w))
        .p(px(20.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(header)
        .child(body);
    panel.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());

    Some(
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                backdrop(
                    "invite-backdrop",
                    palette,
                    cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx)),
                )
                .snapshot(
                    ui::snap_id!("desktop.invite.backdrop"),
                    Some("desktop.shell.root"),
                ),
            )
            .child(panel)
            .into_any_element(),
    )
}
