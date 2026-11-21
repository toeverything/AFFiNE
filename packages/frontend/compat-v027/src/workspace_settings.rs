use std::collections::HashSet;

use affine_client::remote::{
    BlobManagementPort, BlobReceipt, BlobReceiptKind, ManagedBlob, RemoteError, RemoteFuture,
    RemoteResult, WorkspaceQuota, WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
};
use affine_store::AccountScope;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{
    api_client::build_delete_blob_request,
    http::{CompatV027Adapter, RawHttpTransport, protocol, wire_error},
    members::parse_time_ms,
};

const QUOTA: &str = "query getWorkspaceQuota($id: String!) { workspace(id: $id) { quota { name blobLimit storageQuota usedStorageQuota historyPeriod memberLimit memberCount overcapacityMemberCount } } }";
const SHARING: &str = "query getWorkspaceSharing($id: String!) { workspace(id: $id) { enableSharing enableUrlPreview } }";
const UPDATE_SHARING: &str = "mutation updateWorkspaceSharing($input: UpdateWorkspaceInput!) { updateWorkspace(input: $input) { enableSharing enableUrlPreview } }";
/// The page size of the blob list. The server returns fewer blobs only on the last page.
pub const BLOB_PAGE: u32 = 1000;
/// The most pages that one blob list reads, so that a server that never ends the list
/// cannot hold the client.
pub const MAX_BLOB_PAGES: usize = 256;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSharing {
    enable_sharing: bool,
    enable_url_preview: bool,
}

impl From<WireSharing> for WorkspaceSharing {
    fn from(wire: WireSharing) -> Self {
        Self {
            sharing_enabled: wire.enable_sharing,
            url_preview_enabled: wire.enable_url_preview,
        }
    }
}

/// Read the object at `field`. The server returns no object for a workspace that the account
/// cannot read.
fn workspace_field<D: DeserializeOwned>(data: &mut Value, field: &str) -> RemoteResult<D> {
    let value = data
        .get_mut(field)
        .map(Value::take)
        .filter(|value| !value.is_null())
        .ok_or(RemoteError::PermissionRevoked)?;
    serde_json::from_value(value).map_err(|_| protocol("Invalid workspace fields"))
}

fn sharing_input(workspace_id: &str, patch: WorkspaceSharingPatch) -> Value {
    let mut input = Map::new();
    input.insert("id".into(), json!(workspace_id));
    for (field, value) in [
        ("enableSharing", patch.sharing_enabled),
        ("enableUrlPreview", patch.url_preview_enabled),
    ] {
        if let Some(value) = value {
            input.insert(field.into(), Value::Bool(value));
        }
    }
    Value::Object(input)
}

impl<T: RawHttpTransport> WorkspaceSettingsPort for CompatV027Adapter<T> {
    fn workspace_quota<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceQuota> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Workspace {
                quota: Quota,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Quota {
                name: String,
                blob_limit: u64,
                storage_quota: u64,
                used_storage_quota: u64,
                history_period: u64,
                member_limit: u32,
                member_count: u32,
                overcapacity_member_count: u32,
            }
            let mut data = self
                .scoped_graphql(
                    scope,
                    "getWorkspaceQuota",
                    QUOTA,
                    json!({ "id": workspace_id }),
                )
                .await?;
            let quota = workspace_field::<Workspace>(&mut data, "workspace")?.quota;
            Ok(WorkspaceQuota {
                plan: quota.name,
                blob_limit_bytes: quota.blob_limit,
                storage_limit_bytes: quota.storage_quota,
                storage_used_bytes: quota.used_storage_quota,
                history_period_seconds: quota.history_period,
                member_limit: quota.member_limit,
                member_count: quota.member_count,
                overcapacity_member_count: quota.overcapacity_member_count,
            })
        })
    }

    fn workspace_sharing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        Box::pin(async move {
            let variables = json!({ "id": workspace_id });
            let mut data = self
                .scoped_graphql(scope, "getWorkspaceSharing", SHARING, variables)
                .await?;
            Ok(workspace_field::<WireSharing>(&mut data, "workspace")?.into())
        })
    }

    fn update_workspace_sharing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        patch: WorkspaceSharingPatch,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        Box::pin(async move {
            let variables = json!({ "input": sharing_input(workspace_id, patch) });
            let mut data = self
                .scoped_graphql(scope, "updateWorkspaceSharing", UPDATE_SHARING, variables)
                .await?;
            Ok(workspace_field::<WireSharing>(&mut data, "updateWorkspace")?.into())
        })
    }
}

impl<T: RawHttpTransport> BlobManagementPort for CompatV027Adapter<T> {
    fn list_workspace_blobs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>> {
        Box::pin(async move {
            let mut blobs: Vec<ManagedBlob> = Vec::new();
            let mut keys = HashSet::new();
            for _ in 0..MAX_BLOB_PAGES {
                let after = blobs.last().map(|blob| blob.key.clone());
                let page = self
                    .list_blobs(scope, workspace_id, BLOB_PAGE, after.as_deref())
                    .await?;
                if page.len() > BLOB_PAGE as usize {
                    return Err(protocol("The blob list exceeds the page size"));
                }
                let full = page.len() == BLOB_PAGE as usize;
                for blob in page {
                    if !keys.insert(blob.key.clone()) {
                        return Err(protocol("The blob list repeats a key"));
                    }
                    blobs.push(ManagedBlob {
                        created_at_ms: parse_time_ms(&blob.created_at)?,
                        key: blob.key,
                        mime: blob.mime,
                        size_bytes: blob.size,
                    });
                }
                if !full {
                    return Ok(blobs);
                }
            }
            Err(protocol("The blob list exceeds the page limit"))
        })
    }

    fn purge_blob<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request =
                build_delete_blob_request(&ctx, workspace_id, key, true).map_err(wire_error)?;
            let data: Value = self.graphql(&scope.origin, request).await?;
            if data["deleteBlob"].as_bool() != Some(true) {
                return Err(protocol("Blob deletion has no receipt"));
            }
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.into(),
                key: key.into(),
                kind: BlobReceiptKind::Deleted,
            })
        })
    }
}
