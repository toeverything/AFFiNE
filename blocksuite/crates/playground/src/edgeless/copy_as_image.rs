//! Edgeless `More -> Copy as image` GPU scene readback export matching `0.27.5` `copy-as-image.ts`.

use blocksuite_editor::i18n::Key;
use ui::{AnyElement, Window, div, prelude::*};

use crate::PlaygroundView;

use super::{
    EdgelessCanvasState, EdgelessRenderInput, PreparedEdgelessScene, build_edgeless_layer_prepared,
};

#[cfg(target_family = "wasm")]
use ui::Context;
#[cfg(not(target_family = "wasm"))]
use {
    super::{EdgelessCamera, WorldRect, collect_frame_children, rotated_bounds},
    blocksuite_playground_doc::read::{
        BlockContent, BlockNode, PageSnapshot, SurfaceElement, SurfaceElementKind,
    },
    std::{
        collections::{BTreeSet, HashMap},
        io::Cursor,
    },
    ui::{
        App, ClipboardEntry, ClipboardItem, Context, Entity, Image, ImageFormat, Pixels, Point,
        Size, point, px,
    },
};

#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
const WEB_UNAVAILABLE_TOAST: Key = Key::EditorEdgelessCopyAsImageWebUnavailable;

#[cfg(not(target_family = "wasm"))]
const COPY_AS_IMAGE_MARGIN_WORLD: f32 = 20.0;
#[cfg(not(target_family = "wasm"))]
const FRAME_CAPTURE_INSET_PX: f32 = -2.0;
#[cfg(not(target_family = "wasm"))]
const COPY_SUCCESS_TOAST: Key = Key::EditorEdgelessCopyAsImageCopied;
#[cfg(not(target_family = "wasm"))]
const COPY_FAILED_TOAST: Key = Key::EditorEdgelessCopyAsImageFailed;

#[cfg(not(target_family = "wasm"))]
struct CopyAsImagePlan {
    keep_ids: BTreeSet<String>,
    crop_bound: WorldRect,
    capture_camera: EdgelessCamera,
    is_frame_selected: bool,
    vp_origin: Point<Pixels>,
    vp_size: Size<Pixels>,
}

/// Collect live container descendants (`affine:frame`, `Group`, `Mindmap`) matching `0.27.5`
/// `withDescendantElements`, guarding against cycles and skipping dangling references. When
/// `promote_single_mindmap_node` is `true`, a single selected Mindmap node promotes to its
/// enclosing Mindmap container.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn collect_capture_descendants(
    snapshot: &PageSnapshot,
    selection: &BTreeSet<String>,
    promote_single_mindmap_node: bool,
) -> (Vec<String>, BTreeSet<String>) {
    if selection.is_empty() {
        return (Vec::new(), BTreeSet::new());
    }
    let mut blocks: HashMap<&str, &BlockNode> = HashMap::new();
    for block in snapshot
        .root
        .iter()
        .chain(snapshot.detached.iter())
        .flat_map(BlockNode::walk)
    {
        blocks.entry(block.id.as_str()).or_insert(block);
    }
    let mut elements: HashMap<&str, &SurfaceElement> = HashMap::new();
    let mut mindmap_of_node: HashMap<&str, &str> = HashMap::new();
    if let Some(root) = snapshot.root.as_ref() {
        for block in root.walk() {
            if let BlockContent::Surface { elements: els, .. } = &block.content {
                for el in els {
                    elements.entry(el.id.as_str()).or_insert(el);
                    if promote_single_mindmap_node && let SurfaceElementKind::Mindmap(mm) = &el.kind
                    {
                        for nid in mm.nodes.keys() {
                            mindmap_of_node
                                .entry(nid.as_str())
                                .or_insert(el.id.as_str());
                        }
                    }
                }
            }
        }
    }

    let mut target_roots: Vec<String> = selection
        .iter()
        .filter(|id| blocks.contains_key(id.as_str()) || elements.contains_key(id.as_str()))
        .cloned()
        .collect();
    if promote_single_mindmap_node
        && target_roots.len() == 1
        && let Some(single_id) = target_roots.first()
        && let Some(&mindmap_id) = mindmap_of_node.get(single_id.as_str())
    {
        target_roots = vec![mindmap_id.to_string()];
    }

    let mut keep_ids = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut stack = target_roots.clone();
    while let Some(id) = stack.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if let Some(node) = blocks.get(id.as_str()) {
            keep_ids.insert(id);
            if matches!(node.content, BlockContent::Frame { .. }) {
                stack.extend(collect_frame_children(node));
            }
            continue;
        }
        if let Some(el) = elements.get(id.as_str()) {
            keep_ids.insert(id);
            match &el.kind {
                SurfaceElementKind::Group { children, .. } => {
                    stack.extend(children.iter().cloned());
                }
                SurfaceElementKind::Mindmap(mm) => {
                    stack.extend(mm.nodes.keys().cloned());
                }
                _ => {}
            }
        }
    }
    (target_roots, keep_ids)
}

#[cfg(not(target_family = "wasm"))]
fn resolve_target_and_descendants(
    snapshot: &PageSnapshot,
    selection: &BTreeSet<String>,
) -> (Vec<String>, BTreeSet<String>) {
    collect_capture_descendants(snapshot, selection, true)
}

