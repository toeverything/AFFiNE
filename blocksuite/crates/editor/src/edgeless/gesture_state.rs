//! Active Edgeless pointer gesture variants and live transform overrides.

use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::read::ConnectorMode;
use ui::{Pixels, Point};

use super::{HandleKind, QuickConnectDirection, ShapePreset, SpatialItemKind, WorldRect};

#[derive(Clone, Debug)]
pub struct DragItemInitial {
    pub id: String,
    pub kind: SpatialItemKind,
    pub surface_id: Option<String>,
    pub rect: WorldRect,
    pub rotate_deg: f32,
    pub scale: f32,
    pub flavour: Option<String>,
    pub connector_source: Option<(Option<String>, Option<[f64; 2]>)>,
    pub connector_target: Option<(Option<String>, Option<[f64; 2]>)>,
    pub connector_label_xywh: Option<[f64; 4]>,
}

/// Active pointer gesture on the Edgeless canvas.
#[derive(Clone, Debug)]
pub enum EdgelessGesture {
    Pan {
        start_screen: Point<Pixels>,
        last_screen: Point<Pixels>,
        moved: bool,
    },
    Marquee {
        start_world: (f32, f32),
        current_world: (f32, f32),
    },
    DragSelection {
        start_world: (f32, f32),
        current_world: (f32, f32),
        initial: Vec<DragItemInitial>,
        shift: bool,
        alt_clone: bool,
        pending_dblclick: Option<(String, (f32, f32))>,
    },
    ResizeSelection {
        handle: HandleKind,
        start_world: (f32, f32),
        current_world: (f32, f32),
        initial_box: WorldRect,
        initial: Vec<DragItemInitial>,
        shift: bool,
        rotate_deg: f32,
    },
    RotateSelection {
        id: String,
        surface_id: Option<String>,
        is_block: bool,
        center_world: (f32, f32),
        start_angle: f64,
        initial_rotate: f64,
        current_rotate: f64,
    },
    CreateShape {
        shape_type: ShapePreset,
        start_world: (f32, f32),
        current_world: (f32, f32),
        shift: bool,
    },
    CreateFrame {
        start_world: (f32, f32),
        current_world: (f32, f32),
    },
    CreateNote {
        start_world: (f32, f32),
        current_world: (f32, f32),
    },
    CreateConnector {
        mode: ConnectorMode,
        source_id: Option<String>,
        source_port: Option<[f64; 2]>,
        source_world: (f32, f32),
        current_world: (f32, f32),
        target_id: Option<String>,
        target_port: Option<[f64; 2]>,
        target_world: Option<(f32, f32)>,
    },
    DragConnectorEndpoint {
        id: String,
        surface_id: String,
        is_start: bool,
        mode: ConnectorMode,
        fixed_id: Option<String>,
        fixed_port: Option<[f64; 2]>,
        fixed_world: (f32, f32),
        current_world: (f32, f32),
        snap_id: Option<String>,
        snap_port: Option<[f64; 2]>,
        snap_world: Option<(f32, f32)>,
    },
    DragConnectorLabel(super::ConnectorLabelDrag),
    DragMindmapBranch(Box<super::MindmapBranchDrag>),
    DrawStroke {
        highlighter: bool,
        points_world: Vec<(f64, f64)>,
    },
    QuickConnect {
        source_id: String,
        source_surface_id: String,
        direction: QuickConnectDirection,
        source_world: (f32, f32),
        start_screen: Point<Pixels>,
        current_world: (f32, f32),
        target_id: Option<String>,
        target_port: Option<[f64; 2]>,
        target_world: Option<(f32, f32)>,
        dragged: bool,
    },
    SelectLabelText {
        anchor_utf16: usize,
    },
    /// Eraser drag: the recent pointer trail and the unlocked items it crossed, in hit order.
    /// The release deletes the items in one undo step; `Escape` drops the gesture.
    Erase {
        trail_world: Vec<(f32, f32)>,
        targets: Vec<String>,
    },
    /// Domain-neutral custom region-selection drag. Releases synchronously before deferred
    /// completion dispatch so offscreen rasterization never observes `DragInProgress`.
    RegionSelect {
        tool_id: &'static str,
        region_epoch: u64,
        button: ui::MouseButton,
        start_screen: Point<Pixels>,
        start_world: (f32, f32),
        current_world: (f32, f32),
    },
}

