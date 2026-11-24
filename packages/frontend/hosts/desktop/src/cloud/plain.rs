//! Plain-text HTTP and WebSocket transports on the host runtime.
//!
//! These transports reach `http://` and `ws://` servers only (a self-hosted or local server).
//! They refuse `https://` and `wss://` before they connect: on macOS, `NSURLSession` carries
//! those (`transport::ByScheme`).

use affine_client::remote::{ByteStream, ChunkSource, RemoteFuture};
use futures::{
    SinkExt as _, StreamExt as _,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
};
use reqwest::{Method, redirect::Policy};
use tokio::{runtime::Handle, task::JoinHandle};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _, http::HeaderName};

use super::transport::{
    ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteSocket, ByteStreamFuture,
    SocketCommand, SocketEvent, remote_error,
};
use affine_compat_v027::http::RawHttpResponse;

/// The body chunks that the transfer task may read ahead of the consumer.
const STREAM_AHEAD: usize = 8;

const NO_TLS: &str = "This build of AFFiNE cannot reach servers over HTTPS yet.";

/// The largest body of a complete response (`ByteHttp::send`). A transport stops a larger
/// response before it reads the remaining body. Streamed responses have no such limit.
pub(super) const RESPONSE_LIMIT: usize = 64 * 1024 * 1024;

/// The error of a response body that is larger than [`RESPONSE_LIMIT`].
pub(super) fn too_large() -> ByteHttpError {
    ByteHttpError::Unsupported("The server response is larger than 64 MiB.".into())
}

pub struct PlainHttp {
    client: reqwest::Client,
    runtime: Handle,
}

impl PlainHttp {
    pub fn new(runtime: Handle) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()?;
        Ok(Self { client, runtime })
    }
}

type Head = (u16, Vec<(String, String)>);

async fn respond(
    client: reqwest::Client,
    request: ByteRequest,
) -> Result<(Head, reqwest::Response), ByteHttpError> {
    if !request.url.starts_with("http://") {
        return Err(ByteHttpError::Unsupported(NO_TLS.into()));
    }
    let method =
        Method::from_bytes(request.method.as_bytes()).map_err(|_| ByteHttpError::Network)?;
    let mut builder = client.request(method, &request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    let response = builder.send().await.map_err(|_| ByteHttpError::Network)?;
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
        })
        .collect();
    Ok(((response.status().as_u16(), headers), response))
}

/// The body of a streamed response. Dropping it aborts the transfer task, which closes the
/// connection.
struct PlainChunks {
    chunks: mpsc::Receiver<Result<Vec<u8>, ByteHttpError>>,
    task: JoinHandle<()>,
}

impl Drop for PlainChunks {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ChunkSource for PlainChunks {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move { self.chunks.next().await.transpose().map_err(remote_error) })
    }
}

