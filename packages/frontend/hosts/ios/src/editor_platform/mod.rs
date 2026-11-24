//! Platform and window bridge mounting the pure-Rust GPU `PlaygroundView`
//! inside the iOS thin host without modifying `packages/ui/ui/src/**`.
//!
//! On `target_os = "ios"`, `IosEditorPlatform` and `IosEditorWindow` reuse
//! `ui::platform::apple::{AppleDispatcher, AppleTextSystem, metal_renderer::MetalRenderer}`
//! and expose `MetalRenderer::layer_ptr()` (`CAMetalLayer`) directly to UIKit.
//! On non-iOS hosts (`cargo test -p affine-ios-host`), a deterministic in-process
//! platform drives the exact same `PlaygroundView` and `PlatformInputHandler`.

mod window;

use std::{
    cell::RefCell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use anyhow::Result;
use futures::channel::oneshot;
#[cfg(target_os = "ios")]
use parking_lot::Mutex;
use smallvec::SmallVec;
#[cfg(target_os = "ios")]
use ui::apple::{AppleDispatcher, AppleTextSystem, metal_renderer::InstanceBufferPool};
use ui::{
    Action, ActivityGuard, AnyWindowHandle, BackgroundExecutor, Bounds, ClipboardItem, CursorStyle,
    DummyKeyboardMapper, ForegroundExecutor, Keymap, Menu, MenuItem, OperatingSystem,
    PathPromptOptions, Pixels, Platform, PlatformDisplay, PlatformInfo, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTarget, PlatformTextSystem, PlatformWindow, Task, ThermalState,
    WindowAppearance, WindowParams, point, px, size,
};

#[cfg(not(target_os = "ios"))]
use super::editor_fallback as fallback;
use super::editor_runtime::{IosEditorDisplay, IosEditorKeyboardLayout};
pub(crate) use window::{IosEditorWindow, TextInputObserver};

pub(crate) type OpenUrlObserver = Box<dyn FnMut(&str)>;

pub(crate) struct IosEditorPlatform {
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    #[cfg(not(target_os = "ios"))]
    fallback_dispatcher: Arc<fallback::SyncHostDispatcher>,
    text_system: Arc<dyn PlatformTextSystem>,
    #[cfg(target_os = "ios")]
    instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    initial_bounds: Bounds<Pixels>,
    initial_scale: f32,
    opened_window: RefCell<Option<IosEditorWindow>>,
    pub(crate) clipboard: super::clipboard::IosClipboardStore,
    open_url_observer: RefCell<Option<OpenUrlObserver>>,
}

impl IosEditorPlatform {
    pub(crate) fn new(width_pt: f32, height_pt: f32, scale_factor: f32) -> Self {
        let bounds = Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(width_pt.max(1.0)), px(height_pt.max(1.0))),
        );
        #[cfg(target_os = "ios")]
        let (dispatcher, text_system): (
            Arc<dyn ui::PlatformDispatcher>,
            Arc<dyn PlatformTextSystem>,
        ) = (
            Arc::new(AppleDispatcher::new()),
            Arc::new(AppleTextSystem::new()),
        );
        #[cfg(not(target_os = "ios"))]
        let fallback_dispatcher = Arc::new(fallback::SyncHostDispatcher::new());
        #[cfg(not(target_os = "ios"))]
        let (dispatcher, text_system): (
            Arc<dyn ui::PlatformDispatcher>,
            Arc<dyn PlatformTextSystem>,
        ) = (
            Arc::clone(&fallback_dispatcher) as Arc<dyn ui::PlatformDispatcher>,
            Arc::new(fallback::FallbackTextSystem),
        );
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher);
        Self {
            background_executor,
            foreground_executor,
            #[cfg(not(target_os = "ios"))]
            fallback_dispatcher,
            text_system,
            #[cfg(target_os = "ios")]
            instance_buffer_pool: Arc::new(Mutex::new(InstanceBufferPool::default())),
            initial_bounds: bounds,
            initial_scale: if scale_factor.is_finite() && scale_factor > 0.0 {
                scale_factor
            } else {
                2.0
            },
            opened_window: RefCell::new(None),
            clipboard: super::clipboard::IosClipboardStore::default(),
            open_url_observer: RefCell::new(None),
        }
    }

    #[cfg(not(target_os = "ios"))]
    pub(crate) fn fallback_dispatcher(&self) -> Arc<fallback::SyncHostDispatcher> {
        Arc::clone(&self.fallback_dispatcher)
    }

    pub(crate) fn opened_window(&self) -> Option<IosEditorWindow> {
        self.opened_window.borrow().clone()
    }

    pub(crate) fn set_open_url_observer(&self, observer: Option<OpenUrlObserver>) {
        *self.open_url_observer.borrow_mut() = observer;
    }
}

