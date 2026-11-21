use crate::InspectorElementId;
use std::{
    cell::RefCell,
    fs,
    hash::{Hash, Hasher},
    path::Path,
    sync::Arc,
};

use super::ArenaOrHeap;
use crate::collections::FxHashMap;
use crate::gpui_util::ResultExt;
use crate::{
    App, Asset, Bounds, Element, GlobalElementId, Hitbox, InteractiveElement, Interactivity,
    LayoutId, Pixels, Point, Radians, SharedString, Size, StyleRefinement, Styled,
    TransformationMatrix, Window, point, px, radians, size,
};

enum SvgBytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl SvgBytes {
    #[inline]
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Static(bytes) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

const MAX_STATIC_SVG_PATH_CACHE_ENTRIES: usize = 4096;

thread_local! {
    static STATIC_SVG_PATH_CACHE: RefCell<FxHashMap<(usize, usize), SharedString>> =
        RefCell::new(FxHashMap::default());
}

fn binary_svg_path(data: &[u8]) -> SharedString {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    SharedString::from(format!("__binary_svg__{}", hasher.finish()))
}

fn cached_static_svg_path(data: &'static [u8]) -> SharedString {
    let key = (data.as_ptr() as usize, data.len());
    STATIC_SVG_PATH_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(path) = cache.get(&key) {
            return path.clone();
        }
        if cache.len() >= MAX_STATIC_SVG_PATH_CACHE_ENTRIES {
            cache.clear();
        }
        let path = binary_svg_path(data);
        cache.insert(key, path.clone());
        path
    })
}

/// An SVG element.
pub struct Svg {
    pub(crate) interactivity: ArenaOrHeap<Interactivity>,
    transformation: Option<Transformation>,
    mirror_in_rtl: bool,
    path: Option<SharedString>,
    external_path: Option<SharedString>,
    data: Option<SvgBytes>,
    data_path: Option<SharedString>,
}

/// Create a new SVG element.
#[track_caller]
pub fn svg() -> Svg {
    Svg {
        interactivity: ArenaOrHeap::arena(Interactivity::default),
        transformation: None,
        mirror_in_rtl: false,
        path: None,
        external_path: None,
        data: None,
        data_path: None,
    }
}

impl Svg {
    /// Mirror this SVG horizontally when painted in a right-to-left layout direction.
    pub fn mirror_in_rtl(mut self, mirror: bool) -> Self {
        self.mirror_in_rtl = mirror;
        self
    }

    /// Set the path to the SVG file for this element.
    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Set the path to the SVG file for this element.
    pub fn external_path(mut self, path: impl Into<SharedString>) -> Self {
        self.external_path = Some(path.into());
        self
    }

    /// Set static raw SVG bytes for this element without copying.
    /// The SVG renders directly from the static byte slice.
    pub fn data(mut self, data: &'static [u8]) -> Self {
        self.data_path = Some(cached_static_svg_path(data));
        self.data = Some(SvgBytes::Static(data));
        self
    }

    /// Set dynamically allocated raw SVG bytes for this element.
    pub fn data_shared(mut self, data: Arc<[u8]>) -> Self {
        self.data_path = Some(binary_svg_path(&data));
        self.data = Some(SvgBytes::Shared(data));
        self
    }
}

