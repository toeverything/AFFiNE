use crate::{AssetSource, DevicePixels, IsZero, RenderImage, Result, SharedString, Size, size};
use image::{Frame, RgbaImage};
use std::{hash::Hash, sync::Arc};
#[cfg(not(target_family = "wasm"))]
pub use usvg::Error as SvgError;
#[cfg(target_family = "wasm")]
pub use web_svg::SvgError;

/// When rendering SVGs, we render them at twice the size to get a higher-quality result.
pub const SMOOTH_SVG_SCALE_FACTOR: f32 = 2.;

/// A rendered SVG image, or why the SVG could not be rendered.
type SvgImage = Result<Arc<RenderImage>, SvgError>;

#[derive(Clone, PartialEq, Hash, Eq)]
#[expect(missing_docs)]
pub struct RenderSvgParams {
    pub path: SharedString,
    pub size: Size<DevicePixels>,
}

#[derive(Clone)]
/// A struct holding everything necessary to render SVGs.
pub struct SvgRenderer {
    asset_source: Arc<dyn AssetSource>,
}

/// A parsed SVG document that can be rasterized at any scale.
///
/// Produced by [`SvgRenderer::parse_svg`] and rasterized by
/// [`SvgRenderer::render_parsed`]. Callers that need to rasterize the same SVG
/// at multiple scales should retain this value to avoid re-paying the parse cost.
#[cfg(not(target_family = "wasm"))]
pub struct ParsedSvg(usvg::Tree);

#[cfg(not(target_family = "wasm"))]
impl ParsedSvg {
    /// The intrinsic width and height of the SVG in CSS pixels.
    pub fn intrinsic_size(&self) -> Size<f32> {
        size(self.0.size().width(), self.0.size().height())
    }
}

/// A parsed SVG document that the browser draws at any scale: its whitespace-normalized
/// source from the `<svg>` tag on and its `viewBox`.
#[cfg(target_family = "wasm")]
pub struct ParsedSvg(String, [f64; 4]);

/// The size in which to rasterize the SVG.
#[derive(Clone, Copy)]
pub enum SvgSize {
    /// A width in device pixels. The SVG retains its aspect ratio.
    Size(Size<DevicePixels>),
    /// An exact width and height in device pixels.
    ExactSize(Size<DevicePixels>),
    /// A logical scaling factor to apply to the size provided by the SVG.
    ScaleFactor(f32),
}

impl From<f32> for SvgSize {
    fn from(scale_factor: f32) -> Self {
        Self::ScaleFactor(scale_factor)
    }
}

impl SvgRenderer {
    /// Creates a new SVG renderer with the provided asset source.
    pub fn new(asset_source: Arc<dyn AssetSource>) -> Self {
        Self { asset_source }
    }

    /// Parses SVG data into a [`ParsedSvg`] that can be rasterized at any scale.
    pub fn parse_svg(&self, bytes: &[u8]) -> Result<ParsedSvg, SvgError> {
        #[cfg(not(target_family = "wasm"))]
        return usvg::Tree::from_data(bytes, &usvg::Options::default()).map(ParsedSvg);
        #[cfg(target_family = "wasm")]
        web_svg::parse(bytes)
    }

    /// Rasterizes a previously parsed SVG into a BGRA image buffer, at twice a scale factor.
    pub fn render_parsed(&self, svg: &ParsedSvg, size: impl Into<SvgSize>) -> SvgImage {
        let (size, scale_factor) = match size.into() {
            SvgSize::ScaleFactor(scale) => (SvgSize::ScaleFactor(scale * 2.), 2.),
            size => (size, 1.),
        };
        let (size, pixels) = rasterize(svg, size)?;
        let buffer = RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels);
        let mut image = RenderImage::new([Frame::new(buffer.ok_or(SvgError::InvalidSize)?)]);
        image.scale_factor = scale_factor;
        Ok(Arc::new(image))
    }

    /// Renders the given bytes into an image buffer.
    pub fn render_single_frame(&self, bytes: &[u8], scale_factor: f32) -> SvgImage {
        self.render_parsed(&self.parse_svg(bytes)?, scale_factor)
    }

    pub(crate) fn render_alpha_mask(
        &self,
        params: &RenderSvgParams,
        bytes: Option<&[u8]>,
    ) -> Result<Option<(Size<DevicePixels>, Vec<u8>)>> {
        anyhow::ensure!(!params.size.is_zero(), "can't render at a zero size");
        let loaded = match bytes {
            Some(_) => None,
            None => self.asset_source.load(&params.path)?,
        };
        let Some(bytes) = bytes.or(loaded.as_deref()) else {
            return Ok(None);
        };
        let (size, pixels) = rasterize(&self.parse_svg(bytes)?, SvgSize::Size(params.size))?;
        let alpha = pixels.chunks_exact(4).map(|bgra| bgra[3]).collect();
        Ok(Some((size, alpha)))
    }
}

