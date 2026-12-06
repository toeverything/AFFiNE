use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSession, WorkspaceSyncStatus, auth::AuthEffect,
    enable_cloud::SourceFuture, remote::RemoteError,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::{
    StoredDocs,
    cloud::{
        AccountScope, CanonicalOrigin, DesktopCloudHost, DesktopCloudWorkspace,
        DesktopLocalCopyHost, DesktopMigration, IdConverter, SpaceKind,
        web::{WebSignOutCopy, web_cloud_workspace, web_sign_out_copy},
    },
    doc_store::{PendingUpdates, merge_pending_updates},
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::{
    copy::CopyHost,
    peer::{PeerControl, WebPeer},
    ports::SessionNotices,
    socket::{BrowserCloud, Socket, WorkspaceIo, browser_error},
};

type Key = (AccountScope, String);
pub(crate) type Replicas = Rc<RefCell<BTreeMap<Key, Replica>>>;

pub(crate) struct Replica {
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub io: WorkspaceIo,
    editor: PendingUpdates,
    control: PeerControl,
    socket: Socket,
    pub copy_docs: BTreeSet<String>,
    pub active: bool,
}

impl Replica {
    fn lock_error<T>(_: T) -> ClientError {
        ClientError::Store("Cannot read the workspace replica".into())
    }

    pub(crate) fn tick(&mut self, docs: &[String], now: i64) -> ClientResult<()> {
        let mut session = self.session.lock().map_err(Self::lock_error)?;
        merge_pending_updates(&self.editor, &mut session, now)?;
        self.control.update(
            docs.iter()
                .chain(&self.copy_docs)
                .filter_map(|doc| session.doc_address(doc))
                .collect(),
            self.io.can_write(),
        );
        let sync = if self.active {
            self.socket.tick(&mut session, now)
        } else {
            Ok(())
        };
        let updates = session.drain_persist_updates();
        let removed = session.drain_pending_deleted_docs();
        let ops = Array::new();
        for update in &updates {
            ops.push(&storage_op(
                &update.doc_id,
                "bin",
                Uint8Array::from(update.update.as_slice()).into(),
            )?);
        }
        for id in &removed {
            ops.push(&storage_op(id, "delete", true.into())?);
        }
        if ops.length() != 0
            && let Err(error) = self.io.persist(ops)
        {
            session.enqueue_pending_persist_updates(updates);
            return Err(browser_error(error));
        }
        sync?;
        if !self.active {
            return Ok(());
        }
        match session.sync_status() {
            WorkspaceSyncStatus::AuthRequired => Err(RemoteError::SessionExpired.into()),
            WorkspaceSyncStatus::PermissionRevoked => Err(RemoteError::PermissionRevoked.into()),
            _ => Ok(()),
        }
    }

    fn pending(&self) -> ClientResult<usize> {
        let session = self.session.lock().map_err(Self::lock_error)?;
        let editor = self.editor.lock().map_err(Self::lock_error)?;
        let statuses = session.sync_status();
        let queued = if let WorkspaceSyncStatus::Syncing { pending_updates }
        | WorkspaceSyncStatus::ReconnectScheduled {
            pending_updates, ..
        } = statuses
        {
            pending_updates
        } else {
            0
        };
        Ok(queued
            .max(session.pending_push_doc_ids().len())
            .saturating_add(editor.len()))
    }
}

fn storage_op(id: &str, key: &str, value: JsValue) -> ClientResult<JsValue> {
    let op = Object::new();
    Reflect::set(&op, &"docId".into(), &id.into()).map_err(browser_error)?;
    Reflect::set(&op, &key.into(), &value).map_err(browser_error)?;
    Ok(op.into())
}

fn decode_frames(io: &WorkspaceIo) -> ClientResult<StoredDocs> {
    io.frames()
        .iter()
        .map(|entry| {
            let entry: Array = entry.dyn_into().map_err(browser_error)?;
            let id = entry
                .get(0)
                .as_string()
                .ok_or_else(|| ClientError::Store("Invalid document key".into()))?;
            let frames: Array = entry.get(1).dyn_into().map_err(browser_error)?;
            Ok((
                id,
                frames
                    .iter()
                    .map(|bytes| Uint8Array::new(&bytes).to_vec())
                    .collect(),
            ))
        })
        .collect()
}

pub(crate) struct WebHost {
    pub browser: BrowserCloud,
    pub origin: String,
    pub replicas: Replicas,
    pub notices: SessionNotices,
    pub copy: CopyHost,
    pub sign_out_copies: Vec<WebSignOutCopy>,
}

impl DesktopCloudHost for WebHost {
    fn web_cookie_scope(&self) -> Option<AccountScope> {
        Some(AccountScope {
            origin: CanonicalOrigin::parse(&self.origin).ok()?,
            user_id: self.browser.cookie_account().filter(|id| !id.is_empty())?,
        })
    }

    fn apply_account_effect(&mut self, effect: AuthEffect, now: i64) -> SourceFuture<'_, ()> {
        Box::pin(async move {
            match effect {
                AuthEffect::ResumeSync { scope, .. } => {
                    for ((account, _), replica) in self.replicas.borrow_mut().iter_mut() {
                        if &scope == account && !replica.active {
                            let mut session =
                                replica.session.lock().map_err(Replica::lock_error)?;
                            replica.active = true;
                            let _ = replica.socket.resume(&mut session, now);
                        }
                    }
                }
                AuthEffect::StopSync {
                    scope,
                    workspace_id,
                }
                | AuthEffect::Seal {
                    scope,
                    workspace_id,
                } => {
                    let mut replicas = self.replicas.borrow_mut();
                    for ((account, id), replica) in replicas.iter_mut() {
                        if &scope == account
                            && workspace_id.as_ref().is_none_or(|wanted| wanted == id)
                        {
                            replica.active = false;
                            let mut session =
                                replica.session.lock().map_err(Replica::lock_error)?;
                            replica.socket.stop(&mut session, now)?;
                        }
                    }
                }
                AuthEffect::DiscardUnsynced { scope } => {
                    let workspaces = self
                        .replicas
                        .borrow()
                        .keys()
                        .filter(|(account, _)| account == &scope)
                        .cloned()
                        .collect::<Vec<_>>();
                    for key in workspaces {
                        let replica = self.replicas.borrow_mut().remove(&key);
                        if let Some(replica) = replica {
                            JsFuture::from(replica.io.discard().map_err(browser_error)?)
                                .await
                                .map_err(browser_error)?;
                        }
                    }
                }
                AuthEffect::SaveLocalCopy { scope } => {
                    let workspaces = {
                        let replicas = self.replicas.borrow();
                        let mut workspaces = Vec::new();
                        for ((account, id), replica) in replicas.iter() {
                            if account == &scope && replica.pending()? > 0 {
                                workspaces.push((id.clone(), replica.session.clone()));
                            }
                        }
                        workspaces
                    };
                    for (id, session) in workspaces {
                        let blobs = self.copy.prepare_local_copy(&scope, &id).await?;
                        let copy = {
                            let session = session.lock().map_err(Replica::lock_error)?;
                            web_sign_out_copy(&session, blobs)?
                        };
                        self.copy
                            .persist_local_copy(
                                &scope,
                                &id,
                                &copy.id,
                                &copy.name,
                                &copy.docs,
                                &copy.blobs,
                            )
                            .await?;
                        self.sign_out_copies.push(copy);
                    }
                }
            }
            Ok(())
        })
    }

    fn pending_changes<'a>(&'a mut self, scope: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async move {
            self.replicas
                .borrow()
                .iter()
                .filter(|((account, _), _)| account == scope)
                .try_fold(0usize, |total, (_, replica)| {
                    Ok(total.saturating_add(replica.pending()?))
                })
        })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        Box::pin(async move {
            let key = (scope.clone(), id.to_owned());
            if let Some(replica) = self.replicas.borrow().get(&key) {
                let session = replica.session.lock().map_err(Replica::lock_error)?;
                return Ok(DesktopCloudWorkspace {
                    session: replica.session.clone(),
                    editor_updates: replica.editor.clone(),
                    bucket: affine_desktop::cloud::web::web_cloud_bucket(&session)?,
                });
            }
            let io: WorkspaceIo = JsFuture::from(
                self.browser
                    .open_workspace(scope.origin.as_str(), &scope.user_id, id)
                    .map_err(browser_error)?,
            )
            .await
            .map_err(browser_error)?
            .dyn_into()
            .map_err(browser_error)?;
            let now = js_sys::Date::now() as i64;
            let open = (|| {
                let replica = web_cloud_workspace(scope, id, decode_frames(&io)?, now)?;
                let control = PeerControl::default();
                let peer = LegacyDocumentPeer::new(
                    scope.clone(),
                    SpaceKind::Workspace(id.into()),
                    IdConverter::new(id),
                );
                let mut socket = Socket::new(io.clone(), scope.origin.as_str());
                {
                    let mut session = replica.session.lock().map_err(Replica::lock_error)?;
                    session.bind_document_peer(Box::new(WebPeer::new(
                        peer,
                        control.clone(),
                        scope,
                        id,
                    )))?;
                    let _ = socket.connect_session(&mut session, now);
                }
                self.replicas.borrow_mut().insert(
                    key,
                    Replica {
                        session: replica.session.clone(),
                        editor: replica.editor_updates.clone(),
                        io: io.clone(),
                        control,
                        socket,
                        copy_docs: BTreeSet::new(),
                        active: true,
                    },
                );
                Ok(replica)
            })();
            if open.is_err() {
                let _ = io.close();
            }
            open
        })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async {
            Err(ClientError::Host(
                "Workspace migration is unavailable in Web Desktop.".into(),
            ))
        })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        Box::pin(async { Ok(format!("{}/oauth/callback", self.origin)) })
    }

    fn open_authorization_url<'a>(
        &'a mut self,
        url: &'a str,
        state: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            JsFuture::from(self.browser.open_oauth(url, state).map_err(browser_error)?)
                .await
                .map_err(browser_error)?;
            Ok(())
        })
    }

    fn tick_web_workspace(
        &mut self,
        visible: Option<(&AccountScope, &str, &[String])>,
        now: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        let mut errors = std::mem::take(&mut *self.notices.borrow_mut());
        let mut replicas = self.replicas.borrow_mut();
        if replicas.is_empty() {
            return errors;
        }
        let cookie = self.browser.cookie_account();
        for ((scope, id), replica) in replicas.iter_mut() {
            if replica.active && cookie.as_deref() != Some(scope.user_id.as_str()) {
                replica.active = false;
                let error = if cookie.is_some() {
                    RemoteError::PermissionRevoked
                } else {
                    RemoteError::SessionExpired
                };
                errors.push((scope.clone(), None, error));
            }
            let docs = visible
                .filter(|(account, workspace, _)| *account == scope && *workspace == id)
                .map_or(&[][..], |(_, _, docs)| docs);
            if let Err(ClientError::Remote(error)) = replica.tick(docs, now) {
                let workspace = (error != RemoteError::SessionExpired).then(|| id.clone());
                errors.push((scope.clone(), workspace, error));
            }
        }
        errors
    }

    fn take_web_sign_out_copies(&mut self) -> Vec<WebSignOutCopy> {
        std::mem::take(&mut self.sign_out_copies)
    }

    fn close_web_workspace(&mut self, scope: &AccountScope, id: &str) {
        if let Some(replica) = self
            .replicas
            .borrow_mut()
            .remove(&(scope.clone(), id.into()))
        {
            let _ = replica.io.close();
        }
    }
}
