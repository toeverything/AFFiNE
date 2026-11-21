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

impl Scene {}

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
}
