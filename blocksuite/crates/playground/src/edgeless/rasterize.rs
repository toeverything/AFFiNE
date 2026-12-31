//! Offscreen GPU rasterization of explicit Edgeless canvas elements.
//!
//! Supported on macOS desktop hosts and `test`/`harness` offscreen hosts via the single-source
//! offscreen capture pipeline in [`crate::full_doc_capture`]; other platforms return `Ok(None)`.

use std::collections::BTreeSet;

use ui::{App, Entity, Hsla, Rgba, Task, Window};

use super::{
    EdgelessCamera, EdgelessCanvasState, EdgelessRasterizeExclusions, WorldRect,
    copy_as_image::collect_capture_descendants, prepare_edgeless_scene,
};
use crate::{CaptureError, PlaygroundMode, PlaygroundView, full_doc_capture};

const MAX_EDGE_PX: u32 = 4096;
const MAX_PADDING_PX: u32 = 128;
const MAX_AREA_PX: u64 = 4_194_304;
const MAX_FIT_PASSES: usize = 24;
const FIT_BOUNDS_EPSILON: f32 = 1e-3;

#[derive(Clone, Copy, Debug, PartialEq)]
struct RasterGeometry {
    width_px: u32,
    height_px: u32,
    logical_w: f32,
    logical_h: f32,
    camera: EdgelessCamera,
}

fn compute_raster_geometry(
    bounds: WorldRect,
    max_edge_px: u32,
    padding_px: u32,
    window_scale: f32,
) -> Option<RasterGeometry> {
    if max_edge_px == 0
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || bounds.w <= 0.0
        || bounds.h <= 0.0
    {
        return None;
    }
    let max_edge = max_edge_px.min(MAX_EDGE_PX);
    let mut eff_pad = padding_px
        .min(MAX_PADDING_PX)
        .min(max_edge.saturating_sub(1) / 2);
    let win_scale = if window_scale.is_finite() && window_scale > 0.0 {
        window_scale
    } else {
        1.0
    };
    let bw = f64::from(bounds.w.max(1.0));
    let bh = f64::from(bounds.h.max(1.0));
    let avail = f64::from((max_edge - 2 * eff_pad).max(1));
    let mut px_per_world = f64::from(win_scale).min(avail / bw).min(avail / bh);

    let mut w =
        ((bw * px_per_world).ceil() as u64 + 2 * u64::from(eff_pad)).clamp(1, u64::from(max_edge));
    let mut h =
        ((bh * px_per_world).ceil() as u64 + 2 * u64::from(eff_pad)).clamp(1, u64::from(max_edge));

    if w * h > MAX_AREA_PX {
        let area_scale = (MAX_AREA_PX as f64 / (w as f64 * h as f64)).sqrt();
        px_per_world *= area_scale;
        eff_pad = (f64::from(eff_pad) * area_scale).floor() as u32;
        w = ((bw * px_per_world).ceil() as u64 + 2 * u64::from(eff_pad))
            .clamp(1, u64::from(max_edge));
        h = ((bh * px_per_world).ceil() as u64 + 2 * u64::from(eff_pad))
            .clamp(1, u64::from(max_edge));
        while w * h > MAX_AREA_PX {
            if w >= h && w > 1 {
                w -= 1;
            } else if h > 1 {
                h -= 1;
            } else {
                break;
            }
        }
    }

    let final_pad = u64::from(eff_pad)
        .min(w.saturating_sub(1) / 2)
        .min(h.saturating_sub(1) / 2);
    let avail_w = (w - 2 * final_pad).max(1) as f64;
    let avail_h = (h - 2 * final_pad).max(1) as f64;
    px_per_world = px_per_world.min(avail_w / bw).min(avail_h / bh);

    let width_px = w as u32;
    let height_px = h as u32;
    let logical_w = (width_px as f32 / win_scale).max(1.0);
    let logical_h = (height_px as f32 / win_scale).max(1.0);
    let mut zoom = (px_per_world / f64::from(win_scale)) as f32;
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let max_fit_zoom = (f64::from(logical_w) / f64::from(bounds.w))
        .min(f64::from(logical_h) / f64::from(bounds.h));
    if f64::from(zoom) > max_fit_zoom {
        zoom = (max_fit_zoom as f32).next_down();
        if !zoom.is_finite() || zoom <= 0.0 {
            return None;
        }
    }
    let pad_world_x = (logical_w / zoom - bounds.w) * 0.5;
    let pad_world_y = (logical_h / zoom - bounds.h) * 0.5;
    Some(RasterGeometry {
        width_px,
        height_px,
        logical_w,
        logical_h,
        camera: EdgelessCamera {
            pan_x: bounds.x - pad_world_x,
            pan_y: bounds.y - pad_world_y,
            zoom,
        },
    })
}

fn geometry_for_fixed_zoom(
    bounds: WorldRect,
    zoom: f32,
    max_edge_px: u32,
    padding_px: u32,
    window_scale: f32,
) -> Option<RasterGeometry> {
    if max_edge_px == 0
        || !zoom.is_finite()
        || zoom <= 0.0
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || bounds.w <= 0.0
        || bounds.h <= 0.0
    {
        return None;
    }
    let max_edge = max_edge_px.min(MAX_EDGE_PX);
    let eff_pad = padding_px
        .min(MAX_PADDING_PX)
        .min(max_edge.saturating_sub(1) / 2);
    let win_scale = if window_scale.is_finite() && window_scale > 0.0 {
        window_scale
    } else {
        1.0
    };
    let bw = f64::from(bounds.w.max(1.0));
    let bh = f64::from(bounds.h.max(1.0));
    let px_per_world = f64::from(zoom) * f64::from(win_scale);
    let base_w = (bw * px_per_world).ceil() as u64;
    let base_h = (bh * px_per_world).ceil() as u64;
    if base_w == 0
        || base_h == 0
        || base_w > u64::from(max_edge)
        || base_h > u64::from(max_edge)
        || base_w * base_h > MAX_AREA_PX
    {
        return None;
    }
    let mut w = base_w + 2 * u64::from(eff_pad);
    let mut h = base_h + 2 * u64::from(eff_pad);
    if w > u64::from(max_edge) || h > u64::from(max_edge) || w * h > MAX_AREA_PX {
        w = base_w;
        h = base_h;
    }
    let width_px = w as u32;
    let height_px = h as u32;
    let logical_w = (width_px as f32 / win_scale).max(1.0);
    let logical_h = (height_px as f32 / win_scale).max(1.0);
    let pad_world_x = (logical_w / zoom - bounds.w) * 0.5;
    let pad_world_y = (logical_h / zoom - bounds.h) * 0.5;
    Some(RasterGeometry {
        width_px,
        height_px,
        logical_w,
        logical_h,
        camera: EdgelessCamera {
            pan_x: bounds.x - pad_world_x,
            pan_y: bounds.y - pad_world_y,
            zoom,
        },
    })
}

