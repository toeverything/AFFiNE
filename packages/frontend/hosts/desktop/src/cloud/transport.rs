//! Byte transports of the native cloud: one HTTP exchange per request and one WebSocket per
//! document peer. The legacy wire codecs of `affine-compat-v027` run above them.
//!
//! A transport sends no cookies and follows no redirects. The composition root picks the
//! implementation; tests give scripted ones.

use std::{future::Future, pin::Pin, sync::Arc};

use affine_client::remote::{RemoteError, RemoteFuture};
use affine_compat_v027::{
    api_client::ApiHttpMethod,
    http::{RawHttpRequest, RawHttpResponse, RawHttpTransport},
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

/// Send one HTTP request and read the complete response.
pub trait ByteHttp: Send + Sync + 'static {
    fn send(&self, request: ByteRequest) -> ByteHttpFuture;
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

impl RawHttpTransport for NativeHttp {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        let sent = self.0.send(ByteRequest {
            method: method_name(request.method),
            url: request.url,
            headers: request.headers,
            body: request.body,
        });
        Box::pin(async move {
            let response = sent.await.map_err(|error| match error {
                ByteHttpError::Network => RemoteError::TransientNetwork,
                ByteHttpError::Unsupported(reason) => RemoteError::Protocol(reason),
            })?;
            if response.status < 100 {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
