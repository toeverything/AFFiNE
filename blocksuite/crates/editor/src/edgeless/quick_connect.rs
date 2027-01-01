//! Four-way `auto-complete` quick-connect arrows for a single selected Edgeless `Shape`,
//! plus left/right `+` quick-create arrows for a single selected `Note` (aligned with
//! BlockSuite `edgeless-auto-complete.ts`: offset 22 px, gap 100, hover white disc + primary
//! solid arrow, and `300ms` ghost preview).

use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, Hsla, PathBuilder, Pixels, Point, canvas, div,
    point, prelude::*, px, size,
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessCamera, QuickConnectHoverState, SpatialItemInfo, SpatialItemKind,
    WorldRect, build_quick_connect_ghost_preview,
};

/// Cardinal direction of a quick-connect arrow around a selected `Shape` or `Note`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickConnectDirection {
    North,
    East,
    South,
    West,
}

impl QuickConnectDirection {
    pub const ALL: [Self; 4] = [Self::North, Self::East, Self::South, Self::West];
    pub const NOTE_DIRS: [Self; 2] = [Self::West, Self::East];

    /// Normalized `[0..1, 0..1]` port on the source shape facing this direction.
    pub fn source_port(self) -> [f64; 2] {
        match self {
            Self::North => [0.5, 0.0],
            Self::East => [1.0, 0.5],
            Self::South => [0.5, 1.0],
            Self::West => [0.0, 0.5],
        }
    }

    /// Normalized `[0..1, 0..1]` port on the cloned target shape facing back toward the source.
    pub fn target_port(self) -> [f64; 2] {
        self.opposite().source_port()
    }

    pub(super) fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::East => Self::West,
            Self::South => Self::North,
            Self::West => Self::East,
        }
    }

    /// World-space anchor point on the source shape's edge for this direction.
    pub fn source_world_anchor(self, rect: WorldRect, rotation: f32) -> (f32, f32) {
        let (cx, cy) = rect.center();
        let (x, y) = match self {
            Self::North => (cx, rect.y),
            Self::East => (rect.right(), cy),
            Self::South => (cx, rect.bottom()),
            Self::West => (rect.x, cy),
        };
        super::rotate_point_around(x, y, cx, cy, rotation)
    }

    /// Unit direction vector in screen/world coordinates.
    pub fn unit_vec(self) -> (f32, f32) {
        match self {
            Self::North => (0.0, -1.0),
            Self::East => (1.0, 0.0),
            Self::South => (0.0, 1.0),
            Self::West => (-1.0, 0.0),
        }
    }

    pub fn snapshot_id(self) -> &'static str {
        match self {
            Self::North => "edgeless.auto_complete.n",
            Self::East => "edgeless.auto_complete.e",
            Self::South => "edgeless.auto_complete.s",
            Self::West => "edgeless.auto_complete.w",
        }
    }
}

/// Screen-space offset from the selection box edge to the center of an auto-complete arrow pill.
pub const AUTO_COMPLETE_OFFSET_PX: f32 = 22.0;
/// Diameter of each auto-complete arrow pill in screen pixels.
pub const AUTO_COMPLETE_SIZE_PX: f32 = 24.0;
/// Default world-space gap between a source element and a quick-connect clone (`MAIN_GAP = 100`).
pub const QUICK_CONNECT_GAP_WORLD: f32 = 100.0;

/// Compute the world-space rectangle for an element cloned in `dir` from `source_rect`.
pub fn cloned_shape_world_rect(source_rect: WorldRect, dir: QuickConnectDirection) -> WorldRect {
    match dir {
        QuickConnectDirection::North => WorldRect::new(
            source_rect.x,
            source_rect.y - source_rect.h - QUICK_CONNECT_GAP_WORLD,
            source_rect.w,
            source_rect.h,
        ),
        QuickConnectDirection::East => WorldRect::new(
            source_rect.right() + QUICK_CONNECT_GAP_WORLD,
            source_rect.y,
            source_rect.w,
            source_rect.h,
        ),
        QuickConnectDirection::South => WorldRect::new(
            source_rect.x,
            source_rect.bottom() + QUICK_CONNECT_GAP_WORLD,
            source_rect.w,
            source_rect.h,
        ),
        QuickConnectDirection::West => WorldRect::new(
            source_rect.x - source_rect.w - QUICK_CONNECT_GAP_WORLD,
            source_rect.y,
            source_rect.w,
            source_rect.h,
        ),
    }
}

