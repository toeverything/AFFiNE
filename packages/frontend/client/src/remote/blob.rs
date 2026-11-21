use affine_store::{AccountScope, DocAddress};

use super::RemoteFuture;

/// A blob read is authorized by a document or one of its historical versions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthorizedBlobSource {
    Current(DocAddress),
    History {
        address: DocAddress,
        timestamp_ms: i64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobReceiptKind {
    Uploaded,
    Deleted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobReceipt {
    pub scope: AccountScope,
    pub workspace_id: String,
    pub key: String,
    pub kind: BlobReceiptKind,
}

pub trait BlobPort {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt>;

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>>;

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt>;
}

/// A blob that the server stores for a workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManagedBlob {
    pub key: String,
    pub mime: String,
    pub size_bytes: u64,
    pub created_at_ms: i64,
}

/// Blob management of the workspace storage settings. Only an account that may manage the
/// workspace blobs can call it.
pub trait BlobManagementPort {
    /// Lists every live blob of the workspace.
    fn list_workspace_blobs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>>;

    /// Deletes the blob for good, so that it no longer counts against the storage quota.
    fn purge_blob<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt>;
}
