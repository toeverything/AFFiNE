//! Embedded GPUI window bridge for the Android thin host.

use std::{cell::RefCell, rc::Rc, sync::Arc};

#[cfg(target_os = "android")]
use anyhow::Result;
use futures::channel::oneshot;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
#[cfg(target_os = "android")]
use ui::DevicePixels;
use ui::{
    Bounds, Capslock, DispatchEventResult, GpuSpecs, Modifiers, Pixels, PlatformAtlas,
    PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, RequestFrameOptions, Scene, Size, TextInputConfiguration, TextInputStateChange,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowInsets,
    WindowVisibility, px, size,
};

use super::AndroidDisplay;
use crate::editor_fallback::{FallbackAtlas, SwappableAtlas};

pub(crate) struct AndroidWindowState {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) scale_factor: f32,
    pub(crate) insets: WindowInsets,
    pub(crate) input_handler: Option<PlatformInputHandler>,
    pub(crate) request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    pub(crate) input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    pub(crate) resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    pub(crate) visual_viewport_changed: Option<Box<dyn FnMut()>>,
    pub(crate) appearance_changed: Option<Box<dyn FnMut()>>,
    pub(crate) active_status_change: Option<Box<dyn FnMut(bool)>>,
    pub(crate) visibility_change: Option<Box<dyn FnMut(WindowVisibility)>>,
    pub(crate) close: Option<Box<dyn FnOnce()>>,
    pub(crate) mouse_position: Point<Pixels>,
    pub(crate) modifiers: Modifiers,
    pub(crate) ime_position: Option<Bounds<Pixels>>,
    pub(crate) dirty: bool,
    pub(crate) text_input_change_seq: u64,
    pub(crate) last_text_input_change: Option<TextInputStateChange>,
    pub(crate) last_scene_quads: usize,
    pub(crate) soft_keyboard_requested: bool,
}

#[derive(Clone)]
pub(crate) struct AndroidEditorWindow {
    atlas: Arc<SwappableAtlas>,
    #[cfg(target_os = "android")]
    gpu_context: ui::GpuContext,
    #[cfg(target_os = "android")]
    renderer: Rc<RefCell<Option<ui::WgpuRenderer>>>,
    /// Renders a hidden window to a texture for `render_to_image`, or the reason it cannot.
    #[cfg(target_os = "android")]
    offscreen: Rc<RefCell<Option<Result<ui::WgpuHeadlessRenderer, String>>>>,
    display: Rc<dyn PlatformDisplay>,
    pub(crate) state: Rc<RefCell<AndroidWindowState>>,
}

