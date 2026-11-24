//! Byte transports of the native cloud: one HTTP exchange per request and one WebSocket per
//! document peer. The legacy wire codecs of `affine-compat-v027` run above them.
//!
//! A transport sends no cookies and follows no redirects. The composition root picks the
//! implementation; tests give scripted ones.

use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use affine_client::remote::{ByteStream, RemoteError, RemoteFuture};
use affine_compat_v027::{
    api_client::ApiHttpMethod,
    http::{RawHttpRequest, RawHttpResponse, RawHttpTransport},
    stream::RawStreamTransport,
};
use affine_store::CanonicalOrigin;
use futures::channel::mpsc::UnboundedSender;

/// The Socket.IO endpoint of a server.
pub const SOCKET_PATH: &str = "/socket.io/?EIO=4&transport=websocket";

/// One HTTP request in bytes.
pub struct ByteRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// Why a request got no HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ByteHttpError {
    /// The connection failed. A later attempt can succeed.
    Network,
    /// This transport cannot reach the URL, for example over TLS.
    Unsupported(String),
}

pub type ByteHttpFuture =
    Pin<Box<dyn Future<Output = Result<RawHttpResponse, ByteHttpError>> + Send>>;

/// The response of [`ByteHttp::open_stream`]: its status and headers, before the body.
pub type ByteStreamFuture = Pin<Box<dyn Future<Output = Result<ByteStream, ByteHttpError>>>>;

/// Send one HTTP request and read the complete response.
pub trait ByteHttp: Send + Sync + 'static {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture;

    /// Send one HTTP request and give the response body in chunks as they arrive. Dropping
    /// the future or the stream stops the transfer.
    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        let _ = request;
        Box::pin(async {
            Err(ByteHttpError::Unsupported(
                "This transport cannot stream.".into(),
            ))
        })
    }
}

/// The chunks that a transport received and the consumer did not take yet.
///
/// A push past [`ChunkQueue::HIGH`] buffered bytes asks the producer to pause; a take that
/// brings a paused queue down to [`ChunkQueue::LOW`] bytes asks it to go on. So the buffer of
/// a slow consumer stays bounded.
#[derive(Default)]
pub struct ChunkQueue(Mutex<QueueState>);

#[derive(Default)]
struct QueueState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    paused: bool,
    end: Option<Result<(), ByteHttpError>>,
    waker: Option<Waker>,
}

/// What the producer must do after a queue operation.
#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Keep,
    Pause,
    Resume,
}

impl ChunkQueue {
    pub const HIGH: usize = 1024 * 1024;
    pub const LOW: usize = 256 * 1024;

