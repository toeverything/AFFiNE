//! Workspace invitation accept modal.

use affine_client::remote::MemberInviteStatus;
use affine_i18n::Key;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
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

    let close_disabled = invite.accepting;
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
        .when(close_disabled, |el| el.opacity(0.55).cursor_default())
        .when(!close_disabled, |el| {
            el.cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx)))
        })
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
            .child({
                let sign_in_disabled = shell.cloud.busy;
                action_button(
                    "invite-sign-in",
                    Key::CollabSurfacesInviteSignInAction.t(locale),
                    palette,
                    true,
                    sign_in_disabled,
                )
                .snapshot(ui::snap_id!("desktop.invite.sign_in"), None)
                .when(!sign_in_disabled, |el| {
                    el.on_click(cx.listener(|shell, _, _, cx| shell.start_sign_in_for_invite(cx)))
                })
            });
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
                .child({
                    let busy = invite.is_busy();
                    action_button(
                        "invite-accept",
                        if invite.accepting {
                            Key::CollabSurfacesInviteAccepting.t(locale)
                        } else {
                            Key::CollabSurfacesInviteAccept.t(locale)
                        },
                        palette,
                        true,
                        busy,
                    )
                    .snapshot(ui::snap_id!("desktop.invite.accept"), None)
                    .flex_1()
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|shell, _, _, cx| shell.accept_current_invite(cx)))
                    })
                })
                .child({
                    let busy = invite.is_busy();
                    action_button(
                        "invite-cancel",
                        Key::ShellWorkbenchCancel.t(locale),
                        palette,
                        false,
                        busy,
                    )
                    .snapshot(ui::snap_id!("desktop.invite.cancel"), None)
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|shell, _, _, cx| shell.close_invite_modal(cx)))
                    })
                }),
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
            shell.update(app, |shell, cx| {
                if !shell
                    .collab
                    .invite
                    .as_ref()
                    .is_some_and(|invite| invite.accepting)
                {
                    shell.close_invite_modal(cx);
                }
            });
        })
        .blocking(true)
        .persistent(close_disabled)
        .into_any_element(),
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use affine_client::remote::{InvitePreview, InviteToken, MemberInviteStatus};
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, editor_host::tests::open_test_shell};

    #[test]
    fn disabled_invite_sign_in_and_cancel_buttons_block_clicks_and_guard_state() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-07");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let origin: CanonicalOrigin = "https://example.com".parse().expect("origin");

        let click_snapshot = |id: &str| {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .expect("snapshot bounds")
            });
            let pos = point(
                ui::px(bounds.x + bounds.width / 2.0),
                ui::px(bounds.y + bounds.height / 2.0),
            );
            window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            window.request_frame();
            platform.run_until_parked();
        };

        // 1. Signed-out invite with cloud.busy == true: clicking disabled Sign In must NOT swallow
        //    the invite modal or queue pending_invite.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.open_invite(origin.clone(), InviteToken::new("tok-busy"), cx);
                    shell.cloud.busy = true;
                    cx.notify();
                })
                .expect("open invite");
        });
        window.request_frame();
        platform.run_until_parked();

        click_snapshot("desktop.invite.sign_in");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(
                        shell.collab.invite.is_some(),
                        "disabled sign-in button click must not swallow invite modal"
                    );
                    assert!(shell.collab.pending_invite.is_none());
                    assert!(shell.cloud.dialog.is_none());
                    // Direct entry guard must also reject while cloud.busy.
                    shell.start_sign_in_for_invite(cx);
                    assert!(shell.collab.invite.is_some());
                    assert!(shell.collab.pending_invite.is_none());
                })
                .expect("check busy sign-in");
        });

        // 2. Signed-in invite with accepting == true: UI dismiss paths (Cancel, Close, Escape,
        //    and backdrop click) must all be blocked while in-flight; programmatic
        //    `close_invite_modal` retains the existing `collab_shell` contract.
        let scope = AccountScope {
            origin: origin.clone(),
            user_id: "u1".to_owned(),
        };
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.cloud.busy = false;
                    shell.cloud.active_scope = Some(scope.clone());
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), affine_client::auth::AccountAccess::Active);
                    let invite = shell.collab.invite.as_mut().expect("invite open");
                    invite.loading = false;
                    invite.accepting = true;
                    invite.preview = Some(InvitePreview {
                        workspace_id: "ws-1".into(),
                        workspace_name: Some("Team".into()),
                        inviter_name: Some("Alice".into()),
                        email: Some("bob@example.com".into()),
                        status: Some(MemberInviteStatus::Pending),
                    });
                    cx.notify();
                })
                .expect("set accepting");
        });
        window.request_frame();
        platform.run_until_parked();

        click_snapshot("desktop.invite.cancel");
        click_snapshot("desktop.invite.close");
        // Press Escape while accepting: persistent dismiss layer must not close the modal.
        app.update(|cx| {
            ui::AnyWindowHandle::from(handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse("escape").unwrap(), cx);
                })
                .expect("dispatch escape");
        });
        window.request_frame();
        platform.run_until_parked();
        // Click backdrop corner (outside the centered card) while accepting: must not close.
        let backdrop_corner = point(ui::px(12.0), ui::px(12.0));
        window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: backdrop_corner,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: backdrop_corner,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(
                        shell
                            .collab
                            .invite
                            .as_ref()
                            .is_some_and(|invite| invite.accepting),
                        "Cancel/Close/Escape/backdrop must not dismiss invite modal while accepting"
                    );
                    // Once acceptance settles (accepting = false), cancel closes normally.
                    shell.collab.invite.as_mut().unwrap().accepting = false;
                    cx.notify();
                })
                .expect("check accepting guard");
        });
        window.request_frame();
        platform.run_until_parked();

        click_snapshot("desktop.invite.cancel");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    assert!(
                        shell.collab.invite.is_none(),
                        "enabled cancel button must close invite modal"
                    );
                })
                .expect("check cancel after settle");
        });
    }
}