impl AndroidEditorWindow {
    pub(super) fn new(
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        #[cfg(target_os = "android")] gpu_context: ui::GpuContext,
    ) -> Self {
        let safe_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            2.0
        };
        let display: Rc<dyn PlatformDisplay> = Rc::new(AndroidDisplay { bounds });
        #[allow(clippy::arc_with_non_send_sync)]
        let atlas = Arc::new(SwappableAtlas::new(Arc::new(FallbackAtlas)));
        Self {
            atlas,
            #[cfg(target_os = "android")]
            gpu_context,
            #[cfg(target_os = "android")]
            renderer: Rc::new(RefCell::new(None)),
            #[cfg(target_os = "android")]
            offscreen: Rc::new(RefCell::new(None)),
            display,
            state: Rc::new(RefCell::new(AndroidWindowState {
                bounds,
                scale_factor: safe_scale,
                insets: WindowInsets::default(),
                input_handler: None,
                request_frame: None,
                input: None,
                resize: None,
                visual_viewport_changed: None,
                appearance_changed: None,
                active_status_change: None,
                visibility_change: None,
                close: None,
                mouse_position: Point::default(),
                modifiers: Modifiers::default(),
                ime_position: None,
                dirty: true,
                text_input_change_seq: 0,
                last_text_input_change: None,
                last_scene_quads: 0,
                soft_keyboard_requested: false,
            })),
        }
    }

    #[cfg(target_os = "android")]
    pub(crate) fn attach_native_window(
        &self,
        native_window: *mut core::ffi::c_void,
        width_px: u32,
        height_px: u32,
    ) -> bool {
        if native_window.is_null() || width_px == 0 || height_px == 0 {
            return false;
        }
        let mut slot = self.renderer.borrow_mut();
        if let Some(renderer) = slot.as_mut() {
            renderer.update_drawable_size(size(
                DevicePixels(width_px as i32),
                DevicePixels(height_px as i32),
            ));
            self.state.borrow_mut().dirty = true;
            return true;
        }
        match crate::android_window::create_wgpu_renderer(
            Rc::clone(&self.gpu_context),
            native_window,
            width_px,
            height_px,
        ) {
            Ok(renderer) => {
                self.atlas.swap(renderer.sprite_atlas().clone());
                *slot = Some(renderer);
                self.state.borrow_mut().dirty = true;
                true
            }
            Err(_) => false,
        }
    }

    #[cfg(target_os = "android")]
    pub(crate) fn detach_native_window(&self) {
        self.atlas.swap(Arc::new(FallbackAtlas));
        let _ = self.renderer.borrow_mut().take();
    }

    /// Without a GPU adapter the window keeps `FallbackAtlas` and cannot render to an image.
    #[cfg(target_os = "android")]
    pub(super) fn attach_offscreen(&self) {
        use ui::PlatformHeadlessRenderer as _;
        let renderer = ui::WgpuHeadlessRenderer::new().map_err(|error| format!("{error:#}"));
        if let Ok(renderer) = &renderer {
            self.atlas.swap(renderer.sprite_atlas());
        }
        *self.offscreen.borrow_mut() = Some(renderer);
    }

    #[cfg(target_os = "android")]
    pub(crate) fn has_gpu_renderer(&self) -> bool {
        self.renderer.borrow().is_some()
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn has_gpu_renderer(&self) -> bool {
        false
    }

    pub(crate) fn request_frame_now(&self) {
        self.state.borrow_mut().dirty = false;
        let cb = self.state.borrow_mut().request_frame.take();
        if let Some(mut f) = cb {
            f(RequestFrameOptions {
                require_presentation: true,
                ..RequestFrameOptions::default()
            });
            self.state.borrow_mut().request_frame = Some(f);
        }
    }

    pub(crate) fn dispatch_input(&self, event: PlatformInput) -> DispatchEventResult {
        let cb = {
            let mut st = self.state.borrow_mut();
            match &event {
                PlatformInput::MouseDown(e) => st.mouse_position = e.position,
                PlatformInput::MouseUp(e) => st.mouse_position = e.position,
                PlatformInput::MouseMove(e) => st.mouse_position = e.position,
                PlatformInput::Touch(e) => st.mouse_position = e.position,
                _ => {}
            }
            st.dirty = true;
            st.input.take()
        };
        let Some(mut f) = cb else {
            return DispatchEventResult::default();
        };
        let res = f(event);
        self.state.borrow_mut().input = Some(f);
        res
    }

    pub(crate) fn set_viewport(&self, width_dp: f32, height_dp: f32, density: f32) {
        let w = width_dp.max(1.0);
        let h = height_dp.max(1.0);
        let scale = if density.is_finite() && density > 0.0 {
            density
        } else {
            self.state.borrow().scale_factor
        };
        let cb = {
            let mut st = self.state.borrow_mut();
            st.bounds.size = size(px(w), px(h));
            st.scale_factor = scale;
            st.dirty = true;
            st.resize.take()
        };
        if let Some(mut f) = cb {
            f(size(px(w), px(h)), scale);
            self.state.borrow_mut().resize = Some(f);
        }
    }

    pub(crate) fn set_insets(&self, insets: WindowInsets) {
        let cb = {
            let mut st = self.state.borrow_mut();
            if st.insets == insets {
                return;
            }
            st.insets = insets;
            st.dirty = true;
            st.visual_viewport_changed.take()
        };
        if let Some(mut f) = cb {
            f();
            self.state.borrow_mut().visual_viewport_changed = Some(f);
        }
    }

    pub(crate) fn with_input_handler<R>(
        &self,
        f: impl FnOnce(&mut PlatformInputHandler) -> R,
    ) -> Option<R> {
        let mut handler = self.state.borrow_mut().input_handler.take()?;
        let out = f(&mut handler);
        self.state.borrow_mut().input_handler = Some(handler);
        Some(out)
    }
}

