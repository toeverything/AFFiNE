use affine_store::AccountScope;

use super::RemoteFuture;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocHistoryEntry {
    pub timestamp_ms: i64,
    pub opaque_version_token: String,
    pub editor_name: Option<String>,
    pub editor_avatar_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocHistoryPage {
    pub entries: Vec<DocHistoryEntry>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocHistorySnapshot {
    pub timestamp_ms: i64,
    pub update_v1: Vec<u8>,
}

/// Read history and archive the current state before recovery.
/// Read historical attachments through [`super::AuthorizedBlobSource::History`].
pub trait DocHistoryPort {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage>;

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot>;

    /// Ask the server to archive the current state before recovery.
    /// In the document write critical section, the client checks the state vector
    /// and normalizes the DeleteSet before it commits the compensating delta
    /// from `y_octo::revert_update_v1`.
    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()>;
}
