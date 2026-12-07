use std::{cell::Cell, collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::read::PageSnapshot;
use image::{GenericImage, RgbaImage};
use ui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, Render, Window, WindowBounds,
    WindowOptions, div, point, prelude::*, px, size,
};

use super::{CaptureError, DocumentCapture};
use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{BlockFlow, FlowInput, FlowLayout, PagePaint, PageViewport, page_elements},
    edgeless::{self, EdgelessCamera, EdgelessCanvasState, EdgelessRenderInput, WorldRect},
    theme::FONT_SANS,
};

const MAX_PIXELS: u64 = 64_000_000;
const TILE_WIDTH: u32 = 1024;
const TILE_HEIGHT: u32 = 512;
const CANVAS_MARGIN: f32 = 24.0;

enum Content {
    Page {
        layout: Rc<FlowLayout>,
        column_x: f32,
    },
    Canvas {
        state: Box<EdgelessCanvasState>,
        origin: (f32, f32),
        snapshot: Rc<PageSnapshot>,
    },
}

struct CaptureView {
    view: Entity<PlaygroundView>,
    content: Content,
    tile: Rc<Cell<(u32, u32)>>,
}

impl Render for CaptureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.read(cx);
        let palette = view.theme.palette();
        let viewport = window.viewport_size();
        let (x, y) = self.tile.get();
        let children: Vec<AnyElement> = match &mut self.content {
            Content::Page { layout, column_x } => page_elements(
                layout,
                Vec::new(),
                PageViewport {
                    column_x: *column_x - x as f32,
                    height: viewport.height.into(),
                    scroll_y: y as f32,
                },
                &PagePaint::default(),
            ),
            Content::Canvas {
                state,
                origin,
                snapshot,
            } => {
                state.camera.pan_x = origin.0 + x as f32;
                state.camera.pan_y = origin.1 + y as f32;
                let input = EdgelessRenderInput {
                    viewport_width: viewport.width.into(),
                    viewport_height: viewport.height.into(),
                    ..canvas_input(view, snapshot, &palette, window)
                };
                let prepared = edgeless::prepare_edgeless_scene(state, &input, window);
                vec![edgeless::render_edgeless_capture(
                    state, prepared, &input, window,
                )]
            }
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(FONT_SANS)
            .bg(palette.background)
            .text_color(palette.text_primary)
            .children(children)
    }
}

fn canvas_input<'a>(
    view: &'a PlaygroundView,
    snapshot: &'a PageSnapshot,
    palette: &'a crate::theme::Palette,
    window: &Window,
) -> EdgelessRenderInput<'a> {
    let (env_rev, preview_rev) = view.preview_revisions();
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
        doc_directory: Some(view.doc_directory()),
        viewport_width: 0.0,
        viewport_height: 0.0,
        direction: window.layout_direction(),
        form_factor: view.form_factor,
        utc_offset_minutes: view.local_calendar_clock().1,
        utc_offset_at: None,
        editing_selection: None,
        local_collapsed: Some(&view.flow.local_collapsed),
    }
}

impl Content {
    fn prepare(view: &PlaygroundView, window: &Window) -> Result<(Self, (u32, u32)), CaptureError> {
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
                flow.database_state.clone_from(&view.flow.database_state);
                flow.database_state.clock_ms = now_ms;
                flow.code_preview_blocks
                    .clone_from(&view.flow.code_preview_blocks);
                let layout = Rc::new(flow.layout(
                    &FlowInput {
                        typography: Some(view.editor_typography),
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
                        form_factor: view.form_factor,
                        utc_offset_minutes,
                        utc_offset_at: Some(&offset_at),
                    },
                    window,
                ));
                let dimensions = capture_dimensions(width, layout.height.max(1.0))?;
                Ok((
                    Self::Page {
                        layout,
                        column_x: geometry.column_x,
                    },
                    dimensions,
                ))
            }
            PlaygroundMode::Edgeless => {
                let mut state = Box::new(EdgelessCanvasState::new());
                state.camera = EdgelessCamera {
                    pan_x: 0.0,
                    pan_y: 0.0,
                    zoom: 1.0,
                };
                state.camera_initialized = true;
                let palette = view.theme.palette();
                let input = canvas_input(view, snapshot, &palette, window);
                edgeless::prepare_edgeless_scene(&mut state, &input, window);
                let mut visible = state.scene_world_bounds(snapshot);
                let mut ids = BTreeSet::new();
                for item in state.authoring.painted_items.iter() {
                    visible = visible.union(edgeless::rotated_bounds(item.rect, item.rotate_deg));
                    if let Some(title) = item.title_pill_rect {
                        visible = visible.union(title);
                    }
                    if item.kind == edgeless::SpatialItemKind::SurfaceBlock
                        && let Some(layout) = state.cached_surface_block_layout(&item.id)
                        && let Some(block) = layout.block(&item.id)
                        && let Some(caption) = &block.body.caption_slot
                        && let Some(shift) =
                            edgeless::canvas_caption_shift(block, item.rect.h, item.scale)
                    {
                        let rect = caption.rect.translated(block.x, block.y + shift);
                        let caption = WorldRect::new(
                            item.rect.x + rect.x * item.scale,
                            item.rect.y + rect.y * item.scale,
                            rect.w * item.scale,
                            rect.h * item.scale,
                        );
                        let (x, y) = caption.center();
                        let (cx, cy) = item.rect.center();
                        let (x, y) = edgeless::rotate_point_around(x, y, cx, cy, item.rotate_deg);
                        visible = visible.union(edgeless::rotated_bounds(
                            WorldRect::new(
                                x - caption.w * 0.5,
                                y - caption.h * 0.5,
                                caption.w,
                                caption.h,
                            ),
                            item.rotate_deg,
                        ));
                    }
                    ids.insert(item.id.clone());
                }
                if ids.is_empty() || visible.is_empty() {
                    return Err(CaptureError::EmptyCanvas);
                }
                let padded = visible.dilate(CANVAS_MARGIN);
                let origin = (padded.x.floor(), padded.y.floor());
                let dimensions =
                    capture_dimensions(padded.right() - origin.0, padded.bottom() - origin.1)?;
                state.capture_keep_ids = Some(ids);
                Ok((
                    Self::Canvas {
                        state,
                        origin,
                        snapshot: Rc::clone(snapshot),
                    },
                    dimensions,
                ))
            }
        }
    }
}

