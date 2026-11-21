use affine_client::remote::{
    AccountProfile, CatalogPort, Quota, RemoteError, RemoteFuture, RemoteResult, RemoteWorkspace,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::{ApiHttpMethod, ApiHttpRequest, GraphqlRequest},
    blob_api::encode_uri_component,
    http::{
        CompatV027Adapter, RawHttpTransport, check_status, multipart, protocol, query,
        valid_path_segment,
    },
};

const WORKSPACES: &str =
    "query listWorkspaces { workspaces { id role permissions { Workspace_CreateDoc } } }";
const CREATE: &str = "mutation createWorkspace($init: Upload) { createWorkspace(init: $init) { id role permissions { Workspace_CreateDoc } } }";
const DELETE: &str = "mutation deleteWorkspace($id: String!) { deleteWorkspace(id: $id) }";
const PROFILE: &str = "query accountProfile { currentUser { id email name avatarUrl } }";
const QUOTA: &str =
    "query accountQuota { currentUser { id quota { usedStorageQuota storageQuota } } }";

#[derive(Deserialize)]
struct Workspace {
    id: String,
    role: WorkspaceRole,
    permissions: Permissions,
}

#[derive(Deserialize)]
enum WorkspaceRole {
    Owner,
    Admin,
    Collaborator,
    External,
}

#[derive(Deserialize)]
struct Permissions {
    #[serde(rename = "Workspace_CreateDoc")]
    create_doc: bool,
}

impl Workspace {
    fn into_remote(self, name: Option<&str>) -> RemoteWorkspace {
        // Workspace names are stored in the root document (`meta.name`).
        let name = name.map_or_else(|| self.id.clone(), str::to_owned);
        RemoteWorkspace {
            id: self.id,
            name,
            read_only: matches!(self.role, WorkspaceRole::External) || !self.permissions.create_doc,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    id: String,
    email: Option<String>,
    name: Option<String>,
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurrentUser<T> {
    current_user: Option<T>,
}

impl<T: RawHttpTransport> CatalogPort for CompatV027Adapter<T> {
    fn list_workspaces<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Listed {
                workspaces: Vec<Workspace>,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "listWorkspaces", WORKSPACES, json!({}))?;
            let data: Listed = self.graphql(&scope.origin, request).await?;
            Ok(data
                .workspaces
                .into_iter()
                .map(|ws| ws.into_remote(None))
                .collect())
        })
    }

    fn workspace_root_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            if !valid_path_segment(workspace_id) {
                return Err(protocol("Invalid workspace identifier"));
            }
            let ctx = self.scoped_context(scope)?;
            let encoded = encode_uri_component(workspace_id);
            let mut headers = ctx.base_headers(false);
            headers.push(("accept".into(), "application/octet-stream".into()));
            headers.push(("cache-control".into(), "no-store".into()));
            let request = ApiHttpRequest {
                method: ApiHttpMethod::Get,
                path: format!("/api/workspaces/{encoded}/docs/{encoded}"),
                headers,
                body: None,
            };
            let response = self.send(&scope.origin, request).await?;
            match response.status {
                200 => Ok((!response.body.is_empty()).then_some(response.body)),
                204 | 404 => Ok(None),
                _ => {
                    check_status(&response, self.now_ms)?;
                    Ok(None)
                }
            }
        })
    }

    fn create_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Created {
                create_workspace: Workspace,
            }
            let ctx = self.scoped_context(scope)?;
            let variables = json!({ "init": null });
            let request = if let Some(bytes) = init_update_v1 {
                multipart(
                    &ctx,
                    GraphqlRequest {
                        operation_name: "createWorkspace".into(),
                        query: CREATE.into(),
                        variables,
                    },
                    "init",
                    "workspace.yjs",
                    "application/octet-stream",
                    &bytes,
                )?
            } else {
                query(&ctx, "createWorkspace", CREATE, variables)?
            };
            let data: Created = self.graphql(&scope.origin, request).await?;
            Ok(data.create_workspace.into_remote(Some(name)))
        })
    }

    fn delete_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "deleteWorkspace",
                DELETE,
                json!({ "id": workspace_id }),
            )?;
            let data: Value = self.graphql(&scope.origin, request).await?;
            if data["deleteWorkspace"].as_bool() != Some(true) {
                return Err(protocol("Workspace deletion has no receipt"));
            }
            Ok(())
        })
    }

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "accountProfile", PROFILE, json!({}))?;
            let data: CurrentUser<Profile> = self.graphql(&scope.origin, request).await?;
            let user = data
                .current_user
                .filter(|user| user.id == scope.user_id)
                .ok_or(RemoteError::SessionExpired)?;
            Ok(AccountProfile {
                id: user.id,
                email: user.email,
                name: user.name,
                avatar_url: user.avatar_url,
            })
        })
    }

    fn quota<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct UserQuota {
                id: String,
                quota: WireQuota,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct WireQuota {
                used_storage_quota: Value,
                storage_quota: Value,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "accountQuota", QUOTA, json!({}))?;
            let data: CurrentUser<UserQuota> = self.graphql(&scope.origin, request).await?;
            let user = data
                .current_user
                .filter(|user| user.id == scope.user_id)
                .ok_or(RemoteError::SessionExpired)?;
            Ok(Quota {
                storage_used_bytes: byte_count(&user.quota.used_storage_quota)?,
                storage_limit_bytes: if user.quota.storage_quota.is_null() {
                    None
                } else {
                    Some(byte_count(&user.quota.storage_quota)?)
                },
            })
        })
    }
}

fn byte_count(value: &Value) -> RemoteResult<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .ok_or_else(|| protocol("Invalid quota byte count"))
}
