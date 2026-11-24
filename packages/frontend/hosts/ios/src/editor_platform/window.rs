//! Embedded GPUI window bridge for the iOS thin host.

use std::{cell::RefCell, ffi::c_void, rc::Rc, sync::Arc};

use anyhow::Result;
use futures::channel::oneshot;
#[cfg(target_os = "ios")]
use parking_lot::Mutex;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    UiKitDisplayHandle, WindowHandle,
};
#[cfg(target_os = "ios")]
use ui::DevicePixels;
#[cfg(target_os = "ios")]
use ui::apple::metal_renderer::{self, InstanceBufferPool, MetalRenderer};
use ui::{
    Bounds, Capslock, DispatchEventResult, GpuSpecs, Modifiers, Pixels, PlatformAtlas,
    PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, RequestFrameOptions, Scene, Size, TextInputConfiguration, TextInputStateChange,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowInsets,
    WindowVisibility, px, size,
};

#[cfg(not(target_os = "ios"))]
use crate::editor_fallback as fallback;
use crate::editor_runtime::IosEditorDisplay;

pub(crate) type TextInputObserver = Box<dyn Fn(TextInputStateChange)>;

#[derive(Default)]
pub(crate) struct IosEditorWindowState {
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
    pub(crate) pending_text_input_changes: Vec<TextInputStateChange>,
    pub(crate) text_input_observer: Option<TextInputObserver>,
    pub(crate) frame_wake_observer: Option<Rc<dyn Fn()>>,
    pub(crate) soft_keyboard_requested: bool,
}

/// Shared handle to the live GPUI `PlatformWindow` owned by `affine-ios-host`.
#[derive(Clone)]
pub(crate) struct IosEditorWindow {
    #[cfg(target_os = "ios")]
    renderer: Rc<RefCell<MetalRenderer>>,
    #[cfg(not(target_os = "ios"))]
    atlas: Arc<dyn PlatformAtlas>,
    /// A hidden window (a full-document capture) only renders through `render_to_image`.
    offscreen: bool,
    display: Rc<dyn PlatformDisplay>,
    pub(crate) state: Rc<RefCell<IosEditorWindowState>>,
}