/// Compute the world-space rectangle for an element cloned in `dir` from `source_rect`,
/// stepping along the perpendicular axis if the default slot overlaps an existing canvas item
/// (shapes, notes, blocks, and brush or highlighter strokes; frames, groups, and connectors are
/// not obstacles).
pub fn cloned_shape_world_rect_avoiding(
    source_rect: WorldRect,
    dir: QuickConnectDirection,
    source_id: &str,
    rotation: f32,
    items: &[SpatialItemInfo],
) -> WorldRect {
    let mut base = cloned_shape_world_rect(source_rect, dir);
    let (cx, cy) = source_rect.center();
    let (bx, by) = base.center();
    let (x, y) = super::rotate_point_around(bx, by, cx, cy, rotation);
    base.x += x - bx;
    base.y += y - by;
    let obstacles: Vec<_> = items
        .iter()
        .filter(|item| {
            item.id != source_id
                && !matches!(
                    item.kind,
                    SpatialItemKind::Frame | SpatialItemKind::Group | SpatialItemKind::Connector
                )
        })
        .map(|item| super::rotated_bounds(item.rect, item.rotate_deg))
        .collect();
    let collides = |cand: WorldRect| {
        let cand = super::rotated_bounds(cand, rotation);
        obstacles.iter().any(|obstacle| obstacle.intersects(cand))
    };
    if !collides(base) {
        return base;
    }
    const STEP_GAP: f32 = 24.0;
    for step in 1..=8 {
        let s = step as f32;
        let offsets = match dir {
            QuickConnectDirection::East | QuickConnectDirection::West => [
                (0.0, s * (base.h + STEP_GAP)),
                (0.0, -s * (base.h + STEP_GAP)),
            ],
            QuickConnectDirection::North | QuickConnectDirection::South => [
                (s * (base.w + STEP_GAP), 0.0),
                (-s * (base.w + STEP_GAP), 0.0),
            ],
        };
        for (dx, dy) in offsets {
            let (dx, dy) = super::rotate_point_around(dx, dy, 0.0, 0.0, rotation);
            let cand = WorldRect::new(base.x + dx, base.y + dy, base.w, base.h);
            if !collides(cand) {
                return cand;
            }
        }
    }
    base
}

/// Screen-space center `(x, y)` of the auto-complete arrow pill for `dir` around `sel_box`.
pub fn auto_complete_arrow_center(
    single: &SpatialItemInfo,
    dir: QuickConnectDirection,
    camera: EdgelessCamera,
    vp_origin: Point<Pixels>,
) -> (f32, f32) {
    let (cx, cy) = single.rect.center();
    let (ax, ay) = match dir {
        QuickConnectDirection::North => (cx, single.rect.y),
        QuickConnectDirection::East => (single.rect.right(), cy),
        QuickConnectDirection::South => (cx, single.rect.bottom()),
        QuickConnectDirection::West => (single.rect.x, cy),
    };
    let (dx, dy) = dir.unit_vec();
    let ((wx, wy), (vx, vy)) = if single.rotate_deg.abs() < 1e-4 {
        ((ax, ay), (dx, dy))
    } else {
        let (s, c) = single.rotate_deg.to_radians().sin_cos();
        let ox = ax - cx;
        let oy = ay - cy;
        (
            (cx + ox * c - oy * s, cy + ox * s + oy * c),
            (dx * c - dy * s, dx * s + dy * c),
        )
    };
    let anchor = camera.world_to_screen(point(px(wx), px(wy)), vp_origin);
    (
        f32::from(anchor.x) + vx * AUTO_COMPLETE_OFFSET_PX,
        f32::from(anchor.y) + vy * AUTO_COMPLETE_OFFSET_PX,
    )
}

