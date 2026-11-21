//! Transport rounded clip groups through the existing renderer layer graph.
//! No public primitive or ContentMask layout changes. Texture ids in
//! 0xF1000000.. identify clip groups, not atlas sprites or scroll tiles. Such a
//! group's LayerFrame has tile_size=0 and contains its drawable scene plus
//! a geometry LayerFrame (key u32::MAX). Horizontal radii are on the group
//! sprite and vertical radii occupy that frame's background RGBA, in
//! TL/TR/BR/BL order. This frame is metadata and is never composited.
//! Renderers evaluate the independent padding edges in colour fragments;
//! rounded groups do not allocate intermediate render targets.

use std::mem;

use crate::fast::rounded_clip::{ClipOperation, Shape};
use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, ContentMask, LayerContent, LayerFrame, LayerKey,
    PolychromeSprite, Rgba, Scene, TileId, scene::PaintOperation,
};

const CLIP_TEXTURE_BASE: u32 = 0xF100_0000;
const GEOMETRY_KEY: LayerKey = LayerKey(u32::MAX);

/// Materialize private paint scopes as existing, renderer-readable layer
/// objects. Preserve the original operation stream for retained paint ranges.
pub(crate) fn compile(scene: &mut Scene) {
    if scene.fast_rounded_clip.scopes.is_empty() || scene.fast_rounded_clip.compiled {
        return;
    }
    let operations = mem::take(&mut scene.paint_operations);
    let layers: Vec<LayerFrame> = scene
        .layers
        .frames
        .iter()
        .filter(|frame| frame.tile_size != 0)
        .cloned()
        .collect();
    let new_scene = || {
        let mut scene = Scene::default();
        scene.layers.frames = layers.clone();
        scene
    };
    // The root records no operations: its stream gets the original below.
    let mut root = new_scene();
    root.skip_paint_operations = true;
    let mut stack = vec![root];
    let mut shapes = Vec::new();
    let mut redundant = Vec::new();
    for operation in &operations {
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(shape)) => {
                let already_active = shapes.contains(shape);
                redundant.push(already_active);
                shapes.push(*shape);
                if !already_active {
                    stack.push(new_scene());
                }
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                let shape = shapes.pop().expect("balanced rounded clips");
                if redundant.pop().expect("rounded clip ownership") {
                    continue;
                }
                let mut child = stack.pop().expect("rounded clip scene");
                if child.is_empty() {
                    continue;
                }
                child.layers.frames.push(geometry(shape));
                child.finish();
                let parent = stack.last_mut().expect("parent rounded clip scene");
                let key = LayerKey(0x0100_0000 + parent.layers.frames.len() as u32);
                parent.layers.frames.push(LayerFrame {
                    key,
                    generation: 0,
                    background: Rgba::default(),
                    tile_size: 0,
                    content: LayerContent::from(child),
                    dirty_tiles: Vec::new(),
                });
                parent.insert_primitive(PolychromeSprite {
                    order: 0,
                    pad: 0,
                    grayscale: false.into(),
                    opacity: 1.,
                    bounds: shape.bounds,
                    content_mask: ContentMask {
                        bounds: shape.bounds,
                    },
                    corner_radii: shape.radii.map(|radius| radius.width),
                    tile: AtlasTile {
                        texture_id: AtlasTextureId {
                            index: CLIP_TEXTURE_BASE + key.0 - 0x0100_0000,
                            kind: AtlasTextureKind::Polychrome,
                        },
                        tile_id: TileId(0),
                        padding: 0,
                        bounds: Default::default(),
                    },
                    transformation: crate::TransformationMatrix::unit(),
                    local_content_mask: crate::scene::unbounded_scaled_content_mask(),
                    pad2: [0; 2],
                });
            }
            PaintOperation::Primitive(primitive) => stack
                .last_mut()
                .unwrap()
                .insert_primitive(primitive.clone()),
            PaintOperation::StartLayer(bounds) => stack.last_mut().unwrap().push_layer(*bounds),
            PaintOperation::EndLayer => stack.last_mut().unwrap().pop_layer(),
        }
    }
    assert!(
        shapes.is_empty() && stack.len() == 1,
        "balanced rounded clips"
    );
    let mut compiled = stack.pop().unwrap();
    compiled.skip_paint_operations = false;
    compiled.paint_operations = operations;
    compiled.fast_rounded_clip = mem::take(&mut scene.fast_rounded_clip);
    compiled.fast_rounded_clip.compiled = true;
    compiled.sort_scratch = mem::take(&mut scene.sort_scratch);
    *scene = compiled;
}

