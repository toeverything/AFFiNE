//! The requests of the administration dialog. They run one at a time on the ports of the
//! composition root, in the order that the shell asked for them. Each answer of the dialog
//! belongs to one opening of it (`AdminSession::open`), so an answer that comes after the dialog
//! closed changes nothing, also in a dialog that opened again.

use affine_client::{
    admin::{
        AdminError, AdminResult, AdminSettings, ConfigOutcome, ImportOutcome, InitialAdmin,
        MailDeliverySummary, MailerConfig, NewUser, PasswordLimits, ServerAbout, ServerSetupStatus,
        SettingsChange, SigningKeysSummary, UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    auth::AccountAccess,
    remote::RemoteError,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{ClipboardItem, Context};

use super::{
    AdminDialog, AdminNotice, AdminPorts, AdminScope, AdminSession, AdminTab, AdminTarget,
    SettingsGroup,
};
use crate::{DesktopModal, DesktopShellView, cloud::CloudDialog};

/// The page size of the account list.
pub(crate) const USER_PAGE_SIZE: u32 = 20;

/// The password lengths of a server that does not tell them (the `0.27` defaults).
pub(crate) const DEFAULT_PASSWORD_LIMITS: PasswordLimits = PasswordLimits {
    min_length: 8,
    max_length: 32,
};

pub(crate) enum Request {
    Viewer,
    Users(UserQuery),
    /// The number of accounts over all searches, for the seats.
    Seats,
    About,
    Limits,
    Create(NewUser),
    Update(String, UserPatch),
    SetAdmin(String, bool),
    Restore(String),
    Ban(String),
    Delete(String),
    ResetLink(String),
    Import(Vec<NewUser>),
    Status,
    CreateAdmin(InitialAdmin),
    Settings,
    MailDelivery,
    Keys,
    /// Check a settings change without saving it.
    Check(SettingsChange),
    Apply(SettingsChange),
    TestEmail(MailerConfig),
    /// Rotate the signing key whose ID is still the active one.
    RotateKey(String),
    DeleteKey(String),
}

pub(super) enum Reply {
    Viewer(bool),
    Users(UserPage),
    About(ServerAbout),
    Limits(PasswordLimits),
    Done,
    Link(String),
    Imported(Vec<ImportOutcome>),
    Status(ServerSetupStatus),
    Created(String),
    Settings(AdminSettings),
    MailDelivery(MailDeliverySummary),
    Keys(SigningKeysSummary),
    Checked(Vec<ValidationIssue>),
    Applied(ConfigOutcome),
    MailSent,
}

/// A read of the open dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Read {
    /// The account list read of this number, and whether it had no keyword.
    Users {
        read: u64,
        all: bool,
    },
    Seats,
    About,
    Limits,
    Settings(u64),
    MailDelivery,
    Keys,
}

/// Who waits for an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ticket {
    /// The administrator flag of the avatar menu.
    Viewer,
    /// The setup status of a server in the sign-in dialog.
    Probe,
    /// A read of this opening of the dialog.
    Read(u64, Read),
    /// The change of this number of this opening of the dialog.
    Write(u64, u64),
}

pub(crate) struct Queued {
    target: AdminTarget,
    request: Request,
    ticket: Ticket,
}

