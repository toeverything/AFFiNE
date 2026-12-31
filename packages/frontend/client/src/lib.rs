//! L3 device-neutral AFFiNE client domain core.
//!
//! Shared across Mobile, Desktop, and Web hosts with zero `ui::Window` or view dependencies.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate self as affine_client;
#[cfg(test)]
#[path = "../tests/support/document_peer.rs"]
mod test_peer;
#[cfg(test)]
#[path = "../tests/support/ports.rs"]
mod test_ports;

pub mod accessibility;
pub mod admin;
pub mod auth;
pub mod blob_ingest;
#[cfg(all(feature = "block-search", not(target_family = "wasm")))]
pub mod block_search;
pub mod bootstrap;
pub mod doc_backlinks;
pub mod doc_directory;
pub mod doc_sync;
pub mod domain;
pub mod draft_store;
pub mod enable_cloud;
pub mod history;
pub mod host;
mod ids;
pub mod links;
pub mod mention_members;
pub mod nav;
pub mod onboarding;
pub mod organize;
pub mod remote;
pub mod search;
pub mod server;
pub mod session;
mod session_ops;
#[cfg(feature = "cloud-sync")]
mod session_sync;
mod sort;
#[cfg(feature = "cloud-sync")]
pub mod space_sync;
#[cfg(not(target_family = "wasm"))]
pub mod sqlite_session;
#[cfg(all(feature = "cloud-sync", not(target_family = "wasm")))]
mod sqlite_sync_host;
#[cfg(all(feature = "cloud-sync", not(target_family = "wasm")))]
pub use sqlite_sync_host::SqliteSyncHost;

use thiserror::Error;

pub use accessibility::{
    AccessibilityAction, AccessibilityActionHandler, AccessibilityActionRequest,
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree, FirstFrameAccessibilityRoot, PlatformAccessibility,
};
pub use auth::{
    AccountAccess, AuthController, AuthCoordinator, AuthEffect, AuthError, AuthSessionState,
    CredentialVault, SignInFlow, SignInStep, SignOutChoice, SignOutGuard, VaultError,
};
pub use blob_ingest::{
    BlobUploadState, IngestedBlobRecord, InsertedMediaBlock, PickedMediaInput, PickedMediaKind,
    ingest_media_into_doc_session, prepare_ingested_blob,
};
pub use blocksuite_editor::{
    DirectoryError, DocQueryCancelToken, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
    EditorDocSummary, WorkspaceDocDirectory,
};
pub use bootstrap::{BootstrapDecision, WorkspaceBootstrapGate};
pub use doc_directory::{CreateIntentEntry, CreateIntentLedger, StoreBackedDocDirectory};
pub use doc_sync::{
    DocSyncCoordinator, DocSyncEntry, DocSyncPhase, INVALIDATION_COALESCE_WINDOW_MS,
};
pub use domain::{
    CollectionModel, DocModel, FavoriteItem, FolderNode, JournalEntry, TagModel, TrashItem,
    WorkspaceDomainService, WorkspaceModel,
};
pub use enable_cloud::{EnableCloud, EnableCloudPhase, SwitchCommit};
pub use history::{
    ArchivedHistoryRevert, HistoryArchiveRequest, HistoryBlockChange, HistoryBlockSummary,
    HistoryDiff, HistoryLineChange, HistoryPreviewSession, HistoryRevertBaseline,
    HistoryRevertError, PreparedHistoryRevert, prepare_revert,
};
pub use host::{BuildChannel, HostBridge, HostKind, MemoryHostBridge, PlatformKind, WsHandle};
pub use ids::random_uuid_v4;
pub use links::{BacklinkCompleteness, BacklinkItem, BacklinksResult, CloudBacklinkHit, LinkGraph};
pub use nav::{
    BreadcrumbAction, BreadcrumbCrumb, BreadcrumbDerivation, ContextState, DirectKind,
    DocMetaSnapshot, LocationChoice, LocationOption, LocationRef, NAV_HISTORY_CAPACITY, NavEntry,
    NavHistory, NavTarget, Origin, Scope, TrailEntry, WEB_HISTORY_STATE_SCHEMA_VERSION,
    WorkspaceBreadcrumbSnapshot,
};
pub use organize::{
    FolderForest, FolderForestCache, FolderForestState, FolderPlacement, FolderSegment,
    MAX_FOLDER_DEPTH,
};
pub use remote::{
    DocHistoryPort, DocPublicationPort, OAuthProvider, PublicDocReader, WorkspaceMembersPort,
};
pub use search::{SearchDocument, SearchHit, SearchWeights, WeightedSearchEngine};
pub use server::{
    DEFAULT_CLOUD_SERVER_ID, ServerEntry, ServerRegistry, official_cloud_base_url,
    validate_server_endpoint,
};
pub use session::{WorkspaceSession, WorkspaceSyncStatus};
pub use session_ops::{DEFAULT_MAX_OPEN_DOCS, DocInstanceGen, EvictedOpenDocs};
pub use sort::{collect_btree_map, sort_slice, sort_slice_by};
#[cfg(feature = "cloud-sync")]
pub use space_sync::WorkspaceSyncProgress;
#[cfg(not(target_family = "wasm"))]
pub use sqlite_session::{LiveDocLease, LiveDocReader, SqliteWorkspaceStore, StoredDocRead};

