//! Run the same collaboration tests against two disposable loopback servers.
//! Provision the two fixture users before running either live test.
//! Set AFFINE_COLLAB_COMPACT to a command that compacts a workspace and document.
//! Set AFFINE_COLLAB_SEAT_SEED to a fixture command that adds seven members to a workspace.
//! Use the server compactor with a zero history interval to record each test edit.

#![cfg(not(target_family = "wasm"))]

use std::{
    cell::RefCell,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

use affine_client::{
    ClientError, EditorDocMode, HostKind, MemoryHostBridge, SqliteWorkspaceStore, WorkspaceSession,
    WsHandle,
    history::{
        ArchivedHistoryRevert, HistoryPreviewSession, HistoryRevertError, HistoryRevertSession,
        prepare_revert,
    },
    remote::{
        AuthorizedBlobSource, BlobPort, CatalogPort, DocHistoryEntry, DocHistoryPort,
        DocHistorySnapshot, DocPublicationPort, InviteEntryStatus, InviteLinkTtl, InviteToken,
        LoginExchange, MemberInviteStatus, MemberQuery, MemberUserId, PublicDocAddress,
        PublicDocReader, PublicDocViewMode, RemoteError, RemoteFuture, SessionCredentials,
        SessionPort, WorkspaceMembersPort, WorkspaceRole,
    },
};
use affine_compat_v027::{
    CompatV027Adapter, CompatV027PublicReader,
    api_client::{ApiClientKind, ApiHttpMethod},
    http::{
        CredentialsMode, HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse,
        RawHttpTransport,
    },
    peer::{LegacyDocumentPeer, SyncProtocol},
};
use affine_store::{
    AccountScope, CanonicalOrigin, IdConverter, SpaceKind, blob::compute_blob_key,
    workspace_db::WorkspaceRootDoc,
};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    schema::BlockSpec,
    session::PageDocSession,
};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000_000;
const PASSWORD: &str = "Example-only-fixture-password";
const OWNER_EMAIL: &str = "alice@example.com";
const MEMBER_EMAIL: &str = "bob@example.com";
const PUBLIC_BODY: &str = "Public page text";
const PRIVATE_TITLE: &str = "Private comparison page";
const PRIVATE_BODY: &str = "Private comparison text";
const PNG: [u8; 70] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 16, 49, 10, 248, 15, 0, 2,
    138, 1, 150, 109, 220, 0, 128, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

type Adapter = CompatV027Adapter<Http>;

