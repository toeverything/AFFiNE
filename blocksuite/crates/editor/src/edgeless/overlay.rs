//! Screen-space selection frame, handles, marquee, live creation previews, and inline label editor overlay.

use ui::{
    AnyElement, Bounds, Hsla, PathBuilder, Pixels, Point, canvas, div, point, prelude::*, px, size,
};

use crate::i18n::Locale;
use crate::theme::{Palette, PlaygroundTheme};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, EdgelessGesture, HandleKind,
    ResizeMode, SnapGuideLine, SpatialItemKind, build_connector_preview,
    compute_edgeless_drag_snap, constrain_shift_square, format_rotation_hud, format_size_hud,
    hovered_frame_for_drag, normalized_rect,
    overlay_label::build_inline_label_editor_overlay,
    overlay_outline::{paint_dashed_region_outline, paint_hover_outline, paint_rect_outline},
    rotate_point_around,
};

/// Screen-space selection frame, 8 resize handles, rotation handle, connector endpoint handles,
/// Edgeless `2×3` `gfx` drag handle, marquee box, live creation previews, and inline label editor overlay.
#[allow(clippy::too_many_arguments)]
pub fn build_edgeless_authoring_overlay(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    window: &ui::Window,
    is_editing_page_note: bool,
) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    let vp_origin = point(px(0.0), px(0.0));
    let brand = palette.brand;
    let white = Hsla::white();

    elements.extend(super::mindmap_controls::mindmap_control_elements(
        authoring,
        camera,
        super::WorldRect::new(0.0, 0.0, viewport_width, viewport_height),
        theme,
    ));

    let region_active = authoring.pinned_region.is_some()
        || matches!(
            authoring.gesture,
            Some(EdgelessGesture::RegionSelect { .. })
        );

    if !region_active && let Some(index) = authoring.hovered_outline_index() {
        elements.push(paint_hover_outline(
            camera,
            authoring.painted_items.clone(),
            index,
            brand,
        ));
    }

    if !region_active && let Some(sel_box) = authoring.selection_world_box() {
        let tl = camera.world_to_screen(point(px(sel_box.x), px(sel_box.y)), vp_origin);
        let br =
            camera.world_to_screen(point(px(sel_box.right()), px(sel_box.bottom())), vp_origin);
        let x0 = f32::from(tl.x);
        let y0 = f32::from(tl.y);
        let x1 = f32::from(br.x);
        let y1 = f32::from(br.y);
        let w = (x1 - x0).max(2.0);
        let h = (y1 - y0).max(2.0);

        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        let single = authoring.single_selected();
        let single_rotatable = single.filter(|s| authoring.can_rotate(s));
        let rot_deg = authoring.single_selected_live_rotate_deg();

        let is_single_connector = single.is_some_and(|s| s.kind == SpatialItemKind::Connector);
        let hide_selection_box = is_editing_page_note
            || is_single_connector
            || authoring
                .label_editor()
                .is_some_and(|ed| matches!(ed.target, super::LabelTarget::Connector { .. }));
        let visible_box =
            x0 >= 0.0 && y0 >= 0.0 && x0 + w <= viewport_width && y0 + h <= viewport_height;
        if !hide_selection_box {
            let painted_outline = rot_deg.abs() > 1e-3;
            if painted_outline {
                elements.push(paint_rect_outline(camera, sel_box, rot_deg, 2.0, brand));
            }
            let mut box_el = div()
                .absolute()
                .left(px(x0))
                .top(px(y0))
                .w(px(w))
                .h(px(h))
                .when(!painted_outline, |el| el.border_color(brand).border_2());
            if visible_box {
                box_el = box_el.snapshot(
                    ui::snap_id!("edgeless.selection_box"),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                );
            }
            if painted_outline {
                elements.extend(ui::harness::snapshot_children(|boxes| {
                    if visible_box {
                        boxes.push(box_el.into_any_element());
                    }
                }));
            } else {
                elements.push(box_el.into_any_element());
            }
        }

        if authoring.inline_edit.is_none() && !authoring.selection_is_locked() {
            // Circular endpoint drag handles for a single selected connector.
            if let Some(single) = authoring.single_selected()
                && single.kind == SpatialItemKind::Connector
                && single.polyline.len() >= 2
                && let (Some(&start_pt), Some(&end_pt)) =
                    (single.polyline.first(), single.polyline.last())
            {
                let endpoints = [
                    (HandleKind::ConnectorStart, start_pt),
                    (HandleKind::ConnectorEnd, end_pt),
                ];
                for (kind, (wx, wy)) in endpoints {
                    let sp = camera.world_to_screen(point(px(wx), px(wy)), vp_origin);
                    let lx = (f32::from(sp.x) - 5.0).round();
                    let ty = (f32::from(sp.y) - 5.0).round();
                    let mut h_el = div()
                        .absolute()
                        .left(px(lx))
                        .top(px(ty))
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded(px(5.0))
                        .bg(white)
                        .border_2()
                        .border_color(brand);
                    if lx >= 0.0
                        && ty >= 0.0
                        && lx + 10.0 <= viewport_width
                        && ty + 10.0 <= viewport_height
                    {
                        h_el = h_el.snapshot(
                            ui::snap_id!("{}", kind.snapshot_id()),
                            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                        );
                    }
                    elements.push(h_el.into_any_element());
                }
            }

            let handle_fill = if theme.mode() == ui_tokens::ThemeMode::Dark {
                palette.panel
            } else {
                white
            };
            let resize_mode = authoring.selection_resize_mode();
            let corner_coords = [
                (HandleKind::NW, x0, y0),
                (HandleKind::NE, x1, y0),
                (HandleKind::SE, x1, y1),
                (HandleKind::SW, x0, y1),
            ];
            for (kind, hx, hy) in corner_coords {
                if !resize_mode.allows_handle(kind) {
                    continue;
                }
                let (hx, hy) = rotate_point_around(hx, hy, mx, my, rot_deg);
                let lx = (hx - 6.0).round();
                let ty = (hy - 6.0).round();
                let mut h_el = div()
                    .absolute()
                    .left(px(lx))
                    .top(px(ty))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded(px(6.0))
                    .bg(handle_fill)
                    .border_2()
                    .border_color(brand);
                if lx >= 0.0
                    && ty >= 0.0
                    && lx + 12.0 <= viewport_width
                    && ty + 12.0 <= viewport_height
                {
                    h_el = h_el.snapshot(
                        ui::snap_id!("{}", kind.snapshot_id()),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    );
                }
                elements.push(h_el.into_any_element());
            }

            // Edge-only mode (Note): subtle vertical pill handles on left/right midpoints;
            // other modes keep full-edge hit zones transparent to match BlockSuite `.transparent-handle`.
            if resize_mode == ResizeMode::Edge {
                for (kind, hx, hy) in [(HandleKind::W, x0, my), (HandleKind::E, x1, my)] {
                    let (hx, hy) = rotate_point_around(hx, hy, mx, my, rot_deg);
                    let lx = (hx - 3.0).round();
                    let ty = (hy - 11.0).round();
                    let mut h_el = div()
                        .absolute()
                        .left(px(lx))
                        .top(px(ty))
                        .w(px(6.0))
                        .h(px(22.0))
                        .rounded(px(3.0))
                        .bg(handle_fill)
                        .border_2()
                        .border_color(brand);
                    if lx >= 0.0
                        && ty >= 0.0
                        && lx + 6.0 <= viewport_width
                        && ty + 22.0 <= viewport_height
                    {
                        h_el = h_el.snapshot(
                            ui::snap_id!("{}", kind.snapshot_id()),
                            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                        );
                    }
                    elements.push(h_el.into_any_element());
                }
            }

            // Invisible 12px outer-corner rotation hit zones (replacing legacy top protruding knob).
            if single_rotatable.is_some() {
                elements.extend(ui::harness::snapshot_children(|zones| {
                    let rotate_zones = [
                        ("edgeless.handle.rotate_nw", x0 - 12.0, y0 - 12.0),
                        (HandleKind::Rotate.snapshot_id(), x1 + 12.0, y0 - 12.0),
                        ("edgeless.handle.rotate_se", x1 + 12.0, y1 + 12.0),
                        ("edgeless.handle.rotate_sw", x0 - 12.0, y1 + 12.0),
                    ];
                    for (snap_id, zx, zy) in rotate_zones {
                        let (rzx, rzy) = rotate_point_around(zx, zy, mx, my, rot_deg);
                        let rx = (rzx - 6.0).round();
                        let ry = (rzy - 6.0).round();
                        if rx >= 0.0
                            && ry >= 0.0
                            && rx + 12.0 <= viewport_width
                            && ry + 12.0 <= viewport_height
                        {
                            zones.push(
                                div()
                                    .absolute()
                                    .left(px(rx))
                                    .top(px(ry))
                                    .w(px(12.0))
                                    .h(px(12.0))
                                    .snapshot(
                                        ui::snap_id!("{snap_id}"),
                                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                                    )
                                    .into_any_element(),
                            );
                        }
                    }
                }));
            }

            // Four-way `auto-complete` quick-connect arrows around a single selected unlocked Shape
            // (and left/right `+` arrows on a single selected unlocked Note), plus 300ms ghost preview.
            if authoring.gesture.is_none()
                && let Some(single) = authoring.single_selected()
                && matches!(single.kind, SpatialItemKind::Shape | SpatialItemKind::Note)
                && !single.in_mindmap
            {
                elements.extend(super::build_auto_complete_arrows(
                    single,
                    &authoring.painted_items,
                    authoring.quick_connect_hover.as_ref(),
                    authoring.last_frame_now_ms,
                    camera,
                    viewport_width,
                    viewport_height,
                    brand,
                    palette.icon,
                    palette.border,
                    palette.panel,
                ));
            }
        }

        // 2x3 6-dot 14px Edgeless gfx drag handle for Note / Frame / EdgelessText.
        if !is_editing_page_note
            && let Some(single) = authoring.single_selected()
            && single.kind.has_gfx_drag_handle()
        {
            let hx = (x0 - 20.0)
                .clamp(4.0, (viewport_width - 18.0).max(4.0))
                .round();
            let hy = y0.clamp(4.0, (viewport_height - 28.0).max(4.0)).round();
            let dots_color = theme
                .css_var("--affine-v2-icon-secondary")
                .unwrap_or(palette.icon);
            let pill_bg = theme
                .css_var("--affine-v2-layer-background-hoverOverlay")
                .unwrap_or(palette.hover);
            let mut dh = div()
                .absolute()
                .left(px(hx))
                .top(px(hy))
                .w(px(14.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .bg(pill_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            for row in 0..3 {
                                for col in 0..2 {
                                    let dot = Bounds::new(
                                        point(
                                            bounds.origin.x + px(col as f32 * 5.0),
                                            bounds.origin.y + px(row as f32 * 5.0),
                                        ),
                                        size(px(3.0), px(3.0)),
                                    );
                                    window.paint_quad(
                                        ui::fill(dot, dots_color).corner_radii(px(1.5)),
                                    );
                                }
                            }
                        },
                    )
                    .w(px(8.0))
                    .h(px(13.0)),
                );
            if hx >= 0.0 && hy >= 0.0 && hx + 14.0 <= viewport_width && hy + 24.0 <= viewport_height
            {
                dh = dh.snapshot(
                    ui::snap_id!("{}", HandleKind::DragHandle.snapshot_id()),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                );
            }
            elements.push(dh.into_any_element());
        }

        // Compact live W x H or angle HUD capsule during ResizeSelection / RotateSelection.
        let hud_label = match &authoring.gesture {
            Some(EdgelessGesture::ResizeSelection { .. }) => {
                Some(format_size_hud(sel_box.w, sel_box.h))
            }
            Some(EdgelessGesture::RotateSelection { current_rotate, .. }) => {
                Some(format_rotation_hud(*current_rotate))
            }
            _ => None,
        };
        if let Some(label) = hud_label {
            let hud_x = (mx - 38.0).clamp(6.0, (viewport_width - 82.0).max(6.0));
            let hud_y = (y1 + 10.0).clamp(6.0, (viewport_height - 28.0).max(6.0));
            elements.push(
                div()
                    .absolute()
                    .left(px(hud_x.round()))
                    .top(px(hud_y.round()))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(palette.text_primary.opacity(0.86))
                    .text_size(px(11.0))
                    .text_color(palette.background)
                    .snapshot(
                        ui::snap_id!("edgeless.transform_hud"),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    )
                    .snapshot_text(&label)
                    .child(label)
                    .into_any_element(),
            );
        }
    }

    if let Some(EdgelessGesture::DragSelection {
        start_world,
        current_world,
        initial,
        ..
    }) = &authoring.gesture
        && (current_world.0 - start_world.0).hypot(current_world.1 - start_world.1) >= 1.0
    {
        if let Some(frame_id) =
            hovered_frame_for_drag(&authoring.painted_items, authoring.gesture.as_ref())
            && let Some(frame) = authoring.painted_items.iter().find(|i| i.id == frame_id)
        {
            let ftl = camera.world_to_screen(point(px(frame.rect.x), px(frame.rect.y)), vp_origin);
            let fbr = camera.world_to_screen(
                point(px(frame.rect.right()), px(frame.rect.bottom())),
                vp_origin,
            );
            let fx = f32::from(ftl.x);
            let fy = f32::from(ftl.y);
            let fw = (f32::from(fbr.x) - fx).max(2.0);
            let fh = (f32::from(fbr.y) - fy).max(2.0);
            elements.push(
                div()
                    .absolute()
                    .left(px(fx))
                    .top(px(fy))
                    .w(px(fw))
                    .h(px(fh))
                    .rounded(px(8.0))
                    .border_2()
                    .border_color(brand)
                    .bg(brand.opacity(0.06))
                    .snapshot(
                        ui::snap_id!("edgeless.frame_drop_highlight"),
                        Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                    )
                    .into_any_element(),
            );
        }
        if let Some(sel_box) = authoring.selection_world_box() {
            let dragged: std::collections::BTreeSet<&str> =
                initial.iter().map(|i| i.id.as_str()).collect();
            let snap = compute_edgeless_drag_snap(
                &authoring.painted_items,
                &dragged,
                sel_box,
                1.5 / camera.zoom.max(0.1),
            );
            let guide_color: Hsla = ui::rgba(0xf43f5eff).into();
            for (i, guide) in snap.guides.into_iter().enumerate() {
                match guide {
                    SnapGuideLine::Vertical { x, y0, y1 } => {
                        let p0 = camera.world_to_screen(point(px(x), px(y0)), vp_origin);
                        let p1 = camera.world_to_screen(point(px(x), px(y1)), vp_origin);
                        let sy0 = f32::from(p0.y).min(f32::from(p1.y));
                        let sh = (f32::from(p1.y) - f32::from(p0.y)).abs().max(2.0);
                        elements.push(
                            div()
                                .absolute()
                                .left(px(f32::from(p0.x).round()))
                                .top(px(sy0.round()))
                                .w(px(1.0))
                                .h(px(sh.round()))
                                .bg(guide_color)
                                .snapshot(
                                    ui::snap_id!("edgeless.snap_guideline.{i}"),
                                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                                )
                                .into_any_element(),
                        );
                    }
                    SnapGuideLine::Horizontal { y, x0, x1 } => {
                        let p0 = camera.world_to_screen(point(px(x0), px(y)), vp_origin);
                        let p1 = camera.world_to_screen(point(px(x1), px(y)), vp_origin);
                        let sx0 = f32::from(p0.x).min(f32::from(p1.x));
                        let sw = (f32::from(p1.x) - f32::from(p0.x)).abs().max(2.0);
                        elements.push(
                            div()
                                .absolute()
                                .left(px(sx0.round()))
                                .top(px(f32::from(p0.y).round()))
                                .w(px(sw.round()))
                                .h(px(1.0))
                                .bg(guide_color)
                                .snapshot(
                                    ui::snap_id!("edgeless.snap_guideline.{i}"),
                                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                                )
                                .into_any_element(),
                        );
                    }
                }
            }
        }
    }

    match &authoring.gesture {
        Some(EdgelessGesture::RegionSelect {
            start_world,
            current_world,
            ..
        }) => {
            let r = normalized_rect(*start_world, *current_world);
            elements.push(paint_dashed_region_outline(
                camera,
                r,
                viewport_width,
                viewport_height,
                brand,
            ));
        }
        Some(EdgelessGesture::Marquee {
            start_world,
            current_world,
        }) => {
            let r = normalized_rect(*start_world, *current_world);
            let tl = camera.world_to_screen(point(px(r.x), px(r.y)), vp_origin);
            let br = camera.world_to_screen(point(px(r.right()), px(r.bottom())), vp_origin);
            let x = f32::from(tl.x).max(0.0);
            let y = f32::from(tl.y).max(0.0);
            let w = (f32::from(br.x).min(viewport_width) - x).max(1.0);
            let h = (f32::from(br.y).min(viewport_height) - y).max(1.0);
            let mut mq = div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .bg(brand.opacity(0.12))
                .border_1()
                .border_color(brand);
            if x >= 0.0 && y >= 0.0 && x + w <= viewport_width && y + h <= viewport_height {
                mq = mq.snapshot(
                    ui::snap_id!("edgeless.marquee"),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                );
            }
            elements.push(mq.into_any_element());
        }
        Some(EdgelessGesture::CreateShape {
            start_world,
            current_world,
            shift,
            ..
        }) => {
            let r = if *shift {
                constrain_shift_square(*start_world, *current_world)
            } else {
                normalized_rect(*start_world, *current_world)
            };
            elements.push(build_creation_rect_preview(r, camera, vp_origin, brand));
        }
        Some(EdgelessGesture::CreateFrame {
            start_world,
            current_world,
        })
        | Some(EdgelessGesture::CreateNote {
            start_world,
            current_world,
        }) => {
            let r = normalized_rect(*start_world, *current_world);
            elements.push(build_creation_rect_preview(r, camera, vp_origin, brand));
        }
        Some(EdgelessGesture::CreateConnector {
            mode,
            source_id,
            source_port,
            source_world,
            current_world,
            target_id,
            target_port,
            target_world,
        }) => {
            let dst = target_world.unwrap_or(*current_world);
            elements.push(build_connector_preview(
                *mode,
                source_id.as_deref(),
                *source_port,
                *source_world,
                target_id.as_deref(),
                *target_port,
                dst,
                true,
                target_world.is_some(),
                &authoring.painted_items,
                camera,
                vp_origin,
                brand,
                white,
            ));
        }
        Some(EdgelessGesture::DragConnectorEndpoint {
            is_start,
            mode,
            fixed_id,
            fixed_port,
            fixed_world,
            current_world,
            snap_id,
            snap_port,
            snap_world,
            ..
        }) => {
            let moving_world = snap_world.unwrap_or(*current_world);
            let (s_id, s_port, s_world, t_id, t_port, t_world, s_ring, t_ring) = if *is_start {
                (
                    snap_id.as_deref(),
                    *snap_port,
                    moving_world,
                    fixed_id.as_deref(),
                    *fixed_port,
                    *fixed_world,
                    snap_world.is_some(),
                    true,
                )
            } else {
                (
                    fixed_id.as_deref(),
                    *fixed_port,
                    *fixed_world,
                    snap_id.as_deref(),
                    *snap_port,
                    moving_world,
                    true,
                    snap_world.is_some(),
                )
            };
            elements.push(build_connector_preview(
                *mode,
                s_id,
                s_port,
                s_world,
                t_id,
                t_port,
                t_world,
                s_ring,
                t_ring,
                &authoring.painted_items,
                camera,
                vp_origin,
                brand,
                white,
            ));
        }
        Some(EdgelessGesture::QuickConnect {
            source_id,
            direction,
            source_world,
            current_world,
            target_id,
            target_port,
            target_world,
            dragged,
            ..
        }) if *dragged => {
            let end_w = target_world.unwrap_or(*current_world);
            elements.push(build_connector_preview(
                authoring.props.connector_mode(),
                Some(source_id.as_str()),
                Some(direction.source_port()),
                *source_world,
                target_id.as_deref(),
                *target_port,
                end_w,
                true,
                target_id.is_some(),
                &authoring.painted_items,
                camera,
                vp_origin,
                brand,
                white,
            ));
        }
        Some(EdgelessGesture::DrawStroke {
            highlighter,
            points_world,
        }) if points_world.len() >= 2 => {
            let pts: Vec<Point<Pixels>> = points_world
                .iter()
                .map(|&(wx, wy)| {
                    camera.world_to_screen(point(px(wx as f32), px(wy as f32)), vp_origin)
                })
                .collect();
            let (pen_color, stroke_w) = authoring.props.pen(*highlighter);
            let width = (stroke_w as f32 * camera.zoom).max(if *highlighter { 4.0 } else { 2.0 });
            let color = theme
                .resolve_color_value(&pen_color.to_color_value())
                .unwrap_or(palette.text_primary);
            elements.push(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let mut pb = PathBuilder::stroke(px(width));
                        pb.move_to(point(
                            px(ox + f32::from(pts[0].x)),
                            px(oy + f32::from(pts[0].y)),
                        ));
                        for p in &pts[1..] {
                            pb.line_to(point(px(ox + f32::from(p.x)), px(oy + f32::from(p.y))));
                        }
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, color);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .into_any_element(),
            );
        }
        Some(EdgelessGesture::Erase { trail_world, .. }) => {
            elements.push(super::eraser::build_eraser_overlay(trail_world, camera));
        }
        _ => {}
    }

    if let Some(editor) = authoring.label_editor()
        && let Some(el) = build_inline_label_editor_overlay(
            editor,
            camera,
            vp_origin,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            window,
        )
    {
        elements.push(el);
    }

    if let Some(EdgelessGesture::DragMindmapBranch(drag)) = &authoring.gesture
        && let Some(indicator) = super::mindmap_drag::mindmap_drop_indicator(drag, camera, brand)
    {
        elements.push(indicator);
    }
    if let Some(pinned) = authoring.pinned_region
        && !matches!(
            authoring.gesture,
            Some(EdgelessGesture::RegionSelect { .. })
        )
    {
        elements.push(paint_dashed_region_outline(
            camera,
            pinned.world_rect(),
            viewport_width,
            viewport_height,
            brand,
        ));
    }

    if let Some(panel) = &authoring.auto_complete_panel {
        elements.extend(super::quick_connect_panel::build_auto_complete_panel(
            panel,
            authoring.props.resolved(),
            camera,
            (viewport_width, viewport_height),
            locale,
            theme,
            window,
        ));
    }
    elements
}

fn build_creation_rect_preview(
    r: super::WorldRect,
    camera: EdgelessCamera,
    vp_origin: Point<Pixels>,
    brand: Hsla,
) -> AnyElement {
    let tl = camera.world_to_screen(point(px(r.x), px(r.y)), vp_origin);
    let br = camera.world_to_screen(point(px(r.right()), px(r.bottom())), vp_origin);
    let x = f32::from(tl.x);
    let y = f32::from(tl.y);
    let w = (f32::from(br.x) - x).max(2.0);
    let h = (f32::from(br.y) - y).max(2.0);
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .bg(brand.opacity(0.08))
        .border_1()
        .border_color(brand)
        .rounded(px(4.0))
        .into_any_element()
}