/// Live geometry override applied during an active drag/resize/rotate gesture before commit.
#[derive(Clone, Copy, Debug)]
pub struct LiveGeomOverride {
    pub rect: WorldRect,
    pub rotate_deg: Option<f32>,
    pub scale: Option<f32>,
    pub delta: (f32, f32),
}

impl super::EdgelessAuthoringState {
    pub fn pick_hover_item(&self, x: f32, y: f32, zoom: f32) -> Option<&str> {
        if let Some((id, ..)) = self
            .mindmap_buttons()
            .find(|(_, rect, _)| super::point_in_rotated_rect(x, y, *rect, 0.0))
        {
            return Some(id);
        }
        let mut item = self.hit_test_world(x, y, zoom)?;
        if item.in_mindmap {
            return Some(&item.id);
        }
        let mut seen = [""; 8];
        seen[0] = item.id.as_str();
        let mut depth = 1;
        while depth < seen.len() {
            let Some(parent) = item.parent_group_id.as_deref().and_then(|id| {
                self.painted_items
                    .iter()
                    .rfind(|candidate| candidate.id == id)
            }) else {
                break;
            };
            if seen[..depth].contains(&parent.id.as_str()) {
                return None;
            }
            item = parent;
            seen[depth] = item.id.as_str();
            depth += 1;
        }
        if depth == seen.len() && item.parent_group_id.is_some() {
            let by_id: HashMap<_, _> = self
                .painted_items
                .iter()
                .map(|candidate| (candidate.id.as_str(), candidate))
                .collect();
            let mut visited = HashSet::from(seen);
            while let Some(parent) = item.parent_group_id.as_deref().and_then(|id| by_id.get(id)) {
                if !visited.insert(parent.id.as_str()) {
                    return None;
                }
                item = parent;
            }
        }
        (!self.selection.contains(&item.id)).then_some(item.id.as_str())
    }

    pub(super) fn hovered_outline_index(&self) -> Option<usize> {
        if self.gesture.is_some()
            || self.inline_edit.is_some()
            || self.space_pan
            || self.tool != super::EdgelessTool::Select
        {
            return None;
        }
        let id = self.hovered_item.as_deref()?;
        if self.selection.contains(id) {
            return None;
        }
        self.painted_items
            .iter()
            .position(|item| item.id == id && !item.in_mindmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edgeless::{EdgelessAuthoringState, SpatialItemInfo};

    #[test]
    fn hover_picks_the_outer_group_and_suppresses_selection_and_cycles_at_both_depths() {
        let item = |id: &str, kind, parent: Option<&str>| SpatialItemInfo {
            id: id.into(),
            kind,
            shape_type: None,
            surface_id: None,
            rect: WorldRect::new(0.0, 0.0, 100.0, 80.0),
            rotate_deg: 0.0,
            index: "a0".into(),
            scale: 1.0,
            stroke_width: 2.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: parent.map(str::to_owned),
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        };
        for group_count in [2, 10] {
            let ids: Vec<_> = (0..group_count).map(|idx| format!("group-{idx}")).collect();
            let items: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(idx, id)| {
                    item(
                        id,
                        SpatialItemKind::Group,
                        ids.get(idx + 1).map(String::as_str),
                    )
                })
                .chain([item("shape", SpatialItemKind::Shape, Some(&ids[0]))])
                .collect();
            let mut authoring = EdgelessAuthoringState {
                painted_items: items.into(),
                ..Default::default()
            };
            let outer = ids.last().unwrap();
            assert_eq!(
                authoring.pick_hover_item(50.0, 40.0, 1.0),
                Some(outer.as_str())
            );
            authoring.selection.insert(outer.clone());
            assert_eq!(authoring.pick_hover_item(50.0, 40.0, 1.0), None);
            authoring.selection.clear();

            let items = std::rc::Rc::get_mut(&mut authoring.painted_items).unwrap();
            items[group_count - 1].parent_group_id = Some(ids[0].clone());
            assert_eq!(authoring.pick_hover_item(50.0, 40.0, 1.0), None);
        }
    }
}