impl IosEditorWindow {
    pub(super) fn new(
        #[cfg(target_os = "ios")] instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        offscreen: bool,
    ) -> Result<Self> {
        let safe_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            2.0
        };
        #[cfg(target_os = "ios")]
        let renderer = {
            let mut r = metal_renderer::new_renderer(instance_buffer_pool, false, true)?;
            let dw = (f32::from(bounds.size.width) * safe_scale).round().max(1.0) as i32;
            let dh = (f32::from(bounds.size.height) * safe_scale)
                .round()
                .max(1.0) as i32;
            r.update_drawable_size(size(DevicePixels(dw), DevicePixels(dh)));
            Rc::new(RefCell::new(r))
        };
        let display: Rc<dyn PlatformDisplay> = Rc::new(IosEditorDisplay { bounds });
        Ok(Self {
            #[cfg(target_os = "ios")]
            renderer,
            #[cfg(not(target_os = "ios"))]
            atlas: Arc::new(fallback::FallbackAtlas),
            offscreen,
            display,
            state: Rc::new(RefCell::new(IosEditorWindowState {
                bounds,
                scale_factor: safe_scale,
                dirty: true,
                ..IosEditorWindowState::default()
            })),
        })
    }

    /// Returns the raw `CAMetalLayer *` owned by `MetalRenderer` on iOS, or null on non-iOS.
    pub(crate) fn metal_layer_ptr(&self) -> *mut c_void {
        #[cfg(target_os = "ios")]
        {
            self.renderer.borrow().layer_ptr().cast()
        }
        #[cfg(not(target_os = "ios"))]
        {
            core::ptr::null_mut()
        }
    }

    fn mark_dirty_and_wake(state: &Rc<RefCell<IosEditorWindowState>>) {
        let observer = {
            let mut st = state.borrow_mut();
            let was_dirty = st.dirty;
            st.dirty = true;
            (!was_dirty)
                .then(|| st.frame_wake_observer.clone())
                .flatten()
        };
        if let Some(cb) = observer {
            cb();
        }
    }

    pub(crate) fn request_frame_now(&self) {
        self.state.borrow_mut().dirty = false;
        let callback = self.state.borrow_mut().request_frame.take();
        if let Some(mut cb) = callback {
            cb(RequestFrameOptions {
                require_presentation: true,
                ..RequestFrameOptions::default()
            });
            self.state.borrow_mut().request_frame = Some(cb);
        }
    }

    /// Delivers queued `TextInputStateChange` notifications after any active GPUI `App`
    /// borrow has ended so UIKit `UITextInputDelegate` callbacks can safely query FFI.
    pub(crate) fn flush_text_input_changes(&self) {
        let (pending, observer) = {
            let mut st = self.state.borrow_mut();
            if st.pending_text_input_changes.is_empty() {
                return;
            }
            let pending = std::mem::take(&mut st.pending_text_input_changes);
            let observer = st.text_input_observer.take();
            (pending, observer)
        };
        if let Some(obs) = observer {
            for change in pending {
                obs(change);
            }
            let mut st = self.state.borrow_mut();
            if st.text_input_observer.is_none() {
                st.text_input_observer = Some(obs);
            }
        }
    }

    pub(crate) fn dispatch_input(&self, event: PlatformInput) -> DispatchEventResult {
        let callback = {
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
        let Some(mut cb) = callback else {
            return DispatchEventResult::default();
        };
        let res = cb(event);
        self.state.borrow_mut().input = Some(cb);
        res
    }

    pub(crate) fn set_viewport(&self, width_pt: f32, height_pt: f32, scale_factor: f32) {
        let w = width_pt.max(1.0);
        let h = height_pt.max(1.0);
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            self.state.borrow().scale_factor
        };
        #[cfg(target_os = "ios")]
        {
            let dw = (w * scale).round().max(1.0) as i32;
            let dh = (h * scale).round().max(1.0) as i32;
            self.renderer
                .borrow_mut()
                .update_drawable_size(size(DevicePixels(dw), DevicePixels(dh)));
        }
        let cb = {
            let mut st = self.state.borrow_mut();
            st.bounds.size = size(px(w), px(h));
            st.scale_factor = scale;
            st.dirty = true;
            st.resize.take()
        };
        if let Some(mut resize_cb) = cb {
            resize_cb(size(px(w), px(h)), scale);
            self.state.borrow_mut().resize = Some(resize_cb);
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
        if let Some(mut vvp_cb) = cb {
            vvp_cb();
            self.state.borrow_mut().visual_viewport_changed = Some(vvp_cb);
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

    pub(crate) fn set_text_input_observer(&self, observer: Option<TextInputObserver>) {
        self.state.borrow_mut().text_input_observer = observer;
    }

    pub(crate) fn text_input_change_seq(&self) -> u64 {
        self.state.borrow().text_input_change_seq
    }
}

impl HasWindowHandle for IosEditorWindow {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::Unavailable)
    }
}

impl HasDisplayHandle for IosEditorWindow {
    fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
        #[allow(unsafe_code)]
        // SAFETY: UiKitDisplayHandle has no lifetime-bound pointer.
        Ok(
            unsafe {
                DisplayHandle::borrow_raw(RawDisplayHandle::UiKit(UiKitDisplayHandle::new()))
            },
        )
    }
}

impl PlatformWindow for IosEditorWindow {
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
                Self::mark_dirty_and_wake(&state);
            }
        }))
    }

    fn schedule_frame(&self) {
        Self::mark_dirty_and_wake(&self.state);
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
        // Clear dirty at present time so pre-draw `App::flush_effects()` calls cannot leave
        // `dirty` stuck true, while post-draw `schedule_frame()` still re-arms `dirty = true`.
        self.state.borrow_mut().dirty = false;
        #[cfg(target_os = "ios")]
        if !self.offscreen {
            self.renderer.borrow_mut().draw(scene);
        }
        #[cfg(not(target_os = "ios"))]
        let _ = (scene, self.offscreen);
    }

    #[cfg(target_os = "ios")]
    fn render_to_image(&self, scene: &Scene) -> Result<ui::RgbaImage> {
        self.renderer.try_borrow_mut()?.render_to_image(scene)
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        #[cfg(target_os = "ios")]
        return self.renderer.borrow().sprite_atlas().clone();
        #[cfg(not(target_os = "ios"))]
        Arc::clone(&self.atlas)
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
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
        st.pending_text_input_changes.push(change);
    }
}
