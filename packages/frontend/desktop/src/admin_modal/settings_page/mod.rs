//! The `Settings` page: the typed allowlist of server settings in five groups (server basics,
//! sign-up and passwords, the mail server, object storage, and sign-in providers) and the
//! read-only infrastructure summary.
//!
//! The form holds the edits as text by input name. A read of the settings starts a new draft
//! from them, with every secret empty, because a read never carries one. A group checks its
//! change on the client first and sends nothing when the change has no setting. A save drops
//! the secrets of the form, whatever the answer, and a saved change reads the settings again.

mod basics_access;
mod infra;
mod mailer;
mod oauth;
mod storage;

#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, rc::Rc};

use affine_client::admin::{
    AccessPasswordPatch, AdminField, AdminSettings, ConfigSource, MailerPatch, OAuthProviderChange,
    ServerBasicsPatch, SettingsChange, ValidationIssue,
};
use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, Entity, FontWeight, IntoElement, ParentElement, Stateful, Styled,
    WeakEntity, Window, div, px,
};
use ui_i18n::Locale;

use super::{
    AdminNotice, AdminSession, AdminTab,
    ops::Request,
    widgets::{
        AdminStyleExt, Tone, action_button, error_line, error_text, field, info_row, issue_lines,
        notice_line, page_header, toggle,
    },
};
use crate::{DesktopPalette, DesktopShellView, settings_modal::FocusStops};

/// A group of settings that saves on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsGroup {
    Basics,
    Access,
    Mailer,
    Storage,
    OAuth,
}

impl SettingsGroup {
    /// The IDs of the `Check` and `Save` buttons of the group.
    fn button_ids(self) -> (&'static str, &'static str) {
        match self {
            Self::Basics => ("settings.basics.check", "settings.basics.save"),
            Self::Access => ("settings.access.check", "settings.access.save"),
            Self::Mailer => ("settings.mailer.check", "settings.mailer.save"),
            Self::Storage => ("settings.storage.check", "settings.storage.save"),
            Self::OAuth => ("settings.oauth.check", "settings.oauth.save"),
        }
    }
}

type Form = BTreeMap<&'static str, String>;

fn text<'a>(form: &'a Form, name: &str) -> &'a str {
    form.get(name).map_or("", String::as_str)
}

fn flag(form: &Form, name: &str) -> bool {
    !text(form, name).is_empty()
}

fn flag_value(on: bool) -> String {
    if on { "1" } else { "" }.to_owned()
}

/// The change of `group` that `form` holds against the settings that the server sent.
fn change(group: SettingsGroup, form: &Form, settings: &AdminSettings) -> SettingsChange {
    match group {
        SettingsGroup::Basics => basics_access::basics_change(form, &settings.basics),
        SettingsGroup::Access => basics_access::access_change(form, &settings.access),
        SettingsGroup::Mailer => SettingsChange::Mailer(MailerPatch::between(
            &settings.mailer.config,
            &mailer::config(form),
        )),
        SettingsGroup::Storage => SettingsChange::Storage(storage::config(form)),
        SettingsGroup::OAuth => {
            SettingsChange::OAuth(OAuthProviderChange::Set(oauth::config(form)))
        }
    }
}

/// Whether a change writes no setting. A storage or provider change replaces the whole
/// setting, so it always writes.
fn unchanged(change: &SettingsChange) -> bool {
    match change {
        SettingsChange::Basics(patch) => *patch == ServerBasicsPatch::default(),
        SettingsChange::Access(patch) => *patch == AccessPasswordPatch::default(),
        SettingsChange::Mailer(patch) => *patch == MailerPatch::default(),
        SettingsChange::Storage(_) | SettingsChange::OAuth(_) => false,
    }
}

fn source_text(source: ConfigSource, locale: Locale) -> &'static str {
    match source {
        ConfigSource::Default => Key::SettingsAdminSourceDefault,
        ConfigSource::File => Key::SettingsAdminSourceFile,
        ConfigSource::Environment => Key::SettingsAdminSourceEnvironment,
        ConfigSource::Database => Key::SettingsAdminSourceDatabase,
    }
    .t(locale)
}

