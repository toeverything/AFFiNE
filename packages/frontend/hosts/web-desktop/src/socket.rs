use affine_client::{ClientError, ClientResult, HostBridge, HostKind, WorkspaceSession, WsHandle};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    pub type BrowserCloud;

    #[wasm_bindgen(method, js_name = cookieAccount)]
    pub(crate) fn cookie_account(this: &BrowserCloud) -> Option<String>;

    #[wasm_bindgen(method, catch, js_name = openWorkspace)]
    pub(crate) fn open_workspace(
        this: &BrowserCloud,
        origin: &str,
        account: &str,
        id: &str,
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
    #[wasm_bindgen(method)]
    pub(crate) fn frames(this: &WorkspaceIo) -> Array;

    #[wasm_bindgen(method, js_name = unpushedDocs)]
    pub(crate) fn unpushed_docs(this: &WorkspaceIo) -> Array;
    #[wasm_bindgen(method, js_name = pendingDeletes)]
    pub(crate) fn pending_deletes(this: &WorkspaceIo) -> Array;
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

pub(crate) fn browser_error(_: JsValue) -> ClientError {
    ClientError::Host("Browser cloud I/O failed".into())
}

impl Socket {
    pub(crate) fn new(io: WorkspaceIo, origin: &str) -> Self {
        Self {
            io,
            endpoint: format!("{origin}/socket.io/?EIO=4&transport=websocket"),
            handle: WsHandle(0),
        }
    }

    pub(crate) fn tick(&mut self, session: &mut WorkspaceSession, now: i64) -> ClientResult<()> {
        let url = self.endpoint.clone();
        let handle = self.handle;
        for event in self.io.events().iter() {
            if self.handle != handle {
                break;
            }
            if event.is_undefined() {
                session.on_ws_open_for(self, handle, &url, now)?;
            } else if let Some(text) = event.as_string() {
                session.on_ws_text_for(self, handle, &url, &text, now)?;
            } else if event.is_null() {
                session.on_ws_error_for(self, handle, &url, "Connection closed", now)?;
            } else {
                let bytes = Uint8Array::new(&event).to_vec();
                session.on_ws_binary_for(self, handle, &url, &bytes, now)?;
            }
        }
        session.on_tick(self, &url, now)?;
        Ok(())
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
