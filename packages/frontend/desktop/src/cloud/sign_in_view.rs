//! Desktop sign-in form and its dialog navigation.

use std::{cell::Cell, rc::Rc};

use affine_client::{auth::SignInStep, remote::LoginMethod};
use affine_store::CanonicalOrigin;
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, Context, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Stateful, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons;

use super::{
    CloudDialog, DesktopSignInAction as Action,
    input::CloudTextInput,
    view::{CloudModal, MODAL_ID, SignInButton, note},
};
use crate::{
    DesktopFlexExt, DesktopShellView,
    i18n::{
        SignInStrings, extract_password_link_label, format_code_hint, format_resend_in,
        localize_sign_in_error, parse_legal_message, sign_in,
    },
};

#[derive(Clone, Copy)]
enum Field {
    Email,
    Password,
    Code,
    Server,
}

struct FieldSpec {
    id: &'static str,
    label_snapshot: &'static str,
    submit_id: &'static str,
    label: &'static str,
    placeholder: &'static str,
    submit_label: &'static str,
}

impl Field {
    const fn spec(self, s: &'static SignInStrings) -> FieldSpec {
        match self {
            Self::Email => FieldSpec {
                id: "desktop.shell.cloud_email",
                label_snapshot: "desktop.shell.cloud_email.label",
                submit_id: "Continue with email",
                label: s.email_label,
                placeholder: s.email_placeholder,
                submit_label: s.email_continue,
            },
            Self::Password => FieldSpec {
                id: "desktop.shell.cloud_password",
                label_snapshot: "desktop.shell.cloud_password.label",
                submit_id: "Sign in",
                label: s.password_label,
                placeholder: s.password_label,
                submit_label: s.sign_in_title,
            },
            Self::Code => FieldSpec {
                id: "desktop.shell.cloud_code",
                label_snapshot: "desktop.shell.cloud_code.label",
                submit_id: "Verify code",
                label: s.code_label,
                placeholder: s.code_label,
                submit_label: s.code_continue,
            },
            Self::Server => FieldSpec {
                id: "desktop.shell.cloud_origin",
                label_snapshot: "desktop.shell.cloud_origin.label",
                submit_id: "Add server",
                label: s.server_url_label,
                placeholder: "https://your-server.com",
                submit_label: s.server_connect,
            },
        }
    }

    fn submit(
        self,
        shell: &mut DesktopShellView,
        value: String,
        cx: &mut Context<DesktopShellView>,
    ) {
        if value.is_empty() {
            return;
        }
        let action = match self {
            Self::Email => Action::Email(value),
            Self::Password => Action::Password(value),
            Self::Code => Action::Code(value),
            Self::Server => return shell.add_cloud_server(value, cx),
        };
        shell.submit_cloud_sign_in(action, cx);
    }
}

impl CloudModal {
    pub(super) fn sign_in_logo(&self) -> impl IntoElement + use<> {
        svg()
            .data(icons::LOGO_1.svg.as_bytes())
            .size(px(32.0))
            .text_color(self.palette.text_primary)
    }

