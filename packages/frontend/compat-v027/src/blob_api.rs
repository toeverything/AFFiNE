use affine_client::{
    history::HistoryPreviewSession,
    remote::{
        AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, DocHistoryEntry,
        DocHistoryPort, RemoteError, RemoteFuture, RemoteResult,
    },
};
use affine_store::{
    AccountScope, DocRoute, IdConverter, StoreResult, WorkspaceResource,
    address::ParsedUrl,
    blob::{BlobSource, matches_blob_sha256},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    api_client::{
        ApiHttpMethod, GraphqlRequest, build_delete_blob_request, build_list_blobs_request,
    },
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_json_value,
        error_name, multipart, protocol, rest, wire_error,
    },
    json_decode::{
        as_object, opt_object, opt_string, req_array, req_i64, req_object, req_str, req_string,
        req_u32, req_u64,
    },
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum WireBlobSource {
    #[serde(rename_all = "camelCase")]
    CurrentDoc {
        workspace_id: String,
        doc_id: String,
    },
    #[serde(rename_all = "camelCase")]
    History {
        workspace_id: String,
        doc_id: String,
        timestamp_ms: i64,
    },
}

fn source_doc_id(source: &BlobSource) -> &str {
    match source {
        BlobSource::CurrentDoc { doc_id, .. } | BlobSource::History { doc_id, .. } => doc_id,
    }
}

mod source_wire {
    use super::{BlobSource, WireBlobSource};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(
        source: &BlobSource,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let source = match source.clone() {
            BlobSource::CurrentDoc {
                workspace_id,
                doc_id,
            } => WireBlobSource::CurrentDoc {
                workspace_id,
                doc_id,
            },
            BlobSource::History {
                workspace_id,
                doc_id,
                timestamp_ms,
            } => WireBlobSource::History {
                workspace_id,
                doc_id,
                timestamp_ms,
            },
        };
        source.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BlobSource, D::Error> {
        Ok(match WireBlobSource::deserialize(deserializer)? {
            WireBlobSource::CurrentDoc {
                workspace_id,
                doc_id,
            } => BlobSource::CurrentDoc {
                workspace_id,
                doc_id,
            },
            WireBlobSource::History {
                workspace_id,
                doc_id,
                timestamp_ms,
            } => BlobSource::History {
                workspace_id,
                doc_id,
                timestamp_ms,
            },
        })
    }
}

pub use crate::api_client::ApiHttpMethod as HttpMethod;

/// Transport-agnostic HTTP request built by the source-scoped Blob REST codec.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobHttpRequest {
    pub method: HttpMethod,
    pub path_and_query: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceBlobRecord {
    pub key: String,
    pub mime: String,
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(with = "source_wire")]
    pub source: BlobSource,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobManifestV1 {
    pub version: u32,
    pub entries: Vec<SourceBlobRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadableBlobManifestV1 {
    pub version: u32,
    pub entries: Vec<SourceBlobRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Percent-encode a URI path or query component matching RFC 3986 unreserved characters.
pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0f));
        }
    }
    out
}

fn merge_headers(target: &mut Vec<(String, String)>, extra: Vec<(String, String)>) {
    for (name, value) in extra {
        if let Some((_, existing)) = target
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case(&name))
        {
            *existing = value;
        } else {
            target.push((name, value));
        }
    }
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

fn source_query_string(source: &BlobSource, id_converter: &IdConverter) -> String {
    let wire_doc_id = id_converter.legacy_storage_key(source_doc_id(source));
    let doc_id = encode_uri_component(&wire_doc_id);
    match source {
        BlobSource::CurrentDoc { .. } => format!("sourceType=currentDoc&docId={doc_id}"),
        BlobSource::History { timestamp_ms, .. } => {
            format!("sourceType=history&docId={doc_id}&timestampMs={timestamp_ms}")
        }
    }
}

fn normalize_manifest_entries(entries: &mut [SourceBlobRecord], id_converter: &IdConverter) {
    for entry in entries {
        let doc_id = match &mut entry.source {
            BlobSource::CurrentDoc { doc_id, .. } | BlobSource::History { doc_id, .. } => doc_id,
        };
        *doc_id = id_converter.local_storage_key(doc_id);
    }
}