async fn perform(
    ports: &mut AdminPorts,
    target: &AdminTarget,
    request: Request,
) -> AdminResult<Reply> {
    let scope = match target {
        AdminTarget::Setup { origin } => {
            return match request {
                Request::Status => ports.setup.server_status(origin).await.map(Reply::Status),
                Request::CreateAdmin(admin) => (ports.setup)
                    .create_initial_admin(origin, &admin)
                    .await
                    .map(|created| Reply::Created(created.email)),
                _ => Err(AdminError::Unsupported),
            };
        }
        AdminTarget::Account { scope, .. } => scope,
    };
    let port = &mut ports.admin;
    let done = |result: AdminResult<()>| result.map(|()| Reply::Done);
    match request {
        Request::Viewer => (port.viewer(scope).await).map(|viewer| Reply::Viewer(viewer.is_admin)),
        Request::Users(query) => port.list_users(scope, &query).await.map(Reply::Users),
        Request::Seats => {
            let query = UserQuery::new(None, false, 0, 1);
            port.list_users(scope, &query).await.map(Reply::Users)
        }
        Request::About => port.about(scope).await.map(Reply::About),
        Request::Limits => (port.settings(scope).await)
            .map(|settings| Reply::Limits(settings.access.password_requirements)),
        Request::Create(user) => port.create_user(scope, &user).await.map(|_| Reply::Done),
        Request::Update(id, patch) => done(port.update_user(scope, &id, &patch).await),
        Request::SetAdmin(id, admin) => done(port.set_admin(scope, &id, admin).await),
        Request::Restore(id) => done(port.restore_user(scope, &id).await),
        Request::Ban(id) => done(port.ban_user(scope, &id).await),
        Request::Delete(id) => done(port.delete_user(scope, &id).await),
        Request::ResetLink(id) => port.password_reset_link(scope, &id).await.map(Reply::Link),
        Request::Import(users) => port.import_users(scope, &users).await.map(Reply::Imported),
        Request::Settings => port.settings(scope).await.map(Reply::Settings),
        Request::MailDelivery => (port.mail_delivery_summary(scope).await).map(Reply::MailDelivery),
        Request::Keys => port.signing_keys(scope).await.map(Reply::Keys),
        Request::Check(change) => {
            (port.validate_settings(scope, &change).await).map(Reply::Checked)
        }
        Request::Apply(change) => (port.apply_settings(scope, &change).await).map(Reply::Applied),
        Request::TestEmail(mailer) => {
            (port.send_test_email(scope, &mailer).await).map(|()| Reply::MailSent)
        }
        Request::RotateKey(id) => (port.rotate_signing_key(scope, &id).await).map(Reply::Keys),
        Request::DeleteKey(id) => (port.delete_signing_key(scope, &id).await).map(Reply::Keys),
        Request::Status | Request::CreateAdmin(_) => Err(AdminError::Unsupported),
    }
}

impl DesktopShellView {
    /// The sign-in of `scope` that is active now.
    fn admin_epoch(&self, scope: &AccountScope) -> Option<u64> {
        (self.cloud.access(scope) == AccountAccess::Active)
            .then(|| self.cloud.session_epochs.get(scope).copied())
            .flatten()
    }

    /// Read whether the account of `scope` administers its server, once for each sign-in.
    pub(crate) fn read_admin_viewer(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        let Some(epoch) = self.admin_epoch(&scope).filter(|_| self.admin.available) else {
            return;
        };
        let viewers = &self.cloud.admin_viewers;
        if viewers.get(&scope).is_some_and(|(read, _)| *read == epoch) {
            return;
        }
        let target = AdminTarget::Account { scope, epoch };
        self.enqueue_admin(target, Request::Viewer, Ticket::Viewer, cx);
    }

    /// Ask the server of the open sign-in dialog whether it needs its first administrator. A
    /// self-hosted server without accounts opens the `Setup` page in place of the sign-in.
    pub(crate) fn check_admin_setup(&mut self, cx: &mut Context<Self>) {
        let Some(CloudDialog::SignIn { origin, .. }) = &self.cloud.dialog else {
            return;
        };
        if self.admin.available && self.admin.session.is_none() {
            let target = AdminTarget::Setup {
                origin: origin.clone(),
            };
            self.enqueue_admin(target, Request::Status, Ticket::Probe, cx);
        }
    }

    /// Open the dialog for the active account, which must administer its server.
    pub(crate) fn open_admin_panel(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.cloud.active_scope.clone() else {
            return;
        };
        let Some(epoch) = self.admin_epoch(&scope) else {
            return;
        };
        if !self.cloud.is_server_admin(&scope) {
            return;
        }
        let target = AdminTarget::Account { scope, epoch };
        self.open_admin_session(target, AdminTab::Accounts, cx);
        self.reload_admin_users(cx);
        self.admin_read(Request::About, Read::About, cx);
        self.admin_read(Request::Limits, Read::Limits, cx);
    }

    fn open_admin_session(&mut self, target: AdminTarget, tab: AdminTab, cx: &mut Context<Self>) {
        self.state.quick_search.close();
        self.state.peek_view.close();
        self.state.sidebar.dismiss_popups();
        self.admin.close();
        self.admin.opens += 1;
        self.admin.session = Some(AdminSession::new(target, self.admin.opens, tab));
        self.state.modal = Some(DesktopModal::Admin);
        cx.notify();
    }

