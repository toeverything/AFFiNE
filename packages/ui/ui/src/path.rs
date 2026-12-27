//! Tessellated paths: triangles built once and shared by every frame that
//! draws them.
//!
//! A [`Path`] keeps its triangles in [`PathVertices`], behind an `Arc` and an
//! identity of its own. Painting a path gives the scene a [`ScenePath`] that
//! shares those triangles and says how to place them: the GPU scales them by
//! the window's scale factor and maps them through the paint transformation,
//! so a frame copies no vertex, and a renderer uploads the triangles of an
//! identity once and draws them again in every later frame.

use std::{
    fmt::{self, Debug},
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{
    Background, Bounds, ContentMask, DrawOrder, Pixels, Point, ScaledPixels, TransformationMatrix,
    point,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs)]
pub struct PathId(pub usize);

/// The identity of one set of path triangles. Every change to a path's
/// triangles gives them a new identity, and no identity is ever given twice,
/// so triangles that a renderer keeps under an identity are always the
/// triangles of that identity.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PathGeometryId(u64);

impl PathGeometryId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The triangles of a path, three vertices each, shared by its clones.
///
/// They read as a slice of [`PathVertex`]. A clone shares them and their
/// identity; a change copies them first if they are shared, and gives them a
/// new [`PathGeometryId`].
#[derive(Clone)]
pub struct PathVertices<P: Clone + Debug + Default + PartialEq> {
    vertices: Arc<Vec<PathVertex<P>>>,
    id: PathGeometryId,
}

impl<P: Clone + Debug + Default + PartialEq> PathVertices<P> {
    /// The identity of these triangles.
    pub fn id(&self) -> PathGeometryId {
        self.id
    }

    fn make_mut(&mut self) -> &mut Vec<PathVertex<P>> {
        self.id = PathGeometryId::next();
        Arc::make_mut(&mut self.vertices)
    }
}

impl<P: Clone + Debug + Default + PartialEq> Default for PathVertices<P> {
    fn default() -> Self {
        Self::from(Vec::new())
    }
}

impl<P: Clone + Debug + Default + PartialEq> From<Vec<PathVertex<P>>> for PathVertices<P> {
    fn from(vertices: Vec<PathVertex<P>>) -> Self {
        Self {
            vertices: Arc::new(vertices),
            id: PathGeometryId::next(),
        }
    }
}

impl<P: Clone + Debug + Default + PartialEq> FromIterator<PathVertex<P>> for PathVertices<P> {
    fn from_iter<I: IntoIterator<Item = PathVertex<P>>>(vertices: I) -> Self {
        Self::from(vertices.into_iter().collect::<Vec<_>>())
    }
}

impl<P: Clone + Debug + Default + PartialEq> Deref for PathVertices<P> {
    type Target = [PathVertex<P>];

    fn deref(&self) -> &[PathVertex<P>] {
        &self.vertices
    }
}

impl<P: Clone + Debug + Default + PartialEq> Debug for PathVertices<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PathVertices")
            .field("id", &self.id)
            .field("len", &self.vertices.len())
            .finish()
    }
}

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    /// The bounds of every vertex.
    pub bounds: Bounds<P>,
    /// The triangles, in the path's own space.
    pub vertices: PathVertices<P>,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            vertices: PathVertices::default(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            contour_count: 0,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        for corner in [xy.0, xy.1, xy.2] {
            self.bounds = self.bounds.union(&Bounds {
                origin: corner,
                size: Default::default(),
            });
        }
        self.vertices.make_mut().extend([
            PathVertex {
                xy_position: xy.0,
                st_position: st.0,
            },
            PathVertex {
                xy_position: xy.1,
                st_position: st.1,
            },
            PathVertex {
                xy_position: xy.2,
                st_position: st.2,
            },
        ]);
    }
}

/// A vertex of a path's triangles: where it is in the path's space, and
/// where it is on the curve the triangle approximates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub xy_position: Point<P>,
    pub st_position: Point<f32>,
}

const _: () = assert!(std::mem::size_of::<PathVertex<Pixels>>() == 16);

