//! Persist the shell's complete local copy in one IndexedDB transaction.

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{
    ClientError, ClientResult, WorkspaceSession,
    enable_cloud::SourceFuture,
    remote::{AuthorizedBlobSource, RemoteError},
};
use affine_desktop::cloud::{
    AccountScope, BlobSource, DesktopCopyBlobs, DesktopLocalCopyHost, web::web_copy_blob_sources,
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
    workspace::Replicas,
};

pub(crate) struct CopyHost {
    pub sink: LocalCopy,
    pub browser: BrowserCloud,
    pub ports: CookiePorts,
    pub replicas: Replicas,
}

fn missing_pages(session: &WorkspaceSession) -> ClientResult<Vec<String>> {
    let directory = session.directory().lock_directory();
    let root = directory.db().root();
    if !root.is_meta_initialized() {
        return Err(ClientError::Store(
            "The workspace root is still loading.".into(),
        ));
    }
    let pages = root
        .list_pages()
        .map_err(|e| ClientError::Store(e.to_string()))?;
    let mut missing = Vec::new();
    for page in pages {
        if session.is_remote_doc_missing(&page.id) {
            return Err(ClientError::Store(
                "A workspace document is unavailable.".into(),
            ));
        }
        if !session.is_doc_loaded(&page.id) {
            missing.push(page.id);
        }
    }
    Ok(missing)
}

impl DesktopLocalCopyHost for CopyHost {
    fn prepare_local_copy<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCopyBlobs> {
        Box::pin(async move {
            let key = (scope.clone(), id.to_owned());
            let (session, io) = {
                let replicas = self.replicas.borrow();
                let replica = replicas.get(&key).ok_or(RemoteError::PermissionRevoked)?;
                (replica.session.clone(), replica.io.clone())
            };
            let lock_error = |_| ClientError::Store("Cannot read the workspace replica".into());
            let deadline = js_sys::Date::now() + 60_000.0;
            loop {
                if self.browser.cookie_account().as_deref() != Some(&scope.user_id) {
                    return Err(RemoteError::SessionExpired.into());
                }
                let missing = missing_pages(&*session.lock().map_err(lock_error)?)?;
                if missing.is_empty() {
                    break;
                }
                if js_sys::Date::now() >= deadline {
                    if let Some(replica) = self.replicas.borrow_mut().get_mut(&key) {
                        replica.copy_docs.clear();
                    }
                    return Err(ClientError::Store(
                        "The workspace copy did not finish loading.".into(),
                    ));
                }
                self.replicas
                    .borrow_mut()
                    .get_mut(&key)
                    .filter(|replica| replica.active)
                    .ok_or(RemoteError::PermissionRevoked)?
                    .copy_docs = missing.into_iter().take(16).collect();
                if let Some(replica) = self.replicas.borrow_mut().get_mut(&key) {
                    replica.tick(&[], js_sys::Date::now() as i64)?;
                }
                JsFuture::from(self.browser.wait_for_sync())
                    .await
                    .map_err(browser_error)?;
            }
            if let Some(replica) = self.replicas.borrow_mut().get_mut(&key) {
                replica.copy_docs.clear();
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
            let (loaded_sources, pending) = {
                let session = session.lock().map_err(lock_error)?;
                let sources = web_copy_blob_sources(&session);
                let pending = sources
                    .keys()
                    .filter_map(|key| {
                        Some((
                            key.clone(),
                            (
                                session.blob_record(key)?.mime_type.clone(),
                                session.blob_bytes(key)?.to_vec(),
                            ),
                        ))
                    })
                    .collect::<Vec<_>>();
                (sources, pending)
            };
            copied.extend(pending);
            let mut sources = BTreeMap::new();
            let mut cursor = None;
            let mut seen = BTreeSet::new();
            loop {
                let Some(page) = self
                    .ports
                    .readable_blobs(scope, id, cursor.as_deref())
                    .await?
                else {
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
                copied.insert(key, (mime, bytes));
            }
            Ok(copied
                .into_iter()
                .map(|(key, (mime, bytes))| (key, mime, bytes))
                .collect())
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
