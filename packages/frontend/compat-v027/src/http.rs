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
pub(crate) use crate::json_decode::decode_graphql_envelope;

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

    /// Send a request without credentials, so a cookie in the response signs nobody in.
    pub(crate) async fn send_uncredentialed(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<RawHttpResponse> {
        if let HttpClient::Web { origin: web_origin } = &self.client
            && web_origin != origin
        {
            return Err(RemoteError::PermissionRevoked);
        }
        self.transport
            .send(RawHttpRequest {
                method: request.method,
                url: format!("{origin}{}", request.path),
                headers: request.headers,
                body: request.body,
                credentials_mode: CredentialsMode::Omit,
            })
            .await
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

    pub(crate) async fn graphql_value(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<Value> {
        let response = self.checked(origin, request).await?;
        decode_graphql_value(&response, self.now_ms)
    }
}

fn is_graphql_endpoint(url: &str) -> bool {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let authority_and_path = without_query
        .split_once("://")
        .map(|(_, rest)| rest)
        .or_else(|| without_query.strip_prefix("//"));
    let path = match authority_and_path {
        Some(rest) => match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "",
        },
        None => without_query,
    };
    path.trim_end_matches('/') == "/graphql"
}

/// Whether a credential rejection allows this request to be sent again.
pub fn response_requires_auth(
    request: &RawHttpRequest,
    response: &RawHttpResponse,
    now_ms: i64,
) -> bool {
    let graphql = is_graphql_endpoint(&request.url);
    if !graphql {
        return check_status(response, now_ms) == Err(RemoteError::SessionExpired);
    }
    if response.status != 401
        && !(200..300).contains(&response.status)
        && check_status(response, now_ms) != Err(RemoteError::SessionExpired)
    {
        return false;
    }
    let Some(envelope) = graphql_errors(response) else {
        // A bare HTTP rejection does not say whether a GraphQL write ran. Only replay reads.
        return is_read_query(request)
            && check_status(response, now_ms) == Err(RemoteError::SessionExpired);
    };
    if is_read_query(request) {
        return envelope
            .errors
            .iter()
            .any(|error| graphql_auth_error(error, response, now_ms));
    }
    if envelope.data.as_ref().is_some_and(|data| {
        !data.is_null()
            && !data
                .as_object()
                .is_some_and(|fields| fields.values().all(Value::is_null))
    }) {
        return false;
    }
    !envelope.errors.is_empty()
        && envelope.errors.iter().all(|error| {
            error.path.as_ref().is_none_or(|path| path.len() <= 1)
                && graphql_auth_error(error, response, now_ms)
        })
}

fn graphql_errors(response: &RawHttpResponse) -> Option<GraphqlResponse<Value>> {
    if !response
        .body
        .windows(br#""errors""#.len())
        .any(|part| part == br#""errors""#)
    {
        return None;
    }
    decode_graphql_envelope(&response.body).ok()
}

fn graphql_auth_error(
    error: &crate::api_client::GraphqlError,
    response: &RawHttpResponse,
    now_ms: i64,
) -> bool {
    // The HTTP status belongs to the envelope. It cannot classify each error in a batch.
    normalize_error(
        error.extensions.as_ref().unwrap_or(&Value::Null),
        200,
        response,
        now_ms,
    ) == RemoteError::SessionExpired
}

/// Whether an HTTP result warrants checking the credential, independent of replay eligibility.
pub fn response_signals_auth(graphql: bool, response: &RawHttpResponse, now_ms: i64) -> bool {
    check_status(response, now_ms) == Err(RemoteError::SessionExpired)
        || response.status == 401
        || (graphql
            && (200..300).contains(&response.status)
            && graphql_errors(response).is_some_and(|envelope| {
                envelope
                    .errors
                    .iter()
                    .any(|error| graphql_auth_error(error, response, now_ms))
            }))
}

const MAX_AUTH_REPLAY_BODY_BYTES: usize = 256 * 1024;

/// Execute a scoped exchange with at most one replay. Refresh still runs when replay is unsafe.
pub async fn exchange_with_native_auth<T, Transport>(
    transport: &mut Transport,
    mut request: RawHttpRequest,
    token: affine_client::auth::NativeCredential,
    mut exchange: impl AsyncFnMut(&mut Transport, RawHttpRequest) -> RemoteResult<T>,
    (permits_replay, signals_auth): (
        impl Fn(&RawHttpRequest, &T) -> bool,
        impl Fn(bool, &T) -> bool,
    ),
    renew: impl AsyncFnOnce(
        affine_client::auth::TokenStamp,
    ) -> RemoteResult<affine_client::auth::NativeCredential>,
    replay_finished: impl FnOnce(affine_client::auth::TokenStamp, bool),
) -> RemoteResult<T> {
    let Some(header) = request
        .headers
        .iter()
        .position(|(name, _)| name.eq_ignore_ascii_case("authorization"))
    else {
        return exchange(transport, request).await;
    };
    request.headers[header].1 = format!("Bearer {}", token.access_token);
    let graphql = is_graphql_endpoint(&request.url);
    // Keep one retry copy only for bounded requests. A large upload moves directly to the host.
    let retry = request
        .body
        .as_ref()
        .is_none_or(|body| body.len() <= MAX_AUTH_REPLAY_BODY_BYTES)
        .then(|| request.clone());
    let response = exchange(transport, request).await?;
    if !signals_auth(graphql, &response) {
        return Ok(response);
    }
    let Some(mut request) = retry.filter(|request| permits_replay(request, &response)) else {
        let _ = renew(token.stamp).await;
        return Ok(response);
    };

    drop(response);
    let token = renew(token.stamp).await?;
    request.headers[header].1 = format!("Bearer {}", token.access_token);
    let response = exchange(transport, request).await?;
    let rejected_again = signals_auth(graphql, &response);
    replay_finished(token.stamp, rejected_again);
    if rejected_again {
        return Err(RemoteError::TransientNetwork);
    }
    Ok(response)
}

/// Supplies tokens for one sign-in and verifies rejection through the host's account worker.
pub trait NativeHttpSession {
    fn current(&self) -> RemoteFuture<'_, affine_client::auth::NativeCredential>;
    fn renew(
        &self,
        rejected: affine_client::auth::TokenStamp,
    ) -> RemoteFuture<'_, affine_client::auth::NativeCredential>;
    fn replay_finished(&self, stamp: affine_client::auth::TokenStamp, rejected: bool);
    fn now_ms(&self) -> i64;
}

/// The authenticated transport used by hosts with a separate account worker.
pub struct ScopedNativeHttp<T, S> {
    raw: T,
    scope: AccountScope,
    session: S,
}

impl<T, S: NativeHttpSession> ScopedNativeHttp<T, S> {
    pub fn new(raw: T, scope: AccountScope, session: S) -> Self {
        Self {
            raw,
            scope,
            session,
        }
    }

    async fn exchange<R>(
        &mut self,
        request: RawHttpRequest,
        exchange: impl AsyncFnMut(&mut T, RawHttpRequest) -> RemoteResult<R>,
        permits_replay: impl Fn(&RawHttpRequest, &R, i64) -> bool,
        signals_auth: impl Fn(bool, &R, i64) -> bool,
    ) -> RemoteResult<R> {
        if !self.scope.origin.matches_transport_endpoint(&request.url) {
            return Err(RemoteError::PermissionRevoked);
        }
        let session = &self.session;
        exchange_with_native_auth(
            &mut self.raw,
            request,
            session.current().await?,
            exchange,
            (
                |request: &RawHttpRequest, result: &R| {
                    permits_replay(request, result, session.now_ms())
                },
                |graphql, result: &R| signals_auth(graphql, result, session.now_ms()),
            ),
            async |stamp| session.renew(stamp).await,
            |stamp, rejected| session.replay_finished(stamp, rejected),
        )
        .await
    }
}

impl<T: RawHttpTransport, S: NativeHttpSession> RawHttpTransport for ScopedNativeHttp<T, S> {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.send(request).await,
            response_requires_auth,
            response_signals_auth,
        ))
    }
}

