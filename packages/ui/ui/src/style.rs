use std::{
    hash::{Hash, Hasher},
    iter, mem,
    ops::Range,
};

use crate::collections::HashSet;
use crate::refineable::Refineable;
use crate::{
    AbsoluteLength, App, Background, BackgroundTag, BorderStyle, Bounds, ContentMask, Corners,
    CornersRefinement, CursorStyle, DefiniteLength, DevicePixels, Edges, EdgesRefinement, Font,
    FontFallbacks, FontFeatures, FontStyle, FontWeight, Hsla, Length, Pixels, Point,
    PointRefinement, Rgba, SharedString, Size, SizeRefinement, Styled, TextRun, Window, black, phi,
    point, px, quad, rems, size,
};
use serde::{Deserialize, Serialize};

/// How to fit the image into the bounds of the element.
pub enum ObjectFit {
    /// The image will be stretched to fill the bounds of the element.
    Fill,
    /// The image will be scaled to fit within the bounds of the element.
    Contain,
    /// The image will be scaled to cover the bounds of the element.
    Cover,
    /// The image will be scaled down to fit within the bounds of the element.
    ScaleDown,
    /// The image will maintain its original size.
    None,
}

impl ObjectFit {
    /// Get the bounds of the image within the given bounds.
    pub fn get_bounds(
        &self,
        bounds: Bounds<Pixels>,
        image_size: Size<DevicePixels>,
    ) -> Bounds<Pixels> {
        let image_size = image_size.map(|dimension| Pixels::from(u32::from(dimension)));
        let image_ratio = image_size.width / image_size.height;
        let bounds_ratio = bounds.size.width / bounds.size.height;

        match self {
            ObjectFit::Fill => bounds,
            ObjectFit::Contain => {
                let new_size = if bounds_ratio > image_ratio {
                    size(
                        image_size.width * (bounds.size.height / image_size.height),
                        bounds.size.height,
                    )
                } else {
                    size(
                        bounds.size.width,
                        image_size.height * (bounds.size.width / image_size.width),
                    )
                };

                Bounds {
                    origin: point(
                        bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                        bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                    ),
                    size: new_size,
                }
            }
            ObjectFit::ScaleDown => {
                // Check if the image is larger than the bounds in either dimension.
                if image_size.width > bounds.size.width || image_size.height > bounds.size.height {
                    // If the image is larger, use the same logic as Contain to scale it down.
                    let new_size = if bounds_ratio > image_ratio {
                        size(
                            image_size.width * (bounds.size.height / image_size.height),
                            bounds.size.height,
                        )
                    } else {
                        size(
                            bounds.size.width,
                            image_size.height * (bounds.size.width / image_size.width),
                        )
                    };

                    Bounds {
                        origin: point(
                            bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                            bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                        ),
                        size: new_size,
                    }
                } else {
                    // If the image is smaller than or equal to the container, display it at its original size,
                    // centered within the container.
                    let original_size = size(image_size.width, image_size.height);
                    Bounds {
                        origin: point(
                            bounds.origin.x + (bounds.size.width - original_size.width) / 2.0,
                            bounds.origin.y + (bounds.size.height - original_size.height) / 2.0,
                        ),
                        size: original_size,
                    }
                }
            }
            ObjectFit::Cover => {
                let new_size = if bounds_ratio > image_ratio {
                    size(
                        bounds.size.width,
                        image_size.height * (bounds.size.width / image_size.width),
                    )
                } else {
                    size(
                        image_size.width * (bounds.size.height / image_size.height),
                        bounds.size.height,
                    )
                };

                Bounds {
                    origin: point(
                        bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                        bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                    ),
                    size: new_size,
                }
            }
            ObjectFit::None => Bounds {
                origin: bounds.origin,
                size: image_size,
            },
        }
    }
}

/// The CSS styling that can be applied to an element via the `Styled` trait
#[derive(Clone, Debug)]
pub struct Style {
    /// What layout strategy should be used?
    pub display: Display,

    /// Should the element be painted on screen?
    pub visibility: Visibility,

    // Overflow properties
    /// How children overflowing their container should affect layout
    pub overflow: Point<Overflow>,
    /// How much space (in points) should be reserved for the scrollbars of `Overflow::Scroll` and `Overflow::Auto` nodes.
    pub scrollbar_width: AbsoluteLength,
    /// Whether both x and y axis should be scrollable at the same time.
    pub allow_concurrent_scroll: bool,
    /// Whether scrolling should be restricted to the input gesture's axis.
    ///
    /// Pixel-based scroll gestures are locked to their initially dominant axis. The lock may be
    /// released when the gesture changes direction strongly. Touch phases delimit gestures when
    /// available, with a timeout fallback for platforms that only emit moved events.
    ///
    /// This also prevents input from being remapped to another axis. For example, horizontal input
    /// will not scroll a container that only has vertical overflow enabled. Mouse wheel platforms
    /// typically report ordinary wheel input on the Y axis and Shift-modified input on the X axis.
    ///
    /// ## Motivation
    ///
    /// On the web when scrolling with the mouse wheel, scrolling up and down will always scroll the Y axis, even when
    /// the mouse is over a horizontally-scrollable element.
    ///
    /// The only way to scroll horizontally is to hold down `Shift` while scrolling, which then changes the scroll axis
    /// to the X axis.
    ///
    /// Currently, GPUI operates differently from the web in that it will scroll an element in either the X or Y axis
    /// when scrolling with just the mouse wheel. This causes problems when scrolling in a vertical list that contains
    /// horizontally-scrollable elements, as when you get to the horizontally-scrollable elements the scroll will be
    /// hijacked.
    ///
    /// Ideally we would match the web's behavior and not have a need for this, but right now we're adding this opt-in
    /// style property to limit the potential blast radius.
    pub restrict_scroll_to_axis: bool,

    // Position properties
    /// What should the `position` value of this struct use as a base offset?
    pub position: Position,
    /// How should the position of this element be tweaked relative to the layout defined?
    pub inset: Edges<Length>,

    // Size properties
    /// Sets the initial size of the item
    pub size: Size<Length>,
    /// Controls the minimum size of the item
    pub min_size: Size<Length>,
    /// Controls the maximum size of the item
    pub max_size: Size<Length>,
    /// Sets the preferred aspect ratio for the item. The ratio is calculated as width divided by height.
    pub aspect_ratio: Option<f32>,

    // Spacing Properties
    /// How large should the margin be on each side?
    pub margin: Edges<Length>,
    /// How large should the padding be on each side?
    pub padding: Edges<DefiniteLength>,
    /// How large should the border be on each side?
    pub border_widths: Edges<AbsoluteLength>,

    // Alignment properties
    /// How this node's children aligned in the cross/block axis?
    pub align_items: Option<AlignItems>,
    /// How this node should be aligned in the cross/block axis. Falls back to the parents [`AlignItems`] if not set
    pub align_self: Option<AlignSelf>,
    /// How should content contained within this item be aligned in the cross/block axis
    pub align_content: Option<AlignContent>,
    /// How should contained within this item be aligned in the main/inline axis
    pub justify_content: Option<JustifyContent>,
    /// How large should the gaps between items in a flex container be?
    pub gap: Size<DefiniteLength>,

    // Flexbox properties
    /// Which direction does the main axis flow in?
    pub flex_direction: FlexDirection,
    /// Should elements wrap, or stay in a single line?
    pub flex_wrap: FlexWrap,
    /// Sets the initial main axis size of the item
    pub flex_basis: Length,
    /// The relative rate at which this item grows when it is expanding to fill space, 0.0 is the default value, and this value must be positive.
    pub flex_grow: f32,
    /// The relative rate at which this item shrinks when it is contracting to fit into space, 1.0 is the default value, and this value must be positive.
    pub flex_shrink: f32,

