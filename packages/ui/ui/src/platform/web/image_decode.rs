//! Raster image decoding through the browser: `createImageBitmap` decodes the bytes and a
//! shared `OffscreenCanvas` reads the pixels back as BGRA.

use crate::RenderImage;
use anyhow::{Context as _, Result, anyhow};
use futures::{Future, channel::oneshot};
use image::{Frame, RgbaImage};
use std::{cell::OnceCell, sync::Arc};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobPropertyBag, ImageBitmap, ImageBitmapOptions, OffscreenCanvas,
    OffscreenCanvasRenderingContext2d as Context2d, PremultiplyAlpha,
};

thread_local! {
    static READBACK: OnceCell<Option<(OffscreenCanvas, Context2d)>> = const { OnceCell::new() };
}

/// Closes the bitmap on every path, so its pixels never outlive the decode.
struct ClosedOnDrop(ImageBitmap);

impl Drop for ClosedOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn readback_canvas() -> Option<(OffscreenCanvas, Context2d)> {
    let canvas = OffscreenCanvas::new(1, 1).ok()?;
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"willReadFrequently".into(), &JsValue::TRUE).ok()?;
    let ctx = canvas.get_context_with_context_options("2d", &options);
    Some((canvas, ctx.ok()??.dyn_into().ok()?))
}

/// Decode PNG, JPEG, WebP, GIF (first frame) or BMP `bytes` of type `mime` in the browser,
/// with the EXIF orientation applied, into a BGRA image.
pub async fn decode_web_image(bytes: &[u8], mime: &str) -> Result<Arc<RenderImage>> {
    let js = |error: JsValue| anyhow!("{error:?}");
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag).map_err(js)?;
    let options = ImageBitmapOptions::new();
    options.set_premultiply_alpha(PremultiplyAlpha::None);
    let promise = web_sys::window()
        .context("no window")?
        .create_image_bitmap_with_blob_and_image_bitmap_options(&blob, &options)
        .map_err(js)?;
    let bitmap = ClosedOnDrop(JsFuture::from(promise).await.map_err(js)?.unchecked_into());
    let (width, height) = (bitmap.0.width(), bitmap.0.height());
    let mut pixels = READBACK.with(|cell| {
        let readback = cell.get_or_init(readback_canvas);
        let (canvas, ctx) = readback.as_ref().context("no canvas")?;
        canvas.set_width(width);
        canvas.set_height(height);
        let data = ctx
            .draw_image_with_image_bitmap(&bitmap.0, 0.0, 0.0)
            .and_then(|()| ctx.get_image_data(0.0, 0.0, width.into(), height.into()));
        // A 1 × 1 canvas frees the backing store of a large image at once.
        canvas.set_width(1);
        canvas.set_height(1);
        anyhow::Ok(data.map_err(js)?.data().0)
    })?;
    pixels
        .chunks_exact_mut(4)
        .for_each(|pixel| pixel.swap(0, 2));
    let buffer = RgbaImage::from_raw(width, height, pixels).context("short pixel data")?;
    Ok(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

/// Start [`decode_web_image`] on the UI thread and return a future that any task can await.
pub fn decode_web_image_sendable(
    bytes: Vec<u8>,
    mime: &'static str,
) -> impl Future<Output = Result<Arc<RenderImage>>> + Send + 'static {
    let (tx, rx) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        tx.send(decode_web_image(&bytes, mime).await).ok();
    });
    async move { rx.await.map_err(|_| anyhow!("image decode was dropped"))? }
}
