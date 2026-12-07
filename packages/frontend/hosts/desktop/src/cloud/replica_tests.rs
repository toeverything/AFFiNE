//! Replica ownership: one database for each account, one open for each account workspace, a
//! discard that leaves nothing on disk, a save that reports its failure to a quit, and ticks
//! that never outlive their sync epoch.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};

use affine_client::{EditorDocMode, auth::AuthEffect};
use affine_desktop::cloud::{DesktopCloudHost, DesktopCloudWorkspace};
use futures::executor::block_on;
use ui::{
    AppContext as _, Application, Context, HeadlessPlatform, IntoElement, Render, Window,
    WindowOptions, div,
};

use super::{
    NativeCloud, NativeCloudConfig,
    host::NativeCloudHost,
    replica::account_path,
    tests::{NOW, Server, Tape, fresh_dir, resume, runtime, scope, settle, shared},
    vault::BoundRecordCipher,
};
use crate::{
    local_host::HostClock,
    quit::{Quit, bind_quit},
    session_pool::WorkspaceSessionPool,
};

/// Create a page in the workspace session, and return its ID.
fn create_page(workspace: &DesktopCloudWorkspace, title: &str) -> String {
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
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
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

    let mut restarted = NativeCloudHost(shared(&dir, &runtime, &server));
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
fn two_windows_that_open_one_account_workspace_at_once_share_one_replica_and_one_socket() {
    let dir = fresh_dir("coalesce");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let shared = shared(&dir, &runtime, &server);
    let (mut first, mut second) = (
        NativeCloudHost(shared.clone()),
        NativeCloudHost(shared.clone()),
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
    let mut host = NativeCloudHost(shared.clone());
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
    let mut host = NativeCloudHost(shared(&dir, &runtime, &server));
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
