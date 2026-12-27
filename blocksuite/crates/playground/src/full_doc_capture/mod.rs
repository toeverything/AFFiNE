use image::RgbaImage;
#[cfg(not(target_family = "wasm"))]
use image::{ImageEncoder, codecs::png::PngEncoder};
use ui::{App, Entity, Window};

use crate::PlaygroundView;

#[cfg(not(target_family = "wasm"))]
mod render;
#[cfg(all(
    not(target_family = "wasm"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
pub(crate) use render::{
    canvas_input, check_capture_drag_guard, edgeless_item_bounds, render_canvas_single_tile,
};

#[derive(Debug)]
pub enum CaptureError {
    EmptyDocument,
    EmptyCanvas,
    CaptureLimitExceeded,
    Unsupported,
    DragInProgress,
    ImagesStillLoading,
    Render(anyhow::Error),
    Encode(image::ImageError),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyDocument => f.write_str("The document is empty."),
            Self::EmptyCanvas => f.write_str("The canvas is empty."),
            Self::CaptureLimitExceeded => f.write_str("Capture exceeds 64 million pixels."),
            Self::Unsupported => f.write_str("This host cannot render a document capture."),
            Self::DragInProgress => f.write_str("End the drag before you capture the document."),
            Self::ImagesStillLoading => f.write_str("Images are still loading."),
            Self::Render(error) => write!(f, "Cannot render the document. {error}"),
            Self::Encode(error) => write!(f, "Cannot encode the document. {error}"),
        }
    }
}

impl std::error::Error for CaptureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Render(error) => Some(error.as_ref()),
            Self::Encode(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PaperSize {
    A4,
    Letter,
}

/// A document raster captured from the document content.
#[derive(Debug)]
pub struct DocumentCapture {
    rgba: RgbaImage,
}

impl DocumentCapture {
    pub fn rgba(&self) -> &RgbaImage {
        &self.rgba
    }

    pub fn into_rgba(self) -> RgbaImage {
        self.rgba
    }

    /// The Web has no capture, so it has no PNG encoder.
    #[cfg(target_family = "wasm")]
    pub fn encode_png(&self) -> Result<Vec<u8>, CaptureError> {
        Err(CaptureError::Unsupported)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn encode_png(&self) -> Result<Vec<u8>, CaptureError> {
        encode_rgba_png(&self.rgba)
    }

    /// Borrow consecutive RGBA row bands for portrait pages. The last page can be shorter.
    pub fn page_bands(&self, paper: PaperSize) -> impl Iterator<Item = (u32, &[u8])> {
        let (width, height) = match paper {
            PaperSize::A4 => (210, 297),
            PaperSize::Letter => (17, 22),
        };
        let rows = (u64::from(self.rgba.width()) * height / width)
            .clamp(1, u64::from(self.rgba.height())) as usize;
        let stride = self.rgba.width() as usize * 4;
        self.rgba
            .as_raw()
            .chunks(rows * stride)
            .map(move |bytes| ((bytes.len() / stride) as u32, bytes))
    }
}

impl PlaygroundView {
    /// Capture committed content in the current mode at `1.0x` scale. Call outside a view update.
    pub fn capture_full_document_rgba(
        view: &Entity<Self>,
        source_window: &Window,
        cx: &mut App,
    ) -> Result<DocumentCapture, CaptureError> {
        Self::capture_full_document_rgba_with_scale(view, source_window, 1.0, cx)
    }

    /// Capture committed content in the current mode at `scale_factor` (clamped to `1.0..=3.0`
    /// and bounded by the 64 MP raster cap). Call outside a view update.
    pub fn capture_full_document_rgba_with_scale(
        view: &Entity<Self>,
        source_window: &Window,
        scale_factor: f32,
        cx: &mut App,
    ) -> Result<DocumentCapture, CaptureError> {
        #[cfg(not(target_family = "wasm"))]
        {
            render::capture_rgba(view, source_window, scale_factor, cx)
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = (view, source_window, scale_factor, cx);
            Err(CaptureError::Unsupported)
        }
    }

    /// Capture the current document as PNG at `1.0x` scale. Call outside a view update.
    pub fn capture_full_document_png(
        view: &Entity<Self>,
        source_window: &Window,
        cx: &mut App,
    ) -> Result<Vec<u8>, CaptureError> {
        Self::capture_full_document_png_with_scale(view, source_window, 1.0, cx)
    }

    /// Capture the current document as PNG at `scale_factor` (clamped to `1.0..=3.0` and
    /// bounded by the 64 MP raster cap). Call outside a view update.
    pub fn capture_full_document_png_with_scale(
        view: &Entity<Self>,
        source_window: &Window,
        scale_factor: f32,
        cx: &mut App,
    ) -> Result<Vec<u8>, CaptureError> {
        #[cfg(not(target_family = "wasm"))]
        {
            render::capture_png(view, source_window, scale_factor, cx)
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = (view, source_window, scale_factor, cx);
            Err(CaptureError::Unsupported)
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) fn encode_rgba_png(rgba: &RgbaImage) -> Result<Vec<u8>, CaptureError> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(CaptureError::Encode)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
