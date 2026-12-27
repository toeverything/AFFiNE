//! Putting a finished scene in drawing order without moving its primitives
//! more than once or allocating, and scene helpers for tests: a finished scene
//! described as text, to compare two frames by, and forgetting the orderings
//! the bounds tree replays.

use crate::{
    DrawOrder, MonochromeSprite, PaintSurface, PolychromeSprite, Quad, Scene, ScenePath, Shadow,
    SubpixelSprite, Underline,
};
use std::mem;

/// Room to sort a scene's primitives in, kept from one frame to the next so
/// that a frame does not allocate megabytes to put what it drew in order.
#[derive(Default)]
pub(crate) struct SortScratch {
    permutation: Permutation,
    shadows: Vec<Shadow>,
    quads: Vec<Quad>,
    paths: Vec<ScenePath>,
    underlines: Vec<Underline>,
    monochrome_sprites: Vec<MonochromeSprite>,
    subpixel_sprites: Vec<SubpixelSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
    surfaces: Vec<PaintSurface>,
}

/// The order to gather a kind of primitive in, and what working it out takes.
#[derive(Default)]
struct Permutation {
    /// The index of the primitive to put at each place.
    order: Vec<u32>,
    /// For each draw order, how many primitives have it, and then where the
    /// next of them goes.
    counts: Vec<u32>,
    /// Draw orders packed with indices, when they are too spread out to count,
    /// and sprites' draw orders and textures packed with indices in 64 bits.
    keys: Vec<u64>,
    /// Sprites' draw orders and textures packed with indices.
    wide_keys: Vec<u128>,
}

/// How much wider than the number of primitives their draw orders may spread
/// before [`sort_by_draw_order`] sorts them rather than counting them, so that
/// the counts are never much longer than the primitives.
const MAX_ORDERS_PER_PRIMITIVE: usize = 4;

/// Puts `items` in draw order, keeping the order they came in among those of
/// one draw order, as a stable sort does.
///
/// A primitive's draw order is one past the greatest among the primitives
/// before it that it overlaps, or its layer's, so a scene of thousands of
/// primitives has a few dozen of them. They are counted rather than compared:
/// one pass counts how many primitives have each order, the next puts each
/// where its order's run is up to. Orders spread wider than
/// [`MAX_ORDERS_PER_PRIMITIVE`] allows are sorted as packed keys instead. A
/// scene with no primitive out of order is left as it is.
fn sort_by_draw_order<T: Clone>(
    items: &mut Vec<T>,
    permutation: &mut Permutation,
    gathered: &mut Vec<T>,
    draw_order: impl Fn(&T) -> DrawOrder,
) {
    if items.len() < 2 {
        return;
    }
    let mut max = 0;
    let mut sorted = true;
    let mut previous = 0;
    for item in items.iter() {
        let order = draw_order(item);
        sorted &= order >= previous;
        previous = order;
        max = max.max(order);
    }
    if sorted {
        return;
    }
    let Permutation {
        order,
        counts,
        keys,
        ..
    } = permutation;
    if max as usize > items.len() * MAX_ORDERS_PER_PRIMITIVE {
        keys.clear();
        keys.extend(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| (u64::from(draw_order(item)) << 32) | index as u64),
        );
        keys.sort_unstable();
        order.clear();
        order.extend(keys.iter().map(|&key| key as u32));
    } else {
        counts.clear();
        counts.resize(max as usize + 1, 0);
        for item in items.iter() {
            counts[draw_order(item) as usize] += 1;
        }
        let mut start = 0;
        for count in counts.iter_mut() {
            let primitives = *count;
            *count = start;
            start += primitives;
        }
        order.clear();
        order.resize(items.len(), 0);
        for (index, item) in items.iter().enumerate() {
            let next = &mut counts[draw_order(item) as usize];
            order[*next as usize] = index as u32;
            *next += 1;
        }
    }
    gather(items, order, gathered);
}

