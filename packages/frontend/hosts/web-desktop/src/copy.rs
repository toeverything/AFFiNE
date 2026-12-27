//! Persist the shell's complete local copy in one IndexedDB transaction.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    task::Waker,
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSession,
    enable_cloud::SourceFuture,
    remote::{AuthorizedBlobSource, RemoteError},
};
use affine_desktop::cloud::{
    AccountScope, BlobSource, DesktopCopyBlobs, DesktopLocalCopyHost, PreparedLocalCopy,
    web::web_collect_copy_page,
};
use js_sys::{Array, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    pub(crate) type LocalCopy;

    #[wasm_bindgen(method, catch, js_name = persist)]
    fn persist(this: &LocalCopy, id: &str, docs: Array, blobs: Array) -> Result<Promise, JsValue>;
}

use crate::{
    ports::CookiePorts,
    socket::{BrowserCloud, browser_error},
    workspace::{Replicas, read_stored_docs},
};

pub(crate) struct CopyHost {
    pub sink: LocalCopy,
    pub browser: BrowserCloud,
    pub ports: CookiePorts,
    pub replicas: Replicas,
    pub waker: Waker,
}

fn copy_pages(session: &WorkspaceSession) -> ClientResult<BTreeSet<String>> {
    let directory = session.directory().lock_directory();
    let root = directory.db().root();
    if !root.is_meta_initialized() {
        return Err(ClientError::Store(
            "The workspace root is still loading.".into(),
        ));
    }
    let mut pages: BTreeSet<_> = root
        .list_pages()
        .map_err(|error| ClientError::Store(error.to_string()))?
        .into_iter()
        .map(|page| page.id)
        .collect();
    pages.extend(session.open_doc_revisions().map(|(id, _)| id.to_owned()));
    pages.retain(|id| !session.is_permanently_deleted(id));
    Ok(pages)
}

async fn copy_revision(io: &crate::socket::WorkspaceIo) -> ClientResult<JsValue> {
    JsFuture::from(io.desktop_revision().map_err(browser_error)?)
        .await
        .map_err(browser_error)
}

fn copy_changed() -> ClientError {
    ClientError::Store("The workspace changed during the copy. Try again.".into())
}

async fn flush_copy_writes(io: &crate::socket::WorkspaceIo) -> ClientResult<()> {
    JsFuture::from(io.flush_writes().map_err(browser_error)?)
        .await
        .map_err(browser_error)?;
    if io.storage_failed() || io.has_pending_storage() {
        return Err(ClientError::Store(
            "The browser did not save the workspace changes.".into(),
        ));
    }
    Ok(())
}

impl DesktopLocalCopyHost for CopyHost {
    fn prepare_local_copy<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCopyBlobs> {
        Box::pin(async move { Ok(self.prepare_local_copy_bundle(scope, id).await?.blobs) })
    }

