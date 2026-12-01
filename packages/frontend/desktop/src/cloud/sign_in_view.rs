//! Desktop sign-in form and its dialog navigation.

use std::{cell::Cell, rc::Rc};

use affine_client::{auth::SignInStep, remote::LoginMethod};
use affine_i18n::Key;
use affine_store::CanonicalOrigin;
use ui::prelude::FluentBuilder as _;
use ui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    CloudDialog, DesktopSignInAction as Action,
    input::CloudTextInput,
    sign_in_style::{
        SignInButton, SignInCtx, SignInTokens, form_stack, legal_links_view, or_divider,
    },
    view::{CloudModal, MODAL_ID, note},
};
use crate::{DesktopFlexExt, DesktopShellView};

#[derive(Clone, Copy)]
enum Field {
    Email,
    Password,
    Code,
    Server,
}

struct FieldSpec {
    id: &'static str,
    label_snapshot: ui::SnapshotId,
    submit_id: &'static str,
    submit_snapshot: ui::SnapshotId,
    label: &'static str,
    placeholder: &'static str,
    submit_label: &'static str,
}

impl Field {
    fn spec(self, locale: Locale) -> FieldSpec {
        match self {
            Self::Email => FieldSpec {
                id: "desktop.shell.cloud_email",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_email.label"),
                submit_id: "Continue with email",
                submit_snapshot: ui::snap_id!("Continue with email"),
                label: Key::CloudSignInEmailLabel.t(locale),
                placeholder: Key::CloudSignInEmailPlaceholder.t(locale),
                submit_label: Key::CloudSignInEmailContinue.t(locale),
            },
            Self::Password => FieldSpec {
                id: "desktop.shell.cloud_password",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_password.label"),
                submit_id: "Sign in",
                submit_snapshot: ui::snap_id!("Sign in"),
                label: Key::CloudSignInPasswordLabel.t(locale),
                placeholder: Key::CloudSignInPasswordLabel.t(locale),
                submit_label: Key::CloudSignInSignInTitle.t(locale),
            },
            Self::Code => FieldSpec {
                id: "desktop.shell.cloud_code",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_code.label"),
                submit_id: "Verify code",
                submit_snapshot: ui::snap_id!("Verify code"),
                label: Key::CloudSignInCodeLabel.t(locale),
                placeholder: Key::CloudSignInCodeLabel.t(locale),
                submit_label: Key::CloudSignInCodeContinue.t(locale),
            },
            Self::Server => FieldSpec {
                id: "desktop.shell.cloud_origin",
                label_snapshot: ui::snap_id!("desktop.shell.cloud_origin.label"),
                submit_id: "Add server",
                submit_snapshot: ui::snap_id!("Add server"),
                label: Key::CloudSignInServerUrlLabel.t(locale),
                placeholder: "https://your-server.com",
                submit_label: Key::CloudSignInServerConnect.t(locale),
            },
        }
    }

