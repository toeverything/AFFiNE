//! The profile and sign-in rows of the `Account` page: the avatar, the display name, and the
//! email and password mails.

use std::rc::Rc;

use affine_client::remote::AccountMail;
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::prelude::FluentBuilder as _;
use ui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, WeakEntity, Window,
    div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    account_avatar::{ProfileInputError, avatar_mime, pick_avatar},
    account_security::retry_button,
    controls::{FocusStops, focus_stop, section},
    notifications_page::{error_line, settings_error_text},
    pages::setting_row,
    text_input::keyed_input,
    workspace_profile::initial,
};
use crate::{
    DesktopFlexExt, DesktopPalette, cloud::AccountSettingsState, cloud::view::action_button,
    workbench::DesktopShellView,
};

const AVATAR_ID: &str = "desktop.settings.account.avatar";
const REMOVE_AVATAR_ID: &str = "desktop.settings.account.avatar.remove";
const NAME_ID: &str = "desktop.settings.account.name";
const SAVE_NAME_ID: &str = "desktop.settings.account.name.save";
const EMAIL_ACTION_ID: &str = "desktop.settings.account.email.action";
const PASSWORD_ACTION_ID: &str = "desktop.settings.account.password.action";
const SIGN_IN_RETRY_ID: &str = "desktop.settings.account.sign_in.retry";
/// The web `0.27.5` input keeps names to 64 characters.
const NAME_MAX_UTF16: usize = 64;

/// A bordered settings button with a text label. A disabled button takes no focus or input.
#[allow(clippy::too_many_arguments)]
pub(super) fn command_button(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    disabled: bool,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Stateful<Div> {
    let button = action_button(id, label, palette, false, disabled).snapshot_text(label);
    wire_button(button, id, palette, disabled, stops, window, app, action)
}

/// A settings button without a text label, such as the avatar. `label` names it in snapshots.
#[allow(clippy::too_many_arguments)]
fn picture_button(
    id: &'static str,
    label: &'static str,
    palette: DesktopPalette,
    disabled: bool,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Stateful<Div> {
    let button = div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(MODAL_ID))
        .snapshot_text(label)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |el| el.opacity(0.55))
        .when(!disabled, |el| el.cursor_pointer());
    wire_button(button, id, palette, disabled, stops, window, app, action)
}

