use affine_client::remote::{
    DocPublicationPort, DocShareState, PublicDocSummary, PublicDocViewMode, RemoteError,
    RemoteFuture, RemoteResult,
};
use affine_store::AccountScope;
use serde_json::{Map, Value, json};

use crate::{
    http::{
        CompatV027Adapter, RawHttpTransport, check_status, decode_graphql_value, error_name,
        protocol, query,
    },
    json_decode::{
        as_object, opt_object, opt_str, req_array, req_bool, req_object, req_str, req_string,
    },
    members::parse_time_ms,
};

const DOC_FIELDS: &str = "id mode public permissions { Doc_Publish Doc_Unpublish }";

fn decode_mode(raw: &str) -> RemoteResult<PublicDocViewMode> {
    match raw {
        "Page" => Ok(PublicDocViewMode::Page),
        "Edgeless" => Ok(PublicDocViewMode::Edgeless),
        _ => Err(protocol("Invalid public doc view mode")),
    }
}

/// Keep the requested ID. The server can answer with the storage ID of an alias.
fn decode_doc_share_state(obj: &Map<String, Value>, doc_id: &str) -> RemoteResult<DocShareState> {
    let mode = decode_mode(req_str(obj, "mode")?)?;
    let public = req_bool(obj, "public")?;
    let perms = req_object(obj, "permissions")?;
    let can_publish = req_bool(perms, "Doc_Publish")?;
    let can_unpublish = req_bool(perms, "Doc_Unpublish")?;
    Ok(DocShareState {
        doc_id: doc_id.to_owned(),
        public,
        mode,
        can_publish,
        can_unpublish,
    })
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn share_state(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        doc_id: &str,
    ) -> RemoteResult<DocShareState> {
        let ctx = self.scoped_context(scope)?;
        let document = format!(
            "query getDocShareState($workspaceId: String!, $docId: String!) {{ workspace(id: $workspaceId) {{ doc(docId: $docId) {{ {DOC_FIELDS} }} }} }}"
        );
        let request = query(
            &ctx,
            "getDocShareState",
            &document,
            json!({ "workspaceId": workspace_id, "docId": doc_id }),
        )?;
        let data = self.graphql_value(&scope.origin, request).await?;
        let ws =
            opt_object(as_object(&data)?, "workspace")?.ok_or(RemoteError::PermissionRevoked)?;
        decode_doc_share_state(req_object(ws, "doc")?, doc_id)
    }
}

impl<T: RawHttpTransport> DocPublicationPort for CompatV027Adapter<T> {
    fn get_doc_share_state<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        Box::pin(self.share_state(scope, workspace_id, doc_id))
    }

    fn publish_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        Box::pin(async move {
            let mode = match mode {
                PublicDocViewMode::Page => "Page",
                PublicDocViewMode::Edgeless => "Edgeless",
            };
            let ctx = self.scoped_context(scope)?;
            let document = format!(
                "mutation publishPage($workspaceId: String!, $pageId: String!, $mode: PublicDocMode = Page) {{ publishDoc(workspaceId: $workspaceId, docId: $pageId, mode: $mode) {{ {DOC_FIELDS} }} }}"
            );
            let request = query(
                &ctx,
                "publishPage",
                &document,
                json!({ "workspaceId": workspace_id, "pageId": doc_id, "mode": mode }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            decode_doc_share_state(req_object(as_object(&data)?, "publishDoc")?, doc_id)
        })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let document = format!(
                "mutation revokePublicPage($workspaceId: String!, $pageId: String!) {{ revokePublicDoc(workspaceId: $workspaceId, docId: $pageId) {{ {DOC_FIELDS} }} }}"
            );
            let request = query(
                &ctx,
                "revokePublicPage",
                &document,
                json!({ "workspaceId": workspace_id, "pageId": doc_id }),
            )?;
            let response = self.send(&scope.origin, request).await?;
            // Another member revoked it first. Read the state that the server holds now.
            if error_name(&response).as_deref() == Some("DOC_IS_NOT_PUBLIC") {
                return self.share_state(scope, workspace_id, doc_id).await;
            }
            check_status(&response, self.now_ms)?;
            let data = decode_graphql_value(&response, self.now_ms)?;
            decode_doc_share_state(req_object(as_object(&data)?, "revokePublicDoc")?, doc_id)
        })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        Box::pin(async move {
            const PUBLIC_DOCS: &str = "query getWorkspacePublicPages($workspaceId: String!) { workspace(id: $workspaceId) { publicDocs { id mode updatedAt } } }";
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getWorkspacePublicPages",
                PUBLIC_DOCS,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            req_array(ws, "publicDocs")?
                .iter()
                .map(|item| {
                    let doc = as_object(item)?;
                    Ok(PublicDocSummary {
                        updated_at_ms: opt_str(doc, "updatedAt")?.map(parse_time_ms).transpose()?,
                        doc_id: req_string(doc, "id")?,
                        mode: decode_mode(req_str(doc, "mode")?)?,
                    })
                })
                .collect()
        })
    }
}
