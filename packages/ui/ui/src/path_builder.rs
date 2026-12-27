use anyhow::Error;
use etagere::euclid::{Point2D, Vector2D};
use lyon::geom::Angle;
use lyon::math::{Vector, vector};
use lyon::path::traits::SvgPathBuilder;
use lyon::path::{ArcFlags, Polygon};
use lyon::tessellation::{
    BuffersBuilder, FillTessellator, FillVertex, StrokeTessellator, StrokeVertex, VertexBuffers,
};

pub use lyon::math::Transform;
pub use lyon::tessellation::{FillOptions, FillRule, StrokeOptions};

use crate::{Path, Pixels, Point, point, px};

/// Style of the PathBuilder
pub enum PathStyle {
    /// Stroke style
    Stroke(StrokeOptions),
    /// Fill style
    Fill(FillOptions),
}

/// A [`Path`] builder.
pub struct PathBuilder {
    pub(crate) raw: lyon::path::builder::WithSvg<lyon::path::BuilderImpl>,
    pub(crate) transform: Option<lyon::math::Transform>,
    /// PathStyle of the PathBuilder
    pub style: PathStyle,
    pub(crate) dash_array: Option<Vec<Pixels>>,
}

impl From<lyon::path::Builder> for PathBuilder {
    fn from(builder: lyon::path::Builder) -> Self {
        Self::from(builder.with_svg())
    }
}

impl From<lyon::path::builder::WithSvg<lyon::path::BuilderImpl>> for PathBuilder {
    fn from(raw: lyon::path::builder::WithSvg<lyon::path::BuilderImpl>) -> Self {
        Self {
            raw,
            ..Default::default()
        }
    }
}

impl From<lyon::math::Point> for Point<Pixels> {
    fn from(p: lyon::math::Point) -> Self {
        point(px(p.x), px(p.y))
    }
}

impl From<Point<Pixels>> for lyon::math::Point {
    fn from(p: Point<Pixels>) -> Self {
        lyon::math::point(p.x.0, p.y.0)
    }
}

impl From<Point<Pixels>> for Vector {
    fn from(p: Point<Pixels>) -> Self {
        vector(p.x.0, p.y.0)
    }
}

impl From<Point<Pixels>> for Point2D<f32, Pixels> {
    fn from(p: Point<Pixels>) -> Self {
        Point2D::new(p.x.0, p.y.0)
    }
}

impl Default for PathBuilder {
    fn default() -> Self {
        Self {
            raw: lyon::path::Path::builder().with_svg(),
            style: PathStyle::Fill(FillOptions::default()),
            transform: None,
            dash_array: None,
        }
    }
}

impl PathBuilder {
    /// Creates a new [`PathBuilder`] to build a Stroke path.
    pub fn stroke(width: Pixels) -> Self {
        Self {
            style: PathStyle::Stroke(StrokeOptions::default().with_line_width(width.0)),
            ..Self::default()
        }
    }

    /// Creates a new [`PathBuilder`] to build a Fill path.
    pub fn fill() -> Self {
        Self::default()
    }

    /// Sets the style of the [`PathBuilder`].
    pub fn with_style(self, style: PathStyle) -> Self {
        Self { style, ..self }
    }

    /// Sets the dash array of the [`PathBuilder`].
    ///
    /// [MDN](https://developer.mozilla.org/en-US/docs/Web/SVG/Reference/Attribute/stroke-dasharray)
    pub fn dash_array(mut self, dash_array: &[Pixels]) -> Self {
        let mut array = dash_array.to_vec();
        if array.len() % 2 == 1 {
            array.extend_from_slice(dash_array);
        }
        self.dash_array = Some(array);
        self
    }