/// A painted path as the scene draws it: the path's triangles, shared with
/// the path, and how they are placed. A vertex lands at
/// `transformation(xy_position * scale_factor)`. The GPU computes that for
/// transformations without rotation or skew, and the CPU for the others (see
/// `needs_cpu_placement`).
#[derive(Clone, Debug)]
#[expect(missing_docs)]
pub struct ScenePath {
    pub id: PathId,
    pub order: DrawOrder,
    /// The bounds of the drawn triangles on the screen.
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    /// A clip in the scaled space before `transformation`.
    pub local_content_mask: ContentMask<ScaledPixels>,
    pub color: Background,
    pub scale_factor: f32,
    pub transformation: TransformationMatrix,
    pub vertices: PathVertices<Pixels>,
}

impl ScenePath {
    /// Places `path` with the window's `scale_factor` and paint
    /// `transformation`, unclipped and without a fill yet.
    pub(crate) fn new(
        path: &Path<Pixels>,
        scale_factor: f32,
        transformation: TransformationMatrix,
    ) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            bounds: transformation.map_bounds(path.bounds.scale(scale_factor)),
            content_mask: ContentMask::default(),
            local_content_mask: crate::scene::unbounded_scaled_content_mask(),
            color: Background::default(),
            scale_factor,
            transformation,
            vertices: path.vertices.clone(),
        }
    }

    /// The part of the bounds within the content mask.
    pub fn clipped_bounds(&self) -> Bounds<ScaledPixels> {
        self.bounds.intersect(&self.content_mask.bounds)
    }

    /// Whether the CPU places the triangles on the screen.
    ///
    /// The GPU may fuse `a * x + b * y` into one rounding where the CPU
    /// rounds twice. Without rotation or skew, `b` is zero, so both give the
    /// same `f32`. With them, an edge can move by one unit in the last place
    /// and change a pixel, so the CPU places those triangles as it always did.
    pub(crate) fn needs_cpu_placement(&self) -> bool {
        let [[_, b], [c, _]] = self.transformation.rotation_scale;
        b != 0. || c != 0.
    }

    /// The triangles on the screen, placed by the CPU: the scaled vertex
    /// mapped through the transformation, as `TransformationMatrix::apply_scaled`
    /// rounds it.
    pub(crate) fn placed_on_cpu(&self) -> PathVertices<Pixels> {
        self.vertices
            .iter()
            .map(|vertex| {
                let placed = self
                    .transformation
                    .apply_scaled(vertex.xy_position.scale(self.scale_factor));
                PathVertex {
                    xy_position: point(Pixels(placed.x.0), Pixels(placed.y.0)),
                    st_position: vertex.st_position,
                }
            })
            .collect()
    }

    /// What the GPU draws the path's triangles with, from vertex `first` of
    /// the path pool, and with the screen positions from vertex `placed`, if
    /// the CPU placed them.
    pub(crate) fn instance(&self, first: u32, placed: Option<u32>) -> PathInstance {
        PathInstance {
            color: self.color,
            bounds: self.clipped_bounds(),
            local_content_mask: self.local_content_mask,
            transformation: self.transformation,
            scale_factor: self.scale_factor,
            first,
            placed: placed.unwrap_or(NOT_PLACED),
            pad: 0,
        }
    }
}

/// `PathInstance::placed` of triangles that the GPU places.
pub(crate) const NOT_PLACED: u32 = u32::MAX;

/// The record shaders read for each path they rasterize, beside the path's
/// triangles. Its layout matches `PathInstance` in the shaders.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct PathInstance {
    /// The fill.
    pub color: Background,
    /// The screen bounds, clipped to the content mask.
    pub bounds: Bounds<ScaledPixels>,
    /// A clip in the scaled space before `transformation`.
    pub local_content_mask: ContentMask<ScaledPixels>,
    /// Maps the scaled vertices to the screen.
    pub transformation: TransformationMatrix,
    /// Scales the vertices from logical to device pixels.
    pub scale_factor: f32,
    /// The pool vertex of the first vertex the path draws.
    pub first: u32,
    /// The pool vertex of the screen position of the first vertex, which
    /// the CPU placed, or `u32::MAX` for the GPU to place them.
    pub placed: u32,
    /// Keeps the size a multiple of 16 bytes.
    pub pad: u32,
}

const _: () = assert!(std::mem::size_of::<PathInstance>() == 144);

impl From<ScenePath> for crate::Primitive {
    fn from(path: ScenePath) -> Self {
        crate::Primitive::Path(path)
    }
}
