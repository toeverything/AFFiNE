//! Replica ownership: one database for each account, one open for each account workspace, a
//! discard that leaves nothing on disk, also behind an open that it overtakes, an open that its
//! caller drops and that leaves no open database, a save that reports its failure to a quit, and
//! ticks that never outlive their sync epoch.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    task::Context as TaskContext,
};

use affine_client::{EditorDocMode, auth::AuthEffect};
use affine_desktop::cloud::{
    AccountScope, CanonicalOrigin, DesktopCloudHost, DesktopCloudWorkspace,
};
use affine_store::sqlite::sanitize_peer_name;
use futures::{executor::block_on, task::noop_waker};
use ui::{
    AppContext as _, Application, Context, HeadlessPlatform, IntoElement, Render, Window,
    WindowOptions, div,
};

use super::{
    NativeCloud, NativeCloudConfig,
    host::NativeCloudHost,
    replica::{Replica, account_dir, account_path},
    sockets::SocketHost,
    tests::{NOW, Server, Tape, fresh_dir, resume, runtime, scope, settle, shared},
    vault::BoundRecordCipher,
};
use crate::{
    local_host::HostClock,
    quit::{Quit, bind_quit},
    session_pool::WorkspaceSessionPool,
};

/// Create a page in the workspace session, and return its ID.
pub(super) fn create_page(workspace: &DesktopCloudWorkspace, title: &str) -> String {
    let mut session = workspace.session.lock().expect("session");
    let (doc, updates) = session
        .create_document(title, EditorDocMode::Page, None, NOW)
        .expect("create");
    session.enqueue_pending_persist_updates(updates);
    doc.id.as_str().to_owned()
}

fn has_page(workspace: &DesktopCloudWorkspace, doc: &str) -> bool {
    let session = workspace.session.lock().expect("session");
    let directory = session.directory().lock_directory();
    matches!(directory.db().root().get_page(doc), Ok(Some(_)))
}

fn pushed(server: &Server) -> Vec<(String, String)> {
    server.pushed.lock().expect("server").clone()
}