fn active_directions_for(
    single: &SpatialItemInfo,
    camera: EdgelessCamera,
) -> &'static [QuickConnectDirection] {
    if single.locked || single.in_mindmap {
        return &[];
    }
    match single.kind {
        SpatialItemKind::Shape => &QuickConnectDirection::ALL,
        SpatialItemKind::Note => {
            if camera.zoom >= 1.5 {
                &[QuickConnectDirection::East]
            } else {
                &QuickConnectDirection::NOTE_DIRS
            }
        }
        _ => &[],
    }
}

/// Hit-test quick-connect arrows around a single selected unlocked Shape (4 sides) or Note (L/R).
pub fn hit_test_auto_complete_arrow(
    single: &SpatialItemInfo,
    screen_pt: Point<Pixels>,
    vp_origin: Point<Pixels>,
    camera: EdgelessCamera,
) -> Option<QuickConnectDirection> {
    let dirs = active_directions_for(single, camera);
    if dirs.is_empty() {
        return None;
    }
    let sx = f32::from(screen_pt.x);
    let sy = f32::from(screen_pt.y);
    let hit_r = AUTO_COMPLETE_SIZE_PX * 0.75;
    for &dir in dirs {
        let (cx, cy) = auto_complete_arrow_center(single, dir, camera, vp_origin);
        if (sx - cx).hypot(sy - cy) <= hit_r {
            return Some(dir);
        }
    }
    None
}

/// Build the quick-connect arrows (and optional `300ms` ghost preview) around a selected Shape or Note.
#[allow(clippy::too_many_arguments)]
pub fn build_auto_complete_arrows(
    single: &SpatialItemInfo,
    painted_items: &[SpatialItemInfo],
    hover: Option<&QuickConnectHoverState>,
    now_ms: f64,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    brand: Hsla,
    icon_muted: Hsla,
    border_col: Hsla,
    panel_bg: Hsla,
) -> Vec<AnyElement> {
    let dirs = active_directions_for(single, camera);
    if dirs.is_empty() {
        return Vec::new();
    }
    let is_note = single.kind == SpatialItemKind::Note;
    let hovered_dir = hover
        .filter(|h| h.source_id == single.id)
        .map(|h| h.direction);
    let vp_origin = point(px(0.0), px(0.0));
    let half = AUTO_COMPLETE_SIZE_PX * 0.5;
    let mut out = Vec::with_capacity(dirs.len() + 1);

    if let Some(h) = hover
        && h.source_id == single.id
        && h.ghost_visible(now_ms)
        && let Some(ghost) = build_quick_connect_ghost_preview(
            single,
            painted_items,
            h.direction,
            camera,
            viewport_width,
            viewport_height,
            brand,
            panel_bg,
        )
    {
        out.push(ghost);
    }

    for &dir in dirs {
        let (cx, cy) = auto_complete_arrow_center(single, dir, camera, vp_origin);
        let lx = (cx - half).round();
        let ty = (cy - half).round();
        if lx < 0.0
            || ty < 0.0
            || lx + AUTO_COMPLETE_SIZE_PX > viewport_width
            || ty + AUTO_COMPLETE_SIZE_PX > viewport_height
        {
            continue;
        }
        let is_hovered = hovered_dir == Some(dir);
        let disc_bg = if is_hovered {
            Hsla::white()
        } else {
            panel_bg.opacity(0.82)
        };
        let disc_border = if is_hovered {
            brand.opacity(0.45)
        } else {
            border_col.opacity(0.7)
        };
        let glyph_col = if is_hovered { brand } else { icon_muted };
        let rotation = single.rotate_deg;
        let mut el = div()
            .absolute()
            .left(px(lx))
            .top(px(ty))
            .w(px(AUTO_COMPLETE_SIZE_PX))
            .h(px(AUTO_COMPLETE_SIZE_PX))
            .when(is_note, |el| {
                el.rounded(px(half))
                    .bg(disc_bg)
                    .border_1()
                    .border_color(disc_border)
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if is_note {
                            paint_plus_glyph(bounds, glyph_col, window);
                        } else {
                            paint_arrow(bounds, dir, rotation, glyph_col, window);
                        }
                    },
                )
                .w(px(14.0))
                .h(px(14.0)),
            );
        el = el.snapshot(
            ui::snap_id!("{}", dir.snapshot_id()),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
        out.push(el.into_any_element());
    }
    out
}

