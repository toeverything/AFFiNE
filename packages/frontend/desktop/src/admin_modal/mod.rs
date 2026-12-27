//! The server administration dialog of the shell (`AdminModal`): the `Setup` page of a new
//! self-hosted server, the `Accounts`, `Settings`, `Signing keys`, and `About` pages, and the
//! pages that an app root adds with `WindowContributions::add_admin_page`.
//!
//! Every answer of the server stays in memory, keyed by the account and its sign-in
//! (`AdminTarget`). A sign-out, another account, a new sign-in, a closed dialog, or a refusal
//! of the session (`AdminError::Forbidden`, `AdminError::SessionExpired`) drops it. No answer
//! signs an account out.

mod about_page;
mod accounts_dialogs;
mod accounts_page;
mod ops;
mod ops_reply;
mod settings_page;
mod setup_page;
mod signing_keys_page;
mod view;
mod widgets;

#[cfg(test)]
pub(crate) mod tests;

use std::{collections::BTreeMap, rc::Rc};

use affine_client::{
    admin::{
        AdminError, AdminPort, AdminSettings, AdminSetupPort, AdminUser, ImportOutcome, ImportRow,
        MailDeliverySummary, PasswordLimits, ServerAbout, SigningKeysSummary, UserPage,
        ValidationIssue,
    },
    remote::{ServerCapabilities, ServerDeployment},
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{AnyView, App};
use ui_i18n::Locale;
use ui_tokens::icons::IconDef;

pub(crate) use view::render_admin_modal;

use self::settings_page::SettingsGroup;

use crate::cloud::DesktopCloud;

/// The prefix of the ID of each page that an app root adds.
pub const ADMIN_PAGE_ID_PREFIX: &str = "contrib.admin.";

/// The server and the administrator account that a contributed page works for. It is read-only:
/// a page changes the server only through the ports of the app root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminScope {
    pub origin: CanonicalOrigin,
    pub account: AccountScope,
    /// `None` until the server told its deployment.
    pub deployment: Option<ServerDeployment>,
}

/// Edition gating state for the active server administration session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AdminEdition {
    FreeOss,
    Allowed,
    Unknown,
}

impl AdminEdition {
    pub(super) fn from_capabilities(caps: Option<ServerCapabilities>) -> Self {
        match caps {
            None => Self::Unknown,
            Some(c) if c.is_free_oss() => Self::FreeOss,
            Some(_) => Self::Allowed,
        }
    }
}

impl crate::DesktopShellView {
    pub(super) fn admin_edition(&self) -> AdminEdition {
        let caps = self
            .admin
            .session
            .as_ref()
            .and_then(AdminSession::scope)
            .and_then(|scope| self.cloud.server_capabilities(&scope.origin));
        AdminEdition::from_capabilities(caps)
    }

    pub(super) fn admin_capability_probe_scope(&self) -> Option<AccountScope> {
        if self.admin_edition() != AdminEdition::Unknown || self.cloud_runtime.is_none() {
            return None;
        }
        let scope = self.admin.session.as_ref().and_then(AdminSession::scope)?;
        self.needs_capability_read_for(scope).then(|| scope.clone())
    }

    pub(super) fn maybe_read_admin_mail_delivery(&mut self, cx: &mut ui::Context<Self>) {
        if self.admin_edition() != AdminEdition::Allowed {
            return;
        }
        let ready = self.admin.session.as_mut().is_some_and(|s| {
            let ok = s.tab == AdminTab::Settings
                && !s.mail_delivery_requested
                && s.mail_delivery.is_none()
                && s.mail_delivery_error.is_none();
            if ok {
                s.mail_delivery_requested = true;
            }
            ok
        });
        if ready {
            self.read_admin_mail_delivery(cx);
        }
    }

    pub(crate) fn on_admin_capabilities_known(
        &mut self,
        scope: &AccountScope,
        caps: ServerCapabilities,
        cx: &mut ui::Context<Self>,
    ) {
        if caps.is_free_oss()
            || self.admin.session.as_ref().and_then(AdminSession::scope) != Some(scope)
        {
            return;
        }
        self.maybe_read_admin_mail_delivery(cx);
    }
}

/// A page of the administration dialog that an app root adds. Its entry follows the built-in
/// pages, and it shows only for an administrator account.
#[derive(Clone)]
pub struct AdminPage {
    /// Starts with [`ADMIN_PAGE_ID_PREFIX`] and is unique among contributed pages.
    pub id: &'static str,
    pub label: &'static str,
    /// The label in a shell language. `None` shows `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    /// Whether the entry shows for a scope. `None` shows it for every administrator.
    pub visible: Option<Rc<dyn Fn(&AdminScope, &App) -> bool>>,
    /// Runs while the shell renders, so it must not update the shell. The dialog keeps the view
    /// until its scope changes or the dialog closes.
    pub build: Rc<dyn Fn(&AdminScope, &mut App) -> AnyView>,
}

