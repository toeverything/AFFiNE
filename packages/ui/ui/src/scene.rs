// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, Edges, Hsla, PathId,
    Pixels, Point, Radians, ScaledPixels, ScenePath, Size, bounds_tree::BoundsTree, point,
};
use std::{iter::Peekable, ops::Range, slice};

#[expect(missing_docs)]
pub type DrawOrder = u32;

/// A boolean stored as a `u32` so that GPU-facing structs contain no
/// compiler-inserted padding bytes, which would be undefined behavior to
/// reinterpret as `&[u8]` when writing instance buffers. Guaranteed to be
/// `0` or `1` by construction; shaders read it as a `u32`/`uint`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct PaddedBool32(u32);

impl From<bool> for PaddedBool32 {
    fn from(value: bool) -> Self {
        PaddedBool32(value as u32)
    }
}

#[derive(Default)]
#[expect(missing_docs)]
pub struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    pub(crate) primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub paths: Vec<ScenePath>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    pub surfaces: Vec<PaintSurface>,
    pub(crate) sort_scratch: crate::fast::scene::SortScratch,
    pub(crate) fast_rounded_clip: crate::fast::rounded_clip::SceneClips,
    pub(crate) layers: SceneLayers,
    /// Set on a scratch scene whose operation stream the caller discards.
    pub(crate) skip_paint_operations: bool,
    /// When `true`, polychrome image sprites sample with nearest-neighbor filtering instead of
    /// linear antialiasing.
    pub(crate) nearest_image_sampling: bool,
}

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        crate::fast::rounded_clip::clear(self);
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.subpixel_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
        self.layers.clear();
        self.nearest_image_sampling = false;
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let target = self.paint_target();
        let order = target.primitive_bounds.insert(bounds);
        target.layer_stack.push(order);
        self.record(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.paint_target().layer_stack.pop();
        self.record(PaintOperation::EndLayer);
    }

    fn record(&mut self, operation: PaintOperation) {
        if !self.skip_paint_operations {
            self.paint_operations.push(operation);
        }
    }

    /// The scene that takes paint: the group of the innermost open rounded
    /// clip, else this scene.
    pub(crate) fn paint_target(&mut self) -> &mut Scene {
        match self.fast_rounded_clip.stack.len().checked_sub(1) {
            Some(top) => &mut self.fast_rounded_clip.stack[top],
            None => self,
        }
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        if self.paint_target().place(&mut primitive) {
            self.record(PaintOperation::Primitive(primitive));
        }
    }

    /// Gives `primitive` its draw order in this scene and adds it, unless
    /// its content mask or an empty local clip hides it. The shaders keep the
    /// edges of a local clip, so an empty one can still draw a line of pixels.
    pub(crate) fn place(&mut self, primitive: &mut Primitive) -> bool {
        if primitive
            .local_content_mask()
            .is_some_and(|mask| mask.bounds.is_empty())
        {
            return false;
        }

        let clipped_bounds = primitive
            .screen_bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            return false;
        }

        let order = self
            .layer_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.primitive_bounds.insert(clipped_bounds));
        match primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(*shadow);
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                self.quads.push(*quad);
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::SubpixelSprite(sprite) => {
                sprite.order = order;
                self.subpixel_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
            }
        }
        true
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => self.insert_primitive(primitive.clone()),
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
                PaintOperation::FastRoundedClip(fast_clip) => {
                    crate::fast::rounded_clip::record(self, *fast_clip)
                }
            }
        }
    }

    pub fn finish(&mut self) {
        crate::fast::scene::sort_in_drawing_order(self);
    }

    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        BatchIterator {
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            subpixel_sprites_start: 0,
            subpixel_sprites_iter: self.subpixel_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
pub(crate) enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    SubpixelSprite,
    PolychromeSprite,
    Surface,
}

pub(crate) enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    FastRoundedClip(crate::fast::rounded_clip::ClipOperation),
}

#[derive(Clone)]
#[expect(missing_docs)]
pub enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(ScenePath),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    SubpixelSprite(SubpixelSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
}