/// Whether a setting is set, and where its value comes from.
fn state_text(configured: bool, source: ConfigSource, locale: Locale) -> String {
    let state = if configured {
        Key::SettingsAdminConfigured
    } else {
        Key::SettingsAdminNotConfigured
    };
    affine_i18n::settings_admin_setting_state(
        locale,
        &state.t(locale),
        &source_text(source, locale),
    )
}

/// The values that a read of `settings` gives the inputs of the page.
fn read_values(settings: &AdminSettings) -> Vec<(&'static str, String)> {
    let mut values = Vec::new();
    basics_access::prefill(settings, &mut values);
    mailer::prefill(&settings.mailer.config, &mut values);
    values
}

/// The input that edits `field`, for the fields that one input edits.
fn input_of(field: AdminField) -> Option<&'static str> {
    Some(match field {
        AdminField::ServerName => "basics.name",
        AdminField::ExternalUrl => "basics.url",
        AdminField::Hosts => "basics.hosts",
        AdminField::AllowSignup => "access.signup",
        AdminField::AllowSignupForOauth => "access.signup_oauth",
        AdminField::RequireEmailDomainVerification => "access.domain",
        AdminField::SmtpName => "mailer.name",
        AdminField::SmtpHost => "mailer.host",
        AdminField::SmtpPort => "mailer.port",
        AdminField::SmtpUsername => "mailer.username",
        AdminField::SmtpPassword => "mailer.password",
        AdminField::SmtpSender => "mailer.sender",
        AdminField::SmtpIgnoreTls => "mailer.ignore_tls",
        AdminField::StorageBucket => "storage.bucket",
        AdminField::StoragePath => "storage.path",
        AdminField::StorageRegion => "storage.region",
        AdminField::StorageAccountId => "storage.account",
        _ => return None,
    })
}

/// The prefix of the inputs of the group that `field` belongs to. Account forms have none.
fn group_prefix(field: AdminField) -> Option<&'static str> {
    match field {
        AdminField::PasswordRequirements => Some("access."),
        AdminField::ObjectStorage => Some("storage."),
        AdminField::OAuthProvider(_) => Some("oauth."),
        field => input_of(field).and_then(|name| name.get(..=name.find('.')?)),
    }
}

/// Whether an edit of the input `name` answers an issue of `field`: its own input, an input of
/// the password lengths, or any input of a group whose issue names no input.
fn answers(name: &str, field: AdminField) -> bool {
    match field {
        AdminField::PasswordRequirements => name == "access.min" || name == "access.max",
        AdminField::ObjectStorage | AdminField::OAuthProvider(_) => {
            group_prefix(field).is_some_and(|prefix| name.starts_with(prefix))
        }
        field => input_of(field) == Some(name),
    }
}

impl AdminSession {
    /// Start the draft of the `Settings` page from the settings while the page shows. A read
    /// that follows another one keeps the edits of the draft: an input that still holds the
    /// value of the read `before` takes the new value, and every other input, the storage
    /// kind, and the provider keep theirs.
    pub(crate) fn prefill_settings(&mut self, before: Option<&AdminSettings>) {
        let Some(settings) = self
            .settings
            .as_ref()
            .filter(|_| self.tab == AdminTab::Settings)
        else {
            return;
        };
        let values = read_values(settings);
        if self.form.is_empty() {
            let kind = ("storage.kind", storage::LOCAL.to_owned());
            return self.new_draft(values.into_iter().chain([kind]));
        }
        let old: BTreeMap<_, _> = before
            .map(read_values)
            .unwrap_or_default()
            .into_iter()
            .collect();
        for (name, value) in values {
            let edited = (self.form.get(name)).is_some_and(|shown| old.get(name) != Some(shown));
            if !edited {
                self.form.insert(name, value);
            }
        }
    }