    pub(super) fn sign_in(&self, window: &mut Window, app: &mut App) -> AnyElement {
        let shell = self.shell.read(app);
        let Some(CloudDialog::SignIn {
            origin,
            required_scope,
            step,
            methods,
            email,
            oauth_error,
            ..
        }) = &shell.cloud.dialog
        else {
            return div().into_any_element();
        };
        let s = sign_in(&shell.state.display_language);
        let origin = origin.clone();
        let step = step.clone();
        let methods = methods.clone();
        let email = email.clone();
        let allow_switch = required_scope.is_none();
        let available = shell.cloud_available();
        let disabled = shell.cloud.busy || !available;
        let now_ms = shell.cloud_now_ms();
        let native = shell.cloud.native;
        let servers = shell.cloud.servers.clone();
        let server = servers
            .iter()
            .find(|entry| entry.base_url == origin.as_str());
        let name = server.and_then(|entry| entry.config.as_ref()?.get("name")?.as_str());
        let hosted = server.is_some_and(|entry| entry.is_self_hosted);
        let error = if *oauth_error {
            Some(s.sign_in_failed.to_owned())
        } else {
            shell
                .cloud
                .error
                .as_deref()
                .map(|error| localize_sign_in_error(error, s))
        };
        let palette = self.palette;
        let host = origin
            .as_str()
            .split_once("://")
            .map_or(origin.as_str(), |(_, host)| host);
        let server_label = name.filter(|name| !name.is_empty()).unwrap_or(host);
        let can_go_back = !matches!(step, SignInStep::Idle | SignInStep::Authenticated);
        let content = match step {
            SignInStep::Idle => {
                let providers = server
                    .and_then(|entry| entry.config.as_ref())
                    .and_then(|config| config.get("oauthProviders"))
                    .and_then(serde_json::Value::as_array);
                let buttons = providers
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .enumerate()
                    .map(|(index, provider)| {
                        let (name, icon) = match provider.to_ascii_lowercase().as_str() {
                            "google" => ("Google", Some(icons::GOOGLE)),
                            "github" => ("GitHub", Some(icons::GITHUB)),
                            "apple" => ("Apple", Some(icons::APPLE)),
                            "oidc" => ("OIDC", Some(icons::LOCK)),
                            _ => (provider, None),
                        };
                        let provider = provider.to_owned();
                        self.sign_in_action(
                            format!("desktop.shell.cloud_oauth.{index}"),
                            format!("Continue with {name}"),
                            icon,
                            disabled,
                            move |shell, cx| {
                                shell.submit_cloud_sign_in(Action::OAuth(provider.clone()), cx)
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                let divider = (!buttons.is_empty()).then(|| {
                    let line = || div().h(px(1.0)).flex_1().bg(palette.border);
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .snapshot("desktop.shell.cloud_or", Some(MODAL_ID))
                        .snapshot_text("or")
                        .child(line())
                        .child(note("or", palette))
                        .child(line())
                });
                form_stack()
                    .children(buttons)
                    .children(divider)
                    .child(self.field(Field::Email, &email, disabled, error, window, app))
                    .children(servers.iter().enumerate().filter_map(|(index, entry)| {
                        let other = CanonicalOrigin::parse(&entry.base_url).ok()?;
                        if !allow_switch || other == origin {
                            return None;
                        }
                        let label = if entry.is_self_hosted {
                            entry.base_url.clone()
                        } else {
                            "AFFiNE Cloud".to_owned()
                        };
                        Some(self.sign_in_action(
                            format!("desktop.shell.cloud_server_pick.{index}"),
                            label,
                            None,
                            disabled,
                            move |shell, cx| {
                                let email = shell.sign_in_email();
                                shell.open_cloud_sign_in(Some(other.clone()), None, email, cx);
                            },
                        ))
                    }))
                    .children(native.then(|| {
                        self.sign_in_link(
                            "desktop.shell.cloud_add_server",
                            s.add_server,
                            Some(icons::PUBLISH),
                            disabled,
                            DesktopShellView::open_sign_in_add_server,
                        )
                    }))
                    .child(self.sign_in_link(
                        "desktop.shell.cloud_continue_local",
                        s.continue_local,
                        Some(icons::LOCAL_WORKSPACE),
                        false,
                        DesktopShellView::continue_with_local,
                    ))
                    .child(self.legal_links(s))
                    .into_any_element()
            }
            SignInStep::EnteringPassword { email } => {
                let can_use_mail = methods.contains(&LoginMethod::MagicLink)
                    || methods.contains(&LoginMethod::VerificationCode);
                let mail = |shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>| {
                    shell.submit_cloud_sign_in(Action::SendCode, cx);
                };
                form_stack()
                    .child(note(email, palette))
                    .child(self.field(Field::Password, "", disabled, error, window, app))
                    .children(can_use_mail.then(|| {
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(4.0))
                            .child(self.sign_in_link(
                                "desktop.shell.cloud_forgot_password",
                                s.forgot_password,
                                None,
                                disabled,
                                mail,
                            ))
                            .children((!hosted).then(|| {
                                self.sign_in_link(
                                    "desktop.shell.cloud_send_link",
                                    s.magic_link_sign_in,
                                    None,
                                    disabled,
                                    mail,
                                )
                            }))
                    }))
                    .into_any_element()
            }
            SignInStep::EnteringCode {
                email,
                resend_at_ms,
                ..
            } => form_stack()
                .child(note(format_code_hint(s.code_hint, &email), palette))
                .child(self.field(Field::Code, "", disabled, error, window, app))
                .child(self.resend(false, resend_at_ms, now_ms, disabled, s))
                .children(methods.contains(&LoginMethod::Password).then(|| {
                    self.sign_in_link(
                        "desktop.shell.cloud_use_password",
                        extract_password_link_label(s.code_password_link),
                        None,
                        disabled,
                        |shell, cx| shell.submit_cloud_sign_in(Action::PasswordPage, cx),
                    )
                }))
                .into_any_element(),
            SignInStep::WaitingMagicLink {
                email,
                resend_at_ms,
                ..
            } => form_stack()
                .child(note(
                    format!("Open the sign-in link sent to {email}."),
                    palette,
                ))
                .children(error.map(|error| self.sign_in_error(error)))
                .child(self.resend(true, resend_at_ms, now_ms, disabled, s))
                .into_any_element(),
            SignInStep::WaitingOAuth { .. } => form_stack()
                .child(note("Continue sign-in in your browser.", palette))
                .children(error.map(|error| self.sign_in_error(error)))
                .into_any_element(),
            SignInStep::SolvingCaptcha { .. } => form_stack()
                .id("desktop.shell.captcha")
                .snapshot("desktop.shell.captcha", Some(MODAL_ID))
                .child(note("Complete the security check to continue.", palette))
                .children(error.map(|error| self.sign_in_error(error)))
                .into_any_element(),
            SignInStep::Authenticated => note(s.signed_in, palette).into_any_element(),
        };
        form_stack()
            .child(
                div()
                    .text_align(ui::TextAlign::Center)
                    .child(note(server_label.to_owned(), palette)),
            )
            .child(content)
            .children(can_go_back.then(|| self.back(disabled, s)))
            .children(
                (!available).then(|| note("Cloud sign-in is unavailable in this host.", palette)),
            )
            .into_any_element()
    }

    pub(super) fn add_server(&self, window: &mut Window, app: &mut App) -> AnyElement {
        let shell = self.shell.read(app);
        let s = sign_in(&shell.state.display_language);
        let busy = shell.cloud.busy;
        let available = shell.cloud_available();
        let from_sign_in = matches!(shell.cloud.dialog, Some(CloudDialog::SignIn { .. }));
        let draft = match &shell.cloud.dialog {
            Some(CloudDialog::SignIn {
                server_draft: Some(draft),
                ..
            }) => draft.clone(),
            _ => String::new(),
        };
        form_stack()
            .child(note(s.add_server, self.palette))
            .child(self.field(Field::Server, &draft, busy || !available, None, window, app))
            .children(from_sign_in.then(|| self.back(busy, s)))
            .into_any_element()
    }

    fn back(&self, disabled: bool, s: &'static SignInStrings) -> Stateful<Div> {
        self.sign_in_link(
            "desktop.shell.cloud_back",
            s.back,
            None,
            disabled,
            DesktopShellView::restart_cloud_sign_in,
        )
    }

    fn resend(
        &self,
        link: bool,
        deadline: i64,
        now_ms: i64,
        disabled: bool,
        s: &'static SignInStrings,
    ) -> Stateful<Div> {
        let seconds = deadline.saturating_sub(now_ms).saturating_add(999) / 1000;
        let text = if seconds > 0 {
            format_resend_in(s.code_resend_hint, seconds)
        } else {
            s.code_resend.to_owned()
        };
        self.sign_in_link(
            "desktop.shell.cloud_resend",
            text,
            None,
            disabled || seconds > 0,
            move |shell, cx| {
                shell.submit_cloud_sign_in(
                    if link {
                        Action::MagicLink
                    } else {
                        Action::SendCode
                    },
                    cx,
                )
            },
        )
    }

    fn field(
        &self,
        kind: Field,
        value: &str,
        disabled: bool,
        error: Option<String>,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        let s = sign_in(&self.shell.read(app).state.display_language);
        let FieldSpec {
            id,
            label_snapshot,
            submit_id,
            label,
            placeholder,
            submit_label,
        } = kind.spec(s);
        let secret = matches!(kind, Field::Password);
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let edit_shell = shell.clone();
        let is_email = matches!(kind, Field::Email);
        let mounted = Cell::new(false);
        let key =
            ui::ElementId::NamedInteger(id.into(), self.shell.read(app).cloud.dialog_revision);
        let input = window.use_keyed_state(key.clone(), app, |_, cx| {
            mounted.set(true);
            CloudTextInput::new(
                key,
                ui::snap_id!("{id}"),
                value,
                placeholder,
                secret,
                palette,
                cx,
            )
        });
        input.update(app, |input, _| {
            input.sync_sign_in(
                disabled,
                palette,
                placeholder,
                error.is_some(),
                Rc::new(move |value, _, app| {
                    let _ = shell.update(app, |shell, cx| kind.submit(shell, value, cx));
                }),
                Rc::new(move |value, _, app| {
                    let _ = edit_shell.update(app, |shell, cx| {
                        if is_email
                            && let Some(CloudDialog::SignIn {
                                email, oauth_error, ..
                            }) = &mut shell.cloud.dialog
                        {
                            *email = value.to_owned();
                            *oauth_error = false;
                        }
                        if !shell.cloud.busy {
                            shell.cloud.error = None;
                        }
                        cx.notify();
                    });
                }),
            );
        });
        let field = input.read(app);
        if !disabled && (mounted.get() || self.shell.read(app).cloud_focus.is_focused(window)) {
            window.focus(&field.focus().clone(), app);
        }
        let field = input.read(app);
        let empty = field.text().is_empty();
        let reveal =
            secret.then(|| self.password_toggle(input.clone(), field.password_visible(), disabled));
        let submitted = input.clone();
        let submit_shell = self.shell.downgrade();
        let button = self
            .sign_in_button(
                submit_id,
                submit_label,
                None,
                if is_email {
                    SignInButton::Outline
                } else {
                    SignInButton::Accent
                },
                disabled || empty,
            )
            .when(is_email, |button| {
                button.child(
                    svg()
                        .data(icons::ARROW_RIGHT_BIG.svg.as_bytes())
                        .size(px(16.0))
                        .text_color(if disabled || empty {
                            palette.text_secondary
                        } else {
                            palette.accent
                        }),
                )
            })
            .when(!disabled && !empty, |button| {
                button.on_click(move |_, _, app| {
                    if let Some(value) = submitted.read(app).submission() {
                        let _ = submit_shell.update(app, |shell, cx| kind.submit(shell, value, cx));
                    }
                })
            });
        let focus = input.read(app).focus().clone();
        let input = input.into_any_element();
        let input = match &self.scroll {
            Some(scroll) => scroll.track(input, focus).into_any_element(),
            None => input,
        };
        form_stack()
            .child(
                div()
                    .snapshot(label_snapshot, Some(MODAL_ID))
                    .snapshot_text(label)
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w_0().child(input))
                    .children(reveal),
            )
            .children(error.map(|error| self.sign_in_error(error)))
            .child(button)
    }

    fn password_toggle(
        &self,
        input: Entity<CloudTextInput>,
        visible: bool,
        disabled: bool,
    ) -> Stateful<Div> {
        let label = if visible {
            "Hide password"
        } else {
            "Show password"
        };
        let icon = if visible {
            icons::INVISIBLE
        } else {
            icons::VIEW
        };
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let field = input.clone();
        div()
            .id("desktop.shell.cloud_password_visibility")
            .snapshot("desktop.shell.cloud_password_visibility", Some(MODAL_ID))
            .snapshot_text(label)
            .size(px(32.0))
            .flex_shrink(0.0)
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_primary),
            )
            .when(!disabled, |button| {
                button
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_color))
                    .focus_visible(move |style| style.border_1().border_color(palette.accent))
                    .capture_any_mouse_down(move |event, window, app| {
                        if event.button == MouseButton::Left
                            && field.read(app).focus().is_focused(window)
                        {
                            window.prevent_default();
                        }
                    })
                    .on_click(move |_, _, app| {
                        input.update(app, |input, cx| {
                            input.toggle_password_visibility();
                            cx.notify();
                        });
                        let _ = shell.update(app, |_, cx| cx.notify());
                    })
            })
    }

    fn legal_links(&self, s: &'static SignInStrings) -> impl IntoElement + use<> {
        let palette = self.palette;
        let parsed = parse_legal_message(s.legal_message);
        let link = |id, text: &'static str, url| {
            div()
                .id(id)
                .snapshot(id, Some(MODAL_ID))
                .snapshot_text(text)
                .min_w(px(24.0))
                .min_h(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .tab_index(0)
                .cursor_pointer()
                .text_color(palette.text_primary)
                .underline()
                .focus_visible(move |style| style.border_1().border_color(palette.accent))
                .on_click(move |_, _, app| app.open_url(url))
                .child(text)
        };
        let span = |text: &'static str| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| note(trimmed, palette).text_size(px(12.0)))
        };
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(4.0))
            .text_size(px(12.0))
            .children(span(parsed.prefix))
            .child(link(
                "desktop.shell.cloud_terms",
                parsed.terms,
                "https://affine.pro/terms",
            ))
            .children(span(parsed.middle))
            .child(link(
                "desktop.shell.cloud_privacy",
                parsed.privacy,
                "https://affine.pro/privacy",
            ))
            .children(span(parsed.suffix))
    }

    fn sign_in_error(&self, error: String) -> Div {
        div()
            .snapshot("desktop.shell.cloud_error", Some(MODAL_ID))
            .snapshot_text(error.clone())
            .text_size(px(13.0))
            .text_color(self.palette.danger)
            .child(error)
    }
}