/// Build `GET /api/workspaces/:id/blobs/v1/:name?sourceType=...&docId=...[&timestampMs=...]`
/// with `source.doc_id()` converted to the server wire ID via `id_converter`.
pub fn build_get_blob_request(
    workspace_id: &str,
    name: &str,
    source: &BlobSource,
    id_converter: &IdConverter,
) -> BlobHttpRequest {
    let path_and_query = format!(
        "/api/workspaces/{}/blobs/v1/{}?{}",
        encode_uri_component(workspace_id),
        encode_uri_component(name),
        source_query_string(source, id_converter)
    );
    BlobHttpRequest {
        method: HttpMethod::Get,
        path_and_query,
        headers: vec![("cache-control".to_string(), "no-store".to_string())],
        body: None,
    }
}

/// Build a direct presigned or multipart part `PUT` upload request using the URL and headers
/// returned by the `createBlobUpload` / `blobUploadPartUrl` GraphQL mutations.
pub fn build_presigned_put_request(
    upload_url: &str,
    headers: &[(String, String)],
    data: Vec<u8>,
) -> BlobHttpRequest {
    BlobHttpRequest {
        method: HttpMethod::Put,
        path_and_query: upload_url.to_string(),
        headers: headers.to_vec(),
        body: Some(data),
    }
}

/// Build `GET /api/workspaces/:id/blob-manifest/v1?sourceType=...&docId=...[&timestampMs=...]`
/// with `source.doc_id()` converted to the server wire ID via `id_converter`.
pub fn build_blob_manifest_request(
    workspace_id: &str,
    source: &BlobSource,
    id_converter: &IdConverter,
) -> BlobHttpRequest {
    let path_and_query = format!(
        "/api/workspaces/{}/blob-manifest/v1?{}",
        encode_uri_component(workspace_id),
        source_query_string(source, id_converter)
    );
    BlobHttpRequest {
        method: HttpMethod::Get,
        path_and_query,
        headers: vec![("cache-control".to_string(), "no-store".to_string())],
        body: None,
    }
}