    fn prepare_local_copy_bundle<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, PreparedLocalCopy> {
        Box::pin(async move {
            let key = (scope.clone(), id.to_owned());
            let (session, io, subscriptions) = {
                let mut replicas = self.replicas.borrow_mut();
                let replica = replicas
                    .get_mut(&key)
                    .filter(|replica| replica.active)
                    .ok_or(RemoteError::PermissionRevoked)?;
                replica.flush(js_sys::Date::now() as i64)?;
                (
                    replica.session.clone(),
                    replica.io.clone(),
                    replica.copy_docs.clone().guard(),
                )
            };
            let check_mount = || -> ClientResult<()> {
                if self.browser.cookie_account().as_deref() != Some(&scope.user_id) {
                    return Err(RemoteError::SessionExpired.into());
                }
                if self.replicas.borrow().get(&key).is_none_or(|replica| {
                    !replica.active || !Arc::ptr_eq(&replica.session, &session)
                }) {
                    return Err(RemoteError::PermissionRevoked.into());
                }
                Ok(())
            };
            let lock_error = |_| ClientError::Store("Cannot read the workspace replica".into());
            check_mount()?;
            flush_copy_writes(&io).await?;
            check_mount()?;
            let pages = {
                let session = session.lock().map_err(lock_error)?;
                copy_pages(&session)?
            };
            let page_ids: Vec<_> = pages.iter().cloned().collect();
            let deadline = js_sys::Date::now() + 60_000.0;
            for chunk in page_ids.chunks(16) {
                let stored = read_stored_docs(&io, chunk).await?;
                check_mount()?;
                let mut missing = Vec::new();
                {
                    let session = session.lock().map_err(lock_error)?;
                    for (doc_id, stored) in chunk.iter().zip(stored) {
                        if stored.tombstone || session.is_permanently_deleted(doc_id) {
                            return Err(copy_changed());
                        }
                        if stored.frames.is_empty() && !session.is_doc_loaded(doc_id) {
                            if stored.writes.length() > 0 {
                                return Err(ClientError::Store(
                                    "A workspace document has unsaved content.".into(),
                                ));
                            }
                            missing.push(doc_id.clone());
                        }
                    }
                }
                if missing.is_empty() {
                    continue;
                }
                subscriptions.request(missing.iter().cloned());
                loop {
                    let now = js_sys::Date::now();
                    if now >= deadline {
                        return Err(ClientError::Store(
                            "The workspace copy did not finish loading.".into(),
                        ));
                    }
                    self.replicas
                        .borrow_mut()
                        .get_mut(&key)
                        .ok_or(RemoteError::PermissionRevoked)?
                        .tick(&[], now as i64, &self.waker)?;
                    flush_copy_writes(&io).await?;
                    check_mount()?;
                    let stored = read_stored_docs(&io, &missing).await?;
                    check_mount()?;
                    {
                        let session = session.lock().map_err(lock_error)?;
                        for (doc_id, stored) in missing.iter().zip(&stored) {
                            if stored.tombstone || session.is_permanently_deleted(doc_id) {
                                return Err(copy_changed());
                            }
                            if session.is_remote_doc_missing(doc_id) {
                                return Err(ClientError::Store(
                                    "A workspace document is unavailable.".into(),
                                ));
                            }
                        }
                    }
                    if stored.iter().all(|doc| !doc.frames.is_empty()) {
                        break;
                    }
                    JsFuture::from(self.browser.wait_for_sync())
                        .await
                        .map_err(browser_error)?;
                    check_mount()?;
                }
                subscriptions.request([]);
            }
            drop(subscriptions);

            let source_revision = copy_revision(&io).await?;
            check_mount()?;
            let root_revision = {
                let session = session.lock().map_err(lock_error)?;
                if copy_pages(&session)? != pages {
                    return Err(copy_changed());
                }
                session.directory().lock_directory().db().root().revision()
            };
            let mut docs = BTreeMap::new();
            let mut live_revisions = Vec::with_capacity(page_ids.len());
            let mut loaded_sources = BTreeMap::new();
            for chunk in page_ids.chunks(16) {
                let stored = read_stored_docs(&io, chunk).await?;
                check_mount()?;
                let session = session.lock().map_err(lock_error)?;
                for (doc_id, stored) in chunk.iter().zip(stored) {
                    if stored.tombstone || session.is_permanently_deleted(doc_id) {
                        return Err(copy_changed());
                    }
                    let live = session.doc_update_v1(doc_id);
                    if stored.frames.is_empty() && live.is_none() {
                        return Err(copy_changed());
                    }
                    live_revisions.push((doc_id, session.doc_instance_version(doc_id)));
                    let bytes =
                        web_collect_copy_page(doc_id, &stored.frames, live, &mut loaded_sources)?;
                    docs.insert(doc_id.clone(), bytes);
                }
            }
            let blobs: Array = JsFuture::from(io.read_blobs().map_err(browser_error)?)
                .await
                .map_err(browser_error)?
                .dyn_into()
                .map_err(browser_error)?;
            let mut copied = BTreeMap::new();
            for record in blobs.iter() {
                let fields: Array = record.dyn_into().map_err(browser_error)?;
                let blob = fields
                    .get(0)
                    .as_string()
                    .ok_or_else(|| browser_error(fields.clone().into()))?;
                let mime = fields
                    .get(1)
                    .as_string()
                    .unwrap_or_else(|| "application/octet-stream".into());
                copied.insert(blob, (mime, Uint8Array::new(&fields.get(2)).to_vec()));
            }
            check_mount()?;
            {
                let session = session.lock().map_err(lock_error)?;
                for key in loaded_sources.keys() {
                    if let (Some(record), Some(bytes)) =
                        (session.blob_record(key), session.blob_bytes(key))
                    {
                        copied.insert(key.clone(), (record.mime_type.clone(), bytes.to_vec()));
                    }
                }
            }
            let mut sources = BTreeMap::new();
            let mut cursor = None;
            let mut seen = BTreeSet::new();
            loop {
                let page = self
                    .ports
                    .readable_blobs(scope, id, cursor.as_deref())
                    .await?;
                check_mount()?;
                let Some(page) = page else {
                    break;
                };
                if page.version != 1 {
                    return Err(RemoteError::Protocol("Invalid workspace file list".into()).into());
                }
                for entry in page.entries {
                    let BlobSource::CurrentDoc {
                        workspace_id,
                        doc_id,
                    } = entry.source
                    else {
                        return Err(
                            RemoteError::Protocol("Invalid workspace file source".into()).into(),
                        );
                    };
                    if workspace_id != id {
                        return Err(RemoteError::PermissionRevoked.into());
                    }
                    sources.insert(entry.key, (doc_id, entry.mime));
                }
                let Some(next) = page.next_cursor else { break };
                if !seen.insert(next.clone()) {
                    return Err(RemoteError::Protocol(
                        "The workspace file list has a repeated cursor".into(),
                    )
                    .into());
                }
                cursor = Some(next);
            }
            for (key, doc) in loaded_sources {
                sources
                    .entry(key)
                    .or_insert_with(|| (doc, "application/octet-stream".into()));
            }
            for (key, (doc, mime)) in sources {
                if copied.contains_key(&key) {
                    continue;
                }
                let address = session
                    .lock()
                    .map_err(lock_error)?
                    .doc_address(&doc)
                    .ok_or(RemoteError::PermissionRevoked)?;
                let bytes = self
                    .ports
                    .scoped(scope)
                    .get_blob(&AuthorizedBlobSource::Current(address), &key)
                    .await?
                    .ok_or_else(|| ClientError::Store("A workspace file is unavailable.".into()))?;
                check_mount()?;
                copied.insert(key, (mime, bytes));
            }
            let stored_revision = copy_revision(&io).await?;
            check_mount()?;
            {
                let session = session.lock().map_err(lock_error)?;
                let current_root_revision =
                    session.directory().lock_directory().db().root().revision();
                if stored_revision != source_revision
                    || io.has_pending_storage()
                    || io.storage_failed()
                    || current_root_revision != root_revision
                    || copy_pages(&session)? != pages
                    || live_revisions
                        .iter()
                        .any(|(id, version)| session.doc_instance_version(id) != *version)
                {
                    return Err(copy_changed());
                }
            }
            Ok(PreparedLocalCopy {
                docs,
                blobs: copied
                    .into_iter()
                    .map(|(key, (mime, bytes))| (key, mime, bytes))
                    .collect(),
            })
        })
    }

