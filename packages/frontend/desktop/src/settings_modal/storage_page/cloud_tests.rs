#![cfg(not(target_arch = "wasm32"))]

//! The Storage settings page of a cloud workspace: it lists and deletes no blob.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    HostKind, WorkspaceSession, WorkspaceSyncStatus,
    auth::AccountAccess,
    remote::{
        BlobManagementPort, BlobReceipt, BlobReceiptKind, DocumentPeer, ManagedBlob, PeerInput,
        PeerTransportAction, PushUpdate, RemoteFuture, RemoteResult, WorkspaceCapabilities,
    },
};
use affine_store::{AccountScope, DocAddress, PeerSyncEvent, PeerSyncState};
use ui_tokens::ThemeMode;
use y_octo::Any;

use super::tests::{NOW, has_element, listed_rows, open_session, reference_update, scroll_to_end};
use crate::{
    DesktopAppState, WorkspaceKind,
    cloud::{CloudBinding, DesktopCollabPorts},
    doc_store::{DocHydrationState, SessionWriter},
    settings_modal::{pages::Page, tests::Session},
};

struct ReadyPeer;

impl DocumentPeer for ReadyPeer {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn discard(&mut self, _: &DocAddress) {}
    fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        Vec::new()
    }
    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

#[derive(Default)]
struct ServerBlobs {
    listed: Vec<ManagedBlob>,
    lists: usize,
    purged: Vec<String>,
}

struct FakeBlobPort(Rc<RefCell<ServerBlobs>>);

impl BlobManagementPort for FakeBlobPort {
    fn list_workspace_blobs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>> {
        let mut server = self.0.borrow_mut();
        server.lists += 1;
        let listed = server.listed.clone();
        Box::pin(async move { Ok(listed) })
    }

    fn purge_blob<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        self.0.borrow_mut().purged.push(key.to_owned());
        Box::pin(async move {
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
                key: key.to_owned(),
                kind: BlobReceiptKind::Deleted,
            })
        })
    }
}

fn managed(key: &str) -> ManagedBlob {
    ManagedBlob {
        key: key.into(),
        mime: "image/png".into(),
        size_bytes: 2048,
        created_at_ms: NOW,
    }
}

const NOTE: &str =
    "This device cannot confirm that its copy of each document of a cloud workspace is current";

/// A synced cloud workspace owned by the account, whose server lists `used`, `unused-1`, and
/// `unused-2`, with every document hydrated and one that uses `used`, and the Storage settings
/// page open. `blob_ports` says whether the server manages the files of its workspaces.
fn cloud_storage_session(blob_ports: bool) -> (Session, Rc<RefCell<ServerBlobs>>) {
    const REMOTE: &str = "remote-ws";
    let scope = AccountScope {
        origin: "https://example.com".parse().unwrap(),
        user_id: "lin".into(),
    };
    let server = Rc::new(RefCell::new(ServerBlobs {
        listed: ["used", "unused-1", "unused-2"].map(managed).to_vec(),
        ..Default::default()
    }));
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_settings();
    let session = open_session(state);
    session.shell(|view, _, cx| {
        let idx = view.state().store.active_workspace_idx;
        view.state_mut().store.workspaces[idx].kind = WorkspaceKind::Cloud;
        let shell_id = view.state().store.active_workspace().id.clone();
        let mut replica = WorkspaceSession::new(
            REMOTE,
            "lin",
            1,
            HostKind::Native,
            "demo",
            "https://example.com",
            NOW,
        )
        .unwrap();
        replica.bind_document_peer(Box::new(ReadyPeer)).unwrap();
        assert_eq!(replica.sync_status(), WorkspaceSyncStatus::Synced);
        let replica = Arc::new(Mutex::new(replica));
        let editor_updates = crate::doc_store::PendingUpdates::default();
        let store = &mut view.state_mut().store;
        // Every page holds a copy, also the ones that no editor shows.
        for entry in store.docs.values_mut() {
            let _ = entry.ensure_session();
            entry.hydration = DocHydrationState::Hydrated;
        }
        let doc = store.docs.keys().next().unwrap().clone();
        let update = reference_update(
            91,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("used".into()),
        );
        assert!(store.apply_stored_doc_update(&doc, &update));
        store.bind_writer(SessionWriter::new(
            shell_id.clone(),
            replica.clone(),
            editor_updates.clone(),
            NOW,
        ));
        view.cloud.active_scope = Some(scope.clone());
        view.cloud
            .access
            .insert(scope.clone(), AccountAccess::Active);
        view.cloud.auth_generations.insert(scope.clone(), 1);
        view.cloud.binding = Some(CloudBinding {
            scope: scope.clone(),
            remote_id: REMOTE.into(),
            shell_id,
            session: replica,
            editor_updates,
            doc_id: None,
            collaborators: Vec::new(),
        });
        view.collab.members.workspace = Some((scope.clone(), REMOTE.into()));
        view.collab.members.capabilities = Some(WorkspaceCapabilities {
            users_read: true,
            users_manage: true,
            administrators_manage: true,
            transfer_owner: true,
            is_owner: true,
            is_admin: false,
            seat_limit: None,
            member_count: 1,
            is_team: false,
            is_selfhosted: false,
        });
        let blob_management = blob_ports.then(|| {
            let server = server.clone();
            Rc::new(move || Box::new(FakeBlobPort(server.clone())) as Box<dyn BlobManagementPort>)
                as Rc<dyn Fn() -> Box<dyn BlobManagementPort>>
        });
        view.attach_collab_ports(
            DesktopCollabPorts {
                blob_management,
                ..Default::default()
            },
            cx,
        );
    });
    session.run_until_parked();
    session.click(Page::Storage.id());
    session.run_until_parked();
    scroll_to_end(&session);
    (session, server)
}

const BLOCKED: &str = "desktop.settings.storage.unused_blobs.blocked";

#[test]
fn a_synced_cloud_workspace_never_lists_or_purges_blobs() {
    let (session, server) = cloud_storage_session(true);
    let note = session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        elements.get(BLOCKED).and_then(|note| note.text.clone())
    });
    assert!(
        note.as_ref().is_some_and(|note| note.starts_with(NOTE)),
        "{note:?}"
    );
    assert!(listed_rows(&session).is_empty());
    for control in ["delete", "confirm", "confirm_delete", "select_all", "retry"] {
        assert!(!has_element(
            &session,
            &format!("desktop.settings.storage.unused_blobs.{control}")
        ));
    }
    // More frames and an account change read nothing and delete nothing either.
    session.shell(|view, window, _| {
        view.cloud
            .auth_generations
            .insert(view.cloud.active_scope.clone().unwrap(), 2);
        window.refresh();
    });
    session.run_until_parked();
    scroll_to_end(&session);
    assert_eq!(server.borrow().lists, 0);
    assert!(server.borrow().purged.is_empty());
}

#[test]
fn a_cloud_workspace_without_blob_management_shows_no_unused_blob_section() {
    let (session, server) = cloud_storage_session(false);
    assert!(!has_element(&session, BLOCKED));
    assert_eq!(server.borrow().lists, 0);
}