#[allow(clippy::too_many_arguments)]
fn wire_button(
    button: Stateful<Div>,
    id: &'static str,
    palette: DesktopPalette,
    disabled: bool,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
    action: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Stateful<Div> {
    let button = button.relative();
    if disabled {
        return button;
    }
    let stop = focus_stop(id, stops, window, app);
    let focused = stop.handle.is_focused(window);
    let down_focus = stop.handle.clone();
    let key_stop = stop.clone();
    let click = action.clone();
    button
        .track_focus(&stop.handle)
        .snapshot_focused(focused)
        .when(focused && window.last_input_was_keyboard(), |el| {
            el.border_color(palette.accent)
        })
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, window, app| click(window, app))
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                key_stop.reveal(window);
                action(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(stop.probe())
}

fn shell_action(
    shell: &WeakEntity<DesktopShellView>,
    run: impl Fn(&mut DesktopShellView, &mut ui::Context<DesktopShellView>) + 'static,
) -> Rc<dyn Fn(&mut Window, &mut App)> {
    let shell = shell.clone();
    Rc::new(move |_, app| {
        let _ = shell.update(app, |view, cx| run(view, cx));
    })
}

impl SettingsModal {
    /// The `My profile` section: the avatar and the display name of `scope`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn account_profile_section(
        &self,
        locale: Locale,
        scope: &AccountScope,
        entry: &AccountSettingsState,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let profile = self
            .shell
            .read(app)
            .cloud
            .accounts
            .get(scope)
            .and_then(|account| account.profile.clone());
        let email = profile
            .as_ref()
            .and_then(|p| p.email.clone())
            .unwrap_or_else(|| scope.user_id.clone());
        let name = profile
            .as_ref()
            .and_then(|p| p.name.clone())
            .unwrap_or_default();
        let avatar_url = profile
            .as_ref()
            .and_then(|p| p.avatar_url.clone())
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
        let local_error = window.use_keyed_state(
            ("desktop.settings.account.name.error", ui::hash(scope)),
            app,
            |_, _| None::<ProfileInputError>,
        );
        let busy = entry.profile_busy;
        let shell = self.shell.downgrade();

        let letter = initial(if name.trim().is_empty() {
            &email
        } else {
            &name
        });
        let fallback = move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(letter.clone())
                .into_any_element()
        };
        let face = match &avatar_url {
            Some(url) => ui::img(url.clone())
                .size_full()
                .object_fit(ui::ObjectFit::Cover)
                .with_fallback(fallback.clone())
                .with_loading(fallback)
                .into_any_element(),
            None => fallback(),
        };
        let pick = {
            let (shell, scope, local_error) = (shell.clone(), scope.clone(), local_error.clone());
            Rc::new(move |window: &mut Window, app: &mut App| {
                let (shell, scope, local_error) =
                    (shell.clone(), scope.clone(), local_error.clone());
                pick_avatar(window, app, move |result, _, app| {
                    let checked = result.and_then(|bytes| {
                        bytes.map(|b| avatar_mime(&b).map(|m| (m, b))).transpose()
                    });
                    let error = match checked {
                        Ok(Some((mime, bytes))) => {
                            let _ = shell.update(app, |view, cx| {
                                view.upload_account_avatar(scope, mime, bytes, cx)
                            });
                            None
                        }
                        Ok(None) => return,
                        Err(error) => Some(error),
                    };
                    local_error.update(app, |state, cx| {
                        *state = error;
                        cx.notify();
                    });
                });
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        let mut avatar = picture_button(
            AVATAR_ID,
            Key::SettingsCloudReplacePhoto.t(locale),
            palette,
            busy,
            stops,
            window,
            app,
            pick,
        )
        .size(px(56.0))
        .rounded(px(28.0))
        .overflow_hidden()
        .bg(palette.accent_soft)
        .child(face);
        avatar.style().flex_shrink = Some(0.0);
        let mut avatar_box = div().relative().flex_shrink(0.0).child(avatar);
        if avatar_url.is_some() {
            let remove_scope = scope.clone();
            let remove = picture_button(
                REMOVE_AVATAR_ID,
                Key::SettingsCloudRemovePhoto.t(locale),
                palette,
                busy,
                stops,
                window,
                app,
                shell_action(&shell, move |view, cx| {
                    view.remove_account_avatar(remove_scope.clone(), cx)
                }),
            )
            .absolute()
            .top(px(-4.0))
            .right(px(-4.0))
            .size(px(24.0))
            .rounded(px(12.0))
            .bg(palette.bg_elevated)
            .child(
                svg()
                    .data(icons::CLOSE.svg.as_bytes())
                    .size(px(14.0))
                    .text_color(palette.text_secondary),
            );
            avatar_box = avatar_box.child(remove);
        }

        let submit = {
            let (shell, scope, local_error) = (shell.clone(), scope.clone(), local_error.clone());
            let committed = name.clone();
            Rc::new(move |value: String, _: &mut Window, app: &mut App| {
                let value = value.trim().to_owned();
                let error = value.is_empty().then_some(ProfileInputError::EmptyName);
                if error.is_none() && value != committed {
                    let scope = scope.clone();
                    let _ = shell.update(app, |view, cx| view.rename_account(scope, value, cx));
                }
                local_error.update(app, |state, cx| {
                    *state = error;
                    cx.notify();
                });
            })
        };
        let change_error = local_error.clone();
        let input = keyed_input(
            ("desktop.settings.account.name.input", ui::hash(scope)),
            ui::snap_id!("{NAME_ID}"),
            &name,
            Key::SettingsCloudNamePlaceholder.t(locale),
            busy,
            palette,
            Some(Rc::new(move |_, _, app| {
                change_error.update(app, |state, cx| {
                    if state.take().is_some() {
                        cx.notify();
                    }
                });
            })),
            Some(submit.clone()),
            None,
            stops,
            window,
            app,
        );
        input.update(app, |input, _| input.limit_utf16(NAME_MAX_UTF16));
        let value = input.read(app).text().trim().to_owned();
        let mut line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.0))
            .child({
                let mut wrap = div().w(px(280.0)).min_w_0();
                wrap.style().max_size.width = Some(ui::relative(1.0).into());
                wrap.child(input.clone())
            });
        if value != name.trim() {
            let save_input = input.clone();
            line = line.child(command_button(
                SAVE_NAME_ID,
                Key::SettingsCloudSave.t(locale),
                palette,
                busy,
                stops,
                window,
                app,
                Rc::new(move |window, app| {
                    let text = save_input.read(app).text().to_owned();
                    submit(text, window, app);
                }),
            ));
        }
        let feedback = local_error
            .read(app)
            .map(|error| {
                error_line(
                    ui::snap_id!("desktop.settings.account.profile.error"),
                    error.text(locale),
                    palette,
                )
            })
            .or_else(|| {
                entry.profile_error.as_ref().map(|error| {
                    error_line(
                        ui::snap_id!("desktop.settings.account.profile.error"),
                        settings_error_text(error, locale),
                        palette,
                    )
                })
            })
            .or_else(|| {
                (entry.name_saved && value == name.trim()).then(|| {
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.settings.account.profile.saved"),
                            Some(MODAL_ID),
                        )
                        .snapshot_text(Key::SettingsCloudSaved.t(locale))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(Key::SettingsCloudSaved.t(locale))
                })
            });
        let editor = div()
            .snapshot(
                ui::snap_id!("desktop.settings.account.profile"),
                Some(MODAL_ID),
            )
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(avatar_box)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(Key::SettingsCloudDisplayName.t(locale)),
                    )
                    .child(line)
                    .children(feedback),
            );
        section(
            None,
            [
                setting_row(
                    Key::SettingsCloudProfile.t(locale),
                    Key::SettingsCloudProfileDesc.t(locale),
                    palette,
                ),
                editor,
            ],
            palette,
        )
    }

    /// The email and password rows. Each action asks the server to mail a link to the account.
    pub(super) fn account_sign_in_section(
        &self,
        locale: Locale,
        scope: &AccountScope,
        entry: &AccountSettingsState,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let shell = self.shell.downgrade();
        let Some(meta) = &entry.sign_in else {
            let content = match &entry.sign_in_error {
                Some(error) => {
                    let retry_scope = scope.clone();
                    let retry_shell = shell.clone();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(error_line(
                            ui::snap_id!("desktop.settings.account.sign_in.error"),
                            settings_error_text(error, locale),
                            palette,
                        ))
                        .child(retry_button(
                            SIGN_IN_RETRY_ID,
                            Key::SettingsCloudRetry.t(locale),
                            palette,
                            stops,
                            window,
                            app,
                            move |app| {
                                let scope = retry_scope.clone();
                                let _ = retry_shell
                                    .update(app, |view, cx| view.fetch_account_sign_in(scope, cx));
                            },
                        ))
                }
                None => div()
                    .snapshot(
                        ui::snap_id!("desktop.settings.account.sign_in.loading"),
                        Some(MODAL_ID),
                    )
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(Key::SettingsCloudLoading.t(locale)),
            };
            return section(None, [content], palette);
        };
        let sending = entry.mail_sending.is_some();
        let (email_label, email_mail) = if meta.email_verified {
            (
                Key::SettingsCloudChangeEmail.t(locale),
                AccountMail::ChangeEmail,
            )
        } else {
            (
                Key::SettingsCloudVerifyEmail.t(locale),
                AccountMail::VerifyEmail,
            )
        };
        let (password_label, password_mail) = if meta.has_password {
            (
                Key::SettingsCloudChangePassword.t(locale),
                AccountMail::ChangePassword,
            )
        } else {
            (
                Key::SettingsCloudSetPassword.t(locale),
                AccountMail::SetPassword,
            )
        };
        let mut rows = Vec::new();
        for (id, name, desc, label, mail) in [
            (
                EMAIL_ACTION_ID,
                Key::SettingsCloudEmail.t(locale),
                SharedString::from(meta.email.clone()),
                email_label,
                email_mail,
            ),
            (
                PASSWORD_ACTION_ID,
                Key::SettingsCloudPassword.t(locale),
                SharedString::from(Key::SettingsCloudPasswordDesc.t(locale)),
                password_label,
                password_mail,
            ),
        ] {
            let send_scope = scope.clone();
            let button = command_button(
                id,
                label,
                palette,
                sending,
                stops,
                window,
                app,
                shell_action(&shell, move |view, cx| {
                    view.send_account_mail(send_scope.clone(), mail, cx)
                }),
            )
            .flex_shrink(0.0);
            let mut row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(setting_row(name, desc, palette).min_w_0().flex_1())
                .child(button);
            row.style().min_size.width = Some(px(0.0).into());
            rows.push(row);
            let sent = (entry.mail_sent == Some(mail)).then(|| match mail {
                AccountMail::ChangeEmail | AccountMail::VerifyEmail => {
                    Key::SettingsCloudEmailLinkSent.t(locale)
                }
                AccountMail::ChangePassword => Key::SettingsCloudResetPasswordSent.t(locale),
                AccountMail::SetPassword => Key::SettingsCloudSetPasswordSent.t(locale),
            });
            if let Some(text) = sent {
                rows.push(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.settings.account.mail_sent"),
                            Some(MODAL_ID),
                        )
                        .snapshot_text(text)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(text),
                );
            }
        }
        if let Some(error) = &entry.mail_error {
            let text = match error {
                crate::cloud::SettingsError::Remote(
                    affine_client::remote::RemoteError::Protocol(_),
                ) => Key::SettingsCloudMailFailed.t(locale),
                error => settings_error_text(error, locale),
            };
            rows.push(error_line(
                ui::snap_id!("desktop.settings.account.mail_error"),
                text,
                palette,
            ));
        }
        section(None, rows, palette)
    }
}
