//! HTTP and WebSocket transport of the legacy cloud adapters over the host call queue.
//!
//! `AndroidHttpTransport` sends each `RawHttpRequest` as a JNI `ByteArray` through
//! `HttpURLConnection`. The host refuses redirects and sends no cookies. `WsBridge` turns the
//! transport actions of a `LegacyDocumentPeer` into `MiniWebSocket` calls and feeds the frames
//! back with the connection epoch of the open action, so frames of a closed socket never reach a
//! new one.

use std::{collections::BTreeMap, sync::Arc};

use affine_client::remote::{
    ByteStream, DocumentPeer, PeerInput, PeerTransportAction, RemoteError, RemoteFuture,
    RemoteResult,
};
use affine_compat_v027::{
    api_client::ApiHttpMethod,
    http::{RawHttpRequest, RawHttpResponse, RawHttpTransport},
    peer::LegacyDocumentPeer,
    stream::RawStreamTransport,
};
pub use affine_mobile_cloud::PeerKey;
use affine_store::CanonicalOrigin;

use super::host_calls::{HostCallKind, HostCalls};

/// The Socket.IO endpoint of a server.
pub const SOCKET_PATH: &str = "/socket.io/?EIO=4&transport=websocket";

/// Whether a request or a socket may go to `url`. The manifest lets Android send plain HTTP,
/// so the transport applies the server policy of the client itself: plain `http://` and
/// `ws://` reach only the loopback and private hosts that
/// [`affine_client::validate_server_endpoint`] accepts on Android. A credential of an older
/// install for a public plain HTTP server never leaves the device.
pub(crate) fn permits_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("wss") {
        return true;
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("ws") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    affine_client::validate_server_endpoint(
        affine_client::PlatformKind::Android,
        &format!("http://{authority}"),
    )
    .is_ok()
}

fn refused(url: &str) -> RemoteError {
    let origin = url.split(['?', '#']).next().unwrap_or_default();
    RemoteError::Protocol(format!("plain HTTP to a public host is refused: {origin}"))
}

pub struct AndroidHttpTransport {
    host: Arc<HostCalls>,
}

impl AndroidHttpTransport {
    pub fn new(host: Arc<HostCalls>) -> Self {
        Self { host }
    }
}

pub(crate) fn method_name(method: ApiHttpMethod) -> &'static str {
    match method {
        ApiHttpMethod::Get => "GET",
        ApiHttpMethod::Head => "HEAD",
        ApiHttpMethod::Post => "POST",
        ApiHttpMethod::Delete => "DELETE",
        ApiHttpMethod::Options => "OPTIONS",
        ApiHttpMethod::Put => "PUT",
    }
}

impl RawHttpTransport for AndroidHttpTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(async move {
            if !permits_url(&request.url) {
                return Err(refused(&request.url));
            }
            let reply = self
                .host
                .call(HostCallKind::Http {
                    method: method_name(request.method),
                    url: request.url,
                    headers: request.headers,
                    body: request.body,
                })
                .await
                .map_err(|_| RemoteError::TransientNetwork)?;
            let status = u16::try_from(reply.status)
                .ok()
                .filter(|status| *status >= 100)
                .ok_or(RemoteError::TransientNetwork)?;
            Ok(RawHttpResponse {
                status,
                headers: reply.headers,
                body: reply.body,
            })
        })
    }
}

impl RawStreamTransport for AndroidHttpTransport {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
        Box::pin(async move {
            if !permits_url(&request.url) {
                return Err(refused(&request.url));
            }
            let pending = self
                .host
                .open_stream(
                    method_name(request.method),
                    request.url,
                    request.headers,
                    request.body,
                )
                .map_err(|_| RemoteError::TransientNetwork)?;
            pending.into_stream().await
        })
    }
}

/// A frame or state change that the host reports for one socket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsFrame {
    Opened,
    Text(String),
    Binary(Vec<u8>),
    Closed(String),
}

/// The sockets of the document peers that one runtime drives.
pub struct WsBridge {
    host: Arc<HostCalls>,
    next_connection: u64,
    /// Socket ID to the peer key and the connection epoch of its open action.
    sockets: BTreeMap<u64, (PeerKey, u64)>,
}

