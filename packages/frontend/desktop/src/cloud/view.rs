//! Account and migration dialogs, plus the session recovery banner.

use std::{cell::Cell, rc::Rc};

use affine_client::{
    auth::{SignInStep, SignOutChoice},
    enable_cloud::EnableCloudPhase,
    remote::LoginMethod,
};
use affine_store::CanonicalOrigin;
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use super::{CloudDialog, DesktopSignInAction, input::CloudTextInput};
use crate::{CLOSE_ICON_SVG, DesktopFlexExt, DesktopPalette, DesktopShellView};

pub(super) const MODAL_ID: &str = "desktop.shell.cloud_dialog";

pub(crate) fn modal(
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(CloudModal {
        shell: cx.entity(),
        palette,
    })
}

struct CloudModal {
    shell: Entity<DesktopShellView>,
    palette: DesktopPalette,
}

impl RenderOnce for CloudModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let palette = self.palette;
        let theme = shell.state.theme;
        let focus = shell.cloud_focus.clone();
        let Some(dialog) = shell.cloud.dialog.as_ref() else {
            return div();
        };
        let busy = shell.cloud.busy;
        let sign_in = matches!(dialog, CloudDialog::SignIn { .. });
        let (title, body) = match dialog {
            CloudDialog::SignIn {
                origin,
                required_scope,
                step,
                methods,
                email,
                ..
            } => {
                let model = SignInModel {
                    origin: origin.clone(),
                    allow_switch: required_scope.is_none(),
                    step: step.clone(),
                    methods: methods.clone(),
                    email: email.clone(),
                    now_ms: shell.cloud_now_ms(),
                    servers: shell.cloud.servers.clone(),
                    available: shell.cloud_available(),
                };
                ("Sign in to AFFiNE", self.sign_in(model, busy, window, app))
            }
            CloudDialog::AddServer => (
                "Add self-hosted server",
                self.field(
                    "desktop.shell.cloud_origin",
                    "Server URL",
                    "",
                    false,
                    "Add server",
                    busy,
                    |shell, value, cx| shell.add_cloud_server(value, cx),
                    window,
                    app,
                ),
            ),
            CloudDialog::SignOut {
                scope,
                pending_count,
                choice,
            } => {
                let scope = scope.clone();
                let pending_count = *pending_count;
                let waiting = *choice == Some(SignOutChoice::WaitUntilSynced);
                (
                    "Sign out",
                    self.sign_out(scope, pending_count, waiting, busy, app),
                )
            }
            CloudDialog::EnableCloud => {
                let phase = shell.cloud.migration_phase.clone();
                let cancel_only = shell.cloud.migration_cancel;
                let candidates = shell.cloud.migration_candidates.clone();
                (
                    "Enable AFFiNE Cloud",
                    self.enable_cloud(phase, candidates, cancel_only, busy, app),
                )
            }
        };
        let shell = self.shell.read(app);
        let error = if matches!(
            shell.cloud.dialog,
            Some(CloudDialog::SignIn {
                oauth_error: true,
                ..
            })
        ) {
            Some("Sign-in could not be completed. Try again.".to_owned())
        } else {
            shell.cloud.error.clone()
        };
        let dismiss = self.shell.downgrade();
        let escape = self.shell.downgrade();
        let screen = window.viewport_size();
        let width = (f32::from(screen.width) - 32.0).clamp(0.0, 400.0);
        let available_height = (f32::from(screen.height) - 32.0).max(0.0);
        let height = if sign_in {
            available_height.min(650.0)
        } else {
            available_height
        };
        let close_id = "desktop.shell.cloud_close";
        let close_shell = self.shell.downgrade();
        let close = div()
            .id(close_id)
            .snapshot(close_id, Some(MODAL_ID))
            .snapshot_text("Close")
            .size(px(32.0))
            .flex_shrink(0.0)
            .rounded(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(CLOSE_ICON_SVG)
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            )
            .tab_index(0)
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_color))
            .on_click(move |_, _, app| {
                let _ = close_shell.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
            });
        let mut panel = div()
            .id(MODAL_ID)
            .snapshot(MODAL_ID, Some("desktop.shell.root"))
            .track_focus(&focus)
            .tab_group()
            .occlude()
            .w(px(width))
            .p(px(24.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .on_key_down(move |event, window, app| {
                let stroke = &event.keystroke;
                if stroke.key == "escape" && !stroke.modifiers.modified() {
                    let _ = escape.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
                    window.prevent_default();
                    app.stop_propagation();
                } else if stroke.key == "tab"
                    && !stroke.modifiers.platform
                    && !stroke.modifiers.alt
                    && !stroke.modifiers.control
                {
                    if stroke.modifiers.shift {
                        window.focus_prev(app);
                    } else {
                        window.focus_next(app);
                    }
                    window.prevent_default();
                    app.stop_propagation();
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(title),
                    )
                    .child(close),
            )
            .child(body)
            .children(error.map(|error| {
                div()
                    .snapshot("desktop.shell.cloud_error", Some(MODAL_ID))
                    .snapshot_text(error.clone())
                    .text_size(px(13.0))
                    .text_color(palette.danger)
                    .child(error)
            }));
        if sign_in {
            let inset = if width < 340.0 { 20.0 } else { 40.0 };
            panel = panel
                .px(px(inset))
                .pt(px(32.0))
                .pb(px(20.0))
                .min_h(px(height.min(550.0)));
        }
        panel.style().max_size.height = Some(px(height).into());
        panel.style().overflow.y = Some(ui::Overflow::Scroll);
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(crate::workbench::backdrop(
                "desktop.shell.cloud_backdrop",
                palette,
                move |_, _, app| {
                    let _ = dismiss.update(app, |shell, cx| shell.leave_cloud_dialog(cx));
                },
            ))
            .child(panel)
    }
}

struct SignInModel {
    origin: CanonicalOrigin,
    allow_switch: bool,
    step: SignInStep,
    methods: Vec<LoginMethod>,
    email: String,
    now_ms: i64,
    servers: Vec<affine_client::server::ServerEntry>,
    available: bool,
}

impl CloudModal {
    fn sign_in(
        &self,
        model: SignInModel,
        busy: bool,
        window: &mut Window,
        app: &mut App,
    ) -> AnyElement {
        let palette = self.palette;
        let disabled = busy || !model.available;
        let mut form = div().flex().flex_col().gap(px(12.0)).child(
            div()
                .text_color(palette.text_secondary)
                .text_size(px(13.0))
                .child(model.origin.to_string()),
        );
        if model.allow_switch && model.servers.len() > 1 && matches!(model.step, SignInStep::Idle) {
            for (index, entry) in model.servers.into_iter().enumerate() {
                if let Ok(other) = CanonicalOrigin::parse(&entry.base_url)
                    && other != model.origin
                {
                    let label = if entry.is_self_hosted {
                        entry.base_url
                    } else {
                        "AFFiNE Cloud".to_owned()
                    };
                    form = form.child(self.action(
                        format!("desktop.shell.cloud_server_pick.{index}"),
                        label,
                        false,
                        disabled,
                        move |shell, cx| {
                            shell.open_cloud_sign_in(Some(other.clone()), None, String::new(), cx);
                        },
                        app,
                    ));
                }
            }
        }
        let can_go_back = !matches!(model.step, SignInStep::Idle | SignInStep::Authenticated);
        let step = match model.step {
            SignInStep::Idle => {
                let providers = [
                    ("google", "Google"),
                    ("github", "GitHub"),
                    ("apple", "Apple"),
                ];
                let buttons = providers
                    .into_iter()
                    .map(|(provider, label)| {
                        self.action(
                            provider,
                            label,
                            false,
                            disabled,
                            move |shell, cx| {
                                shell.submit_cloud_sign_in(
                                    DesktopSignInAction::OAuth(provider.into()),
                                    cx,
                                );
                            },
                            app,
                        )
                        .flex_1()
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().flex().gap(px(8.0)).children(buttons))
                    .child(self.field(
                        "desktop.shell.cloud_email",
                        "Email address",
                        &model.email,
                        false,
                        "Continue with email",
                        disabled,
                        |shell, value, cx| {
                            let value = value.trim();
                            if !value.is_empty() {
                                shell.submit_cloud_sign_in(
                                    DesktopSignInAction::Email(value.to_owned()),
                                    cx,
                                );
                            }
                        },
                        window,
                        app,
                    ))
                    .into_any_element()
            }
            SignInStep::EnteringPassword { email } => div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(note(email, palette))
                .child(self.field(
                    "desktop.shell.cloud_password",
                    "Password",
                    "",
                    true,
                    "Sign in",
                    disabled,
                    |shell, value, cx| {
                        if !value.is_empty() {
                            shell.submit_cloud_sign_in(DesktopSignInAction::Password(value), cx);
                        }
                    },
                    window,
                    app,
                ))
                .children(
                    model
                        .methods
                        .contains(&LoginMethod::VerificationCode)
                        .then(|| {
                            self.action(
                                "desktop.shell.cloud_send_code",
                                "Use a verification code",
                                false,
                                disabled,
                                |shell, cx| {
                                    shell.submit_cloud_sign_in(DesktopSignInAction::SendCode, cx);
                                },
                                app,
                            )
                        }),
                )
                .children(model.methods.contains(&LoginMethod::MagicLink).then(|| {
                    self.action(
                        "desktop.shell.cloud_send_link",
                        "Send a magic link",
                        false,
                        disabled,
                        |shell, cx| {
                            shell.submit_cloud_sign_in(DesktopSignInAction::MagicLink, cx);
                        },
                        app,
                    )
                }))
                .into_any_element(),
            SignInStep::EnteringCode {
                email,
                resend_at_ms,
                ..
            } => div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(note(
                    format!("Enter the 6-digit code sent to {email}."),
                    palette,
                ))
                .child(self.field(
                    "desktop.shell.cloud_code",
                    "6-digit code",
                    "",
                    false,
                    "Verify code",
                    disabled,
                    |shell, value, cx| {
                        let code = value.trim();
                        if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
                            shell.submit_cloud_sign_in(
                                DesktopSignInAction::Code(code.to_owned()),
                                cx,
                            );
                        }
                    },
                    window,
                    app,
                ))
                .child(self.resend(false, resend_at_ms, model.now_ms, disabled, app))
                .children(model.methods.contains(&LoginMethod::MagicLink).then(|| {
                    self.action(
                        "desktop.shell.cloud_use_link",
                        "Use a magic link",
                        false,
                        disabled || model.now_ms < resend_at_ms,
                        |shell, cx| {
                            shell.submit_cloud_sign_in(DesktopSignInAction::MagicLink, cx);
                        },
                        app,
                    )
                }))
                .into_any_element(),
            SignInStep::WaitingMagicLink {
                email,
                resend_at_ms,
                ..
            } => div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(note(
                    format!("Open the sign-in link sent to {email}."),
                    palette,
                ))
                .child(self.resend(true, resend_at_ms, model.now_ms, disabled, app))
                .into_any_element(),
            SignInStep::WaitingOAuth { .. } => {
                note("Continue sign-in in your browser.", palette).into_any_element()
            }
            SignInStep::SolvingCaptcha { .. } => div()
                .id("desktop.shell.captcha")
                .snapshot("desktop.shell.captcha", Some(MODAL_ID))
                .p(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .child(note("Complete the security check to continue.", palette))
                .into_any_element(),
            SignInStep::Authenticated => {
                note("Your account is signed in.", palette).into_any_element()
            }
        };
        form = form.child(step);
        if can_go_back {
            form = form.child(self.action(
                "desktop.shell.cloud_back",
                "Back",
                false,
                disabled,
                |shell, cx| shell.restart_cloud_sign_in(cx),
                app,
            ));
        }
        if !model.available {
            form = form.child(note("Cloud sign-in is unavailable in this host.", palette));
        }
        form.into_any_element()
    }

    fn resend(
        &self,
        link: bool,
        at_ms: i64,
        now_ms: i64,
        disabled: bool,
        app: &mut App,
    ) -> ui::Stateful<ui::Div> {
        let waiting = now_ms < at_ms;
        let label = if link { "Resend link" } else { "Resend code" };
        let label = if waiting {
            format!(
                "{label} in {} s",
                at_ms.saturating_sub(now_ms).saturating_add(999) / 1000
            )
        } else {
            label.into()
        };
        self.action(
            "desktop.shell.cloud_resend",
            label,
            false,
            disabled || waiting,
            move |shell, cx| {
                shell.submit_cloud_sign_in(
                    if link {
                        DesktopSignInAction::MagicLink
                    } else {
                        DesktopSignInAction::SendCode
                    },
                    cx,
                );
            },
            app,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn field(
        &self,
        id: &'static str,
        label: &'static str,
        value: &str,
        secret: bool,
        submit: &'static str,
        disabled: bool,
        apply: impl Fn(&mut DesktopShellView, String, &mut Context<DesktopShellView>) + 'static,
        window: &mut Window,
        app: &mut App,
    ) -> AnyElement {
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let apply = Rc::new(apply);
        let submit_key = apply.clone();
        let mounted = Cell::new(false);
        let key =
            ui::ElementId::NamedInteger(id.into(), self.shell.read(app).cloud.dialog_revision);
        let input = window.use_keyed_state(key.clone(), app, |_, cx| {
            mounted.set(true);
            CloudTextInput::new(key, ui::snap_id!("{id}"), value, "", secret, palette, cx)
        });
        input.update(app, |input, _| {
            input.sync(
                disabled,
                palette,
                Rc::new(move |value, _, app| {
                    let _ = shell.update(app, |shell, cx| submit_key(shell, value, cx));
                }),
            );
        });
        if !disabled && (mounted.get() || self.shell.read(app).cloud_focus.is_focused(window)) {
            let focus = input.read(app).focus().clone();
            window.focus(&focus, app);
        }
        let click_input = input.clone();
        let shell = self.shell.downgrade();
        let button = action_button(submit, submit, palette, true, disabled).when(!disabled, |el| {
            el.on_click(move |_, _, app| {
                let value = click_input.update(app, |input, cx| {
                    let value = input.text().to_owned();
                    if secret {
                        input.clear();
                        cx.notify();
                    }
                    value
                });
                let _ = shell.update(app, |shell, cx| apply(shell, value, cx));
            })
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .child(label),
            )
            .child(input)
            .child(button)
            .into_any_element()
    }

    fn sign_out(
        &self,
        scope: affine_store::AccountScope,
        pending: usize,
        waiting: bool,
        busy: bool,
        app: &mut App,
    ) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(8.0)).child(note(
            if waiting {
                format!("Waiting for {pending} changes to sync.")
            } else {
                format!("{pending} changes have not synced. Choose what to do before signing out.")
            },
            self.palette,
        ));
        if !waiting {
            for (id, label, choice) in [
                (
                    "desktop.shell.cloud_wait",
                    "Wait until synced",
                    SignOutChoice::WaitUntilSynced,
                ),
                (
                    "desktop.shell.cloud_copy",
                    "Save local copy & sign out",
                    SignOutChoice::SaveLocalCopyThenSignOut,
                ),
                (
                    "desktop.shell.cloud_discard",
                    "Discard unsynced changes & sign out",
                    SignOutChoice::DiscardUnsyncedAndSignOut,
                ),
            ] {
                let scope = scope.clone();
                body = body.child(self.action(
                    id,
                    label,
                    choice == SignOutChoice::WaitUntilSynced,
                    busy,
                    move |shell, cx| {
                        shell.sign_out_cloud(scope.clone(), Some(choice), cx);
                    },
                    app,
                ));
            }
        }
        body.into_any_element()
    }

    fn enable_cloud(
        &self,
        phase: Option<EnableCloudPhase>,
        candidates: Vec<String>,
        cancel_only: bool,
        busy: bool,
        app: &mut App,
    ) -> AnyElement {
        let description = match phase {
            None | Some(EnableCloudPhase::Local) => {
                "Sync this workspace across your devices. You can keep editing while it uploads."
            }
            Some(EnableCloudPhase::Preparing) => "Preparing your workspace for upload.",
            Some(EnableCloudPhase::PendingConfirmation) => {
                "Checking whether the cloud workspace was created."
            }
            Some(EnableCloudPhase::Copying | EnableCloudPhase::CatchingUp) => {
                "Uploading your documents and files."
            }
            Some(EnableCloudPhase::Switching | EnableCloudPhase::Cloud) => {
                "Verifying the cloud copy and switching workspaces."
            }
        };
        let rows = candidates
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                self.action(
                    format!("desktop.shell.cloud_candidate.{index}"),
                    format!("Use workspace {id}"),
                    false,
                    busy || cancel_only,
                    move |shell, cx| shell.adopt_enable_cloud(id.clone(), cx),
                    app,
                )
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(note(description, self.palette))
            .children(rows)
            .children((!cancel_only).then(|| {
                self.action(
                    "desktop.shell.cloud_enable",
                    match phase {
                        None => "Enable AFFiNE Cloud",
                        Some(EnableCloudPhase::PendingConfirmation) => "Check again",
                        Some(EnableCloudPhase::Preparing) => "Retry",
                        _ => "Continue",
                    },
                    true,
                    busy,
                    |shell, cx| shell.advance_enable_cloud(cx),
                    app,
                )
            }))
            .children(phase.is_some().then(|| {
                self.action(
                    "desktop.shell.cloud_cancel_move",
                    "Cancel upload",
                    false,
                    busy,
                    |shell, cx| shell.cancel_enable_cloud(cx),
                    app,
                )
            }))
            .into_any_element()
    }

    fn action(
        &self,
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        primary: bool,
        disabled: bool,
        activate: impl Fn(&mut DesktopShellView, &mut Context<DesktopShellView>) + 'static,
        _app: &mut App,
    ) -> ui::Stateful<ui::Div> {
        let shell = self.shell.downgrade();
        action_button(id, title, self.palette, primary, disabled).when(!disabled, |el| {
            el.on_click(move |_, _, app| {
                let _ = shell.update(app, |shell, cx| activate(shell, cx));
            })
        })
    }
}

pub(super) fn note(text: impl Into<SharedString>, palette: DesktopPalette) -> ui::Div {
    div()
        .text_size(px(13.0))
        .text_color(palette.text_secondary)
        .child(text.into())
}

pub(crate) fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    palette: DesktopPalette,
    primary: bool,
    disabled: bool,
) -> ui::Stateful<ui::Div> {
    let id = id.into();
    div()
        .id(id.clone())
        .snapshot(id, None)
        .min_h(px(34.0))
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if primary {
            palette.accent
        } else {
            palette.border
        })
        .bg(if primary {
            palette.accent
        } else {
            palette.bg_elevated
        })
        .text_color(if primary {
            ui::rgb(0xffffff).into()
        } else {
            palette.text_primary
        })
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |el| el.opacity(0.55))
        .when(!disabled, |el| {
            el.tab_index(0).cursor_pointer().hover(move |style| {
                style.bg(if primary {
                    palette.accent
                } else {
                    palette.hover_color
                })
            })
        })
        .child(label.into())
}
