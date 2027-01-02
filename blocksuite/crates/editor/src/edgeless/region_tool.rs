//! Domain-neutral Edgeless custom region-selection tool specification, dispatch payloads,
//! pinned region highlight state, and visible element intersection hit-testing.

use std::collections::HashSet;

use ui::{Bounds, Pixels};

use crate::i18n::Locale;

use super::{SpatialItemInfo, SpatialItemKind, WorldRect, rotated_bounds};

/// Prefix required for every contributed region tool identifier.
pub const REGION_TOOL_ID_PREFIX: &str = "contrib.";

/// Specification for a host-contributed Edgeless region-selection tool button.
#[derive(Clone, Copy, Debug)]
pub struct EdgelessRegionToolSpec {
    /// Stable tool identifier; MUST start with `"contrib."` with a non-empty suffix.
    pub id: &'static str,
    /// Fallback English tooltip / accessibility label (non-empty).
    pub label: &'static str,
    /// Optional runtime locale resolver so shell language switch updates tooltip live.
    pub label_in: Option<fn(Locale) -> &'static str>,
    /// Stable unique cache key for the inline monochrome `<svg>` icon (non-empty, namespaced).
    pub icon_key: &'static str,
    /// Complete monochrome `<svg ...>...</svg>` XML (non-empty), painted via `IconPaint::inline_svg`.
    pub icon_svg: &'static str,
    /// Optional display-only shortcut hint when host binds a matching shortcut.
    pub shortcut_hint: Option<&'static str>,
    /// Allow initiating a region drag via secondary (right) mouse button from Select mode.
    pub allow_right_button_drag: bool,
    /// Allow initiating a region drag via primary modifier (`Cmd` on macOS, `Ctrl` elsewhere)
    /// plus left mouse button drag on empty canvas from Select mode.
    pub allow_primary_modifier_drag: bool,
}

impl PartialEq for EdgelessRegionToolSpec {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.label == other.label
            && match (self.label_in, other.label_in) {
                (Some(a), Some(b)) => std::ptr::fn_addr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.icon_key == other.icon_key
            && self.icon_svg == other.icon_svg
            && self.shortcut_hint == other.shortcut_hint
            && self.allow_right_button_drag == other.allow_right_button_drag
            && self.allow_primary_modifier_drag == other.allow_primary_modifier_drag
    }
}

impl Eq for EdgelessRegionToolSpec {}

impl EdgelessRegionToolSpec {
    /// Returns `true` when every required field is non-empty and `id` has a valid `"contrib."` prefix.
    pub fn is_valid(&self) -> bool {
        self.id
            .strip_prefix(REGION_TOOL_ID_PREFIX)
            .is_some_and(|suffix| !suffix.is_empty())
            && !self.label.is_empty()
            && !self.icon_key.is_empty()
            && !self.icon_svg.is_empty()
    }

    /// Resolve the localized label for `locale`, falling back to `self.label`.
    pub fn label_for(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |resolver| {
            let localized = resolver(locale);
            if localized.is_empty() {
                self.label
            } else {
                localized
            }
        })
    }
}

/// Terminal outcome delivered for a single region-selection activation.
#[derive(Clone, Debug, PartialEq)]
pub enum EdgelessRegionOutcome {
    Completed {
        /// Exact unclamped world-space rectangle `[x, y, w, h]` (`w > 0`, `h > 0`, finite).
        model_bounds: [f64; 4],
        /// Bottom-to-top painted-order deduplicated visible element IDs intersecting `model_bounds`.
        intersecting_ids: Vec<String>,
        /// Window logical-pixel bounds clamped to the visible pane canvas (already includes pane origin).
        anchor: Bounds<Pixels>,
    },
    Cancelled,
}

/// Payload emitted by `PlaygroundView` to its host when a region-selection tool reaches a terminal state.
#[derive(Clone, Debug)]
pub struct EdgelessRegionDispatch {
    pub tool_id: &'static str,
    pub region_epoch: u64,
    pub doc_id: String,
    pub page_generation: u64,
    pub doc_rev: u64,
    pub outcome: EdgelessRegionOutcome,
}

/// Completed region outline pinned on the Edgeless canvas until dismissed or aborted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinnedEdgelessRegion {
    pub tool_id: &'static str,
    pub region_epoch: u64,
    pub model_bounds: [f64; 4],
}

impl PinnedEdgelessRegion {
    /// Convert the stored world `[x, y, w, h]` into a `WorldRect`.
    pub fn world_rect(&self) -> WorldRect {
        WorldRect::new(
            self.model_bounds[0] as f32,
            self.model_bounds[1] as f32,
            self.model_bounds[2] as f32,
            self.model_bounds[3] as f32,
        )
    }
}