struct Driver {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Driver {
    fn start(origin: &CanonicalOrigin) -> Rc<RefCell<Self>> {
        let modules = std::env::var("AFFINE_NODE_MODULES_ROOT").expect("Socket.IO SDK directory");
        let source = include_str!("support/collab-socket.mjs");
        let mut child = Command::new("node")
            .args([
                "--input-type=module",
                "-e",
                source,
                origin.as_str(),
                &modules,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the fixture transport");
        Rc::new(RefCell::new(Self {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }))
    }

    fn command(&mut self, input: Value) -> Value {
        writeln!(self.stdin, "{input}").expect("write the fixture command");
        let mut line = String::new();
        assert_ne!(
            self.stdout.read_line(&mut line).unwrap(),
            0,
            "fixture transport exited"
        );
        let reply: Value = serde_json::from_str(&line).expect("decode the fixture reply");
        assert!(
            reply.get("error").is_none(),
            "fixture transport: {}",
            reply["error"]
        );
        reply["data"].clone()
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone)]
struct Http {
    driver: Rc<RefCell<Driver>>,
    anonymous: bool,
    invite_id: Rc<RefCell<Option<String>>>,
    after_accept: Rc<RefCell<Option<RawHttpRequest>>>,
    recovery_error: Rc<RefCell<Option<Value>>>,
}

impl Http {
    fn new(driver: Rc<RefCell<Driver>>, anonymous: bool) -> Self {
        Self {
            driver,
            anonymous,
            invite_id: Rc::default(),
            after_accept: Rc::default(),
            recovery_error: Rc::default(),
        }
    }

    fn request(&self, request: RawHttpRequest) -> RawHttpResponse {
        assert_eq!(request.credentials_mode, CredentialsMode::Omit);
        if self.anonymous {
            assert!(request.headers.iter().all(|(key, _)| {
                !key.eq_ignore_ascii_case("authorization") && !key.eq_ignore_ascii_case("cookie")
            }));
        }
        let method = match request.method {
            ApiHttpMethod::Get => "GET",
            ApiHttpMethod::Head => "HEAD",
            ApiHttpMethod::Post => "POST",
            ApiHttpMethod::Put => "PUT",
            ApiHttpMethod::Delete => "DELETE",
            ApiHttpMethod::Options => "OPTIONS",
        };
        let raw = self.driver.borrow_mut().command(json!({
            "op": "http", "url": request.url, "method": method,
            "headers": request.headers, "body": request.body.map(|bytes| BASE64.encode(bytes)),
        }));
        RawHttpResponse {
            status: serde_json::from_value(raw["status"].clone()).unwrap(),
            headers: serde_json::from_value(raw["headers"].clone()).unwrap(),
            body: BASE64.decode(raw["body"].as_str().unwrap()).unwrap(),
        }
    }
}

impl RawHttpTransport for Http {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(async move {
            let operation = request
                .body
                .as_deref()
                .and_then(|body| serde_json::from_slice::<Value>(body).ok())
                .and_then(|body| body["operationName"].as_str().map(str::to_owned));
            let review_probe = if operation.as_deref() == Some("acceptInviteByInviteId")
                && self.after_accept.borrow().is_some()
            {
                let mutation: Value =
                    serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                Some(RawHttpRequest {
                    method: request.method,
                    url: request.url.clone(),
                    headers: request.headers.clone(),
                    credentials_mode: request.credentials_mode,
                    body: Some(serde_json::to_vec(&json!({
                        "query": "query($inviteId:String!){getInviteInfo(inviteId:$inviteId){status}}",
                        "variables": mutation["variables"],
                    })).unwrap()),
                })
            } else {
                None
            };
            let reply = self.request(request);
            match operation.as_deref() {
                Some("recoverDoc") => {
                    let response: Value = serde_json::from_slice(&reply.body).unwrap();
                    *self.recovery_error.borrow_mut() = response["errors"][0]["extensions"]
                        .as_object()
                        .map(|_| response["errors"][0]["extensions"].clone());
                }
                Some("inviteByEmails") => {
                    let response: Value = serde_json::from_slice(&reply.body).unwrap();
                    *self.invite_id.borrow_mut() = response["data"]["inviteMembers"][0]["inviteId"]
                        .as_str()
                        .map(str::to_owned);
                }
                Some("acceptInviteByInviteId") => {
                    if let Some(revoke) = self.after_accept.borrow_mut().take() {
                        let response: Value = serde_json::from_slice(&reply.body).unwrap();
                        assert_eq!(response["data"]["acceptInviteById"], true, "{response}");
                        let review = self.request(review_probe.unwrap());
                        let review: Value = serde_json::from_slice(&review.body).unwrap();
                        assert_eq!(
                            review["data"]["getInviteInfo"]["status"], "UnderReview",
                            "{review}"
                        );
                        let revoked = self.request(revoke);
                        let revoked: Value = serde_json::from_slice(&revoked.body).unwrap();
                        assert_eq!(revoked["data"]["revokeInviteLink"], true, "{revoked}");
                    }
                }
                _ => {}
            }
            Ok(reply)
        })
    }
}

struct Actor {
    adapter: Adapter,
    scope: AccountScope,
    token: String,
    http: Http,
}

impl Actor {
    async fn sign_in(
        driver: &Rc<RefCell<Driver>>,
        origin: &CanonicalOrigin,
        email: &str,
        device: u16,
    ) -> Self {
        let http = Http::new(driver.clone(), false);
        let mut adapter = CompatV027Adapter::new(
            http.clone(),
            HttpClient::Native(NativeClient {
                installation_id: format!("550e8400-e29b-41d4-a716-{device:012x}"),
                platform: NativePlatform::Electron,
                device_name: Some("Collaboration test".into()),
            }),
            NOW,
        );
        let signed_in = adapter
            .exchange(
                origin,
                LoginExchange::Password {
                    login: email.into(),
                    password: PASSWORD.into(),
                },
            )
            .await
            .unwrap();
        let SessionCredentials::Tokens { access_token, .. } = signed_in.credentials else {
            panic!("fixture login returned no access token");
        };
        adapter.bind_bearer(Some((signed_in.scope.clone(), access_token.clone())));
        Self {
            adapter,
            scope: signed_in.scope,
            token: access_token,
            http,
        }
    }

    async fn new_workspace(&mut self) -> String {
        let mut root = WorkspaceRootDoc::new("initial-root", 19);
        root.initialize_meta().unwrap();
        let seed = root.encode_update_v1().unwrap();
        self.adapter
            .create_workspace(&self.scope, "Collaboration", Some(seed))
            .await
            .unwrap()
            .id
    }

    fn graphql_request(&self, query: &str, variables: Value) -> RawHttpRequest {
        RawHttpRequest {
            url: format!("{}/graphql", self.scope.origin),
            method: ApiHttpMethod::Post,
            credentials_mode: CredentialsMode::Omit,
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("x-affine-version".into(), "0.27.5".into()),
                ("x-affine-client-kind".into(), "native".into()),
                ("authorization".into(), format!("Bearer {}", self.token)),
            ],
            body: Some(
                serde_json::to_vec(&json!({"query": query, "variables": variables})).unwrap(),
            ),
        }
    }

    fn revoke_after_accept(&self, wire: &Http, workspace: &str) {
        *wire.after_accept.borrow_mut() = Some(self.graphql_request(
            "mutation($ws:String!){revokeInviteLink(workspaceId:$ws)}",
            json!({"ws": workspace}),
        ));
    }

    fn create_fixture_user(&self, email: &str) {
        let reply = self.http.request(self.graphql_request(
            "mutation($input:CreateUserInput!){createUser(input:$input){id}}",
            json!({"input":{"email":email,"name":"Collaboration member","password":PASSWORD}}),
        ));
        let reply: Value = serde_json::from_slice(&reply.body).unwrap();
        assert!(
            reply["data"]["createUser"]["id"].is_string(),
            "User creation failed: {}",
            reply["errors"]
        );
    }

