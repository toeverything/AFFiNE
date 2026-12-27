//! Workspace invitation accept modal.

use affine_client::remote::MemberInviteStatus;
use affine_i18n::Key;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, svg,
};

use crate::{
    CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::{InviteOutcomeKind, view::action_button},
    motion::OverlayTransform,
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
    let locale = shell.state.locale();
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
            Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
        )
        .snapshot_text(Key::CollabSurfacesClose.t(locale))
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
                .child(Key::CollabSurfacesInviteTitle.t(locale)),
        )
        .child(close);

    let mut body = div().flex().flex_col().gap(px(12.0));

    if !signed_in {
        let workspace_on_host = affine_i18n::collab_invite_workspace_on(locale, &host);
        body = body
            .child(
                div()
                    .id("invite-signed-out-card")
                    .snapshot(
                        ui::snap_id!("desktop.invite.signed_out_card"),
                        Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                    )
                    .snapshot_text(workspace_on_host.clone())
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
                            .child(workspace_on_host),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(Key::CollabSurfacesInviteSignInPrompt.t(locale)),
                    ),
            )
            .child(
                action_button(
                    "invite-sign-in",
                    Key::CollabSurfacesInviteSignInAction.t(locale),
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
                    Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
                )
                .snapshot_text(Key::CollabSurfacesLoading.t(locale))
                .py(px(16.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(Key::CollabSurfacesLoading.t(locale)),
        );
    } else if let Some(outcome) = &invite.outcome {
        let (msg, is_error) = match outcome {
            InviteOutcomeKind::Accepted(name) => (
                crate::locale_format::invite_joined(locale, name.as_deref()),
                false,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::UnderReview) => (
                Key::CollabSurfacesInviteStatusUnderReview
                    .t(locale)
                    .to_owned(),
                false,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::Pending) => (
                Key::CollabSurfacesInviteStatusPending.t(locale).to_owned(),
                false,
            ),
            InviteOutcomeKind::Status(
                MemberInviteStatus::NeedMoreSeat | MemberInviteStatus::NeedMoreSeatAndReview,
            ) => (
                Key::CollabSurfacesInviteStatusSeatLimit
                    .t(locale)
                    .to_owned(),
                true,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::AllocatingSeat) => (
                Key::CollabSurfacesInviteStatusAllocatingSeat
                    .t(locale)
                    .to_owned(),
                false,
            ),
            InviteOutcomeKind::Status(MemberInviteStatus::Accepted) => (
                Key::CollabSurfacesInviteStatusAccepted.t(locale).to_owned(),
                false,
            ),
            InviteOutcomeKind::AlreadyMember => (
                Key::CollabSurfacesInviteStatusAlreadyMember
                    .t(locale)
                    .to_owned(),
                false,
            ),
            InviteOutcomeKind::SeatLimitReached => (
                Key::CollabSurfacesInviteStatusSeatLimit
                    .t(locale)
                    .to_owned(),
                true,
            ),
            InviteOutcomeKind::ExpiredOrRevoked => (
                Key::CollabSurfacesInviteStatusExpiredOrRevoked
                    .t(locale)
                    .to_owned(),
                true,
            ),
            InviteOutcomeKind::OtherAccount => (
                Key::CollabSurfacesInviteStatusOtherAccount
                    .t(locale)
                    .to_owned(),
                true,
            ),
        };
        body = body
            .child(
                div()
                    .id("invite-outcome")
                    .snapshot(
                        ui::snap_id!("desktop.invite.outcome"),
                        Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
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
                action_button(
                    "invite-done",
                    Key::CollabSurfacesClose.t(locale),
                    palette,
                    true,
                    false,
                )
                .snapshot(ui::snap_id!("desktop.invite.done"), None)
                .on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx))),
            );
    } else if let Some(preview) = &invite.preview {
        let ws_name = preview
            .workspace_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(Key::CollabSurfacesInviteUntitledWorkspace.t(locale))
            .to_owned();
        let inviter = preview
            .inviter_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| affine_i18n::collab_invite_invited_by(locale, &name));
        let target_email = preview
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|email| affine_i18n::collab_invite_for_email(locale, &email));

        let mut card = div()
            .id("invite-preview")
            .snapshot(
                ui::snap_id!("desktop.invite.preview"),
                Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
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
                            Key::CollabSurfacesInviteAccepting.t(locale)
                        } else {
                            Key::CollabSurfacesInviteAccept.t(locale)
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
                    action_button(
                        "invite-cancel",
                        Key::ShellWorkbenchCancel.t(locale),
                        palette,
                        false,
                        invite.is_busy(),
                    )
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
                    Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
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
            Some(ui::snap_id!("desktop.shell.root")),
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

    let mask = backdrop(
        ("invite-backdrop", ui::snap_id!("desktop.invite.backdrop")),
        palette,
    )
    .into_any_element();
    let panel = panel.into_any_element();
    let modal = crate::motion::modal_enter_layer(
        MODAL_ID,
        ui_kit::motion::MODAL_FADE_SCALE,
        move |mask_style, card_style, _, _| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(mask_style.wrap(mask, OverlayTransform::MASK_FADE))
                .child(card_style.wrap(panel, OverlayTransform::MODAL_FADE_SCALE))
                .into_any_element()
        },
    );
    let shell = cx.entity();
    Some(
        ui_kit::dismiss_layer("invite-layer", modal, move |_, app| {
            shell.update(app, |shell, cx| shell.close_invite_modal(cx));
        })
        .blocking(true)
        .into_any_element(),
    )
}
