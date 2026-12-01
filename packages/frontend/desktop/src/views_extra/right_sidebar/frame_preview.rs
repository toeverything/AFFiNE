//! Frame thumbnail canvas renderer and camera-fit math for the Right Sidebar `Frame` tab.

use std::rc::Rc;

use blocksuite_editor::edgeless::{
    EdgelessCamera, NavigatorMode, PreparedEdgelessScene, WorldRect,
};
use ui::{
    Bounds, ContentMask, IntoElement, ScaledPixels, Styled, TransformationMatrix, canvas, point,
    px, size,
};

use crate::DesktopPalette;

const FIT_PADDING: f32 = 20.0;

pub(super) fn thumbnail(
    frame: WorldRect,
    scene: Rc<PreparedEdgelessScene>,
    palette: DesktopPalette,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let zoom = (f32::from(bounds.size.width) / frame.w)
                .min(f32::from(bounds.size.height) / frame.h);
            if !zoom.is_finite() || zoom <= 0.0 {
                return;
            }
            let viewport = size(px(frame.w * zoom), px(frame.h * zoom));
            let origin = point(
                bounds.origin.x + (bounds.size.width - viewport.width) / 2.0,
                bounds.origin.y + (bounds.size.height - viewport.height) / 2.0,
            );
            let clip = Bounds::new(origin, viewport);
            let world = Bounds::new(
                point(px(frame.x), px(frame.y)),
                size(px(frame.w), px(frame.h)),
            );
            let transform = TransformationMatrix::unit()
                .translate(point(
                    ScaledPixels(origin.x.into()),
                    ScaledPixels(origin.y.into()),
                ))
                .scale(size(zoom, zoom))
                .translate(point(ScaledPixels(-frame.x), ScaledPixels(-frame.y)));
            window.paint_quad(ui::fill(clip, palette.bg_canvas));
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                window.with_paint_transformation(transform, |window| {
                    scene.paint_frame_contents(world, window, cx);
                });
            });
        },
    )
    .absolute()
    .inset(px(2.0))
}

pub(super) fn fit_frame(
    frame: WorldRect,
    viewport: ui::Size<ui::Pixels>,
) -> Option<EdgelessCamera> {
    let padding = px(2.0 * FIT_PADDING);
    let padded = size(viewport.width - padding, viewport.height - padding);
    let mut camera = NavigatorMode::Fit.camera(frame, padded)?;
    let inset = FIT_PADDING / camera.zoom;
    camera.pan_x -= inset;
    camera.pan_y -= inset;
    Some(camera)
}