    async fn invite(&mut self, workspace: &str, email: &str, wire: &Http) -> InviteToken {
        let outcomes = self
            .adapter
            .invite_by_emails(&self.scope, workspace, &[email.into()])
            .await
            .unwrap();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].status, InviteEntryStatus::Invited);
        InviteToken::new(
            wire.invite_id
                .borrow_mut()
                .take()
                .expect("email invitation ID"),
        )
    }
}

fn invite_token(url: &str) -> InviteToken {
    let url = url::Url::parse(url).unwrap();
    InviteToken::new(url.path_segments().unwrap().next_back().unwrap())
}

fn member_page(skip: u32, take: u32) -> MemberQuery {
    MemberQuery {
        skip,
        take,
        query: None,
    }
}

async fn memberships(
    owner: &mut Actor,
    owner_http: &Http,
    member: &mut Actor,
    member_http: &Http,
    ts: bool,
) -> String {
    let raced = owner.new_workspace().await;
    let link = owner
        .adapter
        .create_invite_link(&owner.scope, &raced, InviteLinkTtl::OneDay)
        .await
        .unwrap();
    assert_eq!(
        owner
            .adapter
            .get_invite_link(&owner.scope, &raced)
            .await
            .unwrap()
            .unwrap()
            .link,
        link.link
    );
    let token = invite_token(&link.link);
    let preview = member
        .adapter
        .preview_invite(&member.scope, &token)
        .await
        .unwrap();
    assert_eq!(preview.workspace_id, raced);
    if ts {
        assert_eq!(preview.status, None);
    }
    owner.revoke_after_accept(member_http, &raced);
    assert_eq!(
        member.adapter.accept_invite(&member.scope, &token).await,
        Err(RemoteError::InvalidOrExpiredInvite)
    );
    assert!(
        owner
            .adapter
            .get_invite_link(&owner.scope, &raced)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !member
            .adapter
            .list_workspaces(&member.scope)
            .await
            .unwrap()
            .iter()
            .any(|ws| ws.id == raced)
    );

    let workspace = owner.new_workspace().await;
    let token = owner.invite(&workspace, MEMBER_EMAIL, owner_http).await;
    assert_eq!(
        member
            .adapter
            .accept_invite(&member.scope, &token)
            .await
            .unwrap(),
        MemberInviteStatus::Accepted
    );
    assert!(
        member
            .adapter
            .list_workspaces(&member.scope)
            .await
            .unwrap()
            .iter()
            .any(|ws| ws.id == workspace)
    );

    let page_one = owner
        .adapter
        .list_members(&owner.scope, &workspace, member_page(0, 1))
        .await
        .unwrap();
    let page_two = owner
        .adapter
        .list_members(&owner.scope, &workspace, member_page(1, 1))
        .await
        .unwrap();
    assert!(page_one.has_more);
    assert!(!page_two.has_more);
    let roles = [page_one.members[0].role, page_two.members[0].role];
    assert!(roles.contains(&WorkspaceRole::Owner));
    assert!(roles.contains(&WorkspaceRole::Collaborator));
    let member_id = MemberUserId(member.scope.user_id.clone());
    for role in [WorkspaceRole::Admin, WorkspaceRole::Collaborator] {
        let outcome = owner
            .adapter
            .update_member_role(&owner.scope, &workspace, &member_id, role)
            .await;
        assert_eq!(outcome, Err(RemoteError::PermissionRevoked));
        let members = owner
            .adapter
            .list_members(&owner.scope, &workspace, member_page(0, 10))
            .await
            .unwrap();
        let member = members
            .members
            .iter()
            .find(|record| record.user_id.as_ref() == Some(&member_id.0))
            .unwrap();
        assert_eq!(member.role, WorkspaceRole::Collaborator);
    }
    let owner_caps = owner
        .adapter
        .workspace_capabilities(&owner.scope, &workspace)
        .await
        .unwrap();
    let member_caps = member
        .adapter
        .workspace_capabilities(&member.scope, &workspace)
        .await
        .unwrap();
    assert!(owner_caps.users_manage);
    assert!(!member_caps.users_manage);
    assert_eq!(owner_caps.seat_limit, Some(10));
    fill_last_seat(owner, owner_http, &workspace).await;
    workspace
}

async fn fill_last_seat(owner: &mut Actor, wire: &Http, workspace: &str) {
    let seed = std::env::var_os("AFFINE_COLLAB_SEAT_SEED").expect("seat fixture command");
    assert!(
        std::process::Command::new(seed)
            .arg(workspace)
            .status()
            .unwrap()
            .success()
    );
    let before = owner
        .adapter
        .list_members(&owner.scope, workspace, member_page(0, 10))
        .await
        .unwrap();
    assert_eq!(before.total_count, 9);
    assert!(
        before
            .members
            .iter()
            .all(|member| member.status == MemberInviteStatus::Accepted)
    );

    let email = "seat-10@example.com";
    owner.create_fixture_user(email);
    let mut user = Actor::sign_in(&wire.driver, &owner.scope.origin, email, 10).await;
    let invitation = owner.invite(workspace, email, wire).await;
    assert_eq!(
        user.adapter
            .accept_invite(&user.scope, &invitation)
            .await
            .unwrap(),
        MemberInviteStatus::Accepted
    );

    let rejected = owner
        .adapter
        .invite_by_emails(&owner.scope, workspace, &["seat-11@example.com".into()])
        .await;
    assert_eq!(rejected.unwrap_err(), RemoteError::SeatLimitExceeded);
    let page = owner
        .adapter
        .list_members(&owner.scope, workspace, member_page(0, 11))
        .await
        .unwrap();
    assert_eq!(page.total_count, 10);
    assert_eq!(page.members.len(), 10);
    assert!(
        page.members
            .iter()
            .all(|member| member.status == MemberInviteStatus::Accepted)
    );
    assert!(page.members.iter().any(|member| {
        member.user_id.as_deref() == Some(&user.scope.user_id)
            && member.status == MemberInviteStatus::Accepted
    }));
    println!(
        "Seat limit: 10 active members. The last invitation succeeded and the next returned SeatLimitExceeded."
    );
}