    /// Drop the issues that an edit of the input `name` answers, and the notice of the check
    /// once no issue is left.
    pub(crate) fn edited(&mut self, name: &str) {
        if self.issues.is_empty() {
            return;
        }
        self.issues.retain(|issue| !answers(name, issue.field));
        if self.issues.is_empty() && self.notice == Some(AdminNotice::Invalid) {
            self.notice = None;
        }
    }

    /// Replace the values of the inputs that start with `prefix` by `values`, in a new draft,
    /// and drop the issues of their group.
    fn reset_inputs(
        &mut self,
        prefix: &str,
        values: impl IntoIterator<Item = (&'static str, String)>,
    ) {
        let kept: Vec<_> = (std::mem::take(&mut self.form).into_iter())
            .filter(|(name, _)| !name.starts_with(prefix))
            .chain(values)
            .collect();
        self.new_draft(kept);
        self.issues
            .retain(|issue| group_prefix(issue.field) != Some(prefix));
        if self.issues.is_empty() && self.notice == Some(AdminNotice::Invalid) {
            self.notice = None;
        }
    }
}

impl DesktopShellView {
    /// Check a settings change, or save it with `save`. Issues that the client finds show at
    /// once and send nothing, and a change without settings sends nothing.
    pub(super) fn submit_settings(
        &mut self,
        group: SettingsGroup,
        change: SettingsChange,
        save: bool,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) else {
            return;
        };
        session.group = Some(group);
        let mut issues = change.local_issues();
        issues.extend(oauth::secret_issue(&change));
        if !issues.is_empty() {
            session.issues = issues;
            session.notice = Some(AdminNotice::Invalid);
            return cx.notify();
        }
        if unchanged(&change) {
            return;
        }
        session.issues.clear();
        let request = if save {
            Request::Apply(change)
        } else {
            Request::Check(change)
        };
        self.admin_write(request, cx);
        // Whatever the answer of a save, its secrets leave the form (`finish_write`).
        if let Some(session) = self.admin.session.as_mut().filter(|_| save) {
            session.applying = Some(session.request);
        }
    }
}

/// What the groups of the page render with, copied out of the shell before the inputs render.
struct Ctx<'a> {
    shell: &'a Entity<DesktopShellView>,
    weak: WeakEntity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    busy: bool,
    form: Form,
    settings: AdminSettings,
    issues: Vec<ValidationIssue>,
    notice: Option<AdminNotice>,
    group: Option<SettingsGroup>,
}