#[expect(missing_docs)]
impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::SubpixelSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
        }
    }

    pub fn screen_bounds(&self) -> Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => shadow.transformation.map_bounds(shadow.bounds),
            Primitive::Quad(quad) => quad.transformation.map_bounds(quad.bounds),
            Primitive::Path(path) => path.bounds,
            Primitive::Underline(underline) => {
                underline.transformation.map_bounds(underline.bounds)
            }
            Primitive::MonochromeSprite(sprite) => sprite.transformation.map_bounds(sprite.bounds),
            Primitive::SubpixelSprite(sprite) => sprite.transformation.map_bounds(sprite.bounds),
            Primitive::PolychromeSprite(sprite) => sprite.transformation.map_bounds(sprite.bounds),
            Primitive::Surface(surface) => surface.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
        }
    }

    /// The clip in local space. A surface has none.
    pub fn local_content_mask(&self) -> Option<&ContentMask<ScaledPixels>> {
        Some(match self {
            Primitive::Shadow(shadow) => &shadow.local_content_mask,
            Primitive::Quad(quad) => &quad.local_content_mask,
            Primitive::Path(path) => &path.local_content_mask,
            Primitive::Underline(underline) => &underline.local_content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.local_content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.local_content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.local_content_mask,
            Primitive::Surface(_) => return None,
        })
    }
}

struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, ScenePath>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    subpixel_sprites_start: usize,
    subpixel_sprites_iter: Peekable<slice::Iter<'a, SubpixelSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.subpixel_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::SubpixelSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
        ];
        // Find the two lowest of the next primitives keyed as (draw order, kind),
        // with the key of an empty kind above every draw order.
        let (mut first, mut second, mut batch_kind) = (u64::MAX, u64::MAX, PrimitiveKind::Shadow);
        for (order, kind) in orders_and_kinds {
            let key = order.map_or(1 << 40, |order| u64::from(order) << 8) | kind as u64;
            if key < first {
                (first, second, batch_kind) = (key, first, kind);
            } else if key < second {
                second = key;
            }
        }
        if first >> 40 != 0 {
            return None;
        }
        let below = |order: DrawOrder| ((u64::from(order) << 8) | batch_kind as u64) < second;

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| below(shadow.order))
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(shadows_start..shadows_end))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self.quads_iter.next_if(|quad| below(quad.order)).is_some() {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(quads_start..quads_end))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self.paths_iter.next_if(|path| below(path.order)).is_some() {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(paths_start..paths_end))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| below(underline.order))
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| below(sprite.order) && sprite.tile.texture_id == texture_id)
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::SubpixelSprite => {
                let texture_id = self.subpixel_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.subpixel_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.subpixel_sprites_iter.next();
                while self
                    .subpixel_sprites_iter
                    .next_if(|sprite| below(sprite.order) && sprite.tile.texture_id == texture_id)
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.subpixel_sprites_start = sprites_end;
                Some(PrimitiveBatch::SubpixelSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| below(sprite.order) && sprite.tile.texture_id == texture_id)
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| below(surface.order))
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(surfaces_start..surfaces_end))
            }
        }
    }
}

#[derive(Debug)]
#[allow(missing_docs)]
pub enum PrimitiveBatch {
    Shadows(Range<usize>),
    Quads(Range<usize>),
    Paths(Range<usize>),
    Underlines(Range<usize>),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    SubpixelSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    Surfaces(Range<usize>),
}

