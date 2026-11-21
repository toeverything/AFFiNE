//! Transport rounded clip groups through the existing renderer layer graph.
//! No public primitive or ContentMask layout changes. Texture ids in
//! 0xF1000000.. identify clip groups, not atlas sprites or scroll tiles. Such a
//! group's LayerFrame has tile_size=0 and contains its drawable scene plus
//! a geometry LayerFrame (key u32::MAX). Horizontal radii are on the group
//! sprite and vertical radii occupy that frame's background RGBA, in
//! TL/TR/BR/BL order. This frame is metadata and is never composited.
//! Renderers evaluate the independent padding edges in colour fragments;
//! rounded groups do not allocate intermediate render targets.

use crate::fast::rounded_clip::{Scenes, Shape};
use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, ContentMask, LayerContent, LayerFrame, LayerKey,
    PolychromeSprite, Rgba, Scene, TileId,
};

const CLIP_TEXTURE_BASE: u32 = 0xF100_0000;
const GEOMETRY_KEY: LayerKey = LayerKey(u32::MAX);
const MAX_POOLED_SCENES: usize = 64;
const MAX_POOLED_PRIMITIVES: usize = 4096;

/// Clears `scene` and its clip groups, and keeps them in the pool in the
/// reverse order of their clips' starts. Large scenes are released.
pub(crate) fn recycle(mut scene: Box<Scene>, pool: &mut Scenes) {
    recycle_frames(&mut scene.layers.frames, pool);
    scene.clear();
    if pool.len() < MAX_POOLED_SCENES && scene.primitives(true) <= MAX_POOLED_PRIMITIVES {
        pool.push(scene);
    }
}

/// Takes the clip groups out of `frames`, last first, into the pool.
pub(crate) fn recycle_frames(frames: &mut Vec<LayerFrame>, pool: &mut Scenes) {
    while let Some(frame) = frames.pop() {
        if let LayerContent::Scene(child) = frame.content {
            recycle(child, pool);
        }
    }
}

/// Ends the innermost open clip that has a group scene. A group that holds
/// paint is finished and put into the enclosing scene as a renderer-readable
/// layer and its sprite.
pub(crate) fn close(scene: &mut Scene, shape: Shape) {
    let clips = &mut scene.fast_rounded_clip;
    let Some(mut child) = clips.stack.pop() else {
        return;
    };
    if child.primitives(false) == 0 {
        return recycle(child, &mut clips.pool);
    }
    child.layers.frames.push(geometry(shape));
    child.finish();
    let parent = scene.paint_target();
    let key = LayerKey(0x0100_0000 + parent.layers.frames.len() as u32);
    parent.layers.frames.push(LayerFrame {
        key,
        generation: 0,
        background: Rgba::default(),
        tile_size: 0,
        content: LayerContent::Scene(child),
        dirty_tiles: Vec::new(),
    });
    parent.place(
        &mut PolychromeSprite {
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
        }
        .into(),
    );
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
        content: LayerContent::Empty,
        dirty_tiles: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fast::rounded_clip::{ClipOperation, record};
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
                    local_content_mask: crate::scene::unbounded_scaled_content_mask(),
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
    fn groups_keep_operations_and_match_split_replay() {
        for (script, root_groups) in [
            ("qAqAq)q)t", 1),
            ("AqBq))", 1),
            ("A)q", 0),
            ("tA[qt])", 1),
            ("AqBqAq)q)q)t", 1),
            ("qAB)q)tB)A[q])", 2),
        ] {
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

    fn groups(scene: &Scene, out: &mut Vec<(*const Scene, *const Quad, usize)>) {
        out.push((scene, scene.quads.as_ptr(), scene.quads.capacity()));
        for child in scene.layers.frames.iter().filter_map(|f| f.content.scene()) {
            let geometry = &child.layers.frames.last().unwrap().content;
            assert!(child.paint_operations.capacity() == 0 && geometry.scene().is_none());
            groups(child, out);
        }
    }

    #[test]
    fn groups_reuse_cleared_scenes_and_bound_the_pool() {
        let (mut scene, mut frames) = (Scene::default(), Vec::new());
        for script in ["qAqBqq))A[q])q", "qAqBqq))A[q])q", "qAqBqq))A[q])q", "q"] {
            paint(&mut scene, script);
            let mut reuse = Vec::new();
            scene.finish();
            groups(&scene, &mut reuse);
            frames.push((dump(&scene), reuse));
            scene.clear();
        }
        assert!(frames[0] == frames[1] && frames[1] == frames[2] && frames[0].1.len() == 4);
        let mut large = Box::<Scene>::default();
        large.quads.reserve(MAX_POOLED_PRIMITIVES + 1);
        recycle(large, &mut scene.fast_rounded_clip.pool);
        assert!(scene.fast_rounded_clip.pool.is_empty() && frames[3].1.len() == 1);
    }
}