/// Build `GET /api/workspaces/:id/readable-blob-manifest/v1?limit=...[&cursor=...]`.
pub fn build_readable_blob_manifest_request(
    workspace_id: &str,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> BlobHttpRequest {
    let limit = limit.unwrap_or(100);
    let mut query = format!("limit={limit}");
    if let Some(c) = cursor {
        query.push_str(&format!("&cursor={}", encode_uri_component(c)));
    }
    let path_and_query = format!(
        "/api/workspaces/{}/readable-blob-manifest/v1?{query}",
        encode_uri_component(workspace_id)
    );
    BlobHttpRequest {
        method: HttpMethod::Get,
        path_and_query,
        headers: vec![("cache-control".to_string(), "no-store".to_string())],
        body: None,
    }
}

fn decode_blob_source_obj(obj: &serde_json::Map<String, Value>) -> RemoteResult<BlobSource> {
    match req_str(obj, "type")? {
        "currentDoc" => Ok(BlobSource::CurrentDoc {
            workspace_id: req_string(obj, "workspaceId")?,
            doc_id: req_string(obj, "docId")?,
        }),
        "history" => Ok(BlobSource::History {
            workspace_id: req_string(obj, "workspaceId")?,
            doc_id: req_string(obj, "docId")?,
            timestamp_ms: req_i64(obj, "timestampMs")?,
        }),
        _ => Err(protocol("Invalid blob source type")),
    }
}

fn decode_source_blob_record(value: &Value) -> RemoteResult<SourceBlobRecord> {
    let obj = as_object(value)?;
    Ok(SourceBlobRecord {
        key: req_string(obj, "key")?,
        mime: req_string(obj, "mime")?,
        size: req_i64(obj, "size")?,
        created_at: opt_string(obj, "createdAt")?,
        source: decode_blob_source_obj(req_object(obj, "source")?)?,
    })
}

/// Decode `GET /api/workspaces/:id/blob-manifest/v1` and normalize wire `docId`s to local IDs.
pub fn decode_blob_manifest_v1(
    body: &[u8],
    id_converter: &IdConverter,
) -> StoreResult<BlobManifestV1> {
    let value = crate::json_decode::parse_strict_json_slice(body)?;
    let mut manifest = (|| -> RemoteResult<BlobManifestV1> {
        let obj = as_object(&value)?;
        let version = req_u32(obj, "version")?;
        let entries = req_array(obj, "entries")?
            .iter()
            .map(decode_source_blob_record)
            .collect::<RemoteResult<Vec<_>>>()?;
        Ok(BlobManifestV1 { version, entries })
    })()
    .map_err(crate::json_decode::json_decode_err)?;
    normalize_manifest_entries(&mut manifest.entries, id_converter);
    Ok(manifest)
}

/// Decode `GET /api/workspaces/:id/readable-blob-manifest/v1` and normalize wire `docId`s to local IDs.
pub fn decode_readable_blob_manifest_v1(
    body: &[u8],
    id_converter: &IdConverter,
) -> StoreResult<ReadableBlobManifestV1> {
    let value = crate::json_decode::parse_strict_json_slice(body)?;
    let mut manifest = (|| -> RemoteResult<ReadableBlobManifestV1> {
        let obj = as_object(&value)?;
        let version = req_u32(obj, "version")?;
        let entries = req_array(obj, "entries")?
            .iter()
            .map(decode_source_blob_record)
            .collect::<RemoteResult<Vec<_>>>()?;
        let next_cursor = opt_string(obj, "nextCursor")?;
        Ok(ReadableBlobManifestV1 {
            version,
            entries,
            next_cursor,
        })
    })()
    .map_err(crate::json_decode::json_decode_err)?;
    normalize_manifest_entries(&mut manifest.entries, id_converter);
    Ok(manifest)
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedBlob {
    pub key: String,
    pub size: u64,
    pub mime: String,
    pub created_at: String,
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    pub async fn list_blobs(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        first: u32,
        after: Option<&str>,
    ) -> RemoteResult<Vec<ListedBlob>> {
        let ctx = self.scoped_context(scope)?;
        let request =
            build_list_blobs_request(&ctx, workspace_id, first, after).map_err(wire_error)?;
        let data = self.graphql_value(&scope.origin, request).await?;
        let obj = as_object(&data)?;
        let ws = opt_object(obj, "workspace")?.ok_or(RemoteError::PermissionRevoked)?;
        req_array(ws, "blobs")?
            .iter()
            .map(|item| {
                let b = as_object(item)?;
                Ok(ListedBlob {
                    key: req_string(b, "key")?,
                    size: req_u64(b, "size")?,
                    mime: req_string(b, "mime")?,
                    created_at: req_string(b, "createdAt")?,
                })
            })
            .collect()
    }

    async fn legacy_history_blob(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        doc_id: &str,
        timestamp_ms: i64,
        key: &str,
    ) -> RemoteResult<Option<Vec<u8>>> {
        // This release converts epoch milliseconds to a float before the i64 decode.
        let ctx = self.scoped_context(scope)?;
        let mut info = rest(&ctx, ApiHttpMethod::Get, "/info", None);
        merge_headers(
            &mut info.headers,
            vec![("cache-control".into(), "no-store".into())],
        );
        let response = self.checked(&scope.origin, info).await?;
        let info = decode_json_value(&response.body)?;
        if info["compatibility"] != "0.27.5-beta.5" {
            return Err(RemoteError::TransientNetwork);
        }
        let timestamp = chrono::DateTime::from_timestamp_millis(timestamp_ms)
            .ok_or(RemoteError::TransientNetwork)?;
        let entry = DocHistoryEntry {
            timestamp_ms,
            opaque_version_token: timestamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            editor_name: None,
            editor_avatar_url: None,
        };
        let history = self
            .fetch_history_snapshot(scope, workspace_id, doc_id, &entry)
            .await?;
        let mut preview = HistoryPreviewSession::default();
        let page = preview
            .open(doc_id, &history)
            .map_err(|_| protocol("Invalid history snapshot"))?;
        let referenced = page.root.iter().flat_map(|root| root.walk()).any(|node| {
            matches!(node.flavour.as_str(), "affine:image" | "affine:attachment")
                && node.props.get("prop:sourceId").and_then(Value::as_str) == Some(key)
        });
        if !referenced {
            return Err(RemoteError::PermissionRevoked);
        }
        // The server must also grant access to the same blob through the current page.
        let current = BlobSource::CurrentDoc {
            workspace_id: workspace_id.into(),
            doc_id: doc_id.into(),
        };
        let blob_request =
            build_get_blob_request(workspace_id, key, &current, &IdConverter::new(workspace_id));
        let mut request = rest(&ctx, ApiHttpMethod::Get, blob_request.path_and_query, None);
        merge_headers(&mut request.headers, blob_request.headers);
        let response = self.send(&scope.origin, request).await?;
        if response.status == 403 || response.status == 404 {
            return Err(RemoteError::TransientNetwork);
        }
        verified_blob(response, key, self.now_ms)
    }

    pub async fn get_blob(
        &mut self,
        source: &AuthorizedBlobSource,
        key: &str,
    ) -> RemoteResult<Option<Vec<u8>>> {
        let (address, timestamp) = match source {
            AuthorizedBlobSource::Current(address) => (address, None),
            AuthorizedBlobSource::History {
                address,
                timestamp_ms,
            } => (address, Some(*timestamp_ms)),
        };
        let DocRoute::Workspace { id, resource } = &address.route else {
            return Err(RemoteError::PermissionRevoked);
        };
        if matches!(id.as_str(), "" | "." | "..") || matches!(key, "" | "." | "..") {
            return Err(protocol("Invalid blob path"));
        }
        let doc_id = address
            .workspace_storage_key(&address.scope, id)
            .ok_or(RemoteError::PermissionRevoked)?;
        let source = match timestamp {
            Some(timestamp_ms) => BlobSource::History {
                workspace_id: id.clone(),
                doc_id,
                timestamp_ms,
            },
            None => BlobSource::CurrentDoc {
                workspace_id: id.clone(),
                doc_id,
            },
        };
        let ctx = self.scoped_context(&address.scope)?;
        let default_ids = IdConverter::new(id);
        let converter = self
            .blob_ids
            .as_ref()
            .filter(|(scope, ids)| scope == &address.scope && ids.space_id() == id)
            .map_or(&default_ids, |(_, ids)| ids);
        let blob_request = build_get_blob_request(id, key, &source, converter);
        let historical_page = match (timestamp, resource) {
            (Some(timestamp_ms), WorkspaceResource::Page(_)) => Some((
                timestamp_ms,
                converter.legacy_storage_key(source_doc_id(&source)),
            )),
            _ => None,
        };
        let mut request = rest(&ctx, ApiHttpMethod::Get, blob_request.path_and_query, None);
        merge_headers(&mut request.headers, blob_request.headers);
        let response = self.send(&address.scope.origin, request).await?;
        if response.status == 500
            && error_name(&response).as_deref() == Some("INTERNAL_SERVER_ERROR")
            && let Some((timestamp_ms, doc_id)) = historical_page
        {
            return self
                .legacy_history_blob(&address.scope, id, &doc_id, timestamp_ms, key)
                .await;
        }
        verified_blob(response, key, self.now_ms)
    }
}

fn verified_blob(
    response: RawHttpResponse,
    key: &str,
    now_ms: i64,
) -> RemoteResult<Option<Vec<u8>>> {
    if response.status == 404 {
        return Ok(None);
    }
    check_status(&response, now_ms)?;
    if !matches_blob_sha256(key, &response.body) {
        return Err(protocol("Downloaded blob hash does not match"));
    }
    Ok(Some(response.body))
}

impl<T: RawHttpTransport> BlobPort for CompatV027Adapter<T> {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async move {
            if !matches_blob_sha256(key, &bytes) {
                return Err(protocol("Upload blob hash does not match"));
            }
            let ctx = self.scoped_context(scope)?;
            let request = multipart(
                &ctx,
                GraphqlRequest {
                    operation_name: "setBlob".into(),
                    query: "mutation setBlob($workspaceId: String!, $blob: Upload!) { setBlob(workspaceId: $workspaceId, blob: $blob) }".into(),
                    variables: json!({ "workspaceId": workspace_id, "blob": null }),
                },
                "blob",
                key,
                mime,
                &bytes,
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            if data["setBlob"].as_str() != Some(key) {
                return Err(protocol("Blob upload has no matching receipt"));
            }
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.into(),
                key: key.into(),
                kind: BlobReceiptKind::Uploaded,
            })
        })
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        Box::pin(async move {
            self.get_blob(source, key)
                .await?
                .ok_or_else(|| protocol("Blob is missing"))
        })
    }

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request =
                build_delete_blob_request(&ctx, workspace_id, key, false).map_err(wire_error)?;
            let data = self.graphql_value(&scope.origin, request).await?;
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

