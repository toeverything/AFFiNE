use crate::InspectorElementId;
use crate::refineable::Refineable as _;

use crate::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, Pixels, Style, StyleRefinement,
    Styled, Window,
};
use std::marker::PhantomData;

type PaintCallback = Box<dyn FnOnce(Bounds<Pixels>, &mut Window, &mut App)>;
type PrepaintCallback = Box<dyn FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> PaintCallback>;

/// Construct a canvas element with the given paint callback.
/// Useful for adding short term custom drawing to a view.
pub fn canvas<T: 'static>(
    prepaint: impl 'static + FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> T,
    paint: impl 'static + FnOnce(Bounds<Pixels>, T, &mut Window, &mut App),
) -> Canvas<T> {
    let prepaint: PrepaintCallback = Box::new(move |bounds, window, cx| {
        let state = prepaint(bounds, window, cx);
        Box::new(move |bounds, window, cx| paint(bounds, state, window, cx))
    });
    Canvas(
        ErasedCanvas {
            prepaint: Some(prepaint),
            style: StyleRefinement::default(),
        },
        PhantomData,
    )
}

/// A canvas element, meant for accessing the low level paint API without defining a whole
/// custom element. It draws as an [`ErasedCanvas`], so that all canvases share one element.
pub struct Canvas<T>(ErasedCanvas, PhantomData<fn(T)>);

/// The element that every [`Canvas`] draws as, whatever the type of its
/// prepaint state. Its prepaint returns the paint callback with that state.
#[doc(hidden)]
pub struct ErasedCanvas {
    prepaint: Option<PrepaintCallback>,
    style: StyleRefinement,
}

impl<T: 'static> Element for Canvas<T> {
    type RequestLayoutState = Style;
    type PrepaintState = Option<PaintCallback>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (crate::LayoutId, Style) {
        self.0.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut Style,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<PaintCallback> {
        self.0.prepaint(id, inspector_id, bounds, style, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut Style,
        paint: &mut Option<PaintCallback>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .paint(id, inspector_id, bounds, style, paint, window, cx)
    }

    fn into_any(self) -> AnyElement {
        self.0.into_any()
    }
}

impl Element for ErasedCanvas {
    type RequestLayoutState = Style;
    type PrepaintState = Option<PaintCallback>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (crate::LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        let layout_id = window.request_layout(style.clone(), [], cx);
        (layout_id, style)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Style,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<PaintCallback> {
        Some(self.prepaint.take().unwrap()(bounds, window, cx))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut Style,
        paint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let paint = paint.take().unwrap();
        style.paint(bounds, window, cx, |window, cx| paint(bounds, window, cx));
    }
}

impl<T> Styled for Canvas<T> {
    fn style(&mut self) -> &mut crate::StyleRefinement {
        &mut self.0.style
    }
}
