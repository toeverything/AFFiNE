//! WebAssembly `#[wasm_bindgen]` CRDT exports served directly from the main `playground`
//! bundle, eliminating any redundant standalone `crdt-codec.wasm`.

use blocksuite_playground_doc::{
    client_id_from_seed, crdt_v1,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
    validate_client_id,
};
use wasm_bindgen::{JsCast, prelude::*};

use crate::wasm_crdt_core::{
    append_paragraph_core, append_paragraph_with_snapshot_core, read_local_doc_snapshot_json,
};

fn collect_byte_frames(frames: &js_sys::Array) -> Result<Vec<Vec<u8>>, JsValue> {
    let len = frames.length();
    let mut out = Vec::with_capacity(len as usize);
    for idx in 0..len {
        let item = frames.get(idx);
        let view = item.dyn_into::<js_sys::Uint8Array>().map_err(|_| {
            JsValue::from_str(&format!("CRDT frame at index {idx} must be a Uint8Array"))
        })?;
        out.push(view.to_vec());
    }
    Ok(out)
}

/// Merge an array of Yjs v1 binary `Uint8Array` updates into a single `Uint8Array`.
#[wasm_bindgen]
pub fn merge_updates_v1(frames: js_sys::Array) -> Result<js_sys::Uint8Array, JsValue> {
    let owned = collect_byte_frames(&frames)?;
    let slices: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
    let merged = crdt_v1::merge_crdt_updates_v1(&slices)
        .map_err(|err| JsValue::from_str(&err.to_string()))?;
    Ok(js_sys::Uint8Array::from(merged.as_slice()))
}

/// Extract sorted, deduplicated live `meta.pages -> spaces` subdoc GUIDs from an array of
/// Yjs v1 root document `Uint8Array` updates.
#[wasm_bindgen]
pub fn extract_subdoc_ids(frames: js_sys::Array) -> Result<js_sys::Array, JsValue> {
    let owned = collect_byte_frames(&frames)?;
    let slices: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
    let guids = crdt_v1::extract_subdoc_guids_from_root_updates(&slices)
        .map_err(|err| JsValue::from_str(&err.to_string()))?;
    let out = js_sys::Array::new_with_length(guids.len() as u32);
    for (idx, guid) in guids.into_iter().enumerate() {
        out.set(idx as u32, JsValue::from_str(&guid));
    }
    Ok(out)
}

/// Live WebAssembly BlockSuite document session backed by `PageDocSession` (`y-octo`).
/// Hydrates Yjs V1 frames from IndexedDB, produces typed `PageSnapshot` views for canvas
/// rendering, and emits incremental Yjs V1 deltas for local edits.
#[wasm_bindgen]
pub struct WasmLocalDocSession {
    doc_id: String,
    session: PageDocSession,
    edit_seq: u64,
}

#[wasm_bindgen]
impl WasmLocalDocSession {
    #[wasm_bindgen(constructor)]
    pub fn new(doc_id: String, client_id: f64) -> Result<WasmLocalDocSession, JsValue> {
        let resolved_client = if client_id.is_finite() && client_id >= 1.0 {
            validate_client_id(client_id as u64)
                .unwrap_or_else(|_| client_id_from_seed(client_id.to_bits()))
        } else {
            client_id_from_seed(1)
        };
        let session = PageDocSession::new(doc_id.clone(), resolved_client)
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        Ok(Self {
            doc_id,
            session,
            edit_seq: 0,
        })
    }

    pub fn apply_update_v1(&mut self, bytes: &[u8]) -> Result<(), JsValue> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.session
            .apply_remote_update_v1(bytes)
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        Ok(())
    }

    pub fn read_snapshot_json(&self) -> Result<String, JsValue> {
        read_local_doc_snapshot_json(&self.doc_id, &self.session)
            .map_err(|err| JsValue::from_str(&err))
    }

    pub fn append_paragraph(
        &mut self,
        text: String,
        now_ms: f64,
    ) -> Result<js_sys::Uint8Array, JsValue> {
        let delta = append_paragraph_core(
            &self.doc_id,
            &mut self.session,
            &mut self.edit_seq,
            text,
            now_ms,
        )
        .map_err(|err| JsValue::from_str(&err))?;
        Ok(js_sys::Uint8Array::from(delta.as_slice()))
    }

    /// Append a paragraph and return `{ delta: Uint8Array, snapshotJson: string }` in a single
    /// snapshot read, avoiding redundant tree reads and JSON parses in the Web host.
    pub fn append_paragraph_with_snapshot(
        &mut self,
        text: String,
        now_ms: f64,
    ) -> Result<js_sys::Object, JsValue> {
        let (delta, snapshot_json) = append_paragraph_with_snapshot_core(
            &self.doc_id,
            &mut self.session,
            &mut self.edit_seq,
            text,
            now_ms,
        )
        .map_err(|err| JsValue::from_str(&err))?;
        let result = js_sys::Object::new();
        js_sys::Reflect::set(
            &result,
            &JsValue::from_str("delta"),
            &js_sys::Uint8Array::from(delta.as_slice()).into(),
        )?;
        js_sys::Reflect::set(
            &result,
            &JsValue::from_str("snapshotJson"),
            &JsValue::from_str(&snapshot_json),
        )?;
        Ok(result)
    }

    /// Initializes an empty `WasmLocalDocSession` with the canonical BlockSuite page tree
    /// (`affine:page` + `affine:surface` + `affine:note` + initial `affine:paragraph`) and
    /// returns the incremental Yjs v1 update bytes. Rejects already-initialized documents.
    pub fn initialize_page(
        &mut self,
        title: String,
        first_paragraph: String,
        now_ms: f64,
    ) -> Result<js_sys::Uint8Array, JsValue> {
        let snap = self
            .session
            .read_page_snapshot()
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        if snap.root.is_some() || !snap.detached.is_empty() {
            return Err(JsValue::from_str(
                "Document session is already initialized with existing blocks",
            ));
        }
        let prev_sv = self
            .session
            .encode_state_vector_v1()
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        let ts = if now_ms.is_finite() && now_ms > 0.0 {
            now_ms as u64
        } else {
            1
        };
        let doc_id = self.doc_id.clone();
        let page_id = format!("page:{doc_id}");
        let surface_id = format!("surface:{doc_id}");
        let note_id = format!("note:{doc_id}");
        let para_id = format!("para:{doc_id}:0");
        self.session
            .add_block(page_id.clone(), BlockSpec::Page { title }, None, None, ts)
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        self.session
            .add_block(surface_id, BlockSpec::Surface, Some(&page_id), None, ts)
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        self.session
            .add_block(
                note_id.clone(),
                BlockSpec::Note { xywh: None },
                Some(&page_id),
                None,
                ts,
            )
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        self.session
            .add_block(
                para_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: first_paragraph,
                },
                Some(&note_id),
                None,
                ts,
            )
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        let delta = self
            .session
            .encode_diff_v1(&prev_sv)
            .map_err(|err| JsValue::from_str(&err.to_string()))?;
        Ok(js_sys::Uint8Array::from(delta.as_slice()))
    }
}