#[test]
fn a_discarded_account_loses_its_unpushed_pages_and_its_databases_and_another_account_keeps_its_own()
 {
    let dir = fresh_dir("discard");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost::new(shared(&dir, &runtime, &server));
    // Alice edits offline, Bob online, both in the shared workspace `ws-1`.
    resume(&mut host, "bob", "bob-token");
    let alice = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open alice");
    let bob = block_on(host.open_workspace(&scope("bob"), "ws-1")).expect("open bob");
    let (alice_path, bob_path) = (
        account_path(&dir, &scope("alice")),
        account_path(&dir, &scope("bob")),
    );
    assert_ne!(alice_path, bob_path);
    let offline = create_page(&alice, "Offline draft");
    let shared_page = create_page(&bob, "Bob's notes");
    assert!(settle(&mut host, &server).is_empty());
    assert!(!has_page(&bob, &offline), "Bob sees Alice's page");
    assert!(alice_path.join("ws-1.db").is_file() && bob_path.join("ws-1.db").is_file());

    block_on(host.apply_account_effect(
        AuthEffect::DiscardUnsynced {
            scope: scope("alice"),
        },
        NOW,
    ))
    .expect("discard alice");
    assert!(!alice_path.exists(), "Alice's databases stay on disk");
    assert!(bob_path.join("ws-1.db").is_file());
    host.0.close_all().expect("close");

    let mut restarted = NativeCloudHost::new(shared(&dir, &runtime, &server));
    resume(&mut restarted, "alice", "alice-token");
    resume(&mut restarted, "bob", "bob-token");
    let alice = block_on(restarted.open_workspace(&scope("alice"), "ws-1")).expect("reopen");
    let bob = block_on(restarted.open_workspace(&scope("bob"), "ws-1")).expect("reopen");
    assert!(settle(&mut restarted, &server).is_empty());
    assert!(!has_page(&alice, &offline), "the discarded page came back");
    assert!(has_page(&bob, &shared_page));
    let pushed = pushed(&server);
    assert!(pushed.iter().all(|(_, doc)| doc != &offline), "{pushed:?}");
    assert!(pushed.contains(&("bob-token".to_owned(), shared_page)));
    restarted.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn an_open_that_an_account_discard_overtakes_leaves_no_replica_and_no_database() {
    let dir = fresh_dir("discard-race");
    let server = Arc::new(Server::default());
    let alice_dir = account_path(&dir, &scope("alice"));
    let page = {
        let runtime = runtime();
        let mut host = NativeCloudHost::new(shared(&dir, &runtime, &server));
        let workspace = block_on(host.open_workspace(&scope("alice"), "ws")).expect("open");
        let page = create_page(&workspace, "Kept page");
        host.0.close_all().expect("close");
        page
    };
    assert!(alice_dir.join("ws.db").is_file());

    // This runtime runs the open of the first window only while the test drives it.
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let state = shared(&dir, &paused, &server);
    let (mut first, mut second) = (
        NativeCloudHost::new(state.clone()),
        NativeCloudHost::new(state.clone()),
    );
    let alice = scope("alice");
    let mut open = first.open_workspace(&alice, "ws");
    let waker = noop_waker();
    assert!(
        open.as_mut()
            .poll(&mut TaskContext::from_waker(&waker))
            .is_pending()
    );
    block_on(second.apply_account_effect(
        AuthEffect::DiscardUnsynced {
            scope: scope("alice"),
        },
        NOW,
    ))
    .expect("discard alice");
    assert!(!alice_dir.exists());
    assert!(
        paused.block_on(open).is_err(),
        "the overtaken open handed out a replica"
    );
    assert!(state.replicas.borrow().is_empty());
    assert!(state.opening.borrow().is_empty());
    assert!(!alice_dir.exists(), "the overtaken open left its database");
    drop((first, second, state));

    let runtime = runtime();
    let mut host = NativeCloudHost::new(shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws")).expect("sign in again");
    assert!(
        !has_page(&workspace, &page),
        "the dropped replica came back"
    );
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_replica_open_that_its_caller_drops_closes_its_database() {
    let dir = fresh_dir("dropped-open");
    let server = Arc::new(Server::default());
    // This runtime runs the open only while the test drives it.
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut open = Box::pin(Replica::open(
        dir.clone(),
        scope("alice"),
        "ws".into(),
        SocketHost::new(server, "install".into()),
        None,
        paused.handle().clone(),
        NOW,
    ));
    let waker = noop_waker();
    assert!(
        open.as_mut()
            .poll(&mut TaskContext::from_waker(&waker))
            .is_pending()
    );
    drop(open);
    let handle = paused.handle().clone();
    paused.block_on(async {
        while handle.metrics().num_alive_tasks() > 0 {
            tokio::task::yield_now().await;
        }
    });
    let database = account_path(&dir, &scope("alice")).join("ws.db");
    assert!(database.is_file(), "the open never ran");
    for journal in ["ws.db-wal", "ws.db-shm"] {
        assert!(
            !database.with_file_name(journal).exists(),
            "{journal}: the dropped open left its database open"
        );
    }
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn account_directories_differ_for_origins_that_sanitize_to_one_name() {
    let account = |origin: &str, user: &str| AccountScope {
        origin: CanonicalOrigin::parse(origin).expect("origin"),
        user_id: user.into(),
    };
    for (left, right) in [
        (
            account("http://notes.example:8080", "alice"),
            account("http://notes.example_8080", "alice"),
        ),
        (
            account("https://notes.example", "alice"),
            account("https://notes.example", "bob"),
        ),
    ] {
        assert_eq!(
            sanitize_peer_name(left.origin.as_str()),
            sanitize_peer_name(right.origin.as_str())
        );
        assert_ne!(account_dir(&left), account_dir(&right));
    }
}

#[test]
fn two_windows_that_open_one_account_workspace_at_once_share_one_replica_and_one_socket() {
    let dir = fresh_dir("coalesce");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let shared = shared(&dir, &runtime, &server);
    let (mut first, mut second) = (
        NativeCloudHost::new(shared.clone()),
        NativeCloudHost::new(shared.clone()),
    );
    resume(&mut first, "alice", "alice-token");
    let (left, right) = block_on(futures::future::join(
        first.open_workspace(&scope("alice"), "ws"),
        second.open_workspace(&scope("alice"), "ws"),
    ));
    let (left, right) = (left.expect("first window"), right.expect("second window"));
    assert!(Arc::ptr_eq(&left.session, &right.session));
    assert!(Arc::ptr_eq(&left.editor_updates, &right.editor_updates));
    assert_eq!(shared.replicas.borrow().len(), 1);
    assert!(shared.opening.borrow().is_empty());
    assert_eq!(server.users().len(), 1, "the workspace connected twice");
    shared.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

struct Front;

impl Render for Front {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[test]
fn a_cloud_replica_that_cannot_save_fails_the_pool_save_and_quit_asks_first() {
    let dir = fresh_dir("save");
    let clock: HostClock = Rc::new(|| NOW);
    let pool = WorkspaceSessionPool::open(&dir, &[], clock).expect("open the pool");
    let server = Arc::new(Server::default());
    pool.set_cloud(
        NativeCloud::new(NativeCloudConfig {
            data_dir: dir.clone(),
            runtime: pool.store.runtime_handle(),
            http: Tape::new([]),
            sockets: server,
            cipher: Arc::new(BoundRecordCipher),
            open_url: Rc::new(|_| {}),
        })
        .expect("cloud"),
    );
    let shared = pool.cloud().expect("cloud").shared();
    let mut host = NativeCloudHost::new(shared.clone());
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws")).expect("open");
    create_page(&workspace, "Unsaved");
    pool.save().expect("a healthy replica saves");
    create_page(&workspace, "Unsaved again");
    // The replica database goes away under the open session.
    let store = shared
        .replicas
        .borrow()
        .values()
        .next()
        .expect("replica")
        .store();
    pool.store.runtime_handle().block_on(store.close());
    assert!(
        pool.save().is_err(),
        "the pool saved without the cloud edit"
    );

    let platform = HeadlessPlatform::new(400, 300, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let asked = Rc::new(Cell::new(0));
    let window = app
        .update(|cx| {
            let (asked, pool) = (asked.clone(), pool.clone());
            bind_quit::<Front>(
                cx,
                move || pool.save(),
                move |_, _, _| asked.set(asked.get() + 1),
            );
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| Front))
        })
        .expect("open the window");
    app.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(Quit), cx)
            })
            .expect("dispatch Quit");
    });
    platform.run_until_parked();
    assert_eq!(asked.get(), 1);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_tick_that_waits_while_sync_stops_sends_nothing() {
    let dir = fresh_dir("epoch");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost::new(shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws")).expect("open");
    assert!(settle(&mut host, &server).is_empty());
    let before = pushed(&server).len();
    let page = create_page(&workspace, "Late page");
    let key = (scope("alice"), "ws".to_owned());
    let mut replica = host.0.replicas.borrow_mut().remove(&key).expect("replica");
    let epoch = replica.epoch();
    let started = epoch.load(Ordering::Acquire);
    // The tick waits for the session that this test holds while sync stops.
    let held = workspace.session.lock().expect("session");
    assert_eq!(replica.tick(NOW), None);
    std::thread::scope(|threads| {
        let stopping = threads.spawn(|| replica.stop(NOW));
        while epoch.load(Ordering::Acquire) == started {
            std::thread::yield_now();
        }
        drop(held);
        stopping.join().expect("stop").expect("stopped");
    });
    replica.settle().expect("the late tick");
    server.answer();
    assert_eq!(
        replica.tick(NOW),
        None,
        "a stopped replica reported an error"
    );
    replica.settle().expect("tick");
    server.answer();
    let pushed = pushed(&server);
    assert_eq!(pushed.len(), before, "{pushed:?}");
    assert!(pushed.iter().all(|(_, doc)| doc != &page));
    replica.close(NOW).expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn the_custom_event_link_of_a_replica_follows_its_sync_and_closes_with_it() {
    let dir = fresh_dir("opaque-link");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let mut host = NativeCloudHost::new(shared(&dir, &runtime, &server));
    let events = host.0.opaque_events.clone();
    let alice = scope("alice");
    let refused = |events: &affine_client::remote::OpaqueEventHub| {
        let mut emit = events.emit(&alice, "ws", "custom", serde_json::json!(1));
        std::pin::Pin::new(&mut emit)
            .poll(&mut TaskContext::from_waker(&noop_waker()))
            .is_ready()
    };
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&alice, "ws")).expect("open");
    settle(&mut host, &server);
    let first = events.ready_connection(&alice, "ws").expect("ready");
    assert!(!refused(&events));

    block_on(host.apply_account_effect(
        AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: Some("ws".into()),
        },
        NOW,
    ))
    .expect("stop");
    assert_eq!(events.ready_connection(&alice, "ws"), None);
    assert!(refused(&events));
    resume(&mut host, "alice", "alice-token");
    settle(&mut host, &server);
    let second = events.ready_connection(&alice, "ws").expect("ready again");
    assert_ne!(second, first);

    // A closed replica takes no more sends, also while the window still holds its session.
    host.0.close_all().expect("close");
    assert!(Arc::strong_count(&workspace.session) >= 1);
    assert_eq!(events.ready_connection(&alice, "ws"), None);
    assert!(refused(&events));
    drop(workspace);
    std::fs::remove_dir_all(dir).expect("clean up");
}
