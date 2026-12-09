use affine_client::remote::{
    RefreshAttempt, RemoteError, RemoteFuture, RemoteResult, SessionGrant, SessionPort,
};
use affine_store::{AccountScope, CanonicalOrigin, blob::compute_sha256_hex};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::api_client::{
    ApiClientKind, ApiHttpMethod, ApiHttpRequest, ApiRequestContext, GraphqlRequest,
    GraphqlResponse, build_graphql_request,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialsMode {
    /// Send first-party cookies. The browser host supplies its CSRF header.
    SameOrigin,
    /// Do not send cookies.
    Omit,
}

/// The host sends this request without following redirects to another origin.
#[derive(Clone)]
pub struct RawHttpRequest {
    pub method: ApiHttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub credentials_mode: CredentialsMode,
}

pub struct RawHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub trait RawHttpTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse>;
}

/// The token is scoped to one server and account. The host binds it after saving the grant.
pub enum HttpClient {
    Web { origin: CanonicalOrigin },
    Native(NativeClient),
}

pub struct NativeClient {
    pub installation_id: String,
    pub platform: NativePlatform,
    pub device_name: Option<String>,
}

#[derive(Clone, Copy)]
pub enum NativePlatform {
    Ios,
    Android,
    Electron,
}

impl NativePlatform {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
            Self::Electron => "electron",
        }
    }
}

pub struct CompatV027Adapter<T> {
    pub(crate) transport: T,
    pub(crate) client: HttpClient,
    pub(crate) now_ms: i64,
    bearer: Option<(AccountScope, String)>,
    cookie_scope: Option<AccountScope>,
    refresh_accepted: bool,
    pub(crate) session_flow: crate::session_api::SessionFlow,
    pub(crate) blob_ids: Option<(AccountScope, affine_store::IdConverter)>,
}

impl<T> CompatV027Adapter<T> {
    pub fn new(transport: T, client: HttpClient, now_ms: i64) -> Self {
        Self {
            transport,
            client,
            now_ms,
            bearer: None,
            cookie_scope: None,
            refresh_accepted: false,
            session_flow: Default::default(),
            blob_ids: None,
        }
    }

    pub fn set_now_ms(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
    }

    pub fn bind_bearer(&mut self, credential: Option<(AccountScope, String)>) {
        self.bearer = credential;
    }

    pub fn bind_cookie(&mut self, scope: Option<AccountScope>) {
        self.cookie_scope = scope;
    }

