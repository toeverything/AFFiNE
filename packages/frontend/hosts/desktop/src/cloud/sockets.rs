//! The `HostBridge` of one cloud workspace session: its document peer sockets.
//!
//! The session opens, writes, and closes sockets through the bridge. The frames that the
//! sockets receive wait here until the next replica tick hands them to the session with the
//! handle of their socket, so a frame of a replaced socket never reaches the new one. Each read
//! of a socket channel leaves the waker of the replica wake on it, so the next frame wakes the
//! window clocks at once and that tick takes it.

use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

use affine_client::{
    ClientError, ClientResult, HostBridge, HostKind, WsHandle, auth::TokenStamp, doc_sync::SyncWake,
};
use futures::{
    Stream as _,
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
};

use super::transport::{ByteSocket, SocketCommand, SocketEvent};

struct OpenSocket {
    commands: UnboundedSender<SocketCommand>,
    events: UnboundedReceiver<SocketEvent>,
}

/// The waker that a socket channel keeps between reads: a frame raises the replica wake.
struct FrameWaker(SyncWake);

impl Wake for FrameWaker {
    fn wake(self: Arc<Self>) {
        self.0.wake();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.wake();
    }
}

pub(crate) struct SocketHost {
    connector: Arc<dyn ByteSocket>,
    installation_id: String,
    next: u64,
    pub(crate) next_stamp: Option<TokenStamp>,
    pub(crate) opened_stamp: Option<TokenStamp>,
    sockets: BTreeMap<WsHandle, OpenSocket>,
    /// The waker that each read leaves on the socket channels, and the wake that it raises.
    waking: Option<(Waker, SyncWake)>,
}

impl SocketHost {
    pub(crate) fn new(connector: Arc<dyn ByteSocket>, installation_id: String) -> Self {
        Self {
            connector,
            installation_id,
            next: 0,
            next_stamp: None,
            opened_stamp: None,
            sockets: BTreeMap::new(),
            waking: None,
        }
    }

    /// Raise `wake` with each frame that a socket receives.
    pub(crate) fn waking(mut self, wake: SyncWake) -> Self {
        self.waking = Some((Waker::from(Arc::new(FrameWaker(wake.clone()))), wake));
        self
    }

    /// The wake of the replica, which its ticks raise when they end with work for the next.
    pub(crate) fn wake(&self) -> Option<SyncWake> {
        self.waking.as_ref().map(|(_, wake)| wake.clone())
    }

    /// Read the next event of a socket channel. An empty channel keeps the waker of the replica
    /// wake (or none without one), so the next frame wakes the window clocks.
    fn next_event(
        waker: Option<&Waker>,
        events: &mut UnboundedReceiver<SocketEvent>,
    ) -> Poll<Option<SocketEvent>> {
        let waker = waker.unwrap_or(Waker::noop());
        Pin::new(events).poll_next(&mut Context::from_waker(waker))
    }

    /// Take the events that the sockets received, in order for each socket. A closed socket
    /// leaves after its `Closed` event.
    pub(crate) fn drain(&mut self) -> Vec<(WsHandle, SocketEvent)> {
        let mut drained = Vec::new();
        let waker = self.waking.as_ref().map(|(waker, _)| waker);
        self.sockets.retain(|handle, socket| {
            while let Poll::Ready(Some(event)) = Self::next_event(waker, &mut socket.events) {
                let closed = matches!(event, SocketEvent::Closed(_));
                drained.push((*handle, event));
                if closed {
                    return false;
                }
            }
            true
        });
        drained
    }

    /// Close every socket. Their late frames never reach a session.
    pub(crate) fn close_all(&mut self) {
        self.opened_stamp = None;
        for (_, socket) in std::mem::take(&mut self.sockets) {
            let _ = socket.commands.unbounded_send(SocketCommand::Close);
        }
    }

    fn command(&mut self, handle: WsHandle, command: SocketCommand) -> ClientResult<()> {
        let socket = self
            .sockets
            .get(&handle)
            .ok_or_else(|| ClientError::Store("the socket is closed".into()))?;
        socket
            .commands
            .unbounded_send(command)
            .map_err(|_| ClientError::Store("the socket is closed".into()))
    }
}

impl HostBridge for SocketHost {
    fn host_kind(&self) -> HostKind {
        HostKind::Native
    }

    fn ws_connect(&mut self, url: &str, headers: &[(String, String)]) -> ClientResult<WsHandle> {
        self.next = self.next.saturating_add(1);
        let handle = WsHandle(self.next);
        self.opened_stamp = self.next_stamp;
        let (sender, events) = mpsc::unbounded();
        let commands = self
            .connector
            .open(url.to_owned(), headers.to_vec(), sender);
        // The tick that this wake starts reads the new channel and leaves the waker on it.
        if let Some((_, wake)) = &self.waking {
            wake.wake();
        }
        self.sockets.insert(handle, OpenSocket { commands, events });
        Ok(handle)
    }

    fn ws_send(&mut self, handle: WsHandle, text: &str) -> ClientResult<()> {
        self.command(handle, SocketCommand::Text(text.to_owned()))
    }

    fn ws_send_binary(&mut self, handle: WsHandle, bytes: &[u8]) -> ClientResult<()> {
        self.command(handle, SocketCommand::Binary(bytes.to_vec()))
    }

    fn ws_close(&mut self, handle: WsHandle) -> ClientResult<()> {
        if let Some(socket) = self.sockets.remove(&handle) {
            let _ = socket.commands.unbounded_send(SocketCommand::Close);
        }
        Ok(())
    }

    fn read_credential(&self, _key: &str) -> ClientResult<Option<String>> {
        Ok(None)
    }

    fn installation_id(&self) -> String {
        self.installation_id.clone()
    }

    fn kv_get(&self, _key: &str) -> Option<String> {
        None
    }

    fn kv_set(&mut self, _key: &str, _value: &str) {}

    fn kv_remove(&mut self, _key: &str) {}

    fn announce_accessibility(&mut self, _message: &str) {}
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A transport that hands the test the event sender of each socket.
    #[derive(Default)]
    struct Tap(Mutex<Vec<UnboundedSender<SocketEvent>>>);

    impl ByteSocket for Tap {
        fn open(
            &self,
            _: String,
            _: Vec<(String, String)>,
            events: UnboundedSender<SocketEvent>,
        ) -> UnboundedSender<SocketCommand> {
            events.unbounded_send(SocketEvent::Opened).unwrap();
            self.0.lock().unwrap().push(events);
            mpsc::unbounded().0
        }
    }

    #[test]
    fn each_frame_after_an_empty_read_wakes_the_clocks_at_once() {
        let tap = Arc::new(Tap::default());
        let wake = SyncWake::default();
        let mut waiter = wake.waiter();
        let mut host = SocketHost::new(tap.clone(), "install".into()).waking(wake);
        let handle = host.ws_connect("wss://example.test/socket", &[]).unwrap();
        assert!(waiter.take(), "a new socket wakes the clocks");
        assert_eq!(host.drain(), [(handle, SocketEvent::Opened)]);
        let sender = tap.0.lock().unwrap()[0].clone();
        for frame in ["first", "second"] {
            // An empty read, as a maintenance tick makes, keeps the waker of the wake.
            assert!(host.drain().is_empty());
            assert!(!waiter.take());
            sender
                .unbounded_send(SocketEvent::Text(frame.into()))
                .unwrap();
            assert!(waiter.take(), "{frame} woke no clock");
            assert_eq!(host.drain(), [(handle, SocketEvent::Text(frame.into()))]);
        }
    }
}