    fn state(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Add a received chunk.
    pub fn push(&self, chunk: Vec<u8>) -> Flow {
        let mut state = self.state();
        if state.end.is_some() || chunk.is_empty() {
            return Flow::Keep;
        }
        state.bytes += chunk.len();
        state.chunks.push_back(chunk);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
        if state.bytes > Self::HIGH && !state.paused {
            state.paused = true;
            return Flow::Pause;
        }
        Flow::Keep
    }

    /// End the body: `Ok` after the last chunk, or the error of the transfer.
    pub fn finish(&self, end: Result<(), ByteHttpError>) {
        let mut state = self.state();
        state.end.get_or_insert(end);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    /// Take the next chunk, `None` at the end of the body.
    pub fn poll_take(
        &self,
        cx: &mut Context<'_>,
    ) -> Poll<(Result<Option<Vec<u8>>, ByteHttpError>, Flow)> {
        let mut state = self.state();
        if let Some(chunk) = state.chunks.pop_front() {
            state.bytes -= chunk.len();
            let flow = if state.paused && state.bytes <= Self::LOW {
                state.paused = false;
                Flow::Resume
            } else {
                Flow::Keep
            };
            return Poll::Ready((Ok(Some(chunk)), flow));
        }
        match &state.end {
            Some(end) => Poll::Ready((end.clone().map(|()| None), Flow::Keep)),
            None => {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// A frame or a state change of one socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketEvent {
    Opened,
    Text(String),
    Binary(Vec<u8>),
    Closed(String),
}

/// What the client sends on one socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketCommand {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

/// Open WebSockets. Each socket reports its events in order and ends with `Closed`.
pub trait ByteSocket: Send + Sync + 'static {
    fn open(
        &self,
        url: String,
        headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand>;
}

/// Transports split by URL scheme: `https://` and `wss://` go to `tls`, and every other URL goes
/// to `plain`.
pub struct ByScheme<T> {
    pub plain: T,
    pub tls: T,
}

impl<T> ByScheme<T> {
    fn pick(&self, url: &str) -> &T {
        if url.starts_with("https://") || url.starts_with("wss://") {
            &self.tls
        } else {
            &self.plain
        }
    }
}

impl ByteHttp for ByScheme<Arc<dyn ByteHttp>> {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        self.pick(&request.url).send(request)
    }

    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        self.pick(&request.url).open_stream(request)
    }
}

impl ByteSocket for ByScheme<Arc<dyn ByteSocket>> {
    fn open(
        &self,
        url: String,
        headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        self.pick(&url).open(url, headers, events)
    }
}

/// The Socket.IO URL of `origin`: `wss://` for an HTTPS origin, else `ws://`.
pub fn socket_url(origin: &CanonicalOrigin) -> String {
    let base = origin.as_str();
    let ws = match base.strip_prefix("https://") {
        Some(rest) => format!("wss://{rest}"),
        None => format!("ws://{}", base.trim_start_matches("http://")),
    };
    format!("{ws}{SOCKET_PATH}")
}

fn method_name(method: ApiHttpMethod) -> &'static str {
    match method {
        ApiHttpMethod::Get => "GET",
        ApiHttpMethod::Head => "HEAD",
        ApiHttpMethod::Post => "POST",
        ApiHttpMethod::Delete => "DELETE",
        ApiHttpMethod::Options => "OPTIONS",
        ApiHttpMethod::Put => "PUT",
    }
}

/// The `RawHttpTransport` of the legacy adapters over a [`ByteHttp`].
#[derive(Clone)]
pub struct NativeHttp(pub Arc<dyn ByteHttp>);

fn byte_request(request: RawHttpRequest) -> ByteRequest {
    ByteRequest {
        method: method_name(request.method),
        url: request.url,
        headers: request.headers,
        body: request.body,
    }
}

pub(crate) fn remote_error(error: ByteHttpError) -> RemoteError {
    match error {
        ByteHttpError::Network => RemoteError::TransientNetwork,
        ByteHttpError::Unsupported(reason) => RemoteError::Protocol(reason),
    }
}

impl RawHttpTransport for NativeHttp {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        let sent = self.0.send(byte_request(request));
        Box::pin(async move {
            let response = sent.await.map_err(remote_error)?;
            if response.status < 100 {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(response)
        })
    }
}

impl RawStreamTransport for NativeHttp {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
        let opened = self.0.open_stream(byte_request(request));
        Box::pin(async move {
            let stream = opened.await.map_err(remote_error)?;
            if stream.status < 100 {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(stream)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::channel::mpsc;

    use super::*;

    /// Records the URLs that reach it and answers each request with `status`.
    struct Named {
        status: u16,
        urls: Mutex<Vec<String>>,
    }

    impl Named {
        fn new(status: u16) -> Arc<Self> {
            Arc::new(Self {
                status,
                urls: Mutex::default(),
            })
        }

        fn urls(&self) -> Vec<String> {
            self.urls.lock().expect("urls").clone()
        }
    }

    impl ByteHttp for Named {
        fn send(&self, request: ByteRequest) -> ByteHttpFuture {
            self.urls.lock().expect("urls").push(request.url);
            let status = self.status;
            Box::pin(async move {
                Ok(RawHttpResponse {
                    status,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
            })
        }
    }

    impl ByteSocket for Named {
        fn open(
            &self,
            url: String,
            _: Vec<(String, String)>,
            _: UnboundedSender<SocketEvent>,
        ) -> UnboundedSender<SocketCommand> {
            self.urls.lock().expect("urls").push(url);
            mpsc::unbounded().0
        }
    }

    #[test]
    fn tls_urls_go_to_the_tls_transport_and_the_rest_to_the_plain_one() {
        let (plain, tls) = (Named::new(201), Named::new(202));
        let http = ByScheme::<Arc<dyn ByteHttp>> {
            plain: plain.clone(),
            tls: tls.clone(),
        };
        let sockets = ByScheme::<Arc<dyn ByteSocket>> {
            plain: plain.clone(),
            tls: tls.clone(),
        };
        for (url, status) in [
            ("https://app.affine.pro/graphql", 202),
            ("http://127.0.0.1:3010/graphql", 201),
            ("HTTPS-like://host", 201),
        ] {
            let response = futures::executor::block_on(http.send(ByteRequest {
                method: "GET",
                url: url.into(),
                headers: Vec::new(),
                body: None,
            }))
            .expect("response");
            assert_eq!(response.status, status, "{url}");
        }
        for url in [
            "wss://app.affine.pro/socket.io/",
            "ws://127.0.0.1:3010/socket.io/",
        ] {
            let _ = sockets.open(url.into(), Vec::new(), mpsc::unbounded().0);
        }
        assert_eq!(
            tls.urls(),
            [
                "https://app.affine.pro/graphql",
                "wss://app.affine.pro/socket.io/"
            ]
        );
        assert_eq!(
            plain.urls(),
            [
                "http://127.0.0.1:3010/graphql",
                "HTTPS-like://host",
                "ws://127.0.0.1:3010/socket.io/"
            ]
        );
    }

    #[test]
    fn socket_url_keeps_the_origin_and_its_tls() {
        for (origin, url) in [
            (
                "https://app.affine.pro",
                "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket",
            ),
            (
                "http://127.0.0.1:3010",
                "ws://127.0.0.1:3010/socket.io/?EIO=4&transport=websocket",
            ),
        ] {
            let origin = CanonicalOrigin::parse(origin).expect("origin");
            assert_eq!(socket_url(&origin), url);
            assert!(origin.matches_transport_endpoint(url));
        }
    }

    #[test]
    fn a_chunk_queue_pauses_above_high_resumes_at_low_and_ends_after_its_chunks() {
        let waker = futures::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        let queue = ChunkQueue::default();
        let quarter = ChunkQueue::LOW;
        assert!(queue.poll_take(&mut cx).is_pending());
        // Four quarters reach HIGH; the fifth goes past it and pauses the producer once.
        let pushed: Vec<Flow> = (0..6).map(|_| queue.push(vec![0; quarter])).collect();
        use Flow::*;
        assert_eq!(pushed, [Keep, Keep, Keep, Keep, Pause, Keep]);
        queue.finish(Err(ByteHttpError::Network));
        // Bytes left after each take: 5, 4, 3, 2, 1, 0 quarters. One quarter is LOW.
        let taken: Vec<Flow> = (0..6)
            .map(|_| match queue.poll_take(&mut cx) {
                Poll::Ready((Ok(Some(chunk)), flow)) if chunk.len() == quarter => flow,
                _ => panic!("chunk"),
            })
            .collect();
        assert_eq!(taken, [Keep, Keep, Keep, Keep, Resume, Keep]);
        // The error comes after the chunks that arrived before it, and stays.
        for _ in 0..2 {
            assert!(matches!(
                queue.poll_take(&mut cx),
                Poll::Ready((Err(ByteHttpError::Network), Keep))
            ));
        }
        let ended = ChunkQueue::default();
        ended.finish(Ok(()));
        assert_eq!(ended.push(vec![1]), Keep);
        assert!(matches!(
            ended.poll_take(&mut cx),
            Poll::Ready((Ok(None), Keep))
        ));
    }
}