    pub fn bind_blob_ids(&mut self, scope: AccountScope, ids: affine_store::IdConverter) {
        self.blob_ids = Some((scope, ids));
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub(crate) fn context(&self) -> ApiRequestContext {
        match self.client {
            HttpClient::Web { .. } => ApiRequestContext::web(),
            HttpClient::Native(_) => ApiRequestContext::native(None),
        }
    }

    pub(crate) fn scoped_context(&self, scope: &AccountScope) -> RemoteResult<ApiRequestContext> {
        match &self.client {
            HttpClient::Web { origin } if origin == &scope.origin => {
                if self.cookie_scope.as_ref() == Some(scope) {
                    Ok(self.context())
                } else {
                    Err(RemoteError::SessionExpired)
                }
            }
            HttpClient::Web { .. } => Err(RemoteError::PermissionRevoked),
            HttpClient::Native(_) => match &self.bearer {
                Some((bound, token)) if bound == scope => {
                    Ok(ApiRequestContext::native(Some(token.clone())))
                }
                _ => Err(RemoteError::SessionExpired),
            },
        }
    }
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    /// Refresh a native session. Once the refresh endpoint issued a token, a failed session
    /// lookup keeps the durable refresh attempt available for retry.
    pub async fn refresh_native_checked(
        &mut self,
        scope: &AccountScope,
        attempt: RefreshAttempt,
    ) -> RemoteResult<SessionGrant> {
        self.refresh_accepted = false;
        let result = self.refresh(scope, attempt).await;
        if self.refresh_accepted
            && matches!(
                result,
                Err(RemoteError::SessionExpired
                    | RemoteError::PermissionRevoked
                    | RemoteError::AccountDeleted),
            )
        {
            Err(RemoteError::TransientNetwork)
        } else {
            result
        }
    }

    pub(crate) async fn send(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<RawHttpResponse> {
        let credentials_mode = match &self.client {
            HttpClient::Web { origin: web_origin } if web_origin == origin => {
                CredentialsMode::SameOrigin
            }
            HttpClient::Web { .. } => return Err(RemoteError::PermissionRevoked),
            HttpClient::Native(_) => CredentialsMode::Omit,
        };
        let is_refresh = request.path == "/api/auth/session/refresh";
        let response = self
            .transport
            .send(RawHttpRequest {
                method: request.method,
                url: format!("{origin}{}", request.path),
                headers: request.headers,
                body: request.body,
                credentials_mode,
            })
            .await?;
        if is_refresh {
            self.refresh_accepted = (200..300).contains(&response.status);
        }
        Ok(response)
    }

    pub(crate) async fn checked(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<RawHttpResponse> {
        let response = self.send(origin, request).await?;
        check_status(&response, self.now_ms)?;
        Ok(response)
    }

    pub(crate) async fn graphql<D: DeserializeOwned>(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<D> {
        let response = self.checked(origin, request).await?;
        decode_graphql(&response, self.now_ms)
    }
}

/// Whether a credential rejection allows this request to be sent again.
pub fn response_requires_auth(
    request: &RawHttpRequest,
    response: &RawHttpResponse,
    now_ms: i64,
) -> bool {
    if !(200..300).contains(&response.status) {
        return check_status(response, now_ms) == Err(RemoteError::SessionExpired);
    }
    if !request.url.ends_with("/graphql")
        || !response
            .body
            .windows(br#""errors""#.len())
            .any(|part| part == br#""errors""#)
    {
        return false;
    }
    let Ok(envelope) = decode_json::<GraphqlResponse<Value>>(&response.body) else {
        return false;
    };
    if envelope.data.as_ref().is_some_and(|data| {
        !data.is_null()
            && !data
                .as_object()
                .is_some_and(|fields| fields.values().all(Value::is_null))
    }) {
        return false;
    }
    let expired = |error: &crate::api_client::GraphqlError| {
        normalize_error(
            error.extensions.as_ref().unwrap_or(&Value::Null),
            response.status,
            response,
            now_ms,
        ) == RemoteError::SessionExpired
    };
    if is_read_query(request) {
        return envelope.errors.iter().any(expired);
    }
    !envelope.errors.is_empty()
        && envelope
            .errors
            .iter()
            .all(|error| error.path.as_ref().is_none_or(|path| path.len() <= 1) && expired(error))
}

fn is_read_query(request: &RawHttpRequest) -> bool {
    let Some(body) = request.body.as_deref() else {
        return false;
    };
    let Ok(envelope) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let Some(document) = envelope["query"].as_str().map(str::trim) else {
        return false;
    };
    let selected = match &envelope["operationName"] {
        Value::Null => None,
        Value::String(name) => Some(name.as_str()),
        _ => return false,
    };
    if !document.ends_with('}') {
        return false;
    }
    if document.starts_with('{') {
        return selected.is_none();
    }
    let Some(definition) = document
        .strip_prefix("query")
        .filter(|rest| rest.starts_with(char::is_whitespace) || rest.starts_with('{'))
        .map(str::trim_start)
    else {
        return false;
    };
    if definition.starts_with('{') {
        return selected.is_none();
    }

    // The adapter emits the named operation first. A different operationName could select a
    // mutation later in the document. Without a name, GraphQL requires a single operation.
    let name_end = definition.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_');
    let Some(name_end) = name_end else {
        return false;
    };
    let (name, rest) = definition.split_at(name_end);
    name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && selected.is_none_or(|selected| selected == name)
        && rest.trim_start().starts_with(['(', '@', '{'])
}

pub(crate) fn check_status(response: &RawHttpResponse, now_ms: i64) -> RemoteResult<()> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    let envelope: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    let error = envelope
        .pointer("/errors/0/extensions")
        .unwrap_or(&envelope);
    Err(normalize_error(error, response.status, response, now_ms))
}

pub(crate) fn decode_graphql<D: DeserializeOwned>(
    response: &RawHttpResponse,
    now_ms: i64,
) -> RemoteResult<D> {
    let envelope: GraphqlResponse<Value> = decode_json(&response.body)?;
    if let Some(error) = envelope.errors.first() {
        return Err(normalize_error(
            error.extensions.as_ref().unwrap_or(&Value::Null),
            response.status,
            response,
            now_ms,
        ));
    }
    let data = envelope
        .data
        .ok_or_else(|| protocol("Missing GraphQL data"))?;
    serde_json::from_value(data).map_err(|_| protocol("Invalid GraphQL data"))
}

/// Return the server error name of a failed REST or GraphQL response.
pub(crate) fn error_name(response: &RawHttpResponse) -> Option<String> {
    let envelope: Value = serde_json::from_slice(&response.body).ok()?;
    envelope
        .pointer("/errors/0/extensions/name")
        .or_else(|| envelope.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(crate) fn normalize_error(
    error: &Value,
    http_status: u16,
    response: &RawHttpResponse,
    now_ms: i64,
) -> RemoteError {
    // A transient HTTP status takes precedence over the body of a gateway error.
    match http_status {
        429 => {
            return RemoteError::RateLimited {
                retry_after_ms: retry_after(response, now_ms),
            };
        }
        408 | 500..=599 => return RemoteError::TransientNetwork,
        _ => {}
    }
    for key in ["name", "type", "code"] {
        match error[key].as_str() {
            Some("MEMBER_QUOTA_EXCEEDED" | "NO_MORE_SEAT") => {
                return RemoteError::SeatLimitExceeded;
            }
            Some("OWNER_CAN_NOT_LEAVE_WORKSPACE") => return RemoteError::OwnerCannotLeave,
            Some("CANNOT_DELETE_ACCOUNT_WITH_OWNED_TEAM_WORKSPACE") => {
                return RemoteError::OwnsTeamWorkspace;
            }
            Some("INVALID_INVITATION") => return RemoteError::InvalidOrExpiredInvite,
            Some("INVITATION_ACCOUNT_MISMATCH") => return RemoteError::InviteAccountMismatch,
            Some("ALREADY_IN_SPACE") => return RemoteError::AlreadyMember,
            Some("STORAGE_QUOTA_EXCEEDED" | "BLOB_QUOTA_EXCEEDED" | "QUOTA_EXCEEDED") => {
                return RemoteError::QuotaExceeded;
            }
            Some("UNSUPPORTED_CLIENT_VERSION" | "UNSUPPORTED_SERVER_VERSION") => {
                return RemoteError::UnsupportedServerVersion;
            }
            Some("AUTHENTICATION_REQUIRED" | "ACCESS_TOKEN_EXPIRED" | "UNAUTHENTICATED") => {
                return RemoteError::SessionExpired;
            }
            Some(code) if crate::auth::is_permanent_auth_error_code(code) => {
                return RemoteError::SessionExpired;
            }
            Some("ACCOUNT_DELETED" | "USER_NOT_FOUND") => {
                return RemoteError::AccountDeleted;
            }
            Some("READ_ONLY" | "WORKSPACE_READ_ONLY") => return RemoteError::ReadOnly,
            Some("TOO_MANY_REQUEST" | "TOO_MANY_REQUESTS") => {
                return RemoteError::RateLimited {
                    retry_after_ms: retry_after(response, now_ms),
                };
            }
            Some("NETWORK_ERROR" | "SERVICE_UNAVAILABLE") => return RemoteError::TransientNetwork,
            Some(
                "FORBIDDEN"
                | "ACTION_FORBIDDEN"
                | "NO_PERMISSION"
                | "WORKSPACE_PERMISSION_NOT_FOUND",
            ) => {
                return RemoteError::PermissionRevoked;
            }
            _ => {}
        }
    }
    let status = error["status"].as_u64().or(error["statusCode"].as_u64());
    match status.unwrap_or(u64::from(http_status)) {
        401 => RemoteError::SessionExpired,
        403 => RemoteError::PermissionRevoked,
        429 => RemoteError::RateLimited {
            retry_after_ms: retry_after(response, now_ms),
        },
        408 | 500..=599 => RemoteError::TransientNetwork,
        _ => protocol("Remote request failed"),
    }
}

fn retry_after(response: &RawHttpResponse, now_ms: i64) -> Option<u64> {
    let (_, value) = response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("retry-after"))?;
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(seconds.saturating_mul(1_000));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value.trim()).ok()?;
    Some(date.timestamp_millis().saturating_sub(now_ms).max(0) as u64)
}

pub(crate) fn protocol(message: &str) -> RemoteError {
    RemoteError::Protocol(message.to_owned())
}

pub(crate) fn decode_json<D: DeserializeOwned>(body: &[u8]) -> RemoteResult<D> {
    serde_json::from_slice(body).map_err(|_| protocol("Invalid JSON response"))
}

pub(crate) fn wire_error(_: affine_store::StoreError) -> RemoteError {
    protocol("Invalid protocol request")
}

pub(crate) fn rest(
    ctx: &ApiRequestContext,
    method: ApiHttpMethod,
    path: impl Into<String>,
    body: Option<Value>,
) -> ApiHttpRequest {
    let headers = ctx.base_headers(body.is_some());
    ApiHttpRequest {
        method,
        path: path.into(),
        headers,
        body: body.map(|body| body.to_string().into_bytes()),
    }
}

pub(crate) fn multipart(
    ctx: &ApiRequestContext,
    operations: GraphqlRequest,
    variable: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> RemoteResult<ApiHttpRequest> {
    if mime.is_empty() || !mime.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return Err(protocol("Invalid upload media type"));
    }
    if !filename
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(protocol("Invalid upload filename"));
    }
    let operations =
        serde_json::to_vec(&operations).map_err(|_| protocol("Invalid upload data"))?;
    let map = json!({ "0": [format!("variables.{variable}")] }).to_string();
    let hash = compute_sha256_hex(bytes);
    let boundary = (0_u32..)
        .map(|suffix| format!("affine-{}-{suffix}", &hash[..40]))
        .find(|candidate| {
            ![bytes, operations.as_slice(), map.as_bytes()]
                .iter()
                .any(|part| {
                    part.windows(candidate.len())
                        .any(|window| window == candidate.as_bytes())
                })
        })
        .ok_or_else(|| protocol("No multipart boundary available"))?;

    let boundary_bytes = boundary.as_bytes();
    let segments = [
        b"--".as_slice(),
        boundary_bytes,
        b"\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n",
        operations.as_slice(),
        b"\r\n--",
        boundary_bytes,
        b"\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n",
        map.as_bytes(),
        b"\r\n--",
        boundary_bytes,
        b"\r\nContent-Disposition: form-data; name=\"0\"; filename=\"",
        filename.as_bytes(),
        b"\"\r\nContent-Type: ",
        mime.as_bytes(),
        b"\r\n\r\n",
        bytes,
        b"\r\n--",
        boundary_bytes,
        b"--\r\n",
    ];
    let total_len = segments
        .iter()
        .try_fold(0_usize, |acc, part| acc.checked_add(part.len()))
        .ok_or_else(|| protocol("Upload payload too large"))?;
    let mut body = Vec::with_capacity(total_len);
    for segment in segments {
        body.extend_from_slice(segment);
    }
    let mut headers = ctx.base_headers(false);
    headers.push((
        "content-type".into(),
        format!("multipart/form-data; boundary={boundary}"),
    ));
    Ok(ApiHttpRequest {
        method: ApiHttpMethod::Post,
        path: "/graphql".into(),
        headers,
        body: Some(body),
    })
}

pub(crate) fn query(
    ctx: &ApiRequestContext,
    operation: &str,
    document: &str,
    variables: Value,
) -> RemoteResult<ApiHttpRequest> {
    build_graphql_request(ctx, operation, document, variables).map_err(wire_error)
}

pub(crate) fn require_native(ctx: &ApiRequestContext) -> RemoteResult<()> {
    if ctx.client_kind == ApiClientKind::Native {
        Ok(())
    } else {
        Err(RemoteError::PermissionRevoked)
    }
}

pub(crate) fn valid_path_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_replay_requires_a_query_matching_the_selected_operation() {
        for (document, selected, read) in [
            ("query Read { item { id } }", Some("Read"), true),
            ("query Read { item }", None, true),
            ("{ item }", None, true),
            (
                "query Read { item } mutation Write { change }",
                Some("Write"),
                false,
            ),
            (
                "query Read { item } mutation Write { change }",
                Some("Read"),
                true,
            ),
            ("mutation Write { change }", Some("Write"), false),
            ("query Read(", Some("Read"), false),
        ] {
            let request = RawHttpRequest {
                method: ApiHttpMethod::Post,
                url: "https://example.invalid/graphql".into(),
                headers: Vec::new(),
                body: Some(
                    json!({"query":document,"operationName":selected})
                        .to_string()
                        .into_bytes(),
                ),
                credentials_mode: CredentialsMode::Omit,
            };
            let response = RawHttpResponse {
                status: 200,
                headers: Vec::new(),
                body: br#"{"data":{"item":null},"errors":[{"message":"expired","path":["item","id"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}"#.to_vec(),
            };
            assert_eq!(
                response_requires_auth(&request, &response, 0),
                read,
                "{document}"
            );
        }
    }

    #[test]
    fn multipart_preallocates_exact_capacity_for_empty_multibyte_collision_and_4mib_payloads() {
        let ctx = ApiRequestContext::native(Some("token-fixture".into()));
        let operations = GraphqlRequest {
            operation_name: "setBlob".into(),
            query: "mutation setBlob($blob: Upload!) { setBlob(blob: $blob) }".into(),
            variables: json!({ "workspaceId": "ws-1", "blob": null }),
        };
        let ops_bytes = serde_json::to_vec(&operations).unwrap();
        let collision_payload = b"boundary-collision-payload".to_vec();
        let collision_boundary0 =
            format!("affine-{}-0", &compute_sha256_hex(&collision_payload)[..40]);
        let collision_ops = GraphqlRequest {
            operation_name: "setBlob".into(),
            query: "mutation setBlob($blob: Upload!) { setBlob(blob: $blob) }".into(),
            variables: json!({
                "workspaceId": "ws-1",
                "blob": null,
                "trap": collision_boundary0,
            }),
        };
        let collision_ops_bytes = serde_json::to_vec(&collision_ops).unwrap();

        let large_payload = vec![0x5A_u8; 4 * 1024 * 1024];

        let cases: [(&str, &GraphqlRequest, &[u8], &str, &str, Vec<u8>); 4] = [
            (
                "empty",
                &operations,
                &ops_bytes,
                "empty.bin",
                "application/octet-stream",
                Vec::new(),
            ),
            (
                "multibyte and CRLF binary",
                &operations,
                &ops_bytes,
                "multi_01.bin",
                "application/octet-stream",
                b"\x00\xff\r\n--affine-\xe4\xb8\xad\xe6\x96\x87\x80".to_vec(),
            ),
            (
                "boundary collision suffix fallback",
                &collision_ops,
                &collision_ops_bytes,
                "collision.txt",
                "text/plain; charset=utf-8",
                collision_payload,
            ),
            (
                "4 MiB payload",
                &operations,
                &ops_bytes,
                "blob4m.bin",
                "application/octet-stream",
                large_payload,
            ),
        ];

        for (label, case_ops, case_ops_bytes, filename, mime, payload) in cases {
            let request = multipart(&ctx, case_ops.clone(), "blob", filename, mime, &payload)
                .unwrap_or_else(|err| panic!("{label}: unexpected error: {err:?}"));
            let content_type = request
                .headers
                .iter()
                .find(|(k, _)| k == "content-type")
                .map(|(_, v)| v.as_str())
                .expect("content-type header");
            let boundary = content_type
                .strip_prefix("multipart/form-data; boundary=")
                .expect("multipart content-type prefix");
            if label == "boundary collision suffix fallback" {
                assert!(
                    boundary.ends_with("-1"),
                    "expected collision fallback to -1, got {boundary}"
                );
            }
            let body = request.body.expect("multipart body");

            assert_eq!(
                body.capacity(),
                body.len(),
                "{label}: body capacity ({}) must equal exact length ({})",
                body.capacity(),
                body.len()
            );

            let mut expected = Vec::with_capacity(body.len());
            expected.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"operations\"\r\n\r\n"
                )
                .as_bytes(),
            );
            expected.extend_from_slice(case_ops_bytes);
            expected.extend_from_slice(
                format!(
                    "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"map\"\r\n\r\n{{\"0\":[\"variables.blob\"]}}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"0\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
                )
                .as_bytes(),
            );
            expected.extend_from_slice(&payload);
            expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

            assert_eq!(body, expected, "{label}: multipart bytes mismatch");
        }
    }
}
