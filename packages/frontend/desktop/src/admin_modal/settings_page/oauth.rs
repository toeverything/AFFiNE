//! The sign-in provider group. A read tells only whether each provider is set, so the form of
//! a provider starts empty, and a save replaces the whole provider setting, secrets included.

use std::rc::Rc;

use affine_client::{
    admin::{
        AdminField, AppleOAuthKey, ConfigSource, IssueReason, OAuthProviderChange,
        OAuthProviderConfig, OidcSettings, SettingsChange, ValidationIssue,
    },
    remote::OAuthProvider,
};
use affine_i18n::Key;
use ui::{App, Div, ParentElement, Styled, Window, div, px};

use super::{
    Ctx, Form, SettingsGroup, Tone, action_button, change, flag, issue_lines, state_text, text,
};
use crate::settings_modal::FocusStops;

/// The provider that the form edits, by its place in `OAuthProvider::ALL`.
pub(super) fn provider(form: &Form) -> OAuthProvider {
    let index: usize = text(form, "oauth.provider").parse().unwrap_or(0);
    OAuthProvider::ALL[index.min(OAuthProvider::ALL.len() - 1)]
}

pub(super) fn config(form: &Form) -> OAuthProviderConfig {
    let provider = provider(form);
    let trimmed = |name| text(form, name).trim().to_owned();
    let apple_key = AppleOAuthKey {
        key_id: trimmed("oauth.apple_key_id"),
        team_id: trimmed("oauth.apple_team_id"),
        private_key: text(form, "oauth.apple_p8").to_owned(),
    };
    let apple_key_given = [
        &apple_key.key_id,
        &apple_key.team_id,
        &apple_key.private_key,
    ]
    .iter()
    .any(|part| !part.trim().is_empty());
    OAuthProviderConfig {
        provider,
        client_id: trimmed("oauth.client_id"),
        client_secret: text(form, "oauth.secret").to_owned(),
        oidc: (provider == OAuthProvider::Oidc).then(|| OidcSettings {
            issuer: trimmed("oauth.issuer"),
            allow_private_network: flag(form, "oauth.private_network"),
        }),
        apple_key: (provider == OAuthProvider::Apple && apple_key_given).then_some(apple_key),
    }
}

/// A provider other than Apple needs its client secret: a save replaces the whole provider
/// setting, so an empty secret would clear the one that the server holds.
pub(super) fn secret_issue(change: &SettingsChange) -> Option<ValidationIssue> {
    let SettingsChange::OAuth(OAuthProviderChange::Set(config)) = change else {
        return None;
    };
    (config.provider != OAuthProvider::Apple && config.client_secret.trim().is_empty()).then(|| {
        ValidationIssue {
            field: AdminField::OAuthProvider(config.provider),
            reason: IssueReason::Required,
        }
    })
}

fn provider_label(provider: OAuthProvider) -> (&'static str, Key) {
    match provider {
        OAuthProvider::Google => ("settings.oauth.google", Key::SettingsAdminProviderGoogle),
        OAuthProvider::GitHub => ("settings.oauth.github", Key::SettingsAdminProviderGithub),
        OAuthProvider::Apple => ("settings.oauth.apple", Key::SettingsAdminProviderApple),
        OAuthProvider::Oidc => ("settings.oauth.oidc", Key::SettingsAdminProviderOidc),
    }
}

pub(super) fn render(
    ctx: &Ctx<'_>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (locale, palette) = (ctx.locale, ctx.palette);
    let current = provider(&ctx.form);
    let choices = OAuthProvider::ALL
        .into_iter()
        .enumerate()
        .map(|(index, provider)| {
            let (id, label) = provider_label(provider);
            let tone = if provider == current {
                Tone::Primary
            } else {
                Tone::Plain
            };
            action_button(
                id,
                label.t(locale),
                tone,
                !ctx.busy,
                &ctx.weak,
                palette,
                Rc::new(move |view, _, cx| {
                    // Another provider starts empty, so no secret goes to another provider.
                    if let Some(session) = &mut view.admin.session {
                        session.reset_inputs("oauth.", [("oauth.provider", index.to_string())]);
                        cx.notify();
                    }
                }),
            )
        });
    let summary = (ctx.settings.oauth.iter()).find(|summary| summary.provider == current);
    // Only a setting that an administrator saved can go; a value of the deployment stays.
    let saved = summary
        .is_some_and(|summary| summary.configured && summary.source == ConfigSource::Database);
    let mut rows = vec![div().flex().flex_wrap().gap(px(8.0)).children(choices)];
    rows.extend(
        summary.map(|summary| ctx.hint(state_text(summary.configured, summary.source, locale))),
    );
    rows.push(ctx.hint(Key::SettingsAdminOauthReplaceHint.t(locale)));
    rows.extend(issue_lines(
        &ctx.issues,
        AdminField::OAuthProvider(current),
        locale,
        palette,
    ));
    let mut input = |name, label: Key| ctx.input(name, label, "", None, stops, window, app);
    rows.push(input("oauth.client_id", Key::SettingsAdminFieldClientId));
    rows.push(input("oauth.secret", Key::SettingsAdminFieldClientSecret));
    match current {
        OAuthProvider::Oidc => {
            rows.push(input("oauth.issuer", Key::SettingsAdminFieldOidcIssuer));
            rows.push(ctx.toggle(
                "oauth.private_network",
                Key::SettingsAdminTogglePrivateNetwork,
                None,
            ));
        }
        OAuthProvider::Apple => rows.extend([
            input("oauth.apple_key_id", Key::SettingsAdminFieldAppleKeyId),
            input("oauth.apple_team_id", Key::SettingsAdminFieldAppleTeamId),
            input("oauth.apple_p8", Key::SettingsAdminFieldApplePrivateKey),
        ]),
        OAuthProvider::Google | OAuthProvider::GitHub => {}
    }
    let clear = SettingsChange::OAuth(OAuthProviderChange::Clear(current));
    let remove = action_button(
        "settings.oauth.remove",
        Key::SettingsAdminOauthRemove.t(locale),
        Tone::Danger,
        !ctx.busy && saved,
        &ctx.weak,
        palette,
        Rc::new(move |view, _, cx| {
            view.submit_settings(SettingsGroup::OAuth, clear.clone(), true, cx)
        }),
    );
    let group = SettingsGroup::OAuth;
    let footer = ctx.footer(group, change(group, &ctx.form, &ctx.settings), vec![remove]);
    ctx.section(
        Some(group),
        Key::SettingsAdminGroupOauth,
        rows,
        Some(footer),
    )
}