/// Puts sprites in draw order, those of one draw order grouped by the atlas
/// texture they come from, keeping the order they were painted in among
/// sprites of one texture, as a stable sort does. Overlapping glyphs of one
/// texture blend in that order, so a frame does not depend on where the atlas
/// put their tiles. Sprites of one draw order in different atlas textures
/// still follow the texture index, so that each texture stays one batch.
///
/// The draw order, texture and index of each sprite are packed into one
/// integer, so the sort compares integers lying next to each other rather
/// than reaching into a sprite for its key on every comparison: in 64 bits
/// when the draw orders and textures are small enough, else in 128.
/// Sprites already in that order are left as they are.
fn sort_sprites<T: Clone>(
    items: &mut Vec<T>,
    permutation: &mut Permutation,
    gathered: &mut Vec<T>,
    key: impl Fn(&T) -> (DrawOrder, u32),
) {
    debug_assert!(items.len() <= u32::MAX as usize);
    if items.len() < 2 {
        return;
    }
    let (mut sorted, mut previous, mut max_order, mut max_texture) = (true, (0, 0), 0, 0);
    for item in items.iter() {
        let key = key(item);
        sorted &= key >= previous;
        (previous, max_order, max_texture) = (key, max_order.max(key.0), max_texture.max(key.1));
    }
    if sorted {
        return;
    }
    let Permutation {
        order,
        keys,
        wide_keys,
        ..
    } = permutation;
    order.clear();
    // 28 bits of draw order, 4 of texture and 32 of index.
    if max_order < 1 << 28 && max_texture < 1 << 4 && items.len() <= u32::MAX as usize {
        keys.clear();
        keys.extend(items.iter().enumerate().map(|(index, item)| {
            let (draw_order, texture) = key(item);
            (u64::from(draw_order) << 36) | (u64::from(texture) << 32) | index as u64
        }));
        keys.sort_unstable();
        order.extend(keys.iter().map(|&key| key as u32));
    } else {
        wide_keys.clear();
        wide_keys.extend(items.iter().enumerate().map(|(index, item)| {
            let (draw_order, texture) = key(item);
            (u128::from(draw_order) << 64) | (u128::from(texture) << 32) | index as u128
        }));
        wide_keys.sort_unstable();
        order.extend(wide_keys.iter().map(|&key| key as u32));
    }
    gather(items, order, gathered);
}

/// Puts the item at `order[i]` at place `i`.
///
/// Sorting indices and then gathering once moves each item a single time,
/// where sorting the items themselves moves them as often as the sort needs
/// to compare them — and these items are 112 to 168 bytes each.
fn gather<T: Clone>(items: &mut Vec<T>, order: &[u32], gathered: &mut Vec<T>) {
    gathered.clear();
    gathered.extend(order.iter().map(|&index| items[index as usize].clone()));
    mem::swap(items, gathered);
    gathered.clear();
}

fn shrink_vec<T>(vec: &mut Vec<T>, min: usize, peak: usize, clear: bool) {
    if vec.capacity() > min.max(peak.saturating_mul(4)) {
        let _ = clear.then(|| vec.clear());
        vec.shrink_to(min.max(peak.saturating_mul(2)));
    }
}

/// Shrinks root double-buffered scenes and sort scratch after two low-usage frames.
pub(crate) fn shrink_root(a: &mut Scene, b: &mut Scene) {
    let (mut prim, ops) = (0, a.paint_operations.len().max(b.paint_operations.len()));
    macro_rules! prim {
        ($($f:ident: $m:expr),*) => {$({
            let p = a.$f.len().max(b.$f.len());
            prim = prim.max(p);
            for s in [&mut *a, &mut *b] { shrink_vec(&mut s.$f, $m, p, false); shrink_vec(&mut s.sort_scratch.$f, $m, p, false); }
        })*};
    }
    prim!(shadows: 128, quads: 512, paths: 128, underlines: 128, monochrome_sprites: 2048, subpixel_sprites: 2048, polychrome_sprites: 128, surfaces: 16);
    for s in [a, b] {
        shrink_vec(&mut s.paint_operations, 2048, ops, false);
        let p = &mut s.sort_scratch.permutation;
        shrink_vec(&mut p.order, 2048, prim, true);
        shrink_vec(&mut p.counts, 8192, prim * MAX_ORDERS_PER_PRIMITIVE, true);
        shrink_vec(&mut p.keys, 2048, prim, true);
        shrink_vec(&mut p.wide_keys, 2048, prim, true);
    }
}

