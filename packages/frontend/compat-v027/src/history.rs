use affine_client::remote::{
    DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot, RemoteError, RemoteFuture,
};
use affine_store::AccountScope;
use chrono::{DateTime, SecondsFormat};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::ApiHttpMethod,
    blob_api::encode_uri_component,
    http::{CompatV027Adapter, RawHttpTransport, protocol, query, rest},
    members::parse_time_ms,
};

const HISTORIES: &str = "query listHistory($workspaceId: String!, $pageDocId: String!, $take: Int, $before: DateTime) { workspace(id: $workspaceId) { histories(guid: $pageDocId, take: $take, before: $before) { id timestamp editor { name avatarUrl } } } }";
const RECOVER: &str = "mutation recoverDoc($workspaceId: String!, $docId: String!, $timestamp: DateTime!) { recoverDoc(workspaceId: $workspaceId, guid: $docId, timestamp: $timestamp) }";

/// Both servers return at most 100 entries. One more entry than the page tells if more exist.
const MAX_PAGE: u32 = 99;

fn iso_ms(ms: i64) -> Option<String> {
    DateTime::from_timestamp_millis(ms)
        .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
}

impl<T: RawHttpTransport> DocHistoryPort for CompatV027Adapter<T> {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before_ms: Option<i64>,
        take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Data {
                workspace: Option<Ws>,
            }
            #[derive(Deserialize)]
            struct Ws {
                histories: Vec<History>,
            }
            #[derive(Deserialize)]
            struct History {
                timestamp: String,
                editor: Option<Editor>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Editor {
                name: Option<String>,
                avatar_url: Option<String>,
            }
            let take = take.clamp(1, MAX_PAGE);
            let before = before_ms
                .map(|ms| iso_ms(ms).ok_or_else(|| protocol("Invalid history cursor")))
                .transpose()?;
            let mut variables = json!({
                "workspaceId": workspace_id,
                "pageDocId": doc_id,
                "take": take + 1,
            });
            // The TypeScript server uses the current time only when `before` is absent.
            // An explicit null fails there.
            if let Some(before) = before {
                variables["before"] = Value::String(before);
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(&ctx, "listHistory", HISTORIES, variables)?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            let mut histories = data
                .workspace
                .ok_or(RemoteError::PermissionRevoked)?
                .histories;
            let has_more = histories.len() > take as usize;
            histories.truncate(take as usize);
            let entries = histories
                .into_iter()
                .map(|history| {
                    let (editor_name, editor_avatar_url) = history
                        .editor
                        .map_or((None, None), |editor| (editor.name, editor.avatar_url));
                    Ok(DocHistoryEntry {
                        timestamp_ms: parse_time_ms(&history.timestamp)?,
                        // The server reads its own timestamp text back without loss.
                        opaque_version_token: history.timestamp,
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
            if !valid_id(workspace_id) || !valid_id(doc_id) {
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
            let data: Value = self.graphql(&scope.origin, request).await?;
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
