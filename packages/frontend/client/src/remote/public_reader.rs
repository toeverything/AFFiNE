use super::{PublicDocAddress, PublicDocViewMode, RemoteFuture};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicDocHead {
    pub mode: PublicDocViewMode,
    pub etag: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicDocBundle {
    pub address: PublicDocAddress,
    pub mode: PublicDocViewMode,
    pub doc_update_v1: Vec<u8>,
    pub public_root_update_v1: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicDocBlob {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
}

/// Read published content without account credentials, including ambient cookies.
pub trait PublicDocReader {
    fn head_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead>;

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle>;

    fn fetch_public_blob<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob>;
}