#[cfg(not(target_family = "wasm"))]
fn clamped_frame_inset(projected_span: f32, min_span: f32) -> f32 {
    let desired = -FRAME_CAPTURE_INSET_PX;
    let max_inset = (projected_span - min_span).max(0.0) * 0.5;
    desired.min(max_inset)
}

#[cfg(not(target_family = "wasm"))]
fn screen_capture_rect_with_min_span(
    bound: WorldRect,
    camera: EdgelessCamera,
    vp_origin: Point<Pixels>,
    is_frame_selected: bool,
    min_frame_span: f32,
) -> (f32, f32, f32, f32) {
    let tl = camera.world_to_screen(point(px(bound.x), px(bound.y)), vp_origin);
    let br = camera.world_to_screen(point(px(bound.right()), px(bound.bottom())), vp_origin);
    let (raw_l, raw_t, raw_r, raw_b) = (
        f32::from(tl.x),
        f32::from(tl.y),
        f32::from(br.x),
        f32::from(br.y),
    );
    if !is_frame_selected {
        let margin = COPY_AS_IMAGE_MARGIN_WORLD * camera.zoom;
        return (
            raw_l - margin,
            raw_t - margin,
            raw_r + margin,
            raw_b + margin,
        );
    }
    let inset_x = clamped_frame_inset(raw_r - raw_l, min_frame_span);
    let inset_y = clamped_frame_inset(raw_b - raw_t, min_frame_span);
    (
        raw_l + inset_x,
        raw_t + inset_y,
        raw_r - inset_x,
        raw_b - inset_y,
    )
}

#[cfg(not(target_family = "wasm"))]
fn resolve_capture_camera(
    current: EdgelessCamera,
    fit_bound: WorldRect,
    crop_bound: WorldRect,
    is_frame_selected: bool,
    vp_origin: Point<Pixels>,
    vp_size: Size<Pixels>,
) -> EdgelessCamera {
    let vp_l = f32::from(vp_origin.x);
    let vp_t = f32::from(vp_origin.y);
    let vp_w = f32::from(vp_size.width).max(1.0);
    let vp_h = f32::from(vp_size.height).max(1.0);
    let (l, t, r, b) =
        screen_capture_rect_with_min_span(crop_bound, current, vp_origin, is_frame_selected, 1.0);
    let fits_viewport = l >= vp_l && t >= vp_t && r <= vp_l + vp_w && b <= vp_t + vp_h;
    if current.zoom >= 1.0 && fits_viewport {
        return current;
    }
    let padding = if is_frame_selected {
        0.0
    } else {
        2.0 * COPY_AS_IMAGE_MARGIN_WORLD
    };
    let fit_zoom = (vp_w / (fit_bound.w + padding).max(1.0))
        .min(vp_h / (fit_bound.h + padding).max(1.0))
        .min(1.0);
    let (cx_w, cy_w) = fit_bound.center();
    EdgelessCamera {
        pan_x: cx_w - (vp_w * 0.5) / fit_zoom,
        pan_y: cy_w - (vp_h * 0.5) / fit_zoom,
        zoom: fit_zoom,
    }
}

#[cfg(not(target_family = "wasm"))]
fn crop_device_rect(
    plan: &CopyAsImagePlan,
    scale_factor: f32,
    img_width: u32,
    img_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if plan.crop_bound.is_empty() {
        return None;
    }
    let scale = scale_factor.max(0.5);
    let min_span = 1.0 / scale;
    let tl = plan.capture_camera.world_to_screen(
        point(px(plan.crop_bound.x), px(plan.crop_bound.y)),
        plan.vp_origin,
    );
    let br = plan.capture_camera.world_to_screen(
        point(px(plan.crop_bound.right()), px(plan.crop_bound.bottom())),
        plan.vp_origin,
    );
    let (raw_l, raw_t, raw_r, raw_b) = (
        f32::from(tl.x),
        f32::from(tl.y),
        f32::from(br.x),
        f32::from(br.y),
    );
    if raw_r <= raw_l || raw_b <= raw_t {
        return None;
    }
    let vp_l = f32::from(plan.vp_origin.x);
    let vp_t = f32::from(plan.vp_origin.y);
    let vp_r = vp_l + f32::from(plan.vp_size.width).max(0.0);
    let vp_b = vp_t + f32::from(plan.vp_size.height).max(0.0);
    let vis_l = raw_l.max(vp_l);
    let vis_t = raw_t.max(vp_t);
    let vis_r = raw_r.min(vp_r);
    let vis_b = raw_b.min(vp_b);
    if vis_r <= vis_l || vis_b <= vis_t {
        return None;
    }
    let (l, t, r, b) = screen_capture_rect_with_min_span(
        plan.crop_bound,
        plan.capture_camera,
        plan.vp_origin,
        plan.is_frame_selected,
        min_span,
    );
    let (mut cl, mut ct, mut cr, mut cb) = (l.max(vp_l), t.max(vp_t), r.min(vp_r), b.min(vp_b));
    if plan.is_frame_selected && cr <= cl {
        let inset_x = clamped_frame_inset(vis_r - vis_l, min_span);
        cl = vis_l + inset_x;
        cr = vis_r - inset_x;
    }
    if plan.is_frame_selected && cb <= ct {
        let inset_y = clamped_frame_inset(vis_b - vis_t, min_span);
        ct = vis_t + inset_y;
        cb = vis_b - inset_y;
    }
    if cr <= cl || cb <= ct {
        return None;
    }
    let x0 = (cl * scale).floor().clamp(0.0, img_width as f32) as u32;
    let y0 = (ct * scale).floor().clamp(0.0, img_height as f32) as u32;
    let x1 = (cr * scale).ceil().clamp(0.0, img_width as f32) as u32;
    let y1 = (cb * scale).ceil().clamp(0.0, img_height as f32) as u32;
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    (w > 0 && h > 0).then_some((x0, y0, w, h))
}

