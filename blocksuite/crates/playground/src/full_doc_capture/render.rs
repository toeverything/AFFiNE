use std::{cell::Cell, collections::BTreeSet, io::Write, rc::Rc};

use blocksuite_playground_doc::read::PageSnapshot;
use image::RgbaImage;
use ui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, Hsla, Render, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
};

use super::{CaptureError, DocumentCapture};
use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{BlockFlow, FlowInput, FlowLayout, PagePaint, PageViewport, page_elements},
    edgeless::{self, EdgelessCamera, EdgelessCanvasState, EdgelessRenderInput, WorldRect},
    theme::FONT_SANS,
};

const MAX_PIXELS: u64 = 64_000_000;
const MIN_SCALE_FACTOR: f32 = 1.0;
const MAX_SCALE_FACTOR: f32 = 3.0;
const TILE_WIDTH: u32 = 1024;
const TILE_HEIGHT: u32 = 512;
const CANVAS_MARGIN: f32 = 24.0;

pub(super) enum Content {
    Page {
        layout: Rc<FlowLayout>,
        column_x: f32,
    },
    Canvas {
        state: Box<EdgelessCanvasState>,
        origin: (f32, f32),
        snapshot: std::sync::Arc<PageSnapshot>,
        /// The `(env_rev, preview_rev)` of the scene preparation. Every band renders with them.
        /// The preview revision is process-wide, and a change between bands would lay the notes
        /// out again in the capture window and change the pixels of later bands.
        revisions: (u64, u64),
        /// The UTC offset in minutes sampled during preparation. Every band renders with it.
        utc_offset_minutes: i32,
    },
}

struct CaptureView {
    view: Entity<PlaygroundView>,
    content: Content,
    tile: Rc<Cell<(f32, f32)>>,
    bg_override: Option<Rc<Cell<Hsla>>>,
}

impl Render for CaptureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        let mut palette = view.theme.palette();
        if let Some(bg) = &self.bg_override {
            palette.background = bg.get();
        }
        let viewport = window.viewport_size();
        let (x, y) = self.tile.get();
        let children: Vec<AnyElement> = match &mut self.content {
            Content::Page { layout, column_x } => page_elements(
                layout,
                Vec::new(),
                PageViewport {
                    column_x: *column_x - x,
                    height: viewport.height.into(),
                    scroll_y: y,
                },
                &PagePaint::default(),
            ),
            Content::Canvas {
                state,
                origin,
                snapshot,
                revisions,
                utc_offset_minutes,
            } => {
                state.camera.pan_x = origin.0 + x;
                state.camera.pan_y = origin.1 + y;
                let input = EdgelessRenderInput {
                    viewport_width: viewport.width.into(),
                    viewport_height: viewport.height.into(),
                    ..canvas_input(
                        view,
                        snapshot,
                        &palette,
                        *revisions,
                        *utc_offset_minutes,
                        window,
                    )
                };
                let prepared = edgeless::prepare_edgeless_scene(state, &input, window);
                vec![edgeless::render_edgeless_capture(
                    state, prepared, &input, window,
                )]
            }
        };
        let el = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(FONT_SANS)
            .text_color(palette.text_primary)
            .children(children);
        if self.bg_override.is_none() {
            el.bg(palette.background)
        } else {
            el
        }
    }
}

pub(crate) fn canvas_input<'a>(
    view: &'a PlaygroundView,
    snapshot: &'a PageSnapshot,
    palette: &'a crate::theme::Palette,
    (env_rev, preview_rev): (u64, u64),
    utc_offset_minutes: i32,
    window: &Window,
) -> EdgelessRenderInput<'a> {
    EdgelessRenderInput {
        snapshot,
        doc_rev: view.doc_rev,
        env_rev,
        preview_rev,
        preedit_nonce: 0,
        theme: view.theme,
        palette,
        page_titles: &view.page_titles,
        images: &view.images,
        pdf_previews: Some(&view.pdf_previews),
        audio_paints: view.audio.edgeless_paints(),
        doc_directory: Some(view.doc_directory()),
        viewport_width: 0.0,
        viewport_height: 0.0,
        direction: window.layout_direction(),
        locale: view.locale,
        form_factor: view.form_factor,
        utc_offset_minutes,
        utc_offset_at: None,
        editing_selection: None,
        local_collapsed: Some(&view.flow.local_collapsed),
        default_code_line_numbers: view.default_code_line_numbers,
    }
}