impl WsBridge {
    pub fn new(host: Arc<HostCalls>) -> Self {
        Self {
            host,
            next_connection: 0,
            sockets: BTreeMap::new(),
        }
    }

    pub fn socket_url(origin: &CanonicalOrigin) -> String {
        let base = origin.as_str();
        let ws = match base.strip_prefix("https://") {
            Some(rest) => format!("wss://{rest}"),
            None => format!("ws://{}", base.trim_start_matches("http://")),
        };
        format!("{ws}{SOCKET_PATH}")
    }

    fn socket_of(&self, key: &PeerKey) -> Option<u64> {
        self.sockets
            .iter()
            .find_map(|(socket, (owner, _))| (owner == key).then_some(*socket))
    }

    /// Send every pending transport action of the peer that `key` names.
    pub fn pump(&mut self, key: &PeerKey, peer: &mut LegacyDocumentPeer) {
        while let Some(action) = peer.next_transport_action() {
            match action {
                PeerTransportAction::Open { headers } => {
                    self.close(key);
                    let url = Self::socket_url(&key.scope.origin);
                    // The peer times out and backs off as it does for a socket that fails.
                    if !permits_url(&url) {
                        continue;
                    }
                    self.next_connection = self.next_connection.saturating_add(1);
                    let connection = self.next_connection;
                    self.sockets
                        .insert(connection, (key.clone(), peer.connection_epoch()));
                    self.host.post(HostCallKind::WsOpen {
                        connection,
                        url,
                        headers,
                    });
                }
                PeerTransportAction::SendText(text) => {
                    if let Some(connection) = self.socket_of(key) {
                        self.host
                            .post(HostCallKind::WsSendText { connection, text });
                    }
                }
                PeerTransportAction::SendBinary(bytes) => {
                    if let Some(connection) = self.socket_of(key) {
                        self.host
                            .post(HostCallKind::WsSendBinary { connection, bytes });
                    }
                }
                PeerTransportAction::Close => self.close(key),
            }
        }
    }

    /// Close the socket of the peer that `key` names.
    pub fn close(&mut self, key: &PeerKey) {
        if let Some(connection) = self.socket_of(key) {
            self.sockets.remove(&connection);
            self.host.post(HostCallKind::WsClose { connection });
        }
    }

    /// The peer that owns `connection`, for the host frame that arrived on it.
    pub fn owner(&self, connection: u64) -> Option<&PeerKey> {
        self.sockets.get(&connection).map(|(key, _)| key)
    }

    /// Feed a host frame to the peer that owns `connection`, then send its answers.
    pub fn deliver(
        &mut self,
        connection: u64,
        frame: &WsFrame,
        peer: &mut LegacyDocumentPeer,
        now_ms: i64,
    ) -> RemoteResult<()> {
        let Some((key, epoch)) = self.sockets.get(&connection).cloned() else {
            return Ok(());
        };
        let input = match frame {
            WsFrame::Opened => PeerInput::Opened,
            WsFrame::Text(text) => PeerInput::Text(text),
            WsFrame::Binary(bytes) => PeerInput::Binary(bytes),
            WsFrame::Closed(reason) => {
                self.sockets.remove(&connection);
                PeerInput::TransportLost(reason)
            }
        };
        peer.on_connection_input(epoch, input, now_ms)?;
        self.pump(&key, peer);
        Ok(())
    }

