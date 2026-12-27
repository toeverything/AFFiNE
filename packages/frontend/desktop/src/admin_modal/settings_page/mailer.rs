//! The mail server group and its test email.

use std::rc::Rc;

use affine_client::admin::{AdminField, IssueReason, MailerConfig, ValidationIssue};
use affine_i18n::Key;
use ui::{App, Div, Window};

use super::{
    AdminNotice, Ctx, Form, Request, SettingsGroup, Tone, action_button, change, flag, flag_value,
    text,
};
use crate::{DesktopShellView, settings_modal::FocusStops};

pub(super) fn prefill(config: &MailerConfig, values: &mut Vec<(&'static str, String)>) {
    values.extend([
        ("mailer.name", config.name.clone()),
        ("mailer.host", config.host.clone()),
        ("mailer.port", config.port.to_string()),
        ("mailer.username", config.username.clone()),
        ("mailer.sender", config.sender.clone()),
        ("mailer.ignore_tls", flag_value(config.ignore_tls)),
    ]);
}

/// The mail server of the form. An empty password is none, so the server keeps its own. A
/// port that is not a number reads as 0, so that the client check refuses it.
pub(super) fn config(form: &Form) -> MailerConfig {
    let password = text(form, "mailer.password");
    MailerConfig {
        name: text(form, "mailer.name").trim().to_owned(),
        host: text(form, "mailer.host").trim().to_owned(),
        port: text(form, "mailer.port").trim().parse().unwrap_or(0),
        username: text(form, "mailer.username").trim().to_owned(),
        password: (!password.is_empty()).then(|| password.to_owned()),
        sender: text(form, "mailer.sender").trim().to_owned(),
        ignore_tls: flag(form, "mailer.ignore_tls"),
    }
}

impl DesktopShellView {
    /// Send a test email through the mail server of the form to the account of the dialog.
    fn send_test_email(&mut self, mailer: MailerConfig, cx: &mut ui::Context<Self>) {
        let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) else {
            return;
        };
        session.group = Some(SettingsGroup::Mailer);
        let mut issues = Vec::new();
        if mailer.host.is_empty() {
            issues.push((AdminField::SmtpHost, IssueReason::Required));
        }
        if mailer.port == 0 {
            issues.push((AdminField::SmtpPort, IssueReason::ZeroPort));
        }
        session.issues = (issues.into_iter())
            .map(|(field, reason)| ValidationIssue { field, reason })
            .collect();
        if session.issues.is_empty() {
            self.admin_write(Request::TestEmail(mailer), cx);
        } else {
            session.notice = Some(AdminNotice::Invalid);
            cx.notify();
        }
    }
}

pub(super) fn render(
    ctx: &Ctx<'_>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let locale = ctx.locale;
    let password_hint = if ctx.settings.mailer.password_configured {
        Key::SettingsAdminSmtpPasswordStored.t(locale)
    } else {
        ""
    };
    let mut input = |name, label: Key, placeholder, admin_field| {
        ctx.input(
            name,
            label,
            placeholder,
            Some(admin_field),
            stops,
            window,
            app,
        )
    };
    let mut rows = vec![
        input(
            "mailer.host",
            Key::SettingsAdminFieldSmtpHost,
            "smtp.example.com",
            AdminField::SmtpHost,
        ),
        input(
            "mailer.port",
            Key::SettingsAdminFieldSmtpPort,
            "465",
            AdminField::SmtpPort,
        ),
        input(
            "mailer.username",
            Key::SettingsAdminFieldSmtpUsername,
            "",
            AdminField::SmtpUsername,
        ),
        input(
            "mailer.password",
            Key::SettingsAdminFieldSmtpPassword,
            password_hint,
            AdminField::SmtpPassword,
        ),
        input(
            "mailer.sender",
            Key::SettingsAdminFieldSmtpSender,
            "noreply@example.com",
            AdminField::SmtpSender,
        ),
        input(
            "mailer.name",
            Key::SettingsAdminFieldSmtpName,
            "",
            AdminField::SmtpName,
        ),
        ctx.toggle(
            "mailer.ignore_tls",
            Key::SettingsAdminToggleIgnoreTls,
            Some(AdminField::SmtpIgnoreTls),
        ),
    ];
    let mailer = config(&ctx.form);
    // A `0.27` server sends a test email without the stored password, so the test waits for
    // the password to be typed again.
    let needs_password = ctx.settings.mailer.password_configured && mailer.password.is_none();
    if needs_password {
        rows.push(ctx.hint(Key::SettingsAdminTestEmailNeedsPassword.t(locale)));
    }
    let test = action_button(
        "settings.mailer.test",
        Key::SettingsAdminSendTestEmail.t(locale),
        Tone::Plain,
        !ctx.busy && !mailer.host.is_empty() && !needs_password,
        &ctx.weak,
        ctx.palette,
        Rc::new(move |view, _, cx| view.send_test_email(mailer.clone(), cx)),
    );
    let group = SettingsGroup::Mailer;
    let footer = ctx.footer(group, change(group, &ctx.form, &ctx.settings), vec![test]);
    ctx.section(
        Some(group),
        Key::SettingsAdminGroupMailer,
        rows,
        Some(footer),
    )
}
