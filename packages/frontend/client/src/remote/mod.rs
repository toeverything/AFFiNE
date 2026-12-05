//! Device-neutral ports for remote AFFiNE services.

mod blob;
mod catalog;
mod document;
mod error;
mod history;
mod members;
mod probe;
mod public_reader;
mod publication;
mod session;

use std::{future::Future, pin::Pin};

pub use blob::{AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind};
pub use catalog::{AccountProfile, CatalogPort, Quota, RemoteWorkspace};
pub use document::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate};
pub use error::RemoteError;
pub use history::{DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot};
pub use members::{
    InviteEntryStatus, InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken,
    MemberInviteStatus, MemberPage, MemberQuery, MemberUserId, WorkspaceCapabilities,
    WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
};
pub use probe::{
    MIN_SUPPORTED_SERVER_VERSION, ServerProbe, ServerProbePort, ensure_supported_server_version,
    is_supported_server_version,
};
pub use public_reader::{PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader};
pub use publication::{
    DocPublicationPort, DocShareState, PublicDocAddress, PublicDocSummary, PublicDocViewMode,
};
pub use session::{
    CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
    RefreshCredential, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
};

pub type RemoteResult<T> = Result<T, RemoteError>;
pub type RemoteFuture<'a, T> = Pin<Box<dyn Future<Output = RemoteResult<T>> + 'a>>;
