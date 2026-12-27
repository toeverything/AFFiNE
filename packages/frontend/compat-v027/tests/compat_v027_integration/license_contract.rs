use std::collections::VecDeque;

use affine_client::remote::{
    BillingInterval, DEFAULT_LICENSE_FILENAME, LicenseMutationError, LicensePort, LicenseVariant,
    MAX_LICENSE_FILE_BYTES, RemoteError, RemoteFuture, RemoteResult, WorkspaceLicense,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse, RawHttpTransport},
};
use affine_store::AccountScope;
use serde_json::{Value, json};

const ORIGIN: &str = "https://example.com";
const INSTALLED_AT: &str = "2025-01-02T03:04:05.000Z";
const INSTALLED_MS: i64 = 1_735_787_045_000;
const VALIDATED_AT: &str = "2025-01-15T12:00:00.000Z";
const VALIDATED_MS: i64 = 1_736_942_400_000;
const EXPIRED_AT: &str = "2025-02-02T03:04:05.000Z";
const EXPIRED_MS: i64 = 1_738_465_445_000;

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    replies: VecDeque<RemoteResult<RawHttpResponse>>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        self.requests.push(request);
        let reply = self.replies.pop_front().expect("unexpected HTTP request");
        Box::pin(async { reply })
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn web(
    replies: impl IntoIterator<Item = RemoteResult<RawHttpResponse>>,
) -> CompatV027Adapter<Tape> {
    let scope = scope();
    let mut adapter = CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web {
            origin: scope.origin.clone(),
        },
        0,
    );
    adapter.bind_cookie(Some(scope));
    adapter
}

fn ok_data(value: Value) -> RemoteResult<RawHttpResponse> {
    Ok(RawHttpResponse {
        status: 200,
        headers: vec![],
        body: json!({ "data": value }).to_string().into_bytes(),
    })
}

fn graphql_error(status: u16, extensions: Value, message: &str) -> RemoteResult<RawHttpResponse> {
    Ok(RawHttpResponse {
        status,
        headers: vec![],
        body: json!({
            "errors": [{
                "message": message,
                "extensions": extensions,
            }]
        })
        .to_string()
        .into_bytes(),
    })
}

fn sample_wire_license() -> Value {
    json!({
        "quantity": 10,
        "recurring": "Yearly",
        "installedAt": INSTALLED_AT,
        "validatedAt": VALIDATED_AT,
        "expiredAt": EXPIRED_AT,
        "variant": "Onetime"
    })
}

fn sample_license() -> WorkspaceLicense {
    WorkspaceLicense {
        quantity: 10,
        interval: BillingInterval::Year,
        installed_at_ms: INSTALLED_MS,
        validated_at_ms: VALIDATED_MS,
        expired_at_ms: Some(EXPIRED_MS),
        variant: Some(LicenseVariant::Onetime),
        activation_mode: None,
        scope: None,
        organization: None,
        read_only: false,
    }
}

struct ParsedMultipart {
    operations: Value,
    map: Value,
    filename: String,
    content_type: String,
    file_bytes: Vec<u8>,
}

