use thiserror::Error;

use crate::remote::{OAuthProvider, RemoteError};

/// A field of an administration form that a check refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AdminField {
    Email,
    Password,
    Name,
    ServerName,
    ExternalUrl,
    Hosts,
    AllowSignup,
    AllowSignupForOauth,
    RequireEmailDomainVerification,
    PasswordRequirements,
    SmtpName,
    SmtpHost,
    SmtpPort,
    SmtpUsername,
    SmtpPassword,
    SmtpSender,
    SmtpIgnoreTls,
    StorageBucket,
    StoragePath,
    StorageRegion,
    StorageAccountId,
    ObjectStorage,
    OAuthProvider(OAuthProvider),
}

/// Why a field was refused. The client words its own reasons; a server reason is the text of
/// the server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IssueReason {
    /// A required value is empty.
    Required,
    /// The password lengths are outside `1..=100`.
    PasswordLengthRange,
    /// The minimum password length is not below the maximum.
    PasswordMinNotBelowMax,
    /// The port is 0.
    ZeroPort,
    /// An OIDC provider has no issuer.
    MissingOidcIssuer,
    /// A provider other than OIDC has an issuer.
    IssuerOnlyForOidc,
    /// A provider other than Apple has an Apple signing key.
    AppleKeyOnlyForApple,
    /// An Apple provider has neither a client secret nor a complete signing key.
    MissingAppleSecret,
    /// The server refused the value with this text.
    Server(String),
}

/// One refused field and the reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidationIssue {
    pub field: AdminField,
    pub reason: IssueReason,
}

/// A failed administration call.
///
/// Only `Forbidden` and `SessionExpired` concern the account of the caller. Every other variant
/// refuses one call and leaves the administration rights of the caller as they are.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum AdminError {
    #[error("the account does not administer this server")]
    Forbidden,
    #[error("session expired")]
    SessionExpired,
    #[error("the server already has its first account")]
    AlreadyInitialized,
    #[error("the user does not exist")]
    UserNotFound,
    #[error("another account uses this email address")]
    EmailAlreadyUsed,
    #[error("the email address is not valid")]
    InvalidEmail,
    #[error("the password does not meet the password requirements")]
    InvalidPassword,
    #[error("the server refused the change")]
    ValidationFailed(Vec<ValidationIssue>),
    #[error("the server must keep at least one administrator")]
    LastAdminProtected,
    #[error("an administrator cannot suspend, ban, delete, or demote their own account")]
    SelfDemotionForbidden,
    #[error("the account owns a team workspace; transfer or delete it first")]
    OwnsTeamWorkspace,
    #[error("the server has no free seat")]
    SeatLimitReached,
    #[error("a quota of the server is exceeded")]
    QuotaExceeded,
    #[error("the server state changed since it was read: {0}")]
    Conflict(String),
    #[error("the server has no mail server")]
    MailerNotConfigured,
    #[error("the mail server did not accept the test email")]
    MailDeliveryFailed,
    #[error("the server does not support this operation")]
    Unsupported,
    #[error("remote service rate limit reached")]
    RateLimited { retry_after_ms: Option<u64> },
    #[error("network temporarily unavailable")]
    TransientNetwork,
    #[error("the server version is not supported")]
    UnsupportedServerVersion,
    #[error("invalid remote protocol response: {0}")]
    Protocol(String),
}

impl From<RemoteError> for AdminError {
    /// Map a failure of the shared transport. A revoked permission or a deleted account is a
    /// refusal of this call, never a change of the access of the caller.
    fn from(error: RemoteError) -> Self {
        match error {
            RemoteError::TransientNetwork => Self::TransientNetwork,
            RemoteError::RateLimited { retry_after_ms } => Self::RateLimited { retry_after_ms },
            RemoteError::SessionExpired => Self::SessionExpired,
            RemoteError::PermissionRevoked | RemoteError::AccountDeleted => Self::Forbidden,
            RemoteError::OwnsTeamWorkspace => Self::OwnsTeamWorkspace,
            RemoteError::SeatLimitExceeded => Self::SeatLimitReached,
            RemoteError::QuotaExceeded => Self::QuotaExceeded,
            RemoteError::UnsupportedServerVersion => Self::UnsupportedServerVersion,
            RemoteError::Protocol(message) => Self::Protocol(message),
            error @ (RemoteError::ReadOnly
            | RemoteError::OwnerCannotLeave
            | RemoteError::InvalidOrExpiredInvite
            | RemoteError::InviteAccountMismatch
            | RemoteError::AlreadyMember) => Self::Protocol(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_failures_never_become_account_access_changes() {
        for (remote, admin) in [
            (RemoteError::PermissionRevoked, AdminError::Forbidden),
            (RemoteError::AccountDeleted, AdminError::Forbidden),
            (
                RemoteError::OwnsTeamWorkspace,
                AdminError::OwnsTeamWorkspace,
            ),
            (RemoteError::SessionExpired, AdminError::SessionExpired),
            (RemoteError::SeatLimitExceeded, AdminError::SeatLimitReached),
            (RemoteError::QuotaExceeded, AdminError::QuotaExceeded),
            (RemoteError::TransientNetwork, AdminError::TransientNetwork),
            (
                RemoteError::RateLimited {
                    retry_after_ms: Some(5),
                },
                AdminError::RateLimited {
                    retry_after_ms: Some(5),
                },
            ),
        ] {
            assert_eq!(AdminError::from(remote.clone()), admin, "{remote:?}");
        }
        assert!(matches!(
            AdminError::from(RemoteError::ReadOnly),
            AdminError::Protocol(_)
        ));
    }
}
