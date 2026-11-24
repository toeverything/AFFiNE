use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use affine_client::{
    remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    space_sync::cold_start_addresses,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::cloud::{AccountScope, DocAddress, PeerSyncEvent, PeerSyncState};

type Wanted = Arc<Mutex<BTreeSet<DocAddress>>>;

#[derive(Clone, Default)]
pub(crate) struct PeerControl {
    wanted: Wanted,
    can_write: Arc<AtomicBool>,
    started_loads: Arc<Mutex<Vec<DocAddress>>>,
}

impl PeerControl {
    pub(crate) fn update(&self, wanted: BTreeSet<DocAddress>, can_write: bool) {
        *self.wanted.lock().unwrap_or_else(|e| e.into_inner()) = wanted;
        self.can_write.store(can_write, Ordering::Relaxed);
    }

    pub(crate) fn take_started_loads(&self) -> Vec<DocAddress> {
        let mut loads = self.started_loads.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *loads)
    }
}

enum Write {
    Push(PushUpdate),
    Delete(DocAddress),
}

pub(crate) struct WebPeer {
    inner: LegacyDocumentPeer,
    control: PeerControl,
    cold: Vec<DocAddress>,
    following: BTreeSet<DocAddress>,
    loaded: BTreeSet<DocAddress>,
    deferred: VecDeque<Write>,
}

impl WebPeer {
    pub(crate) fn new(
        inner: LegacyDocumentPeer,
        control: PeerControl,
        scope: &AccountScope,
        id: &str,
    ) -> Self {
        Self {
            inner,
            control,
            cold: cold_start_addresses(scope, id),
            following: BTreeSet::new(),
            loaded: BTreeSet::new(),
            deferred: VecDeque::new(),
        }
    }

    fn tick(&mut self, now: i64) -> RemoteResult<()> {
        if self.inner.state() != PeerSyncState::Ready {
            return Ok(());
        }
        let wanted = self
            .control
            .wanted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let follow = wanted
            .iter()
            .chain(&self.cold)
            .cloned()
            .collect::<BTreeSet<_>>();
        let stale: Vec<_> = self.following.difference(&follow).cloned().collect();
        let new: Vec<_> = follow.difference(&self.following).cloned().collect();
        if !stale.is_empty() {
            self.inner.unsubscribe(&stale, now)?;
        }
        if !new.is_empty() {
            self.inner.subscribe(&new, now)?;
        }
        self.following = follow;
        for address in wanted.difference(&self.loaded).cloned().collect::<Vec<_>>() {
            self.inner.load(address.clone(), now)?;
            self.control
                .started_loads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(address.clone());
            self.loaded.insert(address);
        }
        self.loaded.retain(|address| wanted.contains(address));
        if self.control.can_write.load(Ordering::Relaxed) {
            while let Some(write) = self.deferred.front() {
                match write {
                    Write::Push(p) => self.inner.push(
                        PushUpdate {
                            address: p.address.clone(),
                            seq: p.seq,
                            update_v1: p.update_v1.clone(),
                            intent: p.intent,
                        },
                        now,
                    )?,
                    Write::Delete(address) => self.inner.delete(address.clone(), now)?,
                }
                self.deferred.pop_front();
            }
        }
        Ok(())
    }
}

macro_rules! delegate {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(fn $name(&mut self, $($arg: $ty),*) -> $ret { self.inner.$name($($arg),*) })*
    };
}

impl DocumentPeer for WebPeer {
    fn state(&self) -> PeerSyncState {
        self.inner.state()
    }
    fn pending_pushes(&self) -> usize {
        self.inner.pending_pushes() + self.deferred.len()
    }

    fn push(&mut self, update: PushUpdate, _: i64) -> RemoteResult<()> {
        self.deferred.push_back(Write::Push(update));
        Ok(())
    }

    fn delete(&mut self, address: DocAddress, _: i64) -> RemoteResult<()> {
        self.deferred.push_back(Write::Delete(address));
        Ok(())
    }

    fn discard(&mut self, address: &DocAddress) {
        self.deferred.retain(|write| match write {
            Write::Push(update) => &update.address != address,
            Write::Delete(id) => id != address,
        });
        self.inner.discard(address);
    }

    fn on_input(&mut self, input: PeerInput<'_>, now: i64) -> RemoteResult<()> {
        let tick = matches!(input, PeerInput::Tick);
        self.inner.on_input(input, now)?;
        if tick {
            self.tick(now)?;
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        let events = self.inner.drain_events();
        for event in &events {
            match event {
                PeerSyncEvent::Ready => {
                    self.following.clear();
                    self.loaded.clear();
                }
                PeerSyncEvent::RequestFailed {
                    address: Some(address),
                    ..
                } => {
                    self.loaded.remove(address);
                }
                _ => {}
            }
        }
        events
    }

    delegate! {
        load(address: DocAddress, now: i64) -> RemoteResult<()>;
        diff(address: DocAddress, state_vector_v1: Vec<u8>, now: i64) -> RemoteResult<()>;
        subscribe(addresses: &[DocAddress], now: i64) -> RemoteResult<()>;
        unsubscribe(addresses: &[DocAddress], now: i64) -> RemoteResult<()>;
        request_inventory(now: i64) -> RemoteResult<()>;
        request_awareness(address: DocAddress, now: i64) -> RemoteResult<()>;
        publish_awareness(address: DocAddress, update_v1: Vec<u8>, now: i64) -> RemoteResult<()>;
        next_transport_action() -> Option<PeerTransportAction>;
    }
}
