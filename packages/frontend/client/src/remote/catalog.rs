use affine_store::AccountScope;

use super::RemoteFuture;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteWorkspace {
    pub id: String,
    pub name: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountProfile {
    pub id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quota {
    pub storage_used_bytes: u64,
    pub storage_limit_bytes: Option<u64>,
}

pub trait CatalogPort {
    fn list_workspaces<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>>;

    /// Fetch the raw Yjs V1 root-document snapshot of `workspace_id` so the client can read its
    /// workspace display name without opening a full sync replica. Returns `Ok(None)` when the
    /// server has no root snapshot yet or the host does not support static snapshot reads.
    fn workspace_root_snapshot<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<Vec<u8>>> {
        Box::pin(async { Ok(None) })
    }

    fn create_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace>;

    fn delete_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()>;

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile>;

    fn quota<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Quota>;
}