impl AdminPage {
    pub(crate) fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |label| label(locale))
    }
}

/// The administration ports of the composition root.
pub struct AdminPorts {
    pub(crate) admin: Box<dyn AdminPort>,
    pub(crate) setup: Box<dyn AdminSetupPort>,
}

impl DesktopCloud {
    /// Give the shell the server administration ports. Without them the shell shows no
    /// administration dialog.
    pub fn with_admin(mut self, admin: Box<dyn AdminPort>, setup: Box<dyn AdminSetupPort>) -> Self {
        self.admin = Some(AdminPorts { admin, setup });
        self
    }
}

/// What the dialog administers: an account of one sign-in, or the setup of a new server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AdminTarget {
    Account { scope: AccountScope, epoch: u64 },
    Setup { origin: CanonicalOrigin },
}

/// A page of the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdminTab {
    Setup,
    Accounts,
    Settings,
    SigningKeys,
    About,
    Contributed(&'static str),
}

/// The danger action that waits for its confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Danger {
    Ban,
    Delete,
}

/// The open dialog over a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AdminDialog {
    Add,
    Edit(AdminUser),
    Confirm(Danger, AdminUser),
    Import {
        rows: Vec<ImportRow>,
        unreadable: bool,
        outcomes: Option<Vec<ImportOutcome>>,
    },
    /// Rotate the active signing key of this ID.
    RotateKey(String),
    /// Delete the retired signing key of this ID.
    DeleteKey(String),
}

/// What the last change gave, as the page tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AdminNotice {
    Saved,
    LinkCopied,
    Failed(AdminError),
    /// The server saved the settings and uses them now.
    HotApplied,
    /// The server saved the settings and uses them after a restart.
    RestartRequired,
    /// A check found issues, which show at their fields.
    Invalid,
    /// The server accepts the checked settings.
    Checked,
    MailSent,
}

/// The open dialog and every answer that it shows. It prints nothing, because its form can
/// hold a password.
pub(crate) struct AdminSession {
    pub(crate) target: AdminTarget,
    /// The opening of the dialog. Each opening has a new number, and an answer of another
    /// opening changes nothing.
    pub(crate) open: u64,
    pub(crate) tab: AdminTab,
    pub(crate) keyword: String,
    pub(crate) offset: u32,
    pub(crate) users: Option<UserPage>,
    /// Numbers the account list reads. Only the answer of the last one shows.
    pub(crate) users_read: u64,
    /// The accounts of the server over all searches, which the seats count.
    pub(crate) used_seats: Option<u32>,
    pub(crate) seat_limit: Option<u32>,
    /// The refusal of the last account list read.
    pub(crate) users_error: Option<AdminError>,
    /// The refusal of the last `About` read.
    pub(crate) about_error: Option<AdminError>,
    pub(crate) settings: Option<AdminSettings>,
    /// Numbers the settings reads. Only the answer of the last one shows.
    pub(crate) settings_read: u64,
    /// The refusal of the last settings read.
    pub(crate) settings_error: Option<AdminError>,
    /// `None` also when the server does not tell the counts.
    pub(crate) mail_delivery: Option<MailDeliverySummary>,
    /// Whether `Request::MailDelivery` was dispatched for the current settings view.
    pub(crate) mail_delivery_requested: bool,
    pub(crate) keys: Option<SigningKeysSummary>,
    /// The refusal of the last signing key read.
    pub(crate) keys_error: Option<AdminError>,
    /// The issues of the last settings check or save, which show at their fields.
    pub(crate) issues: Vec<ValidationIssue>,
    /// The settings group of the last check or save, where its notice shows.
    pub(crate) group: Option<SettingsGroup>,
    /// The number and group of the settings save that runs.
    pub(crate) applying: Option<(u64, SettingsGroup)>,
    /// The refusal of the last mail delivery read. `None` also when the server does not tell
    /// the counts.
    pub(crate) mail_delivery_error: Option<AdminError>,
    pub(crate) selected: Option<String>,
    pub(crate) about: Option<ServerAbout>,
    /// The password lengths that the server accepts, for the import file.
    pub(crate) limits: Option<PasswordLimits>,
    pub(crate) dialog: Option<AdminDialog>,
    pub(crate) notice: Option<AdminNotice>,
    /// The account that the setup created.
    pub(crate) created: Option<String>,
    /// A request runs.
    pub(crate) busy: bool,
    /// Numbers the requests. An answer of an older number applies only its effects on the
    /// server, never its data.
    pub(crate) request: u64,
    /// Monotonic counter for draft key generations across whole-form and per-field resets.
    draft_seq: u64,
    /// Numbers the drafts of the form inputs. A new number starts new inputs.
    pub(crate) draft: u64,
    /// Per-field draft key overrides so clearing secrets or one group keeps focus elsewhere.
    field_drafts: BTreeMap<&'static str, u64>,
    /// Monotonic counter for user edits per field.
    edit_seq: u64,
    /// Latest edit revision of each field.
    field_rev: BTreeMap<&'static str, u64>,
    /// Field edit revisions captured when the current settings reread was started.
    pub(crate) settings_read_revs: BTreeMap<&'static str, u64>,
    /// The group whose save triggered the current settings reread.
    pub(crate) settings_read_saved_group: Option<SettingsGroup>,
    /// The values of the form inputs of the draft, by input name.
    pub(crate) form: BTreeMap<&'static str, String>,
}