impl PrimitiveBatch {
    #[expect(missing_docs)]
    pub fn label(&self) -> String {
        match self {
            Self::Shadows(range) => format!("shadows ({})", range.len()),
            Self::Quads(range) => format!("quads ({})", range.len()),
            Self::Paths(range) => format!("paths ({})", range.len()),
            Self::Underlines(range) => format!("underlines ({})", range.len()),
            Self::MonochromeSprites { texture_id, range } => {
                format!(
                    "monochrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::SubpixelSprites { texture_id, range } => {
                format!(
                    "subpixel sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::PolychromeSprites { texture_id, range } => {
                format!(
                    "polychrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::Surfaces(range) => format!("surfaces ({})", range.len()),
        }
    }
}

/// Unbounded local-space content mask (1e12 px extent, safe under HiDPI scaling without f32 overflow).
pub(crate) fn unbounded_scaled_content_mask() -> ContentMask<ScaledPixels> {
    ContentMask {
        bounds: Bounds::new(
            point(ScaledPixels(-1.0e12), ScaledPixels(-1.0e12)),
            Size::new(ScaledPixels(2.0e12), ScaledPixels(2.0e12)),
        ),
    }
}

#[derive(Default, Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
    pub pad: [u32; 2],
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Underline {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: PaddedBool32,
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
    pub pad2: [u32; 2],
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Shadow {
    pub order: DrawOrder,
    /// The Gaussian standard deviation (sigma) in device pixels, not the CSS blur radius.
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub element_bounds: Bounds<ScaledPixels>,
    pub element_corner_radii: Corners<ScaledPixels>,
    /// 0 = drop shadow (rendered outside the element), 1 = inset shadow (rendered inside).
    pub inset: u32,
    pub pad: u32, // align to 8 bytes
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
    pub pad2: [u32; 2],
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }

    /// Apply transformation to a device-pixel point.
    #[inline]
    pub fn apply_scaled(&self, point: Point<ScaledPixels>) -> Point<ScaledPixels> {
        let x = point.x.0;
        let y = point.y.0;
        Point::new(
            ScaledPixels(
                self.rotation_scale[0][0] * x + self.rotation_scale[0][1] * y + self.translation[0],
            ),
            ScaledPixels(
                self.rotation_scale[1][0] * x + self.rotation_scale[1][1] * y + self.translation[1],
            ),
        )
    }

    /// Maps a local-space axis-aligned rectangle through this 2D linear-plus-translation transform
    /// and returns the conservative axis-aligned bounding box of its four corners.
    pub fn map_bounds(&self, bounds: Bounds<ScaledPixels>) -> Bounds<ScaledPixels> {
        if *self == Self::unit() {
            return bounds;
        }
        let x0 = bounds.origin.x.0;
        let y0 = bounds.origin.y.0;
        let x1 = x0 + bounds.size.width.0;
        let y1 = y0 + bounds.size.height.0;
        let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (cx, cy) in corners {
            let tx = self.rotation_scale[0][0] * cx
                + self.rotation_scale[0][1] * cy
                + self.translation[0];
            let ty = self.rotation_scale[1][0] * cx
                + self.rotation_scale[1][1] * cy
                + self.translation[1];
            min_x = min_x.min(tx);
            min_y = min_y.min(ty);
            max_x = max_x.max(tx);
            max_y = max_y.max(ty);
        }
        Bounds {
            origin: Point::new(ScaledPixels(min_x), ScaledPixels(min_y)),
            size: Size::new(
                ScaledPixels((max_x - min_x).max(0.0)),
                ScaledPixels((max_y - min_y).max(0.0)),
            ),
        }
    }

    /// Computes the inverse of this 2D linear-plus-translation transform, returning `None` if singular.
    pub fn inverse(&self) -> Option<Self> {
        let a = self.rotation_scale[0][0];
        let b = self.rotation_scale[0][1];
        let c = self.rotation_scale[1][0];
        let d = self.rotation_scale[1][1];
        let det = a * d - b * c;
        if det.abs() <= 1e-12 {
            return None;
        }
        let inv_det = 1.0 / det;
        let ia = d * inv_det;
        let ib = -b * inv_det;
        let ic = -c * inv_det;
        let id = a * inv_det;
        let tx = self.translation[0];
        let ty = self.translation[1];
        Some(Self {
            rotation_scale: [[ia, ib], [ic, id]],
            translation: [-(ia * tx + ib * ty), -(ic * tx + id * ty)],
        })
    }

    /// Maps a logical-pixel axis-aligned rectangle through this transform and returns
    /// the conservative axis-aligned bounding box of its four corners.
    pub fn map_bounds_pixels(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        if *self == Self::unit() {
            return bounds;
        }
        let x0 = bounds.origin.x.0;
        let y0 = bounds.origin.y.0;
        let x1 = x0 + bounds.size.width.0;
        let y1 = y0 + bounds.size.height.0;
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
            let tx = self.rotation_scale[0][0] * cx
                + self.rotation_scale[0][1] * cy
                + self.translation[0];
            let ty = self.rotation_scale[1][0] * cx
                + self.rotation_scale[1][1] * cy
                + self.translation[1];
            min_x = min_x.min(tx);
            min_y = min_y.min(ty);
            max_x = max_x.max(tx);
            max_y = max_y.max(ty);
        }
        Bounds {
            origin: Point::new(Pixels(min_x), Pixels(min_y)),
            size: Size::new(
                Pixels((max_x - min_x).max(0.0)),
                Pixels((max_y - min_y).max(0.0)),
            ),
        }
    }

    /// Scales the translation component into device pixels while preserving rotation/scale.
    #[inline]
    pub fn scale_translation(&self, scale_factor: f32) -> Self {
        Self {
            rotation_scale: self.rotation_scale,
            translation: [
                self.translation[0] * scale_factor,
                self.translation[1] * scale_factor,
            ],
        }
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct MonochromeSprite {
    pub order: DrawOrder,
    pub pad: u32,
    pub tile: AtlasTile,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct SubpixelSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub tile: AtlasTile,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32,
    pub tile: AtlasTile,
    pub grayscale: PaddedBool32,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub transformation: TransformationMatrix,
    pub local_content_mask: ContentMask<ScaledPixels>,
    pub pad2: [u32; 2],
}

// WebGL2 packs GPU instance structs into RGBA32U texels (16 bytes each).
const _: () = {
    assert!(std::mem::size_of::<Quad>() == 208 && std::mem::size_of::<Quad>().is_multiple_of(16));
    assert!(
        std::mem::size_of::<Shadow>() == 160 && std::mem::size_of::<Shadow>().is_multiple_of(16)
    );
    assert!(
        std::mem::size_of::<Underline>() == 112
            && std::mem::size_of::<Underline>().is_multiple_of(16)
    );
    assert!(
        std::mem::size_of::<MonochromeSprite>() == 128
            && std::mem::size_of::<MonochromeSprite>().is_multiple_of(16)
    );
    assert!(
        std::mem::size_of::<SubpixelSprite>() == 128
            && std::mem::size_of::<SubpixelSprite>().is_multiple_of(16)
    );
    assert!(
        std::mem::size_of::<PolychromeSprite>() == 144
            && std::mem::size_of::<PolychromeSprite>().is_multiple_of(16)
    );
};

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub image_buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

pub(crate) const LAYER_TILE_TEXTURE_BASE: u32 = 0x8000_0000;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct LayerKey(pub u32);

#[derive(Default)]
pub(crate) enum LayerContent {
    #[default]
    Empty,
    Scene(Box<Scene>),
}

impl LayerContent {
    pub(crate) fn scene(&self) -> Option<&Scene> {
        match self {
            Self::Scene(scene) => Some(scene),
            Self::Empty => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct LayerFrame {
    pub(crate) key: LayerKey,
    pub(crate) generation: u64,
    pub(crate) background: crate::Rgba,
    pub(crate) tile_size: u32,
    pub(crate) content: LayerContent,
    pub(crate) dirty_tiles: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct SceneLayers {
    pub(crate) frames: Vec<LayerFrame>,
}

impl SceneLayers {
    pub(crate) fn clear(&mut self) {
        self.frames.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

impl Scene {
    /// The primitives in the scene, or with `capacity` the room kept for them.
    pub(crate) fn primitives(&self, capacity: bool) -> usize {
        macro_rules! sum { ($($f:ident)*) => { 0 $(+ if capacity { self.$f.capacity() } else { self.$f.len() })* } }
        sum! { shadows quads paths underlines monochrome_sprites subpixel_sprites polychrome_sprites surfaces }
    }
}
