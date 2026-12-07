//! Plain-text HTTP and WebSocket transports on the host runtime.
//!
//! The client workspace builds no TLS stack, so these transports reach `http://` and `ws://`
//! servers only (a self-hosted or local server). They refuse `https://` and `wss://` before
//! they connect.

use futures::{
    SinkExt as _, StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use reqwest::{Method, redirect::Policy};
use tokio::runtime::Handle;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _, http::HeaderName};

use super::transport::{
    ByteHttp, ByteHttpError, ByteHttpFuture, ByteRequest, ByteSocket, SocketCommand, SocketEvent,
};
use affine_compat_v027::http::RawHttpResponse;

const NO_TLS: &str = "This build of AFFiNE cannot reach servers over HTTPS yet.";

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

impl ByteHttp for PlainHttp {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture {
        let client = self.client.clone();
        let task = self.runtime.spawn(async move {
            if !request.url.starts_with("http://") {
                return Err(ByteHttpError::Unsupported(NO_TLS.into()));
            }
            let method = Method::from_bytes(request.method.as_bytes())
                .map_err(|_| ByteHttpError::Network)?;
            let mut builder = client.request(method, &request.url);
            for (name, value) in request.headers {
                builder = builder.header(name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let response = builder.send().await.map_err(|_| ByteHttpError::Network)?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                })
                .collect();
            let body = response.bytes().await.map_err(|_| ByteHttpError::Network)?;
            Ok(RawHttpResponse {
                status,
                headers,
                body: body.to_vec(),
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