    /// The fill color of this element
    pub background: Option<Fill>,

    /// The border color of this element
    pub border_color: Option<Hsla>,

    /// The border style of this element
    pub border_style: BorderStyle,

    /// The radius of the corners of this element
    pub corner_radii: Corners<AbsoluteLength>,

    /// Box shadow of the element
    pub box_shadow: Vec<BoxShadow>,

    /// The text style of this element
    pub text: TextStyleRefinement,

    /// The mouse cursor style shown when the mouse pointer is over an element.
    pub mouse_cursor: Option<CursorStyle>,

    /// The opacity of this element
    pub opacity: Option<f32>,

    /// Inline layout direction inherited along the element tree.
    pub direction: LayoutDirection,

    /// Whether to draw a red debugging outline around this element
    #[cfg(debug_assertions)]
    pub debug: bool,
}
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct StyleRefinement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub overflow: PointRefinement<Overflow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollbar_width: Option<AbsoluteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_concurrent_scroll: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restrict_scroll_to_axis: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub inset: EdgesRefinement<Length>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub size: SizeRefinement<Length>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub min_size: SizeRefinement<Length>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub max_size: SizeRefinement<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<f32>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub margin: EdgesRefinement<Length>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub padding: EdgesRefinement<DefiniteLength>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub border_widths: EdgesRefinement<AbsoluteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_items: Option<AlignItems>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_self: Option<AlignSelf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_content: Option<AlignContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify_content: Option<JustifyContent>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub gap: SizeRefinement<DefiniteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex_direction: Option<FlexDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex_wrap: Option<FlexWrap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex_basis: Option<Length>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex_grow: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flex_shrink: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_color: Option<Hsla>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_style: Option<BorderStyle>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub corner_radii: CornersRefinement<AbsoluteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_shadow: Option<Vec<BoxShadow>>,
    #[serde(default, skip_serializing_if = "crate::refineable::IsEmpty::is_empty")]
    pub text: TextStyleRefinement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse_cursor: Option<CursorStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<LayoutDirection>,
    #[cfg(debug_assertions)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<bool>,
}

impl crate::refineable::IsEmpty for StyleRefinement {
    fn is_empty(&self) -> bool {
        let mut empty = self.display.is_none()
            && self.visibility.is_none()
            && self.overflow.is_empty()
            && self.scrollbar_width.is_none()
            && self.allow_concurrent_scroll.is_none()
            && self.restrict_scroll_to_axis.is_none()
            && self.position.is_none()
            && self.inset.is_empty()
            && self.size.is_empty()
            && self.min_size.is_empty();
        {
            empty = empty && self.max_size.is_empty();
        }
        {
            empty = empty && self.aspect_ratio.is_none();
        }
        {
            empty = empty && self.margin.is_empty();
        }
        {
            empty = empty && self.padding.is_empty();
        }
        {
            empty = empty && self.border_widths.is_empty();
        }
        {
            empty = empty && self.align_items.is_none();
        }
        {
            empty = empty && self.align_self.is_none();
        }
        {
            empty = empty && self.align_content.is_none();
        }
        {
            empty = empty && self.justify_content.is_none();
        }
        {
            empty = empty && self.gap.is_empty();
        }
        {
            empty = empty && self.flex_direction.is_none();
        }
        {
            empty = empty && self.flex_wrap.is_none();
        }
        {
            empty = empty && self.flex_basis.is_none();
        }
        {
            empty = empty && self.flex_grow.is_none();
        }
        {
            empty = empty && self.flex_shrink.is_none();
        }
        {
            empty = empty && self.background.is_none();
        }
        {
            empty = empty && self.border_color.is_none();
        }
        {
            empty = empty && self.border_style.is_none();
        }
        {
            empty = empty && self.corner_radii.is_empty();
        }
        {
            empty = empty && self.box_shadow.is_none();
        }
        {
            empty = empty && self.text.is_empty();
        }
        {
            empty = empty && self.mouse_cursor.is_none();
        }
        {
            empty = empty && self.opacity.is_none();
        }
        {
            empty = empty && self.direction.is_none();
        }
        #[cfg(debug_assertions)]
        {
            empty = empty && self.debug.is_none();
        }
        empty
    }
}

macro_rules! refine_style_field {
    (concrete, $style:ident, $refinement:ident, required $field:ident) => {
        if let Some(ref val) = $refinement.$field {
            $style.$field = val.clone();
        }
    };
    (concrete, $style:ident, $refinement:ident, required_copy $field:ident) => {
        if let Some(ref val) = $refinement.$field {
            $style.$field = *val;
        }
    };
    ($kind:ident, $style:ident, $refinement:ident, nested $field:ident) => {
        $style.$field.refine(&$refinement.$field);
    };
    ($kind:ident, $style:ident, $refinement:ident, optional $field:ident) => {
        if let Some(ref val) = $refinement.$field {
            $style.$field = Some(val.clone());
        }
    };
    (refinement, $style:ident, $refinement:ident, required $field:ident) => {
        refine_style_field!(refinement, $style, $refinement, optional $field);
    };
    (refinement, $style:ident, $refinement:ident, required_copy $field:ident) => {
        if let Some(ref val) = $refinement.$field {
            $style.$field = Some(*val);
        }
    };
}

macro_rules! check_style_field {
    (concrete, $sup:ident, $style:ident, $refinement:ident, required $field:ident) => {
        $sup = $sup
            && $refinement
                .$field
                .as_ref()
                .is_none_or(|v| &$style.$field == v);
    };
    ($kind:ident, $sup:ident, $style:ident, $refinement:ident, required_copy $field:ident) => {
        check_style_field!($kind, $sup, $style, $refinement, required $field);
    };
    ($kind:ident, $sup:ident, $style:ident, $refinement:ident, nested $field:ident) => {{
        $sup = $sup && $style.$field.is_superset_of(&$refinement.$field);
    }};
    ($kind:ident, $sup:ident, $style:ident, $refinement:ident, optional $field:ident) => {
        $sup = $sup
            && $refinement
                .$field
                .as_ref()
                .is_none_or(|v| $style.$field.as_ref() == Some(v));
    };
    (refinement, $sup:ident, $style:ident, $refinement:ident, required $field:ident) => {
        check_style_field!(refinement, $sup, $style, $refinement, optional $field);
    };
}

macro_rules! subtract_style_field {
    (concrete, $out:ident, $style:ident, $refinement:ident, required $field:ident) => {
        if $refinement.$field.as_ref() != Some(&$style.$field) {
            $out.$field = Some($style.$field.clone());
        }
    };
    (concrete, $out:ident, $style:ident, $refinement:ident, required_copy $field:ident) => {
        if $refinement.$field.as_ref() != Some(&$style.$field) {
            $out.$field = Some($style.$field);
        }
    };
    ($kind:ident, $out:ident, $style:ident, $refinement:ident, nested $field:ident) => {
        $out.$field = $style.$field.subtract(&$refinement.$field);
    };
    ($kind:ident, $out:ident, $style:ident, $refinement:ident, optional $field:ident) => {
        if $style.$field != $refinement.$field {
            $out.$field = $style.$field.clone();
        }
    };
    (refinement, $out:ident, $style:ident, $refinement:ident, required $field:ident) => {
        subtract_style_field!(refinement, $out, $style, $refinement, optional $field);
    };
    (refinement, $out:ident, $style:ident, $refinement:ident, required_copy $field:ident) => {
        if $style.$field != $refinement.$field {
            $out.$field = $style.$field;
        }
    };
}