pub(crate) fn edgeless_item_bounds(
    state: &EdgelessCanvasState,
    item: &edgeless::SpatialItemInfo,
) -> WorldRect {
    let mut rect = edgeless::rotated_bounds(item.rect, item.rotate_deg);
    if item.kind == edgeless::SpatialItemKind::Frame
        && let Some(title) = item.title_pill_rect
    {
        rect = rect.union(title);
    }
    if item.kind == edgeless::SpatialItemKind::SurfaceBlock
        && let Some(layout) = state.cached_surface_block_layout(&item.id)
        && let Some(block) = layout.block(&item.id)
        && let Some(caption) = &block.body.caption_slot
        && let Some(shift) = edgeless::canvas_caption_shift(block, item.rect.h, item.scale)
    {
        let caption_local = caption.rect.translated(block.x, block.y + shift);
        let caption_world = WorldRect::new(
            item.rect.x + caption_local.x * item.scale,
            item.rect.y + caption_local.y * item.scale,
            caption_local.w * item.scale,
            caption_local.h * item.scale,
        );
        let (x, y) = caption_world.center();
        let (cx, cy) = item.rect.center();
        let (x, y) = edgeless::rotate_point_around(x, y, cx, cy, item.rotate_deg);
        rect = rect.union(edgeless::rotated_bounds(
            WorldRect::new(
                x - caption_world.w * 0.5,
                y - caption_world.h * 0.5,
                caption_world.w,
                caption_world.h,
            ),
            item.rotate_deg,
        ));
    }
    rect
}

pub(crate) fn check_capture_drag_guard(
    view_state: &PlaygroundView,
    cx: &App,
) -> Result<(), CaptureError> {
    if cx.has_active_drag()
        || (view_state.mode == PlaygroundMode::Edgeless
            && view_state
                .edgeless
                .authoring
                .gesture
                .as_ref()
                .is_some_and(|gesture| {
                    !matches!(
                        gesture,
                        edgeless::EdgelessGesture::Pan { .. }
                            | edgeless::EdgelessGesture::Marquee { .. }
                            | edgeless::EdgelessGesture::SelectLabelText { .. }
                    )
                }))
    {
        return Err(CaptureError::DragInProgress);
    }
    Ok(())
}