    fn persist_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _remote_workspace_id: &'a str,
        local_copy_id: &'a str,
        _local_name: &'a str,
        docs: &'a [(String, Vec<u8>)],
        blobs: &'a [(String, String, Vec<u8>)],
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            let docs = docs
                .iter()
                .map(|(id, bytes)| {
                    Array::of2(&id.as_str().into(), &Uint8Array::from(bytes.as_slice()))
                })
                .collect();
            let blobs = blobs
                .iter()
                .map(|(key, mime, bytes)| {
                    Array::of3(
                        &key.as_str().into(),
                        &mime.as_str().into(),
                        &Uint8Array::from(bytes.as_slice()),
                    )
                })
                .collect();
            let error = |value: JsValue| {
                let name = Reflect::get(&value, &"name".into())
                    .ok()
                    .and_then(|name| name.as_string());
                let message = match name.as_deref() {
                    Some("QuotaExceededError") => "The browser has no space for the local copy.",
                    Some("AbortError") => "The local copy transaction stopped.",
                    _ => "Cannot store the local copy in IndexedDB.",
                };
                ClientError::Store(message.into())
            };
            JsFuture::from(
                self.sink
                    .persist(local_copy_id, docs, blobs)
                    .map_err(error)?,
            )
            .await
            .map_err(error)?;
            Ok(())
        })
    }
}