fn form_stack() -> Div {
    div().flex().flex_col().flex_shrink(0.0).gap(px(8.0))
}

impl DesktopShellView {
    pub(super) fn begin_reopened_sign_in(&mut self, cloud: &mut super::DesktopCloud) {
        if let Some(CloudDialog::SignIn {
            origin,
            required_scope,
            ..
        }) = &self.cloud.dialog
        {
            self.cloud.error = cloud
                .begin_sign_in(origin.clone(), required_scope.clone())
                .err()
                .map(|error| error.to_string());
        }
    }

    fn continue_with_local(&mut self, cx: &mut Context<Self>) {
        self.leave_cloud_dialog(cx);
        if self.state.store.active_workspace().kind == crate::WorkspaceKind::Cloud
            && let Some(index) = self
                .state
                .store
                .workspaces
                .iter()
                .position(|entry| entry.kind == crate::WorkspaceKind::Local)
        {
            self.select_local_workspace(index, false, cx);
        }
    }

    fn sign_in_email(&self) -> String {
        match &self.cloud.dialog {
            Some(CloudDialog::SignIn { email, .. }) => email.clone(),
            _ => String::new(),
        }
    }

    fn open_sign_in_add_server(&mut self, cx: &mut Context<Self>) {
        if !self.cloud.native || self.cloud.busy {
            return;
        }
        if let Some(CloudDialog::SignIn { server_draft, .. }) = &mut self.cloud.dialog {
            *server_draft = Some(String::new());
            self.cloud.dialog_revision = self.cloud.dialog_revision.wrapping_add(1);
            self.cloud.error = None;
            cx.notify();
        }
    }