impl Content {
    fn prepare(
        view: &PlaygroundView,
        window: &Window,
        scale_factor: f32,
    ) -> Result<(Self, (u32, u32), f32), CaptureError> {
        let snapshot = view.snapshot.as_ref().ok_or(CaptureError::EmptyDocument)?;
        if snapshot.root.is_none() {
            return Err(CaptureError::EmptyDocument);
        }
        match view.mode {
            PlaygroundMode::Page => {
                let width = f32::from(view.canvas_rect(window).1.width).max(1.0);
                let geometry = view.current_page_geometry(width);
                let (now_ms, utc_offset_minutes) = view.local_calendar_clock();
                let offset_at = view.utc_offset_resolver();
                let mut flow = BlockFlow::new();
                flow.local_collapsed.clone_from(&view.flow.local_collapsed);
                flow.local_expanded.clone_from(&view.flow.local_expanded);
                flow.database_state.clone_from(&view.flow.database_state);
                flow.database_state.clock_ms = now_ms;
                flow.code_preview_blocks
                    .clone_from(&view.flow.code_preview_blocks);
                let layout = Rc::new(flow.layout(
                    &FlowInput {
                        typography: Some(view.editor_typography.clone()),
                        snapshot,
                        width: geometry.column_width,
                        theme: view.theme,
                        page_titles: &view.page_titles,
                        images: &view.images,
                        pdf_previews: Some(&view.pdf_previews),
                        doc_directory: Some(view.doc_directory()),
                        equation_draft: None,
                        env_rev: view.env_rev,
                        direction: window.layout_direction(),
                        locale: view.locale,
                        form_factor: view.form_factor,
                        default_code_line_numbers: view.default_code_line_numbers,
                        utc_offset_minutes,
                        utc_offset_at: Some(&offset_at),
                    },
                    window,
                ));
                let (dimensions, effective_scale) =
                    capture_dimensions_with_scale(width, layout.height.max(1.0), scale_factor)?;
                Ok((
                    Self::Page {
                        layout,
                        column_x: geometry.column_x,
                    },
                    dimensions,
                    effective_scale,
                ))
            }
            PlaygroundMode::Edgeless => {
                let mut state = Box::new(view.new_document_canvas());
                state.camera = EdgelessCamera {
                    pan_x: 0.0,
                    pan_y: 0.0,
                    zoom: 1.0,
                };
                state.camera_initialized = true;
                let palette = view.theme.palette();
                let revisions = view.preview_revisions();
                let utc_offset_minutes = view.local_calendar_clock().1;
                let input = canvas_input(
                    view,
                    snapshot,
                    &palette,
                    revisions,
                    utc_offset_minutes,
                    window,
                );
                edgeless::prepare_edgeless_scene(&mut state, &input, window);
                let mut visible = state.scene_world_bounds(snapshot);
                let mut ids = BTreeSet::new();
                for item in state.authoring.painted_items.iter() {
                    visible = visible.union(edgeless_item_bounds(&state, item));
                    ids.insert(item.id.clone());
                }
                if ids.is_empty() || visible.is_empty() {
                    return Err(CaptureError::EmptyCanvas);
                }
                let padded = visible.dilate(CANVAS_MARGIN);
                let origin = (padded.x.floor(), padded.y.floor());
                let (dimensions, effective_scale) = capture_dimensions_with_scale(
                    padded.right() - origin.0,
                    padded.bottom() - origin.1,
                    scale_factor,
                )?;
                state.capture_keep_ids = Some(ids);
                Ok((
                    Self::Canvas {
                        state,
                        origin,
                        snapshot: std::sync::Arc::clone(snapshot),
                        revisions,
                        utc_offset_minutes,
                    },
                    dimensions,
                    effective_scale,
                ))
            }
        }
    }
}

pub(super) fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor.clamp(MIN_SCALE_FACTOR, MAX_SCALE_FACTOR)
    } else {
        MIN_SCALE_FACTOR
    }
}

#[cfg(test)]
pub(super) fn capture_dimensions(width: f32, height: f32) -> Result<(u32, u32), CaptureError> {
    capture_dimensions_with_scale(width, height, 1.0).map(|(dimensions, _)| dimensions)
}

pub(super) fn capture_dimensions_with_scale(
    width: f32,
    height: f32,
    scale_factor: f32,
) -> Result<((u32, u32), f32), CaptureError> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(CaptureError::CaptureLimitExceeded);
    }
    let base_width = width.ceil();
    let base_height = height.ceil();
    if base_width > u32::MAX as f32 || base_height > u32::MAX as f32 {
        return Err(CaptureError::CaptureLimitExceeded);
    }
    let base_width = base_width as u32;
    let base_height = base_height as u32;
    if base_width == 0
        || base_height == 0
        || u64::from(base_width) * u64::from(base_height) > MAX_PIXELS
    {
        return Err(CaptureError::CaptureLimitExceeded);
    }

    let requested_scale = sanitize_scale_factor(scale_factor);
    if requested_scale == MIN_SCALE_FACTOR {
        return Ok(((base_width, base_height), MIN_SCALE_FACTOR));
    }

    let lw = f64::from(width);
    let lh = f64::from(height);
    let desired = f64::from(requested_scale);
    let raw_w = (lw * desired).ceil();
    let raw_h = (lh * desired).ceil();
    if raw_w <= f64::from(u32::MAX) && raw_h <= f64::from(u32::MAX) {
        let w = raw_w as u32;
        let h = raw_h as u32;
        if u64::from(w) * u64::from(h) <= MAX_PIXELS {
            return Ok(((w, h), requested_scale));
        }
    }

    // Scale down proportionally when the 1x logical area fits within 64 MP
    // but multiplying by `scale_factor` would exceed the raster budget.
    let max_scale = (MAX_PIXELS as f64 / (lw * lh)).sqrt().min(desired);
    let mut w = (lw * max_scale).floor() as u64;
    let mut h = (lh * max_scale).floor() as u64;
    if w < u64::from(base_width) || h < u64::from(base_height) {
        w = u64::from(base_width);
        h = u64::from(base_height);
    }
    while w * h > MAX_PIXELS {
        if w > u64::from(base_width) {
            w -= 1;
        } else if h > u64::from(base_height) {
            h -= 1;
        } else {
            return Err(CaptureError::CaptureLimitExceeded);
        }
    }
    let effective_scale = ((w as f64 / lw).min(h as f64 / lh)).clamp(1.0, desired) as f32;
    Ok(((w as u32, h as u32), effective_scale))
}