macro_rules! impl_style_refineable {
    ($style:ident, $refinement:ident { $($(#[$attr:meta])* $kind:ident $field:ident,)* }) => {
        impl_style_refineable!(@impl concrete, $style, $refinement {
            $($(#[$attr])* $kind $field,)*
        });
        impl_style_refineable!(@impl refinement, $refinement, $refinement {
            $($(#[$attr])* $kind $field,)*
        });
    };
    (@impl $target:ident, $style:ident, $refinement:ident {
        $($(#[$attr:meta])* $kind:ident $field:ident,)*
    }) => {
        impl crate::refineable::Refineable for $style {
            type Refinement = $refinement;

            fn refine(&mut self, refinement: &Self::Refinement) {
                $(
                    $(#[$attr])*
                    refine_style_field!($target, self, refinement, $kind $field);
                )*
            }

            fn refined(mut self, refinement: Self::Refinement) -> Self {
                self.refine(&refinement);
                self
            }

            fn is_superset_of(&self, refinement: &Self::Refinement) -> bool {
                let mut sup = true;
                $(
                    $(#[$attr])*
                    check_style_field!($target, sup, self, refinement, $kind $field);
                )*
                sup
            }

            fn subtract(&self, refinement: &Self::Refinement) -> Self::Refinement {
                let mut out = $refinement::default();
                $(
                    $(#[$attr])*
                    subtract_style_field!($target, out, self, refinement, $kind $field);
                )*
                out
            }
        }
    };
}

impl_style_refineable!(Style, StyleRefinement {
    required display,
    required visibility,
    nested overflow,
    required scrollbar_width,
    required allow_concurrent_scroll,
    required restrict_scroll_to_axis,
    required position,
    nested inset,
    nested size,
    nested min_size,
    nested max_size,
    optional aspect_ratio,
    nested margin,
    nested padding,
    nested border_widths,
    optional align_items,
    optional align_self,
    optional align_content,
    optional justify_content,
    nested gap,
    required flex_direction,
    required flex_wrap,
    required flex_basis,
    required flex_grow,
    required flex_shrink,
    optional background,
    optional border_color,
    required border_style,
    nested corner_radii,
    required box_shadow,
    nested text,
    optional mouse_cursor,
    optional opacity,
    required_copy direction,
    #[cfg(debug_assertions)]
    required debug,
});

impl Styled for StyleRefinement {
    fn style(&mut self) -> &mut StyleRefinement {
        self
    }
}

/// The value of the visibility property, similar to the CSS property `visibility`
#[derive(Default, Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Visibility {
    /// The element should be drawn as normal.
    #[default]
    Visible,
    /// The element should not be drawn, but should still take up space in the layout.
    Hidden,
}

/// The possible values of the box-shadow property
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxShadow {
    /// What color should the shadow have?
    pub color: Hsla,
    /// How should it be offset from its element?
    pub offset: Point<Pixels>,
    /// The CSS blur radius. The Gaussian standard deviation is half of it.
    pub blur_radius: Pixels,
    /// How much should the shadow spread?
    pub spread_radius: Pixels,
    /// Whether this is an inset shadow (drawn inside the element's bounds).
    pub inset: bool,
}

impl BoxShadow {
    /// Creates a new [`BoxShadow`] with the given offset and color, matching the order
    /// of the CSS `box-shadow` property. Use the builder methods to set blur radius,
    /// spread radius, and inset.
    pub fn new(offset_x: Pixels, offset_y: Pixels, color: Hsla) -> Self {
        Self {
            color,
            offset: point(offset_x, offset_y),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: false,
        }
    }

    /// Sets the CSS blur radius.
    pub fn blur_radius(mut self, blur_radius: Pixels) -> Self {
        self.blur_radius = blur_radius;
        self
    }

    /// Sets the shadow spread radius.
    pub fn spread_radius(mut self, spread_radius: Pixels) -> Self {
        self.spread_radius = spread_radius;
        self
    }

    /// Marks the shadow as inset (drawn inside the element's bounds).
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }
}

/// How to handle whitespace in text
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhiteSpace {
    /// Normal line wrapping when text overflows the width of the element
    #[default]
    Normal,
    /// No line wrapping, text will overflow the width of the element
    Nowrap,
}

/// How to truncate text that overflows the width of the element
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextOverflow {
    /// Truncate the text at the end when it doesn't fit, and represent this truncation by
    /// displaying the provided string (e.g., "very long te…").
    Truncate(SharedString),
    /// Truncate the text at the start when it doesn't fit, and represent this truncation by
    /// displaying the provided string at the beginning (e.g., "…ong text here").
    /// Typically more adequate for file paths where the end is more important than the beginning.
    TruncateStart(SharedString),
    /// Truncate the text in the middle when it doesn't fit, preserving both the start and end
    /// of the string (e.g., "long fi…name.rs"). Useful for filenames where both the prefix
    /// and the extension are important context.
    TruncateMiddle(SharedString),
}

/// Concrete inline layout direction resolved along the element tree.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// Left-to-right inline direction.
    #[default]
    Ltr,
    /// Right-to-left inline direction.
    Rtl,
}

impl Direction {
    /// Returns true when the direction is right-to-left.
    #[inline]
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    /// Returns true when the direction is left-to-right.
    #[inline]
    pub const fn is_ltr(self) -> bool {
        matches!(self, Self::Ltr)
    }
}

/// Inheritable layout direction on [`Style`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayoutDirection {
    /// Inherit the parent element's resolved direction (root defaults to [`Direction::Ltr`]).
    #[default]
    Inherit,
    /// Explicit left-to-right direction.
    Ltr,
    /// Explicit right-to-left direction.
    Rtl,
}

impl LayoutDirection {
    /// Resolves this direction against the parent's concrete [`Direction`].
    #[inline]
    pub const fn resolve(self, parent: Direction) -> Direction {
        match self {
            Self::Inherit => parent,
            Self::Ltr => Direction::Ltr,
            Self::Rtl => Direction::Rtl,
        }
    }
}

impl From<Direction> for LayoutDirection {
    #[inline]
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Ltr => Self::Ltr,
            Direction::Rtl => Self::Rtl,
        }
    }
}

/// How to align text within the element
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    /// Align the text to the left of the element
    #[default]
    Left,

    /// Center the text within the element
    Center,

    /// Align the text to the right of the element
    Right,
}

/// The properties that can be used to style text in GPUI
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// The color of the text
    pub color: Hsla,

    /// The font family to use
    pub font_family: SharedString,

    /// The font features to use
    pub font_features: FontFeatures,

    /// The fallback fonts to use
    pub font_fallbacks: Option<FontFallbacks>,

    /// The font size to use, in pixels or rems.
    pub font_size: AbsoluteLength,

    /// The line height to use, in pixels or fractions
    pub line_height: DefiniteLength,

    /// The font weight, e.g. bold
    pub font_weight: FontWeight,

    /// The font style, e.g. italic
    pub font_style: FontStyle,

    /// The background color of the text
    pub background_color: Option<Hsla>,

    /// The underline style of the text
    pub underline: Option<UnderlineStyle>,

    /// The strikethrough style of the text
    pub strikethrough: Option<StrikethroughStyle>,

    /// How to handle whitespace in the text
    pub white_space: WhiteSpace,

    /// The text should be truncated if it overflows the width of the element
    pub text_overflow: Option<TextOverflow>,

    /// How the text should be aligned within the element
    pub text_align: TextAlign,

    /// The number of lines to display before truncating the text
    pub line_clamp: Option<usize>,
}
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextStyleRefinement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Hsla>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<SharedString>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_features: Option<FontFeatures>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_fallbacks: Option<FontFallbacks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<AbsoluteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<DefiniteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<FontWeight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<FontStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<Hsla>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<UnderlineStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strikethrough: Option<StrikethroughStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_space: Option<WhiteSpace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_overflow: Option<TextOverflow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_align: Option<TextAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_clamp: Option<usize>,
}

impl crate::refineable::IsEmpty for TextStyleRefinement {
    fn is_empty(&self) -> bool {
        self.color.is_none()
            && self.font_family.is_none()
            && self.font_features.is_none()
            && self.font_fallbacks.is_none()
            && self.font_size.is_none()
            && self.line_height.is_none()
            && self.font_weight.is_none()
            && self.font_style.is_none()
            && self.background_color.is_none()
            && self.underline.is_none()
            && self.strikethrough.is_none()
            && self.white_space.is_none()
            && self.text_overflow.is_none()
            && self.text_align.is_none()
            && self.line_clamp.is_none()
    }
}

impl_style_refineable!(TextStyle, TextStyleRefinement {
    required color,
    required font_family,
    required font_features,
    optional font_fallbacks,
    required font_size,
    required line_height,
    required font_weight,
    required font_style,
    optional background_color,
    optional underline,
    optional strikethrough,
    required white_space,
    optional text_overflow,
    required text_align,
    optional line_clamp,
});

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            color: black(),
            // todo(linux) make this configurable or choose better default
            font_family: ".SystemUIFont".into(),
            font_features: FontFeatures::default(),
            font_fallbacks: None,
            font_size: rems(1.).into(),
            line_height: phi(),
            font_weight: FontWeight::default(),
            font_style: FontStyle::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
            white_space: WhiteSpace::Normal,
            text_overflow: None,
            text_align: TextAlign::default(),
            line_clamp: None,
        }
    }
}

