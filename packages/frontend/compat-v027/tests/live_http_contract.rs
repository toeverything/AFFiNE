#![cfg(not(target_family = "wasm"))]

use std::{
    io::Write,
    process::{Command, Stdio},
};

use affine_client::remote::{
    BlobPort, CatalogPort, LoginExchange, LoginMethod, RefreshAttempt, RefreshCredential,
    RemoteError, RemoteFuture, SessionCredentials, SessionPort,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{
        CredentialsMode, HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse,
        RawHttpTransport,
    },
};
use affine_store::{CanonicalOrigin, blob::compute_blob_key, workspace_db::WorkspaceRootDoc};
use url::Url;

const INSTALLATION: &str = "550e8400-e29b-41d4-a716-446655440000";
const ATTEMPT: &str = "550e8400-e29b-41d4-a716-446655440001";

struct CurlTransport {
    lose_next_refresh: bool,
}

impl RawHttpTransport for CurlTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(async move {
            assert_eq!(request.credentials_mode, CredentialsMode::Omit);
            let method = match request.method {
                // `--request HEAD` waits for a body that never comes.
                ApiHttpMethod::Head => None,
                ApiHttpMethod::Get => Some("GET"),
                ApiHttpMethod::Post => Some("POST"),
                ApiHttpMethod::Delete => Some("DELETE"),
                ApiHttpMethod::Options => Some("OPTIONS"),
                ApiHttpMethod::Put => Some("PUT"),
            };
            let mut curl = Command::new("curl");
            curl.args([
                "--disable",
                "--silent",
                "--show-error",
                "--max-time",
                "20",
                "--include",
                "--http1.1",
                "--url",
                &request.url,
            ]);
            match method {
                Some(method) => curl.args(["--request", method]),
                None => curl.arg("--head"),
            };
            for (name, value) in request.headers {
                curl.args(["--header", &format!("{name}: {value}")]);
            }
            if request.body.is_some() {
                curl.args(["--data-binary", "@-"]);
            }
            let mut child = curl
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|_| RemoteError::TransientNetwork)?;
            if let Some(body) = request.body {
                child
                    .stdin
                    .take()
                    .expect("curl stdin")
                    .write_all(&body)
                    .map_err(|_| RemoteError::TransientNetwork)?;
            }
            let output = child
                .wait_with_output()
                .map_err(|_| RemoteError::TransientNetwork)?;
            if !output.status.success() {
                return Err(RemoteError::TransientNetwork);
            }
            let split = output
                .stdout
                .windows(4)
                .position(|b| b == b"\r\n\r\n")
                .expect("HTTP header delimiter");
            let head = std::str::from_utf8(&output.stdout[..split]).expect("HTTP headers");
            let mut lines = head.split("\r\n");
            let status = lines
                .next()
                .unwrap()
                .split_ascii_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .expect("HTTP status");
            let headers = lines
                .filter_map(|line| line.split_once(':'))
                .map(|(name, value)| (name.into(), value.trim().into()))
                .collect();
            if (200..300).contains(&status)
                && request.url.ends_with("/api/auth/session/refresh")
                && self.lose_next_refresh
            {
                self.lose_next_refresh = false;
                return Err(RemoteError::TransientNetwork);
            }
            Ok(RawHttpResponse {
                status,
                headers,
                body: output.stdout[split + 4..].to_vec(),
            })
        })
    }
}

#[tokio::test]
#[ignore = "requires the isolated TS server with the fixture account"]
async fn native_refresh_replay_and_multipart_on_ts() {
    native_refresh_replay_and_multipart("AFFINE_COMPAT_TS_URL").await;
}

#[tokio::test]
#[ignore = "requires the isolated Rust server with the fixture account"]
async fn native_refresh_replay_and_multipart_on_rust() {
    native_refresh_replay_and_multipart("AFFINE_COMPAT_RUST_URL").await;
}

async fn native_refresh_replay_and_multipart(variable: &str) {
    let endpoint = std::env::var(variable).expect(variable);
    let url = Url::parse(&endpoint).expect("fixture endpoint");
    assert!(matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]")
    ));
    let origin = CanonicalOrigin::parse(&endpoint).unwrap();
    let mut adapter = CompatV027Adapter::new(
        CurlTransport {
            lose_next_refresh: true,
        },
        HttpClient::Native(NativeClient {
            installation_id: INSTALLATION.into(),
            platform: NativePlatform::Electron,
            device_name: Some("Contract test".into()),
        }),
        1_800_000_000_000,
    );
    let email = "alice@example.com";
    let preflight = adapter
        .preflight(&origin, email, None)
        .await
        .expect(variable);
    assert!(
        preflight.methods.contains(&LoginMethod::Password),
        "{variable}"
    );
    let signed_in = adapter
        .exchange(
            &origin,
            LoginExchange::Password {
                login: email.into(),
                password: "Example-only-fixture-password".into(),
            },
        )
        .await
        .expect(variable);
    let SessionCredentials::Tokens { refresh_token, .. } = signed_in.credentials else {
        panic!("{variable} omitted native tokens");
    };
    let refresh = || RefreshAttempt {
        refresh_attempt_id: ATTEMPT.into(),
        credential: RefreshCredential::RefreshToken(refresh_token.clone()),
    };
    assert!(
        matches!(
            adapter.refresh(&signed_in.scope, refresh()).await,
            Err(RemoteError::TransientNetwork)
        ),
        "{variable}"
    );
    let rotated = adapter
        .refresh(&signed_in.scope, refresh())
        .await
        .expect(variable);
    assert_eq!(rotated.session.id, signed_in.session.id, "{variable}");
    let SessionCredentials::Tokens {
        access_token,
        refresh_token: rotated_token,
        ..
    } = rotated.credentials
    else {
        panic!("{variable} omitted rotated tokens");
    };
    assert_ne!(rotated_token, refresh_token, "{variable}");
    adapter.bind_bearer(Some((rotated.scope.clone(), access_token)));
    let scope = &rotated.scope;
    assert_eq!(
        adapter
            .account_profile(scope)
            .await
            .expect(variable)
            .email
            .as_deref(),
        Some(email)
    );
    let mut root = WorkspaceRootDoc::new("fixture-root", 15);
    root.initialize_meta().unwrap();
    let workspace = adapter
        .create_workspace(scope, "Fixture", Some(root.encode_update_v1().unwrap()))
        .await
        .expect(variable);
    assert!(!workspace.read_only, "{variable}");
    assert!(
        adapter
            .list_workspaces(scope)
            .await
            .expect(variable)
            .iter()
            .any(|item| item.id == workspace.id)
    );
    let bytes = b"AFFiNE compatibility fixture".to_vec();
    let key = compute_blob_key(&bytes);
    adapter
        .upload(scope, &workspace.id, &key, "text/plain", bytes)
        .await
        .expect(variable);
    assert!(
        adapter
            .list_blobs(scope, &workspace.id, 20, None)
            .await
            .expect(variable)
            .iter()
            .any(|item| item.key == key)
    );
    adapter
        .delete(scope, &workspace.id, &key)
        .await
        .expect(variable);
    adapter
        .delete_workspace(scope, &workspace.id)
        .await
        .expect(variable);
    adapter
        .sign_out(scope, &rotated.session.id)
        .await
        .expect(variable);
    println!("{variable}: native exchange, refresh replay, catalog, and multipart passed");
}
