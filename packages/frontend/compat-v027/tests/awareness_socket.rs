use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use affine_client::{
    ClientResult, HostBridge, HostKind, WorkspaceSession, WsHandle, doc_sync::SyncWake,
    remote::DocumentPeer,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_store::{AccountScope, DocAddress, IdConverter, PeerSyncEvent, SpaceKind};
use blocksuite_playground_doc::awareness::{AWARENESS_EXPIRE_TIMEOUT_MS, AwarenessPayload};
use serde_json::{Value, json};

struct SocketFixture {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl SocketFixture {
    fn new() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/awareness-socket.mjs");
        let mut child = Command::new("node")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn call(&mut self, args: Value) -> Value {
        writeln!(self.input, "{args}").unwrap();
        let mut line = String::new();
        assert_ne!(
            self.output.read_line(&mut line).unwrap(),
            0,
            "Socket fixture exited"
        );
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{args}: {reply}");
        reply["value"].take()
    }

    fn receive_until(
        &mut self,
        session: &mut WorkspaceSession,
        url: &str,
        now: i64,
        matches: impl Fn(&PeerSyncEvent) -> bool,
    ) {
        for _ in 0..32 {
            let input = self.call(json!({"command": "frame"}));
            let events = session
                .on_ws_text(self, url, input.as_str().unwrap(), now)
                .unwrap();
            if events.iter().any(&matches) {
                return;
            }
        }
        panic!("Socket did not deliver the expected event");
    }
}

impl Drop for SocketFixture {
    fn drop(&mut self) {
        if self.child.id() > 0 {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl HostBridge for SocketFixture {
    fn host_kind(&self) -> HostKind {
        HostKind::Web
    }

    fn ws_connect(&mut self, _: &str, _: &[(String, String)]) -> ClientResult<WsHandle> {
        Ok(WsHandle(1))
    }

    fn ws_send(&mut self, _: WsHandle, frame: &str) -> ClientResult<()> {
        self.call(json!({"command": "send", "frame": frame}));
        Ok(())
    }

    fn ws_send_binary(&mut self, _: WsHandle, _: &[u8]) -> ClientResult<()> {
        unreachable!("The fixture uses the cloud text envelope")
    }

    fn ws_close(&mut self, _: WsHandle) -> ClientResult<()> {
        Ok(())
    }
    fn read_credential(&self, _: &str) -> ClientResult<Option<String>> {
        Ok(None)
    }
    fn installation_id(&self) -> String {
        "awareness-fixture".to_owned()
    }
    fn kv_get(&self, _: &str) -> Option<String> {
        None
    }
    fn kv_set(&mut self, _: &str, _: &str) {}
    fn kv_remove(&mut self, _: &str) {}
    fn announce_accessibility(&mut self, _: &str) {}
}

#[test]
#[ignore = "run in js-room-coop with the Node 22 workspace dependencies"]
fn js_and_rust_exchange_page_and_edgeless_presence_over_socket_io() {
    let mut socket = SocketFixture::new();
    let start = socket.call(json!({ "command": "start" }));
    let origin = start["origin"].as_str().unwrap();
    let url = format!("{origin}/socket.io/?EIO=4&transport=websocket");
    let scope = AccountScope {
        origin: origin.parse().unwrap(),
        user_id: "rust".to_owned(),
    };
    let address =
        DocAddress::from_workspace_storage_key(scope.clone(), "workspace", "page").unwrap();
    let mut peer = LegacyDocumentPeer::new(
        scope,
        SpaceKind::Workspace("workspace".to_owned()),
        IdConverter::new("workspace"),
    );
    peer.subscribe(std::slice::from_ref(&address), 0).unwrap();
    let mut session =
        WorkspaceSession::new("workspace", "rust", 71, HostKind::Web, "fixture", origin, 0)
            .unwrap();
    session.bind_document_peer(Box::new(peer)).unwrap();
    let workspace = session.awareness_workspace().unwrap();
    let editor = workspace.attach("page", SyncWake::default()).unwrap();
    let remote = editor.remote();
    let mut local = AwarenessPayload::new("Rust", "var(--affine-multi-players-blue)");
    let cases = [
        json!([{"type":"block", "blockId":"paragraph"}]),
        json!([{"type":"text", "from":{"blockId":"paragraph", "index":2, "length":0}, "to":null}]),
        json!([
            {"type":"cursor", "x":12, "y":34},
            {"type":"surface", "blockId":"surface", "editing":false, "elements":["shape"]},
        ]),
    ];
    local.set_selection("page:native", cases[0].as_array().unwrap().clone());
    editor.publish(local.clone());
    session.connect_sync(&mut socket, &url, 0).unwrap();
    session.on_ws_open(&mut socket, &url, 0).unwrap();
    socket.receive_until(&mut session, &url, 1, |event| {
        matches!(event, PeerSyncEvent::Subscribed { addresses } if addresses.contains(&address))
    });
    let native_id = socket.call(json!({ "command": "nativeId" }));

    for (clock, selections) in cases.into_iter().enumerate() {
        let clock = clock as i64 + 2;
        let state = json!({ "selectionV2": { "page:js": selections }, "user": { "id": "js" } });
        socket.call(json!({ "command": "publish", "state": state }));
        socket.receive_until(&mut session, &url, clock, |event| {
            matches!(event, PeerSyncEvent::Awareness { address: received, .. } if received == &address)
        });
        let collaborators = remote();
        assert_eq!(collaborators.len(), 1);
        assert_eq!(collaborators[0].0, start["clientId"].as_u64().unwrap());
        assert_eq!(
            collaborators[0]
                .1
                .page_selections("page")
                .cloned()
                .collect::<Vec<_>>(),
            *selections.as_array().unwrap()
        );

        local.set_selection("page:native", selections.as_array().unwrap().clone());
        editor.publish(local.clone());
        session.on_tick(&mut socket, &url, clock).unwrap();
        socket.call(json!({ "command": "seen", "clientId": native_id, "state": local }));
    }

    drop(editor);
    session.on_tick(&mut socket, &url, 5).unwrap();
    socket.call(json!({ "command": "seen", "clientId": native_id, "state": null }));

    // A network drop does not send a Yjs tombstone. The observer expires it after 30 s.
    let observer = workspace.attach("page", SyncWake::default()).unwrap();
    let remaining = observer.remote();
    session.on_tick(&mut socket, &url, 6).unwrap();
    socket.receive_until(&mut session, &url, 6, |event| {
        matches!(event, PeerSyncEvent::Awareness { .. })
    });
    socket.call(json!({ "command": "disconnect" }));
    let expires = 6 + AWARENESS_EXPIRE_TIMEOUT_MS as i64;
    session.on_tick(&mut socket, &url, expires - 1).unwrap();
    assert_eq!(remaining().len(), 1);
    session.on_tick(&mut socket, &url, expires).unwrap();
    assert!(remaining().is_empty());
}
