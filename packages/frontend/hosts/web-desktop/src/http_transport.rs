use std::{cell::RefCell, rc::Rc};

use affine_client::remote::{ByteStream, ChunkSource, RemoteError, RemoteFuture, RemoteResult};
use affine_compat_v027::{
    api_client::ApiHttpMethod,
    http::{CredentialsMode, RawHttpRequest, RawHttpResponse, RawHttpTransport},
    stream::RawStreamTransport,
};
use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    pub type WebHttpTransport;

    #[wasm_bindgen(method, catch)]
    fn request(this: &WebHttpTransport, options: &Object) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch, js_name = startRequest)]
    fn start_request(this: &WebHttpTransport, options: &Object) -> Result<WebRequest, JsValue>;

    type WebRequest;

    #[wasm_bindgen(method, getter)]
    fn result(this: &WebRequest) -> Promise;

    #[wasm_bindgen(method, js_name = cancel)]
    fn cancel_request(this: &WebRequest);

    #[wasm_bindgen(method, catch, js_name = openStream)]
    fn open_stream(this: &WebHttpTransport, options: &Object) -> Result<WebStreamBody, JsValue>;

    /// A streamed response (`openStream` of `cloud-transport.js`).
    type WebStreamBody;

    #[wasm_bindgen(method, getter)]
    fn head(this: &WebStreamBody) -> Promise;

    #[wasm_bindgen(method, catch)]
    fn read(this: &WebStreamBody) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method)]
    fn cancel(this: &WebStreamBody);
}

struct CancelRequest(WebRequest);

impl Drop for CancelRequest {
    fn drop(&mut self) {
        self.0.cancel_request();
    }
}

/// Cancels its fetch when dropped, also before the response head arrives.
struct WebChunks(WebStreamBody);

impl Drop for WebChunks {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl ChunkSource for WebChunks {
    fn next_chunk(&mut self) -> RemoteFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            let promise = self.0.read().map_err(|_| RemoteError::TransientNetwork)?;
            let chunk = JsFuture::from(promise)
                .await
                .map_err(|_| RemoteError::TransientNetwork)?;
            if chunk.is_null() {
                return Ok(None);
            }
            let chunk = chunk.dyn_into::<Uint8Array>().map_err(|_| bridge_error())?;
            Ok(Some(chunk.to_vec()))
        })
    }
}

#[derive(Clone)]
pub(crate) struct WebHttp {
    pub transport: WebHttpTransport,
    pub account: Rc<RefCell<Option<String>>>,
    pub abort_on_drop: bool,
}

impl RawHttpTransport for WebHttpTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        request_http(self, request, None, false)
    }
}

impl RawHttpTransport for WebHttp {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        let account = self.account.borrow().clone();
        request_http(&self.transport, request, account, self.abort_on_drop)
    }
}

impl RawStreamTransport for WebHttp {
    fn open_stream(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, ByteStream> {
        let account = self.account.borrow().clone();
        let transport = &self.transport;
        Box::pin(async move {
            let options = request_options(request)?;
            if let Some(id) = account {
                Reflect::set(&options, &"accountId".into(), &id.as_str().into())
                    .map_err(|_| bridge_error())?;
            }
            let body = WebChunks(
                transport
                    .open_stream(&options)
                    .map_err(|_| RemoteError::TransientNetwork)?,
            );
            let head = JsFuture::from(body.0.head())
                .await
                .map_err(|_| RemoteError::TransientNetwork)?;
            let (status, headers) = decode_head(&head)?;
            Ok(ByteStream::new(status, headers, Box::new(body)))
        })
    }
}

fn request_http<'a>(
    transport: &'a WebHttpTransport,
    request: RawHttpRequest,
    account_id: Option<String>,
    abort_on_drop: bool,
) -> RemoteFuture<'a, RawHttpResponse> {
    Box::pin(async move {
        let options = request_options(request)?;
        if let Some(id) = account_id {
            Reflect::set(&options, &"accountId".into(), &id.as_str().into())
                .map_err(|_| bridge_error())?;
        }
        let response = if abort_on_drop {
            let pending = CancelRequest(
                transport
                    .start_request(&options)
                    .map_err(|_| RemoteError::TransientNetwork)?,
            );
            JsFuture::from(pending.0.result()).await
        } else {
            let promise = transport
                .request(&options)
                .map_err(|_| RemoteError::TransientNetwork)?;
            JsFuture::from(promise).await
        }
        .map_err(|_| RemoteError::TransientNetwork)?;
        decode_response(response)
    })
}

fn request_options(request: RawHttpRequest) -> RemoteResult<Object> {
    let options = Object::new();
    let method = match request.method {
        ApiHttpMethod::Get => "GET",
        ApiHttpMethod::Head => "HEAD",
        ApiHttpMethod::Post => "POST",
        ApiHttpMethod::Delete => "DELETE",
        ApiHttpMethod::Options => "OPTIONS",
        ApiHttpMethod::Put => "PUT",
    };
    let credentials = match request.credentials_mode {
        CredentialsMode::Omit => "omit",
        CredentialsMode::SameOrigin => "same-origin",
    };
    let headers = Array::new();
    for (name, value) in request.headers {
        headers.push(&Array::of2(&name.into(), &value.into()));
    }
    for (key, value) in [
        ("url", request.url.into()),
        ("method", method.into()),
        ("credentials", credentials.into()),
        ("headers", headers.into()),
    ] {
        Reflect::set(&options, &key.into(), &value).map_err(|_| bridge_error())?;
    }
    if let Some(body) = request.body {
        Reflect::set(&options, &"body".into(), &Uint8Array::from(body.as_slice()))
            .map_err(|_| bridge_error())?;
    }
    Ok(options)
}

type Head = (u16, Vec<(String, String)>);

/// The status and the headers of a response. Fetch gives lowercase header names.
fn decode_head(response: &JsValue) -> RemoteResult<Head> {
    let get = |key: &str| Reflect::get(response, &key.into()).map_err(|_| bridge_error());
    let status = get("status")?
        .as_f64()
        .filter(|status| (100.0..=599.0).contains(status) && status.fract() == 0.0)
        .ok_or_else(bridge_error)? as u16;
    let headers = get("headers")?
        .dyn_into::<Array>()
        .map_err(|_| bridge_error())?
        .iter()
        .map(|entry| {
            let pair = entry.dyn_into::<Array>().map_err(|_| bridge_error())?;
            if pair.length() != 2 {
                return Err(bridge_error());
            }
            let name = pair.get(0).as_string().ok_or_else(bridge_error)?;
            let value = pair.get(1).as_string().ok_or_else(bridge_error)?;
            Ok((name, value))
        })
        .collect::<RemoteResult<_>>()?;
    Ok((status, headers))
}

fn decode_response(response: JsValue) -> RemoteResult<RawHttpResponse> {
    let (status, headers) = decode_head(&response)?;
    let body = Reflect::get(&response, &"body".into())
        .map_err(|_| bridge_error())?
        .dyn_into::<Uint8Array>()
        .map_err(|_| bridge_error())?
        .to_vec();
    Ok(RawHttpResponse {
        status,
        headers,
        body,
    })
}

fn bridge_error() -> RemoteError {
    RemoteError::Protocol("Invalid Web HTTP transport data".into())
}