/// Clean Edgeless-only viewport tree rendered during the single offscreen GPU readback frame.
pub(crate) fn render_edgeless_capture(
    state: &mut EdgelessCanvasState,
    prepared: PreparedEdgelessScene,
    input: &EdgelessRenderInput<'_>,
    window: &mut Window,
) -> AnyElement {
    let layer = build_edgeless_layer_prepared(
        state,
        prepared,
        input,
        window,
        Vec::new(),
        true,
        std::iter::empty(),
    );
    div()
        .relative()
        .flex_1()
        .w_full()
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(layer)
        .into_any_element()
}

impl PlaygroundView {
    /// True while this view is executing an isolated `Copy as image` offscreen capture frame.
    pub fn is_capturing_edgeless_image(&self) -> bool {
        self.edgeless.capture_keep_ids.is_some()
    }

    /// Give the host the capture state during a synchronous offscreen draw.
    pub fn set_edgeless_capture_flag(&mut self, flag: std::rc::Rc<std::cell::Cell<bool>>) {
        flag.set(self.is_capturing_edgeless_image());
        self.edgeless_runtime.capture_flag = Some(flag);
    }

    /// Execute `More -> Copy as image` for the current Edgeless selection.
    pub(crate) fn edgeless_copy_as_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_edgeless_element_popovers();
        if self.edgeless.authoring.selection.is_empty() {
            cx.notify();
            return;
        }
        #[cfg(target_family = "wasm")]
        {
            let _ = window;
            self.show_timed_context_toast(WEB_UNAVAILABLE_TOAST.t(self.locale), cx);
            cx.notify();
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let request_seq = self.images.next_copy_as_image_request_seq();
            let origin = self.download_origin();
            let saved_selection = self.edgeless.authoring.selection.clone();
            let keep_ids = self
                .snapshot
                .as_ref()
                .map(|snapshot| resolve_target_and_descendants(snapshot, &saved_selection).1);
            let (stamp, waiter) = self.prepare_local_images_for_capture(keep_ids.as_ref());
            cx.notify();
            let weak_view = cx.weak_entity();
            if let Some(waiter) = waiter {
                window
                    .spawn(cx, async move |cx| {
                        let _ = waiter.await;
                        let _ = cx.update(|window, cx| {
                            let Some(view) = weak_view.upgrade() else {
                                return;
                            };
                            Self::finish_copy_as_image_readback(
                                view,
                                request_seq,
                                origin,
                                saved_selection,
                                stamp,
                                window,
                                cx,
                            );
                        });
                    })
                    .detach();
            } else {
                window.defer(cx, move |window, cx| {
                    let Some(view) = weak_view.upgrade() else {
                        return;
                    };
                    Self::finish_copy_as_image_readback(
                        view,
                        request_seq,
                        origin,
                        saved_selection,
                        stamp,
                        window,
                        cx,
                    );
                });
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn build_copy_as_image_plan(&self, window: &Window) -> Option<CopyAsImagePlan> {
        let snapshot = self.snapshot.as_ref()?;
        if self.edgeless.authoring.selection.is_empty() {
            return None;
        }
        let (target_roots, keep_ids) =
            resolve_target_and_descendants(snapshot, &self.edgeless.authoring.selection);
        let is_frame_selected = target_roots.len() == 1
            && snapshot
                .block(&target_roots[0])
                .is_some_and(|node| matches!(node.content, BlockContent::Frame { .. }));

        let mut fit_bound = WorldRect::new(0.0, 0.0, 0.0, 0.0);
        let mut frame_rect = None;
        for item in self.edgeless.authoring.painted_items.iter() {
            if keep_ids.contains(&item.id) {
                let aabb = rotated_bounds(item.rect, item.rotate_deg);
                fit_bound = fit_bound.union(aabb);
                if is_frame_selected && item.id == target_roots[0] {
                    frame_rect = Some(item.rect);
                }
            }
        }
        let crop_bound = if is_frame_selected {
            frame_rect.unwrap_or(fit_bound)
        } else {
            fit_bound
        };
        if crop_bound.is_empty() || fit_bound.is_empty() {
            return None;
        }

        let (vp_origin, vp_size) = self.canvas_rect(window);
        let capture_camera = resolve_capture_camera(
            self.edgeless.camera,
            fit_bound,
            crop_bound,
            is_frame_selected,
            vp_origin,
            vp_size,
        );
        Some(CopyAsImagePlan {
            keep_ids,
            crop_bound,
            capture_camera,
            is_frame_selected,
            vp_origin,
            vp_size,
        })
    }

    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    fn finish_copy_as_image_readback(
        view: Entity<Self>,
        request_seq: u64,
        origin: crate::DownloadOrigin,
        saved_selection: BTreeSet<String>,
        stamp: crate::CapturePreflightStamp,
        window: &mut Window,
        cx: &mut App,
    ) {
        let setup = view.update(cx, |this, cx| {
            if this.images.copy_as_image_request_seq() != request_seq
                || this.download_origin() != origin
                || this.edgeless.authoring.selection != saved_selection
                || !this.matches_capture_stamp(&stamp)
            {
                return None;
            }
            let Some(plan) = this.build_copy_as_image_plan(window) else {
                if !this.edgeless.authoring.selection.is_empty() {
                    this.show_timed_context_toast(COPY_FAILED_TOAST.t(this.locale), cx);
                    cx.notify();
                }
                return None;
            };
            if this.has_unready_local_images(Some(&plan.keep_ids)) {
                return None;
            }
            let saved_camera = this.edgeless.camera;
            let saved_camera_initialized = this.edgeless.camera_initialized;
            let saved_transition = this.edgeless_camera_transition.take();
            let saved_pan_fling = this.edgeless_pan_fling.take();
            this.edgeless.camera = plan.capture_camera;
            this.edgeless.camera_initialized = true;
            this.edgeless.capture_keep_ids = Some(plan.keep_ids.clone());
            if let Some(flag) = &this.edgeless_runtime.capture_flag {
                flag.set(true);
            }
            Some((
                plan,
                saved_camera,
                saved_camera_initialized,
                saved_transition,
                saved_pan_fling,
            ))
        });
        let Some((plan, saved_camera, saved_camera_initialized, saved_transition, saved_pan_fling)) =
            setup
        else {
            return;
        };

        window.refresh();
        let capture_clear = window.draw(cx);
        let rendered = window.render_to_image();
        capture_clear.clear(cx);

        let scale_factor = window.scale_factor();
        let encoded = rendered.and_then(|img| {
            let (x, y, w, h) = crop_device_rect(&plan, scale_factor, img.width(), img.height())
                .ok_or_else(|| anyhow::anyhow!("capture bounds outside viewport"))?;
            let cropped = image::imageops::crop_imm(&img, x, y, w, h).to_image();
            let mut png_bytes = Vec::new();
            cropped.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;
            Ok(png_bytes)
        });

        view.update(cx, |this, cx| {
            this.edgeless.camera = saved_camera;
            this.edgeless.camera_initialized = saved_camera_initialized;
            this.edgeless_camera_transition = saved_transition;
            this.edgeless_pan_fling = saved_pan_fling;
            this.edgeless.capture_keep_ids = None;
            if let Some(flag) = &this.edgeless_runtime.capture_flag {
                flag.set(false);
            }
            match encoded {
                Ok(png_bytes) => {
                    cx.write_to_clipboard(ClipboardItem {
                        entries: vec![ClipboardEntry::Image(Image::from_bytes(
                            ImageFormat::Png,
                            png_bytes,
                        ))],
                    });
                    this.show_timed_context_toast(COPY_SUCCESS_TOAST.t(this.locale), cx);
                }
                Err(_) => {
                    this.show_timed_context_toast(COPY_FAILED_TOAST.t(this.locale), cx);
                }
            }
        });

        window.refresh();
        let restore_clear = window.draw(cx);
        restore_clear.clear(cx);
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_family = "wasm"))]
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    #[cfg(not(target_family = "wasm"))]
    use ui::{ClipboardEntry, ImageFormat};
    #[cfg(not(target_family = "wasm"))]
    use y_octo::{Any, SessionValue};

