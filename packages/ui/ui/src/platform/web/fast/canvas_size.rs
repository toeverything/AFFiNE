//! Canvas size from a `ResizeObserverEntry`, or from the page before the first entry.

/// Physical and logical canvas sizes for a resize observation.
///
/// Prefers the exact `devicePixelContentBoxSize` when it agrees with the CSS
/// content box scaled by `devicePixelRatio`. Firefox can report that size in
/// CSS pixels instead (e.g. under fractional display scaling), which would
/// shrink GPUI's logical bounds by `dpr` and enlarge the rendered content while
/// pointer events stay in CSS pixels, so clicks land up and to the left of what
/// is drawn. In that case, and when the property is missing (Safari), derive
/// the physical size from the CSS content box.
#[cfg(target_family = "wasm")]
pub(crate) fn observed_sizes(
    entry: &web_sys::ResizeObserverEntry,
    dpr: f64,
    has_device_pixel_support: bool,
    max_texture_dimension: u32,
) -> (u32, u32, f32, f32) {
    use wasm_bindgen::JsCast as _;

    let rect = entry.content_rect();
    let device_size = has_device_pixel_support.then(|| {
        let size: web_sys::ResizeObserverSize = entry
            .device_pixel_content_box_size()
            .get(0)
            .unchecked_into();
        (size.inline_size(), size.block_size())
    });
    let css_size = (rect.width(), rect.height());
    canvas_sizes(device_size, css_size, dpr, max_texture_dimension)
}

/// The logical size that the first `ResizeObserverEntry` of `canvas` will give, so that the
/// first frame lays the page out at its final width. A hidden canvas has a zero size.
#[cfg(target_family = "wasm")]
pub(crate) fn initial_size(
    canvas: &web_sys::HtmlCanvasElement,
    dpr: f64,
    has_device_pixel_support: bool,
    max_texture_dimension: u32,
) -> crate::Size<crate::Pixels> {
    let rect = canvas.get_bounding_client_rect();
    let css_size = (rect.width(), rect.height());
    let device_size = has_device_pixel_support.then(|| snapped_device_size(css_size, dpr));
    let (_, _, width, height) = canvas_sizes(device_size, css_size, dpr, max_texture_dimension);
    crate::size(crate::px(width), crate::px(height))
}

/// The CSS size in whole device pixels, as `devicePixelContentBoxSize` gives it.
fn snapped_device_size((width, height): (f64, f64), dpr: f64) -> (f64, f64) {
    ((width * dpr).round(), (height * dpr).round())
}

/// Limits the physical size to `max_texture_dimension`. The logical size of a limited canvas
/// comes from the limited physical size, so that `dpr` still maps the logical bounds exactly
/// onto the surface.
fn canvas_sizes(
    device_size: Option<(f64, f64)>,
    css_size: (f64, f64),
    dpr: f64,
    max_texture_dimension: u32,
) -> (u32, u32, f32, f32) {
    let expected = (css_size.0 * dpr, css_size.1 * dpr);
    let device_size = device_size.filter(|(width, height)| {
        (width - expected.0).abs() <= 1. && (height - expected.1).abs() <= 1.
    });
    let (width, height) = device_size.unwrap_or_else(|| snapped_device_size(css_size, dpr));
    let physical = (width as u32, height as u32);
    let limited = (
        physical.0.min(max_texture_dimension),
        physical.1.min(max_texture_dimension),
    );
    let (width, height) = if limited != physical {
        (f64::from(limited.0) / dpr, f64::from(limited.1) / dpr)
    } else if device_size.is_some() {
        (width / dpr, height / dpr)
    } else {
        css_size
    };
    (limited.0, limited.1, width as f32, height as f32)
}

#[cfg(test)]
mod tests {
    use super::{canvas_sizes, snapped_device_size};

    #[test]
    fn initial_sizes_match_the_first_observation() {
        const MAX: u32 = 8192;
        // CSS size, `devicePixelRatio`, `devicePixelContentBoxSize`, and the logical size.
        for (css, dpr, observed, logical) in [
            ((1280., 800.), 1., (1280., 800.), (1280., 800.)),
            ((1280., 800.), 2., (2560., 1600.), (1280., 800.)),
            ((1281., 803.), 1.25, (1601., 1004.), (1280.8, 803.2)),
            ((1283., 801.), 1.5, (1925., 1202.), (1283.3334, 801.3333)),
            ((5000., 800.), 2., (10000., 1600.), (4096., 800.)),
            ((0., 0.), 2., (0., 0.), (0., 0.)),
        ] {
            let first = canvas_sizes(Some(observed), css, dpr, MAX);
            let initial = canvas_sizes(Some(snapped_device_size(css, dpr)), css, dpr, MAX);
            assert_eq!(initial, first, "{css:?} at {dpr}");
            assert_eq!((first.2, first.3), logical, "{css:?} at {dpr}");
            // Without `devicePixelContentBoxSize`, both read the CSS size.
            let (width, height, ..) = canvas_sizes(None, css, dpr, MAX);
            assert_eq!((width, height), (first.0, first.1), "{css:?} at {dpr}");
        }
    }

    #[test]
    fn a_device_size_in_css_pixels_is_ignored() {
        assert_eq!(
            canvas_sizes(Some((1280., 800.)), (1280., 800.), 1.5, 8192),
            (1920, 1200, 1280., 800.)
        );
    }
}
