//! The server basics and the sign-up and password groups.

use affine_client::admin::{
    AccessPasswordConfig, AccessPasswordPatch, AdminField, AdminSettings, PasswordLimits,
    ServerBasicsConfig, ServerBasicsPatch, SettingsChange,
};
use affine_i18n::Key;
use ui::{App, Div, ParentElement, Styled, Window, div, px};

use super::{Ctx, Form, SettingsGroup, change, flag, flag_value, text};
use crate::settings_modal::FocusStops;

pub(super) fn prefill(settings: &AdminSettings, values: &mut Vec<(&'static str, String)>) {
    let (basics, access) = (&settings.basics, &settings.access);
    values.extend([
        ("basics.name", basics.name.clone().unwrap_or_default()),
        ("basics.url", basics.external_url.clone()),
        ("basics.hosts", basics.hosts.join(", ")),
        ("access.signup", flag_value(access.allow_signup)),
        (
            "access.signup_oauth",
            flag_value(access.allow_signup_for_oauth),
        ),
        (
            "access.domain",
            flag_value(access.require_email_domain_verification),
        ),
        (
            "access.min",
            access.password_requirements.min_length.to_string(),
        ),
        (
            "access.max",
            access.password_requirements.max_length.to_string(),
        ),
    ]);
}

pub(super) fn basics_change(form: &Form, before: &ServerBasicsConfig) -> SettingsChange {
    let name = text(form, "basics.name").trim();
    let after = ServerBasicsConfig {
        name: (!name.is_empty()).then(|| name.to_owned()),
        external_url: text(form, "basics.url").trim().to_owned(),
        hosts: (text(form, "basics.hosts").split(','))
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
            .collect(),
    };
    SettingsChange::Basics(ServerBasicsPatch::between(before, &after))
}

/// A length that is not a number reads as 0, so that the client check refuses it.
fn length(form: &Form, name: &str) -> u32 {
    text(form, name).trim().parse().unwrap_or(0)
}

pub(super) fn access_change(form: &Form, before: &AccessPasswordConfig) -> SettingsChange {
    let after = AccessPasswordConfig {
        allow_signup: flag(form, "access.signup"),
        allow_signup_for_oauth: flag(form, "access.signup_oauth"),
        require_email_domain_verification: flag(form, "access.domain"),
        password_requirements: PasswordLimits {
            min_length: length(form, "access.min"),
            max_length: length(form, "access.max"),
        },
    };
    SettingsChange::Access(AccessPasswordPatch::between(before, &after))
}

pub(super) fn render_basics(
    ctx: &Ctx<'_>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let locale = ctx.locale;
    let rows = vec![
        ctx.input(
            "basics.name",
            Key::SettingsAdminFieldServerName,
            Key::SettingsAdminFieldServerName.t(locale),
            Some(AdminField::ServerName),
            stops,
            window,
            app,
        ),
        ctx.input(
            "basics.url",
            Key::SettingsAdminFieldExternalUrl,
            Key::SettingsAdminFieldExternalUrlHint.t(locale),
            Some(AdminField::ExternalUrl),
            stops,
            window,
            app,
        ),
        ctx.input(
            "basics.hosts",
            Key::SettingsAdminFieldHosts,
            Key::SettingsAdminFieldHostsHint.t(locale),
            Some(AdminField::Hosts),
            stops,
            window,
            app,
        ),
    ];
    let group = SettingsGroup::Basics;
    let footer = ctx.footer(group, change(group, &ctx.form, &ctx.settings), Vec::new());
    ctx.section(
        Some(group),
        Key::SettingsAdminGroupBasics,
        rows,
        Some(footer),
    )
}

pub(super) fn render_access(
    ctx: &Ctx<'_>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let locale = ctx.locale;
    let lengths = div()
        .flex()
        .gap(px(12.0))
        .child(div().flex_1().child(ctx.input(
            "access.min",
            Key::SettingsAdminFieldPasswordMin,
            "8",
            None,
            stops,
            window,
            app,
        )))
        .child(div().flex_1().child(ctx.input(
            "access.max",
            Key::SettingsAdminFieldPasswordMax,
            "32",
            None,
            stops,
            window,
            app,
        )));
    let rows = vec![
        ctx.toggle(
            "access.signup",
            Key::SettingsAdminToggleAllowSignup,
            Some(AdminField::AllowSignup),
        ),
        ctx.toggle(
            "access.signup_oauth",
            Key::SettingsAdminToggleAllowSignupOauth,
            Some(AdminField::AllowSignupForOauth),
        ),
        ctx.toggle(
            "access.domain",
            Key::SettingsAdminToggleDomainVerification,
            Some(AdminField::RequireEmailDomainVerification),
        ),
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(lengths)
            .children(super::issue_lines(
                &ctx.issues,
                AdminField::PasswordRequirements,
                locale,
                ctx.palette,
            )),
    ];
    let group = SettingsGroup::Access;
    let footer = ctx.footer(group, change(group, &ctx.form, &ctx.settings), Vec::new());
    ctx.section(
        Some(group),
        Key::SettingsAdminGroupAccess,
        rows,
        Some(footer),
    )
}