impl HasWindowHandle for AndroidEditorWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

impl HasDisplayHandle for AndroidEditorWindow {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

impl PlatformWindow for AndroidEditorWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.state.borrow().bounds)
    }

    fn content_size(&self) -> Size<Pixels> {
        self.state.borrow().bounds.size
    }

    fn resize(&mut self, size: Size<Pixels>) {
        let scale = self.state.borrow().scale_factor;
        self.set_viewport(f32::from(size.width), f32::from(size.height), scale);
    }

    fn scale_factor(&self) -> f32 {
        self.state.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::clone(&self.display))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.state.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.state.borrow_mut().input_handler.take()
    }

    fn set_text_input_configuration(&mut self, _configuration: TextInputConfiguration) {}

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}
    fn is_active(&self) -> bool {
        true
    }
    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }
    fn is_hovered(&self) -> bool {
        false
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }
    fn set_title(&mut self, _title: &str) {}
    fn set_background_appearance(&self, _background_appearance: WindowBackgroundAppearance) {}
    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn is_fullscreen(&self) -> bool {
        true
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let weak = Rc::downgrade(&self.state);
        Some(Rc::new(move || {
            if let Some(state) = weak.upgrade() {
                state.borrow_mut().dirty = true;
            }
        }))
    }

    fn schedule_frame(&self) {
        self.state.borrow_mut().dirty = true;
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.state.borrow_mut().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.state.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.state.borrow_mut().active_status_change = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.state.borrow_mut().visibility_change = Some(callback);
    }

    fn on_hover_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.state.borrow_mut().resize = Some(callback);
    }

    fn on_moved(&self, _callback: Box<dyn FnMut()>) {}
    fn on_display_changed(&self, _callback: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _callback: Box<dyn FnMut() -> bool>) {}

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.state.borrow_mut().close = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.state.borrow_mut().appearance_changed = Some(callback);
    }

    fn on_visual_viewport_changed(&self, callback: Box<dyn FnMut()>) {
        self.state.borrow_mut().visual_viewport_changed = Some(callback);
    }

    fn insets(&self) -> WindowInsets {
        self.state.borrow().insets.clone()
    }

    fn draw(&self, scene: &Scene) {
        // Clear dirty at present time so pre-draw `App::flush_effects()` calls (e.g. power_state
        // query before `window.draw`) cannot leave `dirty` permanently stuck true, while post-draw
        // `schedule_frame()` / `frame_waker()` for active animations still re-arm `dirty = true`.
        {
            let mut st = self.state.borrow_mut();
            st.dirty = false;
            st.last_scene_quads = scene.quads.len();
        }
        #[cfg(target_os = "android")]
        if let Some(renderer) = self.renderer.borrow_mut().as_mut() {
            renderer.draw(scene);
        }
    }

    #[cfg(target_os = "android")]
    fn render_to_image(&self, scene: &Scene) -> Result<ui::RgbaImage> {
        use ui::PlatformHeadlessRenderer as _;
        let size = {
            let st = self.state.borrow();
            st.bounds.size.to_device_pixels(st.scale_factor)
        };
        anyhow::ensure!(
            size.width.0 > 0 && size.height.0 > 0,
            "The window has no pixels to render."
        );
        match self.offscreen.try_borrow_mut()?.as_mut() {
            Some(Ok(renderer)) => renderer.render_scene_to_image(scene, size),
            Some(Err(error)) => anyhow::bail!("The offscreen GPU renderer is unavailable: {error}"),
            None => {
                anyhow::bail!("The window draws to its SurfaceView and has no offscreen renderer.")
            }
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        Arc::clone(&self.atlas) as Arc<dyn PlatformAtlas>
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        #[cfg(target_os = "android")]
        if let Some(renderer) = self.renderer.borrow().as_ref() {
            return renderer.gpu_specs();
        }
        None
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        self.state.borrow_mut().ime_position = Some(bounds);
    }

    fn show_soft_keyboard(&self) {
        self.state.borrow_mut().soft_keyboard_requested = true;
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        let mut st = self.state.borrow_mut();
        st.text_input_change_seq = st.text_input_change_seq.saturating_add(1);
        st.last_text_input_change = Some(change);
    }
}