/// Build a worker proxy preflight for a mobile WebView origin.
pub fn worker_proxy_preflight(
    server: &affine_store::CanonicalOrigin,
    client_url: &str,
    target: WorkerProxy,
) -> RemoteResult<crate::http::RawHttpRequest> {
    let invalid = || protocol("Invalid WebView origin");
    let url = ParsedUrl::parse(client_url).ok_or_else(invalid)?;
    if url.has_credentials()
        || !matches!(
            url.scheme().as_str(),
            "capacitor" | "ionic" | "https" | "http"
        )
    {
        return Err(invalid());
    }
    let origin = url.origin().ok_or_else(invalid)?;
    let (route, method, headers) = match target {
        WorkerProxy::Image => ("image-proxy", "GET", "content-type"),
        WorkerProxy::LinkPreview => (
            "link-preview",
            "POST",
            "content-type,x-affine-client-kind,x-affine-version",
        ),
    };
    Ok(crate::http::RawHttpRequest {
        method: ApiHttpMethod::Options,
        url: format!("{server}/api/worker/{route}"),
        headers: vec![
            ("origin".into(), origin),
            ("access-control-request-method".into(), method.into()),
            ("access-control-request-headers".into(), headers.into()),
        ],
        body: None,
        credentials_mode: crate::http::CredentialsMode::Omit,
    })
}