fn parse_multipart_request(request: &RawHttpRequest) -> ParsedMultipart {
    assert_eq!(request.method, ApiHttpMethod::Post);
    assert_eq!(request.url, format!("{ORIGIN}/graphql"));
    assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);

    let header = request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .expect("multipart content-type header");
    let boundary = header
        .strip_prefix("multipart/form-data; boundary=")
        .expect("multipart boundary prefix");

    let body = request.body.as_deref().expect("multipart request body");
    let delimiter = format!("--{boundary}").into_bytes();
    let mut offsets = Vec::new();
    let mut pos = 0;
    while pos + delimiter.len() <= body.len() {
        if &body[pos..pos + delimiter.len()] == delimiter.as_slice() {
            offsets.push(pos);
            pos += delimiter.len();
        } else {
            pos += 1;
        }
    }
    assert_eq!(
        offsets.len(),
        4,
        "expected 3 multipart parts and closing boundary"
    );
    let closing = &body[offsets[3] + delimiter.len()..];
    assert_eq!(closing, b"--\r\n");

    let mut operations = None;
    let mut map = None;
    let mut filename = None;
    let mut content_type = None;
    let mut file_bytes = None;

    for pair in offsets.windows(2) {
        let mut part = &body[pair[0] + delimiter.len()..pair[1]];
        part = part.strip_prefix(b"\r\n").expect("part leading CRLF");
        part = part.strip_suffix(b"\r\n").expect("part trailing CRLF");
        let split = part
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("part header/body separator");
        let headers_str = std::str::from_utf8(&part[..split]).expect("utf8 part headers");
        let payload = &part[split + 4..];

        if headers_str.contains("name=\"operations\"") {
            operations = Some(serde_json::from_slice(payload).expect("operations JSON"));
        } else if headers_str.contains("name=\"map\"") {
            map = Some(serde_json::from_slice(payload).expect("map JSON"));
        } else if headers_str.contains("name=\"0\"") {
            let disposition = headers_str
                .lines()
                .find(|line| line.starts_with("Content-Disposition:"))
                .expect("file Content-Disposition");
            let parsed_filename = disposition
                .split("filename=\"")
                .nth(1)
                .and_then(|rest| rest.strip_suffix('"'))
                .expect("filename attribute");
            let ct = headers_str
                .lines()
                .find_map(|line| line.strip_prefix("Content-Type: "))
                .expect("file Content-Type");
            filename = Some(parsed_filename.to_owned());
            content_type = Some(ct.to_owned());
            file_bytes = Some(payload.to_vec());
        } else {
            panic!("unexpected multipart part: {headers_str}");
        }
    }

    ParsedMultipart {
        operations: operations.expect("operations part"),
        map: map.expect("map part"),
        filename: filename.expect("file part filename"),
        content_type: content_type.expect("file part content-type"),
        file_bytes: file_bytes.expect("file part bytes"),
    }
}