impl AdminSession {
    fn new(target: AdminTarget, open: u64, tab: AdminTab) -> Self {
        Self {
            target,
            open,
            tab,
            keyword: String::new(),
            offset: 0,
            users: None,
            users_read: 0,
            used_seats: None,
            seat_limit: None,
            users_error: None,
            about_error: None,
            settings: None,
            settings_read: 0,
            settings_error: None,
            mail_delivery: None,
            mail_delivery_requested: false,
            keys: None,
            keys_error: None,
            issues: Vec::new(),
            group: None,
            applying: None,
            mail_delivery_error: None,
            selected: None,
            about: None,
            limits: None,
            dialog: None,
            notice: None,
            created: None,
            busy: false,
            request: 0,
            draft_seq: 0,
            draft: 0,
            field_drafts: BTreeMap::new(),
            edit_seq: 0,
            field_rev: BTreeMap::new(),
            settings_read_revs: BTreeMap::new(),
            settings_read_saved_group: None,
            form: BTreeMap::new(),
        }
    }

    /// The value of the form input `name`.
    pub(crate) fn value(&self, name: &str) -> String {
        self.form.get(name).cloned().unwrap_or_default()
    }

    /// The draft generation key for input `name`.
    pub(crate) fn draft_for(&self, name: &str) -> u64 {
        self.field_drafts.get(name).copied().unwrap_or(self.draft)
    }

    /// Advance the draft generation key for input `name` only, leaving other inputs' focus intact.
    pub(crate) fn bump_field_draft(&mut self, name: &'static str) {
        self.draft_seq += 1;
        self.field_drafts.insert(name, self.draft_seq);
    }

    /// Record a user edit to `name`, advancing its monotonic revision and clearing answered issues.
    pub(crate) fn set_field(&mut self, name: &'static str, value: String) {
        self.form.insert(name, value);
        self.edit_seq += 1;
        self.field_rev.insert(name, self.edit_seq);
        self.edited(name);
    }

    /// Start new form inputs with `values`.
    pub(crate) fn new_draft(&mut self, values: impl IntoIterator<Item = (&'static str, String)>) {
        self.draft_seq += 1;
        self.draft = self.draft_seq;
        self.field_drafts.clear();
        self.field_rev.clear();
        self.form = values.into_iter().collect();
    }

    /// Drop only the secret inputs of `group` and advance only their draft keys.
    pub(crate) fn drop_group_secrets(&mut self, group: SettingsGroup) {
        let prefix = group.prefix();
        for name in widgets::SECRET_FIELDS {
            if name.starts_with(prefix) {
                self.form.remove(name);
                self.bump_field_draft(name);
            }
        }
    }

    pub(crate) fn scope(&self) -> Option<&AccountScope> {
        match &self.target {
            AdminTarget::Account { scope, .. } => Some(scope),
            AdminTarget::Setup { .. } => None,
        }
    }

    /// Whether the license has no free seat for a new account, over all searches.
    pub(crate) fn seats_full(&self) -> bool {
        (self.used_seats.zip(self.seat_limit)).is_some_and(|(used, limit)| used >= limit)
    }
}

/// The administration state of one shell.
#[derive(Default)]
pub(crate) struct AdminState {
    ports: Option<AdminPorts>,
    /// The ports run a request.
    running: bool,
    /// The number of the last opening of the dialog.
    opens: u64,
    /// Whether the composition root gave ports.
    pub(crate) available: bool,
    /// The requests that wait for the ports, in order.
    queue: std::collections::VecDeque<ops::Queued>,
    pub(crate) session: Option<AdminSession>,
    pub(crate) pages: Vec<AdminPage>,
    /// The views of the contributed pages of the open dialog.
    pub(crate) views: Vec<(&'static str, AnyView)>,
}

impl AdminState {
    pub(crate) fn attach(&mut self, ports: AdminPorts) {
        self.ports = Some(ports);
        self.available = true;
    }

    /// Add a contributed page. A page with the same ID replaces it, and a page whose ID does not
    /// start with [`ADMIN_PAGE_ID_PREFIX`] is not added.
    pub(crate) fn add_page(&mut self, page: AdminPage) {
        if !page.id.starts_with(ADMIN_PAGE_ID_PREFIX) {
            return;
        }
        self.pages.retain(|known| known.id != page.id);
        self.pages.push(page);
    }

    /// Drop the dialog, its answers, and the views of its contributed pages.
    pub(crate) fn close(&mut self) {
        self.session = None;
        self.views.clear();
        self.queue.clear();
    }
}
