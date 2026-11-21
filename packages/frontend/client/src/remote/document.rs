use affine_store::{DocAddress, LocalSeq, PeerSyncEvent, PeerSyncState, PushIntent};

use crate::auth::ConnectionAuth;

use super::RemoteResult;

/// One CRDT update and the local commit that produced it.
pub struct PushUpdate {
    pub address: DocAddress,
    pub seq: LocalSeq,
    pub update_v1: Vec<u8>,
    pub intent: PushIntent,
}

/// The event loop passes time and I/O completion to a peer.
pub enum PeerInput<'a> {
    Connect(ConnectionAuth<'a>),
    Opened,
    Text(&'a str),
    Binary(&'a [u8]),
    CredentialsChanged(ConnectionAuth<'a>),
    TransportLost(&'a str),
    Tick,
}

/// A transport action emitted by the peer for its host to execute.
pub enum PeerTransportAction {
    Open { headers: Vec<(String, String)> },
    SendText(String),
    SendBinary(Vec<u8>),
    Close,
}

/// Accept operations for a peer. Completion arrives through `drain_events`.
pub trait DocumentPeer: Send {
    fn state(&self) -> PeerSyncState;
    fn pending_pushes(&self) -> usize;
    fn load(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()>;
    fn diff(
        &mut self,
        address: DocAddress,
        state_vector_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()>;
    /// Report a durable receipt with the exact address and sequence.
    fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()>;
    fn subscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()>;
    fn unsubscribe(&mut self, addresses: &[DocAddress], now_ms: i64) -> RemoteResult<()>;
    fn delete(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()>;
    fn discard(&mut self, address: &DocAddress);
    fn request_inventory(&mut self, now_ms: i64) -> RemoteResult<()>;
    fn request_awareness(&mut self, address: DocAddress, now_ms: i64) -> RemoteResult<()>;
    fn publish_awareness(
        &mut self,
        address: DocAddress,
        update_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()>;
    fn drain_events(&mut self) -> Vec<PeerSyncEvent>;
    fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()>;
    fn next_transport_action(&mut self) -> Option<PeerTransportAction>;
}