    /// Show another page of the dialog, and read its data again when it has none. The page
    /// drops the form of the page before it.
    pub(crate) fn select_admin_tab(&mut self, tab: AdminTab, cx: &mut Context<Self>) {
        let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) else {
            return;
        };
        session.tab = tab;
        session.dialog = None;
        session.notice = None;
        session.issues.clear();
        session.group = None;
        session.new_draft([]);
        match tab {
            AdminTab::About if session.about.is_none() => self.read_admin_about(cx),
            AdminTab::Accounts if session.users.is_none() => self.reload_admin_users(cx),
            AdminTab::Settings if session.settings.is_some() => session.prefill_settings(None),
            AdminTab::Settings => self.read_admin_settings(None, cx),
            AdminTab::SigningKeys if session.keys.is_none() => self.read_signing_keys(cx),
            _ => {}
        }
        cx.notify();
    }

    /// Drop the dialog when its account or sign-in is no longer the active one, and the
    /// administrator flags of ended sign-ins.
    pub(crate) fn sync_admin(&mut self, cx: &mut Context<Self>) {
        let mut viewers = std::mem::take(&mut self.cloud.admin_viewers);
        viewers.retain(|scope, (epoch, _)| self.admin_epoch(scope) == Some(*epoch));
        self.cloud.admin_viewers = viewers;
        let open = self.state.modal == Some(DesktopModal::Admin);
        let keep = (self.admin.session.as_ref()).is_some_and(|session| match &session.target {
            AdminTarget::Account { scope, epoch } => {
                self.cloud.active_scope.as_ref() == Some(scope)
                    && self.cloud.admin_viewers.get(scope) == Some(&(*epoch, true))
                    && self.admin_epoch(scope) == Some(*epoch)
            }
            AdminTarget::Setup { .. } => true,
        });
        if !(keep && open) {
            if self.admin.session.is_some() {
                self.admin.close();
            }
            if open {
                self.state.modal = None;
            }
            return;
        }
        let Some((scope, AdminTab::Contributed(id))) = self.admin_scope().zip(self.admin_tab())
        else {
            return;
        };
        let page = self.admin.pages.iter().find(|page| page.id == id).cloned();
        let visible = page
            .as_ref()
            .is_some_and(|page| (page.visible.as_ref()).is_none_or(|visible| visible(&scope, cx)));
        match page.filter(|_| visible) {
            Some(page) if !self.admin.views.iter().any(|(known, _)| *known == id) => {
                let view = (page.build)(&scope, cx);
                self.admin.views.push((id, view));
            }
            Some(_) => {}
            None => {
                if let Some(session) = &mut self.admin.session {
                    session.tab = AdminTab::Accounts;
                }
            }
        }
    }

    /// The scope that the contributed pages of the open dialog get.
    pub(crate) fn admin_scope(&self) -> Option<AdminScope> {
        let session = self.admin.session.as_ref()?;
        let scope = session.scope()?;
        Some(AdminScope {
            origin: scope.origin.clone(),
            account: scope.clone(),
            deployment: session.about.as_ref().and_then(|about| about.deployment),
        })
    }

    fn admin_tab(&self) -> Option<AdminTab> {
        self.admin.session.as_ref().map(|session| session.tab)
    }

    /// Read again the account page that the dialog shows. Only the answer of the last read
    /// shows.
    pub(crate) fn reload_admin_users(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.admin.session else {
            return;
        };
        session.users_read += 1;
        session.users_error = None;
        let keyword = Some(session.keyword.as_str());
        let query = UserQuery::new(keyword, false, session.offset, USER_PAGE_SIZE);
        let read = Read::Users {
            read: session.users_read,
            all: session.keyword.trim().is_empty(),
        };
        self.admin_read(Request::Users(query), read, cx);
    }

    pub(crate) fn read_admin_about(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.admin.session {
            session.about_error = None;
            self.admin_read(Request::About, Read::About, cx);
        }
    }

    /// Read the settings and the mail delivery counts again.
    pub(crate) fn read_admin_settings(
        &mut self,
        saved_group: Option<SettingsGroup>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = &mut self.admin.session {
            session.settings_read += 1;
            let read = session.settings_read;
            session.settings_error = None;
            session.settings_read_revs = session.field_rev.clone();
            session.settings_read_saved_group = saved_group;
            self.admin_read(Request::Settings, Read::Settings(read), cx);
            self.admin_read(Request::MailDelivery, Read::MailDelivery, cx);
        }
    }

    pub(crate) fn read_signing_keys(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.admin.session {
            session.keys_error = None;
            self.admin_read(Request::Keys, Read::Keys, cx);
        }
    }

    /// Search the accounts for `keyword` from the first page.
    pub(crate) fn search_admin_users(&mut self, keyword: String, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.admin.session {
            session.keyword = keyword;
            session.offset = 0;
            session.selected = None;
        }
        self.reload_admin_users(cx);
    }

    /// Show the account page that starts after `offset` accounts.
    pub(crate) fn page_admin_users(&mut self, offset: u32, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.admin.session {
            session.offset = offset;
            session.selected = None;
        }
        self.reload_admin_users(cx);
    }

    fn admin_read(&mut self, request: Request, read: Read, cx: &mut Context<Self>) {
        if let Some(session) = &self.admin.session {
            let (target, ticket) = (session.target.clone(), Ticket::Read(session.open, read));
            self.enqueue_admin(target, request, ticket, cx);
        }
    }

    /// Start a change of the open dialog. A change waits until the one before it answered.
    pub(crate) fn admin_write(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some(session) = self.admin.session.as_mut().filter(|session| !session.busy) else {
            return;
        };
        session.request += 1;
        session.busy = true;
        session.notice = None;
        let (target, ticket) = (
            session.target.clone(),
            Ticket::Write(session.open, session.request),
        );
        self.enqueue_admin(target, request, ticket, cx);
    }

    fn enqueue_admin(
        &mut self,
        target: AdminTarget,
        request: Request,
        ticket: Ticket,
        cx: &mut Context<Self>,
    ) {
        let queued = Queued {
            target,
            request,
            ticket,
        };
        self.admin.queue.push_back(queued);
        self.pump_admin(cx);
        cx.notify();
    }

    fn pump_admin(&mut self, cx: &mut Context<Self>) {
        if self.admin.running {
            return;
        }
        let Some(mut ports) = self.admin.ports.take() else {
            return;
        };
        let Some(Queued {
            target,
            request,
            ticket,
        }) = self.admin.queue.pop_front()
        else {
            self.admin.ports = Some(ports);
            return;
        };
        self.admin.running = true;
        cx.spawn(async move |shell, cx| {
            let result = perform(&mut ports, &target, request).await;
            let _ = shell.update(cx, |this, cx| {
                this.admin.ports = Some(ports);
                this.admin.running = false;
                this.finish_admin(target, ticket, result, cx);
                this.pump_admin(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_admin(
        &mut self,
        target: AdminTarget,
        ticket: Ticket,
        result: AdminResult<Reply>,
        cx: &mut Context<Self>,
    ) {
        match (&target, ticket) {
            (AdminTarget::Account { scope, epoch }, Ticket::Viewer) => {
                if self.admin_epoch(scope) != Some(*epoch) {
                    return;
                }
                let admin = match result {
                    Ok(Reply::Viewer(admin)) => admin,
                    Err(AdminError::Forbidden) => false,
                    Err(AdminError::SessionExpired) => {
                        let error = RemoteError::SessionExpired;
                        return self.cloud_remote_error(scope.clone(), None, error, cx);
                    }
                    _ => return,
                };
                (self.cloud.admin_viewers).insert(scope.clone(), (*epoch, admin));
            }
            (AdminTarget::Setup { origin }, Ticket::Probe) => {
                if let Ok(Reply::Status(status)) = result {
                    self.open_setup_if_needed(origin, &status, cx);
                }
            }
            (_, Ticket::Read(open, read)) => self.finish_read(&target, open, read, result, cx),
            (_, Ticket::Write(open, number)) => {
                self.finish_write(&target, (open, number), result, cx)
            }
            _ => {}
        }
    }

    fn open_setup_if_needed(
        &mut self,
        origin: &CanonicalOrigin,
        status: &ServerSetupStatus,
        cx: &mut Context<Self>,
    ) {
        let same_dialog = matches!(&self.cloud.dialog, Some(CloudDialog::SignIn { origin: shown, .. }) if shown == origin);
        if status.needs_setup() && same_dialog && self.admin.session.is_none() {
            self.leave_cloud_dialog(cx);
            let target = AdminTarget::Setup {
                origin: origin.clone(),
            };
            self.open_admin_session(target, AdminTab::Setup, cx);
        }
    }

    /// The session of the opening `open` of `target`, while it shows.
    fn admin_session(&mut self, target: &AdminTarget, open: u64) -> Option<&mut AdminSession> {
        (self.admin.session.as_mut())
            .filter(|session| &session.target == target && session.open == open)
    }

    pub(super) fn finish_read(
        &mut self,
        target: &AdminTarget,
        open: u64,
        read: Read,
        result: AdminResult<Reply>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.admin_session(target, open) else {
            return;
        };
        let reply = match result {
            Ok(reply) => reply,
            Err(error @ (AdminError::Forbidden | AdminError::SessionExpired)) => {
                return self.end_admin_session(target, error, cx);
            }
            // A server that does not tell its password lengths gets the defaults.
            Err(_) if read == Read::Limits => {
                session.limits = Some(DEFAULT_PASSWORD_LIMITS);
                return;
            }
            Err(error) => {
                match read {
                    Read::Users { read, .. } if read == session.users_read => {
                        session.users_error = Some(error);
                    }
                    Read::About => session.about_error = Some(error),
                    Read::Settings(read) if read == session.settings_read => {
                        session.settings_error = Some(error);
                        session.settings_read_saved_group = None;
                    }
                    Read::Keys => session.keys_error = Some(error),
                    // A server that does not tell the counts shows none, and no error.
                    Read::MailDelivery if error != AdminError::Unsupported => {
                        session.mail_delivery_error = Some(error);
                    }
                    _ => {}
                }
                return;
            }
        };
        match (read, reply) {
            (Read::Users { read, all }, Reply::Users(page)) => {
                // A list without a keyword counts the seats, also when a search came after it.
                if all {
                    session.used_seats = Some(page.total_count);
                    session.seat_limit = page.seat_limit;
                }
                if read != session.users_read {
                    return;
                }
                session.seat_limit = page.seat_limit;
                // A change emptied the last page: show the page that is last now.
                if page.users.is_empty() && session.offset > 0 && page.total_count > 0 {
                    let last = (page.total_count - 1) / USER_PAGE_SIZE * USER_PAGE_SIZE;
                    session.offset = last.min(session.offset - 1);
                    return self.reload_admin_users(cx);
                }
                if (session.selected.as_ref())
                    .is_some_and(|id| !page.users.iter().any(|user| &user.id == id))
                {
                    session.selected = None;
                }
                session.users = Some(page);
            }
            (Read::Seats, Reply::Users(page)) => {
                session.used_seats = Some(page.total_count);
                session.seat_limit = page.seat_limit;
            }
            (Read::About, Reply::About(about)) => session.about = Some(about),
            (Read::Limits, Reply::Limits(limits)) => session.limits = Some(limits),
            (Read::Settings(read), Reply::Settings(settings)) => {
                if read != session.settings_read {
                    return;
                }
                session.limits = Some(settings.access.password_requirements);
                let before = session.settings.replace(settings);
                session.prefill_settings(before.as_ref());
                session.settings_read_saved_group = None;
            }
            (Read::MailDelivery, Reply::MailDelivery(counts)) => {
                session.mail_delivery = Some(counts);
                session.mail_delivery_error = None;
            }
            (Read::Keys, Reply::Keys(keys)) => session.keys = Some(keys),
            _ => {}
        }
    }

    fn finish_write(
        &mut self,
        target: &AdminTarget,
        (open, number): (u64, u64),
        result: AdminResult<Reply>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.admin_session(target, open) else {
            return;
        };
        let latest = number == session.request;
        if latest {
            session.busy = false;
        }
        // A save drops the secrets of its group, whatever the answer.
        let mut saved_group = None;
        if let Some((applying_number, group)) = session.applying
            && applying_number == number
        {
            session.applying = None;
            session.drop_group_secrets(group);
            saved_group = Some(group);
        }
        let reply = match result {
            Ok(reply) => reply,
            Err(error @ (AdminError::Forbidden | AdminError::SessionExpired)) => {
                return self.end_admin_session(target, error, cx);
            }
            Err(error) => {
                if latest {
                    if let AdminError::ValidationFailed(issues) = &error {
                        session.issues = issues.clone();
                    }
                    // A key that changed since the read: show the keys of the server now.
                    let stale_keys = matches!(error, AdminError::Conflict(_))
                        && session.tab == AdminTab::SigningKeys;
                    session.notice = Some(AdminNotice::Failed(error));
                    if stale_keys {
                        session.dialog = None;
                        self.read_signing_keys(cx);
                    }
                }
                return;
            }
        };
        let mut reread_settings = None;
        let reload = match reply {
            Reply::Done => {
                if latest {
                    session.notice = Some(AdminNotice::Saved);
                    session.dialog = None;
                    session.new_draft([]);
                }
                true
            }
            Reply::Link(link) => {
                if latest {
                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                    session.notice = Some(AdminNotice::LinkCopied);
                }
                false
            }
            Reply::Imported(outcomes) => {
                if let Some(AdminDialog::Import {
                    outcomes: shown, ..
                }) = &mut session.dialog
                {
                    *shown = Some(outcomes);
                }
                true
            }
            Reply::Created(email) => {
                session.created = Some(email);
                session.new_draft([]);
                false
            }
            Reply::Checked(issues) if latest => {
                session.notice = Some(if issues.is_empty() {
                    AdminNotice::Checked
                } else {
                    AdminNotice::Invalid
                });
                session.issues = issues;
                false
            }
            Reply::Applied(outcome) if latest => {
                let notice = match outcome {
                    ConfigOutcome::Invalid(issues) => {
                        session.issues = issues;
                        AdminNotice::Invalid
                    }
                    ConfigOutcome::Saved => AdminNotice::Saved,
                    ConfigOutcome::HotApplied => AdminNotice::HotApplied,
                    ConfigOutcome::RestartRequired => AdminNotice::RestartRequired,
                };
                reread_settings = (notice != AdminNotice::Invalid)
                    .then_some(saved_group)
                    .flatten();
                session.notice = Some(notice);
                false
            }
            Reply::MailSent if latest => {
                session.notice = Some(AdminNotice::MailSent);
                false
            }
            Reply::Keys(keys) => {
                session.keys = Some(keys);
                if latest {
                    session.notice = Some(AdminNotice::Saved);
                    session.dialog = None;
                }
                false
            }
            _ => false,
        };
        if reload {
            let all = session.keyword.trim().is_empty();
            self.reload_admin_users(cx);
            if !all {
                self.admin_read(Request::Seats, Read::Seats, cx);
            }
        }
        if let Some(group) = reread_settings {
            self.read_admin_settings(Some(group), cx);
        }
    }

    /// Close the dialog after the server refused the session of its account. A refused
    /// administrator flag hides the entry, and an expired session asks for a new sign-in. The
    /// account stays signed in.
    fn end_admin_session(
        &mut self,
        target: &AdminTarget,
        error: AdminError,
        cx: &mut Context<Self>,
    ) {
        self.admin.close();
        if self.state.modal == Some(DesktopModal::Admin) {
            self.state.modal = None;
        }
        let AdminTarget::Account { scope, epoch } = target else {
            return;
        };
        if error == AdminError::Forbidden {
            (self.cloud.admin_viewers).insert(scope.clone(), (*epoch, false));
        } else {
            self.cloud.admin_viewers.remove(scope);
            self.cloud_remote_error(scope.clone(), None, RemoteError::SessionExpired, cx);
        }
    }

    /// Leave the finished setup and sign in with the new administrator.
    pub(crate) fn sign_in_after_admin_setup(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.admin.session else {
            return;
        };
        let (AdminTarget::Setup { origin }, Some(email)) = (&session.target, &session.created)
        else {
            return;
        };
        let (origin, email) = (origin.clone(), email.clone());
        self.admin.close();
        self.state.modal = None;
        self.open_cloud_sign_in(Some(origin), None, email, cx);
    }
}
