use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

use affine_client::{
    EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession, WsHandle,
    auth::{AuthCoordinator, ConnectionAuth},
    remote::{
        AuthorizedBlobSource, BlobPort, DocumentPeer, PeerInput, PeerTransportAction, PushUpdate,
        RemoteError, RemoteFuture,
    },
    space_sync::{BlobPassReport, BlobSyncAccess, BlobSyncQueue, LocalBlobReader},
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{
        CredentialsMode, HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse,
        RawHttpTransport,
    },
    peer::{LegacyDocumentPeer, SyncProtocol},
};
use affine_store::{
    AccountScope, DocAddress, DocRoute, IdConverter, LocalSeq, PeerSyncEvent, PushIntent,
    SpaceKind, WorkspaceResource,
    blob::compute_blob_key,
    sqlite::{Sha256HmacCipher, SqliteDocStorage, naive_utc_to_millis},
    workspace_db::{PageIdSource, WorkspaceDb, WorkspaceRootDoc},
};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use serde_json::{Value, json};

const WS: &str = "workspace";
const OTHER_WS: &str = "other-workspace";
const SERVER: &str = "fixture";
const PROTOCOLS: [(SyncProtocol, u8); 2] = [(SyncProtocol::V1, 1), (SyncProtocol::V2, 2)];
const ENGINE_OPEN: &str =
    r#"0{"sid":"engine","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;
const SOCKET_OPEN: &str = r#"40{"sid":"socket"}"#;

fn scope(user: &str) -> AccountScope {
    AccountScope {
        origin: "https://sync.example.com".parse().unwrap(),
        user_id: user.into(),
    }
}

fn address(workspace: &str, resource: WorkspaceResource) -> DocAddress {
    DocAddress {
        scope: scope("alice"),
        route: DocRoute::Workspace {
            id: workspace.into(),
            resource,
        },
    }
}

fn page(workspace: &str, id: &str) -> DocAddress {
    address(workspace, WorkspaceResource::Page(id.into()))
}