/// Return `true` when `outer` completely contains `inner` (inclusive on edges).
fn rect_contains_rect(outer: WorldRect, inner: WorldRect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.right() >= inner.right()
        && outer.bottom() >= inner.bottom()
}

/// Return `true` when `a` and `b` have a strictly positive intersection area.
fn rects_intersect_positive(a: WorldRect, b: WorldRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

/// Return `true` when point `(x, y)` lies inside or on the boundary of `rect`.
fn point_in_rect(x: f32, y: f32, rect: WorldRect) -> bool {
    x >= rect.x && x <= rect.right() && y >= rect.y && y <= rect.bottom()
}

/// Liang-Barsky segment-vs-AABB intersection test.
fn segment_intersects_rect(p0: (f32, f32), p1: (f32, f32), rect: WorldRect) -> bool {
    if !p0.0.is_finite() || !p0.1.is_finite() || !p1.0.is_finite() || !p1.1.is_finite() {
        return false;
    }
    if point_in_rect(p0.0, p0.1, rect) || point_in_rect(p1.0, p1.1, rect) {
        return true;
    }
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    let checks = [
        (-dx, p0.0 - rect.x),
        (dx, rect.right() - p0.0),
        (-dy, p0.1 - rect.y),
        (dy, rect.bottom() - p0.1),
    ];
    for (p, q) in checks {
        if p.abs() <= 1e-12 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return false;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    t0 <= t1
}

fn polyline_intersects_rect(points: &[(f32, f32)], rect: WorldRect) -> bool {
    if points.len() < 2 {
        return false;
    }
    for pair in points.windows(2) {
        if segment_intersects_rect(pair[0], pair[1], rect) {
            return true;
        }
    }
    false
}

/// Collect visible element IDs intersecting `region` in bottom-to-top painted order.
///
/// Semantics:
/// - Preserves locked elements (`locked == true`) and items under locked ancestors.
/// - Excludes virtual `Group` containers without promoting children to their parent group.
/// - `Mindmap` containers and non-empty `Frame`s are included only when `region` completely
///   contains their bounds (`rect_contains_rect`). Empty frames intersect normally.
/// - Rotated items use their transformed world AABB (`rotated_bounds`).
/// - Connectors and brushes with polylines test segment intersection against `region`.
pub fn collect_region_intersecting_ids(
    painted_items: &[SpatialItemInfo],
    region: WorldRect,
) -> Vec<String> {
    if !region.x.is_finite()
        || !region.y.is_finite()
        || !region.w.is_finite()
        || !region.h.is_finite()
        || region.w <= 0.0
        || region.h <= 0.0
    {
        return Vec::new();
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();

    for item in painted_items {
        if item.kind == SpatialItemKind::Group && !item.is_mindmap_container {
            continue;
        }
        let item_bounds = if item.rotate_deg.abs() > 1e-3 {
            rotated_bounds(item.rect, item.rotate_deg)
        } else {
            item.rect
        };
        let hit = match item.kind {
            SpatialItemKind::Group => rect_contains_rect(region, item_bounds),
            SpatialItemKind::Frame if !item.frame_children.is_empty() => {
                rect_contains_rect(region, item_bounds)
            }
            SpatialItemKind::Connector | SpatialItemKind::Brush if item.polyline.len() >= 2 => {
                polyline_intersects_rect(&item.polyline, region)
            }
            _ => rects_intersect_positive(region, item_bounds),
        };
        if hit && seen.insert(item.id.as_str()) {
            out.push(item.id.clone());
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_item(id: &str, kind: SpatialItemKind, rect: WorldRect) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.to_owned(),
            kind,
            shape_type: None,
            surface_id: None,
            rect,
            rotate_deg: 0.0,
            index: "a0".to_owned(),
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
        }
    }

    #[test]
    fn spec_validation_enforces_contrib_prefix_and_non_empty_fields() {
        let valid = EdgelessRegionToolSpec {
            id: "contrib.test.region_select",
            label: "Select Region",
            label_in: None,
            icon_key: "contrib.test.region_icon",
            icon_svg: "<svg viewBox=\"0 0 24 24\"></svg>",
            shortcut_hint: Some("R"),
            allow_right_button_drag: true,
            allow_primary_modifier_drag: false,
        };
        assert!(valid.is_valid());
        assert_eq!(valid.label_for(Locale::En), "Select Region");

        let mut bad_prefix = valid;
        bad_prefix.id = "custom.region";
        assert!(!bad_prefix.is_valid());

        let mut empty_suffix = valid;
        empty_suffix.id = "contrib.";
        assert!(!empty_suffix.is_valid());

        let mut empty_svg = valid;
        empty_svg.icon_svg = "";
        assert!(!empty_svg.is_valid());
    }

    #[test]
    fn collect_region_intersecting_ids_respects_groups_locked_frames_rotation_and_polylines() {
        let region = WorldRect::new(100.0, 100.0, 200.0, 200.0);

        let mut group = make_item(
            "group-1",
            SpatialItemKind::Group,
            WorldRect::new(110.0, 110.0, 100.0, 100.0),
        );
        group.group_children = vec!["locked-shape".into()];

        let mut locked_shape = make_item(
            "locked-shape",
            SpatialItemKind::Shape,
            WorldRect::new(120.0, 120.0, 50.0, 50.0),
        );
        locked_shape.locked = true;
        locked_shape.parent_group_id = Some("group-1".into());

        // Non-empty frame partially overlapping: must NOT be included.
        let mut partial_frame = make_item(
            "frame-partial",
            SpatialItemKind::Frame,
            WorldRect::new(50.0, 50.0, 100.0, 100.0),
        );
        partial_frame.frame_children = vec!["child-1".into()];

        // Non-empty frame completely enclosed: MUST be included.
        let mut enclosed_frame = make_item(
            "frame-enclosed",
            SpatialItemKind::Frame,
            WorldRect::new(110.0, 110.0, 50.0, 50.0),
        );
        enclosed_frame.frame_children = vec!["child-2".into()];

        // Empty frame partially overlapping: MUST be included.
        let empty_frame = make_item(
            "frame-empty",
            SpatialItemKind::Frame,
            WorldRect::new(250.0, 250.0, 100.0, 100.0),
        );

        // Rotated shape whose unrotated rect is outside (x: 295..395, y: 150..170) ->
        // rotating 90 deg around (345, 160) does not reach, so place near corner so rotation crosses in.
        let mut rotated_hit = make_item(
            "rotated-hit",
            SpatialItemKind::Shape,
            WorldRect::new(280.0, 180.0, 80.0, 20.0),
        );
        rotated_hit.rotate_deg = 45.0;

        // Connector crossing diagonally through region without endpoints inside.
        let mut connector_hit = make_item(
            "conn-hit",
            SpatialItemKind::Connector,
            WorldRect::new(0.0, 0.0, 400.0, 400.0),
        );
        connector_hit.polyline = vec![(0.0, 200.0), (400.0, 200.0)];

        // Connector whose AABB overlaps region but whose polyline passes outside.
        let mut connector_miss = make_item(
            "conn-miss",
            SpatialItemKind::Connector,
            WorldRect::new(0.0, 0.0, 400.0, 400.0),
        );
        connector_miss.polyline = vec![(0.0, 50.0), (400.0, 50.0)];

        let items = vec![
            group,
            locked_shape,
            partial_frame,
            enclosed_frame,
            empty_frame,
            rotated_hit,
            connector_hit,
            connector_miss,
        ];

        let ids = collect_region_intersecting_ids(&items, region);
        assert_eq!(
            ids,
            vec![
                "locked-shape",
                "frame-enclosed",
                "frame-empty",
                "rotated-hit",
                "conn-hit",
            ]
        );
    }

    #[test]
    fn collect_region_intersecting_ids_handles_mindmap_enclosure_partial_and_collapsed_nodes() {
        let region = WorldRect::new(100.0, 100.0, 200.0, 200.0);

        // Mindmap container completely enclosed inside region -> container ID MUST be included.
        let mut enclosed_mm = make_item(
            "mm-enclosed",
            SpatialItemKind::Group,
            WorldRect::new(110.0, 110.0, 120.0, 80.0),
        );
        enclosed_mm.is_mindmap_container = true;
        let mut enclosed_root = make_item(
            "mm-enclosed-root",
            SpatialItemKind::Shape,
            WorldRect::new(115.0, 120.0, 40.0, 30.0),
        );
        enclosed_root.in_mindmap = true;

        // Mindmap container only partially overlapping region -> container ID excluded,
        // intersecting visible node included (collapsed descendants are absent from painted_items).
        let mut partial_mm = make_item(
            "mm-partial",
            SpatialItemKind::Group,
            WorldRect::new(220.0, 110.0, 160.0, 80.0),
        );
        partial_mm.is_mindmap_container = true;
        let mut partial_visible_node = make_item(
            "mm-partial-node",
            SpatialItemKind::Shape,
            WorldRect::new(230.0, 120.0, 50.0, 30.0),
        );
        partial_visible_node.in_mindmap = true;

        // Virtual Group completely enclosed -> MUST remain excluded.
        let enclosed_group = make_item(
            "virtual-group",
            SpatialItemKind::Group,
            WorldRect::new(120.0, 120.0, 60.0, 60.0),
        );

        let items = vec![
            enclosed_mm,
            enclosed_root,
            partial_mm,
            partial_visible_node,
            enclosed_group,
        ];
        let ids = collect_region_intersecting_ids(&items, region);
        assert_eq!(
            ids,
            vec!["mm-enclosed", "mm-enclosed-root", "mm-partial-node"]
        );
    }
}
