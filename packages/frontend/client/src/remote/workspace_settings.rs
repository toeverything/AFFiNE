//! Workspace settings: the quota and the sharing switches of a cloud workspace.

use affine_store::AccountScope;

use super::RemoteFuture;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceQuota {
    /// The plan name that the server shows.
    pub plan: String,
    pub blob_limit_bytes: u64,
    pub storage_limit_bytes: u64,
    pub storage_used_bytes: u64,
    pub history_period_seconds: u64,
    pub member_limit: u32,
    pub member_count: u32,
    pub overcapacity_member_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceSharing {
    /// Members can share documents of the workspace.
    pub sharing_enabled: bool,
    /// Shared links show a preview of the document.
    pub url_preview_enabled: bool,
}

/// A change to some of the sharing switches. A `None` field keeps its value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceSharingPatch {
    pub sharing_enabled: Option<bool>,
    pub url_preview_enabled: Option<bool>,
}

pub trait WorkspaceSettingsPort {
    fn workspace_quota<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceQuota>;

    fn workspace_sharing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceSharing>;

    /// Returns the switches after the change. Only an account that may change the
    /// workspace settings can call it.
    fn update_workspace_sharing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        patch: WorkspaceSharingPatch,
    ) -> RemoteFuture<'a, WorkspaceSharing>;
}