impl TextStyle {
    /// Create a new text style with the given highlighting applied.
    pub fn highlight(mut self, style: impl Into<HighlightStyle>) -> Self {
        let style = style.into();
        if let Some(weight) = style.font_weight {
            self.font_weight = weight;
        }
        if let Some(style) = style.font_style {
            self.font_style = style;
        }

        if let Some(color) = style.color {
            self.color = self.color.blend(color);
        }

        if let Some(factor) = style.fade_out {
            self.color.fade_out(factor);
        }

        if let Some(background_color) = style.background_color {
            self.background_color = Some(background_color);
        }

        if let Some(underline) = style.underline {
            self.underline = Some(underline);
        }

        if let Some(strikethrough) = style.strikethrough {
            self.strikethrough = Some(strikethrough);
        }

        self
    }

    /// Get the font configured for this text style.
    pub fn font(&self) -> Font {
        Font {
            family: self.font_family.clone(),
            features: self.font_features.clone(),
            fallbacks: self.font_fallbacks.clone(),
            weight: self.font_weight,
            style: self.font_style,
        }
    }

    /// Returns the rounded line height in pixels.
    pub fn line_height_in_pixels(&self, rem_size: Pixels) -> Pixels {
        self.line_height.to_pixels(self.font_size, rem_size).round()
    }

    /// Convert this text style into a [`TextRun`], for the given length of the text.
    pub fn to_run(&self, len: usize) -> TextRun {
        TextRun {
            len,
            font: Font {
                family: self.font_family.clone(),
                features: self.font_features.clone(),
                fallbacks: self.font_fallbacks.clone(),
                weight: self.font_weight,
                style: self.font_style,
            },
            color: self.color,
            background_color: self.background_color,
            underline: self.underline,
            strikethrough: self.strikethrough,
        }
    }
}

/// A highlight style to apply, similar to a `TextStyle` except
/// for a single font, uniformly sized and spaced text.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct HighlightStyle {
    /// The color of the text
    pub color: Option<Hsla>,

    /// The font weight, e.g. bold
    pub font_weight: Option<FontWeight>,

    /// The font style, e.g. italic
    pub font_style: Option<FontStyle>,

    /// The background color of the text
    pub background_color: Option<Hsla>,

    /// The underline style of the text
    pub underline: Option<UnderlineStyle>,

    /// The underline style of the text
    pub strikethrough: Option<StrikethroughStyle>,

    /// Similar to the CSS `opacity` property, this will cause the text to be less vibrant.
    pub fade_out: Option<f32>,
}

impl Eq for HighlightStyle {}

impl Hash for HighlightStyle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.color.hash(state);
        self.font_weight.hash(state);
        self.font_style.hash(state);
        self.background_color.hash(state);
        self.underline.hash(state);
        self.strikethrough.hash(state);
        state.write_u32(u32::from_be_bytes(
            self.fade_out.map(|f| f.to_be_bytes()).unwrap_or_default(),
        ));
    }
}

impl Style {
    /// Get the text style in this element style.
    pub fn text_style(&self) -> Option<&TextStyleRefinement> {
        if self.text.is_some() {
            Some(&self.text)
        } else {
            None
        }
    }

    /// Get the content mask for this element style, based on the given bounds.
    /// If the element does not hide its overflow, this will return `None`.
    pub fn overflow_mask(
        &self,
        bounds: Bounds<Pixels>,
        rem_size: Pixels,
    ) -> Option<ContentMask<Pixels>> {
        match self.overflow {
            Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            } => None,
            _ => {
                let mut min = bounds.origin;
                let mut max = bounds.bottom_right();

                if self
                    .border_color
                    .is_some_and(|color| !color.is_transparent())
                {
                    min.x += self.border_widths.left.to_pixels(rem_size);
                    max.x -= self.border_widths.right.to_pixels(rem_size);
                    min.y += self.border_widths.top.to_pixels(rem_size);
                    max.y -= self.border_widths.bottom.to_pixels(rem_size);
                }

                let bounds = match (
                    self.overflow.x == Overflow::Visible,
                    self.overflow.y == Overflow::Visible,
                ) {
                    // x and y both visible
                    (true, true) => return None,
                    // x visible, y hidden
                    (true, false) => Bounds::from_corners(
                        point(min.x, bounds.origin.y),
                        point(max.x, bounds.bottom_right().y),
                    ),
                    // x hidden, y visible
                    (false, true) => Bounds::from_corners(
                        point(bounds.origin.x, min.y),
                        point(bounds.bottom_right().x, max.y),
                    ),
                    // both hidden
                    (false, false) => Bounds::from_corners(min, max),
                };

                Some(ContentMask { bounds })
            }
        }
    }

    /// Paints the background of an element styled with this style.
    pub fn paint(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
        continuation: impl FnOnce(&mut Window, &mut App),
    ) {
        #[cfg(debug_assertions)]
        if self.debug {
            window.paint_quad(crate::outline(bounds, crate::red(), BorderStyle::default()));
        }

        let rem_size = window.rem_size();
        let corner_radii = self
            .corner_radii
            .to_pixels(rem_size)
            .clamp_radii_for_quad_size(bounds.size);

        window.paint_drop_shadows(bounds, corner_radii, &self.box_shadow);

        let background_color = self.background.as_ref().and_then(Fill::color);
        if background_color.is_some_and(|color| !color.is_transparent()) {
            let mut border_color = match background_color {
                Some(color) => match color.tag {
                    BackgroundTag::Solid
                    | BackgroundTag::PatternSlash
                    | BackgroundTag::Checkerboard
                    | BackgroundTag::DotGrid => color.solid,

                    BackgroundTag::LinearGradient => color
                        .colors
                        .first()
                        .map(|stop| stop.color)
                        .unwrap_or_default(),
                },
                None => Hsla::default(),
            };
            border_color.a = 0.;
            window.paint_quad(quad(
                bounds,
                corner_radii,
                background_color.unwrap_or_default(),
                Edges::default(),
                border_color,
                self.border_style,
            ));
        }

        window.paint_inset_shadows(bounds, corner_radii, &self.box_shadow);

        crate::fast::rounded_clip::paint_children(self, bounds, window, cx, continuation);

        if self.is_border_visible() {
            let border_widths = self.border_widths.to_pixels(rem_size);
            let mut background = self.border_color.unwrap_or_default();
            background.a = 0.;
            window.paint_quad(quad(
                bounds,
                corner_radii,
                background,
                border_widths,
                self.border_color.unwrap_or_default(),
                self.border_style,
            ));
        }
    }

    fn is_border_visible(&self) -> bool {
        self.border_color
            .is_some_and(|color| !color.is_transparent())
            && self.border_widths.any(|length| !length.is_zero())
    }
}

