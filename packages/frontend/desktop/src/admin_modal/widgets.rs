//! The small parts that the pages of the administration dialog share.

use std::rc::Rc;

use affine_client::admin::{AdminError, IssueReason, ValidationIssue};
use affine_i18n::Key;
use blocksuite_editor::block_flow::civil_from_days;
use ui::{
    App, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window, div, prelude::FluentBuilder,
    px,
};
use ui_i18n::Locale;

use super::{AdminNotice, view::MODAL_ID};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    settings_modal::{FocusStops, keyed_input},
};

/// The look of a button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Primary,
    Plain,
    Danger,
}

pub(super) type Action =
    Rc<dyn Fn(&mut DesktopShellView, &mut Window, &mut ui::Context<DesktopShellView>)>;

/// A button that runs `action` on the shell. A disabled button shows dimmed and runs nothing.
pub(super) fn action_button(
    id: impl Into<ElementId>,
    label: &str,
    tone: Tone,
    enabled: bool,
    shell: &WeakEntity<DesktopShellView>,
    palette: DesktopPalette,
    action: Action,
) -> Stateful<Div> {
    let (bg, fg, border) = match tone {
        Tone::Primary => (palette.accent, ui::white(), palette.accent),
        Tone::Danger => (palette.danger, ui::white(), palette.danger),
        Tone::Plain => (palette.bg_surface, palette.text_primary, palette.border),
    };
    let id = id.into();
    let shell = shell.clone();
    div()
        .id(id.clone())
        .snapshot(
            ui::snap_id!("desktop.admin.{id}"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(label.to_owned())
        .h(px(28.0))
        .px(px(12.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .child(label.to_owned())
        .map(|button| {
            if enabled {
                button
                    .cursor_pointer()
                    .hover(move |style| style.opacity(0.85))
                    .on_click(move |_, window, app| {
                        app.stop_propagation();
                        let action = action.clone();
                        let _ = shell.update(app, |view, cx| action(view, window, cx));
                    })
            } else {
                button.opacity(0.45)
            }
        })
}

/// The form inputs that hold a password or a key. They paint a mask, copy nothing, and leave
/// the form for the saved group after each settings save.
pub(super) const SECRET_FIELDS: [&str; 7] = [
    "setup.password",
    "add.password",
    "mailer.password",
    "storage.access_key",
    "storage.secret",
    "oauth.secret",
    "oauth.apple_p8",
];

/// The form inputs that keep the line breaks of pasted text: the Apple `.p8` key is a PEM
/// block.
const MULTILINE_FIELDS: [&str; 1] = ["oauth.apple_p8"];

/// A labelled input of a form. Its value lives in the form of the dialog session under
/// `name`, so a render of the shell never resets what the user typed.
#[allow(clippy::too_many_arguments)]
pub(super) fn field(
    shell: &Entity<DesktopShellView>,
    name: &'static str,
    label: &'static str,
    placeholder: &'static str,
    disabled: bool,
    palette: DesktopPalette,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let Some(session) = &shell.read(app).admin.session else {
        return div();
    };
    let (value, draft) = (session.value(name), session.draft_for(name));
    let weak = shell.downgrade();
    let input = keyed_input(
        ("desktop.admin.field", ui::hash(&(name, draft))),
        ui::snap_id!("desktop.admin.field.{name}"),
        &value,
        placeholder,
        disabled,
        palette,
        Some(Rc::new(
            move |text: String, _: &mut Window, app: &mut App| {
                let _ = weak.update(app, |view, cx| {
                    if let Some(session) = &mut view.admin.session {
                        session.set_field(name, text);
                        cx.notify();
                    }
                });
            },
        )),
        None,
        None,
        stops,
        window,
        app,
    );
    input.update(app, |input, _| {
        input.set_secret(SECRET_FIELDS.contains(&name));
        input.set_multiline(MULTILINE_FIELDS.contains(&name));
    });
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(input)
}

/// The value of the form input `name` of the open dialog.
pub(super) fn value_of(view: &DesktopShellView, name: &str) -> String {
    view.admin
        .session
        .as_ref()
        .map(|session| session.value(name))
        .unwrap_or_default()
}

/// The text of a refused request.
pub(super) fn error_text(error: &AdminError, locale: Locale) -> String {
    let key = match error {
        AdminError::Forbidden => Key::SettingsAdminErrorForbidden,
        AdminError::SessionExpired => Key::SettingsAdminErrorSession,
        AdminError::AlreadyInitialized => Key::SettingsAdminErrorAlreadyInitialized,
        AdminError::UserNotFound => Key::SettingsAdminErrorUserNotFound,
        AdminError::EmailAlreadyUsed => Key::SettingsAdminErrorEmailUsed,
        AdminError::InvalidEmail => Key::SettingsAdminErrorInvalidEmail,
        AdminError::InvalidPassword => Key::SettingsAdminErrorInvalidPassword,
        AdminError::ValidationFailed(issues) => {
            return (issues.first())
                .map(|issue| issue_text(&issue.reason, locale))
                .unwrap_or_else(|| Key::SettingsAdminErrorValidation.t(locale).to_owned());
        }
        AdminError::LastAdminProtected => Key::SettingsAdminErrorLastAdmin,
        AdminError::SelfDemotionForbidden => Key::SettingsAdminErrorSelf,
        AdminError::OwnsTeamWorkspace => Key::SettingsAdminErrorOwnsTeam,
        AdminError::SeatLimitReached => Key::SettingsAdminErrorSeatLimit,
        AdminError::QuotaExceeded => Key::SettingsAdminErrorQuota,
        AdminError::Conflict(_) => Key::SettingsAdminErrorConflict,
        AdminError::Unsupported | AdminError::UnsupportedServerVersion => {
            Key::SettingsAdminErrorUnsupported
        }
        AdminError::RateLimited { .. } | AdminError::TransientNetwork => {
            Key::SettingsAdminErrorNetwork
        }
        AdminError::MailerNotConfigured => Key::SettingsAdminErrorMailerNotConfigured,
        AdminError::MailDeliveryFailed => Key::SettingsAdminErrorMailDelivery,
        AdminError::Protocol(_) => Key::SettingsAdminErrorFailed,
    };
    key.t(locale).to_owned()
}

/// Why a field was refused. A reason of the server is its own text.
pub(super) fn issue_text(reason: &IssueReason, locale: Locale) -> String {
    let key = match reason {
        IssueReason::Server(text) => return text.clone(),
        IssueReason::Required => Key::SettingsAdminErrorRequired,
        IssueReason::PasswordLengthRange => Key::SettingsAdminIssuePasswordRange,
        IssueReason::PasswordMinNotBelowMax => Key::SettingsAdminIssuePasswordMinMax,
        IssueReason::ZeroPort => Key::SettingsAdminIssueZeroPort,
        IssueReason::MissingOidcIssuer => Key::SettingsAdminIssueOidcIssuer,
        IssueReason::IssuerOnlyForOidc => Key::SettingsAdminIssueIssuerOnlyOidc,
        IssueReason::AppleKeyOnlyForApple => Key::SettingsAdminIssueAppleKeyOnly,
        IssueReason::MissingAppleSecret => Key::SettingsAdminIssueAppleSecret,
    };
    key.t(locale).to_owned()
}

/// The lines that tell why the fields of `field` were refused, under its input.
pub(super) fn issue_lines(
    issues: &[ValidationIssue],
    field: affine_client::admin::AdminField,
    locale: Locale,
    palette: DesktopPalette,
) -> impl Iterator<Item = Div> {
    (issues.iter())
        .filter(move |issue| issue.field == field)
        .enumerate()
        .map(move |(i, issue)| {
            let text = issue_text(&issue.reason, locale);
            div()
                .snapshot(
                    ui::snap_id!("desktop.admin.issue.{field:?}.{i}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(text.clone())
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(palette.danger)
                .child(text)
        })
}

/// A labelled switch that flips the form value `name` between `"1"` and empty.
pub(super) fn toggle(
    name: &'static str,
    label: &str,
    checked: bool,
    enabled: bool,
    shell: &WeakEntity<DesktopShellView>,
    palette: DesktopPalette,
) -> Div {
    let shell = shell.clone();
    // The 36 x 20 switch sits in a 40 x 24 hit target.
    let pill = div()
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .flex()
        .items_center()
        .when(checked, |pill| pill.justify_end())
        .rounded(px(10.0))
        .bg(if checked {
            palette.accent
        } else {
            palette.border_strong
        })
        .child(div().size(px(16.0)).rounded(px(8.0)).bg(ui::white()));
    let switch = div()
        .id(("desktop.admin.toggle", ui::hash(&name)))
        .snapshot(
            ui::snap_id!("desktop.admin.toggle.{name}"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_text(if checked { "on" } else { "off" })
        .w(px(40.0))
        .h(px(24.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .child(pill)
        .map(|switch| {
            if !enabled {
                return switch.opacity(0.45);
            }
            switch.cursor_pointer().on_click(move |_, _, app| {
                app.stop_propagation();
                let _ = shell.update(app, |view, cx| {
                    if let Some(session) = &mut view.admin.session {
                        let next = if checked { "" } else { "1" };
                        session.set_field(name, next.to_owned());
                        cx.notify();
                    }
                });
            })
        });
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .min_h(px(28.0))
        .text_size(px(14.0))
        .child(div().child(label.to_owned()))
        .child(switch)
}

/// The line that tells what the last change gave, if anything.
pub(super) fn notice_line(
    notice: Option<&AdminNotice>,
    locale: Locale,
    palette: DesktopPalette,
) -> Option<Div> {
    let (text, color) = match notice? {
        AdminNotice::Saved => (
            Key::SettingsAdminSaved.t(locale).to_owned(),
            palette.text_secondary,
        ),
        AdminNotice::LinkCopied => (
            Key::SettingsAdminResetLinkCopied.t(locale).to_owned(),
            palette.text_secondary,
        ),
        AdminNotice::Failed(error) => (error_text(error, locale), palette.danger),
        AdminNotice::HotApplied => (
            Key::SettingsAdminHotApplied.t(locale).to_owned(),
            palette.text_secondary,
        ),
        AdminNotice::RestartRequired => (
            Key::SettingsAdminRestartRequired.t(locale).to_owned(),
            palette.text_secondary,
        ),
        AdminNotice::Invalid => (
            Key::SettingsAdminInvalid.t(locale).to_owned(),
            palette.danger,
        ),
        AdminNotice::Checked => (
            Key::SettingsAdminChecked.t(locale).to_owned(),
            palette.text_secondary,
        ),
        AdminNotice::MailSent => (
            Key::SettingsAdminTestEmailSent.t(locale).to_owned(),
            palette.text_secondary,
        ),
    };
    Some(
        div()
            .snapshot(
                ui::snap_id!("desktop.admin.notice"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(text.clone())
            .text_size(px(13.0))
            .line_height(px(20.0))
            .text_color(color)
            .child(text),
    )
}

/// The line that tells why the data of a page could not be read.
pub(super) fn error_line(
    error: Option<&AdminError>,
    locale: Locale,
    palette: DesktopPalette,
) -> Option<Div> {
    let text = error_text(error?, locale);
    Some(
        div()
            .snapshot(
                ui::snap_id!("desktop.admin.read_error"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(text.clone())
            .text_size(px(13.0))
            .line_height(px(20.0))
            .text_color(palette.danger)
            .child(text),
    )
}

/// The day of `ms` after the Unix epoch, as `YYYY-MM-DD` in UTC.
pub(super) fn utc_day(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(86_400_000));
    format!("{year:04}-{month:02}-{day:02}")
}

/// The title and the description of a page.
pub(super) fn page_header(title: &str, description: Option<&str>, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.admin.page_title"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(title.to_owned())
                .text_size(px(20.0))
                .line_height(px(28.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .children(description.map(|text| {
            div()
                .text_size(px(13.0))
                .line_height(px(20.0))
                .text_color(palette.text_secondary)
                .child(text.to_owned())
        }))
}

/// A label and its value in one row.
pub(super) fn info_row(label: &str, value: impl IntoElement, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(palette.border)
        .text_size(px(14.0))
        .child(
            div()
                .text_color(palette.text_secondary)
                .child(label.to_owned()),
        )
        .child(value)
}

/// The layout setters that the dialog needs beyond `ui::Styled`.
pub(super) trait AdminStyleExt: ui::Styled + Sized {
    fn justify_end(mut self) -> Self {
        self.style().justify_content = Some(ui::JustifyContent::FlexEnd);
        self
    }

    fn max_w(mut self, width: ui::Pixels) -> Self {
        self.style().max_size.width = Some(width.into());
        self
    }

    fn max_h(mut self, height: ui::Pixels) -> Self {
        self.style().max_size.height = Some(height.into());
        self
    }
}

impl<T: ui::Styled> AdminStyleExt for T {}