type Raster = (Size<DevicePixels>, Vec<u8>);

/// Rasterizes `svg` into straight-alpha BGRA pixels, at most 8192 pixels a side.
fn rasterize(svg: &ParsedSvg, target: SvgSize) -> Result<Raster, SvgError> {
    // Cap the size of the rendered pixmap to avoid texture allocation panics
    // Related issue: #56466
    const MAX_SIZE: f32 = 8192.0;

    #[cfg(not(target_family = "wasm"))]
    let Size {
        width: svg_width,
        height: svg_height,
    } = svg.intrinsic_size();
    #[cfg(target_family = "wasm")]
    let (svg_width, svg_height) = (svg.1[2] as f32, svg.1[3] as f32);
    let (mut width, mut height) = match target {
        SvgSize::Size(size) => {
            let scale = i32::from(size.width) as f32 / svg_width;
            (svg_width * scale, svg_height * scale)
        }
        SvgSize::ExactSize(size) => (i32::from(size.width) as f32, i32::from(size.height) as f32),
        SvgSize::ScaleFactor(scale) => (svg_width * scale, svg_height * scale),
    };
    if width > MAX_SIZE || height > MAX_SIZE {
        log::warn!("Attempted to render pixmap of {width} × {height} > MAX_SIZE ({MAX_SIZE})");
    }
    let scale = (MAX_SIZE / width).min(MAX_SIZE / height).min(1.0);
    (width, height) = (width * scale, height * scale);
    #[cfg(not(target_family = "wasm"))]
    let pixels = {
        use crate::swap_rgba_pa_to_bgra as swap;
        use resvg::tiny_skia::{Pixmap, Transform};
        let mut pixmap = Pixmap::new(width as u32, height as u32).ok_or(SvgError::InvalidSize)?;
        let transform = Transform::from_scale(width / svg_width, height / svg_height);
        resvg::render(&svg.0, transform, &mut pixmap.as_mut());
        let mut pixels = pixmap.take();
        pixels.chunks_exact_mut(4).for_each(swap);
        pixels
    };
    #[cfg(target_family = "wasm")]
    let pixels = web_svg::draw(svg, width, height)?;
    Ok((size((width as i32).into(), (height as i32).into()), pixels))
}

/// Draws the built-in SVGs on the Web with the browser's `Path2D`: each `<path>` with its
/// `fill` (inherited from the root `<svg>`), `fill-rule`, `fill-opacity`, `stroke`,
/// `stroke-width`, `stroke-linecap`, `stroke-linejoin`, and `stroke-opacity`, inside the
/// `<clipPath>` that a `<g clip-path>` names. Other elements draw nothing.
#[cfg(target_family = "wasm")]
mod web_svg {
    use super::ParsedSvg;
    use crate::web::image_decode::read_back;
    use web_sys::{CanvasWindingRule::*, Path2d};

    /// The SVG is not UTF-8, has no `viewBox`, or the browser cannot draw it.
    #[derive(Clone, Debug, thiserror::Error)]
    pub enum SvgError {
        /// The SVG cannot be drawn.
        #[error("the SVG cannot be drawn")]
        InvalidSize,
    }

    fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        tag[at..].split('"').next()
    }

    pub(super) fn parse(bytes: &[u8]) -> Result<ParsedSvg, SvgError> {
        let source = std::str::from_utf8(bytes).map_err(|_| SvgError::InvalidSize)?;
        let source = source.split_whitespace().collect::<Vec<_>>().join(" ");
        let source = source[source.find("<svg").ok_or(SvgError::InvalidSize)?..].to_owned();
        let view_box = attr(&source[..source.find('>').unwrap_or(0)], "viewBox");
        let view_box = view_box.unwrap_or_default().split(' ').map(str::parse);
        let view_box: Vec<f64> = view_box.collect::<Result<_, _>>().unwrap_or_default();
        let view_box = view_box.try_into().map_err(|_| SvgError::InvalidSize)?;
        Ok(ParsedSvg(source, view_box))
    }

    pub(super) fn draw(svg: &ParsedSvg, width: f32, height: f32) -> Result<Vec<u8>, SvgError> {
        let ParsedSvg(source, [x, y, w, h]) = svg;
        let root_fill = attr(&source[..source.find('>').unwrap_or(0)], "fill");
        let (mut clips, mut clip_id) = (std::collections::HashMap::new(), None);
        let pixels = read_back(width as u32, height as u32, |ctx| {
            ctx.scale(f64::from(width) / w, f64::from(height) / h)?;
            ctx.translate(-x, -y)?;
            for tag in source.split('<') {
                let get = |name| attr(tag, name).unwrap_or_default();
                let number = |name| get(name).parse().unwrap_or(1.);
                let path = Path2d::new_with_path_string(get("d"))?;
                let clip_ref = super::clip_path_id(get("clip-path"));
                let self_closing = super::is_self_closing_tag(tag);
                match tag.split([' ', '>']).next().unwrap_or_default() {
                    "clipPath" if !self_closing => clip_id = attr(tag, "id"),
                    "/clipPath" => clip_id = None,
                    "g" if !self_closing => {
                        ctx.save();
                        if let Some(clip) = clip_ref.and_then(|id| clips.get(&Some(id))) {
                            ctx.clip_with_path_2d(clip);
                        }
                    }
                    "/g" => ctx.restore(),
                    "path" if clip_id.is_some() => _ = clips.insert(clip_id, path),
                    "path" => {
                        let clip = clip_ref.and_then(|id| clips.get(&Some(id)));
                        if let Some(clip) = clip {
                            ctx.save();
                            ctx.clip_with_path_2d(clip);
                        }
                        let fill = attr(tag, "fill").or(root_fill).unwrap_or("#000");
                        let rule = [Nonzero, Evenodd][usize::from(get("fill-rule") == "evenodd")];
                        ctx.set_global_alpha(number("fill-opacity"));
                        ctx.set_fill_style_str(fill);
                        (fill != "none").then(|| ctx.fill_with_path_2d_and_winding(&path, rule));
                        ctx.set_global_alpha(number("stroke-opacity"));
                        let stroke = get("stroke");
                        ctx.set_stroke_style_str(stroke);
                        ctx.set_line_width(number("stroke-width"));
                        ctx.set_line_cap(attr(tag, "stroke-linecap").unwrap_or("butt"));
                        ctx.set_line_join(attr(tag, "stroke-linejoin").unwrap_or("miter"));
                        (!matches!(stroke, "" | "none")).then(|| ctx.stroke_with_path(&path));
                        if clip.is_some() {
                            ctx.restore();
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        pixels.map_err(|_| SvgError::InvalidSize)
    }
}

#[cfg(any(target_family = "wasm", test))]
fn clip_path_id(clip_path: &str) -> Option<&str> {
    let inner = clip_path
        .trim()
        .strip_prefix("url(")?
        .strip_suffix(')')?
        .trim();
    let inner = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner);
    let id = inner.strip_prefix('#')?;
    (!id.is_empty()).then_some(id)
}

#[cfg(any(target_family = "wasm", test))]
fn is_self_closing_tag(tag: &str) -> bool {
    tag.split('>')
        .next()
        .is_some_and(|head| head.trim_end().ends_with('/'))
}

#[cfg(test)]
mod web_svg_clip_tests {
    use super::{clip_path_id, is_self_closing_tag};

    #[test]
    fn clip_path_id_parses_url_fragments_and_rejects_empty() {
        assert_eq!(clip_path_id("url(#clip0)"), Some("clip0"));
        assert_eq!(clip_path_id(" url( #clip-1 ) "), Some("clip-1"));
        assert_eq!(clip_path_id(r##"url("#quoted")"##), Some("quoted"));
        assert_eq!(clip_path_id("url('#single')"), Some("single"));
        assert_eq!(clip_path_id("url(#)"), None);
        assert_eq!(clip_path_id("none"), None);
        assert_eq!(clip_path_id(""), None);
    }

    #[test]
    fn is_self_closing_tag_detects_empty_elements() {
        assert!(is_self_closing_tag(r##"<g clip-path="url(#c)"/>"##));
        assert!(is_self_closing_tag(r##"<g clip-path="url(#c)" />"##));
        assert!(is_self_closing_tag(r##"g clip-path="url(#c)"/>"##));
        assert!(is_self_closing_tag(r##"<clipPath id="c"/>"##));
        assert!(!is_self_closing_tag(r##"<g clip-path="url(#c)">"##));
        assert!(!is_self_closing_tag(r##"g clip-path="url(#c)">"##));
    }
}