/// What [`Scene::finish`] does: puts every primitive in drawing order.
/// Sprites of one order are grouped by the atlas texture they come from,
/// because a batch draws from one texture.
#[inline]
pub(crate) fn sort_in_drawing_order(scene: &mut Scene) {
    assert!(
        scene.fast_rounded_clip.shapes.is_empty(),
        "balanced rounded clips"
    );
    let scratch = &mut scene.sort_scratch;
    macro_rules! sort {
        ($field:ident, $order:expr) => {
            sort_by_draw_order(
                &mut scene.$field,
                &mut scratch.permutation,
                &mut scratch.$field,
                $order,
            )
        };
    }
    macro_rules! sort_sprites {
        ($field:ident) => {
            sort_sprites(
                &mut scene.$field,
                &mut scratch.permutation,
                &mut scratch.$field,
                |sprite| (sprite.order, sprite.tile.texture_id.index),
            )
        };
    }
    sort!(shadows, |shadow: &Shadow| shadow.order);
    sort!(quads, |quad: &Quad| quad.order);
    sort!(paths, |path: &ScenePath| path.order);
    sort!(underlines, |underline: &Underline| underline.order);
    sort_sprites!(monochrome_sprites);
    sort_sprites!(subpixel_sprites);
    sort_sprites!(polychrome_sprites);
    sort!(surfaces, |surface: &PaintSurface| surface.order);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Bounds, ContentMask, Path, PathId, Pixels, Point, ScaledPixels, TransformationMatrix,
        point, px, size,
    };
    use std::sync::{Arc, Weak};

    fn test_bounds(x: f32) -> Bounds<ScaledPixels> {
        Bounds::new(
            point(ScaledPixels::from(x), ScaledPixels::from(0.0)),
            size(ScaledPixels::from(20.0), ScaledPixels::from(20.0)),
        )
    }

    fn build_96_vertex_path(seed: usize) -> Path<Pixels> {
        let base = seed as f32;
        let p = |x, y| point(px(x), px(y));
        let mut path = Path::new(p(base, 0.0));
        let st = (Point::default(), Point::new(1.0, 0.0), Point::new(0.0, 1.0));
        for tri in 0..32 {
            let x = base + tri as f32;
            path.push_triangle((p(x, 0.0), p(x + 1.0, 0.0), p(x, 1.0)), st);
        }
        assert_eq!(path.vertices.len(), 96);
        path
    }

    fn assert_all_sort_scratch_empty(scene: &Scene) {
        let s = &scene.sort_scratch;
        assert!(
            s.shadows.is_empty()
                && s.quads.is_empty()
                && s.paths.is_empty()
                && s.underlines.is_empty()
                && s.monochrome_sprites.is_empty()
                && s.subpixel_sprites.is_empty()
                && s.polychrome_sprites.is_empty()
                && s.surfaces.is_empty()
        );
    }

    #[test]
    fn gather_drops_weak_handles_and_keeps_capacity_for_1000_out_of_order_items() {
        #[derive(Clone)]
        struct Probe(DrawOrder, Arc<()>);
        let mut weaks: Vec<Weak<()>> = Vec::with_capacity(1000);
        let mut items: Vec<Probe> = (0..1000)
            .map(|i| {
                let token = Arc::new(());
                weaks.push(Arc::downgrade(&token));
                Probe((999 - i) as DrawOrder, token)
            })
            .collect();
        let (mut perm, mut gathered) = (Permutation::default(), Vec::new());
        sort_by_draw_order(&mut items, &mut perm, &mut gathered, |item| item.0);
        assert!(gathered.is_empty() && gathered.capacity() >= 1000);
        assert_eq!((items[0].0, items[999].0), (0, 999));
        drop(items);
        assert_eq!(weaks.iter().filter(|w| w.upgrade().is_none()).count(), 1000);
    }

    #[test]
    fn scene_clear_and_empty_frame_release_1000_paths_and_keep_scratch_capacity() {
        let mut paths: Vec<Path<Pixels>> = (0..1000).map(build_96_vertex_path).collect();
        let ptrs_before: Vec<_> = paths.iter().map(|p| p.vertices.as_ptr()).collect();
        let mut scene = Scene::default();
        for (i, path) in paths.iter().enumerate() {
            let mut sp = ScenePath::new(path, 1.0, TransformationMatrix::default());
            (sp.id, sp.order) = (PathId(i), (999 - i) as DrawOrder);
            (sp.bounds, sp.content_mask.bounds) = (test_bounds(i as f32), test_bounds(0.0));
            scene.paths.push(sp);
        }
        scene.finish();
        assert_all_sort_scratch_empty(&scene);
        assert!(scene.sort_scratch.paths.capacity() >= 1000);
        assert_eq!((scene.paths[0].order, scene.paths[999].order), (0, 999));

        scene.clear();
        scene.finish();
        assert_all_sort_scratch_empty(&scene);
        assert!(scene.sort_scratch.paths.capacity() >= 1000);

        let p = |x, y| point(px(x), px(y));
        let xy = (p(0.0, 0.0), p(1.0, 0.0), p(0.0, 1.0));
        let st = (Point::default(), Point::new(1.0, 0.0), Point::new(0.0, 1.0));
        for (path, ptr_before) in paths.iter_mut().zip(ptrs_before) {
            path.push_triangle(xy, st);
            assert_eq!(path.vertices.as_ptr(), ptr_before);
        }
        drop(scene);
    }

    #[test]
    fn sort_stability_fast_path_and_scene_replay_parity() {
        let cases: &[(&[(DrawOrder, usize)], &[(DrawOrder, usize)])] = &[
            (&[(0, 0), (1, 1), (1, 2)], &[(0, 0), (1, 1), (1, 2)]),
            (
                &[(2, 0), (1, 1), (2, 2), (0, 3)],
                &[(0, 3), (1, 1), (2, 0), (2, 2)],
            ),
            (
                &[(1000, 0), (1, 1), (1000, 2), (500, 3)],
                &[(1, 1), (500, 3), (1000, 0), (1000, 2)],
            ),
        ];
        for &(input, expected) in cases {
            let mut items = input.to_vec();
            let (mut perm, mut gathered) = (Permutation::default(), Vec::new());
            sort_by_draw_order(&mut items, &mut perm, &mut gathered, |&(order, _)| order);
            assert!(gathered.is_empty());
            assert_eq!(items, expected);
        }
        let mut sprites = vec![
            (2, 1, 5, 0),
            (1, 2, 1, 1),
            (1, 0, 3, 2),
            (1, 0, 3, 3),
            (0, 0, 9, 4),
            (1, 0, 1, 5),
        ];
        let (mut perm, mut gathered) = (Permutation::default(), Vec::new());
        sort_sprites(&mut sprites, &mut perm, &mut gathered, |&(o, tx, _, _)| {
            (o, tx)
        });
        assert!(gathered.is_empty());
        assert_eq!(sprites[0].0, 0);
        // Sprites of one order and texture keep their paint order whatever their tiles.
        let painted: Vec<_> = sprites[1..4].iter().map(|sprite| sprite.3).collect();
        assert_eq!(painted, [2, 3, 5]);
        assert_eq!((sprites[4].0, sprites[5].0), (1, 2));
        // A texture index of 16 or more takes the 128-bit keys.
        let mut wide = vec![(1, 16, 9, 0), (0, 17, 1, 1), (1, 16, 3, 2), (1, 16, 1, 3)];
        sort_sprites(&mut wide, &mut perm, &mut gathered, |&(o, tx, _, _)| {
            (o, tx)
        });
        let painted: Vec<_> = wide.iter().map(|sprite| sprite.3).collect();
        assert_eq!(painted, [1, 0, 2, 3]);

        let (mut source, mut replayed) = (Scene::default(), Scene::default());
        let mask = ContentMask {
            bounds: test_bounds(0.0),
        };
        let quad = |x| Quad {
            bounds: test_bounds(x),
            content_mask: mask,
            local_content_mask: crate::scene::unbounded_scaled_content_mask(),
            ..Default::default()
        };
        let path = build_96_vertex_path(0);
        let mut sp = ScenePath::new(&path, 1.0, TransformationMatrix::default());
        (sp.bounds, sp.content_mask) = (test_bounds(1.0), mask);
        source.push_layer(test_bounds(0.0));
        source.insert_primitive(quad(10.0));
        source.insert_primitive(sp);
        source.pop_layer();
        source.insert_primitive(quad(5.0));
        replayed.replay(0..source.len(), &source);
        source.finish();
        replayed.finish();
        assert_all_sort_scratch_empty(&source);
        assert_all_sort_scratch_empty(&replayed);
        let quad_keys = |s: &Scene| -> Vec<_> {
            s.quads
                .iter()
                .map(|q| (q.order, q.bounds.origin.x))
                .collect()
        };
        let path_orders = |s: &Scene| -> Vec<_> { s.paths.iter().map(|p| p.order).collect() };
        assert_eq!(quad_keys(&source), quad_keys(&replayed));
        assert_eq!(path_orders(&source), path_orders(&replayed));
    }

    fn make_mono_sprite(order: DrawOrder, texture_index: u32, x: f32) -> MonochromeSprite {
        MonochromeSprite {
            order,
            pad: 0,
            tile: crate::AtlasTile {
                texture_id: crate::AtlasTextureId {
                    index: texture_index,
                    kind: crate::AtlasTextureKind::Monochrome,
                },
                tile_id: crate::TileId(0),
                padding: 0,
                bounds: Default::default(),
            },
            bounds: test_bounds(x),
            content_mask: crate::scene::unbounded_scaled_content_mask(),
            color: Default::default(),
            transformation: TransformationMatrix::unit(),
            local_content_mask: crate::scene::unbounded_scaled_content_mask(),
        }
    }

    fn paint_and_finish_frame(scene: &mut Scene, quads: usize, sprites: usize, wide_tex: bool) {
        let mask = crate::scene::unbounded_scaled_content_mask();
        for i in 0..quads {
            scene.insert_primitive(Quad {
                bounds: test_bounds(i as f32 * 0.1),
                content_mask: mask,
                local_content_mask: crate::scene::unbounded_scaled_content_mask(),
                ..Default::default()
            });
        }
        // Reverse order on quads so sort_by_draw_order populates counts + order + sort_scratch.quads.
        let n_quads = scene.quads.len();
        for (i, q) in scene.quads.iter_mut().enumerate() {
            q.order = (n_quads - 1 - i) as DrawOrder;
        }
        for i in 0..sprites {
            let tex = if wide_tex && i == 0 { 16 } else { 0 };
            scene.insert_primitive(make_mono_sprite(0, tex, i as f32 * 0.05));
        }
        let n_sprites = scene.monochrome_sprites.len();
        for (i, s) in scene.monochrome_sprites.iter_mut().enumerate() {
            s.order = (n_sprites - 1 - i) as DrawOrder;
        }
        scene.finish();
    }

    /// Each kind of primitive that has a local clip, with `local_content_mask` as its clip.
    fn locally_clipped_primitives(
        local_content_mask: ContentMask<ScaledPixels>,
    ) -> [crate::Primitive; 7] {
        let bounds = test_bounds(0.0);
        let content_mask = crate::scene::unbounded_scaled_content_mask();
        let transformation = TransformationMatrix::unit();
        let sprite = MonochromeSprite {
            local_content_mask,
            ..make_mono_sprite(0, 0, 0.0)
        };
        let path = ScenePath::new(&build_96_vertex_path(0), 1.0, transformation);
        [
            Shadow {
                order: 0,
                blur_radius: ScaledPixels(4.0),
                bounds,
                corner_radii: Default::default(),
                content_mask,
                color: Default::default(),
                element_bounds: bounds,
                element_corner_radii: Default::default(),
                inset: 0,
                pad: 0,
                transformation,
                local_content_mask,
                pad2: [0; 2],
            }
            .into(),
            Quad {
                bounds,
                content_mask,
                local_content_mask,
                ..Default::default()
            }
            .into(),
            ScenePath {
                content_mask,
                local_content_mask,
                ..path
            }
            .into(),
            Underline {
                order: 0,
                pad: 0,
                bounds,
                content_mask,
                color: Default::default(),
                thickness: ScaledPixels(1.0),
                wavy: false.into(),
                transformation,
                local_content_mask,
                pad2: [0; 2],
            }
            .into(),
            sprite.into(),
            SubpixelSprite {
                order: 0,
                pad: 0,
                tile: sprite.tile,
                bounds,
                content_mask,
                color: Default::default(),
                transformation,
                local_content_mask,
            }
            .into(),
            PolychromeSprite {
                order: 0,
                pad: 0,
                tile: sprite.tile,
                grayscale: false.into(),
                opacity: 1.0,
                bounds,
                content_mask,
                corner_radii: Default::default(),
                transformation,
                local_content_mask,
                pad2: [0; 2],
            }
            .into(),
        ]
    }

    #[test]
    fn scene_keeps_and_replays_only_primitives_with_a_local_clip_area() {
        let rect = |x, y, width, height| ContentMask {
            bounds: Bounds::new(
                point(ScaledPixels(x), ScaledPixels(y)),
                size(ScaledPixels(width), ScaledPixels(height)),
            ),
        };
        let clips = [
            ("zero width", rect(4.5, 0.0, 0.0, 20.0), 0),
            ("zero height", rect(0.0, 4.5, 20.0, 0.0), 0),
            ("partial", rect(4.0, 4.0, 100.0, 100.0), 1),
            (
                "unclipped",
                crate::scene::unbounded_scaled_content_mask(),
                1,
            ),
        ];
        for (clip, mask, kept) in clips {
            for (kind, primitive) in locally_clipped_primitives(mask).into_iter().enumerate() {
                let (mut scene, mut replayed) = (Scene::default(), Scene::default());
                scene.insert_primitive(primitive);
                replayed.replay(0..scene.len(), &scene);
                for scene in [&scene, &replayed] {
                    let counts = (scene.primitives(false), scene.len());
                    assert_eq!(counts, (kept, kept), "primitive {kind}, {clip}");
                }
            }
        }
    }

    fn swap_shrink_clear(rendered: &mut Scene, next: &mut Scene) {
        mem::swap(rendered, next);
        shrink_root(rendered, next);
        next.clear();
    }

    #[test]
    fn shrink_root_releases_both_scenes_and_sort_scratch_after_two_small_frames_preserving_replay()
    {
        let (mut rendered, mut next) = (Scene::default(), Scene::default());
        for _ in 0..2 {
            paint_and_finish_frame(&mut next, 2500, 9000, true);
            next.surfaces.reserve(128);
            next.sort_scratch.surfaces.reserve(128);
            next.shadows.reserve(1024);
            next.sort_scratch.shadows.reserve(1024);
            // Also populate 64-bit keys on a non-wide sort pass.
            next.monochrome_sprites.clear();
            paint_and_finish_frame(&mut next, 0, 9000, false);
            swap_shrink_clear(&mut rendered, &mut next);
        }
        assert!(rendered.paint_operations.capacity() > 2048);
        assert!(next.paint_operations.capacity() > 2048);
        assert!(rendered.sort_scratch.monochrome_sprites.capacity() > 2048);
        assert!(next.sort_scratch.monochrome_sprites.capacity() > 2048);
        assert!(rendered.sort_scratch.permutation.order.capacity() > 2048);
        assert!(rendered.sort_scratch.permutation.keys.capacity() > 2048);
        assert!(rendered.sort_scratch.permutation.wide_keys.capacity() > 2048);
        assert_eq!(rendered.subpixel_sprites.capacity(), 0);
        assert_eq!(next.subpixel_sprites.capacity(), 0);

        // First small frame: previous frame was still giant, so neither buffer shrinks yet.
        let prev_rendered_ops_cap = rendered.paint_operations.capacity();
        paint_and_finish_frame(&mut next, 20, 10, false);
        swap_shrink_clear(&mut rendered, &mut next);
        assert_eq!(next.paint_operations.capacity(), prev_rendered_ops_cap);

        // Second consecutive small frame: both scenes, sort_scratch, and permutation shrink.
        paint_and_finish_frame(&mut next, 20, 10, false);
        swap_shrink_clear(&mut rendered, &mut next);
        for scene in [&rendered, &next] {
            assert!(scene.paint_operations.capacity() <= 2048);
            assert!(scene.quads.capacity() <= 512);
            assert!(scene.sort_scratch.quads.capacity() <= 512);
            assert!(scene.monochrome_sprites.capacity() <= 2048);
            assert!(scene.sort_scratch.monochrome_sprites.capacity() <= 2048);
            assert!(scene.shadows.capacity() <= 128);
            assert!(scene.sort_scratch.shadows.capacity() <= 128);
            assert!(scene.surfaces.capacity() <= 16);
            assert!(scene.sort_scratch.surfaces.capacity() <= 16);
            assert_eq!(scene.subpixel_sprites.capacity(), 0);
            assert_eq!(scene.sort_scratch.subpixel_sprites.capacity(), 0);
            let p = &scene.sort_scratch.permutation;
            assert!(p.order.capacity() <= 2048);
            assert!(p.counts.capacity() <= 8192);
            assert!(p.keys.capacity() <= 2048);
            assert!(p.wide_keys.capacity() <= 2048);
        }

        // Rendered frame content and replay remain 100% intact after shrinking.
        assert_eq!(
            (rendered.quads.len(), rendered.monochrome_sprites.len()),
            (20, 10)
        );
        let mut replayed = Scene::default();
        replayed.replay(0..rendered.len(), &rendered);
        replayed.finish();
        assert_eq!(replayed.quads.len(), rendered.quads.len());
        assert_eq!(
            replayed.monochrome_sprites.len(),
            rendered.monochrome_sprites.len()
        );
    }

    fn buffer_ptrs(rendered: &Scene, next: &Scene) -> ([usize; 2], [usize; 4], [usize; 4]) {
        let mut ops = [
            rendered.paint_operations.as_ptr() as usize,
            next.paint_operations.as_ptr() as usize,
        ];
        let mut quads = [
            rendered.quads.as_ptr() as usize,
            next.quads.as_ptr() as usize,
            rendered.sort_scratch.quads.as_ptr() as usize,
            next.sort_scratch.quads.as_ptr() as usize,
        ];
        let mut sprites = [
            rendered.monochrome_sprites.as_ptr() as usize,
            next.monochrome_sprites.as_ptr() as usize,
            rendered.sort_scratch.monochrome_sprites.as_ptr() as usize,
            next.sort_scratch.monochrome_sprites.as_ptr() as usize,
        ];
        ops.sort_unstable();
        quads.sort_unstable();
        sprites.sort_unstable();
        (ops, quads, sprites)
    }

    #[test]
    fn shrink_root_avoids_reallocation_in_steady_state_and_alternating_frames() {
        // Steady-state ~2048-op frames (D2-scroll tier): zero reallocations after warmup.
        let (mut rendered, mut next) = (Scene::default(), Scene::default());
        for _ in 0..4 {
            paint_and_finish_frame(&mut next, 400, 1600, false);
            swap_shrink_clear(&mut rendered, &mut next);
        }
        assert_eq!(rendered.paint_operations.len(), 2000);
        let steady_ptrs = buffer_ptrs(&rendered, &next);
        for _ in 0..6 {
            paint_and_finish_frame(&mut next, 400, 1600, false);
            swap_shrink_clear(&mut rendered, &mut next);
            assert_eq!(buffer_ptrs(&rendered, &next), steady_ptrs);
        }

        // Alternating big (1000 quads, 3000 sprites) <-> small (100 quads, 100 sprites):
        // hysteresis peak = max(current, prev) keeps buffers stable with zero reallocations.
        let (mut rendered, mut next) = (Scene::default(), Scene::default());
        for _ in 0..4 {
            paint_and_finish_frame(&mut next, 1000, 3000, false);
            swap_shrink_clear(&mut rendered, &mut next);
        }
        let alt_ptrs = buffer_ptrs(&rendered, &next);
        for i in 0..8 {
            let (q, s) = if i % 2 == 0 { (100, 100) } else { (1000, 3000) };
            paint_and_finish_frame(&mut next, q, s, false);
            swap_shrink_clear(&mut rendered, &mut next);
            assert_eq!(buffer_ptrs(&rendered, &next), alt_ptrs);
        }

        // skip_paint_operations scene stays at zero paint_operations capacity.
        let (mut a, mut b) = (Scene::default(), Scene::default());
        a.skip_paint_operations = true;
        b.skip_paint_operations = true;
        shrink_root(&mut a, &mut b);
        assert_eq!(
            (a.paint_operations.capacity(), b.paint_operations.capacity()),
            (0, 0)
        );
    }
}
