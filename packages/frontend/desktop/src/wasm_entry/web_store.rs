//! The IndexedDB document store of the Web Desktop workspaces (`desktop/start.js`).

use std::{cell::RefCell, sync::Arc};

use wasm_bindgen::prelude::wasm_bindgen;

use crate::{
    split_view::DesktopRoute,
    workbench::{LocalDocStore, StoredWorkspaces},
};

#[wasm_bindgen]
extern "C" {
    /// Host document store of the Web Desktop workspaces (`desktop/start.js`).
    pub type WebDesktopStore;

    #[wasm_bindgen(method, js_name = docIds)]
    fn doc_ids(this: &WebDesktopStore, workspace_id: &str) -> Vec<String>;

    #[wasm_bindgen(method, js_name = docFrames)]
    fn doc_frames(
        this: &WebDesktopStore,
        workspace_id: &str,
        doc_id: &str,
    ) -> Vec<js_sys::Uint8Array>;

    // The host retains the bytes until its next microtask.
    #[wasm_bindgen(method, js_name = pushUpdate)]
    fn push_update(this: &WebDesktopStore, workspace_id: &str, doc_id: &str, update: Vec<u8>);

    #[wasm_bindgen(method, js_name = deleteDoc)]
    fn delete_doc(this: &WebDesktopStore, workspace_id: &str, doc_id: &str);

    #[wasm_bindgen(method, js_name = blobIds)]
    fn blob_ids(this: &WebDesktopStore, workspace_id: &str) -> Vec<String>;

    #[wasm_bindgen(method, js_name = blobBytes)]
    fn blob_bytes(this: &WebDesktopStore, workspace_id: &str, blob_id: &str) -> js_sys::Uint8Array;

    #[wasm_bindgen(method, js_name = putBlob)]
    fn put_blob(this: &WebDesktopStore, workspace_id: &str, blob_id: &str, bytes: Vec<u8>);

    #[wasm_bindgen(method, js_name = retryBlobWrites)]
    fn retry_blob_writes(this: &WebDesktopStore);

    #[wasm_bindgen(method, catch, js_name = deleteBlob)]
    fn delete_blob(
        this: &WebDesktopStore,
        workspace_id: &str,
        blob_id: &str,
    ) -> Result<(), wasm_bindgen::JsValue>;

    #[wasm_bindgen(method, js_name = setRoute)]
    fn set_route(
        this: &WebDesktopStore,
        workspace_id: &str,
        doc_id: Option<String>,
        tag_id: Option<String>,
        collection_id: Option<String>,
    );

    #[wasm_bindgen(method, js_name = reportError)]
    pub fn report_error(this: &WebDesktopStore, message: &str);

    #[wasm_bindgen(method, catch, js_name = deleteWorkspace)]
    fn delete_workspace(
        this: &WebDesktopStore,
        workspace_id: &str,
    ) -> Result<(), wasm_bindgen::JsValue>;
}

thread_local! {
    static BOUND: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Keep the callback for [`flush_web_desktop`].
pub fn keep_bound(flush: impl Fn() + 'static) {
    BOUND.with(|bound| *bound.borrow_mut() = Some(Box::new(flush)));
}

/// Write every queued change of the Web Desktop workspaces to the host store now. The
/// host calls this before its page is hidden or unloaded.
#[wasm_bindgen]
pub fn flush_web_desktop() {
    BOUND.with(|bound| {
        if let Some(flush) = &*bound.borrow() {
            flush();
        }
    });
}

const WORKSPACE_REGISTRY_KEY: &str = "affine.desktop.workspaceRegistry";

impl WebDesktopStore {
    /// The update frames that the store held at startup for each of `workspace_ids`.
    pub fn stored_workspaces(&self, workspace_ids: &[String]) -> StoredWorkspaces {
        let mut stored: StoredWorkspaces = workspace_ids
            .iter()
            .map(|ws| {
                let docs = self
                    .doc_ids(ws)
                    .into_iter()
                    .map(|id| {
                        let frames = self
                            .doc_frames(ws, &id)
                            .iter()
                            .map(|f| f.to_vec())
                            .collect();
                        (id, frames)
                    })
                    .collect();
                (ws.clone(), docs)
            })
            .collect();
        if let Some(raw) = super::web_local_storage_get(WORKSPACE_REGISTRY_KEY) {
            stored.insert(
                crate::workbench::LOCAL_REGISTRY_WORKSPACE_ID.to_owned(),
                std::collections::BTreeMap::from([(
                    "workspaces".to_owned(),
                    vec![raw.into_bytes()],
                )]),
            );
        }
        stored
    }
}

impl LocalDocStore for WebDesktopStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        if workspace_id == crate::workbench::LOCAL_REGISTRY_WORKSPACE_ID && doc_id == "workspaces" {
            if let Ok(json) = std::str::from_utf8(&update) {
                super::web_local_storage_set(WORKSPACE_REGISTRY_KEY, json);
            }
            return;
        }
        WebDesktopStore::push_update(self, workspace_id, doc_id, update);
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        WebDesktopStore::delete_doc(self, workspace_id, doc_id);
    }

    fn clear_workspace_blobs(&self, workspace_id: &str) {
        let _ = WebDesktopStore::delete_workspace(self, workspace_id);
    }

    fn load_blobs(&self, workspace_id: &str) -> std::collections::BTreeMap<String, Arc<Vec<u8>>> {
        self.blob_ids(workspace_id)
            .into_iter()
            .map(|id| {
                let bytes = self.blob_bytes(workspace_id, &id).to_vec();
                (id, Arc::new(bytes))
            })
            .collect()
    }

    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> anyhow::Result<()> {
        WebDesktopStore::put_blob(self, workspace_id, blob_id, bytes.to_vec());
        Ok(())
    }

    fn retry_blob_writes(&self) {
        WebDesktopStore::retry_blob_writes(self);
    }

    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> anyhow::Result<()> {
        WebDesktopStore::delete_blob(self, workspace_id, blob_id)
            .map_err(|_| anyhow::anyhow!("The browser storage could not delete the file"))
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        WebDesktopStore::set_route(self, workspace_id, doc_id.map(str::to_owned), None, None);
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        super::web_local_storage_set(&format!("affine.desktop.tabs.{workspace_id}"), tabs);
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        super::web_local_storage_get(&format!("affine.desktop.tabs.{workspace_id}"))
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        super::web_local_storage_set(
            &format!("affine.desktop.explorerPrefs.{workspace_id}"),
            prefs,
        );
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        super::web_local_storage_get(&format!("affine.desktop.explorerPrefs.{workspace_id}"))
    }

    fn set_view_route(&self, workspace_id: &str, route: &DesktopRoute) {
        let (doc_id, tag_id, collection_id) = match route {
            DesktopRoute::Doc(id) => (Some(id.clone()), None, None),
            DesktopRoute::Tag(id) => (None, Some(id.clone()), None),
            DesktopRoute::Collection(id) => (None, None, Some(id.clone())),
            _ => (None, None, None),
        };
        WebDesktopStore::set_route(self, workspace_id, doc_id, tag_id, collection_id);
    }
}