fn png_encode_error(error: png::EncodingError) -> CaptureError {
    CaptureError::Encode(image::ImageError::Encoding(
        image::error::EncodingError::new(
            image::error::ImageFormatHint::Exact(image::ImageFormat::Png),
            error,
        ),
    ))
}

pub(super) fn prepare_capture(
    view: &Entity<PlaygroundView>,
    source: &Window,
    scale_factor: f32,
    cx: &App,
) -> Result<(Content, (u32, u32), f32), CaptureError> {
    let view_state = view.read(cx);
    check_capture_drag_guard(view_state, cx)?;
    if view_state.has_unready_local_images(None) {
        return Err(CaptureError::ImagesStillLoading);
    }
    Content::prepare(view_state, source, scale_factor)
}

pub(super) fn render_bands(
    view: &Entity<PlaygroundView>,
    source: &Window,
    cx: &mut App,
    content: Content,
    (width, height): (u32, u32),
    effective_scale: f32,
    mut on_band: impl FnMut(u32, u32, &[u8]) -> Result<(), CaptureError>,
) -> Result<(), CaptureError> {
    let max_tile_width = ((TILE_WIDTH as f32) * effective_scale).round().max(1.0) as u32;
    let max_tile_height = ((TILE_HEIGHT as f32) * effective_scale).round().max(1.0) as u32;
    let tile_width = width.min(max_tile_width);
    let tile_height = height.min(max_tile_height);
    let window_width = tile_width as f32 / effective_scale;
    let window_height = tile_height as f32 / effective_scale;
    let direction = source.layout_direction();
    let tile_position = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
    let window = cx
        .open_window(
            WindowOptions {
                titlebar: None,
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(-6000.0), px(-6000.0)),
                    size(px(window_width.ceil()), px(window_height.ceil())),
                ))),
                ..Default::default()
            },
            |window, cx| {
                window.set_root_layout_direction(direction);
                cx.new(|_| CaptureView {
                    view: view.clone(),
                    content,
                    tile: tile_position.clone(),
                    bg_override: None,
                })
            },
        )
        .map_err(CaptureError::Render)?;
    cx.update_window(window.into(), |_, window, cx| {
        let result = (|| {
            let buffer = window.render_to_image().map_err(CaptureError::Render)?;
            let mut first_tile = Some(buffer);
            let row_bytes = width as usize * 4;
            let src_stride = tile_width as usize * 4;
            let mut band = Vec::new();
            if width > tile_width {
                let max_band_bytes = row_bytes * tile_height as usize;
                band.try_reserve_exact(max_band_bytes)
                    .map_err(|error| CaptureError::Render(error.into()))?;
                band.resize(max_band_bytes, 0);
            }
            for y in (0..height).step_by(tile_height as usize) {
                let band_height = tile_height.min(height - y);
                let band_len = band_height as usize * row_bytes;
                let y_logical = y as f32 / effective_scale;
                if width == tile_width {
                    let pixels = render_tile(
                        window,
                        cx,
                        &tile_position,
                        &mut first_tile,
                        (0.0, y_logical),
                        (window_width, window_height),
                        (tile_width, tile_height),
                    )?;
                    on_band(y, band_height, &pixels.as_raw()[..band_len])?;
                } else {
                    for x in (0..width).step_by(tile_width as usize) {
                        let x_logical = x as f32 / effective_scale;
                        let pixels = render_tile(
                            window,
                            cx,
                            &tile_position,
                            &mut first_tile,
                            (x_logical, y_logical),
                            (window_width, window_height),
                            (tile_width, tile_height),
                        )?;
                        let copy_bytes = tile_width.min(width - x) as usize * 4;
                        let dst_x = x as usize * 4;
                        let src = pixels.as_raw();
                        for row in 0..band_height as usize {
                            let src_start = row * src_stride;
                            let dst_start = row * row_bytes + dst_x;
                            band[dst_start..dst_start + copy_bytes]
                                .copy_from_slice(&src[src_start..src_start + copy_bytes]);
                        }
                    }
                    on_band(y, band_height, &band[..band_len])?;
                }
            }
            Ok(())
        })();
        window.remove_window();
        result
    })
    .map_err(CaptureError::Render)?
}

