//! Frozen `v0.27.5` `POST /api/worker/link-preview` client adapter.

use affine_client::remote::{
    LinkPreview, LinkPreviewPort, RemoteError, RemoteFuture, RemoteResult, sanitize_web_url,
};
use affine_store::CanonicalOrigin;
use serde_json::{Map, Value, json};

use crate::{
    api_client::ApiHttpMethod,
    http::{
        CompatV027Adapter, CredentialsMode, HttpClient, NativePlatform, RawHttpRequest,
        RawHttpResponse, check_status, decode_json, protocol,
    },
    stream::{RawStreamTransport, error_body},
};

const LINK_PREVIEW_PATH: &str = "/api/worker/link-preview";
const MAX_LINK_PREVIEW_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const DESKTOP_REFERER: &str = "assets://./";
const MOBILE_REFERER: &str = "capacitor://localhost/";

fn optional_text(obj: &Map<String, Value>, key: &str) -> Option<String> {
    let trimmed = obj.get(key)?.as_str()?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn first_valid_web_url(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(sanitize_web_url)
}

fn decode_link_preview_body(body: &[u8]) -> RemoteResult<LinkPreview> {
    if body.len() > MAX_LINK_PREVIEW_RESPONSE_BYTES {
        return Err(protocol("Link preview response too large"));
    }
    let value: Value = decode_json(body)?;
    let obj = value
        .as_object()
        .ok_or_else(|| protocol("Invalid link preview payload"))?;
    if obj
        .get("url")
        .and_then(Value::as_str)
        .and_then(sanitize_web_url)
        .is_none()
    {
        return Err(protocol("Invalid link preview URL"));
    }
    Ok(LinkPreview {
        title: optional_text(obj, "title"),
        description: optional_text(obj, "description"),
        site_name: optional_text(obj, "siteName"),
        icon: first_valid_web_url(obj, "favicons"),
        image: first_valid_web_url(obj, "images"),
    })
}

impl<T: RawStreamTransport> CompatV027Adapter<T> {
    fn link_preview_request(
        &self,
        origin: &CanonicalOrigin,
        target_url: &str,
    ) -> RemoteResult<RawHttpRequest> {
        if let HttpClient::Web { origin: web_origin } = &self.client
            && web_origin != origin
        {
            return Err(RemoteError::PermissionRevoked);
        }
        let mut headers = self.context().base_headers(true);
        if let HttpClient::Native(native) = &self.client {
            let referer = match native.platform {
                NativePlatform::Electron => DESKTOP_REFERER,
                NativePlatform::Ios | NativePlatform::Android => MOBILE_REFERER,
            };
            headers.push(("referer".to_string(), referer.to_string()));
        }
        let body = serde_json::to_vec(&json!({ "url": target_url }))
            .map_err(|error| protocol(&error.to_string()))?;
        Ok(RawHttpRequest {
            method: ApiHttpMethod::Post,
            url: format!("{origin}{LINK_PREVIEW_PATH}"),
            headers,
            body: Some(body),
            credentials_mode: CredentialsMode::Omit,
        })
    }
}

impl<T: RawStreamTransport> LinkPreviewPort for CompatV027Adapter<T> {
    fn fetch_link_preview<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        url: &'a str,
    ) -> RemoteFuture<'a, LinkPreview> {
        Box::pin(async move {
            let Some(target_url) = sanitize_web_url(url) else {
                return Ok(LinkPreview::default());
            };
            let request = self.link_preview_request(origin, &target_url)?;
            let now_ms = self.now_ms;
            let mut stream = self.transport.open_stream(request).await?;
            if !(200..300).contains(&stream.status) {
                let status = stream.status;
                let headers = std::mem::take(&mut stream.headers);
                let body = if matches!(status, 408 | 429 | 500..=599) {
                    Vec::new()
                } else {
                    error_body(&mut stream).await
                };
                drop(stream);
                let response = RawHttpResponse {
                    status,
                    headers,
                    body,
                };
                return check_status(&response, now_ms).and(Err(protocol("Remote request failed")));
            }
            let mut body = Vec::new();
            while let Some(chunk) = stream.next_chunk().await? {
                if body.len().saturating_add(chunk.len()) > MAX_LINK_PREVIEW_RESPONSE_BYTES {
                    drop(stream);
                    return Err(protocol("Link preview response too large"));
                }
                body.extend_from_slice(&chunk);
            }
            decode_link_preview_body(&body)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::VecDeque, rc::Rc};

    use affine_client::remote::{
        ByteStream, ChunkSource, LinkPreview, LinkPreviewPort, RemoteError, RemoteFuture,
        RemoteResult,
    };
    use affine_store::CanonicalOrigin;
    use serde_json::json;

    use crate::{
        api_client::{ApiHttpMethod, HEADER_AFFINE_VERSION, HEADER_CLIENT_KIND},
        http::{
            CompatV027Adapter, CredentialsMode, HttpClient, NativeClient, NativePlatform,
            RawHttpRequest, protocol,
        },
        stream::RawStreamTransport,
    };

    use super::{DESKTOP_REFERER, MAX_LINK_PREVIEW_RESPONSE_BYTES, MOBILE_REFERER};

    struct MockChunks {
        chunks: VecDeque<RemoteResult<Vec<u8>>>,
        taken: Rc<Cell<usize>>,
        dropped: Rc<Cell<bool>>,
    }

    impl Drop for MockChunks {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    impl ChunkSource for MockChunks {
        fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
            let chunk = self.chunks.pop_front().transpose();
            self.taken.set(self.taken.get() + 1);
            Box::pin(async move { chunk })
        }
    }

    struct MockStreamReply {
        status: u16,
        headers: Vec<(String, String)>,
        chunks: Vec<RemoteResult<Vec<u8>>>,
        taken: Rc<Cell<usize>>,
        dropped: Rc<Cell<bool>>,
    }

    impl MockStreamReply {
        fn new(
            status: u16,
            headers: Vec<(String, String)>,
            chunks: Vec<RemoteResult<Vec<u8>>>,
        ) -> Self {
            Self {
                status,
                headers,
                chunks,
                taken: Rc::new(Cell::new(0)),
                dropped: Rc::new(Cell::new(false)),
            }
        }
    }

    struct MockStreamTransport {
        recorded: Vec<RawHttpRequest>,
        replies: VecDeque<RemoteResult<MockStreamReply>>,
    }

    impl MockStreamTransport {
        fn new(replies: impl IntoIterator<Item = RemoteResult<MockStreamReply>>) -> Self {
            Self {
                recorded: Vec::new(),
                replies: replies.into_iter().collect(),
            }
        }
    }

    impl RawStreamTransport for MockStreamTransport {
        fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
            self.recorded.push(request);
            let next = self
                .replies
                .pop_front()
                .unwrap_or_else(|| Err(RemoteError::TransientNetwork));
            Box::pin(async move {
                let reply = next?;
                Ok(ByteStream::new(
                    reply.status,
                    reply.headers,
                    Box::new(MockChunks {
                        chunks: reply.chunks.into(),
                        taken: reply.taken,
                        dropped: reply.dropped,
                    }),
                ))
            })
        }
    }

    fn header_value<'a>(request: &'a RawHttpRequest, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn ok_json(body: serde_json::Value) -> RemoteResult<MockStreamReply> {
        Ok(MockStreamReply::new(
            200,
            vec![("content-type".into(), "application/json".into())],
            vec![Ok(serde_json::to_vec(&body).expect("json body"))],
        ))
    }

    fn native_client(platform: NativePlatform) -> HttpClient {
        HttpClient::Native(NativeClient {
            installation_id: "inst".into(),
            platform,
            device_name: None,
        })
    }

    #[tokio::test]
    async fn fetch_link_preview_sets_platform_headers_normalizes_urls_and_omits_credentials() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let cases = [
            (
                HttpClient::Web {
                    origin: origin.clone(),
                },
                "web",
                None,
            ),
            (
                native_client(NativePlatform::Electron),
                "native",
                Some(DESKTOP_REFERER),
            ),
            (
                native_client(NativePlatform::Ios),
                "native",
                Some(MOBILE_REFERER),
            ),
            (
                native_client(NativePlatform::Android),
                "native",
                Some(MOBILE_REFERER),
            ),
        ];

        for (client, expected_kind, expected_referer) in cases {
            let transport = MockStreamTransport::new([ok_json(json!({
                "url": "https://例子.测试/文章",
                "title": "  Example Title  ",
                "siteName": "Example",
                "description": "  Summary text  ",
                "favicons": ["javascript:alert(1)", "https://例子.测试/图"],
                "images": ["https://999.1.1.1/bad", "https://cdn.example.com/good.png"],
            }))]);
            let mut adapter = CompatV027Adapter::new(transport, client, 1_000);
            let preview = adapter
                .fetch_link_preview(&origin, "HTTPS://Example.COM/path")
                .await
                .expect("preview");

            assert_eq!(
                preview,
                LinkPreview {
                    title: Some("Example Title".into()),
                    description: Some("Summary text".into()),
                    site_name: Some("Example".into()),
                    icon: Some("https://xn--fsqu00a.xn--0zwm56d/%E5%9B%BE".into()),
                    image: Some("https://cdn.example.com/good.png".into()),
                }
            );

            let transport = adapter.into_transport();
            assert_eq!(transport.recorded.len(), 1);
            let req = &transport.recorded[0];
            assert_eq!(req.method, ApiHttpMethod::Post);
            assert_eq!(req.url, "https://app.affine.pro/api/worker/link-preview");
            assert_eq!(req.credentials_mode, CredentialsMode::Omit);
            assert_eq!(header_value(req, HEADER_CLIENT_KIND), Some(expected_kind));
            assert!(header_value(req, HEADER_AFFINE_VERSION).is_some());
            assert_eq!(header_value(req, "content-type"), Some("application/json"));
            assert_eq!(header_value(req, "authorization"), None);
            assert_eq!(header_value(req, "origin"), None);
            assert_eq!(header_value(req, "referer"), expected_referer);
            let sent: serde_json::Value =
                serde_json::from_slice(req.body.as_deref().expect("body")).expect("json");
            assert_eq!(sent, json!({ "url": "https://example.com/path" }));
        }
    }

    #[tokio::test]
    async fn fetch_link_preview_skips_non_web_urls_without_sending_http() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let transport = MockStreamTransport::new([]);
        let mut adapter =
            CompatV027Adapter::new(transport, native_client(NativePlatform::Electron), 1_000);

        for invalid in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///tmp/a",
            "/local/doc",
            "https://999.1.1.1/bad",
        ] {
            let preview = adapter
                .fetch_link_preview(&origin, invalid)
                .await
                .expect("empty preview");
            assert!(preview.is_empty(), "invalid={invalid:?}");
        }
        assert!(adapter.into_transport().recorded.is_empty());
    }

    #[tokio::test]
    async fn fetch_link_preview_enforces_streaming_bounds_and_cancels_on_oversize_or_error() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let one_mib = 1024 * 1024;

        // 1. Exact 4 MiB valid JSON payload succeeds.
        let prefix = br#"{"url":"https://example.com","title":""#;
        let suffix = br#""}"#;
        let pad_len = MAX_LINK_PREVIEW_RESPONSE_BYTES - prefix.len() - suffix.len();
        let mut exact_4mib = Vec::with_capacity(MAX_LINK_PREVIEW_RESPONSE_BYTES);
        exact_4mib.extend_from_slice(prefix);
        exact_4mib.resize(prefix.len() + pad_len, b'a');
        exact_4mib.extend_from_slice(suffix);
        assert_eq!(exact_4mib.len(), MAX_LINK_PREVIEW_RESPONSE_BYTES);
        let exact_chunks: Vec<RemoteResult<Vec<u8>>> =
            exact_4mib.chunks(one_mib).map(|c| Ok(c.to_vec())).collect();
        let exact_reply = MockStreamReply::new(200, vec![], exact_chunks);
        let exact_dropped = exact_reply.dropped.clone();
        let mut adapter = CompatV027Adapter::new(
            MockStreamTransport::new([Ok(exact_reply)]),
            native_client(NativePlatform::Electron),
            1_000,
        );
        let preview = adapter
            .fetch_link_preview(&origin, "https://example.com")
            .await
            .expect("exact 4 MiB succeeds");
        assert_eq!(preview.title.as_deref().map(str::len), Some(pad_len));
        assert!(exact_dropped.get());

        // 2. Oversized 8 x 1 MiB on 200 fails immediately on chunk 5 (0 reads of chunks 6..8)
        //    and drops/cancels the stream.
        let oversize_chunks: Vec<RemoteResult<Vec<u8>>> =
            (0..8).map(|_| Ok(vec![b'x'; one_mib])).collect();
        let oversize_reply = MockStreamReply::new(200, vec![], oversize_chunks);
        let oversize_taken = oversize_reply.taken.clone();
        let oversize_dropped = oversize_reply.dropped.clone();
        let mut adapter = CompatV027Adapter::new(
            MockStreamTransport::new([Ok(oversize_reply)]),
            native_client(NativePlatform::Electron),
            1_000,
        );
        let err = adapter
            .fetch_link_preview(&origin, "https://example.com")
            .await
            .expect_err("oversized stream must fail");
        assert_eq!(err, protocol("Link preview response too large"));
        assert_eq!(oversize_taken.get(), 5, "must stop on 5th 1 MiB chunk");
        assert!(oversize_dropped.get(), "stream must be dropped on oversize");

        // 3. 429 + Retry-After: 10 with 8 x 1 MiB body reads at most 64 KiB (1 chunk),
        //    drops the stream, and preserves Retry-After as RemoteError::RateLimited.
        let limited_chunks: Vec<RemoteResult<Vec<u8>>> =
            (0..8).map(|_| Ok(vec![b' '; one_mib])).collect();
        let limited_reply = MockStreamReply::new(
            429,
            vec![("retry-after".into(), "10".into())],
            limited_chunks,
        );
        let limited_taken = limited_reply.taken.clone();
        let limited_dropped = limited_reply.dropped.clone();
        let mut adapter = CompatV027Adapter::new(
            MockStreamTransport::new([Ok(limited_reply)]),
            native_client(NativePlatform::Electron),
            1_000,
        );
        let err = adapter
            .fetch_link_preview(&origin, "https://example.com")
            .await
            .expect_err("429 must fail");
        assert_eq!(
            err,
            RemoteError::RateLimited {
                retry_after_ms: Some(10_000),
            }
        );
        assert_eq!(
            limited_taken.get(),
            0,
            "429 is decided by status/headers without reading body chunks"
        );
        assert!(limited_dropped.get(), "error stream must be dropped");

        // 4. 429 + Retry-After with a never-resolving first chunk must not hang:
        //    0 chunks read and stream immediately dropped.
        struct PendingChunks {
            taken: Rc<Cell<usize>>,
            dropped: Rc<Cell<bool>>,
        }
        impl Drop for PendingChunks {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }
        impl ChunkSource for PendingChunks {
            fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
                self.taken.set(self.taken.get() + 1);
                Box::pin(std::future::pending())
            }
        }
        struct Pending429Transport {
            taken: Rc<Cell<usize>>,
            dropped: Rc<Cell<bool>>,
        }
        impl RawStreamTransport for Pending429Transport {
            fn open_stream(&mut self, _request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
                let taken = self.taken.clone();
                let dropped = self.dropped.clone();
                Box::pin(async move {
                    Ok(ByteStream::new(
                        429,
                        vec![("retry-after".into(), "10".into())],
                        Box::new(PendingChunks { taken, dropped }),
                    ))
                })
            }
        }
        let pending_taken = Rc::new(Cell::new(0));
        let pending_dropped = Rc::new(Cell::new(false));
        let mut pending_adapter = CompatV027Adapter::new(
            Pending429Transport {
                taken: pending_taken.clone(),
                dropped: pending_dropped.clone(),
            },
            native_client(NativePlatform::Electron),
            1_000,
        );
        let err = pending_adapter
            .fetch_link_preview(&origin, "https://example.com")
            .await
            .expect_err("429 with pending first chunk must resolve immediately");
        assert_eq!(
            err,
            RemoteError::RateLimited {
                retry_after_ms: Some(10_000),
            }
        );
        assert_eq!(pending_taken.get(), 0);
        assert!(pending_dropped.get());
    }

    #[tokio::test]
    async fn fetch_link_preview_handles_http_errors_and_malformed_json() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let cases: Vec<(&str, RemoteResult<MockStreamReply>)> = vec![
            (
                "400 bad request",
                Ok(MockStreamReply::new(
                    400,
                    vec![],
                    vec![Ok(br#"{"message":"Invalid URL"}"#.to_vec())],
                )),
            ),
            (
                "500 server error",
                Ok(MockStreamReply::new(500, vec![], vec![])),
            ),
            ("network error", Err(RemoteError::TransientNetwork)),
            (
                "malformed json",
                Ok(MockStreamReply::new(
                    200,
                    vec![],
                    vec![Ok(b"{not-json".to_vec())],
                )),
            ),
            ("non-object json", ok_json(json!([]))),
            (
                "missing response url",
                ok_json(json!({ "title": "No URL" })),
            ),
            (
                "unsafe response url",
                ok_json(json!({ "url": "javascript:alert(1)", "title": "Bad" })),
            ),
        ];

        for (label, reply) in cases {
            let mut adapter = CompatV027Adapter::new(
                MockStreamTransport::new([reply]),
                native_client(NativePlatform::Electron),
                1_000,
            );
            let result = adapter
                .fetch_link_preview(&origin, "https://example.com")
                .await;
            assert!(result.is_err(), "expected error for case {label}");
        }
    }

    #[tokio::test]
    async fn fetch_link_preview_handles_sparse_payload_and_web_cross_origin_guard() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let other = CanonicalOrigin::parse("https://selfhosted.example").expect("other");

        let mut adapter = CompatV027Adapter::new(
            MockStreamTransport::new([ok_json(json!({
                "url": "https://example.com",
                "title": "   ",
                "favicons": [],
                "images": ["not-a-url"],
            }))]),
            HttpClient::Web {
                origin: origin.clone(),
            },
            1_000,
        );
        let empty = adapter
            .fetch_link_preview(&origin, "https://example.com")
            .await
            .expect("empty valid preview");
        assert!(empty.is_empty());

        let err = adapter
            .fetch_link_preview(&other, "https://example.com")
            .await
            .expect_err("cross-origin rejected");
        assert_eq!(err, RemoteError::PermissionRevoked);
    }

    #[tokio::test]
    async fn fetch_link_preview_tolerates_null_and_wrong_typed_optional_fields() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let mut adapter = CompatV027Adapter::new(
            MockStreamTransport::new([ok_json(json!({
                "url": "https://example.com/post",
                "title": 123,
                "description": false,
                "siteName": null,
                "images": null,
                "favicons": [null, 42, "javascript:x", "https://example.com/ok.ico"],
            }))]),
            HttpClient::Web {
                origin: origin.clone(),
            },
            1_000,
        );
        let preview = adapter
            .fetch_link_preview(&origin, "https://example.com/post")
            .await
            .expect("tolerant preview");
        assert_eq!(
            preview,
            LinkPreview {
                title: None,
                description: None,
                site_name: None,
                icon: Some("https://example.com/ok.ico".into()),
                image: None,
            }
        );
    }
}