#[derive(Clone, Copy)]
pub enum WorkerProxy {
    Image,
    LinkPreview,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_scoped_blob_requests_and_manifest_codecs_convert_ids_and_match_v0275() {
        let mut converter = IdConverter::new("ws-1");
        converter.register_page_mapping("page-local", "legacy-guid-1");

        let current = BlobSource::CurrentDoc {
            workspace_id: "ws-1".into(),
            doc_id: "page-local".into(),
        };
        let get_req = build_get_blob_request("ws-1", "img+1.png", &current, &converter);
        assert_eq!(get_req.method, HttpMethod::Get);
        assert_eq!(
            get_req.path_and_query,
            "/api/workspaces/ws-1/blobs/v1/img%2B1.png?sourceType=currentDoc&docId=legacy-guid-1"
        );

        let history = BlobSource::History {
            workspace_id: "ws-1".into(),
            doc_id: "page-local".into(),
            timestamp_ms: 1_700_000_000_000,
        };
        let manifest_req = build_blob_manifest_request("ws-1", &history, &converter);
        assert_eq!(
            manifest_req.path_and_query,
            "/api/workspaces/ws-1/blob-manifest/v1?sourceType=history&docId=legacy-guid-1&timestampMs=1700000000000"
        );

        let readable_req = build_readable_blob_manifest_request("ws-1", Some("cur=1"), Some(50));
        assert_eq!(
            readable_req.path_and_query,
            "/api/workspaces/ws-1/readable-blob-manifest/v1?limit=50&cursor=cur%3D1"
        );

        let put_req = build_presigned_put_request(
            "https://s3.example.com/bucket/blob-9?sig=abc",
            &[("content-type".into(), "image/png".into())],
            vec![1, 2, 3],
        );
        assert_eq!(put_req.method, HttpMethod::Put);
        assert_eq!(put_req.body, Some(vec![1, 2, 3]));

        let manifest_json = br#"{"version":1,"entries":[{"key":"b1","mime":"image/png","size":12,"source":{"type":"currentDoc","workspaceId":"ws-1","docId":"legacy-guid-1"}}],"nextCursor":"next-1"}"#;
        let parsed = decode_readable_blob_manifest_v1(manifest_json, &converter).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(source_doc_id(&parsed.entries[0].source), "page-local");
        assert_eq!(parsed.next_cursor.as_deref(), Some("next-1"));

        let single_json = br#"{"version":1,"entries":[{"key":"b2","mime":"text/plain","size":4,"source":{"type":"history","workspaceId":"ws-1","docId":"db$ws-1$folders","timestampMs":42}}]}"#;
        let single = decode_blob_manifest_v1(single_json, &converter).unwrap();
        assert_eq!(source_doc_id(&single.entries[0].source), "db$folders");

        let mut merged = vec![
            ("x-affine-client-kind".to_string(), "web".to_string()),
            ("cache-control".to_string(), "max-age=60".to_string()),
        ];
        merge_headers(
            &mut merged,
            vec![
                ("Cache-Control".to_string(), "no-store".to_string()),
                ("x-extra".to_string(), "1".to_string()),
            ],
        );
        assert_eq!(
            merged,
            vec![
                ("x-affine-client-kind".to_string(), "web".to_string()),
                ("cache-control".to_string(), "no-store".to_string()),
                ("x-extra".to_string(), "1".to_string()),
            ]
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn blob_upload_and_download_accept_base64url_and_hex_sha256_keys() {
        use std::collections::VecDeque;

        use affine_store::{DocAddress, WorkspaceResource};

        use crate::http::{HttpClient, RawHttpRequest, RawHttpResponse};

        #[derive(Default)]
        struct Tape {
            requests: Vec<RawHttpRequest>,
            replies: VecDeque<RemoteResult<RawHttpResponse>>,
        }

        impl RawHttpTransport for Tape {
            fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
                self.requests.push(request);
                Box::pin(async { self.replies.pop_front().expect("unexpected HTTP request") })
            }
        }

        let scope = AccountScope {
            origin: "https://example.com".parse().unwrap(),
            user_id: "alice".into(),
        };
        let address = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "ws-1".into(),
                resource: WorkspaceResource::Page("page-1".into()),
            },
        };
        let payload = b"verified blob bytes".to_vec();
        let padded = affine_store::blob::compute_blob_key(&payload);
        let unpadded = padded.trim_end_matches('=').to_owned();
        let hex_lower = affine_store::blob::compute_sha256_hex(&payload);
        let hex_upper = hex_lower.to_ascii_uppercase();
        let hex_mixed: String = hex_lower
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();