fn paint_plus_glyph(bounds: Bounds<Pixels>, color: Hsla, window: &mut ui::Window) {
    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
    let mut pb = PathBuilder::stroke(px(1.6));
    pb.move_to(point(px(cx - 4.0), px(cy)));
    pb.line_to(point(px(cx + 4.0), px(cy)));
    pb.move_to(point(px(cx), px(cy - 4.0)));
    pb.line_to(point(px(cx), px(cy + 4.0)));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn paint_arrow(
    bounds: Bounds<Pixels>,
    dir: QuickConnectDirection,
    rotation: f32,
    color: Hsla,
    window: &mut ui::Window,
) {
    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
    let (dx, dy) = dir.unit_vec();
    let (dx, dy) = super::rotate_point_around(dx, dy, 0.0, 0.0, rotation);
    let vertex = |along, across| {
        point(
            px(cx + along * dx - across * dy),
            px(cy + along * dy + across * dx),
        )
    };
    let mut path = PathBuilder::fill();
    path.move_to(vertex(7.0, 0.0));
    for (along, across) in [
        (0.0, 6.0),
        (0.0, 2.5),
        (-6.0, 2.5),
        (-6.0, -2.5),
        (0.0, -2.5),
        (0.0, -6.0),
    ] {
        path.line_to(vertex(along, across));
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Paint a live connector preview polyline with optional snapped-endpoint rings.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_connector_preview(
    mode: blocksuite_playground_doc::read::ConnectorMode,
    source_id: Option<&str>,
    source_port: Option<[f64; 2]>,
    source_world: (f32, f32),
    target_id: Option<&str>,
    target_port: Option<[f64; 2]>,
    target_world: (f32, f32),
    highlight_start: bool,
    highlight_end: bool,
    items: &[super::SpatialItemInfo],
    camera: EdgelessCamera,
    vp_origin: Point<Pixels>,
    brand: Hsla,
    white: Hsla,
) -> AnyElement {
    let pts_screen: Vec<Point<Pixels>> = crate::surface::preview_connector_polyline(
        mode,
        source_id,
        source_port,
        source_world,
        target_id,
        target_port,
        target_world,
        items,
    )
    .into_iter()
    .map(|(wx, wy)| camera.world_to_screen(point(px(wx), px(wy)), vp_origin))
    .collect();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if pts_screen.len() < 2 {
                return;
            }
            let (Some(&first_raw), Some(&last_raw)) = (pts_screen.first(), pts_screen.last())
            else {
                return;
            };
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let mut pb = PathBuilder::stroke(px(2.0));
            let first = point(
                px(ox + f32::from(first_raw.x)),
                px(oy + f32::from(first_raw.y)),
            );
            pb.move_to(first);
            for p in &pts_screen[1..] {
                pb.line_to(point(px(ox + f32::from(p.x)), px(oy + f32::from(p.y))));
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, brand);
            }
            let last = point(
                px(ox + f32::from(last_raw.x)),
                px(oy + f32::from(last_raw.y)),
            );
            for (pt, highlight) in [(first, highlight_start), (last, highlight_end)] {
                if highlight {
                    let ring = Bounds::new(
                        point(pt.x - px(5.0), pt.y - px(5.0)),
                        size(px(10.0), px(10.0)),
                    );
                    window.paint_quad(ui::quad(
                        ring,
                        Corners::all(px(5.0)),
                        white,
                        Edges::all(px(2.0)),
                        brand,
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloned_shape_world_rect_places_all_four_directions_with_gap() {
        let src = WorldRect::new(100.0, 200.0, 120.0, 80.0);
        let cases = [
            (QuickConnectDirection::North, (100.0, 20.0)),
            (QuickConnectDirection::East, (320.0, 200.0)),
            (QuickConnectDirection::South, (100.0, 380.0)),
            (QuickConnectDirection::West, (-120.0, 200.0)),
        ];
        for (dir, (ex, ey)) in cases {
            let r = cloned_shape_world_rect(src, dir);
            assert_eq!((r.x, r.y, r.w, r.h), (ex, ey, 120.0, 80.0));
        }
    }

    #[test]
    fn clone_placement_matches_reference_for_twelve_obstacle_scenes() {
        for rotation in [0.0, 37.5, -90.0] {
            for direction in QuickConnectDirection::ALL {
                let source = WorldRect::new(17.0, -84.0, 120.0, 60.0);
                let base =
                    cloned_shape_world_rect_avoiding(source, direction, "source", rotation, &[]);
                let offset = match direction {
                    QuickConnectDirection::East | QuickConnectDirection::West => (0.0, 84.0),
                    QuickConnectDirection::North | QuickConnectDirection::South => (144.0, 0.0),
                };
                let (dx, dy) =
                    super::super::rotate_point_around(offset.0, offset.1, 0.0, 0.0, rotation);
                let obstacle = |id: &str, kind, rect: WorldRect| SpatialItemInfo {
                    id: id.into(),
                    kind,
                    shape_type: None,
                    surface_id: None,
                    rect: WorldRect::new(rect.center().0 - 5.0, rect.center().1 - 2.0, 10.0, 4.0),
                    rotate_deg: -28.0,
                    index: "a0".into(),
                    scale: 1.0,
                    stroke_width: 2.0,
                    polyline: Vec::new(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: None,
                    locked: false,
                    in_mindmap: false,
                    is_mindmap_container: false,
                };
                let forward = WorldRect::new(base.x + dx, base.y + dy, base.w, base.h);
                let backward = WorldRect::new(base.x - dx, base.y - dy, base.w, base.h);
                let items = [
                    obstacle("brush", SpatialItemKind::Brush, base),
                    obstacle("note", SpatialItemKind::Note, forward),
                    obstacle("source", SpatialItemKind::Shape, backward),
                    obstacle("frame", SpatialItemKind::Frame, backward),
                    obstacle("group", SpatialItemKind::Group, backward),
                    obstacle("connector", SpatialItemKind::Connector, backward),
                ];
                assert_eq!(
                    cloned_shape_world_rect_avoiding(source, direction, "source", rotation, &items),
                    backward,
                    "{rotation} {direction:?}",
                );
            }
        }
    }

    #[test]
    fn auto_complete_arrow_center_matches_rotated_world_anchor_across_angles() {
        let camera = EdgelessCamera {
            pan_x: 200.0,
            pan_y: 150.0,
            zoom: 1.5,
        };
        let vp_origin = point(px(12.0), px(28.0));
        let mut item = SpatialItemInfo {
            id: "s1".into(),
            kind: SpatialItemKind::Shape,
            shape_type: None,
            surface_id: None,
            rect: WorldRect::new(100.0, 120.0, 160.0, 90.0),
            rotate_deg: 0.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        };
        for deg in [0.0_f32, 37.5, -90.0, 180.0] {
            item.rotate_deg = deg;
            for dir in QuickConnectDirection::ALL {
                let got = auto_complete_arrow_center(&item, dir, camera, vp_origin);
                let (x, y) = dir.source_world_anchor(item.rect, deg);
                let anchor = camera.world_to_screen(point(px(x), px(y)), vp_origin);
                let (dx, dy) = dir.unit_vec();
                let (rx, ry) = crate::edgeless::rotate_point_around(dx, dy, 0.0, 0.0, deg);
                let want = (
                    f32::from(anchor.x) + rx * AUTO_COMPLETE_OFFSET_PX,
                    f32::from(anchor.y) + ry * AUTO_COMPLETE_OFFSET_PX,
                );
                assert!(
                    (got.0 - want.0).abs() <= 1e-4 && (got.1 - want.1).abs() <= 1e-4,
                    "deg={deg} dir={dir:?}: got={got:?} want={want:?}"
                );
            }
        }
    }
}
