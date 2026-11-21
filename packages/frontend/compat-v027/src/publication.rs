use affine_client::remote::{
    DocPublicationPort, DocShareState, PublicDocSummary, PublicDocViewMode, RemoteError,
    RemoteFuture, RemoteResult,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::json;

use crate::{
    http::{CompatV027Adapter, RawHttpTransport, check_status, decode_graphql, error_name, query},
    members::parse_time_ms,
};

const DOC_FIELDS: &str = "id mode public permissions { Doc_Publish Doc_Unpublish }";

#[derive(Clone, Copy, Deserialize)]
enum WireMode {
    Page,
    Edgeless,
}

impl From<WireMode> for PublicDocViewMode {
    fn from(mode: WireMode) -> Self {
        match mode {
            WireMode::Page => Self::Page,
            WireMode::Edgeless => Self::Edgeless,
        }
    }
}

#[derive(Deserialize)]
struct WireDoc {
    mode: WireMode,
    public: bool,
    permissions: WirePermissions,
}

#[derive(Deserialize)]
struct WirePermissions {
    #[serde(rename = "Doc_Publish")]
    publish: bool,
    #[serde(rename = "Doc_Unpublish")]
    unpublish: bool,
}

impl WireDoc {
    /// Keep the requested ID. The server can answer with the storage ID of an alias.
    fn into_state(self, doc_id: &str) -> DocShareState {
        DocShareState {
            doc_id: doc_id.to_owned(),
            public: self.public,
            mode: self.mode.into(),
            can_publish: self.permissions.publish,
            can_unpublish: self.permissions.unpublish,
        }
    }
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn share_state(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        doc_id: &str,
    ) -> RemoteResult<DocShareState> {
        #[derive(Deserialize)]
        struct Data {
            workspace: Option<Ws>,
        }
        #[derive(Deserialize)]
        struct Ws {
            doc: WireDoc,
        }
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
        let data: Data = self.graphql(&scope.origin, request).await?;
        let ws = data.workspace.ok_or(RemoteError::PermissionRevoked)?;
        Ok(ws.doc.into_state(doc_id))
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
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                publish_doc: WireDoc,
            }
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
            let data: Data = self.graphql(&scope.origin, request).await?;
            Ok(data.publish_doc.into_state(doc_id))
        })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                revoke_public_doc: WireDoc,
            }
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
            let data: Data = decode_graphql(&response, self.now_ms)?;
            Ok(data.revoke_public_doc.into_state(doc_id))
        })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                workspace: Option<Ws>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Ws {
                public_docs: Vec<Doc>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Doc {
                id: String,
                mode: WireMode,
                updated_at: Option<String>,
            }
            const PUBLIC_DOCS: &str = "query getWorkspacePublicPages($workspaceId: String!) { workspace(id: $workspaceId) { publicDocs { id mode updatedAt } } }";
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getWorkspacePublicPages",
                PUBLIC_DOCS,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            let ws = data.workspace.ok_or(RemoteError::PermissionRevoked)?;
            ws.public_docs
                .into_iter()
                .map(|doc| {
                    Ok(PublicDocSummary {
                        updated_at_ms: doc.updated_at.as_deref().map(parse_time_ms).transpose()?,
                        doc_id: doc.id,
                        mode: doc.mode.into(),
                    })
                })
                .collect()
        })
    }
}