impl Platform for IosEditorPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Ios,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        on_finish_launching();
    }

    fn quit(&self) {}
    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<OsString>) {}
    fn activate(&self, _ignoring_other_apps: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::new(IosEditorDisplay {
            bounds: self.initial_bounds,
        })]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(IosEditorDisplay {
            bounds: self.initial_bounds,
        }))
    }

    fn on_displays_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn active_window(&self) -> Option<AnyWindowHandle> {
        None
    }

    fn open_window(
        &self,
        _handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        let bounds = if f32::from(options.bounds.size.width) > 0.0
            && f32::from(options.bounds.size.height) > 0.0
        {
            options.bounds
        } else {
            self.initial_bounds
        };
        let scale_factor = self
            .opened_window
            .borrow()
            .as_ref()
            .map_or(self.initial_scale, |window| {
                window.state.borrow().scale_factor
            });
        let window = IosEditorWindow::new(
            #[cfg(target_os = "ios")]
            self.instance_buffer_pool.clone(),
            bounds,
            scale_factor,
            !options.show,
        )?;
        if options.show {
            *self.opened_window.borrow_mut() = Some(window.clone());
        }
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn open_url(&self, url: &str) {
        let clean = url.trim();
        if !url.chars().any(char::is_control)
            && (clean.starts_with("https://") || clean.starts_with("http://"))
            && let Some(observer) = self.open_url_observer.borrow_mut().as_mut()
        {
            observer(clean);
        }
    }
    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok(None));
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok(None));
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {}
    fn open_with_system(&self, _path: &Path) {}
    fn on_quit(&self, _callback: Box<dyn FnMut() -> bool>) {}
    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}
    fn on_system_sleep(&self, _callback: Box<dyn FnMut()>) {}
    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {}
    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}
    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn update_jump_list(
        &self,
        _menus: Vec<MenuItem>,
        _entries: Vec<SmallVec<[PathBuf; 2]>>,
    ) -> Task<Vec<SmallVec<[PathBuf; 2]>>> {
        Task::ready(Vec::new())
    }

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn app_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::new())
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Ok(PathBuf::new())
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        false
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        self.clipboard.write(item);
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.clipboard.read()
    }

    #[cfg(target_os = "linux")]
    fn write_to_primary(&self, _item: ClipboardItem) {}

    #[cfg(target_os = "linux")]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _item: ClipboardItem) {}

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(IosEditorKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }
}

#[cfg(test)]
mod open_url_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use ui::Platform;

    use super::*;

    #[test]
    fn ios_open_url_allows_only_http_and_https_and_invokes_observer() {
        let platform = IosEditorPlatform::new(390.0, 844.0, 3.0);
        let seen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = Rc::clone(&seen);
        platform.set_open_url_observer(Some(Box::new(move |url| {
            seen_cb.borrow_mut().push(url.to_string());
        })));
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "intent://evil",
            "https://example.com/\nnewline",
        ] {
            platform.open_url(bad);
        }
        assert!(seen.borrow().is_empty());
        platform.open_url("  https://affine.pro/docs  ");
        assert_eq!(seen.borrow().as_slice(), &["https://affine.pro/docs"]);
    }
}