    pub(super) fn escape_cloud_dialog(&mut self, cx: &mut Context<Self>) {
        match &self.cloud.dialog {
            Some(CloudDialog::SignIn {
                step, server_draft, ..
            }) if !self.cloud.busy
                && (server_draft.is_some() || !matches!(step, SignInStep::Idle)) =>
            {
                self.restart_cloud_sign_in(cx);
            }
            _ => self.leave_cloud_dialog(cx),
        }
    }

    fn restart_cloud_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(CloudDialog::SignIn {
            origin,
            required_scope,
            email,
            ..
        }) = &self.cloud.dialog
        {
            self.open_cloud_sign_in(
                Some(origin.clone()),
                required_scope.clone(),
                email.clone(),
                cx,
            );
        }
    }

    fn add_cloud_server(&mut self, endpoint: String, cx: &mut Context<Self>) {
        let Some(runtime) = self.cloud_runtime.as_ref() else {
            return;
        };
        if !runtime.registry.can_add_self_hosted() {
            return;
        }
        let origin = match runtime.registry.validate_endpoint(&endpoint) {
            Ok(origin) => origin,
            Err(error) => {
                self.cloud.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let email = self.sign_in_email();
        let scoped = matches!(
            &self.cloud.dialog,
            Some(CloudDialog::SignIn {
                required_scope: Some(_),
                ..
            })
        );
        if self
            .cloud
            .servers
            .iter()
            .any(|server| server.base_url == origin.as_str())
        {
            if scoped {
                self.restart_cloud_sign_in(cx);
            } else {
                self.open_cloud_sign_in(Some(origin), None, email, cx);
            }
            return;
        }
        let probe_origin = origin.clone();
        let revision = self.cloud.dialog_revision;
        self.run_cloud(
            async move |cloud| cloud.probe_server(&probe_origin).await,
            move |this, probe, cx| {
                if this.cloud.dialog_revision != revision {
                    return;
                }
                let Some(runtime) = this.cloud_runtime.as_mut() else {
                    return;
                };
                if let Err(error) = runtime.register_server(&origin, probe) {
                    this.cloud.error = Some(error.to_string());
                    return;
                }
                runtime.publish(&mut this.cloud);
                if scoped {
                    this.restart_cloud_sign_in(cx);
                } else {
                    this.open_cloud_sign_in(Some(origin), None, email, cx);
                }
            },
            cx,
        );
    }
}
