//! Path triangles kept on the GPU from one frame to the next.
//!
//! Painting a path shares its triangles with the scene (`ScenePath`), under
//! an identity that changes whenever they do. A renderer keeps the triangles
//! of each identity in one pool of vertices: the first frame that draws an
//! identity appends its triangles after the last ones, and every later frame
//! draws them from where they are, so a frame that draws only triangles it
//! drew before uploads none.
//!
//! The pool is never written where a frame may still read it. Appending
//! writes only vertices no frame drew. When the triangles to append do not
//! fit, or the triangles drawn use under an eighth of the pool, a new pool
//! takes its place, sized for the triangles of the frame, and only those are
//! written into it; frames that drew from the old pool keep it until they
//! are done. Each pool is at most `max` vertices.
//!
//! Rotated and skewed paths also keep the screen positions the CPU placed
//! them at (`ScenePath::needs_cpu_placement`), under the identity of their
//! triangles, transformation and scale factor, for as long as consecutive
//! frames draw them so.

use std::ops::Range;

use anyhow::{Result, ensure};

use crate::{
    PathGeometryId, PathVertex, PathVertices, Pixels, ScenePath, collections::FxHashMap,
    path::PathInstance,
};

/// The fewest vertices a pool holds: 1 MiB of them.
pub(crate) const MIN_POOL_VERTICES: u32 = 1 << 16;

/// Where the triangles of an identity are in the pool, and the last frame
/// that drew them.
#[derive(Clone, Copy)]
struct Placed {
    start: u32,
    frame: u64,
}

/// A slot that a frame reserved before it knew where the triangles go.
const UNPLACED: u32 = u32::MAX;

/// The identities in the pool and where their triangles are.
#[derive(Default)]
pub(crate) struct ResidentPaths {
    slots: Slots,
    /// Screen positions the CPU placed, and the last frame that drew them.
    cpu_placed: FxHashMap<Placement, (PathVertices<Pixels>, u64)>,
}

/// Where the pool holds each identity's triangles.
#[derive(Default)]
struct Slots {
    placed: FxHashMap<PathGeometryId, Placed>,
    frame: u64,
    /// The vertices of the pool, those written first.
    used: u32,
    capacity: u32,
    /// The vertices the current frame draws so far.
    drawn: u64,
    staged: Vec<PathVertex<Pixels>>,
}

/// The identity of triangles, and the bits of the transformation and scale
/// factor the CPU placed them with.
type Placement = (PathGeometryId, [u32; 7]);

fn placement(path: &ScenePath) -> Placement {
    let t = path.transformation;
    let [[a, b], [c, d]] = t.rotation_scale;
    let [x, y] = t.translation;
    let bits = [a, b, c, d, x, y, path.scale_factor].map(f32::to_bits);
    (path.vertices.id(), bits)
}

/// What `ResidentPaths::place` asks the renderer to do before it draws.
#[derive(Debug, PartialEq)]
pub(crate) struct Upload<'a> {
    /// A new pool of this many vertices takes the place of the old one.
    pub(crate) new_pool: Option<u32>,
    /// The vertex of the pool where `vertices` go.
    pub(crate) first: u32,
    pub(crate) vertices: &'a [PathVertex<Pixels>],
}

impl ResidentPaths {
    /// Starts a frame: it places the triangles of `paths`, and the screen
    /// positions of those the CPU places, and returns what to upload for
    /// them. Triangles drawn more than once in the frame are uploaded once.
    /// After an error, call `reset`: the pool may lack triangles it lists.
    pub(crate) fn place_paths(&mut self, paths: &[&ScenePath], max: u32) -> Result<Upload<'_>> {
        let frame = self.slots.frame;
        self.cpu_placed.retain(|_, (_, drawn)| *drawn == frame);
        self.slots.frame += 1;
        self.slots.drawn = 0;
        for path in paths.iter().filter(|path| path.needs_cpu_placement()) {
            let (_, drawn) = self
                .cpu_placed
                .entry(placement(path))
                .or_insert_with(|| (path.placed_on_cpu(), 0));
            *drawn = frame + 1;
        }
        let cpu_placed = &self.cpu_placed;
        let sets = paths.iter().flat_map(|path| {
            let placed = path
                .needs_cpu_placement()
                .then(|| cpu_placed.get(&placement(path)));
            std::iter::once(&path.vertices).chain(placed.flatten().map(|(placed, _)| placed))
        });
        self.slots.place(sets, max)
    }

    /// Forgets every triangle, after a frame failed to upload what it placed.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// What the GPU draws `path` with, which the frame placed.
    pub(crate) fn instance(&self, path: &ScenePath) -> PathInstance {
        let placed = path
            .needs_cpu_placement()
            .then(|| self.cpu_placed.get(&placement(path)))
            .flatten()
            .map(|(placed, _)| self.range(placed).start);
        path.instance(self.range(&path.vertices).start, placed)
    }

    /// Where the pool holds `vertices`, if the frame placed them: an empty
    /// range if not, or if there are none.
    pub(crate) fn range(&self, vertices: &PathVertices<Pixels>) -> Range<u32> {
        match self.slots.placed.get(&vertices.id()) {
            Some(placed) if placed.frame == self.slots.frame && placed.start != UNPLACED => {
                placed.start..placed.start + vertices.len() as u32
            }
            _ => 0..0,
        }
    }
}