fn bounds_fit_geometry(bounds: WorldRect, geom: RasterGeometry) -> bool {
    let vis_w = geom.logical_w / geom.camera.zoom;
    let vis_h = geom.logical_h / geom.camera.zoom;
    bounds.x >= geom.camera.pan_x - FIT_BOUNDS_EPSILON
        && bounds.y >= geom.camera.pan_y - FIT_BOUNDS_EPSILON
        && bounds.right() <= geom.camera.pan_x + vis_w + FIT_BOUNDS_EPSILON
        && bounds.bottom() <= geom.camera.pan_y + vis_h + FIT_BOUNDS_EPSILON
}

fn fit_raster_geometry(
    state: &mut EdgelessCanvasState,
    input: &super::EdgelessRenderInput<'_>,
    keep_ids: &BTreeSet<String>,
    max_edge_px: u32,
    padding_px: u32,
    win_scale: f32,
    source_window: &Window,
) -> Option<RasterGeometry> {
    fit_raster_geometry_counted(
        state,
        input,
        keep_ids,
        max_edge_px,
        padding_px,
        win_scale,
        source_window,
    )
    .map(|(geom, _)| geom)
}

fn fit_raster_geometry_counted(
    state: &mut EdgelessCanvasState,
    input: &super::EdgelessRenderInput<'_>,
    keep_ids: &BTreeSet<String>,
    max_edge_px: u32,
    padding_px: u32,
    win_scale: f32,
    source_window: &Window,
) -> Option<(RasterGeometry, usize)> {
    let mut fitted: Option<RasterGeometry> = None;
    let mut best_feasible: Option<RasterGeometry> = None;
    let mut passes = 0usize;

    for _ in 0..MAX_FIT_PASSES {
        passes += 1;
        let current_zoom = state.camera.zoom;
        prepare_edgeless_scene(state, input, source_window);
        let bounds = kept_world_bounds(state, keep_ids)?;

        if let Some(feasible) =
            geometry_for_fixed_zoom(bounds, current_zoom, max_edge_px, padding_px, win_scale)
            && bounds_fit_geometry(bounds, feasible)
            && best_feasible.is_none_or(|best| feasible.camera.zoom >= best.camera.zoom)
        {
            best_feasible = Some(feasible);
        }

        let next = compute_raster_geometry(bounds, max_edge_px, padding_px, win_scale)?;

        // Frame title pills hide discontinuously when `22 / zoom >= frame.h`. If `bounds` shrank
        // and `next` tries to zoom back in, lock the verified conservative zoom instead of
        // oscillating across the visibility threshold.
        if fitted.is_some() && next.camera.zoom > current_zoom + 1e-4 {
            if let Some(safe) = best_feasible {
                fitted = Some(safe);
                state.camera = safe.camera;
                break;
            }
        }

        // `bounds` was just prepared at `prev.camera`, so `prev` is a verified fixed point once
        // `bounds` fits inside `prev` and the next step agrees within pixel/zoom tolerance.
        if let Some(prev) = fitted
            && bounds_fit_geometry(bounds, prev)
            && prev.width_px == next.width_px
            && prev.height_px == next.height_px
            && (prev.camera.zoom - next.camera.zoom).abs() < 1e-4
            && ((prev.camera.pan_x - next.camera.pan_x) * next.camera.zoom).abs() < 0.25
            && ((prev.camera.pan_y - next.camera.pan_y) * next.camera.zoom).abs() < 0.25
        {
            return Some((prev, passes));
        }

        state.camera = next.camera;
        fitted = Some(next);
    }

    let mut geom = fitted?;

    // Mandatory final verification pass at the exact camera sent to rendering: never update
    // `geom.camera` without re-running `prepare_edgeless_scene` and verifying zero clipping.
    for _ in 0..12 {
        passes += 1;
        state.camera = geom.camera;
        prepare_edgeless_scene(state, input, source_window);
        let final_bounds = kept_world_bounds(state, keep_ids)?;
        if bounds_fit_geometry(final_bounds, geom) {
            return Some((geom, passes));
        }
        if let Some(fixed) = geometry_for_fixed_zoom(
            final_bounds,
            geom.camera.zoom,
            max_edge_px,
            padding_px,
            win_scale,
        ) && bounds_fit_geometry(final_bounds, fixed)
        {
            geom = fixed;
            continue;
        }
        let next = compute_raster_geometry(final_bounds, max_edge_px, padding_px, win_scale)?;
        if next.camera.zoom > geom.camera.zoom + 1e-4 {
            if let Some(safe) = best_feasible {
                geom = safe;
                continue;
            }
            break;
        }
        geom = next;
    }

    passes += 1;
    state.camera = geom.camera;
    prepare_edgeless_scene(state, input, source_window);
    if let Some(final_bounds) = kept_world_bounds(state, keep_ids) {
        if bounds_fit_geometry(final_bounds, geom) {
            return Some((geom, passes));
        }
        if let Some(safe) = best_feasible {
            passes += 1;
            state.camera = safe.camera;
            prepare_edgeless_scene(state, input, source_window);
            if let Some(safe_bounds) = kept_world_bounds(state, keep_ids)
                && bounds_fit_geometry(safe_bounds, safe)
            {
                return Some((safe, passes));
            }
        }
    }
    None
}

fn unpremultiply_rgba(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let alpha = u32::from(a);
            let half = alpha / 2;
            px[0] = ((u32::from(px[0]) * 255 + half) / alpha).min(255) as u8;
            px[1] = ((u32::from(px[1]) * 255 + half) / alpha).min(255) as u8;
            px[2] = ((u32::from(px[2]) * 255 + half) / alpha).min(255) as u8;
        }
    }
}

