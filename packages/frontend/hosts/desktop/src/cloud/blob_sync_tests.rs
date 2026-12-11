//! The blob sync of the native replicas: an upload goes up while the replica syncs and its
//! receipt reaches the replica database, a stop or a seal of the account cancels a waiting upload
//! and sends nothing more, a closed workspace drops its pass, and a restarted process takes the
//! unconfirmed uploads of the database back into the queue.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    task::{Context, Poll},
};

use affine_client::{
    WorkspaceSession,
    auth::AuthEffect,
    blob_ingest::BlobUploadState,
    remote::{
        AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, RemoteError, RemoteFuture,
    },
};
use affine_desktop::cloud::{AccountScope, DesktopCloudHost, DesktopCloudWorkspace};
use affine_store::{
    DocAddress, DocRoute, WorkspaceResource,
    blob::compute_blob_key,
    workspace_db::{PageIdSource, WorkspaceRootDoc},
};
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
use futures::executor::block_on;

use super::{
    host::NativeCloudHost,
    tests::{NOW, Server, fresh_dir, resume, runtime, scope, settle, shared},
};

/// A server blob endpoint. While `hold` is set, an upload waits.
#[derive(Default)]
struct Uploads {
    hold: Cell<bool>,
    hold_key: RefCell<Option<String>>,
    sent: RefCell<Vec<String>>,
    downloaded: RefCell<Vec<(AuthorizedBlobSource, String)>>,
    available: RefCell<Option<(String, Vec<u8>)>>,
    fail: Cell<bool>,
    expire: RefCell<Option<Box<dyn FnOnce()>>>,
}

struct Held<'a>(Rc<Uploads>, &'a str);

impl Future for Held<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0.hold.get() || self.0.hold_key.borrow().as_deref() == Some(self.1) {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

struct Port(Rc<Uploads>);

impl BlobPort for Port {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        _mime: &'a str,
        _bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let uploads = self.0.clone();
        Box::pin(async move {
            Held(uploads.clone(), key).await;
            if let Some(expire) = uploads.expire.borrow_mut().take() {
                expire();
                return Err(RemoteError::SessionExpired);
            }
            if uploads.fail.get() {
                return Err(RemoteError::TransientNetwork);
            }
            uploads.sent.borrow_mut().push(key.to_owned());
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
                key: key.to_owned(),
                kind: BlobReceiptKind::Uploaded,
            })
        })
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        let uploads = &self.0;
        uploads
            .downloaded
            .borrow_mut()
            .push((source.clone(), key.into()));
        let available = uploads.available.borrow();
        let result = available
            .as_ref()
            .filter(|(name, _)| name == key)
            .map(|(_, bytes)| bytes.clone())
            .ok_or_else(|| RemoteError::Protocol("no blob".into()));
        Box::pin(async move { result })
    }

    fn delete<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async { Err(RemoteError::Protocol("no delete".into())) })
    }
}

fn host_with(uploads: &Rc<Uploads>, shared: Rc<super::host::CloudShared>) -> NativeCloudHost {
    let uploads = uploads.clone();
    NativeCloudHost::new(shared).with_blob_ports(Rc::new(move || {
        Box::new(Port(uploads.clone())) as Box<dyn BlobPort>
    }))
}

fn queue_blob(workspace: &DesktopCloudWorkspace, bytes: &[u8]) -> String {
    let key = compute_blob_key(bytes);
    let mut session = workspace.session.lock().expect("session");
    assert!(
        session
            .queue_editor_blob(&key, Arc::new(bytes.to_vec()), "image/png", NOW)
            .expect("queue")
    );
    key
}

fn state(session: &WorkspaceSession, key: &str) -> Option<BlobUploadState> {
    session.blob_record(key).map(|record| record.upload_state)
}

fn tick(host: &mut NativeCloudHost) {
    tick_visible(host, None);
}

fn tick_visible(host: &mut NativeCloudHost, visible: Option<(&AccountScope, &str, &[String])>) {
    host.tick_web_workspace(visible, &|_, _| true, NOW);
    for replica in host.0.replicas.borrow_mut().values_mut() {
        replica.settle().expect("tick");
    }
}

