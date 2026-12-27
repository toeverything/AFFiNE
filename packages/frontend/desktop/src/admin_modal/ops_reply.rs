//! Response handling and session teardown for the administration dialog.

use affine_client::{
    admin::{AdminError, AdminResult, ConfigOutcome, ServerSetupStatus},
    remote::RemoteError,
};
use affine_store::CanonicalOrigin;
use ui::{ClipboardItem, Context};

use super::{
    AdminDialog, AdminNotice, AdminSession, AdminTab, AdminTarget,
    ops::{DEFAULT_PASSWORD_LIMITS, Read, Reply, Request, Ticket, USER_PAGE_SIZE},
};
use crate::{DesktopModal, DesktopShellView, cloud::CloudDialog};

impl DesktopShellView {
    pub(super) fn finish_admin(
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