    /// Advance the timers of a peer (heartbeats, timeouts, and the reconnect backoff), then
    /// send its answers. A peer whose backoff ends opens its next socket here.
    pub fn tick(
        &mut self,
        key: &PeerKey,
        peer: &mut LegacyDocumentPeer,
        now_ms: i64,
    ) -> RemoteResult<()> {
        peer.on_input(PeerInput::Tick, now_ms)?;
        self.pump(key, peer);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use affine_client::auth::ConnectionAuth;
    use affine_compat_v027::sync::SpaceSyncState;
    use affine_store::AccountScope;
    use affine_store::{IdConverter, SpaceKind};

    use super::*;
    use crate::cloud::host_calls::HostReply;

    #[test]
    fn http_bridge_keeps_bytes_and_maps_transport_failures() {
        let host = Arc::new(HostCalls::default());
        let mut transport = AndroidHttpTransport::new(host.clone());
        let body = vec![0_u8, 159, 146, 150];
        let cases = [
            (200_i64, Ok(200_u16)),
            (-1, Err(RemoteError::TransientNetwork)),
            (0, Err(RemoteError::TransientNetwork)),
        ];
        for (status, expected) in cases {
            let request = RawHttpRequest {
                method: ApiHttpMethod::Put,
                url: "https://app.affine.pro/api/blob".into(),
                headers: vec![("content-type".into(), "application/octet-stream".into())],
                body: Some(body.clone()),
                credentials_mode: affine_compat_v027::http::CredentialsMode::Omit,
            };
            let response =
                crate::cloud::vault::tests::drive(&host, transport.send(request), |kind| {
                    let HostCallKind::Http {
                        method, body: sent, ..
                    } = kind
                    else {
                        return None;
                    };
                    assert_eq!((*method, sent.as_deref()), ("PUT", Some(&body[..])));
                    Some(HostReply {
                        status,
                        headers: vec![("etag".into(), "1".into())],
                        body: vec![1, 2, 3],
                    })
                });
            assert_eq!(response.map(|r| r.status), expected, "status {status}");
        }
    }

    #[test]
    fn plain_http_reaches_only_loopback_and_private_hosts() {
        for (url, permitted) in [
            ("https://app.affine.pro/api/workspaces", true),
            ("wss://app.affine.pro/socket.io/", true),
            ("http://localhost:3010/api/auth/session", true),
            ("http://127.0.0.1:3010/api", true),
            ("http://[::1]:3010/api", true),
            ("http://192.168.1.20:3010/api", true),
            ("ws://10.0.0.5:3010/socket.io/", true),
            ("http://notes.example.com/api/auth/session", false),
            ("http://8.8.8.8:3010/api", false),
            ("ws://notes.example.com/socket.io/", false),
            ("HTTP://172.32.0.1/api", false),
            ("ftp://192.168.1.20/", false),
        ] {
            assert_eq!(permits_url(url), permitted, "{url}");
        }

        // A refused request and socket never reach the host.
        let host = Arc::new(HostCalls::default());
        let mut transport = AndroidHttpTransport::new(host.clone());
        let request = RawHttpRequest {
            method: ApiHttpMethod::Get,
            url: "http://notes.example.com/api/auth/session".into(),
            headers: vec![("authorization".into(), "Bearer legacy".into())],
            body: None,
            credentials_mode: affine_compat_v027::http::CredentialsMode::Omit,
        };
        let sent = futures::executor::block_on(transport.send(request));
        let refusal = sent.err();
        assert!(
            matches!(refusal, Some(RemoteError::Protocol(_))),
            "{refusal:?}"
        );
        let public = PeerKey {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("http://notes.example.com").expect("origin"),
                user_id: "legacy".into(),
            },
            workspace_id: "ws".into(),
        };
        let mut peer = connected_peer(&public, "token");
        WsBridge::new(host.clone()).pump(&public, &mut peer);
        assert!(calls(&host).is_empty());
    }

    const HANDSHAKE: &str =
        r#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;