impl Default for Style {
    fn default() -> Self {
        Style {
            display: Display::Block,
            visibility: Visibility::Visible,
            overflow: Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            },
            allow_concurrent_scroll: false,
            restrict_scroll_to_axis: false,
            scrollbar_width: AbsoluteLength::default(),
            position: Position::Relative,
            inset: Edges::auto(),
            margin: Edges::<Length>::zero(),
            padding: Edges::<DefiniteLength>::zero(),
            border_widths: Edges::<AbsoluteLength>::zero(),
            size: Size::auto(),
            min_size: Size::auto(),
            max_size: Size::auto(),
            aspect_ratio: None,
            gap: Size::default(),
            // Alignment
            align_items: None,
            align_self: None,
            align_content: None,
            justify_content: None,
            // Flexbox
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            background: None,
            border_color: None,
            border_style: BorderStyle::default(),
            corner_radii: Corners::default(),
            box_shadow: Default::default(),
            text: TextStyleRefinement::default(),
            mouse_cursor: None,
            opacity: None,
            direction: LayoutDirection::Inherit,

            #[cfg(debug_assertions)]
            debug: false,
        }
    }
}

/// The properties that can be applied to an underline.
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UnderlineStyle {
    /// The thickness of the underline.
    pub thickness: Pixels,

    /// The color of the underline.
    pub color: Option<Hsla>,

    /// Whether the underline should be wavy, like in a spell checker.
    pub wavy: bool,
}
#[derive(Clone, Default)]
pub struct UnderlineStyleRefinement {
    pub thickness: Option<Pixels>,
    pub color: Option<Hsla>,
    pub wavy: Option<bool>,
}

impl crate::refineable::IsEmpty for UnderlineStyleRefinement {
    fn is_empty(&self) -> bool {
        let mut empty = true;
        {
            empty = empty && self.thickness.is_none();
        }
        {
            empty = empty && self.color.is_none();
        }
        {
            empty = empty && self.wavy.is_none();
        }
        empty
    }
}

impl_style_refineable!(UnderlineStyle, UnderlineStyleRefinement {
    required thickness,
    optional color,
    required wavy,
});

/// The properties that can be applied to a strikethrough.
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StrikethroughStyle {
    /// The thickness of the strikethrough.
    pub thickness: Pixels,

    /// The color of the strikethrough.
    pub color: Option<Hsla>,
}
#[derive(Clone, Default)]
pub struct StrikethroughStyleRefinement {
    pub thickness: Option<Pixels>,
    pub color: Option<Hsla>,
}

impl crate::refineable::IsEmpty for StrikethroughStyleRefinement {
    fn is_empty(&self) -> bool {
        let mut empty = true;
        {
            empty = empty && self.thickness.is_none();
        }
        {
            empty = empty && self.color.is_none();
        }
        empty
    }
}

impl_style_refineable!(StrikethroughStyle, StrikethroughStyleRefinement {
    required thickness,
    optional color,
});

/// The kinds of fill that can be applied to a shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Fill {
    /// A solid color fill.
    Color(Background),
}

impl Fill {
    /// Unwrap this fill into a solid color, if it is one.
    ///
    /// If the fill is not a solid color, this method returns `None`.
    pub fn color(&self) -> Option<Background> {
        match self {
            Fill::Color(color) => Some(*color),
        }
    }
}

impl Default for Fill {
    fn default() -> Self {
        Self::Color(Background::default())
    }
}

impl From<Hsla> for Fill {
    fn from(color: Hsla) -> Self {
        Self::Color(color.into())
    }
}

impl From<Rgba> for Fill {
    fn from(color: Rgba) -> Self {
        Self::Color(color.into())
    }
}

impl From<Background> for Fill {
    fn from(background: Background) -> Self {
        Self::Color(background)
    }
}

impl From<TextStyle> for HighlightStyle {
    fn from(other: TextStyle) -> Self {
        Self::from(&other)
    }
}

impl From<&TextStyle> for HighlightStyle {
    fn from(other: &TextStyle) -> Self {
        Self {
            color: Some(other.color),
            font_weight: Some(other.font_weight),
            font_style: Some(other.font_style),
            background_color: other.background_color,
            underline: other.underline,
            strikethrough: other.strikethrough,
            fade_out: None,
        }
    }
}

impl HighlightStyle {
    /// Create a highlight style with just a color
    pub fn color(color: Hsla) -> Self {
        Self {
            color: Some(color),
            ..Default::default()
        }
    }
    /// Blend this highlight style with another.
    /// Non-continuous properties, like font_weight and font_style, are overwritten.
    #[must_use]
    pub fn highlight(self, other: HighlightStyle) -> Self {
        Self {
            color: other
                .color
                .map(|other_color| {
                    if let Some(color) = self.color {
                        color.blend(other_color)
                    } else {
                        other_color
                    }
                })
                .or(self.color),
            font_weight: other.font_weight.or(self.font_weight),
            font_style: other.font_style.or(self.font_style),
            background_color: other.background_color.or(self.background_color),
            underline: other.underline.or(self.underline),
            strikethrough: other.strikethrough.or(self.strikethrough),
            fade_out: other
                .fade_out
                .map(|source_fade| {
                    self.fade_out
                        .map(|dest_fade| (dest_fade * (1. + source_fade)).clamp(0., 1.))
                        .unwrap_or(source_fade)
                })
                .or(self.fade_out),
        }
    }
}

impl From<Hsla> for HighlightStyle {
    fn from(color: Hsla) -> Self {
        Self {
            color: Some(color),
            ..Default::default()
        }
    }
}

impl From<FontWeight> for HighlightStyle {
    fn from(font_weight: FontWeight) -> Self {
        Self {
            font_weight: Some(font_weight),
            ..Default::default()
        }
    }
}

impl From<FontStyle> for HighlightStyle {
    fn from(font_style: FontStyle) -> Self {
        Self {
            font_style: Some(font_style),
            ..Default::default()
        }
    }
}

impl From<Rgba> for HighlightStyle {
    fn from(color: Rgba) -> Self {
        Self {
            color: Some(color.into()),
            ..Default::default()
        }
    }
}

