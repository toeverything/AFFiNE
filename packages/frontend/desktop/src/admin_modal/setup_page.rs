//! The `Setup` page: the first administrator of a new self-hosted server, on one screen.

use std::rc::Rc;

use affine_client::admin::InitialAdmin;
use affine_i18n::Key;
use ui::{AnyElement, App, Entity, IntoElement, ParentElement, Styled, Window, div, px};
use ui_i18n::Locale;

use super::{
    AdminTarget,
    ops::Request,
    widgets::{AdminStyleExt, Tone, action_button, field, notice_line, page_header, value_of},
};
use crate::{DesktopPalette, DesktopShellView, settings_modal::FocusStops};

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let Some((server, created, busy, notice)) =
        (shell.read(app).admin.session.as_ref()).and_then(|session| match &session.target {
            AdminTarget::Setup { origin } => Some((
                origin.as_str().to_owned(),
                session.created.is_some(),
                session.busy,
                session.notice.clone(),
            )),
            AdminTarget::Account { .. } => None,
        })
    else {
        return div().into_any_element();
    };
    let header = page_header(
        Key::SettingsAdminSetupTitle.t(locale),
        Some(Key::SettingsAdminSetupDesc.t(locale)),
        palette,
    );
    let weak = shell.downgrade();
    if created {
        return div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .max_w(px(420.0))
            .child(header)
            .child(
                div()
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .child(Key::SettingsAdminSetupDone.t(locale)),
            )
            .child(div().flex().child(action_button(
                "setup.sign_in",
                Key::SettingsAdminSetupSignIn.t(locale),
                Tone::Primary,
                true,
                &weak,
                palette,
                Rc::new(|view, _, cx| view.sign_in_after_admin_setup(cx)),
            )))
            .into_any_element();
    }
    let row = |name: &'static str,
               label: Key,
               stops: &mut FocusStops,
               window: &mut Window,
               app: &mut App| {
        let label = label.t(locale);
        field(shell, name, label, label, busy, palette, stops, window, app)
    };
    let name_row = row(
        "setup.name",
        Key::SettingsAdminFieldName,
        stops,
        window,
        app,
    );
    let email_row = row(
        "setup.email",
        Key::SettingsAdminFieldEmail,
        stops,
        window,
        app,
    );
    let password_row = row(
        "setup.password",
        Key::SettingsAdminFieldPassword,
        stops,
        window,
        app,
    );
    let submit: super::widgets::Action = Rc::new(move |view, _, cx| {
        let name = value_of(view, "setup.name").trim().to_owned();
        let admin = InitialAdmin {
            name: Some(name).filter(|name| !name.is_empty()),
            email: value_of(view, "setup.email").trim().to_owned(),
            password: value_of(view, "setup.password"),
        };
        view.admin_write(Request::CreateAdmin(admin), cx);
    });
    div()
        .flex()
        .flex_col()
        .gap(px(20.0))
        .max_w(px(420.0))
        .child(header)
        .child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(server),
        )
        .child(name_row)
        .child(email_row)
        .child(password_row)
        .children(notice_line(notice.as_ref(), locale, palette))
        .child(div().flex().child(action_button(
            "setup.submit",
            Key::SettingsAdminSetupSubmit.t(locale),
            Tone::Primary,
            !busy,
            &weak,
            palette,
            submit,
        )))
        .into_any_element()
}