impl Element for Svg {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<crate::ElementId> {
        self.interactivity.element_id.clone()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.interactivity.source_location()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = self.interactivity.request_layout(
            global_id,
            inspector_id,
            window,
            cx,
            |style, window, _| crate::fast::layout::request_layout(window, &style, &[]),
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.interactivity.prepaint(
            global_id,
            inspector_id,
            bounds,
            bounds.size,
            window,
            cx,
            |_, _, hitbox, _, _| hitbox,
        )
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) where
        Self: Sized,
    {
        self.interactivity.paint(
            global_id,
            inspector_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |style, window, cx| {
                let mut transform = self.transformation.unwrap_or_default();
                if self.mirror_in_rtl && window.layout_direction().is_rtl() {
                    transform.scale.width = -transform.scale.width;
                }
                let transformation = if self.transformation.is_some()
                    || (self.mirror_in_rtl && window.layout_direction().is_rtl())
                {
                    transform.into_matrix(bounds.center(), window.scale_factor())
                } else {
                    TransformationMatrix::unit()
                };

                if let Some((data, path)) = self.data.as_ref().zip(self.data_path.as_ref()) {
                    if let Some(color) = style.text.color {
                        window
                            .paint_svg(
                                bounds,
                                path.clone(),
                                Some(data.as_slice()),
                                transformation,
                                color,
                                cx,
                            )
                            .log_err();
                    }
                } else if let Some((path, color)) =
                    self.external_path.as_ref().zip(style.text.color)
                {
                    let Some(bytes) = window
                        .use_asset::<SvgAsset>(path, cx)
                        .and_then(|asset| asset.log_err())
                    else {
                        return;
                    };

                    window
                        .paint_svg(
                            bounds,
                            path.clone(),
                            Some(&bytes),
                            transformation,
                            color,
                            cx,
                        )
                        .log_err();
                } else if let Some((path, color)) = self.path.as_ref().zip(style.text.color) {
                    window
                        .paint_svg(bounds, path.clone(), None, transformation, color, cx)
                        .log_err();
                }
            },
        )
    }
}

impl Styled for Svg {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Svg {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

/// A transformation to apply to an SVG element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transformation {
    scale: Size<f32>,
    translate: Point<Pixels>,
    rotate: Radians,
}

impl Default for Transformation {
    fn default() -> Self {
        Self {
            scale: size(1.0, 1.0),
            translate: point(px(0.0), px(0.0)),
            rotate: radians(0.0),
        }
    }
}

impl Transformation {
    /// Create a new Transformation with the specified scale along each axis.
    pub fn scale(scale: Size<f32>) -> Self {
        Self {
            scale,
            translate: point(px(0.0), px(0.0)),
            rotate: radians(0.0),
        }
    }

    /// Create a new Transformation with the specified translation.
    pub fn translate(translate: Point<Pixels>) -> Self {
        Self {
            scale: size(1.0, 1.0),
            translate,
            rotate: radians(0.0),
        }
    }

    /// Create a new Transformation with the specified rotation in radians.
    pub fn rotate(rotate: impl Into<Radians>) -> Self {
        let rotate = rotate.into();
        Self {
            scale: size(1.0, 1.0),
            translate: point(px(0.0), px(0.0)),
            rotate,
        }
    }

    fn into_matrix(self, center: Point<Pixels>, scale_factor: f32) -> TransformationMatrix {
        //Note: if you read this as a sequence of matrix multiplications, start from the bottom
        TransformationMatrix::unit()
            .translate(center.scale(scale_factor) + self.translate.scale(scale_factor))
            .rotate(self.rotate)
            .scale(self.scale)
            .translate(center.scale(-scale_factor))
    }
}

enum SvgAsset {}

impl Asset for SvgAsset {
    type Source = SharedString;
    type Output = Result<Arc<[u8]>, Arc<std::io::Error>>;

    fn load(
        source: Self::Source,
        _cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let bytes = fs::read(Path::new(source.as_ref())).map_err(|e| Arc::new(e))?;
            let bytes = Arc::from(bytes);
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_svg_data_caches_path_by_pointer_and_matches_hash_key() {
        static ICON: &[u8] = b"<svg viewBox=\"0 0 16 16\"><path d=\"M0 0h16v16H0z\"/></svg>";
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ICON.hash(&mut hasher);
        let expected = format!("__binary_svg__{}", hasher.finish());

        let first = svg().data(ICON);
        let second = svg().data(ICON);
        let first_path = first.data_path.as_ref().expect("first static path");
        let second_path = second.data_path.as_ref().expect("second static path");
        assert_eq!(first_path.as_ref(), expected);
        assert_eq!(second_path.as_ref(), expected);
        assert_eq!(first_path.as_ptr(), second_path.as_ptr());
        assert!(matches!(first.data, Some(SvgBytes::Static(slice)) if std::ptr::eq(slice, ICON)));

        let shared = svg().data_shared(Arc::from(ICON));
        assert_eq!(
            shared.data_path.as_deref(),
            Some(expected.as_str()),
            "data_shared must produce the identical binary_svg cache key"
        );
    }
}
