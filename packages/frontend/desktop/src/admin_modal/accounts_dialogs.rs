//! The dialogs over the pages: add and edit an account, confirm a ban or a delete by the email
//! of the account, import accounts from a CSV file, and confirm a change of a signing key.

use std::rc::Rc;

use affine_client::admin::{
    ImportIssue, ImportOutcome, ImportRow, NewUser, UserPatch, parse_user_import_csv,
};
use affine_i18n::Key;
use ui::{
    App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled,
    Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    AdminDialog, AdminEdition, Danger,
    ops::{DEFAULT_PASSWORD_LIMITS, Request},
    signing_keys_page,
    view::MODAL_ID,
    widgets::{Action, AdminStyleExt, Tone, action_button, field, notice_line, value_of},
};
use crate::{
    DesktopPalette, DesktopShellView, rgba_to_hsla,
    settings_modal::{FocusStops, ScrollRegion, scroll_area},
};

/// The largest import file, in bytes.
const MAX_IMPORT_BYTES: usize = 1 << 20;

impl DesktopShellView {
    /// Open a dialog over the page, unless a change runs. The focus leaves the inputs of the
    /// page, so that the keys go to the dialog.
    pub(crate) fn open_account_dialog(
        &mut self,
        dialog: AdminDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(dialog, AdminDialog::Import { .. })
            && self.admin_edition() != AdminEdition::Allowed
        {
            return;
        }
        if let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) {
            let values = match &dialog {
                AdminDialog::Edit(user) => {
                    vec![
                        ("edit.name", user.name.clone()),
                        ("edit.email", user.email.clone()),
                    ]
                }
                _ => Vec::new(),
            };
            session.new_draft(values);
            session.dialog = Some(dialog);
            session.notice = None;
            window.focus(&self.settings_focus, cx);
            cx.notify();
        }
    }

    /// Close the dialog over the page and drop its form, unless its change runs.
    pub(crate) fn close_account_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) {
            session.dialog = None;
            session.new_draft([]);
            cx.notify();
        }
    }

    /// Read the import file that the picker of the draft `draft` of the opening `open` gave,
    /// with the password limits of the server. A canceled picker changes nothing. A file that
    /// cannot be read or is not UTF-8 text of at most 1 MiB shows as unreadable.
    pub(super) fn read_import_file(
        &mut self,
        (open, draft): (u64, u64),
        picked: Picked,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = (self.admin.session.as_mut())
            .filter(|session| session.open == open && session.draft == draft)
        else {
            return;
        };
        let limits = session.limits.unwrap_or(DEFAULT_PASSWORD_LIMITS);
        let Some(AdminDialog::Import {
            rows,
            unreadable,
            outcomes,
        }) = &mut session.dialog
        else {
            return;
        };
        let text = match picked {
            Ok(None) => return,
            Ok(Some(bytes)) if bytes.len() <= MAX_IMPORT_BYTES => String::from_utf8(bytes).ok(),
            Ok(Some(_)) | Err(()) => None,
        };
        *unreadable = text.is_none();
        *rows = text.map_or_else(Vec::new, |text| parse_user_import_csv(&text, limits));
        *outcomes = None;
        cx.notify();
    }
}

fn issue_text(row: &ImportRow, locale: Locale) -> Option<String> {
    let line = row.line;
    Some(match row.issue? {
        ImportIssue::Malformed => affine_i18n::settings_admin_import_malformed(locale, &line),
        ImportIssue::InvalidEmail => affine_i18n::settings_admin_import_bad_email(locale, &line),
        ImportIssue::DuplicateEmail => affine_i18n::settings_admin_import_duplicate(locale, &line),
        ImportIssue::InvalidPassword => {
            affine_i18n::settings_admin_import_bad_password(locale, &line)
        }
    })
}

fn line(text: String, color: ui::Hsla) -> Div {
    div()
        .text_size(px(13.0))
        .line_height(px(20.0))
        .text_color(color)
        .child(text)
}

/// The bytes of the picked file, `Ok(None)` for a canceled picker, or `Err(())` for a file that
/// could not be read.
pub(super) type Picked = Result<Option<Vec<u8>>, ()>;

