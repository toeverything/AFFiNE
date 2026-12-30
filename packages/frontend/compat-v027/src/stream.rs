//! Streamed responses on the server of one account.
//!
//! The adapter adds the credentials of the account (the bound bearer token, or the same-origin
//! cookie on the Web), and sends the request to the origin of that account only. A response
//! without a success status becomes a [`RemoteError`]; the stream of a success status goes to
//! the caller unread.

use affine_client::remote::{
    ByteStream, ByteStreamPort, RemoteError, RemoteFuture, StreamMethod, StreamRequest,
};
use affine_store::AccountScope;

use crate::{
    api_client::{
        ApiHttpMethod, HEADER_AFFINE_VERSION, HEADER_CLIENT_KIND, HEADER_REFRESH_ATTEMPT,
    },
    http::{
        CompatV027Adapter, CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse,
        check_status, protocol,
    },
};

/// The adapter reads at most this much of an error response.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Send one request and give its status, headers, and body chunks as they arrive. The host
/// follows no redirect.
pub trait RawStreamTransport {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream>;
}

/// Headers that only the adapter or the host sets: the credentials and the client headers.
fn is_reserved_header(name: &str) -> bool {
    [
        "authorization",
        "cookie",
        "x-affine-csrf-token",
        HEADER_AFFINE_VERSION,
        HEADER_CLIENT_KIND,
        HEADER_REFRESH_ATTEMPT,
    ]
    .iter()
    .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

impl<T: RawStreamTransport> ByteStreamPort for CompatV027Adapter<T> {
    fn open_stream<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream> {
        Box::pin(async move {
            let url = format!("{}{}", scope.origin, request.path);
            if !request.path.starts_with('/') || !scope.origin.matches_transport_endpoint(&url) {
                return Err(protocol(
                    "A streamed request needs a path on the account server",
                ));
            }
            let credentials_mode = match &self.client {
                HttpClient::Web { origin } if origin == &scope.origin => {
                    CredentialsMode::SameOrigin
                }
                HttpClient::Web { .. } => return Err(RemoteError::PermissionRevoked),
                HttpClient::Native(_) => CredentialsMode::Omit,
            };
            let mut headers = self
                .scoped_context(scope)?
                .base_headers(request.body.is_some() && !has_content_type(&request.headers));
            headers.extend(
                request
                    .headers
                    .into_iter()
                    .filter(|(name, _)| !is_reserved_header(name)),
            );
            let method = match request.method {
                StreamMethod::Get => ApiHttpMethod::Get,
                StreamMethod::Post => ApiHttpMethod::Post,
                StreamMethod::Put => ApiHttpMethod::Put,
            };
            let now_ms = self.now_ms;
            let mut stream = self
                .transport
                .open_stream(RawHttpRequest {
                    method,
                    url,
                    headers,
                    body: request.body,
                    credentials_mode,
                })
                .await?;
            if (200..300).contains(&stream.status) {
                return Ok(stream);
            }
            let response = RawHttpResponse {
                status: stream.status,
                headers: std::mem::take(&mut stream.headers),
                body: error_body(&mut stream).await,
            };
            check_status(&response, now_ms).and(Err(protocol("Remote request failed")))
        })
    }
}

fn has_content_type(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
}

/// At most the first [`MAX_ERROR_BODY`] bytes of an error response. A transfer that fails
/// keeps the bytes before it, so the status still decides the error.
pub(crate) async fn error_body(stream: &mut ByteStream) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY {
        let Ok(Some(chunk)) = stream.next_chunk().await else {
            break;
        };
        let take = (MAX_ERROR_BODY - body.len()).min(chunk.len());
        body.extend_from_slice(&chunk[..take]);
    }
    body
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::VecDeque, rc::Rc};

    use affine_client::remote::{ChunkSource, RemoteResult};
    use affine_store::CanonicalOrigin;

    use super::*;
    use crate::{
        http::{NativeClient, NativePlatform},
        sync::DEFAULT_CLIENT_VERSION,
    };

    const ORIGIN: &str = "https://notes.example.com";

    /// Scripted chunks that count how many the adapter took.
    struct Chunks {
        chunks: VecDeque<RemoteResult<Vec<u8>>>,
        taken: Rc<Cell<usize>>,
    }

    impl ChunkSource for Chunks {
        fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
            let chunk = self.chunks.pop_front().transpose();
            self.taken.set(self.taken.get() + 1);
            Box::pin(async move { chunk })
        }
    }

    #[derive(Default)]
    struct Tape {
        requests: Vec<RawHttpRequest>,
        reply: Option<(u16, Vec<RemoteResult<Vec<u8>>>)>,
        taken: Rc<Cell<usize>>,
    }

    impl Tape {
        fn new(status: u16, chunks: Vec<RemoteResult<Vec<u8>>>) -> Self {
            Self {
                reply: Some((status, chunks)),
                ..Self::default()
            }
        }
    }

    impl RawStreamTransport for Tape {
        fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
            self.requests.push(request);
            let reply = self.reply.take().ok_or_else(|| protocol("unexpected"));
            let taken = self.taken.clone();
            Box::pin(async move {
                let (status, chunks) = reply?;
                Ok(ByteStream::new(
                    status,
                    vec![("Retry-After".into(), "2".into())],
                    Box::new(Chunks {
                        chunks: chunks.into(),
                        taken,
                    }),
                ))
            })
        }
    }

    fn text(text: &str) -> RemoteResult<Vec<u8>> {
        Ok(text.as_bytes().to_vec())
    }

    fn scope(origin: &str, user: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse(origin).unwrap(),
            user_id: user.into(),
        }
    }

    fn native() -> HttpClient {
        HttpClient::Native(NativeClient {
            installation_id: "install-1".into(),
            platform: NativePlatform::Electron,
            device_name: None,
        })
    }

    fn request(method: StreamMethod, path: &str) -> StreamRequest {
        StreamRequest {
            method,
            path: path.into(),
            headers: vec![
                ("accept".into(), "text/event-stream".into()),
                ("Authorization".into(), "Bearer injected".into()),
                ("Cookie".into(), "a=b".into()),
                ("X-Affine-Version".into(), "0.0.1".into()),
                ("x-affine-client-kind".into(), "web".into()),
                ("x-affine-refresh-attempt".into(), "7".into()),
            ],
            body: Some(b"{}".to_vec()),
        }
    }

    async fn drain(stream: &mut ByteStream) -> String {
        let mut text = String::new();
        while let Some(chunk) = stream.next_chunk().await.unwrap() {
            text.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        text
    }

    #[tokio::test]
    async fn streams_carry_their_method_and_the_credentials_of_their_own_account_only() {
        let alice = scope(ORIGIN, "alice");
        let web = || HttpClient::Web {
            origin: alice.origin.clone(),
        };
        let other_web = HttpClient::Web {
            origin: CanonicalOrigin::parse("https://other.example").unwrap(),
        };
        let bob = Some(scope(ORIGIN, "bob"));
        let bad_path = protocol("A streamed request needs a path on the account server");
        let (get, post, put) = (StreamMethod::Get, StreamMethod::Post, StreamMethod::Put);
        let some = Some(alice.clone());
        for (client, bound, method, path, expected) in [
            // The bearer token of the account replaces every credential header of the caller.
            (
                native(),
                some.clone(),
                post,
                "/api/items?x=1",
                Ok(Some("Bearer t")),
            ),
            (
                native(),
                some.clone(),
                put,
                "/api/items/a",
                Ok(Some("Bearer t")),
            ),
            // The Web sends the same-origin cookie and no bearer token.
            (web(), some.clone(), get, "/api/items?x=1", Ok(None)),
            (
                native(),
                None,
                post,
                "/api/items",
                Err(RemoteError::SessionExpired),
            ),
            (
                native(),
                bob,
                post,
                "/api/items",
                Err(RemoteError::SessionExpired),
            ),
            (
                other_web,
                some.clone(),
                post,
                "/api/items",
                Err(RemoteError::PermissionRevoked),
            ),
            (
                native(),
                some.clone(),
                post,
                "@evil.example/api",
                Err(bad_path),
            ),
        ] {
            let is_web = matches!(client, HttpClient::Web { .. });
            let tape = Tape::new(200, vec![text("data: a\n\n"), text("data: b\n\n")]);
            let mut adapter = CompatV027Adapter::new(tape, client, 0);
            if is_web {
                adapter.bind_cookie(bound);
            } else {
                adapter.bind_bearer(bound.map(|scope| (scope, "t".to_owned())));
            }
            let opened = adapter.open_stream(&alice, request(method, path)).await;
            let requests = adapter.into_transport().requests;
            match (opened, expected) {
                (Ok(mut stream), Ok(bearer)) => {
                    assert_eq!(stream.header("RETRY-AFTER"), Some("2"));
                    assert_eq!(drain(&mut stream).await, "data: a\n\ndata: b\n\n");
                    let [sent] = requests.as_slice() else {
                        panic!("{path}")
                    };
                    assert_eq!(sent.url, format!("{ORIGIN}{path}"));
                    let wire = match method {
                        StreamMethod::Get => ApiHttpMethod::Get,
                        StreamMethod::Post => ApiHttpMethod::Post,
                        StreamMethod::Put => ApiHttpMethod::Put,
                    };
                    assert_eq!(sent.method, wire);
                    let header = |name: &str| {
                        sent.headers
                            .iter()
                            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                            .map(|(_, value)| value.as_str())
                            .collect::<Vec<_>>()
                    };
                    let bearer: Vec<_> = bearer.into_iter().collect();
                    assert_eq!(header("authorization"), bearer);
                    assert!(header("cookie").is_empty());
                    assert!(header(HEADER_REFRESH_ATTEMPT).is_empty());
                    assert_eq!(header(HEADER_AFFINE_VERSION), [DEFAULT_CLIENT_VERSION]);
                    let kind = if is_web { "web" } else { "native" };
                    assert_eq!(header(HEADER_CLIENT_KIND), [kind]);
                    assert_eq!(header("accept"), ["text/event-stream"]);
                    assert_eq!(header("content-type"), ["application/json"]);
                    let mode = if is_web {
                        CredentialsMode::SameOrigin
                    } else {
                        CredentialsMode::Omit
                    };
                    assert_eq!(sent.credentials_mode, mode);
                }
                (Err(error), Err(expected)) => {
                    assert_eq!(error, expected, "{path}");
                    assert!(requests.is_empty(), "{path}");
                }
                (opened, expected) => panic!("{path}: {:?} vs {expected:?}", opened.err()),
            }
        }
    }

    #[tokio::test]
    async fn statuses_outside_2xx_become_errors_from_a_bounded_and_possibly_broken_body() {
        let alice = scope(ORIGIN, "alice");
        let half = || Ok(vec![b' '; MAX_ERROR_BODY / 2]);
        let limited = RemoteError::RateLimited {
            retry_after_ms: Some(2_000),
        };
        let lost = Err(RemoteError::TransientNetwork);
        // The status, the body chunks, the error, and how many chunks the adapter took.
        for (status, chunks, expected, taken) in [
            (401, vec![], RemoteError::SessionExpired, 1),
            (
                403,
                vec![text(r#"{"name":"#), text(r#""ACTION_FORBIDDEN"}"#)],
                RemoteError::PermissionRevoked,
                3,
            ),
            (503, vec![], RemoteError::TransientNetwork, 1),
            // A redirect is not followed: it fails like any other unexpected status.
            (302, vec![], protocol("Remote request failed"), 1),
            // A broken body keeps the status and its headers.
            (
                401,
                vec![text("{"), lost.clone()],
                RemoteError::SessionExpired,
                2,
            ),
            (429, vec![lost], limited, 1),
            // The adapter stops at the limit and leaves the rest of the body unread.
            (
                403,
                vec![half(), half(), text("unread")],
                RemoteError::PermissionRevoked,
                2,
            ),
        ] {
            let tape = Tape::new(status, chunks);
            let taken_now = tape.taken.clone();
            let mut adapter = CompatV027Adapter::new(tape, native(), 0);
            adapter.bind_bearer(Some((alice.clone(), "t".into())));
            let opened = adapter
                .open_stream(&alice, request(StreamMethod::Post, "/api/items"))
                .await;
            assert_eq!(opened.err(), Some(expected), "{status}");
            assert_eq!(taken_now.get(), taken, "{status}");
        }
    }
}