#[test]
fn a_visible_cloud_page_downloads_its_blob_once_and_reads_it_from_sqlite_after_restart() {
    let dir = fresh_dir("blob-download");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let port = Rc::new(Uploads::default());
    let (workspace, doc_id) = ("ws-1", "remote-media");
    let account = scope("alice");
    let bytes = b"\x89PNG\r\n\x1a\n from another device".to_vec();
    let key = compute_blob_key(&bytes);
    *port.available.borrow_mut() = Some((key.clone(), bytes.clone()));

    let mut root = WorkspaceRootDoc::new(workspace, 301);
    root.initialize_meta().unwrap();
    root.create_page(PageIdSource::Explicit(doc_id), "Remote media", NOW)
        .unwrap();
    server.seed_document(
        workspace,
        &root.encode_update_v1().unwrap(),
        &root.encode_state_vector_v1().unwrap(),
    );
    let mut doc = PageDocSession::new(doc_id, 302).unwrap();
    let block_time = u64::try_from(NOW).unwrap();
    doc.add_block(
        "page",
        BlockSpec::Page {
            title: "Remote media".into(),
        },
        None,
        None,
        block_time,
    )
    .unwrap();
    doc.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        block_time,
    )
    .unwrap();
    doc.add_block(
        "photo",
        BlockSpec::Image {
            source_id: key.clone(),
            caption: String::new(),
            width: 1.0,
            height: 1.0,
            xywh: None,
        },
        Some("note"),
        None,
        block_time,
    )
    .unwrap();
    server.seed_document(
        doc_id,
        &doc.encode_update_v1().unwrap(),
        &doc.encode_state_vector_v1().unwrap(),
    );

    let visible = [doc_id.to_owned()];
    for cached in [false, true] {
        let mut host = host_with(&port, shared(&dir, &runtime, &server));
        resume(&mut host, "alice", "alice-token");
        let opened = block_on(host.open_workspace(&account, workspace)).expect("open");
        assert!(settle(&mut host, &server).is_empty());
        assert!(!opened.session.lock().unwrap().is_doc_loaded(doc_id));
        let store = host.0.replicas.borrow()[&(account.clone(), workspace.into())].store();
        let stored = runtime.block_on(store.get_blob(&key)).unwrap();
        assert_eq!(stored.map(|blob| blob.data), cached.then(|| bytes.clone()));

        let mut wait = host.0.wake.waiter();
        let tick =
            |host: &mut NativeCloudHost| tick_visible(host, Some((&account, workspace, &visible)));
        // Drive the deterministic socket handshake and its document load.
        for _ in 0..12 {
            tick(&mut host);
            server.answer();
        }
        assert!(opened.session.lock().unwrap().is_doc_loaded(doc_id));
        let displayable = || opened.session.lock().unwrap().displayable_blob(&key);
        // SQLite blob reads run on the runtime and wake the clocks when the result arrives.
        for _ in 0..4 {
            if displayable().is_some() {
                break;
            }
            let woken = runtime.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    wait.wait_or(std::future::pending()),
                )
                .await
            });
            assert_eq!(woken, Ok(true), "blob read did not wake the replica");
            tick(&mut host);
        }
        assert_eq!(displayable().as_deref(), Some(&bytes));
        tick(&mut host);
        let stored = runtime
            .block_on(store.get_blob(&key))
            .unwrap()
            .expect("cached blob");
        assert_eq!(stored.data, bytes);
        assert_eq!(port.downloaded.borrow().len(), 1);
        assert!(port.sent.borrow().is_empty());
        host.0.close_all().expect("close");
        // The reopened editor must work when the remote bytes are unavailable.
        port.available.borrow_mut().take();
    }
    assert_eq!(
        *port.downloaded.borrow(),
        [(
            AuthorizedBlobSource::Current(DocAddress {
                scope: account,
                route: DocRoute::Workspace {
                    id: workspace.into(),
                    resource: WorkspaceResource::Page(doc_id.into())
                },
            }),
            key
        )]
    );
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_stop_keeps_the_first_receipt_and_resumes_only_the_pending_upload_after_restart() {
    let dir = fresh_dir("blob-upload");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let uploads = Rc::new(Uploads::default());
    let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open");
    assert!(settle(&mut host, &server).is_empty());
    let mut keys = [
        queue_blob(&workspace, b"first"),
        queue_blob(&workspace, b"second"),
    ];
    keys.sort();
    let [first, second] = keys;
    *uploads.hold_key.borrow_mut() = Some(second.clone());
    tick(&mut host);
    assert_eq!(
        uploads.sent.borrow().as_slice(),
        std::slice::from_ref(&first)
    );
    {
        let session = workspace.session.lock().expect("session");
        assert_eq!(state(&session, &first), Some(BlobUploadState::Uploaded));
        assert_eq!(state(&session, &second), Some(BlobUploadState::Uploading));
    }
    block_on(host.apply_account_effect(
        AuthEffect::StopSync {
            scope: scope("alice"),
            workspace_id: None,
        },
        NOW,
    ))
    .expect("stop");
    host.0.close_all().expect("close");

    let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("reopen");
    {
        let session = workspace.session.lock().expect("session");
        assert_eq!(state(&session, &first), None);
        assert_eq!(state(&session, &second), Some(BlobUploadState::Queued));
    }
    uploads.hold_key.borrow_mut().take();
    assert!(settle(&mut host, &server).is_empty());
    tick(&mut host);
    assert_eq!(*uploads.sent.borrow(), [first, second]);
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn a_stopped_sealed_or_closed_replica_cancels_its_upload_and_sends_nothing_more() {
    // (case, what stops the waiting upload)
    let cases: [(&str, fn(&mut NativeCloudHost)); 3] = [
        ("stop", |host| {
            block_on(host.apply_account_effect(
                AuthEffect::StopSync {
                    scope: scope("alice"),
                    workspace_id: None,
                },
                NOW,
            ))
            .expect("stop");
        }),
        ("seal", |host| {
            block_on(host.apply_account_effect(
                AuthEffect::Seal {
                    scope: scope("alice"),
                    workspace_id: Some("ws-1".into()),
                },
                NOW,
            ))
            .expect("seal");
        }),
        ("another workspace", |host| {
            host.close_web_workspace(&scope("alice"), "ws-1");
        }),
    ];
    for (case, interrupt) in cases {
        let dir = fresh_dir("blob-stop");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let uploads = Rc::new(Uploads::default());
        let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
        resume(&mut host, "alice", "alice-token");
        let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open");
        assert!(settle(&mut host, &server).is_empty());
        let key = queue_blob(&workspace, case.as_bytes());
        uploads.hold.set(true);
        tick(&mut host);
        assert_eq!(
            state(&workspace.session.lock().expect("session"), &key),
            Some(BlobUploadState::Uploading),
            "{case}"
        );
        interrupt(&mut host);
        uploads.hold.set(false);
        for _ in 0..3 {
            tick(&mut host);
        }
        assert!(uploads.sent.borrow().is_empty(), "{case}");
        assert_ne!(
            state(&workspace.session.lock().expect("session"), &key),
            Some(BlobUploadState::Uploaded),
            "{case}"
        );
        host.0.close_all().expect("close");
        std::fs::remove_dir_all(dir).expect("clean up");
    }
}

#[test]
fn a_restarted_process_takes_the_unconfirmed_uploads_of_the_database_back() {
    let dir = fresh_dir("blob-restart");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let uploads = Rc::new(Uploads::default());
    uploads.fail.set(true);
    let key = {
        let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
        resume(&mut host, "alice", "alice-token");
        let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open");
        assert!(settle(&mut host, &server).is_empty());
        let key = queue_blob(&workspace, b"offline image");
        tick(&mut host);
        tick(&mut host);
        host.0.close_all().expect("close");
        key
    };
    assert!(uploads.sent.borrow().is_empty());
    uploads.fail.set(false);
    let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("reopen");
    assert_eq!(
        state(&workspace.session.lock().expect("session"), &key),
        Some(BlobUploadState::Queued)
    );
    assert!(settle(&mut host, &server).is_empty());
    tick(&mut host);
    assert_eq!(*uploads.sent.borrow(), [key]);
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}

#[test]
fn an_upload_can_stop_its_account_during_token_refresh() {
    let dir = fresh_dir("blob-expiry");
    let runtime = runtime();
    let server = Arc::new(Server::default());
    let uploads = Rc::new(Uploads::default());
    let mut host = host_with(&uploads, shared(&dir, &runtime, &server));
    let account = scope("alice");
    resume(&mut host, "alice", "alice-token");
    let workspace = block_on(host.open_workspace(&account, "ws-1")).expect("open");
    assert!(settle(&mut host, &server).is_empty());

    let key = queue_blob(&workspace, b"pending image");
    let shared = host.0.clone();
    let stamp = shared.auth.token(&account).expect("signed in").stamp;
    *uploads.expire.borrow_mut() = Some(Box::new(move || {
        shared.stop_account(&account, stamp, RemoteError::SessionExpired, NOW);
    }));
    tick(&mut host);
    tick(&mut host);
    assert!(host.0.auth.token(&scope("alice")).is_none());
    assert!(uploads.sent.borrow().is_empty());
    assert_eq!(
        state(&workspace.session.lock().expect("session"), &key),
        Some(BlobUploadState::Queued)
    );
    host.0.close_all().expect("close");
    std::fs::remove_dir_all(dir).expect("clean up");
}
