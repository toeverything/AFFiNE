//! The read-only infrastructure summary and the mail delivery counts. The deployment sets
//! these values, and no value carries a credential.

use affine_client::admin::{AdminError, MailDeliverySummary};
use affine_i18n::Key;
use ui::{Div, ParentElement, Styled, div};

use super::{Ctx, error_text, info_row};

/// `value`, or `—` when the server does not tell it.
fn or_dash(value: Option<String>) -> String {
    value.unwrap_or_else(|| "—".to_owned())
}

/// `host:port`, with what the server tells of it.
fn address(host: Option<&str>, port: Option<u16>) -> Option<String> {
    match (host, port) {
        (Some(host), Some(port)) => Some(format!("{host}:{port}")),
        (Some(host), None) => Some(host.to_owned()),
        (None, Some(port)) => Some(format!(":{port}")),
        (None, None) => None,
    }
}

/// `mail` is the counts, or why they could not be read (`None` when the server does not tell
/// them).
pub(super) fn render(ctx: &Ctx<'_>, mail: Result<MailDeliverySummary, Option<AdminError>>) -> Div {
    let (locale, palette) = (ctx.locale, ctx.palette);
    let infra = &ctx.settings.infra;
    let yes_no = |on: bool| {
        if on {
            Key::SettingsAdminYes
        } else {
            Key::SettingsAdminNo
        }
        .t(locale)
        .to_owned()
    };
    let redis = address(infra.redis_host.as_deref(), infra.redis_port).map(|address| {
        match infra.redis_db {
            Some(db) => format!("{address}/{db}"),
            None => address,
        }
    });
    let indexer = match (&infra.indexer_provider, &infra.indexer_endpoint) {
        (Some(provider), Some(endpoint)) => Some(format!("{provider} · {endpoint}")),
        (provider, endpoint) => provider.clone().or_else(|| endpoint.clone()),
    };
    let row = |label: Key, value: String| info_row(label.t(locale), div().child(value), palette);
    let mut rows = vec![
        ctx.hint(Key::SettingsAdminInfraDesc.t(locale)),
        row(
            Key::SettingsAdminInfraDatabase,
            yes_no(infra.database_configured),
        ),
        row(Key::SettingsAdminInfraRedis, or_dash(redis)),
        row(Key::SettingsAdminInfraIndexer, or_dash(indexer)),
        row(
            Key::SettingsAdminInfraListen,
            or_dash(address(infra.listen_addr.as_deref(), infra.port)),
        ),
        row(
            Key::SettingsAdminInfraCloudflare,
            yes_no(infra.trusted_cloudflare_headers),
        ),
    ];
    let window = |hours: u32| affine_i18n::settings_admin_mail_window(locale, &hours);
    rows.extend(match mail {
        Err(None) => None,
        Err(Some(error)) => Some(info_row(
            &window(24),
            div()
                .text_color(palette.danger)
                .child(error_text(&error, locale)),
            palette,
        )),
        Ok(mail) => Some({
            let rate = (mail.success_rate.clamp(0.0, 1.0) * 100.0).round() as u32;
            let waiting = mail.queued + mail.sending + mail.retry_wait;
            info_row(
                &window(mail.window_hours),
                div().child(affine_i18n::settings_admin_mail_counts(
                    locale,
                    &mail.sent,
                    &mail.failed,
                    &waiting,
                    &rate,
                )),
                palette,
            )
        }),
    });
    ctx.section(None, Key::SettingsAdminGroupInfra, rows, None)
}
