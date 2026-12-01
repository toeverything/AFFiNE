//! The `Signing keys` page: the session signing keys of the server, a rotation of the active
//! key, and the delete of a retired key. Both changes wait for a confirmation, and the key
//! material never leaves the server.

use std::rc::Rc;

use affine_client::admin::{SigningKey, SigningKeySource, SigningKeyStatus};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, Entity, InteractiveElement, IntoElement, ParentElement, Styled,
    WeakEntity, div, px,
};
use ui_i18n::Locale;
use ui_tokens::FONT_CODE;

use super::{
    AdminDialog,
    accounts_dialogs::Submit,
    ops::Request,
    view::MODAL_ID,
    widgets::{Action, Tone, action_button, error_line, notice_line, page_header, utc_day},
};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView};

fn badge(text: &'static str, color: ui::Hsla, palette: DesktopPalette) -> Div {
    div()
        .px(px(6.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(palette.bg_pill)
        .text_size(px(11.0))
        .text_color(color)
        .child(text)
}

fn key_row(
    index: usize,
    key: &SigningKey,
    busy: bool,
    shell: &WeakEntity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> Div {
    let (status, status_color) = match key.status {
        SigningKeyStatus::Active => (Key::SettingsAdminKeysStatusActive, palette.accent),
        SigningKeyStatus::Retiring => {
            (Key::SettingsAdminKeysStatusRetiring, palette.text_secondary)
        }
    };
    let source = match key.source {
        SigningKeySource::Auto => Key::SettingsAdminKeysSourceAuto,
        SigningKeySource::Admin => Key::SettingsAdminKeysSourceAdmin,
    };
    let dates: Vec<String> = [
        key.created_at_ms
            .map(|ms| affine_i18n::settings_admin_keys_created(locale, &utc_day(ms))),
        key.retired_at_ms
            .map(|ms| affine_i18n::settings_admin_keys_retired(locale, &utc_day(ms))),
        key.verify_until_ms
            .map(|ms| affine_i18n::settings_admin_keys_verify_until(locale, &utc_day(ms))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let delete = key.can_delete.then(|| {
        let id = key.id.clone();
        let confirm: Action = Rc::new(move |view, window, cx| {
            view.open_account_dialog(AdminDialog::DeleteKey(id.clone()), window, cx);
        });
        action_button(
            ("keys.delete", index),
            Key::SettingsAdminKeysDelete.t(locale),
            Tone::Danger,
            !busy,
            shell,
            palette,
            confirm,
        )
    });
    div()
        .snapshot(
            ui::snap_id!("desktop.admin.keys.row.{index}"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(key.id.clone())
        .flex()
        .items_center()
        .gap(px(12.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_CODE)
                                .text_size(px(13.0))
                                .child(key.id.clone()),
                        )
                        .child(badge(status.t(locale), status_color, palette))
                        .child(badge(source.t(locale), palette.text_secondary, palette)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(dates.join(" · ")),
                ),
        )
        .children(delete)
}

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    app: &mut App,
) -> AnyElement {
    let Some(session) = &shell.read(app).admin.session else {
        return div().into_any_element();
    };
    let weak = shell.downgrade();
    // A list that the server refused to read again is stale: no change works on it until a
    // read succeeds.
    let stale = session.keys_error.is_some();
    let busy = session.busy || stale;
    let active = (session.keys.as_ref())
        .and_then(|keys| keys.active())
        .map(|key| key.id.clone());
    let rotate_action: Action = {
        let active = active.clone();
        Rc::new(move |view, window, cx| {
            if let Some(id) = &active {
                view.open_account_dialog(AdminDialog::RotateKey(id.clone()), window, cx);
            }
        })
    };
    let rotate = action_button(
        "keys.rotate",
        Key::SettingsAdminKeysRotate.t(locale),
        Tone::Primary,
        !busy && active.is_some(),
        &weak,
        palette,
        rotate_action,
    );
    let retry = stale.then(|| {
        action_button(
            "keys.retry",
            Key::SettingsAdminRetry.t(locale),
            Tone::Plain,
            !session.busy,
            &weak,
            palette,
            Rc::new(|view, _, cx| view.read_signing_keys(cx)),
        )
    });
    let body: AnyElement = match &session.keys {
        None if stale => div().into_any_element(),
        None => div()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::SettingsAdminLoading.t(locale))
            .into_any_element(),
        Some(keys) if keys.keys.is_empty() => div()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child(Key::SettingsAdminKeysEmpty.t(locale))
            .into_any_element(),
        Some(keys) => div()
            .flex()
            .flex_col()
            .children(
                (keys.keys.iter().enumerate())
                    .map(|(index, key)| key_row(index, key, busy, &weak, locale, palette)),
            )
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(page_header(
            Key::SettingsAdminKeysTitle.t(locale),
            Some(Key::SettingsAdminKeysDesc.t(locale)),
            palette,
        ))
        .child(div().flex().gap(px(8.0)).child(rotate).children(retry))
        // The read error replaces the notice of the change before it, so one line tells why.
        .children(if stale {
            error_line(session.keys_error.as_ref(), locale, palette)
        } else {
            notice_line(session.notice.as_ref(), locale, palette)
        })
        .child(body)
        .into_any_element()
}

/// The confirmation of a rotation or a delete: its title, its text, and its button.
pub(super) fn confirm(
    dialog: &AdminDialog,
    busy: bool,
    locale: Locale,
) -> (String, Vec<Div>, Submit) {
    type Make = fn(String) -> Request;
    let (title, desc, label, tone, request, id): (_, _, _, _, Make, _) = match dialog {
        AdminDialog::RotateKey(id) => (
            Key::SettingsAdminKeysRotateTitle,
            Key::SettingsAdminKeysRotateDesc,
            Key::SettingsAdminKeysRotate,
            Tone::Primary,
            Request::RotateKey,
            id.clone(),
        ),
        AdminDialog::DeleteKey(id) => (
            Key::SettingsAdminKeysDeleteTitle,
            Key::SettingsAdminKeysDeleteDesc,
            Key::SettingsAdminKeysDelete,
            Tone::Danger,
            Request::DeleteKey,
            id.clone(),
        ),
        _ => return (String::new(), Vec::new(), None),
    };
    let submit: Action = Rc::new(move |view, _, cx| view.admin_write(request(id.clone()), cx));
    let text = div()
        .text_size(px(13.0))
        .line_height(px(20.0))
        .child(desc.t(locale));
    (
        title.t(locale).to_owned(),
        vec![text],
        Some((label.t(locale).to_owned(), tone, !busy, submit)),
    )
}