impl Slots {
    /// Finds a place in the pool for the triangles of each of `paths`, in
    /// order, and returns what to upload for them.
    fn place<'a, 'p>(
        &'a mut self,
        paths: impl Iterator<Item = &'p PathVertices<Pixels>> + Clone,
        max: u32,
    ) -> Result<Upload<'a>> {
        let frame = self.frame;
        let mut added = 0u64;
        let mut placed_now = 0u64;
        for vertices in paths.clone().filter(|vertices| !vertices.is_empty()) {
            let len = vertices.len() as u64;
            let entry = self.placed.entry(vertices.id()).or_insert(Placed {
                start: UNPLACED,
                frame: 0,
            });
            if entry.frame == frame {
                continue;
            }
            if entry.start == UNPLACED {
                added += len;
            }
            entry.frame = frame;
            placed_now += len;
            self.drawn += len;
        }

        self.staged.clear();
        let overflows = u64::from(self.used) + added > u64::from(self.capacity);
        let oversized =
            self.capacity > MIN_POOL_VERTICES && self.drawn * 8 < u64::from(self.capacity);
        let new_pool = if overflows || oversized {
            ensure!(
                placed_now <= u64::from(max),
                "path triangles need {placed_now} vertices, above the pool maximum of {max}"
            );
            let wanted = placed_now.saturating_mul(2).next_power_of_two();
            self.capacity = wanted.clamp(u64::from(MIN_POOL_VERTICES), u64::from(max)) as u32;
            self.placed.retain(|_, placed| placed.frame == frame);
            for placed in self.placed.values_mut() {
                placed.start = UNPLACED;
            }
            self.used = 0;
            Some(self.capacity)
        } else {
            None
        };