async fn publication(
    owner: &mut Actor,
    reader: &mut CompatV027PublicReader<Http>,
    anonymous: &Http,
    workspace: &str,
    id: &str,
    wrong_id: &str,
    key: &str,
) {
    let address = PublicDocAddress {
        origin: owner.scope.origin.clone(),
        workspace_id: workspace.into(),
        doc_id: id.into(),
    };
    for mode in [PublicDocViewMode::Page, PublicDocViewMode::Edgeless] {
        let published = owner
            .adapter
            .publish_doc(&owner.scope, workspace, id, mode)
            .await
            .unwrap();
        assert_eq!(reader.head_public_doc(&address).await.unwrap().mode, mode);
        assert!(published.public);
    }
    let contents = reader.fetch_public_doc(&address).await.unwrap();
    assert_eq!(contents.mode, PublicDocViewMode::Edgeless);
    let mut page = PageDocSession::new(id, 710).unwrap();
    page.apply_remote_update_v1(&contents.doc_update_v1)
        .unwrap();
    let page = page.read_page_snapshot().unwrap();
    assert_eq!(page.title(), "First title");
    assert_eq!(body_text(&page), PUBLIC_BODY);
    let root_bytes = contents.public_root_update_v1.unwrap();
    let root = WorkspaceRootDoc::from_update_v1(workspace, 711, &root_bytes).unwrap();
    assert_eq!(root.get_page(id).unwrap().unwrap().title, "First title");
    let wrong = PublicDocAddress {
        doc_id: wrong_id.into(),
        ..address.clone()
    };
    assert_eq!(
        reader.head_public_doc(&wrong).await.unwrap_err(),
        RemoteError::PermissionRevoked
    );
    assert_eq!(
        reader.fetch_public_doc(&wrong).await.unwrap_err(),
        RemoteError::PermissionRevoked
    );
    let blob = reader.fetch_public_blob(&address, key).await.unwrap();
    assert_eq!(blob.bytes, PNG);
    assert_eq!(compute_blob_key(&blob.bytes), key);
    owner
        .adapter
        .revoke_public_doc(&owner.scope, workspace, id)
        .await
        .unwrap();
    assert_eq!(
        reader.head_public_doc(&address).await.unwrap_err(),
        RemoteError::PermissionRevoked
    );
    assert_eq!(
        reader.fetch_public_doc(&address).await.unwrap_err(),
        RemoteError::PermissionRevoked
    );
    assert_eq!(
        reader.fetch_public_blob(&address, key).await.unwrap_err(),
        RemoteError::PermissionRevoked
    );
    let root = anonymous.request(RawHttpRequest {
        url: format!(
            "{}/api/workspaces/{}/public-docs/{}/root-doc",
            address.origin, address.workspace_id, address.doc_id
        ),
        method: ApiHttpMethod::Get,
        headers: vec![("x-affine-version".into(), "0.27.5".into())],
        body: None,
        credentials_mode: CredentialsMode::Omit,
    });
    assert!(
        matches!(root.status, 403 | 404),
        "root document HTTP {}",
        root.status
    );
}

async fn revoked_member(
    owner: &mut Actor,
    member: &mut Actor,
    workspace: &str,
    id: &str,
    entry: &affine_client::remote::DocHistoryEntry,
    ts: bool,
) {
    member
        .adapter
        .leave_workspace(&member.scope, workspace)
        .await
        .unwrap();
    assert_eq!(
        member
            .adapter
            .list_members(&member.scope, workspace, member_page(0, 1))
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked
    );
    assert_eq!(
        member
            .adapter
            .publish_doc(&member.scope, workspace, id, PublicDocViewMode::Page)
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked
    );
    assert_eq!(
        member
            .adapter
            .list_doc_histories(&member.scope, workspace, id, None, 1)
            .await
            .unwrap_err(),
        RemoteError::PermissionRevoked
    );
    let before = owner
        .adapter
        .list_doc_histories(&owner.scope, workspace, id, None, 99)
        .await
        .unwrap()
        .entries;
    let denied = member
        .adapter
        .archive_before_recover(&member.scope, workspace, id, entry)
        .await;
    let wire = member.http.recovery_error.borrow_mut().take().unwrap();
    let (status, name, error) = if ts {
        (500, "INTERNAL_SERVER_ERROR", RemoteError::TransientNetwork)
    } else {
        (403, "DOC_ACTION_DENIED", RemoteError::PermissionRevoked)
    };
    assert_eq!(denied, Err(error));
    assert_eq!(wire["status"], status);
    assert_eq!(wire["name"], name);
    assert_eq!(
        owner
            .adapter
            .list_doc_histories(&owner.scope, workspace, id, None, 99)
            .await
            .unwrap()
            .entries,
        before
    );
    println!("Revoked recoverDoc reported {status} {name}. Server history did not change.");
}