/// Recovers straight-alpha RGBA when an offscreen renderer ignores
/// `WindowBackgroundAppearance::Transparent` and clears to opaque black.
///
/// For any premultiplied foreground `(F, a)` composited over black (`B = F`) and white
/// (`W = F + (1 - a)`), `1 - a = W - B` holds per channel. When a semi-transparent
/// `background` is requested, the recovered foreground is composited over it before
/// converting to straight alpha.
fn recover_dual_bg_straight_alpha(black: &mut [u8], white: &[u8], background: Option<[u8; 4]>) {
    let bg = background.unwrap_or([0, 0, 0, 0]);
    let bg_a = u32::from(bg[3]);
    for (b, w) in black.chunks_exact_mut(4).zip(white.chunks_exact(4)) {
        let dr = (i32::from(w[0]) - i32::from(b[0])).clamp(0, 255);
        let dg = (i32::from(w[1]) - i32::from(b[1])).clamp(0, 255);
        let db = (i32::from(w[2]) - i32::from(b[2])).clamp(0, 255);
        let fg_a = (255 - (dr + dg + db + 1) / 3).clamp(0, 255) as u32;
        if bg_a == 0 {
            if fg_a == 0 {
                b[0] = 0;
                b[1] = 0;
                b[2] = 0;
                b[3] = 0;
            } else {
                let half = fg_a / 2;
                b[0] = ((u32::from(b[0]) * 255 + half) / fg_a).min(255) as u8;
                b[1] = ((u32::from(b[1]) * 255 + half) / fg_a).min(255) as u8;
                b[2] = ((u32::from(b[2]) * 255 + half) / fg_a).min(255) as u8;
                b[3] = fg_a as u8;
            }
        } else {
            let inv_fg = 255 - fg_a;
            let out_a = ((fg_a * 255 + bg_a * inv_fg + 127) / 255).clamp(1, 255);
            for ch in 0..3 {
                let bg_premul = (u32::from(bg[ch]) * bg_a + 127) / 255;
                let out_premul = u32::from(b[ch]) + (bg_premul * inv_fg + 127) / 255;
                b[ch] = ((out_premul * 255 + out_a / 2) / out_a).min(255) as u8;
            }
            b[3] = out_a as u8;
        }
    }
}

fn kept_world_bounds(
    state: &EdgelessCanvasState,
    keep_ids: &BTreeSet<String>,
) -> Option<WorldRect> {
    let mut combined: Option<WorldRect> = None;
    for item in state.authoring.painted_items.iter() {
        if !keep_ids.contains(&item.id) {
            continue;
        }
        let rect = full_doc_capture::edgeless_item_bounds(state, item);
        combined = Some(combined.map_or(rect, |acc| acc.union(rect)));
    }
    combined.filter(|r| !r.is_empty())
}

fn resolve_rasterize_targets(
    view_state: &PlaygroundView,
    element_ids: &[String],
    exclusions: &EdgelessRasterizeExclusions,
    cx: &App,
) -> Result<
    Option<(
        std::sync::Arc<blocksuite_playground_doc::read::PageSnapshot>,
        BTreeSet<String>,
    )>,
    CaptureError,
> {
    if view_state.page_id.is_none() || view_state.mode != PlaygroundMode::Edgeless {
        return Ok(None);
    }
    full_doc_capture::check_capture_drag_guard(view_state, cx)?;
    let Some(snapshot) = view_state.snapshot.clone() else {
        return Ok(None);
    };
    if snapshot.root.is_none() {
        return Ok(None);
    }
    let requested: BTreeSet<String> = element_ids
        .iter()
        .filter(|id| !id.is_empty())
        .cloned()
        .collect();
    let (_, mut keep_ids) = collect_capture_descendants(&snapshot, &requested, false);
    if !exclusions.is_empty() {
        keep_ids.retain(|id| {
            if matches!(
                super::find_surface_element(&snapshot, id),
                Some((_, el))
                    if matches!(
                        el.kind,
                        blocksuite_playground_doc::read::SurfaceElementKind::Group { .. }
                    )
            ) {
                return false;
            }
            if exclusions.exclude_ids.contains(id) {
                return false;
            }
            if !exclusions.exclude_flavours.is_empty()
                && let Some(node) = super::find_block(&snapshot, id)
                && exclusions.exclude_flavours.contains(&node.flavour)
            {
                return false;
            }
            true
        });
    }
    if keep_ids.is_empty() {
        return Ok(None);
    }
    Ok(Some((snapshot, keep_ids)))
}