    fn submit(
        self,
        shell: &mut DesktopShellView,
        value: String,
        cx: &mut Context<DesktopShellView>,
    ) {
        if value.is_empty() && !matches!(self, Self::Email) {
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
    pub(super) fn sign_in(
        &self,
        tokens: SignInTokens,
        window: &mut Window,
        app: &mut App,
    ) -> AnyElement {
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
        let locale = shell.state.locale();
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
        let hosted = server.is_some_and(|entry| entry.is_self_hosted);
        let error = if *oauth_error {
            Some(Key::CloudSignInSignInFailed.t(locale).to_owned())
        } else {
            shell
                .cloud
                .error
                .as_deref()
                .map(|error| crate::locale_format::localize_sign_in_error(locale, error))
        };
        let palette = self.palette;
        let ctx = SignInCtx {
            shell: &self.shell,
            palette,
            tokens,
        };
        let hosted_idle_back = hosted && matches!(step, SignInStep::Idle) && allow_switch;
        let can_go_back =
            hosted_idle_back || !matches!(step, SignInStep::Idle | SignInStep::Authenticated);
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
                        let (name, icon, style) = match provider.to_ascii_lowercase().as_str() {
                            "google" => ("Google", Some(icons::GOOGLE), SignInButton::Primary),
                            "github" => ("GitHub", Some(icons::GITHUB), SignInButton::Primary),
                            "apple" => ("Apple", Some(icons::APPLE), SignInButton::Apple),
                            "oidc" => ("OIDC", Some(icons::LOCK), SignInButton::Primary),
                            _ => (provider, None, SignInButton::Primary),
                        };
                        let provider = provider.to_owned();
                        ctx.action(
                            ("desktop.shell.cloud_oauth", index),
                            ui::snap_id!("desktop.shell.cloud_oauth.{index}"),
                            format!("Continue with {name}"),
                            icon,
                            style,
                            disabled,
                            move |shell, cx| {
                                shell.submit_cloud_sign_in(Action::OAuth(provider.clone()), cx)
                            },
                        )
                    })
                    .collect::<Vec<_>>();
                let has_oauth = !buttons.is_empty();
                let oauth_group =
                    has_oauth.then(|| div().flex().flex_col().gap(px(12.0)).children(buttons));
                let divider =
                    has_oauth.then(|| or_divider(ui::snap_id!("desktop.shell.cloud_or"), tokens));
                let extra = (!hosted).then(|| {
                    let server_picks = servers.iter().enumerate().filter_map(|(index, entry)| {
                        let other = CanonicalOrigin::parse(&entry.base_url).ok()?;
                        if !allow_switch || other == origin {
                            return None;
                        }
                        let label = if entry.is_self_hosted {
                            entry.base_url.clone()
                        } else {
                            "AFFiNE Cloud".to_owned()
                        };
                        Some(ctx.link_blue(
                            ("desktop.shell.cloud_server_pick", index),
                            ui::snap_id!("desktop.shell.cloud_server_pick.{index}"),
                            label,
                            None,
                            disabled,
                            move |shell, cx| {
                                let email = shell.sign_in_email();
                                shell.open_cloud_sign_in(Some(other.clone()), None, email, cx);
                            },
                        ))
                    });
                    let skip_section = div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .children(server_picks)
                        .children(native.then(|| {
                            ctx.link_blue(
                                "desktop.shell.cloud_add_server",
                                ui::snap_id!("desktop.shell.cloud_add_server"),
                                Key::CloudSignInAddServer.t(locale),
                                Some(icons::PUBLISH),
                                disabled,
                                DesktopShellView::open_sign_in_add_server,
                            )
                        }))
                        .children((!native).then(|| {
                            div()
                                .snapshot(
                                    ui::snap_id!("desktop.shell.cloud_skip_hint"),
                                    Some(MODAL_ID),
                                )
                                .snapshot_text(Key::CloudSignInSkipHint.t(locale))
                                .text_size(px(12.0))
                                .line_height(px(20.0))
                                .font_weight(ui::FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .child(Key::CloudSignInSkipHint.t(locale))
                        }))
                        .child(ctx.link_blue(
                            "desktop.shell.cloud_continue_local",
                            ui::snap_id!("desktop.shell.cloud_continue_local"),
                            Key::CloudSignInContinueLocal.t(locale),
                            Some(icons::LOCAL_WORKSPACE),
                            false,
                            DesktopShellView::continue_with_local,
                        ));
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(legal_links_view(locale, tokens, window, app))
                        .child(or_divider(
                            ui::snap_id!("desktop.shell.cloud_skip_divider"),
                            tokens,
                        ))
                        .child(skip_section)
                });
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink(0.0)
                    .gap(px(12.0))
                    .children(oauth_group)
                    .children(divider)
                    .child(self.field(Field::Email, &email, disabled, error, ctx, window, app))
                    .children(extra)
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
                    .child(self.field(Field::Password, "", disabled, error, ctx, window, app))
                    .children(can_use_mail.then(|| {
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(4.0))
                            .child(ctx.link(
                                "desktop.shell.cloud_forgot_password",
                                ui::snap_id!("desktop.shell.cloud_forgot_password"),
                                Key::CloudSignInForgotPassword.t(locale),
                                None,
                                disabled,
                                mail,
                            ))
                            .children((!hosted).then(|| {
                                ctx.link(
                                    "desktop.shell.cloud_send_link",
                                    ui::snap_id!("desktop.shell.cloud_send_link"),
                                    Key::CloudSignInMagicLinkSignIn.t(locale),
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
                .child(note(
                    affine_i18n::cloud_sign_in_code_hint(locale, &email),
                    palette,
                ))
                .child(self.field(Field::Code, "", disabled, error, ctx, window, app))
                .child(self.resend(false, resend_at_ms, now_ms, disabled, locale, ctx))
                .children(methods.contains(&LoginMethod::Password).then(|| {
                    ctx.link(
                        "desktop.shell.cloud_use_password",
                        ui::snap_id!("desktop.shell.cloud_use_password"),
                        crate::locale_format::extract_password_link_label(
                            Key::CloudSignInCodePasswordLink.t(locale),
                        ),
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
                    affine_i18n::cloud_sign_in_magic_link_hint(locale, &email),
                    palette,
                ))
                .children(error.map(|error| ctx.error(error)))
                .child(self.resend(true, resend_at_ms, now_ms, disabled, locale, ctx))
                .into_any_element(),
            SignInStep::WaitingOAuth { .. } => form_stack()
                .child(note(Key::CloudSignInOauthWaitingHint.t(locale), palette))
                .children(error.map(|error| ctx.error(error)))
                .into_any_element(),
            SignInStep::SolvingCaptcha { .. } => form_stack()
                .id("desktop.shell.captcha")
                .snapshot(ui::snap_id!("desktop.shell.captcha"), Some(MODAL_ID))
                .child(note(Key::CloudSignInCaptchaRequiredHint.t(locale), palette))
                .children(error.map(|error| ctx.error(error)))
                .into_any_element(),
            SignInStep::Authenticated => {
                note(Key::CloudSignInSignedIn.t(locale), palette).into_any_element()
            }
        };
        form_stack()
            .flex_1()
            .gap(px(16.0))
            .child(content)
            .children(
                (!available).then(|| note(Key::CloudSignInCloudUnavailableHint.t(locale), palette)),
            )
            .children(can_go_back.then(|| div().flex_1()))
            .children(can_go_back.then(|| {
                div().pt(px(8.0)).flex().justify_center().child(self.back(
                    disabled,
                    hosted_idle_back,
                    locale,
                    ctx,
                ))
            }))
            .into_any_element()
    }

    pub(super) fn add_server(
        &self,
        tokens: SignInTokens,
        window: &mut Window,
        app: &mut App,
    ) -> AnyElement {
        let shell = self.shell.read(app);
        let locale = shell.state.locale();
        let busy = shell.cloud.busy;
        let available = shell.cloud_available();
        let from_sign_in = matches!(shell.cloud.dialog, Some(CloudDialog::SignIn { .. }));
        let error = from_sign_in
            .then(|| {
                shell
                    .cloud
                    .error
                    .as_deref()
                    .map(|error| crate::locale_format::localize_server_error(locale, error))
            })
            .flatten();
        let draft = match &shell.cloud.dialog {
            Some(CloudDialog::SignIn {
                server_draft: Some(draft),
                ..
            }) => draft.clone(),
            _ => String::new(),
        };
        let ctx = SignInCtx {
            shell: &self.shell,
            palette: self.palette,
            tokens,
        };
        form_stack()
            .flex_1()
            .gap(px(16.0))
            .children(
                (!from_sign_in).then(|| note(Key::CloudSignInAddServer.t(locale), self.palette)),
            )
            .child(self.field(
                Field::Server,
                &draft,
                busy || !available,
                error,
                ctx,
                window,
                app,
            ))
            .children(from_sign_in.then(|| div().flex_1()))
            .children(from_sign_in.then(|| {
                div()
                    .pt(px(8.0))
                    .flex()
                    .justify_center()
                    .child(self.back(busy, false, locale, ctx))
            }))
            .into_any_element()
    }

    fn back(
        &self,
        disabled: bool,
        to_official_cloud: bool,
        locale: Locale,
        ctx: SignInCtx<'_>,
    ) -> Stateful<Div> {
        ctx.link(
            "desktop.shell.cloud_back",
            ui::snap_id!("desktop.shell.cloud_back"),
            Key::CloudSignInBack.t(locale),
            Some(icons::ARROW_LEFT_SMALL),
            disabled,
            move |shell, cx| {
                if to_official_cloud {
                    let email = shell.sign_in_email();
                    shell.open_cloud_sign_in(None, None, email, cx);
                } else {
                    shell.restart_cloud_sign_in(cx);
                }
            },
        )
    }

    fn resend(
        &self,
        link: bool,
        deadline: i64,
        now_ms: i64,
        disabled: bool,
        locale: Locale,
        ctx: SignInCtx<'_>,
    ) -> Stateful<Div> {
        let seconds = deadline.saturating_sub(now_ms).saturating_add(999) / 1000;
        let text = if seconds > 0 {
            affine_i18n::cloud_sign_in_code_resend_hint(locale, &seconds.max(0))
        } else {
            Key::CloudSignInCodeResend.t(locale).to_owned()
        };
        ctx.link(
            "desktop.shell.cloud_resend",
            ui::snap_id!("desktop.shell.cloud_resend"),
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

    #[allow(clippy::too_many_arguments)]
    fn field(
        &self,
        kind: Field,
        value: &str,
        disabled: bool,
        error: Option<String>,
        ctx: SignInCtx<'_>,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        let locale = self.shell.read(app).state.locale();
        let FieldSpec {
            id,
            label_snapshot,
            submit_id,
            submit_snapshot,
            label,
            placeholder,
            submit_label,
        } = kind.spec(locale);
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
        let tokens = ctx.tokens;
        let input_theme = tokens.input_theme();
        input.update(app, |input, _| {
            input.sync_sign_in_themed(
                disabled,
                palette,
                input_theme,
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
            secret.then(|| ctx.password_toggle(input.clone(), field.password_visible(), disabled));
        let submitted = input.clone();
        let submit_shell = self.shell.downgrade();
        let button_disabled = if is_email {
            disabled
        } else {
            disabled || empty
        };
        let button = ctx
            .button(
                submit_id,
                submit_snapshot,
                submit_label,
                None,
                if is_email {
                    SignInButton::EmailContinue
                } else {
                    SignInButton::Primary
                },
                button_disabled,
            )
            .when(is_email, |button| {
                button.child(
                    svg()
                        .data(icons::ARROW_RIGHT_BIG.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(if disabled {
                            palette.text_secondary
                        } else {
                            tokens.blue
                        }),
                )
            })
            .when(!button_disabled, |button| {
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
        div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .child(
                div()
                    .snapshot(label_snapshot, Some(MODAL_ID))
                    .snapshot_text(label)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(tokens.label_color)
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w_0().child(input))
                    .children(reveal),
            )
            .children(error.map(|error| ctx.error(error)))
            .child(button)
    }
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::sign_in_style::SignInTokens;
    use ui::ElementId;
    use ui_tokens::ThemeMode;

    #[test]
    fn sign_in_interactive_element_ids_are_unique() {
        let mut ids: HashSet<ElementId> = HashSet::new();
        for index in 0..4usize {
            assert!(ids.insert(("desktop.shell.cloud_oauth", index).into()));
            assert!(ids.insert(("desktop.shell.cloud_server_pick", index).into()));
            assert!(ids.insert(("desktop.shell.cloud_candidate", index).into()));
        }
        for static_id in [
            "Continue with email",
            "Sign in",
            "Verify code",
            "Add server",
            "desktop.shell.cloud_dialog",
            "desktop.shell.cloud_close",
            "desktop.shell.cloud_backdrop",
            "desktop.shell.cloud_add_server",
            "desktop.shell.cloud_continue_local",
            "desktop.shell.cloud_forgot_password",
            "desktop.shell.cloud_send_link",
            "desktop.shell.cloud_use_password",
            "desktop.shell.cloud_back",
            "desktop.shell.cloud_resend",
            "desktop.shell.cloud_password_visibility",
            "desktop.shell.cloud_terms",
            "desktop.shell.cloud_privacy",
            "desktop.shell.captcha",
            "desktop.shell.cloud_wait",
            "desktop.shell.cloud_copy",
            "desktop.shell.cloud_discard",
            "desktop.shell.cloud_enable",
            "desktop.shell.cloud_cancel_move",
        ] {
            assert!(ids.insert(static_id.into()), "duplicate id: {static_id}");
        }
        for revision in 0..3u64 {
            for field in [
                "desktop.shell.cloud_email",
                "desktop.shell.cloud_password",
                "desktop.shell.cloud_code",
                "desktop.shell.cloud_origin",
                "desktop.shell.cloud_scroll",
            ] {
                assert!(ids.insert((field, revision).into()));
            }
        }
    }

    #[test]
    fn sign_in_tokens_resolve_from_theme_tokens_across_light_and_dark() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let tokens = SignInTokens::for_theme(mode);
            assert_ne!(tokens.signin_hover_bg, tokens.signin_bg, "{mode:?}");
            assert!(tokens.signin_border.a > 0.0, "{mode:?}");
            assert!(tokens.primary_fg.a > 0.99, "{mode:?}");
        }
    }
}