/// Used to control how child nodes are aligned.
/// For Flexbox it controls alignment in the cross axis
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-items)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum AlignItems {
    /// Items are packed toward the start of the axis
    Start,
    /// Items are packed toward the end of the axis
    End,
    /// Items are packed towards the flex-relative start of the axis.
    ///
    /// For flex containers with flex_direction RowReverse or ColumnReverse this is equivalent
    /// to End. In all other cases it is equivalent to Start.
    FlexStart,
    /// Items are packed towards the flex-relative end of the axis.
    ///
    /// For flex containers with flex_direction RowReverse or ColumnReverse this is equivalent
    /// to Start. In all other cases it is equivalent to End.
    FlexEnd,
    /// Items are packed along the center of the cross axis
    Center,
    /// Items are aligned such as their baselines align
    Baseline,
    /// Stretch to fill the container
    Stretch,
}
/// Used to control how the specified nodes is aligned.
/// Overrides the parent Node's `AlignItems` property.
/// For Flexbox it controls alignment in the cross axis
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-self)
pub type AlignSelf = AlignItems;

/// Sets the distribution of space between and around content items
/// For Flexbox it controls alignment in the cross axis
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-content)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum AlignContent {
    /// Items are packed toward the start of the axis
    Start,
    /// Items are packed toward the end of the axis
    End,
    /// Items are packed towards the flex-relative start of the axis.
    ///
    /// For flex containers with flex_direction RowReverse or ColumnReverse this is equivalent
    /// to End. In all other cases it is equivalent to Start.
    FlexStart,
    /// Items are packed towards the flex-relative end of the axis.
    ///
    /// For flex containers with flex_direction RowReverse or ColumnReverse this is equivalent
    /// to Start. In all other cases it is equivalent to End.
    FlexEnd,
    /// Items are centered around the middle of the axis
    Center,
    /// Items are stretched to fill the container
    Stretch,
    /// The first and last items are aligned flush with the edges of the container (no gap)
    /// The gap between items is distributed evenly.
    SpaceBetween,
    /// The gap between the first and last items is exactly THE SAME as the gap between items.
    /// The gaps are distributed evenly
    SpaceEvenly,
    /// The gap between the first and last items is exactly HALF the gap between items.
    /// The gaps are distributed evenly in proportion to these ratios.
    SpaceAround,
}

/// Sets the distribution of space between and around content items
/// For Flexbox it controls alignment in the main axis
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/justify-content)
pub type JustifyContent = AlignContent;

/// Sets the layout used for the children of this node
///
/// The default values depends on on which feature flags are enabled. The order of precedence is: Flex, Block, None.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum Display {
    /// The children will follow the block layout algorithm
    Block,
    /// The children will follow the flexbox layout algorithm
    #[default]
    Flex,
    /// The children will not be laid out, and will follow absolute positioning
    None,
}

/// Controls whether flex items are forced onto one line or can wrap onto multiple lines.
///
/// Defaults to [`FlexWrap::NoWrap`]
///
/// [Specification](https://www.w3.org/TR/css-flexbox-1/#flex-wrap-property)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum FlexWrap {
    /// Items will not wrap and stay on a single line
    #[default]
    NoWrap,
    /// Items will wrap according to this item's [`FlexDirection`]
    Wrap,
    /// Items will wrap in the opposite direction to this item's [`FlexDirection`]
    WrapReverse,
}

/// The direction of the flexbox layout main axis.
///
/// There are always two perpendicular layout axes: main (or primary) and cross (or secondary).
/// Adding items will cause them to be positioned adjacent to each other along the main axis.
/// By varying this value throughout your tree, you can create complex axis-aligned layouts.
///
/// Items are always aligned relative to the cross axis, and justified relative to the main axis.
///
/// The default behavior is [`FlexDirection::Row`].
///
/// [Specification](https://www.w3.org/TR/css-flexbox-1/#flex-direction-property)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum FlexDirection {
    /// Defines +x as the main axis
    ///
    /// Items will be added from left to right in a row.
    #[default]
    Row,
    /// Defines +y as the main axis
    ///
    /// Items will be added from top to bottom in a column.
    Column,
    /// Defines -x as the main axis
    ///
    /// Items will be added from right to left in a row.
    RowReverse,
    /// Defines -y as the main axis
    ///
    /// Items will be added from bottom to top in a column.
    ColumnReverse,
}

/// How children overflowing their container should affect layout
///
/// In CSS the primary effect of this property is to control whether contents of a parent container that overflow that container should
/// be displayed anyway, be clipped, or trigger the container to become a scroll container. However it also has secondary effects on layout,
/// the main ones being:
///
///   - The automatic minimum size of Flexbox items with non-`Visible` overflow is `0` rather than being content based
///   - `Overflow::Scroll` nodes have space in the layout reserved for a scrollbar (width controlled by the `scrollbar_width` property)
///
/// In Taffy, we only implement the layout related secondary effects as we are not concerned with drawing/painting. The amount of space reserved for
/// a scrollbar is controlled by the `scrollbar_width` property. If this is `0` then `Scroll` behaves identically to `Hidden`.
///
/// <https://developer.mozilla.org/en-US/docs/Web/CSS/overflow>
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum Overflow {
    /// The automatic minimum size of this node as a flexbox item should be based on the size of its content.
    /// Content that overflows this node *should* contribute to the scroll region of its parent.
    #[default]
    Visible,
    /// The automatic minimum size of this node as a flexbox item should be based on the size of its content.
    /// Content that overflows this node should *not* contribute to the scroll region of its parent.
    Clip,
    /// The automatic minimum size of this node as a flexbox item should be `0`.
    /// Content that overflows this node should *not* contribute to the scroll region of its parent.
    Hidden,
    /// The automatic minimum size of this node as a flexbox item should be `0`. Additionally, space should be reserved
    /// for a scrollbar. The amount of space reserved is controlled by the `scrollbar_width` property.
    /// Content that overflows this node should *not* contribute to the scroll region of its parent.
    Scroll,
}

/// The positioning strategy for this item.
///
/// This controls both how the origin is determined for the [`Style::position`] field,
/// and whether or not the item will be controlled by flexbox's layout algorithm.
///
/// WARNING: this enum follows the behavior of [CSS's `position` property](https://developer.mozilla.org/en-US/docs/Web/CSS/position),
/// which can be unintuitive.
///
/// [`Position::Relative`] is the default value, in contrast to the default behavior in CSS.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum Position {
    /// The offset is computed relative to the final position given by the layout algorithm.
    /// Offsets do not affect the position of any other items; they are effectively a correction factor applied at the end.
    #[default]
    Relative,
    /// The offset is computed relative to this item's closest positioned ancestor, if any.
    /// Otherwise, it is placed relative to the origin.
    /// No space is created for the item in the page layout, and its size will not be altered.
    ///
    /// WARNING: to opt-out of layouting entirely, you must use [`Display::None`] instead on your [`Style`] object.
    Absolute,
}

impl From<AlignItems> for taffy::style::AlignItems {
    fn from(value: AlignItems) -> Self {
        match value {
            AlignItems::Start => Self::START,
            AlignItems::End => Self::END,
            AlignItems::FlexStart => Self::FLEX_START,
            AlignItems::FlexEnd => Self::FLEX_END,
            AlignItems::Center => Self::CENTER,
            AlignItems::Baseline => Self::BASELINE,
            AlignItems::Stretch => Self::STRETCH,
        }
    }
}

