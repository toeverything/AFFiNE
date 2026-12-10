//! The server administration ports of the `cloud-collab` fixture: a self-hosted server with
//! ten seats, five accounts, a newer release, and a server-wide license. `setup` makes the
//! server report that it has no account yet, for the `Setup` page.

use std::{cell::Cell, rc::Rc};

use affine_client::{
    admin::{
        AdminError, AdminFuture, AdminPort, AdminSettings, AdminSetupPort, AdminUser, AdminViewer,
        ConfigOutcome, ImportOutcome, InitialAdmin, InitialAdminCreated, MailDeliverySummary,
        MailerConfig, NewUser, ServerAbout, ServerLicense, ServerRelease, ServerSetupStatus,
        SettingsChange, SigningKeysSummary, UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    remote::ServerDeployment,
};
use affine_store::{AccountScope, CanonicalOrigin};

#[derive(Clone, Default)]
pub(super) struct GalleryAdmin {
    pub(super) setup: Rc<Cell<bool>>,
}

const ACCOUNTS: [(&str, &str, &str, bool, bool, bool); 5] = [
    ("lin", "Lin Chen", "lin@example.com", true, false, true),
    ("ada", "Ada Park", "ada@example.com", false, false, true),
    ("max", "Max Weber", "max@example.com", true, false, true),
    ("kai", "Kai Tanaka", "kai@example.com", false, true, true),
    ("noa", "Noa Levi", "noa@example.com", false, false, false),
];

fn ready<'a, T: 'a>(result: Result<T, AdminError>) -> AdminFuture<'a, T> {
    Box::pin(std::future::ready(result))
}

impl AdminSetupPort for GalleryAdmin {
    fn server_status<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
    ) -> AdminFuture<'a, ServerSetupStatus> {
        ready(Ok(ServerSetupStatus {
            version: "0.27.6".into(),
            initialized: !self.setup.get(),
            deployment: Some(ServerDeployment::Selfhosted),
        }))
    }

    fn create_initial_admin<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        admin: &'a InitialAdmin,
    ) -> AdminFuture<'a, InitialAdminCreated> {
        ready(Ok(InitialAdminCreated {
            user_id: "first".into(),
            email: admin.email.clone(),
        }))
    }
}

impl AdminPort for GalleryAdmin {
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer> {
        ready(Ok(AdminViewer {
            user_id: scope.user_id.clone(),
            is_admin: true,
        }))
    }
    fn list_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a UserQuery,
    ) -> AdminFuture<'a, UserPage> {
        let users = ACCOUNTS
            .iter()
            .map(
                |&(id, name, email, is_admin, disabled, email_verified)| AdminUser {
                    id: id.into(),
                    name: name.into(),
                    email: email.into(),
                    email_verified,
                    has_password: Some(true),
                    avatar_url: None,
                    disabled,
                    is_admin,
                },
            )
            .collect();
        ready(Ok(UserPage {
            users,
            total_count: ACCOUNTS.len() as u32,
            seat_limit: Some(10),
        }))
    }
    fn user_by_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, Option<AdminUser>> {
        ready(Ok(None))
    }
    fn create_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a NewUser,
    ) -> AdminFuture<'a, String> {
        ready(Ok("new".into()))
    }
    fn update_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a UserPatch,
    ) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn suspend_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::Unsupported))
    }
    fn restore_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn ban_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn delete_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::OwnsTeamWorkspace))
    }
    fn import_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a [NewUser],
    ) -> AdminFuture<'a, Vec<ImportOutcome>> {
        ready(Ok(Vec::new()))
    }
    fn password_reset_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, String> {
        ready(Ok("https://app.affine.pro/auth/reset".into()))
    }
    fn set_admin<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: bool,
    ) -> AdminFuture<'a, ()> {
        ready(Ok(()))
    }
    fn settings<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, AdminSettings> {
        ready(Err(AdminError::Unsupported))
    }
    fn validate_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>> {
        ready(Ok(Vec::new()))
    }
    fn apply_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome> {
        ready(Ok(ConfigOutcome::Saved))
    }
    fn send_test_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MailerConfig,
    ) -> AdminFuture<'a, ()> {
        ready(Err(AdminError::MailerNotConfigured))
    }
    fn mail_delivery_summary<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary> {
        ready(Err(AdminError::Unsupported))
    }
    fn signing_keys<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Ok(SigningKeysSummary { keys: Vec::new() }))
    }
    fn rotate_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Err(AdminError::Unsupported))
    }
    fn delete_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        ready(Err(AdminError::Unsupported))
    }
    fn about<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, ServerAbout> {
        ready(Ok(ServerAbout {
            server_version: "0.27.6".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: Some(ServerRelease {
                version: "0.28.0".into(),
                url: "https://github.com/toeverything/AFFiNE/releases".into(),
                changelog: String::new(),
                published_at_ms: None,
            }),
            license: Some(ServerLicense {
                seat_limit: Some(10),
                expires_at_ms: Some(1_814_400_000_000),
            }),
        }))
    }
}