    use super::*;
    #[cfg(not(target_family = "wasm"))]
    use crate::edgeless::{
        EdgelessElementAction, ElementSubMenu,
        edgeless_canvas_media_tests::{click, frame},
        edgeless_toolbar_tests::{start_edgeless_toolbar_view, start_edgeless_toolbar_view_sized},
    };
    use blocksuite_editor::i18n::Locale;

    #[cfg(not(target_family = "wasm"))]
    fn read_clipboard_png(app: &ui::ApplicationHandle) -> (Vec<u8>, image::RgbaImage) {
        let item = app
            .update(|cx| cx.read_from_clipboard())
            .expect("clipboard should hold an image");
        assert_eq!(item.entries.len(), 1);
        let ClipboardEntry::Image(img) = &item.entries[0] else {
            panic!("expected image clipboard entry, got {:?}", item.entries);
        };
        assert_eq!(img.format, ImageFormat::Png);
        let decoded = image::load_from_memory_with_format(&img.bytes, image::ImageFormat::Png)
            .expect("clipboard bytes must decode as valid PNG")
            .to_rgba8();
        (img.bytes.clone(), decoded)
    }

    #[cfg(not(target_family = "wasm"))]
    fn count_red_pixels(img: &image::RgbaImage) -> usize {
        img.pixels()
            .filter(|p| p[0] > 200 && p[1] < 70 && p[2] < 70)
            .count()
    }

    #[cfg(not(target_family = "wasm"))]
    fn count_dark_ink_pixels(img: &image::RgbaImage) -> usize {
        img.pixels()
            .filter(|p| p[0] < 90 && p[1] < 90 && p[2] < 90)
            .count()
    }

