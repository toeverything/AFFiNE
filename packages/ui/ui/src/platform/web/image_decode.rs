//! Image decoding through the browser: `createImageBitmap` decodes raster bytes, an `<img>`
//! decodes SVG bytes, and a shared `OffscreenCanvas` reads the pixels back as BGRA.

use crate::{RenderImage, gpui_util::defer};
use anyhow::{Context as _, Result, anyhow};
use futures::{Future, channel::oneshot};
use image::{Frame, RgbaImage};
use std::{cell::OnceCell, sync::Arc};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobPropertyBag, HtmlImageElement, ImageBitmap, ImageBitmapOptions, OffscreenCanvas,
    OffscreenCanvasRenderingContext2d as Context2d, PremultiplyAlpha, Url,
};

thread_local! {
    static READBACK: OnceCell<Option<(OffscreenCanvas, Context2d)>> = const { OnceCell::new() };
}

fn readback_canvas() -> Option<(OffscreenCanvas, Context2d)> {
    let canvas = OffscreenCanvas::new(1, 1).ok()?;
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"willReadFrequently".into(), &JsValue::TRUE).ok()?;
    let ctx = canvas.get_context_with_context_options("2d", &options);
    Some((canvas, ctx.ok()??.dyn_into().ok()?))
}

/// Draw on the shared canvas at `width` × `height` and read the pixels back as straight BGRA.
pub(crate) fn read_back(
    width: u32,
    height: u32,
    draw: impl FnOnce(&Context2d) -> Result<(), JsValue>,
) -> Result<Vec<u8>> {
    let mut pixels = READBACK.with(|cell| {
        let readback = cell.get_or_init(readback_canvas);
        let (canvas, ctx) = readback.as_ref().context("no canvas")?;
        canvas.set_width(width);
        canvas.set_height(height);
        let data =
            draw(ctx).and_then(|()| ctx.get_image_data(0.0, 0.0, width.into(), height.into()));
        // A 1 × 1 canvas frees the backing store of a large image at once.
        canvas.set_width(1);
        canvas.set_height(1);
        anyhow::Ok(data.map_err(|error| anyhow!("{error:?}"))?.data().0)
    })?;
    pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    Ok(pixels)
}

/// Decode PNG, JPEG, WebP, GIF (first frame), BMP or SVG `bytes` of type `mime` in the browser,
/// with the EXIF orientation applied, into a BGRA image.
pub async fn decode_web_image(bytes: &[u8], mime: &str) -> Result<Arc<RenderImage>> {
    let js = |error: JsValue| anyhow!("{error:?}");
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag).map_err(js)?;
    let window = web_sys::window().context("no window")?;
    let options = ImageBitmapOptions::new();
    options.set_premultiply_alpha(PremultiplyAlpha::None);
    let promise = if mime == "image/svg+xml" {
        // `createImageBitmap` refuses an SVG blob, so an `<img>` decodes it first.
        // The guards revoke the URL and close the bitmap on every path.
        let url = Url::create_object_url_with_blob(&blob).map_err(js)?;
        let _revoke = defer(|| _ = Url::revoke_object_url(&url));
        let image = HtmlImageElement::new().map_err(js)?;
        image.set_src(&url);
        JsFuture::from(image.decode()).await.map_err(js)?;
        window
            .create_image_bitmap_with_html_image_element_and_image_bitmap_options(&image, &options)
    } else {
        window.create_image_bitmap_with_blob_and_image_bitmap_options(&blob, &options)
    };
    let bitmap = JsFuture::from(promise.map_err(js)?).await.map_err(js)?;
    let bitmap = bitmap.unchecked_into::<ImageBitmap>();
    let _close = defer(|| bitmap.close());
    let (width, height) = (bitmap.width(), bitmap.height());
    let draw = |ctx: &Context2d| ctx.draw_image_with_image_bitmap(&bitmap, 0.0, 0.0);
    let pixels = read_back(width, height, draw)?;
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
