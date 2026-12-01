use std::sync::Arc;

use anyhow::{Result, ensure};
use ui::{BackgroundExecutor, RenderImage};

const THUMBNAIL_EDGE: u32 = 128;
const UPLOAD_EDGE: u32 = 4000;
// A lossless RGBA image of this size fits inside the upload byte limit, including PNG framing.
const UPLOAD_FALLBACK_EDGE: u32 = 1536;
const UPLOAD_BYTES: usize = 10 * 1024 * 1024;
pub(crate) const PICK_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_EDGE: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;

pub(crate) struct ProfileImageUpload {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub thumbnail: Arc<RenderImage>,
}

/// Decode a profile photo from bytes already obtained by its caller.
pub(crate) async fn decode_profile_image(
    bytes: Vec<u8>,
    executor: &BackgroundExecutor,
) -> Result<Arc<RenderImage>> {
    let mime = check_bytes(&bytes)?;
    #[cfg(not(target_family = "wasm"))]
    return executor
        .spawn(async move { native::thumbnail(&bytes, mime) })
        .await;
    #[cfg(target_family = "wasm")]
    {
        let _ = executor;
        let (thumbnail, _) = web_image(&bytes, mime, false).await?;
        ui::web::image_decode::decode_web_image(&thumbnail, "image/png").await
    }
}

pub(crate) async fn prepare_profile_image(
    bytes: Vec<u8>,
    executor: &BackgroundExecutor,
) -> Result<ProfileImageUpload> {
    let mime = check_bytes(&bytes)?;
    ensure!(mime != "image/webp", "This file type is not accepted.");
    #[cfg(not(target_family = "wasm"))]
    return executor
        .spawn(async move { native::prepare(bytes, mime) })
        .await;
    #[cfg(target_family = "wasm")]
    {
        let _ = executor;
        let (thumbnail, reduced) = web_image(&bytes, mime, true).await?;
        let thumbnail = ui::web::image_decode::decode_web_image(&thumbnail, "image/png").await?;
        let (bytes, mime) = reduced.map_or((bytes, mime), |reduced| (reduced, "image/png"));
        ensure!(bytes.len() <= UPLOAD_BYTES, "The image file is too large.");
        Ok(ProfileImageUpload {
            bytes,
            mime,
            thumbnail,
        })
    }
}

fn check_bytes(bytes: &[u8]) -> Result<&'static str> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= PICK_BYTES,
        "The image file is empty or too large."
    );
    let mime = affine_client::space_sync::sniff_blob_mime(bytes);
    let mime = match mime {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => mime,
        _ => {
            let svg_tag = "\x3csvg";
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
            let head = head.trim_start_matches('\u{feff}').trim_start();
            ensure!(
                head.starts_with(svg_tag) || (head.starts_with("<?xml") && head.contains(svg_tag)),
                "The file is not an image."
            );
            "image/svg+xml"
        }
    };
    if let Some((w, h)) = affine_store::blob::detect_image_dimensions(bytes) {
        ensure!(
            dimensions_allowed(w, h),
            "The image dimensions are too large."
        );
    }
    Ok(mime)
}

fn dimensions_allowed(w: u32, h: u32) -> bool {
    w != 0
        && h != 0
        && w <= MAX_IMAGE_EDGE
        && h <= MAX_IMAGE_EDGE
        && u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS
}

#[cfg(not(target_family = "wasm"))]
mod native {
    use std::io::Cursor;

    use image::{
        DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
        imageops::FilterType,
    };

    use super::*;