    fn key(user: &str) -> PeerKey {
        PeerKey {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
                user_id: user.into(),
            },
            workspace_id: "ws".into(),
        }
    }

    fn connected_peer(key: &PeerKey, token: &str) -> LegacyDocumentPeer {
        let mut peer = LegacyDocumentPeer::new(
            key.scope.clone(),
            SpaceKind::Workspace(key.workspace_id.clone()),
            IdConverter::new(key.workspace_id.clone()),
        );
        peer.on_input(PeerInput::Connect(ConnectionAuth::Native(Some(token))), 1)
            .expect("connect");
        peer
    }

    fn calls(host: &HostCalls) -> Vec<HostCallKind> {
        std::iter::from_fn(|| host.try_next().map(|(_, kind)| kind)).collect()
    }

    fn opened(calls: &[HostCallKind]) -> Vec<u64> {
        calls
            .iter()
            .filter_map(|kind| match kind {
                HostCallKind::WsOpen { connection, .. } => Some(*connection),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn websocket_bridge_keeps_accounts_apart_and_reconnects_after_the_backoff() {
        let host = Arc::new(HostCalls::default());
        let mut bridge = WsBridge::new(host.clone());
        let (a, b) = (key("a"), key("b"));
        let mut peer_a = connected_peer(&a, "token-a");
        let mut peer_b = connected_peer(&b, "token-b");
        bridge.pump(&a, &mut peer_a);
        bridge.pump(&b, &mut peer_b);
        let first = calls(&host);
        let [socket_a, socket_b] = opened(&first)[..] else {
            panic!("each account opens its own socket: {first:?}");
        };
        assert_ne!(socket_a, socket_b);
        assert!(first.iter().any(
            |kind| matches!(kind, HostCallKind::WsOpen { url, headers, .. }
            if url == "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket"
                && headers.iter().any(|(k, v)| k == "authorization" && v == "Bearer token-b"))
        ));
        assert_eq!(
            (bridge.owner(socket_a), bridge.owner(socket_b)),
            (Some(&a), Some(&b))
        );

        // Frames reach only the peer of their socket.
        for (socket, peer) in [(socket_a, &mut peer_a), (socket_b, &mut peer_b)] {
            bridge
                .deliver(socket, &WsFrame::Opened, peer, 2)
                .expect("opened");
            bridge
                .deliver(socket, &WsFrame::Text(HANDSHAKE.into()), peer, 3)
                .expect("handshake");
        }
        let answers = calls(&host);
        for socket in [socket_a, socket_b] {
            assert!(answers.iter().any(|kind| matches!(kind,
                HostCallKind::WsSendText { connection, text } if *connection == socket && text.starts_with("40"))));
        }

        // A lost socket waits for the backoff: a tick before it opens nothing, the tick at it
        // opens exactly one new socket, and the other account keeps its socket.
        bridge
            .deliver(
                socket_a,
                &WsFrame::Closed("network".into()),
                &mut peer_a,
                100,
            )
            .expect("lost");
        let SpaceSyncState::ReconnectScheduled { next_attempt_at_ms } = peer_a.engine().state()
        else {
            panic!("a lost socket schedules a reconnect");
        };
        assert_eq!(bridge.owner(socket_a), None);
        calls(&host);
        bridge
            .tick(&a, &mut peer_a, next_attempt_at_ms - 1)
            .expect("early tick");
        assert!(
            opened(&calls(&host)).is_empty(),
            "no socket before the backoff ends"
        );
        bridge
            .tick(&a, &mut peer_a, next_attempt_at_ms)
            .expect("due tick");
        let reopened = opened(&calls(&host));
        assert_eq!(
            reopened.len(),
            1,
            "one new socket at the end of the backoff"
        );
        let socket_a2 = reopened[0];
        assert_eq!(bridge.owner(socket_a2), Some(&a));
        assert_eq!(bridge.owner(socket_b), Some(&b));
        bridge
            .deliver(
                socket_a2,
                &WsFrame::Opened,
                &mut peer_a,
                next_attempt_at_ms + 1,
            )
            .expect("opened");
        bridge
            .deliver(
                socket_a2,
                &WsFrame::Text(HANDSHAKE.into()),
                &mut peer_a,
                next_attempt_at_ms + 2,
            )
            .expect("handshake");
        assert!(calls(&host).iter().any(|kind| matches!(kind,
            HostCallKind::WsSendText { connection, text } if *connection == socket_a2 && text.starts_with("40"))));

        // A frame of the old socket is dropped, and closing one account leaves the other.
        bridge
            .deliver(
                socket_a,
                &WsFrame::Text("42[]".into()),
                &mut peer_a,
                next_attempt_at_ms + 3,
            )
            .expect("a frame of a closed socket is dropped");
        bridge.close(&a);
        assert_eq!(
            calls(&host),
            vec![HostCallKind::WsClose {
                connection: socket_a2
            }]
        );
        assert_eq!(bridge.owner(socket_b), Some(&b));
    }

    #[test]
    fn socket_urls_follow_the_origin_scheme() {
        for (origin, url) in [
            (
                "https://app.affine.pro",
                "wss://app.affine.pro/socket.io/?EIO=4&transport=websocket",
            ),
            (
                "http://192.168.1.2:3010",
                "ws://192.168.1.2:3010/socket.io/?EIO=4&transport=websocket",
            ),
        ] {
            let origin = CanonicalOrigin::parse(origin).expect("origin");
            assert_eq!(WsBridge::socket_url(&origin), url);
        }
    }
}
