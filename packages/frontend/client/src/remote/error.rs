use thiserror::Error;

use super::MIN_SUPPORTED_SERVER_VERSION;

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum RemoteError {
    #[error("network temporarily unavailable")]
    TransientNetwork,
    #[error("remote service rate limit reached")]
    RateLimited { retry_after_ms: Option<u64> },
    #[error("session expired")]
    SessionExpired,
    #[error("permission revoked")]
    PermissionRevoked,
    #[error("remote resource is read-only")]
    ReadOnly,
    #[error("account quota exceeded")]
    QuotaExceeded,
    #[error("workspace seat limit exceeded")]
    SeatLimitExceeded,
    #[error("the workspace owner must transfer ownership before leaving")]
    OwnerCannotLeave,
    #[error("the account owns a team workspace; transfer or delete it first")]
    OwnsTeamWorkspace,
    #[error("the invitation is invalid or has expired")]
    InvalidOrExpiredInvite,
    #[error("the invitation belongs to a different account")]
    InviteAccountMismatch,
    #[error("the user is already a workspace member")]
    AlreadyMember,
    #[error("account deleted")]
    AccountDeleted,
    #[error(
        "the server version is not supported; the server must run version {} or later",
        MIN_SUPPORTED_SERVER_VERSION
    )]
    UnsupportedServerVersion,
    #[error("invalid remote protocol response: {0}")]
    Protocol(String),
}