pub(super) fn capture_dimensions(width: f32, height: f32) -> Result<(u32, u32), CaptureError> {
    let width = width.ceil() as u32;
    let height = height.ceil() as u32;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(CaptureError::CaptureLimitExceeded);
    }
    Ok((width, height))
}

pub(super) fn capture(
    view: &Entity<PlaygroundView>,
    source: &Window,
    cx: &mut App,
) -> Result<DocumentCapture, CaptureError> {
    let view_state = view.read(cx);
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
    let (content, (width, height)) = Content::prepare(view_state, source)?;
    let tile_width = width.min(TILE_WIDTH);
    let tile_height = height.min(TILE_HEIGHT);
    let direction = source.layout_direction();
    let tile_position = Rc::new(Cell::new((0, 0)));
    let window = cx
        .open_window(
            WindowOptions {
                titlebar: None,
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(-6000.0), px(-6000.0)),
                    size(px(tile_width as f32), px(tile_height as f32)),
                ))),
                ..Default::default()
            },
            |window, cx| {
                window.set_root_layout_direction(direction);
                cx.new(|_| CaptureView {
                    view: view.clone(),
                    content,
                    tile: tile_position.clone(),
                })
            },
        )
        .map_err(CaptureError::Render)?;
    cx.update_window(window.into(), |_, window, cx| {
        let result = (|| {
            let buffer = window.render_to_image().map_err(CaptureError::Render)?;
            let mut first_tile = Some(buffer);
            let byte_count = width as usize * height as usize * 4;
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(byte_count)
                .map_err(|error| CaptureError::Render(error.into()))?;
            pixels.resize(byte_count, 0);
            let mut rgba = RgbaImage::from_raw(width, height, pixels).ok_or_else(|| {
                CaptureError::Render(anyhow::anyhow!("Invalid document raster size."))
            })?;
            for y in (0..height).step_by(tile_height as usize) {
                for x in (0..width).step_by(tile_width as usize) {
                    let buffer = if let Some(first) = first_tile.take() {
                        Ok(first)
                    } else {
                        tile_position.set((x, y));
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
                    if viewport_width < tile_width as f32 || viewport_height < tile_height as f32 {
                        return Err(CaptureError::Render(anyhow::anyhow!(
                            "The capture window is smaller than the tile."
                        )));
                    }
                    let read_width =
                        (tile_width as f32 * buffer.width() as f32 / viewport_width).round() as u32;
                    let read_height = (tile_height as f32 * buffer.height() as f32
                        / viewport_height)
                        .round() as u32;
                    let pixels = if buffer.dimensions() == (tile_width, tile_height) {
                        buffer
                    } else {
                        let crop =
                            image::imageops::crop_imm(&buffer, 0, 0, read_width, read_height);
                        image::imageops::resize(
                            &*crop,
                            tile_width,
                            tile_height,
                            image::imageops::FilterType::Triangle,
                        )
                    };
                    let tile = image::imageops::crop_imm(
                        &pixels,
                        0,
                        0,
                        tile_width.min(width - x),
                        tile_height.min(height - y),
                    );
                    rgba.copy_from(&*tile, x, y)
                        .map_err(|error| CaptureError::Render(error.into()))?;
                }
            }
            Ok(DocumentCapture { rgba })
        })();
        window.remove_window();
        result
    })
    .map_err(CaptureError::Render)?
}
