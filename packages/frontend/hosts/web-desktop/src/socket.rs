use affine_client::{
    ClientError, ClientResult, HostBridge, HostKind, WorkspaceSession, WsHandle, doc_sync::WsEvent,
};
use js_sys::{Array, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    pub type BrowserCloud;

    #[wasm_bindgen(method, js_name = cookieAccount)]
    pub(crate) fn cookie_account(this: &BrowserCloud) -> Option<String>;

    /// Call `wake` once a microtask after the replica connections receive frames.
    #[wasm_bindgen(method, js_name = setWake)]
    pub(crate) fn set_wake(this: &BrowserCloud, wake: &js_sys::Function);

    /// Open the replica store of workspace `id`. The shell shows it as `shell_id`.
    #[wasm_bindgen(method, catch, js_name = openWorkspace)]
    pub(crate) fn open_workspace(
        this: &BrowserCloud,
        origin: &str,
        account: &str,
        id: &str,
        shell_id: &str,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, getter, js_name = localCopy)]
    pub(crate) fn local_copy(this: &BrowserCloud) -> crate::copy::LocalCopy;

    #[wasm_bindgen(method, js_name = waitForSync)]
    pub(crate) fn wait_for_sync(this: &BrowserCloud) -> js_sys::Promise;

    #[wasm_bindgen(method, getter)]
    pub(crate) fn vault(this: &BrowserCloud) -> crate::vault::WebVault;

    #[wasm_bindgen(method, catch, js_name = openOAuth)]
    pub(crate) fn open_oauth(
        this: &BrowserCloud,
        url: &str,
        state: &str,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = listenAuth)]
    pub(crate) fn listen_auth(
        this: &BrowserCloud,
        accepts: &js_sys::Function,
        callback: &js_sys::Function,
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = loadWorkspaceNames)]
    pub(crate) fn load_workspace_names(
        this: &BrowserCloud,
        account: &str,
    ) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, catch, js_name = saveWorkspaceName)]
    pub(crate) fn save_workspace_name(
        this: &BrowserCloud,
        account: &str,
        id: &str,
        name: &str,
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = removeWorkspaceName)]
    pub(crate) fn remove_workspace_name(
        this: &BrowserCloud,
        account: &str,
        id: &str,
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = clearWorkspaceNames)]
    pub(crate) fn clear_workspace_names(this: &BrowserCloud, account: &str) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = readProfileRoot)]
    pub(crate) fn read_profile_root(
        this: &BrowserCloud,
        account: &str,
        id: &str,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = readProfileBlob)]
    pub(crate) fn read_profile_blob(
        this: &BrowserCloud,
        account: Option<String>,
        id: &str,
        key: &str,
    ) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, js_name = loadLastWorkspace)]
    pub(crate) fn load_last_workspace(this: &BrowserCloud) -> Option<String>;

    #[wasm_bindgen(method, js_name = saveLastWorkspace)]
    pub(crate) fn save_last_workspace(this: &BrowserCloud, value: Option<String>);

    #[derive(Clone)]
    pub(crate) type WorkspaceIo;

    #[wasm_bindgen(method, catch)]
    fn connect(this: &WorkspaceIo, url: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch, js_name = sendText)]
    fn send_text(this: &WorkspaceIo, text: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch, js_name = sendBinary)]
    fn send_binary(this: &WorkspaceIo, bytes: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn disconnect(this: &WorkspaceIo) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn events(this: &WorkspaceIo) -> Array;

    #[wasm_bindgen(method, js_name = canWrite)]
    pub(crate) fn can_write(this: &WorkspaceIo) -> bool;

    #[wasm_bindgen(method, catch, js_name = writeProfileBlob)]
    pub(crate) fn write_profile_blob(
        this: &WorkspaceIo,
        key: &str,
        mime: &str,
        data: &[u8],
        downloaded: bool,
    ) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method)]
    pub(crate) fn frames(this: &WorkspaceIo) -> Array;

    #[wasm_bindgen(method, js_name = unpushedDocs)]
    pub(crate) fn unpushed_docs(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = pendingDeletes)]
    pub(crate) fn pending_deletes(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = pulledClocks)]
    pub(crate) fn pulled_clocks(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = hasDoc)]
    pub(crate) fn has_doc(this: &WorkspaceIo, id: &str) -> bool;
    #[wasm_bindgen(method, js_name = docsRevision)]
    pub(crate) fn docs_revision(this: &WorkspaceIo) -> u32;
    #[wasm_bindgen(method, js_name = changedDocs)]
    pub(crate) fn changed_docs(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, catch, js_name = loadDoc)]
    pub(crate) fn load_doc(this: &WorkspaceIo, id: &str) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, catch, js_name = loadDocs)]
    pub(crate) fn load_docs(this: &WorkspaceIo, ids: &Array) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, catch, js_name = scanDocMarkers)]
    pub(crate) fn scan_doc_markers(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, catch, js_name = desktopRevision)]
    pub(crate) fn desktop_revision(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, js_name = takeStorageEvents)]
    pub(crate) fn take_storage_events(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = takeCatalogResults)]
    pub(crate) fn take_catalog_results(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = cancelCatalog)]
    pub(crate) fn cancel_catalog(this: &WorkspaceIo, ticket: u32);
    #[wasm_bindgen(method, catch, js_name = flushWrites)]
    pub(crate) fn flush_writes(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;
    #[wasm_bindgen(method, js_name = storageFailed)]
    pub(crate) fn storage_failed(this: &WorkspaceIo) -> bool;
    #[wasm_bindgen(method, js_name = hasPendingStorage)]
    pub(crate) fn has_pending_storage(this: &WorkspaceIo) -> bool;
    #[wasm_bindgen(method, catch)]
    pub(crate) fn persist(
        this: &WorkspaceIo,
        updates: &Array,
        acknowledged: &Array,
        acknowledged_deletes: &Array,
    ) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    pub(crate) fn close(this: &WorkspaceIo) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch, js_name = readBlobs)]
    pub(crate) fn read_blobs(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    pub(crate) fn discard(this: &WorkspaceIo) -> Result<js_sys::Promise, JsValue>;
}

