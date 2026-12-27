use std::sync::{Arc, Mutex};

use affine_client::remote::{
    DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteError, RemoteResult,
};
use affine_store::{CommitReceipt, DocAddress, PeerSyncEvent, PeerSyncState};

#[derive(Clone)]
pub struct MemoryDocumentPeer(Arc<Mutex<MemoryState>>);

struct MemoryState {
    state: PeerSyncState,
    reply_missing: bool,
    push_error: Option<RemoteError>,
    pushes: Vec<PushUpdate>,
    loads: Vec<DocAddress>,
    awareness: Vec<Vec<u8>>,
    events: Vec<PeerSyncEvent>,
}

impl Default for MemoryDocumentPeer {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(MemoryState {
            state: PeerSyncState::Offline,
            reply_missing: false,
            push_error: None,
            pushes: Vec::new(),
            loads: Vec::new(),
            awareness: Vec::new(),
            events: Vec::new(),
        })))
    }
}

#[allow(dead_code)]
impl MemoryDocumentPeer {
    pub fn with_push_error(error: RemoteError) -> Self {
        let peer = Self::default();
        peer.0.lock().unwrap().push_error = Some(error);
        peer
    }

    pub fn with_empty_server() -> Self {
        let peer = Self::default();
        peer.0.lock().unwrap().reply_missing = true;
        peer
    }

    pub fn set_state(&self, state: PeerSyncState) {
        self.0.lock().unwrap().state = state;
    }

    pub fn set_event(&self, event: PeerSyncEvent) {
        self.0.lock().unwrap().events.push(event);
    }

    pub fn take_pushes(&self) -> Vec<PushUpdate> {
        std::mem::take(&mut self.0.lock().unwrap().pushes)
    }

    pub fn take_loads(&self) -> Vec<DocAddress> {
        std::mem::take(&mut self.0.lock().unwrap().loads)
    }

    pub fn take_awareness(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.0.lock().unwrap().awareness)
    }
}

impl DocumentPeer for MemoryDocumentPeer {
    fn state(&self) -> PeerSyncState {
        self.0.lock().unwrap().state
    }

    fn pending_pushes(&self) -> usize {
        self.0.lock().unwrap().pushes.len()
    }

    fn load(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        let mut state = self.0.lock().unwrap();
        state.loads.push(address.clone());
        if state.reply_missing {
            state.events.push(PeerSyncEvent::Missing { address });
        }
        Ok(())
    }

    fn diff(&mut self, address: DocAddress, _vector: Vec<u8>, now_ms: i64) -> RemoteResult<()> {
        self.load(address, now_ms)
    }

    fn push(&mut self, update: PushUpdate, now_ms: i64) -> RemoteResult<()> {
        let mut state = self.0.lock().unwrap();
        if let Some(error) = &state.push_error {
            return Err(error.clone());
        }
        if state.reply_missing {
            state.events.push(PeerSyncEvent::Committed {
                receipt: CommitReceipt {
                    address: update.address.clone(),
                    seq: update.seq,
                },
                timestamp_ms: now_ms,
            });
        }
        state.pushes.push(update);
        Ok(())
    }

    fn subscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn unsubscribe(&mut self, _addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn delete(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        self.set_event(PeerSyncEvent::Deleted {
            addresses: vec![address],
        });
        Ok(())
    }

    fn discard(&mut self, address: &DocAddress) {
        self.0
            .lock()
            .unwrap()
            .pushes
            .retain(|push| &push.address != address);
    }

    fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
        self.set_event(PeerSyncEvent::Inventory {
            timestamps: Default::default(),
        });
        Ok(())
    }

    fn request_awareness(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        self.set_event(PeerSyncEvent::AwarenessRequested { address });
        Ok(())
    }

    fn publish_awareness(
        &mut self,
        address: DocAddress,
        update_v1: Vec<u8>,
        _now_ms: i64,
    ) -> RemoteResult<()> {
        self.0.lock().unwrap().awareness.push(update_v1.clone());
        self.set_event(PeerSyncEvent::Awareness { address, update_v1 });
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        std::mem::take(&mut self.0.lock().unwrap().events)
    }

    fn on_input(&mut self, input: PeerInput<'_>, _now_ms: i64) -> RemoteResult<()> {
        let mut state = self.0.lock().unwrap();
        match input {
            PeerInput::Connect(_) => state.state = PeerSyncState::Connecting,
            PeerInput::Opened => {
                state.state = PeerSyncState::Ready;
                state.events.push(PeerSyncEvent::Ready);
            }
            PeerInput::TransportLost(_) => {
                state.state = PeerSyncState::Offline;
                state.events.push(PeerSyncEvent::Disconnected);
            }
            PeerInput::CredentialsChanged(affine_client::auth::ConnectionAuth::SignedOut) => {
                state.state = PeerSyncState::Offline;
            }
            PeerInput::Text(_)
            | PeerInput::Binary(_)
            | PeerInput::CredentialsChanged(_)
            | PeerInput::Tick => {}
        }
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}