impl<T: crate::stream::RawStreamTransport, S: NativeHttpSession> crate::stream::RawStreamTransport
    for ScopedNativeHttp<T, S>
{
    fn open_stream(
        &mut self,
        request: RawHttpRequest,
    ) -> RemoteFuture<'_, affine_client::remote::ByteStream> {
        Box::pin(self.exchange(
            request,
            async |raw, request| raw.open_stream(request).await,
            |request, _result, _| request.method == ApiHttpMethod::Get,
            |_, stream, _| stream.status == 401,
        ))
    }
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

pub(crate) fn decode_graphql_value(response: &RawHttpResponse, now_ms: i64) -> RemoteResult<Value> {
    let envelope = decode_graphql_envelope(&response.body)?;
    if let Some(error) = envelope.errors.first() {
        return Err(normalize_error(
            error.extensions.as_ref().unwrap_or(&Value::Null),
            response.status,
            response,
            now_ms,
        ));
    }
    envelope
        .data
        .ok_or_else(|| protocol("Missing GraphQL data"))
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

pub(crate) fn decode_json_value(body: &[u8]) -> RemoteResult<Value> {
    crate::json_decode::parse_strict_json_slice(body).map_err(|_| protocol("Invalid JSON response"))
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
    use base64::{Engine as _, engine::general_purpose::URL_SAFE};

    let plain_filename = filename
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    let padded_blob_key = filename.len() == 44
        && filename.ends_with('=')
        && URL_SAFE.decode_slice(filename, &mut [0_u8; 33]) == Ok(32);
    if !plain_filename && !padded_blob_key {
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
    fn http_401_requires_an_unambiguous_top_level_rejection_to_replay_a_write() {
        for (document, response_body, replay) in [
            (
                "mutation { updateProfile { email } }",
                json!({"errors":[{"message":"expired","path":["updateProfile","email"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
                false,
            ),
            (
                "mutation { updateProfile { email } }",
                json!({"errors":[{"message":"expired","extensions":{"name":"AUTHENTICATION_REQUIRED"}},{"message":"rejected","extensions":{"name":"UNKNOWN_ERROR"}}]}),
                false,
            ),
            (
                "mutation { updateProfile { email } }",
                json!({"errors":[{"message":"expired","path":["updateProfile"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
                true,
            ),
            (
                "query { profile { email } }",
                json!({"errors":[{"message":"expired","path":["profile","email"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}),
                true,
            ),
            (
                "mutation { updateProfile { email } }",
                json!({"name":"AUTHENTICATION_REQUIRED"}),
                false,
            ),
        ] {
            let request = RawHttpRequest {
                method: ApiHttpMethod::Post,
                url: "https://example.invalid/graphql".into(),
                headers: Vec::new(),
                body: Some(json!({"query":document}).to_string().into_bytes()),
                credentials_mode: CredentialsMode::Omit,
            };
            for status in [200, 401] {
                let response = RawHttpResponse {
                    status,
                    headers: Vec::new(),
                    body: response_body.to_string().into_bytes(),
                };
                assert_eq!(
                    response_requires_auth(&request, &response, 0),
                    replay,
                    "{response_body}"
                );
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn non_replayed_responses_survive_refresh_failure_and_large_uploads_move_their_body() {
        use affine_client::auth::{NativeCredential, TokenStamp};
        use std::cell::Cell;

        for len in [8, MAX_AUTH_REPLAY_BODY_BYTES + 1] {
            let request = RawHttpRequest {
                method: ApiHttpMethod::Post,
                url: "https://example.invalid/graphql".into(),
                headers: vec![("authorization".into(), "Bearer old".into())],
                body: Some(vec![0; len]),
                credentials_mode: CredentialsMode::Omit,
            };
            let original_allocation = request.body.as_ref().unwrap().as_ptr();
            let mut sent = 0;
            let renewals = Cell::new(0);
            let body = br#"{"data":{"updateProfile":{"id":"a","email":null}},"errors":[{"message":"expired","path":["updateProfile","email"],"extensions":{"name":"AUTHENTICATION_REQUIRED"}}]}"#;
            let response = exchange_with_native_auth(
                &mut sent,
                request,
                NativeCredential {
                    stamp: TokenStamp {
                        session_epoch: 1,
                        generation: 1,
                    },
                    access_token: "old".into(),
                    access_expires_at_ms: None,
                },
                async |sent: &mut usize, raw: RawHttpRequest| {
                    *sent += 1;
                    if len > MAX_AUTH_REPLAY_BODY_BYTES {
                        assert_eq!(raw.body.as_ref().unwrap().as_ptr(), original_allocation);
                    }
                    Ok(RawHttpResponse {
                        status: 401,
                        headers: Vec::new(),
                        body: body.to_vec(),
                    })
                },
                (
                    |req: &RawHttpRequest, res: &RawHttpResponse| {
                        len > MAX_AUTH_REPLAY_BODY_BYTES || response_requires_auth(req, res, 0)
                    },
                    |graphql, res: &RawHttpResponse| response_signals_auth(graphql, res, 0),
                ),
                async |_| {
                    renewals.set(renewals.get() + 1);
                    Err(RemoteError::TransientNetwork)
                },
                |_, _| panic!("the request cannot be replayed"),
            )
            .await
            .unwrap();
            assert_eq!(response.body, body);
            assert_eq!(response.status, 401);
            assert_eq!(sent, 1);
            assert_eq!(renewals.get(), 1);
        }
    }

    #[test]
    fn multipart_rejects_invalid_padded_filenames() {
        let ctx = ApiRequestContext::native(None);
        let operations = GraphqlRequest {
            operation_name: "setBlob".into(),
            query: "mutation setBlob($blob: Upload!) { setBlob(blob: $blob) }".into(),
            variables: json!({"blob": null}),
        };
        for filename in [
            "notes.txt=",
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0==",
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa1=",
            "../file",
            "line\r\nbreak",
            "quote\"",
            "control\0",
        ] {
            let result = multipart(
                &ctx,
                operations.clone(),
                "blob",
                filename,
                "image/png",
                b"x",
            );
            assert!(
                matches!(result, Err(RemoteError::Protocol(_))),
                "{filename:?}"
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

    #[test]
    fn graphql_endpoint_strips_query_and_fragment_for_auth_classification() {
        for (url, expected) in [
            ("https://app.affine.pro/graphql", true),
            ("https://app.affine.pro/graphql/", true),
            ("https://app.affine.pro/graphql?op=createDoc", true),
            ("https://app.affine.pro/graphql#frag", true),
            ("https://app.affine.pro/graphql/?op=x#frag", true),
            ("/graphql?op=x", true),
            ("https://graphql", false),
            ("https://graphql/", false),
            ("https://graphql?op=query", false),
            ("//graphql", false),
            (
                "https://app.affine.pro/api/workspaces/ws/blobs/graphql",
                false,
            ),
            ("https://app.affine.pro/api/graphql-other", false),
            ("https://app.affine.pro/api/auth?next=/graphql", false),
            ("https://app.affine.pro/graphql/extra", false),
        ] {
            assert_eq!(is_graphql_endpoint(url), expected, "{url}");
        }

        // Bare 401 on a GraphQL mutation with query string must NOT be replayed.
        let mutation = RawHttpRequest {
            method: ApiHttpMethod::Post,
            url: "https://app.affine.pro/graphql?op=createDoc".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: Some(br#"{"query":"mutation { createDoc { id } }"}"#.to_vec()),
            credentials_mode: CredentialsMode::Omit,
        };
        let bare_401 = RawHttpResponse {
            status: 401,
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert!(!response_requires_auth(&mutation, &bare_401, 1_000));

        // 200 GraphQL envelope with auth error must signal auth when URL has query string.
        let gql_200_auth = RawHttpResponse {
            status: 200,
            headers: Vec::new(),
            body: br#"{"data":null,"errors":[{"message":"Unauthorized","extensions":{"status":401,"code":"AUTHENTICATION_REQUIRED"}}]}"#.to_vec(),
        };
        assert!(response_signals_auth(
            is_graphql_endpoint(&mutation.url),
            &gql_200_auth,
            1_000
        ));
    }
}