        for (key, alternate_key) in [
            (&unpadded, &padded),
            (&padded, &unpadded),
            (&hex_lower, &padded),
            (&hex_upper, &hex_lower),
            (&hex_mixed, &hex_upper),
        ] {
            let ok = |body| {
                Ok(RawHttpResponse {
                    status: 200,
                    headers: vec![],
                    body,
                })
            };
            let receipt =
                |key: &str| serde_json::to_vec(&json!({"data": {"setBlob": key}})).unwrap();
            let mut adapter = CompatV027Adapter::new(
                Tape {
                    replies: VecDeque::from([
                        ok(receipt(key)),
                        ok(receipt(alternate_key)),
                        ok(payload.clone()),
                        ok(payload.clone()),
                        ok(b"tampered bytes".to_vec()),
                    ]),
                    ..Tape::default()
                },
                HttpClient::Web {
                    origin: scope.origin.clone(),
                },
                1_700_000_000_000,
            );
            adapter.bind_cookie(Some(scope.clone()));

            let upload = adapter
                .upload(&scope, "ws-1", key, "image/png", payload.clone())
                .await;
            assert_eq!(
                upload.unwrap(),
                BlobReceipt {
                    scope: scope.clone(),
                    workspace_id: "ws-1".into(),
                    key: key.clone(),
                    kind: BlobReceiptKind::Uploaded,
                }
            );
            let mismatched_receipt = adapter
                .upload(&scope, "ws-1", key, "image/png", payload.clone())
                .await;
            assert!(matches!(mismatched_receipt, Err(RemoteError::Protocol(_))));

            let current = AuthorizedBlobSource::Current(address.clone());
            let history = AuthorizedBlobSource::History {
                address: address.clone(),
                timestamp_ms: 42,
            };
            assert_eq!(adapter.download(&current, key).await.unwrap(), payload);
            assert_eq!(adapter.download(&history, key).await.unwrap(), payload);
            assert!(matches!(
                adapter.download(&current, key).await,
                Err(RemoteError::Protocol(_))
            ));

            let tape = adapter.into_transport();
            assert!(tape.replies.is_empty());
            assert_eq!(tape.requests.len(), 5);
            for request in &tape.requests[..2] {
                assert_eq!(request.method, ApiHttpMethod::Post);
                assert_eq!(request.url, "https://example.com/graphql");
                // Node checks `content-type`. The Rust server accepts `x-affine-version`.
                // Neither server lists `apollo-require-preflight` in its CORS headers.
                let names: Vec<_> = request
                    .headers
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect();
                assert!(names.contains(&"x-affine-version"));
                assert!(names.contains(&"content-type"));
                assert!(!names.contains(&"apollo-require-preflight"));
                let body = std::str::from_utf8(request.body.as_deref().unwrap()).unwrap();
                assert!(body.contains("\"operationName\":\"setBlob\""));
                assert!(body.contains(&format!("filename=\"{key}\"\r\n")));
                assert!(body.contains("\r\n\r\nverified blob bytes\r\n"));
            }
            let encoded_key = encode_uri_component(key);
            for request in &tape.requests[2..] {
                assert_eq!(request.method, ApiHttpMethod::Get);
                assert!(request.url.starts_with(&format!(
                    "https://example.com/api/workspaces/ws-1/blobs/v1/{encoded_key}?"
                )));
                let cache_controls: Vec<_> = request
                    .headers
                    .iter()
                    .filter(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
                    .map(|(_, value)| value.as_str())
                    .collect();
                assert_eq!(cache_controls, ["no-store"]);
            }
        }
    }
}
