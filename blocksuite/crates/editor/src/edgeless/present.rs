use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
use ui::{Pixels, Size};

use super::{EdgelessCamera, WorldRect, parse_xywh};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavigatorMode {
    #[default]
    Fit,
    Fill,
}

impl NavigatorMode {
    pub fn toggled(self) -> Self {
        match self {
            Self::Fit => Self::Fill,
            Self::Fill => Self::Fit,
        }
    }

    pub fn camera(self, frame: WorldRect, viewport: Size<Pixels>) -> Option<EdgelessCamera> {
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        if frame.is_empty() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        let (x_scale, y_scale) = (width / frame.w, height / frame.h);
        let zoom = match self {
            Self::Fit => x_scale.min(y_scale),
            Self::Fill => x_scale.max(y_scale),
        };
        let (x, y) = frame.center();
        let mut camera = EdgelessCamera::new(0.0, 0.0, zoom);
        camera.pan_x = x - width / (2.0 * camera.zoom);
        camera.pan_y = y - height / (2.0 * camera.zoom);
        Some(camera)
    }
}

#[derive(Debug, PartialEq)]
pub struct PresentationFrame {
    pub id: String,
    pub title: String,
    pub bounds: Option<WorldRect>,
}

pub fn presentation_frames(snapshot: &PageSnapshot) -> Vec<PresentationFrame> {
    let mut frames: Vec<_> = snapshot
        .root
        .iter()
        .chain(&snapshot.detached)
        .flat_map(|node| node.walk())
        .filter_map(|node| {
            let BlockContent::Frame { title, xywh } = &node.content else {
                return None;
            };
            let order = node
                .props
                .get("prop:presentationIndex")
                .and_then(|value| value.as_str())
                .filter(|key| !key.is_empty());
            let frame = PresentationFrame {
                id: node.id.clone(),
                title: title.plain.clone(),
                bounds: parse_xywh(xywh).filter(|rect| !rect.is_empty()),
            };
            let key = order.unwrap_or_else(|| {
                node.props
                    .get("prop:index")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            });
            Some((order.is_none(), key, frame))
        })
        .collect();
    blocksuite_playground_doc::wasm_sort::sort_by_key(&mut frames, |&(legacy, key, _)| {
        (legacy, key)
    });
    frames.into_iter().map(|(_, _, frame)| frame).collect()
}

/// Return the four screen-space rectangles around the frame, clipped to the viewport.
pub fn presentation_mask(
    frame: WorldRect,
    camera: EdgelessCamera,
    viewport: Size<Pixels>,
) -> [WorldRect; 4] {
    let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
    let x = |x: f32| ((x - camera.pan_x) * camera.zoom).clamp(0.0, width);
    let y = |y: f32| ((y - camera.pan_y) * camera.zoom).clamp(0.0, height);
    let (left, top, right, bottom) = (x(frame.x), y(frame.y), x(frame.right()), y(frame.bottom()));
    [
        WorldRect::new(0.0, 0.0, width, top),
        WorldRect::new(0.0, bottom, width, height - bottom),
        WorldRect::new(0.0, top, left, bottom - top),
        WorldRect::new(right, top, width - right, bottom - top),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{px, size};

    #[test]
    fn legacy_frames_use_block_index_and_keep_traversal_order_on_ties() {
        use blocksuite_playground_doc::read::BlockNode;

        let frame = |id: &str, presentation: Option<&str>, index: &str| {
            let mut props = std::collections::BTreeMap::new();
            props.insert("prop:index".into(), index.into());
            if let Some(presentation) = presentation {
                props.insert("prop:presentationIndex".into(), presentation.into());
            }
            BlockNode {
                id: id.into(),
                flavour: "affine:frame".into(),
                version: None,
                content: BlockContent::Frame {
                    title: Default::default(),
                    xywh: "[0,0,100,100]".into(),
                },
                props,
                children: Vec::new(),
            }
        };
        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: vec![
                frame("A", None, "a2"),
                frame("B", Some(""), "a1"),
                frame("C", None, "a1"),
                frame("D", Some("a9"), "a9"),
                frame("E", Some("a0"), "a9"),
            ],
            lookup: Default::default(),
        };
        let ids: Vec<_> = presentation_frames(&snapshot)
            .into_iter()
            .map(|frame| frame.id)
            .collect();
        assert_eq!(ids, ["E", "D", "B", "C", "A"]);
    }

    #[test]
    fn camera_fits_or_fills_without_moving_the_center() {
        for (width, height, fit, fill) in [(800.0, 600.0, 2.0, 3.0), (500.0, 200.0, 1.0, 1.25)] {
            let viewport = size(px(width), px(height));
            let frame = WorldRect::new(-130.0, 200.0, 400.0, 200.0);
            for (mode, zoom) in [(NavigatorMode::Fit, fit), (NavigatorMode::Fill, fill)] {
                let camera = mode.camera(frame, viewport).unwrap();
                assert_eq!(camera.zoom, zoom);
                assert_eq!(camera.viewport_center_world(viewport), frame.center());
            }
        }
    }

    #[test]
    fn mask_clips_to_the_viewport_and_leaves_the_frame_open() {
        let viewport = size(px(600.0), px(300.0));
        let frame = WorldRect::new(50.0, 25.0, 100.0, 50.0);
        assert_eq!(
            presentation_mask(frame, EdgelessCamera::new(0.0, 0.0, 2.0), viewport),
            [
                WorldRect::new(0.0, 0.0, 600.0, 50.0),
                WorldRect::new(0.0, 150.0, 600.0, 150.0),
                WorldRect::new(0.0, 50.0, 100.0, 100.0),
                WorldRect::new(300.0, 50.0, 300.0, 100.0),
            ]
        );
        let fill = NavigatorMode::Fill.camera(frame, viewport).unwrap();
        assert!(
            presentation_mask(frame, fill, viewport)
                .into_iter()
                .all(WorldRect::is_empty)
        );
    }
}