pub(crate) struct Socket {
    pub io: WorkspaceIo,
    endpoint: String,
    handle: WsHandle,
}

pub(crate) fn browser_error(error: JsValue) -> ClientError {
    let message = error
        .as_string()
        .or_else(|| {
            error
                .is_object()
                .then(|| Reflect::get(&error, &"message".into()).ok())
                .flatten()
                .and_then(|value| value.as_string())
        })
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "Browser cloud I/O failed".into());
    ClientError::Host(message)
}

/// Convert a plain JS object returned by `BrowserCloud.openWorkspace` into `WorkspaceIo`
/// without emitting a JS `instanceof WorkspaceIo` check (which always fails because
/// `WorkspaceIo` is not a global JS constructor).
pub(crate) fn into_workspace_io(value: JsValue) -> ClientResult<WorkspaceIo> {
    if !value.is_object() || value.is_null() {
        return Err(ClientError::Host(
            "Invalid browser workspace I/O handle".into(),
        ));
    }
    for method in [
        "connect",
        "disconnect",
        "close",
        "discard",
        "events",
        "sendText",
        "sendBinary",
        "canWrite",
        "frames",
        "unpushedDocs",
        "pendingDeletes",
        "pulledClocks",
        "hasDoc",
        "docsRevision",
        "changedDocs",
        "loadDoc",
        "loadDocs",
        "scanDocMarkers",
        "desktopRevision",
        "takeStorageEvents",
        "takeCatalogResults",
        "cancelCatalog",
        "flushWrites",
        "storageFailed",
        "hasPendingStorage",
        "committedWrites",
        "pendingWrites",
        "persist",
        "readBlobs",
        "listBlobSizes",
        "writePrefetchedBlobs",
        "readDocFramesBatch",
        "estimateStorageQuota",
        "blobCatalogRevision",
    ] {
        let member = Reflect::get(&value, &method.into()).map_err(browser_error)?;
        if !member.is_function() {
            return Err(ClientError::Host(
                "Incomplete browser workspace I/O handle".into(),
            ));
        }
    }
    Ok(value.unchecked_into())
}

impl Socket {
    pub(crate) fn new(io: WorkspaceIo, origin: &str) -> Self {
        Self {
            io,
            endpoint: format!("{origin}/socket.io/?EIO=4&transport=websocket"),
            handle: WsHandle(0),
        }
    }

    /// Hand the frames that the connection received to the session, then tick it. A frame
    /// that fails stops neither the frames after it in the batch nor the tick.
    pub(crate) fn tick(&mut self, session: &mut WorkspaceSession, now: i64) -> ClientResult<()> {
        let (url, handle) = (self.endpoint.clone(), self.handle);
        let events = self.io.events().into_iter().map(|event| {
            if event.is_undefined() {
                WsEvent::Open
            } else if let Some(text) = event.as_string() {
                WsEvent::Text(text)
            } else if event.is_null() {
                WsEvent::Closed("Connection closed".into())
            } else {
                WsEvent::Binary(Uint8Array::new(&event).to_vec())
            }
        });
        let events: Vec<_> = events.collect();
        let (_, delivered) = session.on_ws_events_for(self, handle, &url, events, now);
        let ticked = session.on_tick(self, &url, now).map(drop);
        delivered.and(ticked)
    }

    pub(crate) fn connect_session(
        &mut self,
        session: &mut WorkspaceSession,
        now: i64,
    ) -> ClientResult<()> {
        let url = self.endpoint.clone();
        session.connect_sync(self, &url, now)
    }

    pub(crate) fn stop(&mut self, session: &mut WorkspaceSession, now: i64) -> ClientResult<()> {
        let url = self.endpoint.clone();
        session.sign_out_sync(self, &url, now)
    }

    pub(crate) fn resume(&mut self, session: &mut WorkspaceSession, now: i64) -> ClientResult<()> {
        let url = self.endpoint.clone();
        session.refresh_sync_credentials(self, &url, None, now)?;
        session.connect_sync(self, &url, now)
    }
}

impl HostBridge for Socket {
    fn host_kind(&self) -> HostKind {
        HostKind::Web
    }

    fn ws_connect(&mut self, url: &str, _headers: &[(String, String)]) -> ClientResult<WsHandle> {
        self.io.connect(url).map_err(browser_error)?;
        self.handle.0 = self.handle.0.wrapping_add(1);
        Ok(self.handle)
    }

    fn ws_send(&mut self, _handle: WsHandle, text: &str) -> ClientResult<()> {
        self.io.send_text(text).map_err(browser_error)
    }

    fn ws_send_binary(&mut self, _handle: WsHandle, bytes: &[u8]) -> ClientResult<()> {
        self.io.send_binary(bytes).map_err(browser_error)
    }

    fn ws_close(&mut self, _handle: WsHandle) -> ClientResult<()> {
        self.io.disconnect().map_err(browser_error)
    }

    fn read_credential(&self, _key: &str) -> ClientResult<Option<String>> {
        Ok(None)
    }
    fn installation_id(&self) -> String {
        String::new()
    }
    fn kv_get(&self, _key: &str) -> Option<String> {
        None
    }
    fn kv_set(&mut self, _key: &str, _value: &str) {}
    fn kv_remove(&mut self, _key: &str) {}
    fn announce_accessibility(&mut self, _message: &str) {}
}
