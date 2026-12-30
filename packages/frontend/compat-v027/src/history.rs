use affine_client::remote::{
    DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot, RemoteError, RemoteFuture,
};
use affine_store::AccountScope;
use serde_json::{Value, json};

use crate::{
    api_client::ApiHttpMethod,
    blob_api::encode_uri_component,
    http::{CompatV027Adapter, RawHttpTransport, protocol, query, rest, valid_path_segment},
    json_decode::{as_object, opt_object, opt_string, req_array, req_string},
    members::parse_time_ms,
};

const HISTORIES: &str = "query listHistory($workspaceId: String!, $pageDocId: String!, $take: Int, $before: DateTime) { workspace(id: $workspaceId) { histories(guid: $pageDocId, take: $take, before: $before) { id timestamp editor { name avatarUrl } } } }";
const RECOVER: &str = "mutation recoverDoc($workspaceId: String!, $docId: String!, $timestamp: DateTime!) { recoverDoc(workspaceId: $workspaceId, guid: $docId, timestamp: $timestamp) }";

/// Both servers return at most 100 entries. One more entry than the page tells if more exist.
const MAX_PAGE: u32 = 99;

impl<T: RawHttpTransport> DocHistoryPort for CompatV027Adapter<T> {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        Box::pin(async move {
            if before.is_some_and(|cursor| cursor.trim().is_empty()) {
                return Err(protocol("Invalid history cursor"));
            }
            let take = take.clamp(1, MAX_PAGE);
            let mut variables = json!({
                "workspaceId": workspace_id,
                "pageDocId": doc_id,
                "take": take + 1,
            });
            // The TypeScript server uses the current time only when `before` is absent.
            // An explicit null fails there.
            if let Some(before) = before {
                variables["before"] = Value::String(before.to_owned());
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "listHistory", HISTORIES, variables)?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            let raw_histories = req_array(ws, "histories")?;
            let has_more = raw_histories.len() > take as usize;
            let mut validated = Vec::with_capacity(raw_histories.len().min(take as usize));
            for (idx, item) in raw_histories.iter().enumerate() {
                let h = as_object(item)?;
                let timestamp = req_string(h, "timestamp")?;
                let (editor_name, editor_avatar_url) = match opt_object(h, "editor")? {
                    Some(ed) => (opt_string(ed, "name")?, opt_string(ed, "avatarUrl")?),
                    None => (None, None),
                };
                if idx < take as usize {
                    validated.push((timestamp, editor_name, editor_avatar_url));
                }
            }
            let entries = validated
                .into_iter()
                .map(|(timestamp, editor_name, editor_avatar_url)| {
                    Ok(DocHistoryEntry {
                        timestamp_ms: parse_time_ms(&timestamp)?,
                        // The server reads its own timestamp text back without loss.
                        opaque_version_token: timestamp,
                        editor_name,
                        editor_avatar_url,
                    })
                })
                .collect::<Result<_, RemoteError>>()?;
            Ok(DocHistoryPage { entries, has_more })
        })
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        Box::pin(async move {
            if !valid_path_segment(workspace_id) || !valid_path_segment(doc_id) {
                return Err(protocol("Invalid history path"));
            }
            if parse_time_ms(&entry.opaque_version_token)? != entry.timestamp_ms {
                return Err(protocol("History version does not match its timestamp"));
            }
            let ctx = self.scoped_context(scope)?;
            let path = format!(
                "/api/workspaces/{}/docs/{}/histories/{}",
                encode_uri_component(workspace_id),
                encode_uri_component(doc_id),
                encode_uri_component(&entry.opaque_version_token)
            );
            let request = rest(&ctx, ApiHttpMethod::Get, path, None);
            let response = self.checked(&scope.origin, request).await?;
            Ok(DocHistorySnapshot {
                timestamp_ms: entry.timestamp_ms,
                update_v1: response.body,
            })
        })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            if parse_time_ms(&entry.opaque_version_token)? != entry.timestamp_ms {
                return Err(protocol("History version does not match its timestamp"));
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "recoverDoc",
                RECOVER,
                json!({
                    "workspaceId": workspace_id,
                    "docId": doc_id,
                    "timestamp": entry.opaque_version_token,
                }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let recovered = data["recoverDoc"]
                .as_str()
                .ok_or_else(|| protocol("History recovery has no receipt"))?;
            if parse_time_ms(recovered)? != entry.timestamp_ms {
                return Err(protocol("History recovery used another version"));
            }
            Ok(())
        })
    }
}