fn peer(workspace: &str, protocol: SyncProtocol) -> LegacyDocumentPeer {
    LegacyDocumentPeer::with_protocol(
        scope("alice"),
        SpaceKind::Workspace(workspace.into()),
        IdConverter::new(workspace),
        protocol,
    )
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(test: &str, version: u8) -> Self {
        let path = std::env::temp_dir().join(format!(
            "affine-cross-device-{}-{test}-{version}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    async fn store(&self) -> SqliteWorkspaceStore {
        SqliteWorkspaceStore::open(&self.0, "native", SERVER, WS)
            .await
            .unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// The SDK owns Engine.IO and Socket.IO. The Rust peer still owns application
// messages, document addresses, and local commit receipts.
const LIVE_NODE: &str = r#"
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import { resolve } from 'node:path';
const [endpoint, modules] = process.argv.slice(1);
const { io } = createRequire(resolve(modules, 'package.json'))('socket.io-client');
const root = new URL(endpoint);
if (!['127.0.0.1', 'localhost', '[::1]'].includes(root.hostname)) {
  throw Error('Use a disposable loopback fixture');
}
const flags = { 'x-affine-version': '0.27.5' };
const sockets = new Map(), spaces = new Map();
let http = 0, wsEvents = 0, wsConnections = 0;
let owner, native, member;
const env = process.env;
const credentials = {
  owner: env.AFFINE_LIVE_OWNER_EMAIL ?? 'alice@example.com',
  member: env.AFFINE_LIVE_MEMBER_EMAIL ?? 'bob@example.com',
  password: env.AFFINE_LIVE_PASSWORD ?? 'Example-only-fixture-password',
};
async function request(path, method, headers, body) {
  http++;
  return fetch(new URL(path, root), {
    method, headers: { ...flags, ...headers }, body, redirect: 'error',
    signal: AbortSignal.timeout(20000),
  });
}
async function jsonRequest(path, data, headers = {}) {
  const resp = await request(path, 'POST', {
    ...headers, 'content-type': 'application/json',
  }, JSON.stringify(data));
  if (!resp.ok) throw Error(path + ' HTTP ' + resp.status);
  return [resp, await resp.json()];
}
function cookieHeaders(actor) {
  return { cookie: actor.cookie, 'x-affine-csrf-token': actor.csrf, origin: root.origin };
}
async function signIn(email, kind) {
  const headers = { 'x-affine-client-kind': kind };
  const [resp, user] = await jsonRequest('/api/auth/sign-in', {
    email, password: credentials.password,
  }, headers);
  if (kind === 'web') {
    const cookie = resp.headers.getSetCookie().map(line => line.split(';')[0]).join('; ');
    const csrf = cookie.split('; ').find(entry => entry.startsWith('affine_csrf_token='))?.split('=')[1];
    if (!cookie || !csrf || !user.id) throw Error('Fixture login did not return Web credentials');
    return { cookie, csrf, id: user.id };
  }
  const [, tokens] = await jsonRequest('/api/auth/session/exchange', {
    code: user.exchangeCode, installationId: '550e8400-e29b-41d4-a716-446655440000',
    platform: 'ios', deviceName: 'Cross-device test',
  }, headers);
  if (!tokens.accessToken) throw Error('Fixture login did not return native credentials');
  return tokens.accessToken;
}
async function gql(actor, query, variables = {}) {
  const [, response] = await jsonRequest('/graphql', { query, variables }, cookieHeaders(actor));
  if (response.errors?.length) {
    throw Error(response.errors.map(error => error.message).join('; '));
  }
  return response.data;
}
const nativeActor = device => device.startsWith('native');
function socket(device) {
  return sockets.get(device);
}
async function connect(device) {
  if (socket(device)) return;
  const actor = device.startsWith('member') ? member : owner;
  const nativeSocket = nativeActor(device);
  const connected = io(endpoint, {
    transports: ['websocket'], forceNew: true, reconnection: false,
    timeout: 10000,
    auth: nativeSocket ? { token: native, tokenType: 'jwt' } : {},
    extraHeaders: nativeSocket ? flags : { ...flags, ...cookieHeaders(actor) },
  });
  sockets.set(device, connected);
  await new Promise((ok, fail) => {
    connected.once('connect', ok);
    connected.once('connect_error', fail);
  });
  wsConnections++;
}
function wireId(id, space, actor, inverse = false) {
  if (!id) return id;
  const actual = spaces.get(space);
  const from = inverse ? actual : space;
  const to = inverse ? space : actual;
  if (id === from) return to;
  const oldUser = inverse ? actor.id : 'alice';
  const newUser = inverse ? 'alice' : actor.id;
  return id.replace('userdata$' + oldUser + '$' + from + '$',
    'userdata$' + newUser + '$' + to + '$').replace('db$' + from + '$', 'db$' + to + '$');
}
async function emit(device, event, logical) {
  await connect(device);
  const actor = device.startsWith('member') ? member : owner;
  const map = item => ({
    ...item, spaceId: spaces.get(item.spaceId),
    docId: wireId(item.docId, item.spaceId, actor),
    ...(item.docIds && { docIds: item.docIds.map(id => wireId(id, item.spaceId, actor)) }),
  });
  const wire = logical.spaces
    ? { ...logical, spaces: logical.spaces.map(map) }
    : map(logical);
  wsEvents++;
  const result = await socket(device).timeout(15000).emitWithAck(event, wire);
  if (event === 'space:load-doc-timestamps' && result.data) {
    result.data = Object.fromEntries(Object.entries(result.data)
      .map(([id, time]) => [wireId(id, logical.spaceId, actor, true), time]));
  }
  return result;
}
async function grant() {
  const ws = spaces.get('workspace');
  if (!member) member = await signIn(credentials.member, 'web');
  const result = await gql(owner,
    'mutation($ws:String!){createInviteLink(workspaceId:$ws,expireTime:OneDay){link}}', {ws});
  const id = result.createInviteLink.link.split('/').at(-1);
  const accepted = await gql(member,
    'mutation($id:String!){acceptInviteById(inviteId:$id)}', {id});
  if (!accepted.acceptInviteById) throw Error('Invitation was not accepted');
  const approval = await gql(owner,
    'mutation($ws:String!,$id:String!){approveMember(workspaceId:$ws,userId:$id)}',
    {ws, id:member.id});
  if (!approval.approveMember) throw Error('Member access was not granted');
}
async function command(input) {
  switch (input.op) {
    case 'start': {
      owner ??= await signIn(credentials.owner, 'web');
      native ??= await signIn(credentials.owner, 'native');
      for (const id of ['workspace', 'other-workspace']) {
        const { createWorkspace } = await gql(owner, 'mutation{createWorkspace{id}}');
        spaces.set(id, createWorkspace.id);
      }
      return Object.fromEntries(spaces);
    }
    case 'disconnect': {
      socket(input.device)?.close();
      sockets.delete(input.device);
      return null;
    }
    case 'emit': return emit(input.device, input.event, input.body);
    case 'membership': {
      if (!input.denied) { await grant(); return null; }
      await grant();
      const joined = await emit('member-before', 'space:join-batch', {
        clientVersion: '0.27.5', protocolVersion: input.version,
        spaces: [{spaceType:'workspace',spaceId:'workspace'}],
      });
      if (!joined.data?.success) throw Error('Member did not join before removal');
      const { revokeMember } = await gql(owner,
        'mutation($ws:String!,$id:String!){revokeMember(workspaceId:$ws,userId:$id)}',
        {ws:spaces.get('workspace'), id:member.id});
      if (!revokeMember) throw Error('Member removal failed');
      socket('member-before')?.close();
      return null;
    }
    case 'http': {
      const headers = Object.fromEntries(input.headers);
      if (input.web) Object.assign(headers, cookieHeaders(owner));
      else headers.authorization = 'Bearer ' + native;
      const resp = await request(input.path, input.method, headers,
        input.body == null ? undefined : Buffer.from(input.body,'base64'));
      return {status:resp.status, headers:[...resp.headers], body:Buffer.from(await resp.arrayBuffer()).toString('base64')};
    }
    case 'finish': {
      for (const value of sockets.values()) value.close();
      for (const ws of spaces.values()) {
        await gql(owner, 'mutation($id:String!){deleteWorkspace(id:$id)}', {id:ws});
      }
      sockets.clear();
      spaces.clear();
      const counts = {http, wsEvents, wsConnections};
      http = wsEvents = wsConnections = 0;
      return counts;
    }
    case 'shutdown': return null;
  }
  throw Error('Unknown fixture command');
}
for await (const line of createInterface({ input:process.stdin, crlfDelay:Infinity })) {
  try {
    const input = JSON.parse(line);
    const value = await command(input);
    console.log(JSON.stringify({value}));
    if (input.op === 'shutdown') break;
  } catch (error) {
    console.log(JSON.stringify({error:String(error)}));
  }
}
"#;

struct LiveTransport {
    process: std::process::Child,
    input: Option<std::process::ChildStdin>,
    output: std::io::BufReader<std::process::ChildStdout>,
    spaces: Value,
}

impl LiveTransport {
    fn new(endpoint: &str) -> Self {
        let modules = std::env::var_os("AFFINE_NODE_MODULES_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.."));
        let mut process = Command::new("node")
            .args(["--input-type=module", "-e", LIVE_NODE, endpoint])
            .arg(modules)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = std::io::BufReader::new(process.stdout.take().unwrap());
        Self {
            process,
            input: Some(input),
            output,
            spaces: Value::Null,
        }
    }

    fn command(&mut self, input: Value) -> Value {
        use std::io::BufRead;
        writeln!(self.input.as_mut().unwrap(), "{input}").unwrap();
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "live driver exited"
        );
        let mut output: Value = serde_json::from_str(&line).unwrap();
        assert!(
            output["error"].is_null(),
            "live {} {}: {}",
            input["op"],
            input["event"],
            output["error"]
        );
        output["value"].take()
    }

    fn close(&mut self) {
        self.command(json!({"op":"shutdown"}));
        drop(self.input.take());
        assert!(self.process.wait().unwrap().success());
    }
}

impl Drop for LiveTransport {
    fn drop(&mut self) {
        if self.process.try_wait().ok().flatten().is_none() {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

struct LiveFixture {
    endpoint: String,
    transport: Arc<Mutex<LiveTransport>>,
}

struct Server {
    spaces: BTreeMap<&'static str, SqliteDocStorage>,
    live: Option<Arc<Mutex<LiveTransport>>>,
    native_links: usize,
    version: u8,
    denied: Option<&'static str>,
    batches: Vec<Vec<String>>,
    loads: Vec<String>,
    now: i64,
}

impl Server {
    async fn new(version: u8, fixture: Option<&LiveFixture>) -> Self {
        let live = fixture.map(|fixture| fixture.transport.clone());
        if let Some(live) = &live {
            let mut live = live.lock().unwrap();
            live.spaces = live.command(json!({"op":"start"}));
        }
        let spaces = if live.is_some() {
            BTreeMap::new()
        } else {
            BTreeMap::from([
                (WS, SqliteDocStorage::new(":memory:")),
                (OTHER_WS, SqliteDocStorage::new(":memory:")),
            ])
        };
        for storage in spaces.values() {
            storage.connect().await.unwrap();
        }
        Self {
            spaces,
            live,
            native_links: 0,
            version,
            denied: None,
            batches: Vec::new(),
            loads: Vec::new(),
            now: 10_000,
        }
    }

    fn finish(&self, scenario: &str) {
        if let Some(live) = &self.live {
            let counts = live.lock().unwrap().command(json!({"op":"finish"}));
            println!("{scenario}: {counts}");
        }
    }

    fn live_event(&self, device: &str, event: &str, body: Value) -> Value {
        self.live.as_ref().unwrap().lock().unwrap().command(json!({
            "op":"emit", "device":device, "event":event, "body":body,
        }))
    }

    fn live_join(&self, workspace: &str, docs: &[&str]) {
        let spaces: Vec<_> = docs
            .iter()
            .map(|id| {
                json!({
                    "spaceType":"workspace","spaceId":workspace,"docId":id,
                })
            })
            .collect();
        let reply = self.live_event(
            "seed",
            "space:join-batch",
            json!({
                "spaces":spaces, "protocolVersion":self.version, "clientVersion":"0.27.5",
            }),
        );
        assert_eq!(reply["data"]["success"], true, "{reply}");
    }

    async fn seed(&self, workspace: &str, ids: &[&str], update: &[u8]) {
        if self.live.is_some() {
            for batch in ids.chunks(100) {
                self.live_join(workspace, batch);
            }
            for id in ids {
                let request = json!({
                    "spaceType":"workspace","spaceId":workspace,"docId":id,
                    "update":BASE64.encode(update),"intent":"create",
                });
                let reply = self.live_event("seed", "space:push-doc-update", request);
                assert!(reply["error"].is_null(), "seed {id}: {reply}");
            }
        } else {
            for id in ids {
                self.spaces[workspace]
                    .push_update(id, update, 1_001)
                    .await
                    .unwrap();
            }
        }
    }

    async fn load(&self, workspace: &str, id: &str) -> Option<Vec<u8>> {
        if self.live.is_some() {
            self.live_join(workspace, &[id]);
            let reply = self.live_event(
                "seed",
                "space:load-doc",
                json!({
                    "spaceType":"workspace","spaceId":workspace,"docId":id,
                }),
            );
            return reply["data"]["missing"]
                .as_str()
                .map(|data| BASE64.decode(data).unwrap());
        }
        self.spaces[workspace]
            .get_doc_readonly(id)
            .await
            .unwrap()
            .map(|record| record.bin)
    }

    fn disconnect(&self, device: &str) {
        if let Some(live) = &self.live {
            live.lock()
                .unwrap()
                .command(json!({"op":"disconnect","device":device}));
        }
    }

    fn revoke(&mut self, denied: bool) {
        if let Some(live) = &self.live {
            live.lock().unwrap().command(json!({
                "op":"membership", "denied":denied, "version":self.version,
            }));
        } else {
            self.denied = denied.then_some(WS);
        }
    }

    async fn reply(&mut self, device: &str, frame: &str) -> Option<String> {
        let frame = frame.strip_prefix("42")?;
        let (ack, body) = frame.split_at(frame.find('[').unwrap());
        let request: Value = serde_json::from_str(body).unwrap();
        let body = &request[1];
        let event = request[0].as_str().unwrap();
        self.now += 1;
        if event == "space:join-batch" {
            assert_eq!(body["protocolVersion"], self.version);
            let entries = body["spaces"].as_array().unwrap();
            assert!(entries.len() <= 100);
            let ids: Vec<_> = entries
                .iter()
                .filter_map(|entry| entry["docId"].as_str().map(str::to_owned))
                .collect();
            if !ids.is_empty() {
                self.batches.push(ids);
            }
        } else if event == "space:load-doc" {
            self.loads.push(body["docId"].as_str().unwrap().into());
        }
        if self.live.is_some() {
            let response = self.live_event(device, event, body.clone());
            return Some(format!("43{ack}[{response}]"));
        }
        let denied = self.denied.is_some_and(|ws| {
            body["spaceId"] == ws
                || body["spaces"]
                    .as_array()
                    .is_some_and(|entries| entries.iter().any(|entry| entry["spaceId"] == ws))
        });
        let response = if denied {
            json!({"error":{"status":403,"code":"ACCESS_DENIED","name":"ACCESS_DENIED","message":"Access denied"}})
        } else {
            match event {
                "space:join-batch" => {
                    json!({"data":{"clientId":"fixture","protocolVersion":self.version,"success":true}})
                }
                "space:leave-batch" => json!({"data":{"success":true}}),
                "space:load-doc" => {
                    let id = body["docId"].as_str().unwrap();
                    let db = &self.spaces[body["spaceId"].as_str().unwrap()];
                    let state = body["stateVector"]
                        .as_str()
                        .map(|state| BASE64.decode(state).unwrap());
                    if let Some(diff) = db.get_doc_diff(id, state.as_deref()).await.unwrap() {
                        json!({"data":{"missing":BASE64.encode(diff.missing),"state":BASE64.encode(diff.state),"timestamp":naive_utc_to_millis(diff.timestamp)}})
                    } else {
                        json!({"error":{"status":404,"code":"DOC_NOT_FOUND","name":"DOC_NOT_FOUND","message":"Document absent"}})
                    }
                }
                "space:load-doc-timestamps" => {
                    let db = &self.spaces[body["spaceId"].as_str().unwrap()];
                    let clocks: BTreeMap<_, _> = db
                        .get_doc_clocks(None)
                        .await
                        .unwrap()
                        .into_iter()
                        .map(|row| (row.doc_id, naive_utc_to_millis(row.timestamp)))
                        .collect();
                    json!({"data":clocks})
                }
                "space:push-doc-update" => {
                    let db = &self.spaces[body["spaceId"].as_str().unwrap()];
                    let id = body["docId"].as_str().unwrap();
                    let bytes = BASE64.decode(body["update"].as_str().unwrap()).unwrap();
                    db.push_update(id, bytes, self.now).await.unwrap();
                    json!({"data":{"accepted":true,"timestamp":self.now}})
                }
                _ => panic!("Unexpected socket event {event}"),
            }
        };
        Some(format!("43{ack}[{response}]"))
    }

    async fn drain_peer(
        &mut self,
        device: &str,
        peer: &mut LegacyDocumentPeer,
    ) -> Vec<PeerSyncEvent> {
        while let Some(action) = peer.next_transport_action() {
            if let PeerTransportAction::SendText(frame) = action
                && let Some(reply) = self.reply(device, &frame).await
            {
                peer.on_input(PeerInput::Text(&reply), self.now).unwrap();
            }
        }
        peer.drain_events()
    }

    async fn connect_peer(
        &mut self,
        device: &str,
        peer: &mut LegacyDocumentPeer,
    ) -> Vec<PeerSyncEvent> {
        for input in [
            PeerInput::Connect(ConnectionAuth::Browser),
            PeerInput::Opened,
            PeerInput::Text(ENGINE_OPEN),
            PeerInput::Text(SOCKET_OPEN),
        ] {
            peer.on_input(input, self.now).unwrap();
        }
        self.drain_peer(device, peer).await
    }
}

async fn native_session(
    store: &SqliteWorkspaceStore,
    protocol: SyncProtocol,
    client: u64,
    user: &str,
) -> WorkspaceSession {
    let account = scope(user);
    let mut session = store
        .load_workspace_session(
            user,
            client,
            HostKind::Native,
            SERVER,
            account.origin.as_str(),
            1_000,
        )
        .await
        .unwrap();
    session
        .bind_document_peer(Box::new(LegacyDocumentPeer::with_protocol(
            account,
            SpaceKind::Workspace(WS.into()),
            IdConverter::new(WS),
            protocol,
        )))
        .unwrap();
    session
}

struct NativeLink {
    transport: MemoryHostBridge,
    url: String,
    consumed: usize,
    device: String,
}

impl NativeLink {
    fn new() -> Self {
        Self {
            transport: MemoryHostBridge::new(HostKind::Native, "native"),
            url: "wss://sync.example.com/socket.io/".into(),
            consumed: 0,
            device: String::new(),
        }
    }

    async fn connect(&mut self, session: &mut WorkspaceSession, server: &mut Server) {
        server.native_links += 1;
        self.device = format!("native-{}", server.native_links);
        session
            .connect_sync(&mut self.transport, &self.url, server.now)
            .unwrap();
        session
            .on_ws_open(&mut self.transport, &self.url, server.now)
            .unwrap();
        for frame in [ENGINE_OPEN, SOCKET_OPEN] {
            session
                .on_ws_text(&mut self.transport, &self.url, frame, server.now)
                .unwrap();
        }
        assert!(
            self.drain(session, server)
                .await
                .iter()
                .any(|event| matches!(event, PeerSyncEvent::Ready))
        );
    }

    async fn drain(
        &mut self,
        session: &mut WorkspaceSession,
        server: &mut Server,
    ) -> Vec<PeerSyncEvent> {
        let mut events = Vec::new();
        for _ in 0..100 {
            events.extend(
                session
                    .on_tick(&mut self.transport, &self.url, server.now)
                    .unwrap(),
            );
            let frames: Vec<_> = (0..16)
                .filter_map(|id| self.transport.ws_sent(WsHandle(id)))
                .flatten()
                .skip(self.consumed)
                .cloned()
                .collect();
            if frames.is_empty() {
                return events;
            }
            self.consumed += frames.len();
            for frame in frames {
                if let Some(reply) = server.reply(&self.device, &frame).await {
                    events.extend(
                        session
                            .on_ws_text(&mut self.transport, &self.url, &reply, server.now)
                            .unwrap(),
                    );
                }
            }
        }
        panic!("Socket requests did not settle");
    }
}

fn add_edit(id: &str, client: u64, baseline: &[u8], edit: &str) -> (Vec<u8>, Vec<u8>) {
    let mut editor = PageDocSession::new(id, client).unwrap();
    editor.apply_remote_update_v1(baseline).unwrap();
    let vector = editor.encode_state_vector_v1().unwrap();
    editor
        .add_block(
            edit,
            BlockSpec::Paragraph {
                text: edit.into(),
                paragraph_type: ParagraphType::Text,
            },
            Some("note-1"),
            None,
            1_100,
        )
        .unwrap();
    (
        editor.encode_update_v1().unwrap(),
        editor.encode_diff_v1(&vector).unwrap(),
    )
}

// Each invocation starts a fresh Node process and restores the IDB double's persisted
// stores. The host module opens the database and reads and writes its own records.
const WEB_IDB: &str = r#"
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { serialize, deserialize } from 'node:v8';
const [host, path, phase] = process.argv.slice(1);
const moduleUrl = name => pathToFileURL(resolve(host, name)).href;
const { createIdbWorkspaceStorage } = await import(moduleUrl('src/idb-storage.js'));
const { createMemoryIdbFactory, createBroadcastBus } =
  await import(moduleUrl('tests/memory-idb.mjs'));
const { account, docId, workspace, frames, receipts } =
  JSON.parse(readFileSync(0, 'utf8'));
const indexedDB = createMemoryIdbFactory();
const storage = createIdbWorkspaceStorage({
  flavour: 'cloud', type: 'workspace', id: workspace, account, indexedDB,
  BroadcastChannelImpl: createBroadcastBus(), now: () => 1000,
});
await storage.open();
const metadata = indexedDB.getMeta(storage.dbName);
if (phase !== 'write') metadata.stores = deserialize(readFileSync(path));
if (phase === 'write') {
  await storage.pushDocUpdatesBatch(frames.map(bin => ({
    docId, bin: Uint8Array.from(Buffer.from(bin, 'base64')),
  })));
}
const advances = [];
for (const seq of receipts) {
  const receipt = await storage.ackLocalSeq(account, docId, seq);
  advances.push(receipt.pushedLocalSeq);
}
if (phase === 'reconcile') {
  const source = await storage.getDocRaw(docId);
  const mergedBin = Uint8Array.from(Buffer.from(frames[0], 'base64'));
  const result = await storage.compactDocWithMerged({docId, mergedBin, source});
  if (!result.compacted) throw Error('The reconciled state was not committed');
}
const prefix = await storage.getPushedLocalSeq(account, docId);
const { updates, snapshot } = await storage.getDocRaw(docId);
storage.close();
if (phase !== 'read') writeFileSync(path, serialize(metadata.stores));
console.log(JSON.stringify({
  prefix, advances,
  snapshot: snapshot == null ? null : Buffer.from(snapshot).toString('base64'),
  rows: updates.length,
  pending: updates.slice(prefix).map(bin => Buffer.from(bin).toString('base64')),
}));
"#;

fn web_idb(
    dir: &TestDir,
    account: &AccountScope,
    workspace: &str,
    doc_id: &str,
    phase: &str,
    frames: &[String],
    receipts: &[u64],
) -> Value {
    let host = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hosts/web");
    let mut child = Command::new("node")
        .args(["--input-type=module", "-e", WEB_IDB])
        .arg(host)
        .arg(dir.0.join("web-idb.bin"))
        .arg(phase)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the Web storage test");
    let request = json!({
        "account":{"origin":account.origin.as_str(),"userId":account.user_id},
        "workspace":workspace,"docId":doc_id,"frames":frames,"receipts":receipts,
    });
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "Web storage {phase} failed");
    serde_json::from_slice(&result.stdout).unwrap()
}

#[tokio::test]
async fn offline_web_and_sqlite_edits_merge_after_reopen_with_contiguous_receipts() {
    for (protocol, version) in PROTOCOLS {
        offline_reopen(protocol, version, None).await;
    }
}

async fn offline_reopen(protocol: SyncProtocol, version: u8, fixture: Option<&LiveFixture>) {
    let dir = TestDir::new("offline", version);
    let mut server = Server::new(version, fixture).await;
    let store = dir.store().await;
    let mut native = native_session(&store, protocol, 101, "alice").await;
    let (summary, pending) = native
        .create_document(
            "Shared page",
            EditorDocMode::Page,
            Some("create-page"),
            1_001,
        )
        .unwrap();
    let id = summary.id.as_str();
    store
        .persist_pending_updates(&pending, None, 1_001)
        .await
        .unwrap();
    let baseline = native.doc_update_v1(id).unwrap();
    let root = native
        .directory()
        .lock_directory()
        .db()
        .root()
        .encode_update_v1()
        .unwrap();
    server.seed(WS, &[WS], &root).await;
    let mut link = NativeLink::new();
    link.connect(&mut native, &mut server).await;
    link.drain(&mut native, &mut server).await;
    store
        .flush_session_mutations(&mut native, None, server.now)
        .await
        .unwrap();
    let account = scope("alice");
    let prefix = store
        .storage()
        .get_contiguous_seq_watermark(&account, id)
        .await
        .unwrap()
        .unwrap()
        .contiguous_acked_seq
        .unwrap();

    // Persist each device's offline edit with the other device absent.
    server.disconnect(&link.device);
    native
        .on_ws_error(&mut link.transport, &link.url, "Offline", server.now)
        .unwrap();
    let (_, native_delta) = add_edit(id, 102, &baseline, "native-offline");
    assert!(
        native
            .merge_local_doc_update(id, &native_delta, server.now + 1)
            .unwrap()
    );
    store
        .flush_session_mutations(&mut native, None, server.now + 1)
        .await
        .unwrap();
    let offline = store
        .storage()
        .get_contiguous_seq_watermark(&account, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(offline.contiguous_acked_seq, Some(prefix));
    assert_eq!(
        offline.pending_commits.keys().copied().collect::<Vec<_>>(),
        [prefix + 1]
    );
    drop(native);
    store.close().await;
    let (_, web_delta) = add_edit(id, 103, &baseline, "web-offline");
    let (_, second_delta) = add_edit(id, 107, &baseline, "web-second");
    let updates = [BASE64.encode(web_delta), BASE64.encode(second_delta)];
    web_idb(&dir, &account, WS, id, "write", &updates, &[]);
    let reopened = web_idb(&dir, &account, WS, id, "read", &[], &[]);
    assert_eq!(reopened["prefix"], 0);
    assert_eq!(reopened["pending"], json!(updates));

    let mut web = peer(WS, protocol);
    server.connect_peer("web", &mut web).await;
    let mut receipts = Vec::new();
    for (index, update) in reopened["pending"].as_array().unwrap().iter().enumerate() {
        web.push(
            PushUpdate {
                address: page(WS, id),
                update_v1: BASE64.decode(update.as_str().unwrap()).unwrap(),
                seq: LocalSeq(index as u64 + 1),
                intent: PushIntent::Update,
            },
            server.now,
        )
        .unwrap();
        receipts.extend(
            server
                .drain_peer("web", &mut web)
                .await
                .into_iter()
                .filter_map(|event| match event {
                    PeerSyncEvent::Committed { receipt, .. } => {
                        assert_eq!(receipt.address, page(WS, id));
                        Some(receipt.seq.0)
                    }
                    _ => None,
                }),
        );
    }
    assert_eq!(receipts, [1, 2]);
    receipts.reverse();
    let acked = web_idb(&dir, &account, WS, id, "ack", &[], &receipts);
    assert_eq!(acked["advances"], json!([0, 2]));
    let reopened = web_idb(&dir, &account, WS, id, "read", &[], &[]);
    assert_eq!(reopened["prefix"], 2);
    assert_eq!(reopened["pending"], json!([]));

    let store = dir.store().await;
    let mut native = native_session(&store, protocol, 104, "alice").await;
    assert!(native.has_pending_push(id));
    let mut link = NativeLink::new();
    link.connect(&mut native, &mut server).await;
    let _ = store
        .open_or_hydrate_document(&mut native, id, server.now)
        .await;
    link.drain(&mut native, &mut server).await;
    store
        .flush_session_mutations(&mut native, None, server.now)
        .await
        .unwrap();
    let settled = store
        .storage()
        .get_contiguous_seq_watermark(&account, id)
        .await
        .unwrap()
        .unwrap();
    // The reconcile push takes the next sequence and covers the saved offline edit.
    assert_eq!(settled.contiguous_acked_seq, Some(prefix + 2));
    assert!(settled.pending_commits.is_empty());
    assert!(!native.has_pending_push(id));
    let snapshot = native.doc_snapshot(id).unwrap();
    assert!(snapshot.block("native-offline").is_some());
    assert!(snapshot.block("web-offline").is_some());
    assert!(snapshot.block("web-second").is_some());

    web.load(page(WS, id), server.now).unwrap();
    let events = server.drain_peer("web", &mut web).await;
    let update = events
        .into_iter()
        .find_map(|event| match event {
            PeerSyncEvent::Loaded { diff, .. } => Some(diff.update_v1),
            _ => None,
        })
        .unwrap();
    web_idb(
        &dir,
        &account,
        WS,
        id,
        "reconcile",
        &[BASE64.encode(&update)],
        &[],
    );
    let web_cold = web_idb(&dir, &account, WS, id, "read", &[], &[]);
    assert_eq!(web_cold["prefix"], 2);
    assert_eq!(web_cold["rows"], 0);
    assert_eq!(web_cold["pending"], json!([]));
    let mut web_page = PageDocSession::new(id, 105).unwrap();
    let stored = BASE64
        .decode(web_cold["snapshot"].as_str().unwrap())
        .unwrap();
    web_page.apply_remote_update_v1(&stored).unwrap();
    let native_cold = store.load_doc_session(id, 108).await.unwrap().unwrap();
    assert_eq!(
        web_page.encode_state_vector_v1().unwrap(),
        native_cold.encode_state_vector_v1().unwrap(),
    );
    let snapshot = web_page.read_page_snapshot().unwrap();
    assert!(snapshot.block("native-offline").is_some());
    assert!(snapshot.block("web-offline").is_some());
    assert!(snapshot.block("web-second").is_some());
    let root = server.load(WS, WS).await.unwrap();
    let root = WorkspaceRootDoc::from_update_v1(WS, 106, &root).unwrap();
    let pages = root.list_pages().unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, id);
    store.close().await;
    server.finish("offline_reopen");
}

#[tokio::test]
async fn thousand_page_inventory_persists_cold_bodies_and_bounds_subscriptions() {
    for (protocol, version) in PROTOCOLS {
        cold_inventory(protocol, version, None).await;
    }
}

async fn cold_inventory(protocol: SyncProtocol, version: u8, fixture: Option<&LiveFixture>) {
    let dir = TestDir::new("inventory", version);
    let mut server = Server::new(version, fixture).await;
    let store = dir.store().await;
    let mut root = WorkspaceRootDoc::new(WS, 201);
    root.initialize_meta().unwrap();
    let ids: Vec<_> = (0..1000).map(|index| format!("page-{index:04}")).collect();
    for id in &ids {
        root.create_page(PageIdSource::Explicit(id), id, 1_000)
            .unwrap();
    }
    let root_update = root.encode_update_v1().unwrap();
    server.seed(WS, &[WS], &root_update).await;
    store
        .storage()
        .push_update(WS, root_update, 1_001)
        .await
        .unwrap();
    let mut native = native_session(&store, protocol, 202, "alice").await;
    assert_eq!(native.loaded_doc_count(), 0);
    assert_eq!(
        native
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .unwrap()
            .len(),
        1000
    );

    let mut web = peer(WS, protocol);
    server.connect_peer("web", &mut web).await;
    assert!(server.loads.is_empty());
    let first_page_batch = server.batches.len();
    let addresses: Vec<_> = ids.iter().map(|id| page(WS, id)).collect();
    web.subscribe(&addresses, server.now).unwrap();
    let events = server.drain_peer("web", &mut web).await;
    let joined: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            PeerSyncEvent::Subscribed { addresses } => Some(addresses),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(joined.len(), ids.len());
    let joined_ids: BTreeSet<_> = joined
        .iter()
        .map(|address| address.workspace_storage_key(&scope("alice"), WS).unwrap())
        .collect();
    assert_eq!(joined_ids, ids.iter().cloned().collect());
    assert_eq!(
        server.batches[first_page_batch..]
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![100; 10]
    );
    assert!(server.loads.is_empty());

    let mut template = PageDocSession::new("template", 203).unwrap();
    template
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Page body".into(),
            },
            None,
            None,
            1_002,
        )
        .unwrap();
    let update = template.encode_update_v1().unwrap();
    let doc_ids: Vec<_> = ids.iter().map(String::as_str).collect();
    server.seed(WS, &doc_ids, &update).await;
    let mut native_link = NativeLink::new();
    native_link.connect(&mut native, &mut server).await;
    let cold_count = |server: &Server| {
        server
            .loads
            .iter()
            .filter(|id| id.starts_with("page-"))
            .count()
    };
    assert!((1..=3).contains(&cold_count(&server)));
    assert_eq!(native.loaded_doc_count(), 0);
    let last = ids.last().unwrap();
    let result = store
        .open_or_hydrate_document(&mut native, last, server.now)
        .await;
    assert!(matches!(result, Err(affine_client::ClientError::DocumentLoading(id)) if &id == last));
    native_link.drain(&mut native, &mut server).await;
    assert!(native.doc_snapshot(last).unwrap().block("root").is_some());

    for _ in 0..=ids.len().div_ceil(3) {
        let before = cold_count(&server);
        store
            .flush_session_mutations(&mut native, None, server.now)
            .await
            .unwrap();
        native_link.drain(&mut native, &mut server).await;
        assert!(cold_count(&server) - before <= 3);
        assert_eq!(native.loaded_doc_count(), 1);
        if cold_count(&server) == ids.len() && native.pending_catalog_writes().is_empty() {
            break;
        }
    }
    assert_eq!(cold_count(&server), ids.len());
    assert_eq!(
        store.storage().existing_doc_ids(&ids).await.unwrap().len(),
        ids.len()
    );

    let mut released = BTreeSet::new();
    for frame in (0..16)
        .filter_map(|id| native_link.transport.ws_sent(WsHandle(id)))
        .flatten()
    {
        let Some((_, payload)) = frame.split_once('[') else {
            continue;
        };
        let packet: Value = serde_json::from_str(&format!("[{payload}")).unwrap();
        if packet[0].as_str() == Some("space:leave-batch") {
            released.extend(
                packet[1]["docIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
    }
    assert_eq!(released, ids[..ids.len() - 1].iter().cloned().collect());
    store.close().await;
    server.finish("cold_inventory");
}

#[derive(Clone, Default)]
struct BlobTransport {
    memory: Arc<Mutex<BTreeMap<(String, String), Vec<u8>>>>,
    live: Option<Arc<Mutex<LiveTransport>>>,
}

impl RawHttpTransport for BlobTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(async move {
            let url = url::Url::parse(&request.url).unwrap();
            if let Some(live) = &self.live {
                let method = match request.method {
                    ApiHttpMethod::Get => "GET",
                    ApiHttpMethod::Post => "POST",
                    other => panic!("Unexpected blob method {other:?}"),
                };
                let path = url[url::Position::BeforePath..].to_owned();
                let response = live.lock().unwrap().command(json!({
                    "op":"http", "path":path, "method":method,
                    "headers":request.headers,
                    "web":request.credentials_mode == CredentialsMode::SameOrigin,
                    "body":request.body.map(|bytes| BASE64.encode(bytes)),
                }));
                return Ok(RawHttpResponse {
                    status: response["status"].as_u64().unwrap() as u16,
                    headers: serde_json::from_value(response["headers"].clone()).unwrap(),
                    body: BASE64.decode(response["body"].as_str().unwrap()).unwrap(),
                });
            }
            let mut blobs = self.memory.lock().unwrap();
            let (status, body) = match request.method {
                ApiHttpMethod::Post => {
                    assert_eq!(url.path(), "/graphql");
                    assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
                    let content_type = request
                        .headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                        .unwrap();
                    let boundary = content_type.1.split("boundary=").nth(1).unwrap();
                    let body = request.body.unwrap();
                    let delimiter = format!("\r\n--{boundary}");
                    let positions: Vec<_> = body
                        .windows(delimiter.len())
                        .enumerate()
                        .filter_map(|(at, bytes)| (bytes == delimiter.as_bytes()).then_some(at))
                        .collect();
                    let operations = &body[..positions[0]];
                    let separator = |part: &[u8]| {
                        part.windows(4)
                            .position(|bytes| bytes == b"\r\n\r\n")
                            .unwrap()
                            + 4
                    };
                    let operations: Value =
                        serde_json::from_slice(&operations[separator(operations)..]).unwrap();
                    assert_eq!(operations["operationName"], "setBlob");
                    let workspace = operations["variables"]["workspaceId"].as_str().unwrap();
                    let file_part = &body[positions[1] + delimiter.len()..positions[2]];
                    let bytes = file_part[separator(file_part)..].to_vec();
                    let key = compute_blob_key(&bytes);
                    blobs.insert((workspace.into(), key.clone()), bytes);
                    (
                        200,
                        serde_json::to_vec(&json!({"data":{"setBlob":key}})).unwrap(),
                    )
                }
                ApiHttpMethod::Get => {
                    assert_eq!(request.credentials_mode, CredentialsMode::Omit);
                    assert!(
                        request
                            .headers
                            .iter()
                            .any(|(name, value)| name.eq_ignore_ascii_case("authorization")
                                && value == "Bearer native-fixture")
                    );
                    let parts: Vec<_> = url.path_segments().unwrap().collect();
                    // Both servers decode the padding of a SHA-256 key in a path segment.
                    let name = parts.last().unwrap().replace("%3D", "=");
                    let key = (parts[2].into(), name);
                    blobs
                        .get(&key)
                        .map_or((404, Vec::new()), |bytes| (200, bytes.clone()))
                }
                method => panic!("Unexpected HTTP method {method:?}"),
            };
            Ok(RawHttpResponse {
                status,
                body,
                headers: Vec::new(),
            })
        })
    }
}

const PNG: [u8; 70] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 16, 49, 10, 248, 15, 0, 2,
    138, 1, 150, 109, 220, 0, 128, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[tokio::test]
async fn web_uploads_png_and_pdf_and_native_verifies_original_bytes() {
    blob_exchange(1, None).await;
}

async fn blob_exchange(version: u8, fixture: Option<&LiveFixture>) {
    let server = Server::new(version, fixture).await;
    let transport = BlobTransport {
        live: server.live.clone(),
        ..BlobTransport::default()
    };
    let actual_space = |id: &str| {
        server.live.as_ref().map_or_else(
            || id.to_owned(),
            |live| live.lock().unwrap().spaces[id].as_str().unwrap().to_owned(),
        )
    };
    let workspace = actual_space(WS);
    let other = actual_space(OTHER_WS);
    let account = AccountScope {
        origin: fixture.map_or_else(
            || scope("alice").origin,
            |fixture| fixture.endpoint.parse().unwrap(),
        ),
        user_id: "alice".into(),
    };
    let source = |workspace: &str| {
        AuthorizedBlobSource::Current(DocAddress {
            scope: account.clone(),
            route: DocRoute::Workspace {
                id: workspace.into(),
                resource: WorkspaceResource::Page("page".into()),
            },
        })
    };
    const PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
    let mut page_doc = PageDocSession::new("page", 301).unwrap();
    page_doc
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Media".into(),
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    page_doc
        .add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1_001,
        )
        .unwrap();
    page_doc
        .add_block(
            "image",
            BlockSpec::Image {
                source_id: compute_blob_key(&PNG),
                caption: String::new(),
                width: 1.0,
                height: 1.0,
                xywh: None,
            },
            Some("note"),
            None,
            1_002,
        )
        .unwrap();
    page_doc
        .add_block(
            "file",
            BlockSpec::Attachment {
                name: "fixture.pdf".into(),
                size: PDF.len() as i64,
                mime_type: "application/pdf".into(),
                source_id: compute_blob_key(PDF),
                caption: String::new(),
                embed: false,
            },
            Some("note"),
            None,
            1_003,
        )
        .unwrap();
    let mut root = WorkspaceRootDoc::new(WS, 302);
    root.initialize_meta().unwrap();
    root.create_page(PageIdSource::Explicit("page"), "Media", 1_000)
        .unwrap();
    server
        .seed(WS, &[WS], &root.encode_update_v1().unwrap())
        .await;
    server
        .seed(WS, &["page"], &page_doc.encode_update_v1().unwrap())
        .await;

    let mut web = CompatV027Adapter::new(
        transport.clone(),
        HttpClient::Web {
            origin: account.origin.clone(),
        },
        1_000,
    );
    web.bind_cookie(Some(account.clone()));
    let mut native = CompatV027Adapter::new(
        transport,
        HttpClient::Native(NativeClient {
            installation_id: "fixture".into(),
            platform: NativePlatform::Ios,
            device_name: None,
        }),
        1_000,
    );
    native.bind_bearer(Some((account.clone(), "native-fixture".into())));
    for (mime, bytes) in [("image/png", PNG.as_slice()), ("application/pdf", PDF)] {
        let key = compute_blob_key(bytes);
        let receipt = web
            .upload(&account, &workspace, &key, mime, bytes.to_vec())
            .await
            .unwrap();
        assert_eq!(receipt.key, key);
        let download = native.download(&source(&workspace), &key).await.unwrap();
        assert_eq!(download, bytes);
        assert_eq!(compute_blob_key(&download), key);
        let outside = native.get_blob(&source(&other), &key).await;
        assert!(
            matches!(outside, Ok(None) | Err(RemoteError::PermissionRevoked)),
            "{outside:?}"
        );
    }
    // A live server reads a blob only for a document that it holds and that refers to it.
    if fixture.is_none() {
        queue_round_trip(&account, &workspace, web, native).await;
    }
    server.finish("blob_exchange");
}

/// A local blob store with nothing in it.
struct EmptyStore;

impl LocalBlobReader for EmptyStore {
    fn read_blob<'a>(
        &'a mut self,
        _: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<u8>>> + 'a>> {
        Box::pin(async { None })
    }
}

/// Run one blob pass of `session` with `port` to its end.
async fn blob_pass(
    queue: &mut BlobSyncQueue,
    session: &Mutex<WorkspaceSession>,
    port: Box<dyn BlobPort>,
) -> BlobPassReport {
    let mut port = Some(port);
    std::future::poll_fn(|cx| {
        match queue
            .poll(
                session,
                BlobSyncAccess::ReadWrite,
                || (port.take().expect("one pass"), Box::new(EmptyStore)),
                cx.waker(),
                2_000,
            )
            .expect("poll blob queue")
        {
            Some(report) => std::task::Poll::Ready(report),
            None => {
                assert!(queue.is_running(), "the test must queue blob work");
                std::task::Poll::Pending
            }
        }
    })
    .await
}

/// A blob that one device adds goes up through its blob queue, and a document on another device
/// that refers to it brings it down once through that device's queue.
async fn queue_round_trip(
    account: &AccountScope,
    workspace: &str,
    web: CompatV027Adapter<BlobTransport>,
    native: CompatV027Adapter<BlobTransport>,
) {
    let session = |client: u64| {
        let mut session = WorkspaceSession::new(
            workspace,
            &account.user_id,
            client,
            HostKind::Native,
            SERVER,
            account.origin.as_str(),
            1_000,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(LegacyDocumentPeer::new(
                account.clone(),
                SpaceKind::Workspace(workspace.into()),
                IdConverter::new(workspace),
            )))
            .unwrap();
        Mutex::new(session)
    };
    let image = [PNG.as_slice(), b"queue round trip"].concat();
    let key = compute_blob_key(&image);
    let (web_session, native_session) = (session(401), session(402));
    assert!(
        web_session
            .lock()
            .unwrap()
            .queue_editor_blob(&key, Arc::new(image.clone()), "image/png", 1_500)
            .unwrap()
    );
    let report = blob_pass(&mut BlobSyncQueue::new(), &web_session, Box::new(web)).await;
    assert_eq!(report.uploaded.as_slice(), std::slice::from_ref(&key));

    let doc = {
        let mut session = native_session.lock().unwrap();
        let (doc, _) = session
            .create_document("Shared", EditorDocMode::Page, None, 1_600)
            .unwrap();
        let doc = doc.id.as_str().to_owned();
        let mut editor = PageDocSession::new(&doc, 403).unwrap();
        editor
            .apply_remote_update_v1(&session.doc_update_v1(&doc).unwrap())
            .unwrap();
        let vector = editor.encode_state_vector_v1().unwrap();
        editor
            .add_block(
                "shared-image",
                BlockSpec::Image {
                    source_id: key.clone(),
                    caption: String::new(),
                    width: 1.0,
                    height: 1.0,
                    xywh: None,
                },
                Some("note-1"),
                None,
                1_700,
            )
            .unwrap();
        session
            .merge_local_doc_update(&doc, &editor.encode_diff_v1(&vector).unwrap(), 1_700)
            .unwrap();
        doc
    };
    let mut queue = BlobSyncQueue::new();
    let report = blob_pass(&mut queue, &native_session, Box::new(native)).await;
    assert_eq!(
        report.fetched.as_slice(),
        std::slice::from_ref(&key),
        "{doc}"
    );
    let mut session = native_session.lock().unwrap();
    assert_eq!(session.displayable_blob(&key).as_deref(), Some(&image));
    assert!(session.blob_record(&key).is_none());
    assert_eq!(session.take_unpersisted_fetched_blobs().len(), 1);
}

#[tokio::test]
async fn web_and_native_share_favorites_only_in_the_same_workspace() {
    for (protocol, version) in PROTOCOLS {
        workspace_favorites(protocol, version, None).await;
    }
}

async fn workspace_favorites(protocol: SyncProtocol, version: u8, fixture: Option<&LiveFixture>) {
    let dir = TestDir::new("favorites", version);
    let mut server = Server::new(version, fixture).await;
    let store = dir.store().await;
    let mut native = native_session(&store, protocol, 301, "alice").await;
    assert!(
        native
            .set_doc_favorite("shared-page-id", true, 1_001)
            .unwrap()
    );
    store
        .flush_session_mutations(&mut native, None, 1_002)
        .await
        .unwrap();
    let mut link = NativeLink::new();
    link.connect(&mut native, &mut server).await;
    link.drain(&mut native, &mut server).await;
    let wire_id = format!("userdata$alice${WS}$favorite");
    assert!(server.load(WS, &wire_id).await.is_some());
    let other_id = format!("userdata$alice${OTHER_WS}$favorite");
    assert!(server.load(OTHER_WS, &other_id).await.is_none());

    let mut web = peer(WS, protocol);
    server.connect_peer("web", &mut web).await;
    let favorite = address(WS, WorkspaceResource::UserFavorite);
    web.load(favorite.clone(), server.now).unwrap();
    let events = server.drain_peer("web", &mut web).await;
    let update = events
        .into_iter()
        .find_map(|event| match event {
            PeerSyncEvent::Loaded { address, diff, .. } if address == favorite => {
                Some(diff.update_v1)
            }
            _ => None,
        })
        .unwrap();
    let mut web_db = WorkspaceDb::new(WS, "alice", 302);
    web_db.merge_remote_favorites(&update).unwrap();
    let favorites = web_db.favorites();
    assert_eq!(favorites.len(), 1);
    assert_eq!(favorites[0].target.id, "shared-page-id");
    let mut other = peer(OTHER_WS, protocol);
    server.connect_peer("web-other", &mut other).await;
    assert_eq!(
        other.load(favorite, server.now),
        Err(RemoteError::PermissionRevoked)
    );
    other
        .load(
            address(OTHER_WS, WorkspaceResource::UserFavorite),
            server.now,
        )
        .unwrap();
    assert!(
        server
            .drain_peer("web-other", &mut other)
            .await
            .iter()
            .any(|event| matches!(event, PeerSyncEvent::Missing { .. }))
    );
    store.close().await;
    server.finish("workspace_favorites");
}

#[tokio::test]
async fn revoked_member_updates_stay_sealed_across_reopen_until_access_is_restored() {
    for (protocol, version) in PROTOCOLS {
        member_revocation(protocol, version, None).await;
    }
}

async fn member_revocation(protocol: SyncProtocol, version: u8, fixture: Option<&LiveFixture>) {
    let mut server = Server::new(version, fixture).await;
    let dir = TestDir::new("revoked", version);
    let store = dir.store().await;
    let alice = scope("alice");
    let bob = scope("bob");
    let mut native = native_session(&store, protocol, 401, "alice").await;
    let (summary, pending) = native
        .create_document(
            "Offline draft",
            EditorDocMode::Page,
            Some("private-draft"),
            1_001,
        )
        .unwrap();
    let id = summary.id.as_str();
    store
        .persist_pending_updates(&pending, None, 1_001)
        .await
        .unwrap();
    store
        .flush_session_mutations(&mut native, None, 1_002)
        .await
        .unwrap();

    server.revoke(true);
    let mut member = peer(WS, protocol);
    let revoked = server.connect_peer("member-denied", &mut member).await;
    assert!(
        revoked
            .iter()
            .any(|event| matches!(event, PeerSyncEvent::PermissionRevoked { address: None }))
    );
    let mut auth = AuthCoordinator::new();
    auth.on_permission_revoked(&alice, Some(WS));
    assert_eq!(
        auth.workspace_access(&alice, WS),
        affine_client::AccountAccess::Sealed
    );
    assert_ne!(
        auth.workspace_access(&alice, OTHER_WS),
        affine_client::AccountAccess::Sealed
    );
    let cipher = Sha256HmacCipher::new([7; 32]);
    let sealed = store
        .quarantine_revoked_session_updates(&mut native, &cipher, [5; 24], 1_003)
        .await
        .unwrap();
    assert!(sealed.quarantined_doc_ids.iter().any(|doc| doc == id));
    drop(native);
    store.close().await;

    let store = dir.store().await;
    assert_eq!(
        store
            .storage()
            .list_quarantined_docs_for_scope(&alice)
            .await
            .unwrap()
            .len(),
        sealed.quarantined_doc_ids.len()
    );
    assert!(
        store
            .storage()
            .list_quarantined_docs_for_scope(&bob)
            .await
            .unwrap()
            .is_empty()
    );
    for (client, user) in [(402, "alice"), (403, "bob")] {
        let mut reopened = native_session(&store, protocol, client, user).await;
        assert!(!reopened.has_pending_push(id), "{user}");
        assert!(
            store
                .open_or_hydrate_document(&mut reopened, id, 1_004)
                .await
                .is_err(),
            "{user}"
        );
        assert!(reopened.doc_snapshot(id).is_none(), "{user}");
    }
    let wrong_account = store
        .restore_quarantined_session_updates(&bob, &cipher, 1_005)
        .await
        .unwrap();
    assert!(wrong_account.restored_doc_ids.is_empty());
    server.revoke(false);
    let mut member = peer(WS, protocol);
    assert!(
        server
            .connect_peer("member-restored", &mut member)
            .await
            .iter()
            .any(|event| matches!(event, PeerSyncEvent::Ready))
    );
    auth.restore_access(&alice, Some(WS));
    let restored = store
        .restore_quarantined_session_updates(&alice, &cipher, 1_006)
        .await
        .unwrap();
    assert_eq!(restored.restored_doc_ids, sealed.quarantined_doc_ids);
    let mut reopened = native_session(&store, protocol, 404, "alice").await;
    store
        .open_or_hydrate_document(&mut reopened, id, 1_007)
        .await
        .unwrap();
    assert!(reopened.doc_snapshot(id).is_some());
    store.close().await;
    server.finish("member_revocation");
}

// Use disposable local servers with a fixture owner and member already in place.
// AFFINE_NODE_MODULES_ROOT selects the checkout that supplies socket.io-client.
async fn live_scenarios(variable: &str) {
    let endpoint = std::env::var(variable).expect(variable);
    let fixture = LiveFixture {
        transport: Arc::new(Mutex::new(LiveTransport::new(&endpoint))),
        endpoint,
    };
    let target = Some(&fixture);
    let (protocol, version) = PROTOCOLS[1];
    blob_exchange(version, target).await;
    cold_inventory(protocol, version, target).await;
    offline_reopen(protocol, version, target).await;
    workspace_favorites(protocol, version, target).await;
    member_revocation(protocol, version, target).await;
    fixture.transport.lock().unwrap().close();
}

#[tokio::test]
#[ignore = "live server"]
async fn on_typescript() {
    live_scenarios("AFFINE_LIVE_TS_URL").await;
}

#[tokio::test]
#[ignore = "live server"]
async fn on_riir() {
    live_scenarios("AFFINE_LIVE_RIIR_URL").await;
}