fn render_tile(
    window: &mut Window,
    cx: &mut App,
    tile_position: &Cell<(f32, f32)>,
    first_tile: &mut Option<RgbaImage>,
    tile_logical: (f32, f32),
    window_logical: (f32, f32),
    tile_pixels: (u32, u32),
) -> Result<RgbaImage, CaptureError> {
    let buffer = if let Some(first) = first_tile.take() {
        Ok(first)
    } else {
        tile_position.set(tile_logical);
        window.refresh();
        let clear = window.draw(cx);
        let image = window.render_to_image();
        clear.clear(cx);
        image
    }
    .map_err(CaptureError::Render)?;
    let viewport = window.viewport_size();
    let viewport_width = f32::from(viewport.width);
    let viewport_height = f32::from(viewport.height);
    let (window_width, window_height) = window_logical;
    let (tile_width, tile_height) = tile_pixels;
    if viewport_width + 0.01 < window_width || viewport_height + 0.01 < window_height {
        return Err(CaptureError::Render(anyhow::anyhow!(
            "The capture window is smaller than the tile."
        )));
    }
    let win_scale = window.scale_factor();
    let (read_width, read_height) = if win_scale.is_finite() && win_scale > 0.0 {
        (
            (window_width * win_scale)
                .round()
                .clamp(1.0, buffer.width() as f32) as u32,
            (window_height * win_scale)
                .round()
                .clamp(1.0, buffer.height() as f32) as u32,
        )
    } else {
        (
            (window_width * buffer.width() as f32 / viewport_width)
                .round()
                .clamp(1.0, buffer.width() as f32) as u32,
            (window_height * buffer.height() as f32 / viewport_height)
                .round()
                .clamp(1.0, buffer.height() as f32) as u32,
        )
    };
    if buffer.dimensions() == (tile_width, tile_height)
        && (read_width, read_height) == (tile_width, tile_height)
    {
        Ok(buffer)
    } else if (read_width, read_height) == (tile_width, tile_height) {
        Ok(image::imageops::crop_imm(&buffer, 0, 0, read_width, read_height).to_image())
    } else {
        let crop = image::imageops::crop_imm(&buffer, 0, 0, read_width, read_height);
        Ok(image::imageops::resize(
            &*crop,
            tile_width,
            tile_height,
            image::imageops::FilterType::Triangle,
        ))
    }
}

pub(super) fn capture_rgba(
    view: &Entity<PlaygroundView>,
    source: &Window,
    scale_factor: f32,
    cx: &mut App,
) -> Result<DocumentCapture, CaptureError> {
    let (content, (width, height), effective_scale) =
        prepare_capture(view, source, scale_factor, cx)?;
    let row_bytes = width as usize * 4;
    let byte_count = row_bytes * height as usize;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(byte_count)
        .map_err(|error| CaptureError::Render(error.into()))?;
    pixels.resize(byte_count, 0);
    render_bands(
        view,
        source,
        cx,
        content,
        (width, height),
        effective_scale,
        |y, _band_height, band| {
            let start = y as usize * row_bytes;
            pixels[start..start + band.len()].copy_from_slice(band);
            Ok(())
        },
    )?;
    let rgba = RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| CaptureError::Render(anyhow::anyhow!("Invalid document raster size.")))?;
    Ok(DocumentCapture { rgba })
}