impl ByteHttp for PlainHttp {
    fn open_stream(&self, request: ByteRequest) -> ByteStreamFuture {
        let client = self.client.clone();
        let (head_sender, head) = oneshot::channel();
        let (mut sender, chunks) = mpsc::channel(STREAM_AHEAD);
        let task = self.runtime.spawn(async move {
            let mut response = match respond(client, request).await {
                Ok((sent, response)) => {
                    let _ = head_sender.send(Ok(sent));
                    response
                }
                Err(error) => {
                    let _ = head_sender.send(Err(error));
                    return;
                }
            };
            loop {
                let chunk = match response.chunk().await {
                    Ok(Some(chunk)) => Ok(chunk.to_vec()),
                    Ok(None) => return,
                    Err(_) => Err(ByteHttpError::Network),
                };
                let failed = chunk.is_err();
                // The send waits while the consumer is `STREAM_AHEAD` chunks behind, and
                // fails once the consumer dropped the stream.
                if sender.send(chunk).await.is_err() || failed {
                    return;
                }
            }
        });
        let body = PlainChunks { chunks, task };
        Box::pin(async move {
            let (status, headers) = head.await.map_err(|_| ByteHttpError::Network)??;
            Ok(ByteStream::new(status, headers, Box::new(body)))
        })
    }

    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let client = self.client.clone();
        let task = self.runtime.spawn(async move {
            let head_only = request.method.eq_ignore_ascii_case("HEAD");
            let ((status, headers), mut response) = respond(client, request).await?;
            if !head_only
                && response
                    .content_length()
                    .is_some_and(|length| length > RESPONSE_LIMIT as u64)
            {
                return Err(too_large());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| ByteHttpError::Network)? {
                if body.len().saturating_add(chunk.len()) > RESPONSE_LIMIT {
                    return Err(too_large());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(RawHttpResponse {
                status,
                headers,
                body,
            })
        });
        Box::pin(async move { task.await.map_err(|_| ByteHttpError::Network)? })
    }
}

pub struct PlainSocket {
    runtime: Handle,
}

impl PlainSocket {
    pub fn new(runtime: Handle) -> Self {
        Self { runtime }
    }
}

impl ByteSocket for PlainSocket {
    fn open(
        &self,
        url: String,
        headers: Vec<(String, String)>,
        events: UnboundedSender<SocketEvent>,
    ) -> UnboundedSender<SocketCommand> {
        let (commands, mut received) = mpsc::unbounded::<SocketCommand>();
        self.runtime.spawn(async move {
            let closed = |reason: &str| {
                let _ = events.unbounded_send(SocketEvent::Closed(reason.to_owned()));
            };
            if !url.starts_with("ws://") {
                return closed(NO_TLS);
            }
            let Ok(mut request) = url.as_str().into_client_request() else {
                return closed("invalid socket URL");
            };
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), value.parse()) {
                    request.headers_mut().insert(name, value);
                }
            }
            let Ok((stream, _)) = tokio_tungstenite::connect_async(request).await else {
                return closed("connection failed");
            };
            let (mut sink, mut stream) = stream.split();
            let _ = events.unbounded_send(SocketEvent::Opened);
            loop {
                tokio::select! {
                    command = received.next() => {
                        let message = match command {
                            Some(SocketCommand::Text(text)) => Message::text(text),
                            Some(SocketCommand::Binary(bytes)) => Message::binary(bytes),
                            Some(SocketCommand::Close) | None => {
                                let _ = sink.close().await;
                                return closed("closed by client");
                            }
                        };
                        if sink.send(message).await.is_err() {
                            return closed("send failed");
                        }
                    }
                    message = stream.next() => {
                        let event = match message {
                            Some(Ok(Message::Text(text))) => SocketEvent::Text(text.as_str().to_owned()),
                            Some(Ok(Message::Binary(bytes))) => SocketEvent::Binary(bytes.to_vec()),
                            Some(Ok(Message::Close(_))) | None => return closed("closed by server"),
                            Some(Ok(_)) => continue,
                            Some(Err(_)) => return closed("connection lost"),
                        };
                        let _ = events.unbounded_send(event);
                    }
                }
            }
        });
        commands
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::TcpListener,
        sync::mpsc,
        thread,
    };

    use futures::executor::block_on;

    use super::*;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime")
    }

    /// A loopback HTTP/1.1 server for the response limit. `/fits` sends a body of exactly
    /// [`RESPONSE_LIMIT`] bytes. `/head` answers a `HEAD` request with a larger
    /// `Content-Length`. `/declared` sends a larger `Content-Length` and only 4 KiB of the body. `/endless`
    /// sends chunks until the client closes the connection. The last two report `closed` when
    /// the client closes the connection, so a client that waits for the body never ends.
    fn serve() -> (String, mpsc::Receiver<&'static str>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let (report, reports) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let report = report.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let mut header = String::new();
                    while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                        header.clear();
                    }
                    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                    let head = |length: &str| {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                             X-Content-Type-Options: nosniff\r\nConnection: close\r\n{length}\r\n"
                        )
                    };
                    let stream = reader.get_mut();
                    match path.as_str() {
                        "/fits" => {
                            let mut response =
                                head(&format!("Content-Length: {RESPONSE_LIMIT}\r\n")).into_bytes();
                            response.resize(response.len() + RESPONSE_LIMIT, b'a');
                            let _ = stream.write_all(&response);
                        }
                        "/head" => {
                            let length = format!("Content-Length: {}\r\n", RESPONSE_LIMIT + 1);
                            let _ = stream.write_all(head(&length).as_bytes());
                        }
                        "/declared" => {
                            // `NSURLSession` gives the response to its delegate only after
                            // the first body bytes.
                            let length = format!("Content-Length: {}\r\n", RESPONSE_LIMIT + 1);
                            let mut start = head(&length).into_bytes();
                            start.resize(start.len() + 4096, b'a');
                            let _ = stream.write_all(&start);
                            let _ = stream.flush();
                            let _ = reader.read(&mut [0; 1]);
                            let _ = report.send("closed");
                        }
                        "/endless" => {
                            let chunk = format!("100000\r\n{}\r\n", "a".repeat(0x10_0000));
                            let mut sent =
                                stream.write_all(head("Transfer-Encoding: chunked\r\n").as_bytes());
                            while sent.is_ok() {
                                sent = stream.write_all(chunk.as_bytes());
                            }
                            let _ = report.send("closed");
                        }
                        _ => {}
                    }
                });
            }
        });
        (base, reports)
    }

    /// Check that `http` reads a complete response of [`RESPONSE_LIMIT`] bytes, and that it
    /// refuses a larger declared or chunked body and closes its connection before the body
    /// ends.
    pub(in crate::cloud) fn check_response_limit(http: &dyn ByteHttp) {
        let (base, reports) = serve();
        let send = |method, path: &str| {
            block_on(http.send(ByteRequest {
                method,
                url: format!("{base}{path}"),
                headers: Vec::new(),
                body: None,
            }))
        };
        let fits = send("GET", "/fits").expect("fits");
        assert_eq!((fits.status, fits.body.len()), (200, RESPONSE_LIMIT));
        let head = send("HEAD", "/head").expect("head");
        assert_eq!((head.status, head.body.len()), (200, 0));
        for path in ["/declared", "/endless"] {
            assert_eq!(send("GET", path).map(|_| ()), Err(too_large()), "{path}");
            assert_eq!(reports.recv().expect("close"), "closed", "{path}");
        }
    }

    #[test]
    fn plain_http_streams_chunks_cancels_on_drop_and_keeps_error_and_redirect_statuses() {
        let runtime = runtime();
        let http = PlainHttp::new(runtime.handle().clone()).expect("client");
        crate::cloud::stream_tests::check_streaming(&http);
    }

    #[test]
    fn plain_http_reads_a_body_up_to_64_mib_and_refuses_a_larger_body_before_it_ends() {
        let runtime = runtime();
        let http = PlainHttp::new(runtime.handle().clone()).expect("client");
        check_response_limit(&http);
    }
}