fn geometry(shape: Shape) -> LayerFrame {
    let r = shape.radii;
    LayerFrame {
        key: GEOMETRY_KEY,
        generation: 0,
        // Private analytic geometry: horizontal radii are on the group sprite;
        // this non-composited frame carries the corresponding vertical radii.
        background: Rgba {
            r: r.top_left.height.0,
            g: r.top_right.height.0,
            b: r.bottom_right.height.0,
            a: r.bottom_left.height.0,
        },
        tile_size: 0,
        content: Scene::default().into(),
        dirty_tiles: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::rounded_clip::record;
    use crate::{Bounds, Corners, Quad, ScaledPixels as S, Size, hsla, point};

    /// `A`/`B` open a uniform/asymmetric clip, `)` closes it, `[`/`]` wrap a
    /// layer, `t` paints a translucent quad and any other byte an opaque one.
    fn paint(scene: &mut Scene, script: &str) {
        for (i, op) in script.bytes().enumerate() {
            let k = if op == b'A' { 0. } else { 4. };
            let r = |v: f32| Size::new(S(8. + v * k), S(4. + v * k));
            let radii = Corners {
                top_left: r(-1.),
                top_right: r(0.),
                bottom_right: r(1.),
                bottom_left: r(2.),
            };
            let shape = Shape {
                bounds: Bounds::new(point(S(0.), S(0.)), Size::new(S(90.), S(60.))),
                radii,
            };
            let at = Bounds::new(point(S(i as f32 * 7.), S(5.)), Size::new(S(30.), S(20.)));
            match op {
                b'A' | b'B' => record(scene, ClipOperation::Begin(shape)),
                b')' => record(scene, ClipOperation::End),
                b'[' => scene.push_layer(at),
                b']' => scene.pop_layer(),
                _ => scene.insert_primitive(Quad {
                    bounds: at,
                    content_mask: crate::scene::unbounded_scaled_content_mask(),
                    background: hsla(0.6, 0.5, 0.5, if op == b't' { 0.5 } else { 1. }).into(),
                    ..Default::default()
                }),
            }
        }
    }

    fn dump(scene: &Scene) -> String {
        let mut out = format!("{:?}{:?}", scene.quads, scene.polychrome_sprites);
        for frame in &scene.layers.frames {
            out += &format!("{:?}{:?}{}", frame.key, frame.background, frame.tile_size);
            out += &frame.content.scene().map_or(String::new(), dump);
        }
        out
    }

    #[test]
    fn compile_restores_operations_and_matches_split_replay() {
        for (script, root_groups) in [("qAqAq)q)t", 1), ("AqBq))", 1), ("A)q", 0), ("tA[qt])", 1)] {
            let mut scene = Scene::default();
            paint(&mut scene, script);
            let (operations, len) = (scene.paint_operations.as_ptr(), scene.len());
            scene.finish();
            assert!(scene.paint_operations.as_ptr() == operations && scene.len() == len);
            assert!(!scene.skip_paint_operations);
            let groups = scene
                .polychrome_sprites
                .iter()
                .filter(|s| s.tile.texture_id.index >= CLIP_TEXTURE_BASE);
            assert_eq!(groups.count(), root_groups, "{script}");
            let mut next = Scene::default();
            next.replay(0..len / 2, &scene);
            next.replay(len / 2..len, &scene);
            next.finish();
            assert_eq!(dump(&next), dump(&scene), "{script}");
        }
        let mut root = Scene::default();
        root.skip_paint_operations = true;
        paint(&mut root, "[q]");
        assert_eq!((root.paint_operations.capacity(), root.quads.len()), (0, 1));
    }
}