pub(super) fn capture_png(
    view: &Entity<PlaygroundView>,
    source: &Window,
    scale_factor: f32,
    cx: &mut App,
) -> Result<Vec<u8>, CaptureError> {
    let (content, (width, height), effective_scale) =
        prepare_capture(view, source, scale_factor, cx)?;
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(png_encode_error)?;
        let mut stream = writer.stream_writer().map_err(png_encode_error)?;
        render_bands(
            view,
            source,
            cx,
            content,
            (width, height),
            effective_scale,
            |_y, _band_height, band| {
                stream
                    .write_all(band)
                    .map_err(|error| CaptureError::Encode(image::ImageError::IoError(error)))
            },
        )?;
        stream.finish().map_err(png_encode_error)?;
    }
    Ok(bytes)
}

#[cfg(all(
    not(target_family = "wasm"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_canvas_single_tile(
    view: &Entity<PlaygroundView>,
    source: &Window,
    cx: &mut App,
    state: Box<EdgelessCanvasState>,
    snapshot: std::sync::Arc<PageSnapshot>,
    revisions: (u64, u64),
    utc_offset_minutes: i32,
    window_logical: (f32, f32),
    target_pixels: (u32, u32),
    bg_hsla: Hsla,
    transparent_bg: bool,
    on_opaque_fallback: impl FnOnce(&mut [u8], &[u8]),
    on_transparent_native: impl FnOnce(&mut [u8]),
) -> Result<RgbaImage, CaptureError> {
    let origin = (state.camera.pan_x, state.camera.pan_y);
    let content = Content::Canvas {
        state,
        origin,
        snapshot,
        revisions,
        utc_offset_minutes,
    };
    let direction = source.layout_direction();
    let tile_position = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
    let bg_cell = Rc::new(Cell::new(bg_hsla));
    let bg_cell_view = bg_cell.clone();
    let window = cx
        .open_window(
            WindowOptions {
                titlebar: None,
                show: false,
                focus: false,
                window_background: if transparent_bg {
                    WindowBackgroundAppearance::Transparent
                } else {
                    WindowBackgroundAppearance::Opaque
                },
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(-6000.0), px(-6000.0)),
                    size(px(window_logical.0.ceil()), px(window_logical.1.ceil())),
                ))),
                ..Default::default()
            },
            |window, cx| {
                window.set_root_layout_direction(direction);
                cx.new(|_| CaptureView {
                    view: view.clone(),
                    content,
                    tile: tile_position.clone(),
                    bg_override: Some(bg_cell_view),
                })
            },
        )
        .map_err(CaptureError::Render)?;

    cx.update_window(window.into(), |_, window, cx| {
        let result = (|| {
            let first = window.render_to_image().map_err(|err| {
                if err
                    .to_string()
                    .contains("render_to_image not implemented for this platform")
                {
                    CaptureError::Unsupported
                } else {
                    CaptureError::Render(err)
                }
            })?;
            let mut first_tile = Some(first);
            let mut rgba = render_tile(
                window,
                cx,
                &tile_position,
                &mut first_tile,
                (0.0, 0.0),
                window_logical,
                target_pixels,
            )?;
            if transparent_bg {
                if rgba.as_raw().chunks_exact(4).all(|px| px[3] == 255) {
                    if bg_hsla != Hsla::transparent_black() {
                        bg_cell.set(ui::black());
                        rgba = render_tile(
                            window,
                            cx,
                            &tile_position,
                            &mut first_tile,
                            (0.0, 0.0),
                            window_logical,
                            target_pixels,
                        )?;
                    }
                    bg_cell.set(ui::white());
                    let white = render_tile(
                        window,
                        cx,
                        &tile_position,
                        &mut first_tile,
                        (0.0, 0.0),
                        window_logical,
                        target_pixels,
                    )?;
                    on_opaque_fallback(rgba.as_mut(), white.as_raw());
                } else {
                    on_transparent_native(rgba.as_mut());
                }
            }
            Ok(rgba)
        })();
        window.remove_window();
        result
    })
    .map_err(CaptureError::Render)?
}