impl PlaygroundView {
    /// Rasterize the explicit Edgeless `element_ids` offscreen into PNG bytes and pixel
    /// dimensions `(png_bytes, width_px, height_px)` without mutating the source view's camera,
    /// selection, inline edit state, or clipboard.
    ///
    /// Supported on macOS desktop hosts and `test`/`harness` offscreen hosts; returns `Ok(None)`
    /// on unsupported hosts, outside Edgeless mode, when no requested element matches, or when
    /// `max_edge_px == 0`. When any selected local image is not decoded yet, awaits its
    /// deterministic decode completion notification before re-validating and rendering. Returns
    /// `Err(CaptureError::DragInProgress)` during active drags,
    /// `Err(CaptureError::ImagesStillLoading)` if selected local images remain unready after
    /// decoding settles, and `Err(CaptureError::Render | Encode)` on capture/encoding failures.
    pub fn rasterize_edgeless_elements(
        view: &Entity<Self>,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        source_window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>> {
        Self::rasterize_edgeless_elements_with_exclusions(
            view,
            element_ids,
            max_edge_px,
            padding_px,
            background,
            EdgelessRasterizeExclusions::default(),
            source_window,
            cx,
        )
    }

    /// Offscreen Edgeless rasterizer with neutral [`EdgelessRasterizeExclusions`] applied after
    /// descendant expansion on both initial and post-decode passes.
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_edgeless_elements_with_exclusions(
        view: &Entity<Self>,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        exclusions: EdgelessRasterizeExclusions,
        source_window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>> {
        let expected_page_id = view.read(cx).page_id.clone();
        let weak_view = view.downgrade();
        Self::rasterize_edgeless_elements_with_guard_and_exclusions(
            view,
            element_ids,
            max_edge_px,
            padding_px,
            background,
            exclusions,
            move |_, cx| {
                let Some(view) = weak_view.upgrade() else {
                    return Ok(None);
                };
                if view.read(cx).page_id != expected_page_id {
                    return Ok(None);
                }
                Ok(Some(view))
            },
            std::convert::identity,
            source_window,
            cx,
        )
    }

    /// Single-path offscreen rasterizer with a caller-supplied `post_wait_guard` that re-validates
    /// host access on the foreground thread after any selected local image decode completes.
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_edgeless_elements_with_guard<E, F>(
        view: &Entity<Self>,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        post_wait_guard: F,
        map_capture_err: fn(CaptureError) -> E,
        source_window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<(Vec<u8>, u32, u32)>, E>>
    where
        E: Send + 'static,
        F: FnOnce(&mut Window, &mut App) -> Result<Option<Entity<Self>>, E> + 'static,
    {
        Self::rasterize_edgeless_elements_with_guard_and_exclusions(
            view,
            element_ids,
            max_edge_px,
            padding_px,
            background,
            EdgelessRasterizeExclusions::default(),
            post_wait_guard,
            map_capture_err,
            source_window,
            cx,
        )
    }

    /// Single-path offscreen rasterizer with both a caller-supplied `post_wait_guard` and
    /// neutral [`EdgelessRasterizeExclusions`] applied to pass 1 and post-decode pass 2.
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize_edgeless_elements_with_guard_and_exclusions<E, F>(
        view: &Entity<Self>,
        element_ids: &[String],
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        exclusions: EdgelessRasterizeExclusions,
        post_wait_guard: F,
        map_capture_err: fn(CaptureError) -> E,
        source_window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<(Vec<u8>, u32, u32)>, E>>
    where
        E: Send + 'static,
        F: FnOnce(&mut Window, &mut App) -> Result<Option<Entity<Self>>, E> + 'static,
    {
        if element_ids.is_empty() || max_edge_px == 0 {
            return Task::ready(Ok(None));
        }

        let (snapshot, keep_ids) =
            match resolve_rasterize_targets(view.read(cx), element_ids, &exclusions, cx) {
                Ok(Some(pair)) => pair,
                Ok(None) => return Task::ready(Ok(None)),
                Err(err) => return Task::ready(Err(map_capture_err(err))),
            };

        if !view.read(cx).has_unready_local_images(Some(&keep_ids)) {
            return Self::rasterize_resolved_targets(
                view,
                snapshot,
                keep_ids,
                max_edge_px,
                padding_px,
                background,
                map_capture_err,
                source_window,
                cx,
            );
        }

        let (_, waiter) = view.update(cx, |v, _| {
            v.prepare_local_images_for_capture(Some(&keep_ids))
        });
        let ids_owned = element_ids.to_vec();
        source_window.spawn(cx, async move |cx| {
            if let Some(waiter) = waiter {
                let _ = waiter.await;
            }
            let render_task = cx
                .update(|window, cx| {
                    let Some(view) = post_wait_guard(window, cx)? else {
                        return Ok(None);
                    };
                    let (snapshot, keep_ids) =
                        match resolve_rasterize_targets(view.read(cx), &ids_owned, &exclusions, cx)
                        {
                            Ok(Some(pair)) => pair,
                            Ok(None) => return Ok(None),
                            Err(err) => return Err(map_capture_err(err)),
                        };
                    if view.read(cx).has_unready_local_images(Some(&keep_ids)) {
                        return Err(map_capture_err(CaptureError::ImagesStillLoading));
                    }
                    Ok(Some(Self::rasterize_resolved_targets(
                        &view,
                        snapshot,
                        keep_ids,
                        max_edge_px,
                        padding_px,
                        background,
                        map_capture_err,
                        window,
                        cx,
                    )))
                })
                .map_err(|err| map_capture_err(CaptureError::Render(err)))?;
            match render_task? {
                Some(task) => task.await,
                None => Ok(None),
            }
        })
    }

    fn rasterize_resolved_targets<E: Send + 'static>(
        view: &Entity<Self>,
        snapshot: std::sync::Arc<blocksuite_playground_doc::read::PageSnapshot>,
        keep_ids: BTreeSet<String>,
        max_edge_px: u32,
        padding_px: u32,
        background: Option<[u8; 4]>,
        map_capture_err: fn(CaptureError) -> E,
        source_window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<(Vec<u8>, u32, u32)>, E>> {
        let win_scale = source_window.scale_factor();
        let (mut state, revisions, utc_offset_minutes, geom) = {
            let view_state = view.read(cx);
            let mut state = Box::new(view_state.new_document_canvas());
            state.camera = EdgelessCamera {
                pan_x: 0.0,
                pan_y: 0.0,
                zoom: 1.0,
            };
            state.camera_initialized = true;
            let palette = view_state.theme.palette();
            let revisions = view_state.preview_revisions();
            let utc_offset_minutes = view_state.local_calendar_clock().1;
            let input = full_doc_capture::canvas_input(
                view_state,
                &snapshot,
                &palette,
                revisions,
                utc_offset_minutes,
                source_window,
            );
            let Some(geom) = fit_raster_geometry(
                &mut state,
                &input,
                &keep_ids,
                max_edge_px,
                padding_px,
                win_scale,
                source_window,
            ) else {
                return Task::ready(Ok(None));
            };
            (state, revisions, utc_offset_minutes, geom)
        };

        state.camera = geom.camera;
        state.camera_initialized = true;
        state.capture_keep_ids = Some(keep_ids);

        let bg_hsla = match background {
            None => Hsla::transparent_black(),
            Some([r, g, b, a]) => Rgba {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: f32::from(a) / 255.0,
            }
            .into(),
        };
        let transparent_bg = background.is_none_or(|[_, _, _, a]| a < 255);
        let rgba = match full_doc_capture::render_canvas_single_tile(
            view,
            source_window,
            cx,
            state,
            snapshot,
            revisions,
            utc_offset_minutes,
            (geom.logical_w, geom.logical_h),
            (geom.width_px, geom.height_px),
            bg_hsla,
            transparent_bg,
            |black, white| recover_dual_bg_straight_alpha(black, white, background),
            unpremultiply_rgba,
        ) {
            Ok(img) => img,
            Err(CaptureError::Unsupported) => return Task::ready(Ok(None)),
            Err(err) => return Task::ready(Err(map_capture_err(err))),
        };

        let (width_px, height_px) = (geom.width_px, geom.height_px);
        cx.background_executor().spawn(async move {
            let png_bytes = full_doc_capture::encode_rgba_png(&rgba).map_err(map_capture_err)?;
            Ok(Some((png_bytes, width_px, height_px)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_raster_geometry_clamps_edge_padding_area_and_handles_retina() {
        assert!(
            compute_raster_geometry(WorldRect::new(0.0, 0.0, 100.0, 50.0), 0, 16, 1.0).is_none()
        );
        assert!(compute_raster_geometry(WorldRect::default(), 512, 16, 1.0).is_none());

        // Edge clamp > 4096 and area clamp <= 4_194_304 px.
        let huge =
            compute_raster_geometry(WorldRect::new(0.0, 0.0, 8000.0, 8000.0), 9999, 500, 2.0)
                .expect("clamped huge square");
        assert!(huge.width_px <= MAX_EDGE_PX && huge.height_px <= MAX_EDGE_PX);
        assert!(u64::from(huge.width_px) * u64::from(huge.height_px) <= MAX_AREA_PX);

        // Wide aspect ratio respects both edge and area caps.
        let wide =
            compute_raster_geometry(WorldRect::new(0.0, 0.0, 10_000.0, 3000.0), 4096, 32, 2.0)
                .expect("clamped wide");
        assert!(wide.width_px <= MAX_EDGE_PX && wide.height_px <= MAX_EDGE_PX);
        assert!(u64::from(wide.width_px) * u64::from(wide.height_px) <= MAX_AREA_PX);

        // Retina 2x produces crisp 2x pixels without blowing up small elements.
        let small =
            compute_raster_geometry(WorldRect::new(100.0, 200.0, 150.0, 80.0), 1024, 16, 2.0)
                .expect("small retina");
        assert_eq!((small.width_px, small.height_px), (332, 192));
        assert!((small.logical_w - 166.0).abs() < 1e-3);
        assert!((small.logical_h - 96.0).abs() < 1e-3);
        assert!((small.camera.zoom - 1.0).abs() < 1e-3);

        // Area-capped rectangles and ultra-wide spans must shrink `zoom` in lockstep with
        // integer `(width_px, height_px)` so all four edges fit with zero clipping.
        for (w, h, pad) in [
            (1920.0_f32, 1080.0_f32, 0_u32),
            (1080.0, 1920.0, 0),
            (2850.0, 860.0, 0),
            (860.0, 2850.0, 0),
            (1920.0, 1080.0, 32),
            (2850.0, 860.0, 32),
            (50_000_000.0, 100.0, 0),
        ] {
            let bounds = WorldRect::new(100.0, 200.0, w, h);
            let geom = compute_raster_geometry(bounds, 4096, pad, 2.0).expect("area-capped geom");
            assert!(geom.width_px <= MAX_EDGE_PX && geom.height_px <= MAX_EDGE_PX);
            assert!(u64::from(geom.width_px) * u64::from(geom.height_px) <= MAX_AREA_PX);
            assert!(
                bounds_fit_geometry(bounds, geom),
                "bounds ({w}x{h}, pad={pad}) clipped against {geom:?}"
            );
        }

        // Static geometry grid sweep across aspect ratios, scales, max_edge, and padding.
        for &scale in &[1.0_f32, 1.5, 2.0, 3.0] {
            for &max_edge in &[64_u32, 256, 1024, 4096] {
                for &pad in &[0_u32, 8, 64] {
                    for &(w, h) in &[
                        (120.0_f32, 160.0_f32),
                        (1920.0, 1080.0),
                        (2850.0, 860.0),
                        (4000.0, 4000.0),
                        (100_000.0, 50.0),
                    ] {
                        let bounds = WorldRect::new(-50.0, 25.0, w, h);
                        let geom = compute_raster_geometry(bounds, max_edge, pad, scale)
                            .expect("grid geom");
                        assert!(geom.width_px <= max_edge && geom.height_px <= max_edge);
                        assert!(
                            u64::from(geom.width_px) * u64::from(geom.height_px) <= MAX_AREA_PX
                        );
                        assert!(
                            bounds_fit_geometry(bounds, geom),
                            "grid ({w}x{h}, scale={scale}, max_edge={max_edge}, pad={pad}) clipped: {geom:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn unpremultiply_rgba_restores_straight_alpha_and_zeros_transparent_rgb() {
        let mut buf = [
            10, 20, 30, 0, // transparent -> zeroed
            64, 128, 32, 128, // 50% alpha -> doubled
            200, 100, 50, 255, // opaque -> unchanged
        ];
        unpremultiply_rgba(&mut buf);
        assert_eq!(&buf[0..4], &[0, 0, 0, 0]);
        assert_eq!(&buf[4..8], &[128, 255, 64, 128]);
        assert_eq!(&buf[8..12], &[200, 100, 50, 255]);
    }

    #[test]
    fn recover_dual_bg_straight_alpha_reconstructs_transparent_semitransparent_and_opaque() {
        let mut black = [
            0, 0, 0, 255, // empty background
            100, 50, 0, 255, // ~50% alpha (fg straight ~[200, 100, 0], a=128)
            40, 180, 220, 255, // opaque foreground
        ];
        let white = [
            255, 255, 255, 255, // empty background over white
            227, 177, 127, 255, // premul + (255 - 128) = +127
            40, 180, 220, 255, // opaque unchanged over white
        ];
        recover_dual_bg_straight_alpha(&mut black, &white, None);
        assert_eq!(&black[0..4], &[0, 0, 0, 0]);
        assert_eq!(&black[4..8], &[199, 100, 0, 128]);
        assert_eq!(&black[8..12], &[40, 180, 220, 255]);
    }

    #[test]
    fn edgeless_rasterize_frame_title_unclipped_at_1x_and_2x() {
        use std::{cell::RefCell, rc::Rc};

        use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
        use ui::AppContext as _;

        use crate::PlaygroundOptions;

        for scale_factor in [1.0_f32, 2.0] {
            let platform = ui::HeadlessPlatform::new(800, 600, scale_factor);
            let handle_cell: Rc<RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
                Rc::new(RefCell::new(None));
            let handle_out = handle_cell.clone();
            let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::theme::register_bundled_fonts(cx).unwrap();
                let window = cx
                    .open_window(
                        ui::WindowOptions {
                            window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                                ui::point(ui::px(0.0), ui::px(0.0)),
                                ui::size(ui::px(800.0), ui::px(600.0)),
                            ))),
                            ..ui::WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                PlaygroundView::with_options(
                                    PlaygroundOptions {
                                        mode: PlaygroundMode::Edgeless,
                                        ..PlaygroundOptions::default()
                                    },
                                    cx,
                                )
                            })
                        },
                    )
                    .unwrap();
                *handle_out.borrow_mut() = Some(window);
            });
            let window = handle_cell.borrow_mut().take().unwrap();
            app.update(|cx| {
                window
                    .update(cx, |view, _, cx| {
                        view.edit_page(cx, |page| {
                            let sid = page.ensure_surface_block(1)?;
                            page.add_block(
                                "wide-frame-scale",
                                BlockSpec::Frame {
                                    title: "F".into(),
                                    xywh: Some(PageDocSession::format_xywh([
                                        0.0, 0.0, 2048.0, 1024.0,
                                    ])),
                                    presentation_index: Some("a0".into()),
                                },
                                Some(&sid),
                                None,
                                2,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    })
                    .unwrap();
            });
            app.update(|cx| {
                cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            });
            let slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
                Rc::new(RefCell::new(None));
            let slot_bg = slot.clone();
            app.update(|cx| {
                let editor = window.entity(cx).unwrap();
                let task = cx
                    .update_window(window.into(), |_, window, cx| {
                        PlaygroundView::rasterize_edgeless_elements(
                            &editor,
                            &["wide-frame-scale".into()],
                            512,
                            0,
                            Some([255, 255, 255, 255]),
                            window,
                            cx,
                        )
                    })
                    .unwrap();
                cx.foreground_executor()
                    .spawn(async move {
                        *slot_bg.borrow_mut() = Some(task.await);
                    })
                    .detach();
            });
            platform.run_until_parked();
            let (png_bytes, w, h) = slot
                .borrow_mut()
                .take()
                .expect("task resolved")
                .expect("rasterize ok")
                .expect("frame image");
            let decoded = image::load_from_memory(&png_bytes).unwrap().to_rgba8();
            assert_eq!(w, 512, "scale={scale_factor}");
            // At 1x (zoom=0.25) title pill adds ~28px; at 2x (zoom=0.125) title pill adds ~56px!
            let min_h = if scale_factor > 1.5 { 280 } else { 268 };
            assert!(
                h > min_h,
                "scale={scale_factor}: 2048x1024 frame must include full 1/zoom title pill (h={h} <= {min_h})"
            );
            let top_band = (0..40.min(h))
                .any(|y| (0..w).any(|x| decoded.get_pixel(x, y).0 != [255, 255, 255, 255]));
            assert!(
                top_band,
                "scale={scale_factor}: frame title pill must render visibly at top edge"
            );
        }
    }

    #[test]
    fn edgeless_rasterize_frame_bounds_unclipped_across_scales_and_threshold_oscillation() {
        use std::{cell::RefCell, rc::Rc};

        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use ui::AppContext as _;

        use crate::PlaygroundOptions;

        struct Case {
            name: &'static str,
            scale_factor: f32,
            frame_xywh: [f64; 4],
            extra_shape_xywh: Option<[f64; 4]>,
            max_edge: u32,
            expect_title_visible: bool,
            sample_filename: Option<&'static str>,
        }

        let cases = [
            Case {
                name: "vertical-frame-2x",
                scale_factor: 2.0,
                frame_xywh: [2000.0, 2000.0, 240.0, 320.0],
                extra_shape_xywh: None,
                max_edge: 128,
                expect_title_visible: true,
                sample_filename: None,
            },
            Case {
                name: "vertical-frame-1x",
                scale_factor: 1.0,
                frame_xywh: [2000.0, 2000.0, 120.0, 160.0],
                extra_shape_xywh: None,
                max_edge: 64,
                expect_title_visible: true,
                sample_filename: None,
            },
            Case {
                name: "oscillation-frame-120x160-2x",
                scale_factor: 2.0,
                frame_xywh: [3000.0, 3000.0, 120.0, 160.0],
                extra_shape_xywh: None,
                max_edge: 80,
                expect_title_visible: false,
                sample_filename: Some("osc-frame-120x160-2x.png"),
            },
            Case {
                name: "oscillation-frame-plus-shape-2x",
                scale_factor: 2.0,
                frame_xywh: [3000.0, 3000.0, 120.0, 160.0],
                extra_shape_xywh: Some([3000.0, 3700.0, 200.0, 100.0]),
                max_edge: 256,
                expect_title_visible: false,
                sample_filename: Some("osc-frame-shape-2x.png"),
            },
        ];

        for case in cases {
            let platform = ui::HeadlessPlatform::new(800, 600, case.scale_factor);
            let handle_cell: Rc<RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
                Rc::new(RefCell::new(None));
            let handle_out = handle_cell.clone();
            let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::theme::register_bundled_fonts(cx).unwrap();
                let window = cx
                    .open_window(
                        ui::WindowOptions {
                            window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                                ui::point(ui::px(0.0), ui::px(0.0)),
                                ui::size(ui::px(800.0), ui::px(600.0)),
                            ))),
                            ..ui::WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|cx| {
                                PlaygroundView::with_options(
                                    PlaygroundOptions {
                                        mode: PlaygroundMode::Edgeless,
                                        ..PlaygroundOptions::default()
                                    },
                                    cx,
                                )
                            })
                        },
                    )
                    .unwrap();
                *handle_out.borrow_mut() = Some(window);
            });
            let window = handle_cell.borrow_mut().take().unwrap();
            let mut target_ids = vec!["case-frame".to_string()];
            app.update(|cx| {
                window
                    .update(cx, |view, _, cx| {
                        view.edit_page(cx, |page| {
                            let sid = page.ensure_surface_block(1)?;
                            page.add_block(
                                "case-frame",
                                BlockSpec::Frame {
                                    title: "F".into(),
                                    xywh: Some(PageDocSession::format_xywh(case.frame_xywh)),
                                    presentation_index: Some("a0".into()),
                                },
                                Some(&sid),
                                None,
                                2,
                            )?;
                            if let Some(shape_xywh) = case.extra_shape_xywh {
                                page.add_surface_element(
                                    &sid,
                                    "case-shape",
                                    "a1",
                                    SurfaceElementSpec::Shape {
                                        shape_type: "rect".into(),
                                        xywh: PageDocSession::format_xywh(shape_xywh),
                                        seed: 17,
                                        filled: true,
                                        text: Some("S".into()),
                                    },
                                    3,
                                )?;
                            }
                            Ok(())
                        })
                        .unwrap();
                    })
                    .unwrap();
            });
            if case.extra_shape_xywh.is_some() {
                target_ids.push("case-shape".to_string());
            }
            app.update(|cx| {
                cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            });

            // 1. Verify final camera geometry directly: re-preparing at `geom.camera` must have
            // all four edges of `kept_world_bounds` inside `[pan, pan + vis]` (zero clipping).
            app.update(|cx| {
                let editor = window.entity(cx).unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    let view_state = editor.read(cx);
                    let (snapshot, keep_ids) = resolve_rasterize_targets(
                        view_state,
                        &target_ids,
                        &EdgelessRasterizeExclusions::default(),
                        cx,
                    )
                    .unwrap()
                    .unwrap();
                    let mut state = Box::new(view_state.new_document_canvas());
                    state.camera = EdgelessCamera {
                        pan_x: 0.0,
                        pan_y: 0.0,
                        zoom: 1.0,
                    };
                    state.camera_initialized = true;
                    let palette = view_state.theme.palette();
                    let revisions = view_state.preview_revisions();
                    let utc_offset_minutes = view_state.local_calendar_clock().1;
                    let input = full_doc_capture::canvas_input(
                        view_state,
                        &snapshot,
                        &palette,
                        revisions,
                        utc_offset_minutes,
                        window,
                    );
                    let geom = fit_raster_geometry(
                        &mut state,
                        &input,
                        &keep_ids,
                        case.max_edge,
                        0,
                        window.scale_factor(),
                        window,
                    )
                    .expect("fit_raster_geometry");
                    state.camera = geom.camera;
                    prepare_edgeless_scene(&mut state, &input, window);
                    let final_bounds = kept_world_bounds(&state, &keep_ids).expect("final bounds");
                    assert!(
                        bounds_fit_geometry(final_bounds, geom),
                        "{}: final kept_world_bounds {final_bounds:?} clipped against geom {geom:?}",
                        case.name
                    );
                })
                .unwrap();
            });

            // 2. Render actual PNG pixels and verify dimensions and visible ink.
            let slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
                Rc::new(RefCell::new(None));
            let slot_bg = slot.clone();
            app.update(|cx| {
                let editor = window.entity(cx).unwrap();
                let task = cx
                    .update_window(window.into(), |_, window, cx| {
                        PlaygroundView::rasterize_edgeless_elements(
                            &editor,
                            &target_ids,
                            case.max_edge,
                            0,
                            Some([255, 255, 255, 255]),
                            window,
                            cx,
                        )
                    })
                    .unwrap();
                cx.foreground_executor()
                    .spawn(async move {
                        *slot_bg.borrow_mut() = Some(task.await);
                    })
                    .detach();
            });
            platform.run_until_parked();
            let (png_bytes, w, h) = slot
                .borrow_mut()
                .take()
                .expect("case task resolved")
                .expect("case rasterize ok")
                .expect("case image");
            let decoded = image::load_from_memory(&png_bytes).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (w, h), "{}", case.name);
            assert!(
                w <= case.max_edge && h <= case.max_edge,
                "{}: dimensions ({w}x{h}) exceeded max_edge {}",
                case.name,
                case.max_edge
            );
            if case.expect_title_visible {
                assert_eq!(h, case.max_edge, "{}: vertical frame height", case.name);
                let bare_w = (case.max_edge as f32 * 0.75).floor() as u32;
                assert!(
                    w < bare_w,
                    "{}: title pill must expand height so width ({w}) < bare ({bare_w})",
                    case.name
                );
                let title_band_h = ((h as f32) * 0.35).ceil() as u32;
                let title_ink = (0..title_band_h.min(h))
                    .any(|y| (0..w).any(|x| decoded.get_pixel(x, y).0 != [255, 255, 255, 255]));
                assert!(
                    title_ink,
                    "{}: title pill must render visibly without top clipping",
                    case.name
                );
            } else {
                let top_ink = (0..(h / 4).max(1))
                    .any(|y| (0..w).any(|x| decoded.get_pixel(x, y).0 != [255, 255, 255, 255]));
                let bottom_ink = ((h * 3 / 4)..h)
                    .any(|y| (0..w).any(|x| decoded.get_pixel(x, y).0 != [255, 255, 255, 255]));
                assert!(
                    top_ink && bottom_ink,
                    "{}: rendered bounds must show visible ink at both top and bottom bands",
                    case.name
                );
            }
            if let Some(filename) = case.sample_filename
                && let Ok(dir) = std::env::var("RASTERIZE_SAMPLE_OUT_DIR")
            {
                let out = std::path::PathBuf::from(dir);
                let _ = std::fs::create_dir_all(&out);
                std::fs::write(out.join(filename), &png_bytes).unwrap();
            }
        }
    }

    /// Area-capped static shapes (`1920x1080`, `1080x1920`, `2850x860`, `860x2850` @ 2x,
    /// `max_edge=4096`, `pad=0` and `pad=32`) must converge in <= 3 passes with zero clipping.
    #[test]
    fn edgeless_rasterize_area_capped_static_shapes_converge_within_three_passes() {
        use std::{cell::RefCell, rc::Rc};

        use blocksuite_playground_doc::{schema::SurfaceElementSpec, session::PageDocSession};
        use ui::AppContext as _;

        use crate::PlaygroundOptions;

        let platform = ui::HeadlessPlatform::new(800, 600, 2.0);
        let handle_cell: Rc<RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = ui::Application::with_platform(platform).run_embedded(move |cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                            ui::point(ui::px(0.0), ui::px(0.0)),
                            ui::size(ui::px(800.0), ui::px(600.0)),
                        ))),
                        ..ui::WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            PlaygroundView::with_options(
                                PlaygroundOptions {
                                    mode: PlaygroundMode::Edgeless,
                                    ..PlaygroundOptions::default()
                                },
                                cx,
                            )
                        })
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().unwrap();
        for (idx, (sw, sh, pad)) in [
            (1920.0_f64, 1080.0_f64, 0_u32),
            (1080.0, 1920.0, 0),
            (2850.0, 860.0, 0),
            (860.0, 2850.0, 0),
            (1920.0, 1080.0, 32),
            (2850.0, 860.0, 32),
        ]
        .into_iter()
        .enumerate()
        {
            let shape_id = format!("area-cap-shape-{idx}");
            let shape_id_for_edit = shape_id.clone();
            app.update(|cx| {
                window
                    .update(cx, |view, _, cx| {
                        view.edit_page(cx, |page| {
                            let sid = page.ensure_surface_block(100 + idx as u64)?;
                            page.add_surface_element(
                                &sid,
                                &shape_id_for_edit,
                                &format!("z{idx}"),
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: PageDocSession::format_xywh([4000.0, 4000.0, sw, sh]),
                                    seed: 50 + idx as i32,
                                    filled: true,
                                    text: None,
                                },
                                101 + idx as u64,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    })
                    .unwrap();
            });
            app.update(|cx| {
                let editor = window.entity(cx).unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    let view_state = editor.read(cx);
                    let (snapshot, keep_ids) = resolve_rasterize_targets(
                        view_state,
                        std::slice::from_ref(&shape_id),
                        &EdgelessRasterizeExclusions::default(),
                        cx,
                    )
                    .unwrap()
                    .unwrap();
                    let mut state = Box::new(view_state.new_document_canvas());
                    state.camera = EdgelessCamera {
                        pan_x: 0.0,
                        pan_y: 0.0,
                        zoom: 1.0,
                    };
                    state.camera_initialized = true;
                    let palette = view_state.theme.palette();
                    let revisions = view_state.preview_revisions();
                    let utc_offset_minutes = view_state.local_calendar_clock().1;
                    let input = full_doc_capture::canvas_input(
                        view_state,
                        &snapshot,
                        &palette,
                        revisions,
                        utc_offset_minutes,
                        window,
                    );
                    let (geom, passes) = fit_raster_geometry_counted(
                        &mut state,
                        &input,
                        &keep_ids,
                        4096,
                        pad,
                        window.scale_factor(),
                        window,
                    )
                    .expect("area-capped fit");
                    assert!(
                        passes <= 3,
                        "{shape_id} ({sw}x{sh}, pad={pad}) must converge in <= 3 passes, took {passes}"
                    );
                    state.camera = geom.camera;
                    prepare_edgeless_scene(&mut state, &input, window);
                    let final_bounds = kept_world_bounds(&state, &keep_ids).expect("final bounds");
                    assert!(
                        bounds_fit_geometry(final_bounds, geom),
                        "{shape_id} ({sw}x{sh}, pad={pad}) clipped: {final_bounds:?} vs {geom:?}"
                    );
                })
                .unwrap();
            });
        }
    }

    #[test]
    fn edgeless_rasterize_semitransparent_bg_and_loading_image_fail_closed() {
        use std::{cell::RefCell, rc::Rc};

        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use ui::AppContext as _;

        use crate::PlaygroundOptions;

        let platform = ui::HeadlessPlatform::new(800, 600, 1.0);
        let handle_cell: Rc<RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                            ui::point(ui::px(0.0), ui::px(0.0)),
                            ui::size(ui::px(800.0), ui::px(600.0)),
                        ))),
                        ..ui::WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            PlaygroundView::with_options(
                                PlaygroundOptions {
                                    mode: PlaygroundMode::Edgeless,
                                    ..PlaygroundOptions::default()
                                },
                                cx,
                            )
                        })
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().unwrap();
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| {
                    view.edit_page(cx, |page| {
                        let sid = page.ensure_surface_block(1)?;
                        page.add_surface_element(
                            &sid,
                            "semi-shape",
                            "a1",
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: PageDocSession::format_xywh([2400.0, 2000.0, 80.0, 80.0]),
                                seed: 7,
                                filled: true,
                                text: None,
                            },
                            2,
                        )?;
                        Ok(())
                    })
                    .unwrap();
                })
                .unwrap();
        });
        app.update(|cx| {
            cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        });

        // 1. Semi-transparent background (`[255, 0, 0, 128]`) must NOT double-blend:
        // all four corners must retain straight alpha in `128 ± 1`.
        let semi_slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
            Rc::new(RefCell::new(None));
        let semi_bg = semi_slot.clone();
        app.update(|cx| {
            let editor = window.entity(cx).unwrap();
            let task = cx
                .update_window(window.into(), |_, window, cx| {
                    PlaygroundView::rasterize_edgeless_elements(
                        &editor,
                        &["semi-shape".into()],
                        256,
                        16,
                        Some([255, 0, 0, 128]),
                        window,
                        cx,
                    )
                })
                .unwrap();
            cx.foreground_executor()
                .spawn(async move {
                    *semi_bg.borrow_mut() = Some(task.await);
                })
                .detach();
        });
        platform.run_until_parked();
        let (semi_png, sw, sh) = semi_slot
            .borrow_mut()
            .take()
            .expect("semi-bg task resolved")
            .expect("semi-bg rasterize ok")
            .expect("semi-bg image");
        let semi_img = image::load_from_memory(&semi_png).unwrap().to_rgba8();
        for (cx_px, cy_px) in [(0, 0), (sw - 1, 0), (0, sh - 1), (sw - 1, sh - 1)] {
            let p = semi_img.get_pixel(cx_px, cy_px).0;
            assert!(
                (127..=129).contains(&p[3]),
                "corner ({cx_px},{cy_px}) alpha must be 128±1 without double-blending, got {p:?}"
            );
            assert!(
                p[0] >= 250 && p[1] <= 5 && p[2] <= 5,
                "corner ({cx_px},{cy_px}) RGB must match straight red [255,0,0], got {p:?}"
            );
        }

        // 2. A selected local image stuck in `ImageSlot::Loading(None)` (e.g. pending remote
        // bytes) must fail closed with `CaptureError::ImagesStillLoading` after decode wait.
        app.update(|cx| {
            let editor = window.entity(cx).unwrap();
            editor.update(cx, |v, cx| {
                v.edit_page(cx, |page| {
                    let sid = page.ensure_surface_block(10)?;
                    page.add_block(
                        "img-still-loading",
                        BlockSpec::Image {
                            source_id: "blob-still-loading".into(),
                            caption: String::new(),
                            width: 120.0,
                            height: 80.0,
                            xywh: Some(PageDocSession::format_xywh([2500.0, 2000.0, 120.0, 80.0])),
                        },
                        Some(&sid),
                        None,
                        11,
                    )?;
                    Ok(())
                })
                .unwrap();
                v.state
                    .blobs
                    .insert("blob-still-loading".into(), std::sync::Arc::new(vec![1, 2]));
                v.images.insert(
                    "blob-still-loading".into(),
                    crate::block_flow::ImageSlot::Loading(None),
                );
                v.refresh_document();
                cx.notify();
            });
        });
        let load_slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
            Rc::new(RefCell::new(None));
        let load_bg = load_slot.clone();
        app.update(|cx| {
            let editor = window.entity(cx).unwrap();
            let task = cx
                .update_window(window.into(), |_, window, cx| {
                    PlaygroundView::rasterize_edgeless_elements(
                        &editor,
                        &["img-still-loading".into()],
                        256,
                        8,
                        None,
                        window,
                        cx,
                    )
                })
                .unwrap();
            cx.foreground_executor()
                .spawn(async move {
                    *load_bg.borrow_mut() = Some(task.await);
                })
                .detach();
        });
        platform.run_until_parked();
        assert!(
            matches!(
                load_slot.borrow_mut().take(),
                Some(Err(CaptureError::ImagesStillLoading))
            ),
            "image stuck in ImageSlot::Loading(None) must fail closed with ImagesStillLoading"
        );
    }
}