/// Unified error type for the L3 client domain crate.
#[derive(Debug, Error, Eq, PartialEq)]
pub enum ClientError {
    #[error("cloud sync requires a document peer")]
    MissingDocumentPeer,

    #[error("sync endpoint does not match the workspace account origin")]
    SyncOriginMismatch,

    #[error("adding cross-origin self-hosted servers is forbidden on Web hosts")]
    SelfHostedForbiddenOnWeb,

    #[error("built-in official cloud server cannot be removed")]
    CannotRemoveBuiltInServer,

    #[error("server with ID `{0}` already exists")]
    DuplicateServerId(String),

    #[error("server with base URL `{0}` already exists")]
    DuplicateServerUrl(String),

    #[error("server `{0}` not found")]
    ServerNotFound(String),

    #[error("invalid remote server ID `{0}`")]
    InvalidServerId(String),

    #[error("invalid server URL `{0}`")]
    InvalidServerUrl(String),

    #[error("server URL `{0}` must not contain a user name or password")]
    ServerCredentialsForbidden(String),

    #[error("server `{0}` must use HTTPS on this platform")]
    CleartextServerForbidden(String),

    #[error("document `{0}` not found")]
    DocNotFound(String),

    #[error("document `{0}` is loading from remote sync")]
    DocumentLoading(String),

    #[error("document `{0}` is not locally hydrated (no remote fetch initiated)")]
    DocNotHydrated(String),

    #[error("row `{0}` is tombstoned and cannot be revived")]
    RowTombstoned(String),

    #[error("operation requires a native host")]
    NativeHostRequired,

    #[error("invalid auth payload: {0}")]
    InvalidAuthPayload(String),

    #[error("host bridge error: {0}")]
    Host(String),

    #[error(transparent)]
    Remote(#[from] remote::RemoteError),

    #[error(transparent)]
    Auth(#[from] auth::AuthError),

    #[error("store error: {0}")]
    Store(String),

    /// The first part of a remote update applied, and the step budget ended before the rest.
    #[error("remote update is not complete: {0}")]
    UpdateUnfinished(String),

    #[error("serialization error: {0}")]
    Serialization(String),
}

impl From<affine_store::StoreError> for ClientError {
    fn from(value: affine_store::StoreError) -> Self {
        Self::Store(value.to_string())
    }
}

impl From<serde_json::Error> for ClientError {
    fn from(value: serde_json::Error) -> Self {
        Self::Serialization(value.to_string())
    }
}

pub type ClientResult<T> = Result<T, ClientError>;
