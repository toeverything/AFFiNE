//! Server administration ports for a self-hosted server.
//!
//! The types here hold no wire syntax. A protocol adapter maps each call to the protocol of the
//! server and drops every server setting that is not in the typed allowlist of `settings`.

mod accounts;
mod error;
mod import;
mod server;
mod settings;

use std::{future::Future, pin::Pin};

use affine_store::{AccountScope, CanonicalOrigin};

pub use accounts::{
    AdminUser, ImportOutcome, MAX_USER_PAGE_SIZE, NewUser, PasswordLimits, UserPage, UserPatch,
    UserQuery,
};
pub use error::{AdminError, AdminField, IssueReason, ValidationIssue};
pub use import::{ImportIssue, ImportRow, is_plausible_email, parse_user_import_csv};
pub use server::{
    AdminViewer, InitialAdmin, InitialAdminCreated, ServerAbout, ServerLicense, ServerRelease,
    ServerSetupStatus,
};
pub use settings::{
    AccessPasswordConfig, AccessPasswordPatch, AdminSettings, AppleOAuthKey, ConfigOutcome,
    ConfigSource, InfraSummary, MailDeliverySummary, MailerConfig, MailerPatch, MailerSettings,
    OAuthProviderChange, OAuthProviderConfig, OAuthProviderSummary, ObjectStorageConfig,
    ObjectStorageSummary, OidcSettings, R2Jurisdiction, ServerBasicsConfig, ServerBasicsPatch,
    SettingsChange, SigningKey, SigningKeySource, SigningKeyStatus, SigningKeysSummary,
};

pub type AdminResult<T> = Result<T, AdminError>;
pub type AdminFuture<'a, T> = Pin<Box<dyn Future<Output = AdminResult<T>> + 'a>>;

/// Setup of a server before its first account exists. It carries no account credentials.
pub trait AdminSetupPort {
    /// Read the version, the deployment, and whether the server has its first account.
    fn server_status<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> AdminFuture<'a, ServerSetupStatus>;

    /// Create the first administrator. The server refuses once it has an account
    /// (`AdminError::AlreadyInitialized`). A server without a setup step fails with
    /// `AdminError::Unsupported`. The server signs no account in through this call.
    fn create_initial_admin<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        admin: &'a InitialAdmin,
    ) -> AdminFuture<'a, InitialAdminCreated>;
}

/// Administration of a server with the credentials of one administrator account.
///
/// No call ends the session of `scope`: a refusal is `AdminError::Forbidden`, and only an
/// expired credential is `AdminError::SessionExpired`. A call that would suspend, ban, delete,
/// or demote the account of `scope` fails with `AdminError::SelfDemotionForbidden` before any
/// request.
pub trait AdminPort {
    /// Whether the account of `scope` administers its server.
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer>;

    fn list_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a UserQuery,
    ) -> AdminFuture<'a, UserPage>;

    fn user_by_email<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        email: &'a str,
    ) -> AdminFuture<'a, Option<AdminUser>>;

    /// Create an account and return its user ID.
    fn create_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user: &'a NewUser,
    ) -> AdminFuture<'a, String>;

    fn update_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
        patch: &'a UserPatch,
    ) -> AdminFuture<'a, ()>;

    /// Stop the sign-in of an account and keep its ID and its data, so that `restore_user`
    /// undoes it. A server without a reversible suspension fails with
    /// `AdminError::Unsupported`.
    fn suspend_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()>;

    /// Let a suspended or banned account sign in again.
    fn restore_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()>;

    /// Ban an account. This is destructive: the server deletes the personal workspaces of the
    /// account, and a later `restore_user` does not bring them back.
    fn ban_user<'a>(&'a mut self, scope: &'a AccountScope, user_id: &'a str)
    -> AdminFuture<'a, ()>;

    /// Delete an account and its data for good.
    fn delete_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()>;

    /// Create the accounts of `users`. Each row has its own outcome.
    fn import_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        users: &'a [NewUser],
    ) -> AdminFuture<'a, Vec<ImportOutcome>>;

    /// Make a one-time link that lets the account set a new password.
    fn password_reset_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, String>;

    fn set_admin<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
        admin: bool,
    ) -> AdminFuture<'a, ()>;

    fn settings<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminSettings>;

    /// Check a change without saving it. An empty list means the server accepts it.
    fn validate_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>>;

    /// Check a change and save it when the server accepts it. A change without settings sends
    /// nothing and is `ConfigOutcome::Saved`.
    fn apply_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome>;

    /// Send a test email through `mailer` to the account of `scope`. A refusal of the mail
    /// server is `AdminError::MailDeliveryFailed`. Whether a missing password falls back to the
    /// stored one depends on the server; `0.27` servers do not fall back.
    fn send_test_email<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mailer: &'a MailerConfig,
    ) -> AdminFuture<'a, ()>;

    /// The mail delivery counts of the last 24 hours.
    fn mail_delivery_summary<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary>;

    fn signing_keys<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> AdminFuture<'a, SigningKeysSummary>;

    /// Retire the active session signing key and make a new one. The server refuses when
    /// `expected_active_key_id` is no longer the active key.
    fn rotate_signing_key<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_active_key_id: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary>;

    /// Delete a retired signing key whose `SigningKey::can_delete` is set.
    fn delete_signing_key<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        key_id: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary>;

    fn about<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, ServerAbout>;
}
