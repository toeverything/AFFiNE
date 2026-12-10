//! The reduce motion state of `App` and its window refresh, and the release of a decoded image
//! from the sprite atlas when `ImageSource::remove_asset` removes it from the asset cache.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use ui::{
    AtlasKey, Bounds, Context, HeadlessPlatform, HeadlessWindow, ImageSource, ImgResourceLoader,
    IntoElement, PlatformWindow, Render, RenderImage, RenderImageParams, Resource, Window,
    WindowBounds, WindowHandle, WindowOptions, div, img, point, prelude::*, px, size,
};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><path d="M0 0h4v4H0z" fill="red"/></svg>"#;

struct Probe {
    renders: Rc<Cell<usize>>,
    image: Option<Resource>,
    loaded: Rc<RefCell<Option<Arc<RenderImage>>>>,
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let root = div().size_full();
        let Some(resource) = self.image.clone() else {
            return root;
        };
        if let Some(Ok(image)) = window.use_asset::<ImgResourceLoader>(&resource, cx) {
            *self.loaded.borrow_mut() = Some(image);
        }
        root.child(img(ImageSource::Resource(resource)).size(px(4.)))
    }
}

struct Opened {
    platform: Rc<HeadlessPlatform>,
    headless: HeadlessWindow,
    window: WindowHandle<Probe>,
    app: ui::ApplicationHandle,
}

fn open(probe: Probe) -> Opened {
    let platform = HeadlessPlatform::new(64, 64, 1.0);
    let slot = Rc::new(RefCell::new(None));
    let handle = slot.clone();
    let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(64.), px(64.)),
            ))),
            ..WindowOptions::default()
        };
        let window = cx
            .open_window(options, |_, cx| cx.new(|_| probe))
            .expect("open headless window");
        *handle.borrow_mut() = Some(window);
    });
    let window = slot.borrow_mut().take().expect("window handle");
    let headless = platform.windows().into_iter().next().expect("window");
    Opened {
        platform,
        headless,
        window,
        app,
    }
}

#[test]
fn reduce_motion_follows_the_setting_and_refreshes_windows_only_on_change() {
    let renders = Rc::new(Cell::new(0));
    let opened = open(Probe {
        renders: renders.clone(),
        image: None,
        loaded: Rc::default(),
    });
    opened.headless.request_frame();
    assert!(!opened.app.update(|cx| cx.reduce_motion()));

    for (value, redraws) in [(true, true), (true, false), (false, true), (false, false)] {
        let before = renders.get();
        opened.app.update(|cx| cx.set_reduce_motion(value));
        opened.headless.request_frame();
        assert_eq!(opened.app.update(|cx| cx.reduce_motion()), value);
        assert_eq!(renders.get() > before, redraws, "set {value}");
    }
}

#[test]
fn remove_asset_releases_the_atlas_tile_in_and_out_of_a_window_update_and_ends_on_shutdown() {
    // (remove in a window update, shut the app down in that update)
    for (in_window_update, shutdown) in [(false, false), (true, false), (true, true)] {
        let path: Arc<Path> = std::env::temp_dir()
            .join(format!(
                "ui-remove-asset-{}-{in_window_update}-{shutdown}.svg",
                std::process::id()
            ))
            .into();
        std::fs::write(&path, SVG).expect("write image");
        let resource = Resource::Path(path.clone());
        let loaded = Rc::new(RefCell::new(None));
        let opened = open(Probe {
            renders: Rc::default(),
            image: Some(resource.clone()),
            loaded: loaded.clone(),
        });
        opened.headless.request_frame();
        opened.platform.run_until_parked();
        opened.headless.request_frame();
        opened.headless.request_frame();
        std::fs::remove_file(&path).ok();

        let image = loaded.borrow().clone().expect("decoded image");
        let key = AtlasKey::Image(RenderImageParams {
            image_id: image.id,
            frame_index: 0,
        });
        let in_atlas = || {
            let rebuilt = Cell::new(false);
            opened
                .headless
                .sprite_atlas()
                .get_or_insert_with(key.clone(), &mut || {
                    rebuilt.set(true);
                    Ok(None)
                })
                .expect("atlas lookup");
            !rebuilt.get()
        };
        let source = ImageSource::Resource(resource);
        let case = format!("in window update: {in_window_update}, shutdown: {shutdown}");
        assert!(in_atlas(), "{case}: the painted image has an atlas tile");
        assert!(opened.app.update(|cx| source.is_asset_cached(cx)), "{case}");

        if in_window_update {
            opened
                .app
                .update(|cx| {
                    opened.window.update(cx, |_, _, cx| {
                        source.remove_asset(cx);
                        if shutdown {
                            // The deferred release must not defer itself again while the
                            // shutdown flushes the effects.
                            cx.shutdown();
                        }
                    })
                })
                .ok();
        } else {
            opened.app.update(|cx| source.remove_asset(cx));
        }
        assert!(
            !opened.app.update(|cx| source.is_asset_cached(cx)),
            "{case}"
        );
        if !shutdown {
            assert!(!in_atlas(), "{case}: removal releases the atlas tile");
        }
    }
}