struct Device {
    store: SqliteWorkspaceStore,
    workspace: WorkspaceSession,
    endpoint: String,
    host: MemoryHostBridge,
    driver: Rc<RefCell<Driver>>,
    number: u64,
    now: i64,
    sent: usize,
}

impl Device {
    async fn open(path: &std::path::Path, actor: &Actor, workspace: &str, number: u64) -> Self {
        let store = SqliteWorkspaceStore::open(path, "native", "collaboration", workspace)
            .await
            .unwrap();
        let driver = actor.http.driver.clone();
        driver.borrow_mut().command(json!({
            "op": "connect", "device": number, "token": actor.token,
        }));
        // Initialize a new device with the server root. Two independent initial roots
        // can otherwise create competing CRDT arrays for the page catalog.
        if store
            .storage()
            .get_doc_readonly(workspace)
            .await
            .unwrap()
            .is_none()
        {
            let joined = driver.borrow_mut().command(json!({
                "op": "emit", "device": number, "event": "space:join-batch",
                "body": {
                    "clientVersion": "0.27.5", "protocolVersion": 2,
                    "spaces": [{ "spaceType": "workspace", "spaceId": workspace, "docId": workspace }],
                },
            }));
            assert_eq!(joined["data"]["success"], true, "{joined}");
            let loaded = driver.borrow_mut().command(json!({
                "op": "emit", "device": number, "event": "space:load-doc",
                "body": { "spaceType": "workspace", "spaceId": workspace, "docId": workspace },
            }));
            if let Some(update) = loaded["data"]["missing"].as_str() {
                let bytes = BASE64.decode(update).unwrap();
                let root = WorkspaceRootDoc::from_update_v1(workspace, 31, &bytes).unwrap();
                println!(
                    "Device {number} loaded {} catalog entries over WebSocket",
                    root.list_pages().unwrap().len()
                );
                store
                    .persist_doc_update(workspace, &bytes, NOW)
                    .await
                    .unwrap();
            } else {
                assert_eq!(loaded["error"]["status"], 404, "{loaded}");
            }
        }
        let mut session = store
            .load_workspace_session(
                &actor.scope.user_id,
                number,
                HostKind::Native,
                "collaboration",
                actor.scope.origin.as_str(),
                NOW,
            )
            .await
            .unwrap();
        session
            .bind_document_peer(Box::new(LegacyDocumentPeer::with_protocol(
                actor.scope.clone(),
                SpaceKind::Workspace(workspace.into()),
                IdConverter::new(workspace),
                SyncProtocol::V2,
            )))
            .unwrap();
        let mut device = Self {
            store,
            workspace: session,
            endpoint: format!(
                "ws://{}/socket.io/",
                actor.scope.origin.as_str().trim_start_matches("http://")
            ),
            host: MemoryHostBridge::new(HostKind::Native, "native"),
            driver,
            number,
            sent: 0,
            now: NOW,
        };
        device
            .workspace
            .connect_sync(&mut device.host, &device.endpoint, NOW)
            .unwrap();
        device
            .workspace
            .on_ws_open(&mut device.host, &device.endpoint, NOW)
            .unwrap();
        device
            .receive(r#"0{"sid":"engine","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#);
        device.receive(r#"40{"sid":"socket"}"#);
        device.sync().await;
        device
    }

    fn command(&self, mut input: Value) -> Value {
        input["device"] = json!(self.number);
        self.driver.borrow_mut().command(input)
    }

    fn receive(&mut self, text: &str) {
        self.now += 1;
        self.workspace
            .on_ws_text(&mut self.host, &self.endpoint, text, self.now)
            .unwrap();
    }

    async fn sync(&mut self) {
        for _ in 0..100 {
            self.workspace
                .on_tick(&mut self.host, &self.endpoint, self.now)
                .unwrap();
            for event in self.command(json!({"op":"pending"})).as_array().unwrap() {
                self.receive(&format!("42{event}"));
            }
            let sent = self.host.ws_sent(WsHandle(1)).unwrap();
            let frames = sent[self.sent..].to_vec();
            if frames.is_empty() {
                self.store
                    .flush_session_mutations(&mut self.workspace, None, self.now)
                    .await
                    .unwrap();
                return;
            }
            self.sent += frames.len();
            for frame in frames {
                let Some(packet) = frame.strip_prefix("42") else {
                    continue;
                };
                let (ack, action) = packet.split_at(packet.find('[').unwrap());
                let action: Value = serde_json::from_str(action).unwrap();
                let response = self.command(json!({
                    "op": "emit", "event": action[0], "body": action[1],
                }));
                if action[0] == "space:doc-lifecycle" && action[1]["lifecycle"] == "delete" {
                    assert!(
                        response["data"]["timestamp"].is_i64(),
                        "delete has no receipt: {response}"
                    );
                    assert!(
                        response["data"]["deletedDocIds"]
                            .as_array()
                            .unwrap()
                            .contains(&action[1]["docId"]),
                        "{response}"
                    );
                }
                if action[0] == "space:push-doc-update" {
                    if response["error"]["name"] == "SYNC_PERMISSION_GENERATION_CHANGED" {
                        println!("WS push received 503 SYNC_PERMISSION_GENERATION_CHANGED");
                    } else {
                        assert_eq!(
                            response["data"]["accepted"], true,
                            "document push rejected: {}",
                            response["error"]
                        );
                    }
                }
                self.receive(&format!("43{ack}[{response}]"));
            }
        }
        panic!("Socket requests did not settle");
    }

    async fn barrier(&mut self) {
        let reply = self.command(json!({
            "op": "barrier",
            "body": { "spaceType": "workspace", "spaceId": self.workspace.space_id() },
        }));
        assert!(reply.get("data").is_some(), "{reply}");
        self.sync().await;
    }

    async fn close(self) {
        self.command(json!({"op": "disconnect"}));
        self.store.close().await;
    }

    async fn open_page(&mut self, id: &str) {
        match self
            .store
            .open_or_hydrate_document(&mut self.workspace, id, self.now)
            .await
        {
            Ok(_) | Err(ClientError::DocumentLoading(_)) => {}
            Err(error) => panic!("cannot open {id}: {error}"),
        }
        self.sync().await;
        self.workspace.open_document(id).unwrap();
    }

    fn title(&self, id: &str) -> String {
        self.workspace
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(id)
            .unwrap()
            .unwrap_or_else(|| panic!("device {} has no directory entry for {id}", self.number))
            .title
    }

    fn body(&mut self, id: &str) -> String {
        body_text(
            &self
                .workspace
                .open_document(id)
                .unwrap()
                .read_page_snapshot()
                .unwrap(),
        )
        .to_owned()
    }

    fn edit(&mut self, id: &str, f: impl FnOnce(&mut PageDocSession)) {
        let mut edit =
            PageDocSession::new(id, self.number * 1_000_000 + (self.now - NOW) as u64).unwrap();
        let baseline = self.workspace.doc_update_v1(id).unwrap();
        edit.apply_remote_update_v1(&baseline).unwrap();
        let vector = edit.encode_state_vector_v1().unwrap();
        f(&mut edit);
        let delta = edit.encode_diff_v1(&vector).unwrap();
        assert!(
            self.workspace
                .merge_local_doc_update(id, &delta, self.now)
                .unwrap()
        );
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "affine-collab-{}-{serial}-{label}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn body_text(page: &PageSnapshot) -> &str {
    let BlockContent::Paragraph { text, .. } = &page.block("body").unwrap().content else {
        panic!("the fixture body is not a paragraph");
    };
    &text.plain
}

fn set_body(page: &mut PageDocSession, old: &str, new: &str) {
    use blocksuite_playground_doc::schema::ParagraphType;
    if old.is_empty() {
        page.add_block(
            "body",
            BlockSpec::Paragraph {
                text: new.into(),
                paragraph_type: ParagraphType::Text,
            },
            Some("note-1"),
            None,
            1,
        )
        .unwrap();
    } else {
        page.remove_text("body", "prop:text", 0, old.len() as u64, 1)
            .unwrap();
        page.insert_text("body", "prop:text", 0, new, 1).unwrap();
    }
}

fn compact(workspace: &str, doc: &str) {
    let program = std::env::var_os("AFFINE_COLLAB_COMPACT").expect("history compaction command");
    let result = Command::new(program)
        .args([workspace, doc])
        .status()
        .unwrap();
    assert!(result.success(), "history compaction failed");
}

async fn archive(
    owner: &mut Actor,
    device: &mut Device,
    id: &str,
    entry: &DocHistoryEntry,
    snapshot: &DocHistorySnapshot,
) -> ArchivedHistoryRevert {
    let workspace = device.workspace.space_id().to_owned();
    let page = device.workspace.open_document(id).unwrap();
    prepare_revert(
        &HistoryRevertSession::default(),
        page,
        &owner.scope,
        0,
        &workspace,
        entry,
        snapshot.clone(),
    )
    .unwrap()
    .expect("recover a different version")
    .archive_before_recover(&mut owner.adapter)
    .await
    .unwrap()
}

async fn history_and_recovery(
    owner: &mut Actor,
    a: &mut Device,
    b: &mut Device,
    id: &str,
    ts: bool,
) -> (DocHistoryEntry, DocHistorySnapshot) {
    let workspace = a.workspace.space_id().to_owned();
    a.edit(id, |page| set_body(page, PUBLIC_BODY, "First"));
    a.sync().await;
    compact(&workspace, id);
    for (before, after, title) in [
        ("First", "Second", "Second title"),
        ("Second", "Third", "Third title"),
    ] {
        a.edit(id, |page| {
            set_body(page, before, after);
            if after == "Second" {
                page.delete_block_subtree("note-1", "image", 2).unwrap();
            }
        });
        a.workspace.rename_document(id, title, a.now).unwrap();
        a.sync().await;
        compact(&workspace, id);
    }
    let first = owner
        .adapter
        .list_doc_histories(&owner.scope, &workspace, id, None, 1)
        .await
        .unwrap();
    assert!(first.has_more);
    let second = owner
        .adapter
        .list_doc_histories(
            &owner.scope,
            &workspace,
            id,
            Some(&first.entries[0].opaque_version_token),
            1,
        )
        .await
        .unwrap();
    let target = second.entries.into_iter().next().unwrap();
    assert!(target.timestamp_ms < first.entries[0].timestamp_ms);

    let db_path = a.store.storage().path();
    let paths = [db_path.to_owned(), format!("{db_path}-wal")];
    let read_sqlite = || paths.each_ref().map(|path| std::fs::read(path).unwrap());
    let before = read_sqlite();
    let fetched = owner
        .adapter
        .fetch_history_snapshot(&owner.scope, &workspace, id, &target)
        .await
        .unwrap();
    let mut preview = HistoryPreviewSession::default();
    let page = preview.open(id, &fetched).unwrap();
    assert_eq!(page.title(), "First title");
    assert_eq!(body_text(page), "First");
    assert_eq!(a.workspace.pending_persist_count(), 0);
    assert_eq!(read_sqlite(), before, "preview changed the SQLite database");

    b.barrier().await;
    b.open_page(id).await;
    assert_eq!(b.body(id), "Third");
    assert!(
        b.workspace
            .doc_snapshot(id)
            .unwrap()
            .block("image")
            .is_none()
    );
    let key = compute_blob_key(&PNG);
    let source = AuthorizedBlobSource::History {
        address: b.workspace.doc_address(id).unwrap(),
        timestamp_ms: target.timestamp_ms,
    };
    let original = owner.adapter.download(&source, &key).await;
    if ts {
        assert_eq!(original, Err(RemoteError::TransientNetwork));
        println!("Historical-only Blob retained the frozen server error.");
    } else {
        assert_eq!(original.unwrap(), PNG);
    }
    let prepared = archive(owner, a, id, &target, &fetched).await;
    assert!(
        prepared
            .apply_and_commit(&mut a.workspace, &owner.scope, 0, a.now)
            .unwrap()
    );
    a.sync().await;
    assert_eq!(a.body(id), "First");
    b.barrier().await;
    assert_eq!(b.body(id), "First");
    assert_eq!(b.title(id), "First title");
    assert!(
        b.workspace
            .doc_snapshot(id)
            .unwrap()
            .block("image")
            .is_some()
    );
    let restored = owner.adapter.download(&source, &key).await.unwrap();
    assert_eq!(restored, PNG);
    assert_eq!(compute_blob_key(&restored), key);
    println!("Historical Blob restored, 70 bytes, SHA-256 {key}");
    assert!(!a.workspace.has_pending_push(id));
    assert!(!a.workspace.has_pending_push(&workspace));
    (target, fetched)
}

async fn recovery_conflicts(
    owner: &mut Actor,
    a: &mut Device,
    b: &mut Device,
    id: &str,
    target: &DocHistoryEntry,
    fetched: &DocHistorySnapshot,
) {
    b.edit(id, |page| set_body(page, "First", "Live"));
    b.sync().await;
    a.barrier().await;
    assert_eq!(a.body(id), "Live");

    let prepared = archive(owner, a, id, target, fetched).await;
    b.edit(id, |page| set_body(page, "Live", "Remote"));
    b.sync().await;
    a.barrier().await;
    let before = a.workspace.doc_update_v1(id).unwrap();
    assert!(matches!(
        prepared.apply_and_commit(&mut a.workspace, &owner.scope, 0, a.now),
        Err(HistoryRevertError::ConcurrentModification)
    ));
    assert_eq!(a.workspace.pending_persist_count(), 0);
    assert!(!a.workspace.has_pending_push(id));
    assert_eq!(a.workspace.doc_update_v1(id).unwrap(), before);

    let prepared = archive(owner, a, id, target, fetched).await;
    // A device that has opened only the directory can rename it without editing the page.
    let rename_dir = TempDir::new("rename");
    let mut directory = Device::open(&rename_dir.0, owner, a.workspace.space_id(), 604).await;
    assert!(
        directory
            .workspace
            .rename_document(id, "Peer directory name", directory.now)
            .unwrap()
    );
    directory.sync().await;
    a.barrier().await;
    assert_eq!(a.title(id), "Peer directory name");
    assert!(
        prepared
            .apply_and_commit(&mut a.workspace, &owner.scope, 0, a.now)
            .unwrap()
    );
    a.sync().await;
    b.barrier().await;
    assert_eq!(b.body(id), "First");
    assert_eq!(b.title(id), "Peer directory name");

    b.edit(id, |page| set_body(page, "First", "Before deletion"));
    b.sync().await;
    a.barrier().await;
    let prepared = archive(owner, a, id, target, fetched).await;
    assert!(b.workspace.delete_document_permanently(id, b.now).unwrap());
    b.sync().await;
    a.barrier().await;
    let workspace = a.workspace.space_id();
    assert!(
        a.workspace
            .directory()
            .lock_directory()
            .db()
            .root()
            .get_page(id)
            .unwrap()
            .is_none()
    );
    let deleted = b.command(json!({
        "op": "barrier",
        "body": { "spaceType": "workspace", "spaceId": workspace },
    }));
    assert!(
        !deleted["data"].as_object().unwrap().contains_key(id),
        "{deleted}"
    );
    let before = a.store.storage().get_doc_readonly(id).await.unwrap();
    let rows = a.store.storage().get_doc_updates(id).await.unwrap();
    assert!(matches!(
        prepared.apply_and_commit(&mut a.workspace, &owner.scope, 0, a.now),
        Err(HistoryRevertError::ConcurrentModification)
    ));
    assert_eq!(a.workspace.pending_persist_count(), 0);
    assert!(!a.workspace.has_pending_push(id));
    assert_eq!(
        a.store.storage().get_doc_readonly(id).await.unwrap(),
        before
    );
    assert_eq!(a.store.storage().get_doc_updates(id).await.unwrap(), rows);
}
#[tokio::test]
#[ignore = "live TypeScript fixture"]
async fn on_typescript() {
    live("AFFINE_LIVE_TS_URL", true).await;
}

#[tokio::test]
#[ignore = "live RIIR fixture"]
async fn on_riir() {
    live("AFFINE_LIVE_RIIR_URL", false).await;
}

async fn live(variable: &str, ts: bool) {
    let revision = std::env::var("AFFINE_COLLAB_COMMIT").expect("fixture source revision");
    println!("Tested commit {revision}");
    let started = Instant::now();
    let origin = CanonicalOrigin::parse(&std::env::var(variable).expect(variable)).unwrap();
    let driver = Driver::start(&origin);
    let anon = Driver::start(&origin);
    let anonymous_http = Http::new(anon.clone(), true);
    let mut reader =
        CompatV027PublicReader::new(anonymous_http.clone(), ApiClientKind::Native, NOW);
    let mut owner = Actor::sign_in(&driver, &origin, OWNER_EMAIL, 1).await;
    let mut member = Actor::sign_in(&driver, &origin, MEMBER_EMAIL, 2).await;
    let owner_http = owner.http.clone();
    let member_http = member.http.clone();
    let workspace = memberships(&mut owner, &owner_http, &mut member, &member_http, ts).await;
    println!(
        "1/5 memberships PASS {:?} {}",
        started.elapsed(),
        driver.borrow_mut().command(json!({"op":"counts"}))
    );

    let dir_a = TempDir::new("a");
    let dir_b = TempDir::new("b");
    let mut a = Device::open(&dir_a.0, &owner, &workspace, 601).await;
    let doc = a
        .workspace
        .create_document(
            "First title",
            EditorDocMode::Page,
            Some("history-case"),
            a.now,
        )
        .unwrap()
        .0
        .id;
    let key = compute_blob_key(&PNG);
    a.edit(doc.as_str(), |page| {
        set_body(page, "", PUBLIC_BODY);
        page.add_block(
            "image",
            BlockSpec::Image {
                source_id: key.clone(),
                caption: String::new(),
                width: 1.,
                height: 1.,
                xywh: None,
            },
            Some("note-1"),
            None,
            1,
        )
        .unwrap();
    });
    let wrong = a
        .workspace
        .create_document(
            PRIVATE_TITLE,
            EditorDocMode::Page,
            Some("private-comparison"),
            a.now,
        )
        .unwrap()
        .0
        .id;
    a.edit(wrong.as_str(), |page| set_body(page, "", PRIVATE_BODY));
    assert_eq!(a.body(wrong.as_str()), PRIVATE_BODY);
    a.sync().await;
    owner
        .adapter
        .upload(&owner.scope, &workspace, &key, "image/png", PNG.to_vec())
        .await
        .unwrap();
    publication(
        &mut owner,
        &mut reader,
        &anonymous_http,
        &workspace,
        doc.as_str(),
        wrong.as_str(),
        &key,
    )
    .await;
    println!("2/5 publication PASS {:?}", started.elapsed());

    let mut b = Device::open(&dir_b.0, &owner, &workspace, 602).await;
    assert_eq!(b.title(doc.as_str()), "First title");
    let (entry, snapshot) =
        history_and_recovery(&mut owner, &mut a, &mut b, doc.as_str(), ts).await;
    b.close().await;
    let cold = SqliteWorkspaceStore::open(&dir_b.0, "native", "collaboration", &workspace)
        .await
        .unwrap();
    let page = cold
        .load_doc_session(doc.as_str(), 605)
        .await
        .unwrap()
        .unwrap()
        .read_page_snapshot()
        .unwrap();
    assert_eq!(body_text(&page), "First");
    let root = cold
        .storage()
        .get_doc_readonly(&workspace)
        .await
        .unwrap()
        .unwrap();
    let root = WorkspaceRootDoc::from_update_v1(&workspace, 605, &root.bin).unwrap();
    assert_eq!(
        root.get_page(doc.as_str()).unwrap().unwrap().title,
        "First title"
    );
    cold.close().await;
    b = Device::open(&dir_b.0, &owner, &workspace, 603).await;
    b.open_page(doc.as_str()).await;
    assert_eq!(b.body(doc.as_str()), "First");
    assert_eq!(b.title(doc.as_str()), "First title");
    println!("3/5 history recovery PASS {:?}", started.elapsed());

    revoked_member(
        &mut owner,
        &mut member,
        &workspace,
        doc.as_str(),
        &entry,
        ts,
    )
    .await;
    println!(
        "4/5 revoked collaboration ports PASS {:?}",
        started.elapsed()
    );
    recovery_conflicts(&mut owner, &mut a, &mut b, doc.as_str(), &entry, &snapshot).await;
    let counts = driver.borrow_mut().command(json!({"op":"counts"}));
    let anonymous = anon.borrow_mut().command(json!({"op":"counts"}));
    println!(
        "5/5 PASS. Recovery conflicts verified. Duration {:?}, authenticated {counts}, anonymous {anonymous}",
        started.elapsed()
    );
}
