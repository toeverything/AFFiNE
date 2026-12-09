//! The `HostBridge` of one cloud workspace session: its document peer sockets.
//!
//! The session opens, writes, and closes sockets through the bridge. The frames that the
//! sockets receive wait here until the next replica tick hands them to the session with the
//! handle of their socket, so a frame of a replaced socket never reaches the new one.

use std::{collections::BTreeMap, sync::Arc};

use affine_client::{ClientError, ClientResult, HostBridge, HostKind, WsHandle, auth::TokenStamp};
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::transport::{ByteSocket, SocketCommand, SocketEvent};

struct OpenSocket {
    commands: UnboundedSender<SocketCommand>,
    events: UnboundedReceiver<SocketEvent>,
}

pub(crate) struct SocketHost {
    connector: Arc<dyn ByteSocket>,
    installation_id: String,
    next: u64,
    pub(crate) next_stamp: Option<TokenStamp>,
    pub(crate) opened_stamp: Option<TokenStamp>,
    sockets: BTreeMap<WsHandle, OpenSocket>,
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
        }
    }

    /// Take the events that the sockets received, in order for each socket. A closed socket
    /// leaves after its `Closed` event.
    pub(crate) fn drain(&mut self) -> Vec<(WsHandle, SocketEvent)> {
        let mut drained = Vec::new();
        self.sockets.retain(|handle, socket| {
            while let Ok(event) = socket.events.try_recv() {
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
