//! The blob sync of a Web Desktop replica over its IndexedDB store.
//!
//! The replica store keeps each blob in `blobs` and `blobData` and its upload state for the
//! server in `blobSync`, as `0.27.5` `IndexedDBBlobStorage` and `IndexedDBBlobSyncStorage` do.
//! A blob of this device goes to the store with an unconfirmed upload row, a blob from the
//! server with a confirmed one, and a receipt confirms the row. A replica that opens takes the
//! unconfirmed rows back into its upload queue, and a document that refers to a blob reads it
//! from the store before it asks the server.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use affine_client::{
    WorkspaceSession,
    space_sync::{LocalBlobReader, sniff_blob_mime},
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::socket::WorkspaceIo;

#[wasm_bindgen]
extern "C" {
    /// The bytes of a live blob of the store, or `null`.
    #[wasm_bindgen(method, catch, js_name = readBlob)]
    fn read_blob(this: &WorkspaceIo, key: &str) -> Result<js_sys::Promise, JsValue>;

    /// `[key, mime, bytes]` of each blob of the store that the server has not confirmed.
    #[wasm_bindgen(method, catch, js_name = pendingBlobUploads)]
    fn pending_blob_uploads(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = blobUploadRevision)]
    fn blob_upload_revision(this: &WorkspaceIo) -> Result<u32, JsValue>;
}

/// The blobs of the IndexedDB store of a replica.
pub(crate) struct StoredBlobs(pub WorkspaceIo);

impl LocalBlobReader for StoredBlobs {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        let read = self.0.read_blob(key);
        Box::pin(async move {
            let bytes = JsFuture::from(read.ok()?).await.ok()?;
            bytes
                .dyn_into::<Uint8Array>()
                .ok()
                .map(|bytes| bytes.to_vec())
        })
    }
}

/// Take the unconfirmed uploads of the store back into the upload queue of `session`.
pub(crate) async fn restore_pending_uploads(
    io: &WorkspaceIo,
    session: &Mutex<WorkspaceSession>,
    now: i64,
) {
    let Ok(read) = io.pending_blob_uploads() else {
        return;
    };
    if let Ok(rows) = JsFuture::from(read).await {
        restore_rows(rows, session, now);
    }
}

fn restore_rows(rows: JsValue, session: &Mutex<WorkspaceSession>, now: i64) {
    let Ok(rows) = rows.dyn_into::<Array>() else {
        return;
    };
    let Ok(mut session) = session.lock() else {
        return;
    };
    for row in rows.iter() {
        let Ok(row) = row.dyn_into::<Array>() else {
            continue;
        };
        if let (Some(key), Some(mime), Ok(bytes)) = (
            row.get(0).as_string(),
            row.get(1).as_string(),
            row.get(2).dyn_into::<Uint8Array>(),
        ) {
            session.restore_pending_upload(&key, &mime, bytes.to_vec(), now);
        }
    }
}

/// Read pending uploads after the lease changes or another tab writes blobs.
#[derive(Default)]
pub(crate) struct PendingUploads {
    revision: Option<u32>,
    running: Option<(u32, JsFuture)>,
}

impl PendingUploads {
    pub fn poll(
        &mut self,
        io: &WorkspaceIo,
        session: &Mutex<WorkspaceSession>,
        waker: &Waker,
        now: i64,
    ) {
        if self.running.is_none()
            && let Ok(revision) = io.blob_upload_revision()
            && self.revision != Some(revision)
            && let Ok(read) = io.pending_blob_uploads()
        {
            self.running = Some((revision, JsFuture::from(read)));
        }
        if let Some((revision, read)) = self.running.as_mut()
            && let Poll::Ready(result) = Pin::new(read).poll(&mut Context::from_waker(waker))
        {
            if let Ok(rows) = result {
                restore_rows(rows, session, now);
                self.revision = Some(*revision);
            }
            self.running = None;
        }
    }
}

fn blob_op(key: &str, mime: &str, bytes: &Arc<Vec<u8>>, uploaded: bool) -> JsValue {
    let op = Object::new();
    let _ = Reflect::set(&op, &"blobKey".into(), &key.into());
    let _ = Reflect::set(&op, &"data".into(), &Uint8Array::from(bytes.as_slice()));
    let _ = Reflect::set(&op, &"mime".into(), &mime.into());
    let _ = Reflect::set(
        &op,
        &"blobSync".into(),
        &(if uploaded { "uploaded" } else { "pending" }).into(),
    );
    op.into()
}

/// Add the store writes of the new blobs of `session` to `ops`: its own blobs with an
/// unconfirmed upload, and the blobs from the server with a confirmed one. Send its new
/// receipts with the same write queue.
pub(crate) fn queue_blob_writes(session: &mut WorkspaceSession, ops: &Array) {
    for (key, mime, bytes) in session.take_unpersisted_local_blobs() {
        ops.push(&blob_op(&key, &mime, &bytes, false));
    }
    for (key, bytes) in session.take_unpersisted_fetched_blobs() {
        ops.push(&blob_op(&key, sniff_blob_mime(&bytes), &bytes, true));
    }
    for (key, uploaded_at) in session.take_unrecorded_blob_receipts() {
        let op = Object::new();
        let _ = Reflect::set(&op, &"blobReceipt".into(), &key.into());
        let _ = Reflect::set(&op, &"uploadedAt".into(), &(uploaded_at as f64).into());
        ops.push(&op);
    }
}
