//! Paint wrapper that moves, scales, and fades its child after layout.

use ui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, ScaledPixels, TransformationMatrix, Window, point,
};

use crate::TransformOpacityLayer;

/// Paints its child moved down by a share of its own height, scaled about its center, and faded.
///
/// A negative `offset_fraction` moves the child up. Layout and hit areas stay where layout put
/// them, as a CSS transform leaves them.
pub(super) struct PaintSlot {
    pub offset_fraction: f32,
    pub opacity: f32,
    pub scale: f32,
    pub child: AnyElement,
}

impl Element for PaintSlot {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let height: f32 = bounds.size.height.into();
        let dy = (height * self.offset_fraction).round();
        let mut transform = TransformationMatrix::unit();
        if (self.scale - 1.0).abs() > 1e-4 {
            let center = bounds.center();
            let (cx, cy): (f32, f32) = (center.x.into(), center.y.into());
            transform = transform
                .translate(point(ScaledPixels(cx), ScaledPixels(cy + dy)))
                .scale(ui::size(self.scale, self.scale))
                .translate(point(ScaledPixels(-cx), ScaledPixels(-cy)));
        } else if dy != 0.0 {
            transform = transform.translate(point(ScaledPixels(0.0), ScaledPixels(dy)));
        }
        TransformOpacityLayer {
            transform,
            opacity: self.opacity,
            is_active: false,
        }
        .paint(window, |window| self.child.paint(window, app));
    }
}
