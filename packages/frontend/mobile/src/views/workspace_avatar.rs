//! Shared workspace avatar artwork for Home and the selector.

use std::sync::{Arc, OnceLock};

use ui::{ParentElement, Styled, div, prelude::FluentBuilder, px};
use ui_tokens::ThemeMode;

use super::MobilePalette;

fn avatar_image(name: &str, mode: ThemeMode) -> Option<Arc<ui::RenderImage>> {
    // The JS fallback hashes the first UTF-16 code unit after uppercasing it.
    let index = name.encode_utf16().next().map_or(8, |unit| {
        let upper = char::from_u32(u32::from(unit)).and_then(|ch| ch.to_uppercase().next());
        upper.map_or(usize::from(unit), |ch| ch as usize) % 8
    });
    static IMAGES: [[OnceLock<Option<Arc<ui::RenderImage>>>; 9]; 2] =
        [const { [const { OnceLock::new() }; 9] }; 2];
    let theme = usize::from(mode == ThemeMode::Dark);
    IMAGES[theme][index]
        .get_or_init(|| {
            let classes = format!("variant-{index} theme-{}", ["light", "dark"][theme]);
            let svg =
                include_str!("workspace_avatar.svg").replace("variant-N theme-light", &classes);
            ui::Image::from_bytes(ui::ImageFormat::Svg, svg.into_bytes())
                .to_image_data(ui::SvgRenderer::new(Arc::new(())))
                .ok()
        })
        .clone()
}

pub(super) fn workspace_avatar(
    name: &str,
    size: f32,
    radius: f32,
    palette: MobilePalette,
) -> ui::Div {
    let image = avatar_image(name, palette.mode);
    div()
        .size(px(size))
        .flex_shrink(0.0)
        .when(image.is_none(), |avatar| {
            avatar.rounded(px(radius)).bg(palette.bg_pill)
        })
        .children(
            image
                .into_iter()
                .map(|image| ui::img(image).size(px(size)).rounded(px(radius))),
        )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, audit_frame_snapshot,
        point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::avatar_image;
    use crate::{MobileLocale, register_mobile_fonts, seed_showcase_state, views::MobileShellView};

    #[test]
    fn empty_name_portrait_has_distinct_silhouette_and_bright_dark_foreground() {
        for (mode, dark_theme) in [(ThemeMode::Light, false), (ThemeMode::Dark, true)] {
            let image = avatar_image("", mode).expect("variant-8 SVG must rasterize");
            let img_size = image.size(0);
            let w = img_size.width.0 as usize;
            let h = img_size.height.0 as usize;
            let bytes = image.as_bytes(0).expect("rendered BGRA bytes");
            assert!(w >= 64 && h >= 64, "unexpected avatar size {w}x{h}");
            let sample = |fx: f32, fy: f32| -> [u8; 4] {
                let x = ((w as f32) * fx).round() as usize;
                let y = ((h as f32) * fy).round() as usize;
                let offset = (y.min(h - 1) * w + x.min(w - 1)) * 4;
                [
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]
            };
            let bg = sample(0.08, 0.08);
            let head = sample(0.50, 7.92 / 22.0);
            let body = sample(0.50, 19.5 / 22.0);
            assert_ne!(head, bg, "{mode:?}: head must differ from background");
            assert_ne!(body, bg, "{mode:?}: shoulders must differ from background");
            assert!(
                head[3] > bg[3] + 20 && body[3] > bg[3] + 20,
                "{mode:?}: portrait alpha must rise over backdrop (bg={bg:?} head={head:?} body={body:?})"
            );
            let luma = |px: [u8; 4]| u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2]);
            if dark_theme {
                assert!(
                    luma(head) >= 600 && luma(body) >= 600,
                    "dark portrait foreground must stay light (head={head:?} body={body:?})"
                );
            } else {
                assert!(
                    luma(head) <= 100 && luma(body) <= 100,
                    "light portrait foreground must stay dark (head={head:?} body={body:?})"
                );
            }

            let mut state = seed_showcase_state(MobileLocale::En, mode, "2026-11-25");
            state.active_workspace_mut().summary.name.clear();
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let slot = Rc::new(RefCell::new(None));
            let win_slot = slot.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let wh = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(390.0), px(844.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                    )
                    .unwrap();
                *win_slot.borrow_mut() = Some(wh);
            });
            let win = slot.borrow_mut().take().unwrap();
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            let (snap, img) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().unwrap(),
                    )
                })
                .unwrap()
            });
            let violations = audit_frame_snapshot(&snap);
            assert!(
                violations.is_empty(),
                "{mode:?}: frame violations: {violations:?}"
            );
            if let Some(dir) = std::env::var_os("MOBILE_AVATAR_EVIDENCE") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let suffix = if dark_theme { "dark" } else { "light" };
                img.save(dir.join(format!("empty-avatar-{suffix}.png")))
                    .unwrap();
            }
            let btn = snap.elements["mobile.home.workspace_btn"].bounds;
            let av_x = btn.x;
            let av_y = btn.y + (btn.height - 40.0) * 0.5;
            let rgb_luma = |fx: f32, fy: f32| -> u16 {
                let px = img
                    .get_pixel(
                        (av_x + 40.0 * fx).round() as u32,
                        (av_y + 40.0 * fy).round() as u32,
                    )
                    .0;
                u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])
            };
            let bg_l = rgb_luma(0.12, 0.12);
            let head_l = rgb_luma(0.50, 7.92 / 22.0);
            let body_l = rgb_luma(0.50, 19.5 / 22.0);
            if dark_theme {
                assert!(
                    head_l > bg_l + 60 && body_l > bg_l + 60,
                    "dark avatar portrait must be visibly brighter than its backdrop (bg={bg_l}, head={head_l}, body={body_l})"
                );
            } else {
                assert!(
                    bg_l > head_l + 60 && bg_l > body_l + 60,
                    "light avatar portrait must be visibly darker than its backdrop (bg={bg_l}, head={head_l}, body={body_l})"
                );
            }
        }
    }
}