#[tokio::test]
async fn activate_trims_inputs_validates_locally_and_maps_license_errors_without_leaking_key() {
    let scope = scope();
    let secret_key = "SECRET-LICENSE-KEY-987654321";
    let mut adapter = web([
        ok_data(json!({ "activateLicense": sample_wire_license() })),
        graphql_error(
            403,
            json!({
                "name": "WORKSPACE_LICENSE_ALREADY_EXISTS",
                "type": "ACTION_FORBIDDEN",
                "status": 403
            }),
            "Workspace already has a license applied.",
        ),
        graphql_error(
            400,
            json!({
                "name": "LICENSE_EXPIRED",
                "type": "BAD_REQUEST",
                "status": 400
            }),
            "License has expired.",
        ),
        graphql_error(
            400,
            json!({
                "name": "INVALID_LICENSE_TO_ACTIVATE",
                "type": "BAD_REQUEST",
                "status": 400,
                "data": { "reason": format!("bad key {secret_key}") }
            }),
            &format!("Invalid license to activate. {secret_key}"),
        ),
        graphql_error(
            200,
            json!({
                "name": "license_not_found",
                "type": "RESOURCE_NOT_FOUND",
                "status": 404
            }),
            "License not found.",
        ),
    ]);

    assert_eq!(
        adapter
            .activate_workspace_license(&scope, "  ", secret_key)
            .await,
        Err(LicenseMutationError::EmptyWorkspaceId)
    );
    assert_eq!(
        adapter
            .activate_workspace_license(&scope, "ws-1", " \t\r\n ")
            .await,
        Err(LicenseMutationError::EmptyLicenseKey)
    );
    assert!(adapter.into_transport().requests.is_empty());

    let mut adapter = web([
        ok_data(json!({ "activateLicense": sample_wire_license() })),
        graphql_error(
            403,
            json!({
                "name": "WORKSPACE_LICENSE_ALREADY_EXISTS",
                "type": "ACTION_FORBIDDEN",
                "status": 403
            }),
            "Workspace already has a license applied.",
        ),
        graphql_error(
            400,
            json!({
                "name": "LICENSE_EXPIRED",
                "type": "BAD_REQUEST",
                "status": 400
            }),
            "License has expired.",
        ),
        graphql_error(
            400,
            json!({
                "name": "INVALID_LICENSE_TO_ACTIVATE",
                "type": "BAD_REQUEST",
                "status": 400,
                "data": { "reason": format!("bad key {secret_key}") }
            }),
            &format!("Invalid license to activate. {secret_key}"),
        ),
        graphql_error(
            200,
            json!({
                "name": "license_not_found",
                "type": "RESOURCE_NOT_FOUND",
                "status": 404
            }),
            "License not found.",
        ),
    ]);

    let activated = adapter
        .activate_workspace_license(&scope, " ws-1 ", &format!("  {secret_key}\n"))
        .await
        .unwrap();
    assert_eq!(activated, sample_license());

    let error_cases = [
        LicenseMutationError::AlreadyExists,
        LicenseMutationError::Expired,
        LicenseMutationError::InvalidLicense,
        LicenseMutationError::NotFound,
    ];
    for expected in error_cases {
        let err = adapter
            .activate_workspace_license(&scope, "ws-1", secret_key)
            .await
            .unwrap_err();
        assert_eq!(err, expected);
        assert!(!err.to_string().contains(secret_key));
        assert!(!format!("{err:?}").contains(secret_key));
    }

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    assert_eq!(tape.requests.len(), 5);
    let first_body: Value =
        serde_json::from_slice(tape.requests[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(first_body["operationName"], "activateLicense");
    assert_eq!(
        first_body["variables"],
        json!({ "workspaceId": "ws-1", "license": secret_key })
    );
}

#[tokio::test]
async fn install_encodes_multipart_sanitizes_filenames_and_enforces_local_size_bounds() {
    let scope = scope();
    let mut local_only = web([]);
    assert_eq!(
        local_only
            .install_workspace_license(&scope, "", "team.lic", b"payload")
            .await,
        Err(LicenseMutationError::EmptyWorkspaceId)
    );
    assert_eq!(
        local_only
            .install_workspace_license(&scope, "ws-1", "team.lic", &[])
            .await,
        Err(LicenseMutationError::EmptyLicenseFile)
    );
    let oversized = vec![0xAB_u8; MAX_LICENSE_FILE_BYTES + 1];
    assert_eq!(
        local_only
            .install_workspace_license(&scope, "ws-1", "team.lic", &oversized)
            .await,
        Err(LicenseMutationError::LicenseFileTooLarge)
    );
    assert!(local_only.into_transport().requests.is_empty());

    let payload_one = b"\x00\xff\r\n--affine-license-binary-payload".to_vec();
    let payload_two = vec![0x5A_u8; 64];
    let mut adapter = web([
        ok_data(json!({ "installLicense": sample_wire_license() })),
        ok_data(json!({ "installLicense": sample_wire_license() })),
        graphql_error(
            400,
            json!({
                "name": "INVALID_LICENSE_TO_ACTIVATE",
                "type": "BAD_REQUEST",
                "status": 400
            }),
            "Invalid license payload.",
        ),
    ]);

    assert_eq!(
        adapter
            .install_workspace_license(
                &scope,
                "ws-1",
                "/tmp/evil\"\r\nX-Inject: 1.lic",
                &payload_one,
            )
            .await
            .unwrap(),
        sample_license()
    );
    assert_eq!(
        adapter
            .install_workspace_license(&scope, "ws-1", " \r\n\"\" ", &payload_two)
            .await
            .unwrap(),
        sample_license()
    );
    assert_eq!(
        adapter
            .install_workspace_license(&scope, "ws-1", "team.lic", &payload_two)
            .await,
        Err(LicenseMutationError::InvalidLicense)
    );

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    assert_eq!(tape.requests.len(), 3);

    let first = parse_multipart_request(&tape.requests[0]);
    assert_eq!(first.operations["operationName"], "installLicense");
    assert_eq!(
        first.operations["variables"],
        json!({ "workspaceId": "ws-1", "license": null })
    );
    assert!(
        first.operations["query"]
            .as_str()
            .unwrap()
            .contains("mutation installLicense($workspaceId: String!, $license: Upload!)")
    );
    assert_eq!(first.map, json!({ "0": ["variables.license"] }));
    assert_eq!(first.filename, "evilX-Inject1.lic");
    assert_eq!(first.content_type, "application/octet-stream");
    assert_eq!(first.file_bytes, payload_one);

    let second = parse_multipart_request(&tape.requests[1]);
    assert_eq!(second.filename, DEFAULT_LICENSE_FILENAME);
    assert_eq!(second.file_bytes, payload_two);
}

#[tokio::test]
async fn deactivate_requires_true_receipt_and_maps_not_found() {
    let scope = scope();
    let mut local_only = web([]);
    assert_eq!(
        local_only.deactivate_workspace_license(&scope, "  ").await,
        Err(LicenseMutationError::EmptyWorkspaceId)
    );
    assert!(local_only.into_transport().requests.is_empty());

    let mut adapter = web([
        ok_data(json!({ "deactivateLicense": true })),
        ok_data(json!({ "deactivateLicense": false })),
        ok_data(json!({ "deactivateLicense": null })),
        ok_data(json!({})),
        graphql_error(
            404,
            json!({
                "name": "LICENSE_NOT_FOUND",
                "type": "RESOURCE_NOT_FOUND",
                "status": 404
            }),
            "License not found.",
        ),
    ]);

    adapter
        .deactivate_workspace_license(&scope, "ws-1")
        .await
        .unwrap();
    for _ in 0..3 {
        assert!(matches!(
            adapter.deactivate_workspace_license(&scope, "ws-1").await,
            Err(LicenseMutationError::Remote(RemoteError::Protocol(_)))
        ));
    }
    assert_eq!(
        adapter.deactivate_workspace_license(&scope, "ws-1").await,
        Err(LicenseMutationError::NotFound)
    );

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    let first_body: Value =
        serde_json::from_slice(tape.requests[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(first_body["operationName"], "deactivateLicense");
    assert_eq!(first_body["variables"], json!({ "workspaceId": "ws-1" }));
}

#[tokio::test]
async fn auth_permission_and_network_errors_preserve_remote_error_classification() {
    let scope = scope();
    let mut adapter = web([
        graphql_error(
            401,
            json!({
                "name": "AUTHENTICATION_REQUIRED",
                "type": "AUTHENTICATION_REQUIRED",
                "status": 401
            }),
            "Authentication required.",
        ),
        graphql_error(
            403,
            json!({
                "name": "NO_PERMISSION",
                "type": "ACTION_FORBIDDEN",
                "status": 403
            }),
            "No permission.",
        ),
        Err(RemoteError::TransientNetwork),
    ]);

    assert_eq!(
        adapter
            .activate_workspace_license(&scope, "ws-1", "license-key")
            .await,
        Err(LicenseMutationError::Remote(RemoteError::SessionExpired))
    );
    assert_eq!(
        adapter
            .install_workspace_license(&scope, "ws-1", "team.lic", b"bytes")
            .await,
        Err(LicenseMutationError::Remote(RemoteError::PermissionRevoked))
    );
    assert_eq!(
        adapter.deactivate_workspace_license(&scope, "ws-1").await,
        Err(LicenseMutationError::Remote(RemoteError::TransientNetwork))
    );

    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty());
    assert_eq!(tape.requests.len(), 3);
}