impl Ctx<'_> {
    /// A labelled input with the issues of `admin_field` under it.
    #[allow(clippy::too_many_arguments)]
    fn input(
        &self,
        name: &'static str,
        label: Key,
        placeholder: &'static str,
        admin_field: Option<AdminField>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let (locale, palette) = (self.locale, self.palette);
        let input = field(
            self.shell,
            name,
            label.t(locale),
            placeholder,
            self.busy,
            palette,
            stops,
            window,
            app,
        );
        input.children(admin_field.into_iter().flat_map(|admin_field| {
            issue_lines(&self.issues, admin_field, locale, palette).collect::<Vec<_>>()
        }))
    }

    fn toggle(&self, name: &'static str, label: Key, admin_field: Option<AdminField>) -> Div {
        let checked = flag(&self.form, name);
        let row = toggle(
            name,
            label.t(self.locale),
            checked,
            !self.busy,
            &self.weak,
            self.palette,
        );
        div()
            .flex()
            .flex_col()
            .child(row)
            .children(admin_field.into_iter().flat_map(|admin_field| {
                issue_lines(&self.issues, admin_field, self.locale, self.palette)
                    .collect::<Vec<_>>()
            }))
    }

    /// A line of secondary text.
    fn hint(&self, text: impl Into<String>) -> Div {
        div()
            .text_size(px(13.0))
            .line_height(px(20.0))
            .text_color(self.palette.text_secondary)
            .child(text.into())
    }

    /// The `Check` and `Save` buttons of a group after `lead`. Both stay off while the change
    /// has no setting.
    fn footer(
        &self,
        group: SettingsGroup,
        change: SettingsChange,
        lead: Vec<Stateful<Div>>,
    ) -> Div {
        let enabled = !self.busy && !unchanged(&change);
        let (check_id, save_id) = group.button_ids();
        let check = change.clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .children(lead)
            .child(action_button(
                check_id,
                Key::SettingsAdminCheck.t(self.locale),
                Tone::Plain,
                enabled,
                &self.weak,
                self.palette,
                Rc::new(move |view, _, cx| view.submit_settings(group, check.clone(), false, cx)),
            ))
            .child(action_button(
                save_id,
                Key::SettingsAdminSave.t(self.locale),
                Tone::Primary,
                enabled,
                &self.weak,
                self.palette,
                Rc::new(move |view, _, cx| view.submit_settings(group, change.clone(), true, cx)),
            ))
    }

    /// A card with the title of a group, its rows, the notice of its last change, and its
    /// footer.
    fn section(
        &self,
        group: Option<SettingsGroup>,
        title: Key,
        rows: Vec<Div>,
        footer: Option<Div>,
    ) -> Div {
        let notice = (group.is_some() && group == self.group)
            .then(|| notice_line(self.notice.as_ref(), self.locale, self.palette))
            .flatten();
        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .p(px(16.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(self.palette.border)
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.t(self.locale)),
            )
            .children(rows)
            .children(notice)
            .children(footer)
    }
}

pub(super) fn render(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    locale: Locale,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let Some(session) = &shell.read(app).admin.session else {
        return div().into_any_element();
    };
    let header = page_header(
        Key::SettingsAdminSettingsTitle.t(locale),
        Some(Key::SettingsAdminSettingsDesc.t(locale)),
        palette,
    );
    let weak = shell.downgrade();
    let Some(settings) = session.settings.clone() else {
        let body = match &session.settings_error {
            Some(_) => action_button(
                "settings.retry",
                Key::SettingsAdminRetry.t(locale),
                Tone::Plain,
                true,
                &weak,
                palette,
                Rc::new(|view, _, cx| view.read_admin_settings(cx)),
            )
            .into_any_element(),
            None => div()
                .text_size(px(14.0))
                .text_color(palette.text_secondary)
                .child(Key::SettingsAdminLoading.t(locale))
                .into_any_element(),
        };
        return div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(header)
            .children(error_line(session.settings_error.as_ref(), locale, palette))
            .child(body)
            .into_any_element();
    };
    let ctx = Ctx {
        shell,
        weak,
        palette,
        locale,
        busy: session.busy,
        form: session.form.clone(),
        issues: session.issues.clone(),
        notice: session.notice.clone(),
        group: session.group,
        settings,
    };
    let mail_delivery = (session.mail_delivery.clone()).ok_or(session.mail_delivery_error.clone());
    // A read that failed after an earlier one keeps the page and offers it again.
    let refresh_error = session.settings_error.clone().map(|error| {
        div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .children(error_line(Some(&error), locale, palette))
            .child(action_button(
                "settings.retry",
                Key::SettingsAdminRetry.t(locale),
                Tone::Plain,
                !ctx.busy,
                &ctx.weak,
                palette,
                Rc::new(|view, _, cx| view.read_admin_settings(cx)),
            ))
    });
    let sections = vec![
        basics_access::render_basics(&ctx, stops, window, app),
        basics_access::render_access(&ctx, stops, window, app),
        mailer::render(&ctx, stops, window, app),
        storage::render(&ctx, stops, window, app),
        oauth::render(&ctx, stops, window, app),
        infra::render(&ctx, mail_delivery),
    ];
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .max_w(px(640.0))
        .child(header)
        .children(refresh_error)
        .children(sections)
        .into_any_element()
}