        let first = self.used;
        for vertices in paths {
            if let Some(placed) = self.placed.get_mut(&vertices.id())
                && placed.start == UNPLACED
            {
                placed.start = self.used;
                self.used += vertices.len() as u32;
                self.staged.extend_from_slice(vertices);
            }
        }
        Ok(Upload {
            new_pool,
            first,
            vertices: &self.staged,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Path, Radians, ScaledPixels, TransformationMatrix, path::NOT_PLACED, point, px, size,
    };

    fn triangles(count: usize) -> PathVertices<Pixels> {
        let mut path = Path::new(point(px(0.), px(0.)));
        for i in 0..count {
            let x = px(i as f32);
            path.push_triangle(
                (
                    point(x, px(0.)),
                    point(x, px(1.)),
                    point(x + px(1.), px(0.)),
                ),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        path.vertices
    }

    fn painted(vertices: &PathVertices<Pixels>, transformation: TransformationMatrix) -> ScenePath {
        let mut path = Path::new(point(px(0.), px(0.)));
        path.vertices = vertices.clone();
        ScenePath::new(&path, 1.5, transformation)
    }

    /// Places `paths` in a new frame and returns the uploaded vertex count,
    /// whether a new pool was made, and each path's range.
    fn frame(
        resident: &mut ResidentPaths,
        paths: &[&PathVertices<Pixels>],
        max: u32,
    ) -> (usize, Option<u32>, Vec<Range<u32>>) {
        let painted: Vec<ScenePath> = paths
            .iter()
            .map(|vertices| painted(vertices, TransformationMatrix::unit()))
            .collect();
        let painted: Vec<&ScenePath> = painted.iter().collect();
        let upload = resident.place_paths(&painted, max).expect("paths fit");
        let (count, new_pool) = (upload.vertices.len(), upload.new_pool);
        let ranges = paths.iter().map(|path| resident.range(path)).collect();
        (count, new_pool, ranges)
    }

    #[test]
    fn resident_paths_upload_triangles_once_and_reuse_them_until_the_pool_turns_over() {
        let a = triangles(10);
        let b = triangles(20);
        let empty = PathVertices::default();
        let mut changed = a.clone();
        let mut path = Path::new(point(px(0.), px(0.)));
        path.vertices = changed.clone();
        path.push_triangle(
            (
                point(px(0.), px(0.)),
                point(px(1.), px(1.)),
                point(px(2.), px(0.)),
            ),
            (point(0., 1.), point(0., 1.), point(0., 1.)),
        );
        changed = path.vertices;
        assert_ne!(
            changed.id(),
            a.id(),
            "a change gives the triangles a new identity"
        );
        assert_eq!(a.clone().id(), a.id(), "a clone shares the identity");

        let mut resident = ResidentPaths::default();
        let max = 1 << 20;
        // (frame's paths, uploaded vertices, new pool, ranges)
        let cases: [(&[&PathVertices<Pixels>], usize, Option<u32>, &[Range<u32>]); 5] = [
            (
                &[&a, &b, &a],
                90,
                Some(MIN_POOL_VERTICES),
                &[0..30, 30..90, 0..30],
            ),
            (&[&a, &empty, &b], 0, None, &[0..30, 0..0, 30..90]),
            (&[&b, &changed], 33, None, &[30..90, 90..123]),
            (&[&changed, &a], 0, None, &[90..123, 0..30]),
            (&[], 0, None, &[]),
        ];
        for (index, (paths, uploaded, new_pool, ranges)) in cases.into_iter().enumerate() {
            let placed = frame(&mut resident, paths, max);
            assert_eq!(
                placed,
                (uploaded, new_pool, ranges.to_vec()),
                "frame {index}"
            );
        }

        // Triangles that do not fit turn the pool over: the new pool holds
        // only this frame's triangles, from its start.
        let big = triangles(MIN_POOL_VERTICES as usize / 3);
        let (uploaded, new_pool, ranges) = frame(&mut resident, &[&b, &big], max);
        assert_eq!(new_pool, Some(MIN_POOL_VERTICES * 4));
        assert_eq!(uploaded, 60 + big.len());
        assert_eq!(ranges, vec![0..60, 60..60 + big.len() as u32]);
        assert_eq!(frame(&mut resident, &[&big, &b], max).0, 0);

        // Drawing under an eighth of a pool larger than the least shrinks it.
        let (uploaded, new_pool, ranges) = frame(&mut resident, &[&a], max);
        assert_eq!(
            (uploaded, new_pool, ranges),
            (30, Some(MIN_POOL_VERTICES), vec![0..30])
        );
        assert_eq!(
            frame(&mut resident, &[&big], max).1,
            Some(MIN_POOL_VERTICES * 2)
        );

        // A frame larger than the most a pool holds is an error.
        let mut resident = ResidentPaths::default();
        let big = painted(&big, TransformationMatrix::unit());
        assert!(resident.place_paths(&[&big], 100).is_err());
    }

    #[test]
    fn resident_paths_upload_everything_again_after_a_reset() {
        let a = triangles(10);
        let mut resident = ResidentPaths::default();
        let max = 1 << 20;
        assert_eq!(frame(&mut resident, &[&a], max).0, 30);
        assert_eq!(frame(&mut resident, &[&a], max).0, 0);
        // A renderer resets after it failed to make or write a pool.
        resident.reset();
        let placed = frame(&mut resident, &[&a], max);
        assert_eq!(placed, (30, Some(MIN_POOL_VERTICES), vec![0..30]));
    }

    #[test]
    fn resident_paths_keep_cpu_placed_screen_positions_of_rotated_paths() {
        let a = triangles(10);
        let rotated = TransformationMatrix::unit()
            .translate(point(ScaledPixels(10.5), ScaledPixels(3.25)))
            .rotate(Radians(0.3));
        let moved = rotated.translate(point(ScaledPixels(0.125), ScaledPixels(0.)));
        let mut resident = ResidentPaths::default();
        let max = 1 << 20;
        // (transformation, uploaded vertices, placed by the CPU)
        let cases = [
            (rotated, 60, true),
            (rotated, 0, true),
            (moved, 30, true),
            (TransformationMatrix::unit().scale(size(2., 2.)), 0, false),
        ];
        for (index, (transformation, uploaded, on_cpu)) in cases.into_iter().enumerate() {
            let path = painted(&a, transformation);
            let upload = resident.place_paths(&[&path], max).expect("paths fit");
            assert_eq!(upload.vertices.len(), uploaded, "frame {index}");
            let instance = resident.instance(&path);
            assert_eq!(instance.first, resident.range(&a).start, "frame {index}");
            assert_eq!(instance.placed != NOT_PLACED, on_cpu, "frame {index}");
            if on_cpu {
                let placed = path.placed_on_cpu();
                let first = instance.placed as usize;
                let expected = transformation.apply_scaled(a[4].xy_position.scale(1.5));
                assert_eq!(placed[4].xy_position.x.0, expected.x.0);
                assert!(first != instance.first as usize);
            }
        }
        // Screen positions stay for the frame after the last that drew them.
        assert_eq!(resident.cpu_placed.len(), 1);
        frame(&mut resident, &[&a], max);
        assert!(resident.cpu_placed.is_empty());
    }
}
