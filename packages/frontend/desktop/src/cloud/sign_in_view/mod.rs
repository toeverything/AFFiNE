//! Desktop sign-in form and its dialog navigation.

mod actions;
mod form;
#[cfg(test)]
mod tests;

use affine_client::{auth::SignInStep, remote::LoginMethod};
use affine_i18n::Key;
use affine_store::CanonicalOrigin;
use ui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    CloudDialog, DesktopCloud, DesktopSignInAction as Action,
    input::CloudTextInput,
    sign_in_style::{
        SignInButton, SignInCtx, SignInTokens, form_stack, legal_links_view, or_divider,
    },
    view::{CloudModal, MODAL_ID, note},
};
use crate::{DesktopFlexExt, DesktopShellView};

use form::Field;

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
                            ("shell-cloud-oauth", index),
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
                            ("shell-cloud-server-pick", index),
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
                                    Some(ui::snap_id!("{MODAL_ID}")),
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
                .snapshot(
                    ui::snap_id!("desktop.shell.captcha"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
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
}

impl DesktopShellView {
    pub(super) fn begin_reopened_sign_in(&mut self, cloud: &mut DesktopCloud) {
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
}