    #[cfg(not(target_family = "wasm"))]
    fn add_colored_shape(
        app: &ui::ApplicationHandle,
        win: ui::WindowHandle<PlaygroundView>,
        id: &str,
        xywh: &str,
        color: &str,
        ts: u64,
    ) {
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(ts, |page| {
                        page.add_surface_element(
                            "surf",
                            id,
                            "z9",
                            SurfaceElementSpec::Shape {
                                shape_type: "rect".into(),
                                xywh: xywh.into(),
                                seed: 99,
                                filled: true,
                                text: Some("UNSELECTED".into()),
                            },
                            ts,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            id,
                            "fillColor",
                            SessionValue::Any(Any::String(color.into())),
                            ts,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            id,
                            "strokeColor",
                            SessionValue::Any(Any::String(color.into())),
                            ts,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
            })
        })
        .unwrap();
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn copy_as_image_exports_gpu_rendered_text_and_excludes_grid_and_unselected_overlap() {
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        // Put a bright-red unselected shape directly overlapping `shape-a` (`[420,160,150,84]`).
        add_colored_shape(
            &app,
            win,
            "overlap-red",
            "[450,150,140,110]",
            "#ff0000",
            300,
        );

        // Select `shape-a` and open the `More` menu.
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                view.edgeless_set_selection(["shape-a".into()], cx);
                view.apply_edgeless_element_action(
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
                    cx,
                );
            })
        })
        .unwrap();
        let menu_snap = frame(&app, win, &hw);
        let row = menu_snap
            .elements
            .get("chrome.edgeless_element_toolbar.more.copy_as_image")
            .expect("More menu must include Copy as Image");
        assert_eq!(row.text.as_deref(), Some("Copy as Image"));
        let link_row = menu_snap
            .elements
            .get("chrome.edgeless_element_toolbar.more.copy_element_link")
            .expect("More menu must include Copy link to block");
        assert_eq!(link_row.text.as_deref(), Some("Copy link to block"));

        // Capture full canvas before clicking (contains dot-grid, red overlap, toolbar & More menu).
        let before_canvas = app
            .update(|cx| {
                win.update(cx, |_, window, _| window.render_to_image())
                    .unwrap()
            })
            .unwrap();
        assert!(
            count_red_pixels(&before_canvas) > 2000,
            "red unselected overlap must be visible on canvas before copy"
        );

        let camera_before = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
            .unwrap();

        // Click `Copy as image` in the More menu.
        click(
            &app,
            win,
            &hw,
            &platform,
            "chrome.edgeless_element_toolbar.more.copy_as_image",
        );

        let (_png_bytes, exported) = read_clipboard_png(&app);
        // `shape-a` is 150x84 with 20px margin on each side -> 190x124 at 1.0x zoom.
        assert!(
            (exported.width() as i32 - 190).abs() <= 2
                && (exported.height() as i32 - 124).abs() <= 2,
            "expected ~190x124 exported PNG, got {}x{}",
            exported.width(),
            exported.height()
        );
        // Overlapping unselected red shape is completely hidden.
        assert_eq!(
            count_red_pixels(&exported),
            0,
            "overlapping unselected element must not appear in exported PNG"
        );
        // Shape text ("Collect") is rendered by the real GPU pipeline.
        assert!(
            count_dark_ink_pixels(&exported) > 40,
            "exported shape PNG must contain real rendered text ink"
        );
        // Background dot-grid is hidden: outer 4px margin frame must be uniform background.
        let bg = *exported.get_pixel(0, 0);
        for x in 0..exported.width() {
            assert_eq!(
                *exported.get_pixel(x, 0),
                bg,
                "top edge must have no grid dots"
            );
            assert_eq!(
                *exported.get_pixel(x, exported.height() - 1),
                bg,
                "bottom edge must have no grid dots"
            );
        }

        // Camera, selection, and UI chrome are restored cleanly in the same frame.
        let (camera_after, selection_after, toast, more_open) = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    (
                        v.edgeless_camera(),
                        v.edgeless_selection().clone(),
                        v.overlays().context_toast_message().map(str::to_string),
                        v.edgeless.authoring.open_sub_menu,
                    )
                })
            })
            .unwrap();
        assert_eq!(camera_after, camera_before);
        assert!(selection_after.contains("shape-a"));
        assert_eq!(toast.as_deref(), Some(COPY_SUCCESS_TOAST.t(Locale::En)));
        assert_eq!(more_open, None);
        let restored_snap = frame(&app, win, &hw);
        assert!(
            restored_snap
                .elements
                .contains_key("chrome.edgeless_toolbar")
        );
        assert!(
            restored_snap
                .elements
                .contains_key("edgeless.selection_box")
        );

        if let Ok(dir) = std::env::var("COPY_AS_IMAGE_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            let _ = before_canvas.save(dir.join("01_before_more_menu_and_overlap.png"));
            let _ = exported.save(dir.join("02_after_shape_exported.png"));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn copy_as_image_handles_frame_inset_note_connector_and_zoom_fit_restore() {
        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        // Add an overlapping unselected red shape over `frame-outer` (`[390,90,700,260]`).
        add_colored_shape(
            &app,
            win,
            "frame-overlap-red",
            "[560,120,120,120]",
            "#ff0000",
            310,
        );

        // 1. Single Frame export: margin = -2.0 trims frame border and includes child shapes.
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                view.edgeless_set_selection(["frame-outer".into()], cx);
            })
        })
        .unwrap();
        frame(&app, win, &hw);
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless_copy_as_image(window, cx);
            })
        })
        .unwrap();
        let (_, frame_img) = read_clipboard_png(&app);
        // `frame-outer` is 700x260, inset by -2px per side -> 696x256.
        assert!(
            (frame_img.width() as i32 - 696).abs() <= 2
                && (frame_img.height() as i32 - 256).abs() <= 2,
            "single frame export must apply -2px inset (~696x256), got {}x{}",
            frame_img.width(),
            frame_img.height()
        );
        assert_eq!(
            count_red_pixels(&frame_img),
            0,
            "unselected shape overlapping frame must be hidden"
        );
        assert!(
            count_dark_ink_pixels(&frame_img) > 120,
            "frame export must render child shapes and their labels"
        );

        // 2. Multi-select Note + Shape + Connector while zoomed out and panned off-center:
        //    camera temporarily fits to 1.0x, exports all text/strokes, and restores original camera.
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                view.set_edgeless_camera(-300.0, -250.0, 0.5, cx);
                view.edgeless_set_selection(
                    [
                        "note-main".into(),
                        "shape-a".into(),
                        "shape-b".into(),
                        "conn-1".into(),
                    ],
                    cx,
                );
            })
        })
        .unwrap();
        frame(&app, win, &hw);
        let zoomed_out_cam = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
            .unwrap();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless_copy_as_image(window, cx);
            })
        })
        .unwrap();
        let (_, combo_img) = read_clipboard_png(&app);
        // Union of note-main `[60,120,280,190]` + shape-a/b + conn-1 is ~750x190 + 40px margins.
        assert!(
            combo_img.width() >= 760 && combo_img.height() >= 210,
            "zoomed-out multi-select must fit to 1.0x before readback, got {}x{}",
            combo_img.width(),
            combo_img.height()
        );
        assert_eq!(count_red_pixels(&combo_img), 0);
        assert!(
            count_dark_ink_pixels(&combo_img) > 250,
            "exported Note + Shape + Connector PNG must contain real rendered text ink"
        );
        let restored_cam = app
            .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera()))
            .unwrap();
        assert_eq!(restored_cam, zoomed_out_cam);

        // 3. Mindmap single-node promotion collects the mindmap and all its node shapes.
        let keep = app
            .update(|cx| {
                win.update(cx, |v, _, _| {
                    let snap = v.page_snapshot().unwrap();
                    let sel = BTreeSet::from(["mm-c1".to_string()]);
                    resolve_target_and_descendants(snap, &sel)
                })
            })
            .unwrap();
        assert_eq!(keep.0, vec!["mm-1".to_string()]);
        for id in ["mm-1", "mm-root", "mm-c1", "mm-c2"] {
            assert!(keep.1.contains(id), "mindmap export must include {id}");
        }
        assert_eq!(
            WEB_UNAVAILABLE_TOAST.t(Locale::En),
            "The 'Copy as image' feature is only available on our desktop app"
        );

        if let Ok(dir) = std::env::var("COPY_AS_IMAGE_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            let _ = frame_img.save(dir.join("03_after_frame_exported.png"));
            let _ = combo_img.save(dir.join("04_after_note_shape_connector_exported.png"));
        }
    }
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn copy_as_image_keeps_both_ends_of_wide_selections_and_restores_camera() {
        for (width, height, right_x, right_color, right_channel) in [
            (400, 480, 4800, "#ff0000", 0),
            (800, 600, 12000, "#0000ff", 2),
        ] {
            let (_, app, win, hw) = start_edgeless_toolbar_view_sized(width, height);
            add_colored_shape(&app, win, "left", "[0,120,180,100]", "#ff0000", 320);
            add_colored_shape(
                &app,
                win,
                "right",
                &format!("[{right_x},120,180,100]"),
                right_color,
                321,
            );
            let before = app
                .update(|cx| {
                    win.update(cx, |view, _, cx| {
                        view.set_edgeless_camera(-20.0, 50.0, 0.5, cx);
                        view.edgeless_set_selection(["left".into(), "right".into()], cx);
                        view.edgeless_camera()
                    })
                })
                .unwrap();
            frame(&app, win, &hw);
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.edgeless_copy_as_image(window, cx);
                })
            })
            .unwrap();
            let (_, png) = read_clipboard_png(&app);
            if let Ok(dir) = std::env::var("COPY_AS_IMAGE_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                png.save(dir.join(format!("wide_selection_{width}.png")))
                    .unwrap();
            }
            for (left, channel) in [(true, 0), (false, right_channel)] {
                assert!(
                    png.enumerate_pixels().any(|(x, _, p)| {
                        (x < png.width() / 2) == left
                            && p[channel] > 200
                            && (0..3).all(|other| other == channel || p[other] < 70)
                    }),
                    "viewport {width}x{height}, right x={right_x}, PNG {}x{} lacks color in the {} half",
                    png.width(),
                    png.height(),
                    if left { "left" } else { "right" },
                );
            }
            let after = app
                .update(|cx| win.update(cx, |view, _, _| view.edgeless_camera()))
                .unwrap();
            assert_eq!(after, before);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn start_scaled_edgeless_view(
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> crate::edgeless::edgeless_toolbar_tests::ToolbarView {
        let platform = ui::HeadlessPlatform::new(width, height, scale_factor);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let doc = crate::edgeless::edgeless_toolbar_tests::build_edgeless_toolbar_test_doc();
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            crate::PlaygroundOptions {
                                theme: crate::theme::PlaygroundTheme::Light,
                                mode: crate::PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(doc, cx);
                        view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        (platform, app, win, hw)
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn copy_as_image_exports_present_key_frame_children_and_guards_cycles() {
        use blocksuite_playground_doc::schema::BlockSpec;

        let (_platform, app, win, hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(400, |page| {
                        page.add_block(
                            "frame-cycle-b",
                            BlockSpec::Frame {
                                title: "Cycle B".into(),
                                xywh: Some("[480,140,80,80]".into()),
                                presentation_index: None,
                            },
                            Some("surf"),
                            None,
                            400,
                        )?;
                        page.set_block_prop(
                            "frame-cycle-b",
                            "prop:childElementIds",
                            y_octo::SessionValue::Map(vec![(
                                "frame-mixed".into(),
                                y_octo::SessionValue::Any(y_octo::Any::True),
                            )]),
                            400,
                        )?;
                        page.add_block(
                            "frame-mixed",
                            BlockSpec::Frame {
                                title: "Mixed".into(),
                                xywh: Some("[400,100,280,220]".into()),
                                presentation_index: None,
                            },
                            Some("surf"),
                            None,
                            401,
                        )?;
                        for (id, xywh) in [
                            ("child-false", "[420,120,60,60]"),
                            ("child-one", "[500,120,60,60]"),
                            ("child-null", "[580,120,60,60]"),
                        ] {
                            page.add_surface_element(
                                "surf",
                                id,
                                "z9",
                                SurfaceElementSpec::Shape {
                                    shape_type: "rect".into(),
                                    xywh: xywh.into(),
                                    seed: 7,
                                    filled: true,
                                    text: None,
                                },
                                402,
                            )?;
                            for field in ["fillColor", "strokeColor"] {
                                page.set_surface_element_field(
                                    "surf",
                                    id,
                                    field,
                                    y_octo::SessionValue::Any(Any::String("#ff0000".into())),
                                    402,
                                )?;
                            }
                        }
                        page.set_block_prop(
                            "frame-mixed",
                            "prop:childElementIds",
                            y_octo::SessionValue::Map(vec![
                                ("child-false".into(), y_octo::SessionValue::Any(Any::False)),
                                (
                                    "child-one".into(),
                                    y_octo::SessionValue::Any(Any::Integer(1)),
                                ),
                                ("child-null".into(), y_octo::SessionValue::Any(Any::Null)),
                                (
                                    "missing-dangling".into(),
                                    y_octo::SessionValue::Any(Any::True),
                                ),
                                ("frame-mixed".into(), y_octo::SessionValue::Any(Any::True)),
                                (
                                    "frame-cycle-b".into(),
                                    y_octo::SessionValue::Any(Any::False),
                                ),
                            ]),
                            403,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                view.edgeless_set_selection(["frame-mixed".into()], cx);
            })
        })
        .unwrap();
        frame(&app, win, &hw);

        let (roots, keep) = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    let snap = view.page_snapshot().unwrap();
                    resolve_target_and_descendants(
                        snap,
                        &BTreeSet::from(["frame-mixed".to_string()]),
                    )
                })
            })
            .unwrap();
        assert_eq!(roots, vec!["frame-mixed".to_string()]);
        for live in [
            "frame-mixed",
            "frame-cycle-b",
            "child-false",
            "child-one",
            "child-null",
        ] {
            assert!(keep.contains(live), "expected {live} in keep_ids");
        }
        assert!(
            !keep.contains("missing-dangling"),
            "dangling IDs must be skipped"
        );

        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless_copy_as_image(window, cx);
            })
        })
        .unwrap();
        let (_, img) = read_clipboard_png(&app);
        assert!(
            count_red_pixels(&img) > 5_000,
            "Frame children with false/1/null values must render in export, got {} red pixels",
            count_red_pixels(&img)
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn copy_as_image_clamps_tiny_frames_across_dpi_and_preserves_clipboard_on_invalid_export() {
        use blocksuite_playground_doc::schema::BlockSpec;

        for scale in [1.0_f32, 1.5, 2.0] {
            let (_platform, app, win, hw) = start_scaled_edgeless_view(800, 600, scale);
            for (idx, (w, h, with_distant_child)) in [
                (8.0_f32, 8.0_f32, false),
                (5.0, 5.0, false),
                (4.0, 4.0, false),
                (3.0, 3.0, false),
                (100.0, 3.0, false),
                (3.0, 100.0, false),
                (3.0, 3.0, true),
            ]
            .into_iter()
            .enumerate()
            {
                let fid = format!("tiny-frame-{idx}");
                let child_id = format!("distant-child-{idx}");
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        let commit = view
                            .page_mut()
                            .unwrap()
                            .structural_edit(500 + idx as u64, |page| {
                                page.add_block(
                                    &fid,
                                    BlockSpec::Frame {
                                        title: "".into(),
                                        xywh: Some(format!("[100,100,{w},{h}]")),
                                        presentation_index: None,
                                    },
                                    Some("surf"),
                                    None,
                                    500 + idx as u64,
                                )?;
                                if with_distant_child {
                                    page.add_surface_element(
                                        "surf",
                                        &child_id,
                                        "z9",
                                        SurfaceElementSpec::Shape {
                                            shape_type: "rect".into(),
                                            xywh: "[4500,3200,80,80]".into(),
                                            seed: 9,
                                            filled: true,
                                            text: None,
                                        },
                                        500 + idx as u64,
                                    )?;
                                    page.set_block_prop(
                                        &fid,
                                        "prop:childElementIds",
                                        y_octo::SessionValue::Map(vec![(
                                            child_id.clone(),
                                            y_octo::SessionValue::Any(Any::True),
                                        )]),
                                        500 + idx as u64,
                                    )?;
                                }
                                Ok(())
                            })
                            .unwrap()
                            .unwrap();
                        view.did_edgeless_doc_commit(commit, cx);
                        view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
                        view.edgeless_set_selection([fid.clone()], cx);
                    })
                })
                .unwrap();
                frame(&app, win, &hw);
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.edgeless_copy_as_image(window, cx);
                    })
                })
                .unwrap();
                let (_, png) = read_clipboard_png(&app);
                assert!(
                    png.width() >= 1 && png.height() >= 1,
                    "scale {scale} frame {w}x{h} (distant={with_distant_child}) must export >= 1px, got {}x{}",
                    png.width(),
                    png.height()
                );
                let toast = app
                    .update(|cx| {
                        win.update(cx, |v, _, _| {
                            v.overlays().context_toast_message().map(str::to_string)
                        })
                    })
                    .unwrap();
                assert_eq!(toast.as_deref(), Some(COPY_SUCCESS_TOAST.t(Locale::En)));
            }

            // Sentinel clipboard item must remain untouched on zero-area Frame and offscreen crop.
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("sentinel-clipboard".into()));
            });
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .structural_edit(900, |page| {
                            page.add_block(
                                "zero-frame",
                                BlockSpec::Frame {
                                    title: "".into(),
                                    xywh: Some("[100,100,0,40]".into()),
                                    presentation_index: None,
                                },
                                Some("surf"),
                                None,
                                900,
                            )?;
                            Ok(())
                        })
                        .unwrap()
                        .unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    view.edgeless_set_selection(["zero-frame".into()], cx);
                })
            })
            .unwrap();
            frame(&app, win, &hw);
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.edgeless_copy_as_image(window, cx);
                })
            })
            .unwrap();
            let sentinel = app
                .update(|cx| cx.read_from_clipboard().and_then(|c| c.text()))
                .unwrap();
            assert_eq!(sentinel, "sentinel-clipboard");
            let toast = app
                .update(|cx| {
                    win.update(cx, |v, _, _| {
                        v.overlays().context_toast_message().map(str::to_string)
                    })
                })
                .unwrap();
            assert_eq!(toast.as_deref(), Some(COPY_FAILED_TOAST.t(Locale::En)));

            // Offscreen rect in crop_device_rect must return None.
            let offscreen_plan = CopyAsImagePlan {
                keep_ids: BTreeSet::new(),
                crop_bound: WorldRect::new(-500.0, -500.0, 20.0, 20.0),
                capture_camera: EdgelessCamera::default(),
                is_frame_selected: true,
                vp_origin: point(px(0.0), px(0.0)),
                vp_size: Size::new(px(800.0), px(600.0)),
            };
            assert_eq!(crop_device_rect(&offscreen_plan, scale, 800, 600), None);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn resolve_target_and_descendants_handles_large_frame_in_single_pass() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("large-copy", 72).unwrap();
        page.structural_edit(1, |p| {
            p.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)?;
            p.add_block(
                "note-large",
                BlockSpec::Note {
                    xywh: Some("[0,0,400,200]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            for i in 0..1024 {
                p.add_block(
                    &format!("p-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some("note-large"),
                    None,
                    1,
                )?;
            }
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            let mut entries = Vec::with_capacity(1025);
            for i in 0..1024 {
                let id = format!("sh-{i}");
                let val = if i % 2 == 0 { Any::True } else { Any::False };
                entries.push((id.clone(), SessionValue::Any(val)));
                p.add_surface_element(
                    "surf",
                    &id,
                    &format!("a{i:04}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[100,100,40,40]".into(),
                        seed: i,
                        filled: true,
                        text: None,
                    },
                    1,
                )?;
            }
            entries.push(("dangling-sh".into(), SessionValue::Any(Any::True)));
            p.add_block(
                "frame-large",
                BlockSpec::Frame {
                    title: "".into(),
                    xywh: Some("[50,50,2000,400]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-large",
                "prop:childElementIds",
                SessionValue::Map(entries),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = page.read_page_snapshot().unwrap();

        let (roots, keep) =
            resolve_target_and_descendants(&snapshot, &BTreeSet::from(["frame-large".to_string()]));
        assert_eq!(roots, vec!["frame-large".to_string()]);
        assert_eq!(keep.len(), 1025);
        assert!(keep.contains("frame-large"));
        assert!(keep.contains("sh-0"));
        assert!(keep.contains("sh-1023"));
        assert!(!keep.contains("dangling-sh"));
    }
}
