use affine_client::remote::{
    AccountProfile, CatalogPort, Quota, RemoteError, RemoteFuture, RemoteResult, RemoteWorkspace,
};
use affine_store::AccountScope;
use serde_json::{Value, json};

use crate::{
    api_client::{ApiHttpMethod, ApiHttpRequest, GraphqlRequest},
    blob_api::encode_uri_component,
    http::{
        CompatV027Adapter, RawHttpTransport, check_status, multipart, protocol, query,
        valid_path_segment,
    },
    json_decode::{
        as_object, opt_object, opt_string, req_array, req_bool, req_field, req_object, req_str,
        req_string,
    },
};

const WORKSPACES: &str =
    "query listWorkspaces { workspaces { id role permissions { Workspace_CreateDoc } } }";
const CREATE: &str = "mutation createWorkspace($init: Upload) { createWorkspace(init: $init) { id role permissions { Workspace_CreateDoc } } }";
const DELETE: &str = "mutation deleteWorkspace($id: String!) { deleteWorkspace(id: $id) }";
const PROFILE: &str = "query accountProfile { currentUser { id email name avatarUrl } }";
const QUOTA: &str =
    "query accountQuota { currentUser { id quota { usedStorageQuota storageQuota } } }";

fn decode_workspace(value: &Value, name: Option<&str>) -> RemoteResult<RemoteWorkspace> {
    let obj = as_object(value)?;
    let id = req_string(obj, "id")?;
    let is_external = match req_str(obj, "role")? {
        "Owner" | "Admin" | "Collaborator" => false,
        "External" => true,
        _ => return Err(protocol("Invalid workspace role")),
    };
    let perms = req_object(obj, "permissions")?;
    let create_doc = req_bool(perms, "Workspace_CreateDoc")?;
    // Workspace names are stored in the root document (`meta.name`).
    let name = name.map_or_else(|| id.clone(), str::to_owned);
    Ok(RemoteWorkspace {
        id,
        name,
        read_only: is_external || !create_doc,
    })
}

impl<T: RawHttpTransport> CatalogPort for CompatV027Adapter<T> {
    fn list_workspaces<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "listWorkspaces", WORKSPACES, json!({}))?;
            let data = self.graphql_value(&scope.origin, request).await?;
            req_array(as_object(&data)?, "workspaces")?
                .iter()
                .map(|ws| decode_workspace(ws, None))
                .collect()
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
            let data = self.graphql_value(&scope.origin, request).await?;
            decode_workspace(req_field(as_object(&data)?, "createWorkspace")?, Some(name))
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
            let data = self.graphql_value(&scope.origin, request).await?;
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
            let data = self.graphql_value(&scope.origin, request).await?;
            let user =
                opt_object(as_object(&data)?, "currentUser")?.ok_or(RemoteError::SessionExpired)?;
            let id = req_string(user, "id")?;
            let email = opt_string(user, "email")?;
            let name = opt_string(user, "name")?;
            let avatar_url = opt_string(user, "avatarUrl")?;
            if id != scope.user_id {
                return Err(RemoteError::SessionExpired);
            }
            Ok(AccountProfile {
                id,
                email,
                name,
                avatar_url,
            })
        })
    }

    fn quota<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "accountQuota", QUOTA, json!({}))?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let user =
                opt_object(as_object(&data)?, "currentUser")?.ok_or(RemoteError::SessionExpired)?;
            let id = req_str(user, "id")?;
            let quota = req_object(user, "quota")?;
            let used = req_field(quota, "usedStorageQuota")?;
            let limit = req_field(quota, "storageQuota")?;
            let storage_used_bytes = byte_count(used)?;
            let storage_limit_bytes = if limit.is_null() {
                None
            } else {
                Some(byte_count(limit)?)
            };
            if id != scope.user_id {
                return Err(RemoteError::SessionExpired);
            }
            Ok(Quota {
                storage_used_bytes,
                storage_limit_bytes,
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