    /// Move the current point to the given point.
    #[inline]
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.raw.move_to(to.into());
    }

    /// Draw a straight line from the current point to the given point.
    #[inline]
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.raw.line_to(to.into());
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    #[inline]
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.raw.quadratic_bezier_to(ctrl.into(), to.into());
    }

    /// Adds a cubic Bézier to the [`Path`] given its two control points
    /// and its end point.
    #[inline]
    pub fn cubic_bezier_to(
        &mut self,
        to: Point<Pixels>,
        control_a: Point<Pixels>,
        control_b: Point<Pixels>,
    ) {
        self.raw
            .cubic_bezier_to(control_a.into(), control_b.into(), to.into());
    }

    /// Adds an elliptical arc.
    pub fn arc_to(
        &mut self,
        radii: Point<Pixels>,
        x_rotation: Pixels,
        large_arc: bool,
        sweep: bool,
        to: Point<Pixels>,
    ) {
        self.raw.arc_to(
            radii.into(),
            Angle::degrees(x_rotation.into()),
            ArcFlags { large_arc, sweep },
            to.into(),
        );
    }

    /// Equivalent to `arc_to` in relative coordinates.
    pub fn relative_arc_to(
        &mut self,
        radii: Point<Pixels>,
        x_rotation: Pixels,
        large_arc: bool,
        sweep: bool,
        to: Point<Pixels>,
    ) {
        self.raw.relative_arc_to(
            radii.into(),
            Angle::degrees(x_rotation.into()),
            ArcFlags { large_arc, sweep },
            to.into(),
        );
    }

    /// Adds a polygon.
    pub fn add_polygon(&mut self, points: &[Point<Pixels>], closed: bool) {
        let points = points.iter().copied().map(|p| p.into()).collect::<Vec<_>>();
        self.raw.add_polygon(Polygon {
            points: points.as_ref(),
            closed,
        });
    }

    /// Close the current sub-path.
    #[inline]
    pub fn close(&mut self) {
        self.raw.close();
    }

    /// Applies a transform to the path.
    #[inline]
    pub fn transform(&mut self, transform: Transform) {
        self.transform = Some(transform);
    }

    /// Applies a translation to the path.
    #[inline]
    pub fn translate(&mut self, to: Point<Pixels>) {
        let t = self.transform.unwrap_or_default();
        self.transform = Some(t.then_translate(Vector2D::new(to.x.0, to.y.0)));
    }

    /// Applies a scale to the path.
    #[inline]
    pub fn scale(&mut self, scale: f32) {
        self.transform = Some(self.transform.unwrap_or_default().then_scale(scale, scale));
    }

    /// Applies a rotation to the path.
    ///
    /// The `angle` is in degrees value in the range 0.0 to 360.0.
    #[inline]
    pub fn rotate(&mut self, angle: f32) {
        let t = self.transform.unwrap_or_default();
        self.transform = Some(t.then_rotate(Angle::radians(angle.to_radians())));
    }

    /// Builds into a [`Path`].
    #[inline]
    pub fn build(self) -> Result<Path<Pixels>, Error> {
        crate::fast::path_cache::build(self)
    }

    pub(crate) fn tessellate_fill(
        path: &lyon::path::Path,
        options: &FillOptions,
    ) -> Result<Path<Pixels>, Error> {
        let mut buf: VertexBuffers<lyon::math::Point, u16> = VertexBuffers::new();
        FillTessellator::new().tessellate_path(
            path,
            options,
            &mut BuffersBuilder::new(&mut buf, |v: FillVertex| v.position()),
        )?;
        Ok(Self::build_path(buf))
    }

    pub(crate) fn tessellate_stroke(
        dash_array: Option<Vec<Pixels>>,
        path: &lyon::path::Path,
        options: &StrokeOptions,
    ) -> Result<Path<Pixels>, Error> {
        if let Some(da) = dash_array.filter(|da| da.iter().any(|d| d.0 > 0.0)) {
            use lyon::algorithms::measure::{PathMeasurements, SampleType};
            use lyon::path::Event;
            let (mut out, mut sub, mut has_seg) = (
                lyon::path::Path::builder(),
                lyon::path::Path::builder(),
                false,
            );
            for event in path.iter() {
                match event {
                    Event::Begin { at } => {
                        sub = lyon::path::Path::builder();
                        sub.begin(at);
                        has_seg = false;
                    }
                    Event::Line { to, .. } => {
                        sub.line_to(to);
                        has_seg = true;
                    }
                    Event::Quadratic { ctrl, to, .. } => {
                        sub.quadratic_bezier_to(ctrl, to);
                        has_seg = true;
                    }
                    Event::Cubic {
                        ctrl1, ctrl2, to, ..
                    } => {
                        sub.cubic_bezier_to(ctrl1, ctrl2, to);
                        has_seg = true;
                    }
                    Event::End { close, .. } => {
                        sub.end(close);
                        if !has_seg {
                            continue;
                        }
                        let sp = std::mem::replace(&mut sub, lyon::path::Path::builder()).build();
                        let m = PathMeasurements::from_path(&sp, 0.01);
                        let mut s = m.create_sampler(&sp, SampleType::Normalized);
                        let (total, mut pos, mut i) = (s.length(), 0.0, 0);
                        while total > 0.0 && pos < total {
                            let next = (pos + da[i % da.len()].0.max(0.0)).min(total);
                            if i % 2 == 0 && next > pos {
                                s.split_range((pos / total)..(next / total), &mut out);
                            }
                            (pos, i) = (next, i + 1);
                        }
                    }
                }
            }
            return Self::tessellate_stroke(None, &out.build(), options);
        }
        let mut buf: VertexBuffers<lyon::math::Point, u16> = VertexBuffers::new();
        StrokeTessellator::new().tessellate_path(
            path,
            options,
            &mut BuffersBuilder::new(&mut buf, |v: StrokeVertex| v.position()),
        )?;
        Ok(Self::build_path(buf))
    }

    /// Builds a [`Path`] from a [`lyon::tessellation::VertexBuffers`].
    pub fn build_path(buf: VertexBuffers<lyon::math::Point, u16>) -> Path<Pixels> {
        let Some(&first_point) = buf.vertices.first() else {
            return Path::new(Point::default());
        };
        let mut path = Path::new(first_point.into());
        for tri in buf.indices.chunks_exact(3) {
            let [v0, v1, v2] = [0, 1, 2].map(|i| buf.vertices[tri[i] as usize].into());
            path.push_triangle((v0, v1, v2), (point(0., 1.), point(0., 1.), point(0., 1.)));
        }
        path
    }
}
