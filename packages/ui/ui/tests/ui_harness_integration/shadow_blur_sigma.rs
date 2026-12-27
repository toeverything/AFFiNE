//! The scene gets the Gaussian sigma of a box shadow, which CSS defines as half of the blur radius.

use ui::{
    BoxShadow, Context, HeadlessPlatform, IntoElement, Render, Window, WindowOptions, black, div,
    prelude::*, px,
};

const BLUR_RADIUS: f32 = 14.0;

struct ShadowBox;

impl Render for ShadowBox {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let shadow = BoxShadow::new(px(0.0), px(0.0), black()).blur_radius(px(BLUR_RADIUS));
        div()
            .size(px(32.0))
            .shadow([shadow.clone(), shadow.inset()].into())
    }
}

#[test]
fn drop_and_inset_shadow_sigma_is_half_the_css_blur_radius_at_each_scale() {
    for scale_factor in [1.0, 2.0] {
        let platform = HeadlessPlatform::new(64, 64, scale_factor);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ShadowBox))
                .expect("open headless window");
        });
        platform.windows()[0].request_frame();
        let shadows: Vec<_> = app.update(|cx| {
            cx.windows()[0]
                .update(cx, |_, window, _| {
                    let shadows = &window.rendered_scene().shadows;
                    shadows
                        .iter()
                        .map(|shadow| (shadow.inset, shadow.blur_radius.as_f32()))
                        .collect()
                })
                .expect("window")
        });
        let sigma = BLUR_RADIUS / 2.0 * scale_factor;
        assert_eq!(shadows, [(0, sigma), (1, sigma)], "scale {scale_factor}");
    }
}
