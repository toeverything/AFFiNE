//! Device-neutral ports for remote AFFiNE services.

mod blob;
mod catalog;
mod document;
mod probe;
mod session;

use std::{future::Future, pin::Pin};

use thiserror::Error;

pub use blob::{AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind};
pub use catalog::{AccountProfile, CatalogPort, Quota, RemoteWorkspace};
pub use document::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate};
pub use probe::{
    MIN_SUPPORTED_SERVER_VERSION, ServerProbe, ServerProbePort, ensure_supported_server_version,
    is_supported_server_version,
};
pub use session::{
    CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
    RefreshCredential, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
};

pub type RemoteResult<T> = Result<T, RemoteError>;
pub type RemoteFuture<'a, T> = Pin<Box<dyn Future<Output = RemoteResult<T>> + 'a>>;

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
