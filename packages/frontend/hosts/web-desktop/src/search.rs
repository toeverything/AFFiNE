//! The block search of Quick Search: the host function `searchBlocks(workspaceId, query)` of
//! `hosts/web/desktop/start.js` answers with a promise of the hits that the search worker
//! found, or of `null` when the search failed.

use std::rc::Rc;

use affine_client::{
    ClientError,
    search::{BlockSearchHit, SnippetPart},
};
use affine_desktop::{quick_search::BlockSearch, wasm_entry::WebDesktopHost};
use js_sys::{Array, Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

fn field(value: &JsValue, key: &str) -> JsValue {
    Reflect::get(value, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

/// Read `[{ docId, blockId, snippet: [{ text, matched }] }]`, skipping an entry of another
/// shape. A value that is no array is a failed search.
fn read_hits(value: &JsValue) -> Option<Vec<BlockSearchHit>> {
    let hits = value.dyn_ref::<Array>()?;
    Some(
        hits.iter()
            .filter_map(|hit| {
                let snippet = field(&hit, "snippet")
                    .dyn_into::<Array>()
                    .ok()?
                    .iter()
                    .filter_map(|part| {
                        Some(SnippetPart {
                            text: field(&part, "text").as_string()?,
                            matched: field(&part, "matched").is_truthy(),
                        })
                    })
                    .collect();
                Some(BlockSearchHit {
                    doc_id: field(&hit, "docId").as_string()?,
                    block_id: field(&hit, "blockId").as_string()?,
                    snippet,
                })
            })
            .collect(),
    )
}

/// The block search source over the `searchBlocks` function of `host`. A failed search is an
/// error, so Quick Search keeps its title results.
pub(crate) fn block_search(host: &WebDesktopHost) -> Option<BlockSearch> {
    let host: &JsValue = host.as_ref();
    let search = field(host, "searchBlocks").dyn_into::<Function>().ok()?;
    Some(Rc::new(move |workspace, query| {
        let promise = search
            .call2(
                &JsValue::NULL,
                &JsValue::from_str(workspace),
                &JsValue::from_str(&query),
            )
            .and_then(JsCast::dyn_into::<Promise>);
        Box::pin(async move {
            let failed = || ClientError::Store("the block search worker did not answer".into());
            let hits = JsFuture::from(promise.map_err(|_| failed())?)
                .await
                .map_err(|_| failed())?;
            read_hits(&hits).ok_or_else(failed)
        })
    }))
}