#[cfg(not(target_arch = "wasm32"))]
fn pick_csv(app: &App) -> ui::Task<Picked> {
    use std::io::Read as _;

    let picked = app.prompt_for_paths(ui::PathPromptOptions::default());
    let executor = app.background_executor().clone();
    app.foreground_executor().spawn(async move {
        let path = match picked.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            Ok(Ok(None)) | Err(_) => None,
            Ok(Err(_)) => return Err(()),
        };
        let Some(path) = path else {
            return Ok(None);
        };
        executor
            .spawn(async move {
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .and_then(|file| {
                        file.take(MAX_IMPORT_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .map(|_| Some(bytes))
                    .map_err(|_| ())
            })
            .await
    })
}

#[cfg(target_arch = "wasm32")]
fn pick_csv(app: &App) -> ui::Task<Picked> {
    let picked = crate::import_export::pick_file_head(".csv,text/csv", MAX_IMPORT_BYTES + 1);
    app.foreground_executor().spawn(async move {
        let file = picked.await.map_err(|_| ())?;
        if file.is_null() || file.is_undefined() {
            return Ok(None);
        }
        let bytes = js_sys::Reflect::get(&file, &"bytes".into()).map_err(|_| ())?;
        Ok(Some(js_sys::Uint8Array::new(&bytes).to_vec()))
    })
}

/// Pick an import file for the dialog of the draft `draft` of the opening `open`.
fn pick_action(draft: (u64, u64)) -> Action {
    Rc::new(move |_, _, cx| {
        let picked = pick_csv(cx);
        cx.spawn(async move |shell, cx| {
            let picked = picked.await;
            let _ = shell.update(cx, |view, cx| view.read_import_file(draft, picked, cx));
        })
        .detach();
    })
}

/// The label, the look, whether it is on, and the action of the button that confirms a dialog.
pub(super) type Submit = Option<(String, Tone, bool, Action)>;

fn form(
    dialog: &AdminDialog,
    (shell, busy, locale, palette): (&Entity<DesktopShellView>, bool, Locale, DesktopPalette),
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> (String, Vec<Div>, Submit) {
    let mut input = |name: &'static str,
                     label: Key,
                     placeholder: &'static str,
                     window: &mut Window,
                     app: &mut App| {
        field(
            shell,
            name,
            label.t(locale),
            placeholder,
            busy,
            palette,
            stops,
            window,
            app,
        )
    };
    let weak = shell.downgrade();
    match dialog {
        AdminDialog::RotateKey(_) | AdminDialog::DeleteKey(_) => {
            signing_keys_page::confirm(dialog, busy, locale)
        }
        AdminDialog::Add => {
            let rows = vec![
                input(
                    "add.name",
                    Key::SettingsAdminFieldName,
                    Key::SettingsAdminFieldName.t(locale),
                    window,
                    app,
                ),
                input(
                    "add.email",
                    Key::SettingsAdminFieldEmail,
                    Key::SettingsAdminFieldEmail.t(locale),
                    window,
                    app,
                ),
                input(
                    "add.password",
                    Key::SettingsAdminFieldPassword,
                    Key::SettingsAdminPasswordOptional.t(locale),
                    window,
                    app,
                ),
            ];
            let submit: Action = Rc::new(move |view, _, cx| {
                let name = value_of(view, "add.name").trim().to_owned();
                let password = value_of(view, "add.password");
                let user = NewUser {
                    email: value_of(view, "add.email").trim().to_owned(),
                    name: Some(name).filter(|name| !name.is_empty()),
                    password: Some(password).filter(|password| !password.is_empty()),
                };
                view.admin_write(Request::Create(user), cx);
            });
            let label = Key::SettingsAdminAddUser.t(locale).to_owned();
            (
                label.clone(),
                rows,
                Some((label, Tone::Primary, !busy, submit)),
            )
        }
        AdminDialog::Edit(user) => {
            let rows = vec![
                input(
                    "edit.name",
                    Key::SettingsAdminFieldName,
                    Key::SettingsAdminFieldName.t(locale),
                    window,
                    app,
                ),
                input(
                    "edit.email",
                    Key::SettingsAdminFieldEmail,
                    Key::SettingsAdminFieldEmail.t(locale),
                    window,
                    app,
                ),
            ];
            let shown = shell.read(app);
            let changed = value_of(shown, "edit.name").trim() != user.name
                || value_of(shown, "edit.email").trim() != user.email;
            let user = user.clone();
            let submit: Action = Rc::new(move |view, _, cx| {
                let name = value_of(view, "edit.name").trim().to_owned();
                let email = value_of(view, "edit.email").trim().to_owned();
                let patch = UserPatch {
                    name: Some(name).filter(|value| *value != user.name),
                    email: Some(email).filter(|value| *value != user.email),
                };
                view.admin_write(Request::Update(user.id.clone(), patch), cx);
            });
            let label = Key::SettingsAdminSave.t(locale).to_owned();
            (
                Key::SettingsAdminEditTitle.t(locale).to_owned(),
                rows,
                Some((label, Tone::Primary, changed && !busy, submit)),
            )
        }
        AdminDialog::Confirm(danger, user) => {
            let (title, desc, label) = match danger {
                Danger::Ban => (
                    Key::SettingsAdminBanTitle,
                    Key::SettingsAdminBanDesc,
                    Key::SettingsAdminActionBan,
                ),
                Danger::Delete => (
                    Key::SettingsAdminDeleteTitle,
                    Key::SettingsAdminDeleteDesc,
                    Key::SettingsAdminActionDelete,
                ),
            };
            let hint = affine_i18n::settings_admin_confirm_hint(locale, &user.email);
            let typed = input(
                "confirm.email",
                Key::SettingsAdminFieldEmail,
                "",
                window,
                app,
            );
            let matches = value_of(shell.read(app), "confirm.email") == user.email;
            let (danger, id) = (*danger, user.id.clone());
            let submit: Action = Rc::new(move |view, _, cx| {
                let request = match danger {
                    Danger::Ban => Request::Ban(id.clone()),
                    Danger::Delete => Request::Delete(id.clone()),
                };
                view.admin_write(request, cx);
            });
            let rows = vec![
                line(desc.t(locale).to_owned(), palette.text_primary),
                line(hint, palette.text_secondary),
                typed,
            ];
            (
                title.t(locale).to_owned(),
                rows,
                Some((
                    label.t(locale).to_owned(),
                    Tone::Danger,
                    matches && !busy,
                    submit,
                )),
            )
        }
        AdminDialog::Import {
            rows,
            unreadable,
            outcomes,
        } => {
            let draft = (shell.read(app).admin.session.as_ref())
                .map_or((0, 0), |session| (session.open, session.draft));
            let mut body = vec![line(
                Key::SettingsAdminImportDesc.t(locale).to_owned(),
                palette.text_secondary,
            )];
            if *unreadable {
                body.push(line(
                    Key::SettingsAdminImportUnreadable.t(locale).to_owned(),
                    palette.danger,
                ));
            }
            body.extend(
                rows.iter()
                    .filter_map(|row| issue_text(row, locale))
                    .map(|text| line(text, palette.danger)),
            );
            let users: Vec<NewUser> = (rows.iter())
                .filter(|row| row.issue.is_none())
                .map(|row| row.user.clone())
                .collect();
            if let Some(outcomes) = outcomes {
                let failed: Vec<_> = (outcomes.iter())
                    .filter_map(|outcome| match outcome {
                        ImportOutcome::Failed { email, reason } => Some((email, reason)),
                        ImportOutcome::Created { .. } => None,
                    })
                    .collect();
                let created = outcomes.len() - failed.len();
                body.push(line(
                    affine_i18n::settings_admin_import_result(locale, &created, &failed.len()),
                    palette.text_primary,
                ));
                body.extend(failed.into_iter().map(|(email, reason)| {
                    line(
                        affine_i18n::settings_admin_import_failed_row(locale, email, reason),
                        palette.danger,
                    )
                }));
                return (
                    Key::SettingsAdminImportTitle.t(locale).to_owned(),
                    body,
                    None,
                );
            }
            if !users.is_empty() {
                body.push(line(
                    affine_i18n::settings_admin_import_ready(locale, users.len() as u64),
                    palette.text_primary,
                ));
            }
            body.push(div().flex().child(action_button(
                "import.pick",
                Key::SettingsAdminImportPick.t(locale),
                Tone::Plain,
                !busy,
                &weak,
                palette,
                pick_action(draft),
            )));
            let ready = !users.is_empty() && !busy;
            let submit: Action =
                Rc::new(move |view, _, cx| view.admin_write(Request::Import(users.clone()), cx));
            (
                Key::SettingsAdminImportTitle.t(locale).to_owned(),
                body,
                Some((
                    Key::SettingsAdminImportSubmit.t(locale).to_owned(),
                    Tone::Primary,
                    ready,
                    submit,
                )),
            )
        }
    }
}

/// The open dialog over the page, or `None`.
pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    locale: Locale,
    window: &mut Window,
    app: &mut App,
) -> Option<impl IntoElement + use<>> {
    let session = shell.read(app).admin.session.as_ref()?;
    let (dialog, busy, notice) = (
        session.dialog.clone()?,
        session.busy,
        session.notice.clone(),
    );
    let weak = shell.downgrade();
    let mut stops = FocusStops::default();
    let (title, body, submit) = form(
        &dialog,
        (shell, busy, locale, palette),
        &mut stops,
        window,
        app,
    );
    let theme = crate::theme_tokens_for(mode);
    let body_scroll = ScrollRegion::use_state("desktop.admin.dialog.scroll", window, app);
    let cancel = action_button(
        "dialog.cancel",
        if submit.is_some() {
            Key::SettingsAdminCancel.t(locale)
        } else {
            Key::SettingsAdminClose.t(locale)
        },
        Tone::Plain,
        !busy,
        &weak,
        palette,
        Rc::new(|view, _, cx| view.close_account_dialog(cx)),
    );
    let footer = div()
        .flex()
        .flex_shrink(0.0)
        .justify_end()
        .gap(px(12.0))
        .pt(px(8.0))
        .child(cancel)
        .children(submit.map(|(label, tone, enabled, action)| {
            action_button(
                "dialog.submit",
                &label,
                tone,
                enabled,
                &weak,
                palette,
                action,
            )
        }));
    let card = div()
        .id("desktop.admin.dialog")
        .snapshot(
            ui::snap_id!("desktop.admin.dialog"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(title.clone())
        .w(px(440.0))
        .max_h(px(560.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .p(px(24.0))
        .rounded(px(12.0))
        .bg(rgba_to_hsla(theme.background_overlay_panel))
        .border_1()
        .border_color(palette.border)
        .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
        .occlude()
        .child(
            div()
                .flex_shrink(0.0)
                .text_size(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            scroll_area(
                "desktop.admin.dialog.body",
                &body_scroll,
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink(0.0)
                    .gap(px(14.0))
                    .children(body)
                    .children(notice_line(notice.as_ref(), locale, palette)),
            )
            .flex_1()
            .min_h_0(),
        )
        .child(footer);
    let stops = Rc::new(stops);
    let mut layer = div()
        .id("desktop.admin.dialog.layer")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba_to_hsla(theme.background_modal))
        .occlude()
        .capture_key_down(move |event, window, app| {
            let m = &event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && !m.control
                && !m.alt
                && !m.platform
                && stops.step(m.shift, window, app)
            {
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(card);
    // `Escape` and a press beside the card close the dialog, unless its change runs.
    if !busy {
        layer = crate::confirm_modal::backdrop_press(layer);
    }
    Some(
        ui_kit::dismiss_layer("desktop.admin.dialog.dismiss", layer, move |_, app| {
            let _ = weak.update(app, |view, cx| view.close_account_dialog(cx));
        })
        .blocking(true)
        .persistent(busy),
    )
}