impl From<AlignContent> for taffy::style::AlignContent {
    fn from(value: AlignContent) -> Self {
        match value {
            AlignContent::Start => Self::START,
            AlignContent::End => Self::END,
            AlignContent::FlexStart => Self::FLEX_START,
            AlignContent::FlexEnd => Self::FLEX_END,
            AlignContent::Center => Self::CENTER,
            AlignContent::Stretch => Self::STRETCH,
            AlignContent::SpaceBetween => Self::SPACE_BETWEEN,
            AlignContent::SpaceEvenly => Self::SPACE_EVENLY,
            AlignContent::SpaceAround => Self::SPACE_AROUND,
        }
    }
}

impl From<Display> for taffy::style::Display {
    fn from(value: Display) -> Self {
        match value {
            Display::Block => Self::Block,
            Display::Flex => Self::Flex,
            Display::None => Self::None,
        }
    }
}

impl From<FlexWrap> for taffy::style::FlexWrap {
    fn from(value: FlexWrap) -> Self {
        match value {
            FlexWrap::NoWrap => Self::NoWrap,
            FlexWrap::Wrap => Self::Wrap,
            FlexWrap::WrapReverse => Self::WrapReverse,
        }
    }
}

impl From<FlexDirection> for taffy::style::FlexDirection {
    fn from(value: FlexDirection) -> Self {
        match value {
            FlexDirection::Row => Self::Row,
            FlexDirection::Column => Self::Column,
            FlexDirection::RowReverse => Self::RowReverse,
            FlexDirection::ColumnReverse => Self::ColumnReverse,
        }
    }
}

impl From<Overflow> for taffy::style::Overflow {
    fn from(value: Overflow) -> Self {
        match value {
            Overflow::Visible => Self::Visible,
            Overflow::Clip => Self::Clip,
            Overflow::Hidden => Self::Hidden,
            Overflow::Scroll => Self::Scroll,
        }
    }
}

impl From<Position> for taffy::style::Position {
    fn from(value: Position) -> Self {
        match value {
            Position::Relative => Self::Relative,
            Position::Absolute => Self::Absolute,
        }
    }
}

#[inline(never)]
pub(crate) fn set_edges_all<T: Copy + Clone + std::fmt::Debug + Default + PartialEq>(
    edges: &mut crate::EdgesRefinement<T>,
    v: T,
) {
    edges.top = Some(v);
    edges.right = Some(v);
    edges.bottom = Some(v);
    edges.left = Some(v);
}

impl StyleRefinement {
    #[inline(never)]
    pub(crate) fn set_box_shadow(&mut self, shadows: smallvec::SmallVec<[BoxShadow; 2]>) {
        self.box_shadow = Some(shadows.into_vec());
    }
}

impl TextStyleRefinement {
    pub fn is_some(&self) -> bool {
        !crate::refineable::IsEmpty::is_empty(self)
    }

