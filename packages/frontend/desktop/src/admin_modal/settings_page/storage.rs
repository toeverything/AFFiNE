//! The object storage group. A read tells only whether the storage is set, so the form starts
//! empty, and a save replaces the whole storage setting, credentials included.

use std::rc::Rc;

use affine_client::admin::{AdminField, ObjectStorageConfig, R2Jurisdiction};
use affine_i18n::Key;
use ui::{App, Div, ParentElement, Styled, Window, div, px};

use super::{
    Ctx, Form, SettingsGroup, Tone, action_button, change, flag, issue_lines, state_text, text,
};
use crate::settings_modal::FocusStops;

pub(super) const LOCAL: &str = "local";
const S3: &str = "s3";
const R2: &str = "r2";

fn trimmed(form: &Form, name: &str) -> String {
    text(form, name).trim().to_owned()
}

pub(super) fn kind(form: &Form) -> &'static str {
    match text(form, "storage.kind") {
        S3 => S3,
        R2 => R2,
        _ => LOCAL,
    }
}

pub(super) fn config(form: &Form) -> ObjectStorageConfig {
    let bucket = trimmed(form, "storage.bucket");
    let access_key_id = text(form, "storage.access_key").to_owned();
    let secret_access_key = text(form, "storage.secret").to_owned();
    match kind(form) {
        S3 => {
            let endpoint = trimmed(form, "storage.endpoint");
            ObjectStorageConfig::S3 {
                bucket,
                region: trimmed(form, "storage.region"),
                endpoint: (!endpoint.is_empty()).then_some(endpoint),
                access_key_id,
                secret_access_key,
                force_path_style: flag(form, "storage.path_style"),
            }
        }
        R2 => ObjectStorageConfig::R2 {
            bucket,
            account_id: trimmed(form, "storage.account"),
            jurisdiction: if flag(form, "storage.eu") {
                R2Jurisdiction::Eu
            } else {
                R2Jurisdiction::Default
            },
            access_key_id,
            secret_access_key,
        },
        _ => ObjectStorageConfig::Local {
            bucket,
            path: trimmed(form, "storage.path"),
        },
    }
}

pub(super) fn render(
    ctx: &Ctx<'_>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let (locale, palette) = (ctx.locale, ctx.palette);
    let kind = kind(&ctx.form);
    let kinds = [
        (
            "settings.storage.local",
            LOCAL,
            Key::SettingsAdminStorageLocal,
        ),
        ("settings.storage.s3", S3, Key::SettingsAdminStorageS3),
        ("settings.storage.r2", R2, Key::SettingsAdminStorageR2),
    ];
    let choices = kinds.map(|(id, value, label)| {
        let tone = if value == kind {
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
                // Another kind starts empty, so no credential goes to another service.
                if let Some(session) = &mut view.admin.session {
                    session.reset_inputs("storage.", [("storage.kind", value.to_owned())]);
                    cx.notify();
                }
            }),
        )
    });
    let summary = ctx.settings.storage;
    let mut rows = vec![
        ctx.hint(state_text(summary.configured, summary.source, locale)),
        ctx.hint(Key::SettingsAdminStorageReplaceHint.t(locale)),
        div().flex().gap(px(8.0)).children(choices),
    ];
    rows.extend(issue_lines(
        &ctx.issues,
        AdminField::ObjectStorage,
        locale,
        palette,
    ));
    let mut input = |name, label: Key, placeholder, admin_field| {
        ctx.input(name, label, placeholder, admin_field, stops, window, app)
    };
    rows.push(input(
        "storage.bucket",
        Key::SettingsAdminFieldBucket,
        "",
        Some(AdminField::StorageBucket),
    ));
    match kind {
        LOCAL => rows.push(input(
            "storage.path",
            Key::SettingsAdminFieldStoragePath,
            "~/.affine/storage",
            Some(AdminField::StoragePath),
        )),
        S3 => rows.extend([
            input(
                "storage.region",
                Key::SettingsAdminFieldRegion,
                "us-east-1",
                Some(AdminField::StorageRegion),
            ),
            input(
                "storage.endpoint",
                Key::SettingsAdminFieldEndpoint,
                "",
                None,
            ),
        ]),
        _ => rows.push(input(
            "storage.account",
            Key::SettingsAdminFieldAccountId,
            "",
            Some(AdminField::StorageAccountId),
        )),
    }
    if kind != LOCAL {
        rows.push(input(
            "storage.access_key",
            Key::SettingsAdminFieldAccessKeyId,
            "",
            None,
        ));
        rows.push(input(
            "storage.secret",
            Key::SettingsAdminFieldSecretAccessKey,
            "",
            None,
        ));
    }
    match kind {
        S3 => rows.push(ctx.toggle(
            "storage.path_style",
            Key::SettingsAdminTogglePathStyle,
            None,
        )),
        R2 => rows.push(ctx.toggle("storage.eu", Key::SettingsAdminToggleR2Eu, None)),
        _ => {}
    }
    let group = SettingsGroup::Storage;
    let footer = ctx.footer(group, change(group, &ctx.form, &ctx.settings), Vec::new());
    ctx.section(
        Some(group),
        Key::SettingsAdminGroupStorage,
        rows,
        Some(footer),
    )
}