    fn raster(bytes: &[u8]) -> Result<DynamicImage> {
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_EDGE);
        limits.max_image_height = Some(MAX_IMAGE_EDGE);
        limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
        reader.limits(limits);
        let mut decoder = reader.into_decoder()?;
        let (w, h) = decoder.dimensions();
        ensure!(
            dimensions_allowed(w, h),
            "The image dimensions are too large."
        );
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    }

    fn png(image: &DynamicImage) -> Result<Vec<u8>> {
        let mut output = Cursor::new(Vec::new());
        image.write_to(&mut output, ImageFormat::Png)?;
        Ok(output.into_inner())
    }

    fn thumbnail_rgba(mut image: RgbaImage) -> Arc<RenderImage> {
        for pixel in image.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Arc::new(RenderImage::new([Frame::new(image)]))
    }

    fn draw_svg(
        renderer: &ui::SvgRenderer,
        svg: &ui::ParsedSvg,
        edge: f32,
        upscale: bool,
    ) -> Result<Arc<RenderImage>> {
        let size = svg.intrinsic_size();
        ensure!(
            dimensions_allowed(size.width.ceil() as u32, size.height.ceil() as u32),
            "The image dimensions are too large."
        );
        let scale = edge / size.width.max(size.height);
        let scale = if upscale { scale } else { scale.min(1.0) };
        let pixel_size = |length: f32| ui::DevicePixels((length * scale).round().max(1.0) as i32);
        let size = ui::size(pixel_size(size.width), pixel_size(size.height));
        Ok(renderer.render_parsed(svg, ui::SvgSize::ExactSize(size))?)
    }

    fn rgba_svg_image(image: &RenderImage) -> Result<DynamicImage> {
        let size = image.size(0);
        let mut pixels = RgbaImage::from_raw(
            size.width.0 as u32,
            size.height.0 as u32,
            image.as_bytes(0).unwrap_or_default().to_vec(),
        )
        .ok_or_else(|| anyhow::anyhow!("Cannot decode the image."))?;
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Ok(DynamicImage::ImageRgba8(pixels))
    }

    fn reduce_png(render: impl Fn(u32) -> Result<DynamicImage>) -> Result<Vec<u8>> {
        let mut bytes = png(&render(UPLOAD_EDGE)?)?;
        if bytes.len() > UPLOAD_BYTES {
            bytes = png(&render(UPLOAD_FALLBACK_EDGE)?)?;
        }
        ensure!(bytes.len() <= UPLOAD_BYTES, "The image file is too large.");
        Ok(bytes)
    }

    pub(super) fn thumbnail(bytes: &[u8], mime: &str) -> Result<Arc<RenderImage>> {
        if mime == "image/svg+xml" {
            let renderer = ui::SvgRenderer::new(Arc::new(()));
            let svg = renderer.parse_svg(bytes)?;
            return draw_svg(&renderer, &svg, THUMBNAIL_EDGE as f32, true);
        }
        let image = raster(bytes)?
            .resize(THUMBNAIL_EDGE, THUMBNAIL_EDGE, FilterType::Triangle)
            .into_rgba8();
        Ok(thumbnail_rgba(image))
    }

    pub(super) fn prepare(
        mut bytes: Vec<u8>,
        mut mime: &'static str,
    ) -> Result<ProfileImageUpload> {
        let thumbnail = if mime == "image/svg+xml" {
            let renderer = ui::SvgRenderer::new(Arc::new(()));
            let svg = renderer.parse_svg(&bytes)?;
            let image = draw_svg(&renderer, &svg, THUMBNAIL_EDGE as f32, true)?;
            let size = svg.intrinsic_size();
            if size.width.max(size.height) > UPLOAD_EDGE as f32 || bytes.len() > UPLOAD_BYTES {
                bytes = reduce_png(|edge| {
                    let reduced = draw_svg(&renderer, &svg, edge as f32, false)?;
                    rgba_svg_image(&reduced)
                })?;
                mime = "image/png";
            }
            image
        } else {
            let image = raster(&bytes)?;
            if image.width().max(image.height()) > UPLOAD_EDGE || bytes.len() > UPLOAD_BYTES {
                bytes = reduce_png(|edge| {
                    let edge = edge.min(image.width().max(image.height()));
                    Ok(image.resize(edge, edge, FilterType::Triangle))
                })?;
                mime = "image/png";
            }
            thumbnail_rgba(
                image
                    .resize(THUMBNAIL_EDGE, THUMBNAIL_EDGE, FilterType::Triangle)
                    .into_rgba8(),
            )
        };
        Ok(ProfileImageUpload {
            bytes,
            mime,
            thumbnail,
        })
    }
}

#[cfg(target_family = "wasm")]
async fn web_image(bytes: &[u8], mime: &str, upload: bool) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    #[wasm_bindgen::prelude::wasm_bindgen(module = "/src/cloud/profile-image.js")]
    extern "C" {
        fn profile_image(bytes: &[u8], mime: &str, limits: &[u32], upload: bool)
        -> js_sys::Promise;
    }
    let decoded = profile_image(
        bytes,
        mime,
        &[
            THUMBNAIL_EDGE,
            UPLOAD_EDGE,
            UPLOAD_FALLBACK_EDGE,
            UPLOAD_BYTES as u32,
            MAX_IMAGE_EDGE,
            MAX_IMAGE_PIXELS as u32,
        ],
        upload,
    )
    .await
    .map_err(|_| anyhow::anyhow!("Cannot decode the image."))?;
    let decoded = js_sys::Array::from(&decoded);
    let reduced = decoded.get(1);
    Ok((
        js_sys::Uint8Array::new(&decoded.get(0)).to_vec(),
        (!reduced.is_null()).then(|| js_sys::Uint8Array::new(&reduced).to_vec()),
    ))
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn workspace_avatar_svg_renders_at_the_longest_edge_and_png_keeps_color() {
        let bytes = b"\x3csvg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"6000\"><rect width=\"64\" height=\"6000\" fill=\"#1468cc\"/></svg>";
        let upload = native::prepare(bytes.to_vec(), "image/svg+xml").unwrap();
        assert_eq!(upload.mime, "image/png");
        assert_eq!(upload.thumbnail.size(0), ui::size(1.into(), 128.into()));
        let png = image::load_from_memory(&upload.bytes).unwrap().into_rgba8();
        assert_eq!(png.dimensions(), (43, 4000));
        assert_eq!(png.get_pixel(21, 2000).0, [20, 104, 204, 255]);
        assert!(upload.bytes.len() <= UPLOAD_BYTES);
    }
}