    #[inline(never)]
    pub(crate) fn set_font(&mut self, font: crate::Font) {
        self.font_family = Some(font.family);
        self.font_features = Some(font.features);
        self.font_weight = Some(font.weight);
        self.font_style = Some(font.style);
        self.font_fallbacks = font.fallbacks;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_superset_compares_required_optional_and_compound_fields() {
        let stored = StyleRefinement {
            display: Some(Display::Flex),
            opacity: Some(0.5),
            overflow: PointRefinement {
                x: Some(Overflow::Scroll),
                y: Some(Overflow::Hidden),
            },
            ..StyleRefinement::default()
        };
        let style = Style::default().refined(stored.clone());

        for (display, opacity, overflow_x, expected) in [
            (None, None, None, true),
            (Some(Display::Flex), Some(0.5), Some(Overflow::Scroll), true),
            (Some(Display::Block), None, None, false),
            (None, Some(0.75), None, false),
            (None, None, Some(Overflow::Visible), false),
        ] {
            let requested = StyleRefinement {
                display,
                opacity,
                overflow: PointRefinement {
                    x: overflow_x,
                    y: None,
                },
                ..StyleRefinement::default()
            };
            assert_eq!(style.is_superset_of(&requested), expected, "{requested:?}");
            assert_eq!(stored.is_superset_of(&requested), expected, "{requested:?}");
        }

        let display = StyleRefinement {
            display: Some(Display::Block),
            ..StyleRefinement::default()
        };
        assert!(Style::default().is_superset_of(&display));
        assert!(!StyleRefinement::default().is_superset_of(&display));

        let opacity = StyleRefinement {
            opacity: Some(0.5),
            ..StyleRefinement::default()
        };
        assert!(!Style::default().is_superset_of(&opacity));
        assert!(!StyleRefinement::default().is_superset_of(&opacity));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn style_superset_compares_debug_field() {
        let stored = StyleRefinement {
            debug: Some(true),
            ..StyleRefinement::default()
        };
        let style = Style::default().refined(stored.clone());
        for (debug, expected) in [(None, true), (Some(true), true), (Some(false), false)] {
            let requested = StyleRefinement {
                debug,
                ..StyleRefinement::default()
            };
            assert_eq!(style.is_superset_of(&requested), expected, "{requested:?}");
            assert_eq!(stored.is_superset_of(&requested), expected, "{requested:?}");
        }
    }

    #[test]
    fn style_refine_and_subtract_required_optional_and_nested_fields() {
        let stored = StyleRefinement {
            display: Some(Display::Flex),
            opacity: Some(0.5),
            overflow: PointRefinement {
                x: Some(Overflow::Scroll),
                y: Some(Overflow::Hidden),
            },
            direction: Some(LayoutDirection::Rtl),
            ..StyleRefinement::default()
        };
        let style = Style::default().refined(stored.clone());

        for (display, opacity, overflow_x, direction) in [
            (None, None, None, None),
            (
                stored.display,
                stored.opacity,
                stored.overflow.x,
                stored.direction,
            ),
            (Some(Display::Block), None, Some(Overflow::Visible), None),
            (None, Some(0.75), None, Some(LayoutDirection::Ltr)),
        ] {
            let patch = StyleRefinement {
                display,
                opacity,
                overflow: PointRefinement {
                    x: overflow_x,
                    y: None,
                },
                direction,
                ..StyleRefinement::default()
            };
            let expected = StyleRefinement {
                display: display.or(stored.display),
                opacity: opacity.or(stored.opacity),
                overflow: PointRefinement {
                    x: overflow_x.or(stored.overflow.x),
                    y: stored.overflow.y,
                },
                direction: direction.or(stored.direction),
                ..StyleRefinement::default()
            };

            let mut concrete = style.clone();
            concrete.refine(&patch);
            assert_eq!(Some(concrete.display), expected.display);
            assert_eq!(concrete.opacity, expected.opacity);
            assert_eq!(Some(concrete.overflow.x), expected.overflow.x);
            assert_eq!(Some(concrete.overflow.y), expected.overflow.y);
            assert_eq!(Some(concrete.direction), expected.direction);

            let mut partial = stored.clone();
            partial.refine(&patch);
            assert_eq!(partial, expected);

            let difference = StyleRefinement {
                display: (display != stored.display).then_some(Display::Flex),
                opacity: (opacity != stored.opacity).then_some(0.5),
                overflow: PointRefinement {
                    x: (overflow_x != stored.overflow.x).then_some(Overflow::Scroll),
                    y: Some(Overflow::Hidden),
                },
                direction: (direction != stored.direction).then_some(LayoutDirection::Rtl),
                ..StyleRefinement::default()
            };
            assert_eq!(stored.subtract(&patch), difference);
            let concrete_difference = style.subtract(&patch);
            assert_eq!(concrete_difference.display, difference.display);
            assert_eq!(concrete_difference.opacity, difference.opacity);
            assert_eq!(concrete_difference.overflow.x, difference.overflow.x);
            assert_eq!(concrete_difference.overflow.y, difference.overflow.y);
            assert_eq!(concrete_difference.direction, difference.direction);
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn style_refine_and_subtract_debug_field() {
        let stored = StyleRefinement {
            debug: Some(true),
            ..StyleRefinement::default()
        };
        let style = Style::default().refined(stored.clone());

        for (debug, merged, difference) in [
            (None, true, Some(true)),
            (Some(true), true, None),
            (Some(false), false, Some(true)),
        ] {
            let patch = StyleRefinement {
                debug,
                ..StyleRefinement::default()
            };
            assert_eq!(style.clone().refined(patch.clone()).debug, merged);
            assert_eq!(stored.clone().refined(patch.clone()).debug, Some(merged));
            assert_eq!(style.subtract(&patch).debug, difference);
            assert_eq!(stored.subtract(&patch).debug, difference);
        }
    }

    #[test]
    fn text_style_refine_superset_and_subtract() {
        let stored = TextStyleRefinement {
            font_family: Some("First".into()),
            text_overflow: Some(TextOverflow::Truncate("...".into())),
            underline: Some(UnderlineStyle::default()),
            ..TextStyleRefinement::default()
        };
        let style = TextStyle::default().refined(stored.clone());
        let other_underline = UnderlineStyle {
            thickness: px(2.),
            wavy: true,
            ..UnderlineStyle::default()
        };
        for (font_family, text_overflow, underline, superset) in [
            (None, None, None, true),
            (
                stored.font_family.clone(),
                stored.text_overflow.clone(),
                stored.underline,
                true,
            ),
            (Some("Second".into()), None, None, false),
            (
                None,
                Some(TextOverflow::TruncateStart("...".into())),
                None,
                false,
            ),
            (None, None, Some(other_underline), false),
        ] {
            let patch = TextStyleRefinement {
                font_family,
                text_overflow,
                underline,
                ..TextStyleRefinement::default()
            };
            let expected = TextStyleRefinement {
                font_family: patch
                    .font_family
                    .clone()
                    .or_else(|| stored.font_family.clone()),
                text_overflow: patch
                    .text_overflow
                    .clone()
                    .or_else(|| stored.text_overflow.clone()),
                underline: patch.underline.or(stored.underline),
                ..TextStyleRefinement::default()
            };
            let concrete = style.clone().refined(patch.clone());
            assert_eq!(Some(concrete.font_family), expected.font_family);
            assert_eq!(concrete.text_overflow, expected.text_overflow);
            assert_eq!(concrete.underline, expected.underline);
            assert_eq!(stored.clone().refined(patch.clone()), expected);
            assert_eq!(style.is_superset_of(&patch), superset);
            assert_eq!(stored.is_superset_of(&patch), superset);

            let difference = TextStyleRefinement {
                font_family: stored
                    .font_family
                    .clone()
                    .filter(|v| patch.font_family.as_ref() != Some(v)),
                text_overflow: stored
                    .text_overflow
                    .clone()
                    .filter(|v| patch.text_overflow.as_ref() != Some(v)),
                underline: stored
                    .underline
                    .filter(|v| patch.underline.as_ref() != Some(v)),
                ..TextStyleRefinement::default()
            };
            assert_eq!(stored.subtract(&patch), difference);
            let concrete_difference = style.subtract(&patch);
            assert_eq!(concrete_difference.font_family, difference.font_family);
            assert_eq!(concrete_difference.text_overflow, difference.text_overflow);
            assert_eq!(concrete_difference.underline, difference.underline);
        }

        let requested = TextStyleRefinement {
            line_clamp: Some(2),
            ..TextStyleRefinement::default()
        };
        assert!(!style.is_superset_of(&requested));
        assert!(!stored.is_superset_of(&requested));
        assert_eq!(style.subtract(&requested).line_clamp, None);
        assert_eq!(stored.subtract(&requested).line_clamp, None);
    }

    #[test]
    fn decoration_styles_refine_superset_and_subtract() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(black()),
            wavy: false,
        };
        let strikethrough = StrikethroughStyle {
            thickness: underline.thickness,
            color: underline.color,
        };
        let stored_underline = UnderlineStyleRefinement {
            thickness: Some(underline.thickness),
            color: underline.color,
            wavy: Some(underline.wavy),
        };
        let stored_strikethrough = StrikethroughStyleRefinement {
            thickness: stored_underline.thickness,
            color: stored_underline.color,
        };
        for (thickness, color, wavy, underline_superset, strikethrough_superset) in [
            (None, None, None, true, true),
            (Some(px(1.)), Some(black()), Some(false), true, true),
            (Some(px(2.)), None, None, false, false),
            (None, Some(crate::white()), None, false, false),
            (None, None, Some(true), false, true),
        ] {
            let underline_patch = UnderlineStyleRefinement {
                thickness,
                color,
                wavy,
            };
            let strikethrough_patch = StrikethroughStyleRefinement { thickness, color };

            let expected = UnderlineStyle {
                thickness: thickness.unwrap_or(underline.thickness),
                color: color.or(underline.color),
                wavy: wavy.unwrap_or(underline.wavy),
            };
            let expected_strikethrough = StrikethroughStyle {
                thickness: expected.thickness,
                color: expected.color,
            };
            assert_eq!(underline.refined(underline_patch.clone()), expected);
            assert_eq!(
                strikethrough.refined(strikethrough_patch.clone()),
                expected_strikethrough
            );
            let partial_underline = stored_underline.clone().refined(underline_patch.clone());
            let partial_strikethrough = stored_strikethrough
                .clone()
                .refined(strikethrough_patch.clone());
            assert_eq!(
                (
                    partial_underline.thickness,
                    partial_underline.color,
                    partial_underline.wavy
                ),
                (
                    Some(expected.thickness),
                    expected.color,
                    Some(expected.wavy)
                )
            );
            assert_eq!(
                (partial_strikethrough.thickness, partial_strikethrough.color),
                (Some(expected.thickness), expected.color)
            );

            assert_eq!(
                underline.is_superset_of(&underline_patch),
                underline_superset
            );
            assert_eq!(
                stored_underline.is_superset_of(&underline_patch),
                underline_superset
            );
            assert_eq!(
                strikethrough.is_superset_of(&strikethrough_patch),
                strikethrough_superset
            );
            assert_eq!(
                stored_strikethrough.is_superset_of(&strikethrough_patch),
                strikethrough_superset
            );

            let expected_thickness =
                (thickness != Some(underline.thickness)).then_some(underline.thickness);
            let expected_color = (color != underline.color).then_some(black());
            let expected_wavy = (wavy != Some(underline.wavy)).then_some(underline.wavy);
            for diff in [
                underline.subtract(&underline_patch),
                stored_underline.subtract(&underline_patch),
            ] {
                assert_eq!(
                    (diff.thickness, diff.color, diff.wavy),
                    (expected_thickness, expected_color, expected_wavy)
                );
            }
            for diff in [
                strikethrough.subtract(&strikethrough_patch),
                stored_strikethrough.subtract(&strikethrough_patch),
            ] {
                assert_eq!(
                    (diff.thickness, diff.color),
                    (expected_thickness, expected_color)
                );
            }
        }
    }
}
