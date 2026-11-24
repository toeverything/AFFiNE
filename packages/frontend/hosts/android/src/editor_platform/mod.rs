//! Embedded GPUI platform and window bridge for the Android thin host.
//!
//! Runs the shipping `PlaygroundView` directly on Android (`ANativeWindow` +
//! `ui::WgpuRenderer` + `ui::CosmicTextSystem`) and on JVM/Linux/macOS parity
//! hosts via `editor_fallback`.

#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
pub(crate) mod serif;
mod window;

use std::{
    cell::RefCell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use futures::channel::oneshot;
use ui::{
    Action, ActivityGuard, AnyWindowHandle, BackgroundExecutor, Bounds, ClipboardItem, CursorStyle,
    DisplayId, DummyKeyboardMapper, ForegroundExecutor, Keymap, Menu, MenuItem, OperatingSystem,
    PathPromptOptions, Pixels, Platform, PlatformDispatcher, PlatformDisplay, PlatformInfo,
    PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTarget, PlatformTextSystem,
    PlatformWindow, Task, ThermalState, WindowAppearance, WindowParams, point, px, size,
};
use uuid::Uuid;

pub(crate) use crate::editor_fallback::AndroidDispatcher;
#[cfg(not(target_os = "android"))]
use crate::editor_fallback::FallbackTextSystem;
pub(crate) use crate::editor_selection::take_pending_open_url_global;
pub(crate) use window::AndroidEditorWindow;

struct AndroidKeyboardLayout;

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        "android.editor"
    }

    fn name(&self) -> &str {
        "Android"
    }
}

#[derive(Debug)]
pub(super) struct AndroidDisplay {
    pub(super) bounds: Bounds<Pixels>,
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(0)
    }

    fn uuid(&self) -> Result<Uuid> {
        Ok(Uuid::nil())
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    fn refresh_interval(&self) -> Option<Duration> {
        Some(Duration::from_secs(1) / 60)
    }
}

pub(crate) struct AndroidEditorPlatform {
    dispatcher: Arc<AndroidDispatcher>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    #[cfg(target_os = "android")]
    gpu_context: ui::GpuContext,
    initial_bounds: Bounds<Pixels>,
    initial_scale: f32,
    opened_window: RefCell<Option<AndroidEditorWindow>>,
    clipboard: RefCell<Option<ClipboardItem>>,
    pending_clipboard_write: RefCell<Option<String>>,
}

impl AndroidEditorPlatform {
    pub(crate) fn new(width_dp: f32, height_dp: f32, density: f32) -> Self {
        let bounds = Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(width_dp.max(1.0)), px(height_dp.max(1.0))),
        );
        let dispatcher = Arc::new(AndroidDispatcher::new());
        let dyn_dispatcher: Arc<dyn PlatformDispatcher> = dispatcher.clone();
        let background_executor = BackgroundExecutor::new(dyn_dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dyn_dispatcher);
        #[cfg(target_os = "android")]
        let text_system: Arc<dyn PlatformTextSystem> =
            Arc::new(ui::CosmicTextSystem::new("Roboto"));
        #[cfg(not(target_os = "android"))]
        let text_system: Arc<dyn PlatformTextSystem> = Arc::new(FallbackTextSystem);
        Self {
            dispatcher,
            background_executor,
            foreground_executor,
            text_system,
            #[cfg(target_os = "android")]
            gpu_context: Rc::new(RefCell::new(None)),
            initial_bounds: bounds,
            initial_scale: if density.is_finite() && density > 0.0 {
                density
            } else {
                2.0
            },
            opened_window: RefCell::new(None),
            clipboard: RefCell::new(None),
            pending_clipboard_write: RefCell::new(None),
        }
    }

    pub(crate) fn set_clipboard_from_host(
        &self,
        plain: Option<String>,
        html: Option<String>,
        markdown: Option<String>,
        snapshot: Option<String>,
    ) {
        *self.clipboard.borrow_mut() =
            crate::editor_selection::clipboard_item_from_host(plain, html, markdown, snapshot);
    }

    pub(crate) fn take_pending_clipboard_json(&self) -> Option<String> {
        self.pending_clipboard_write.borrow_mut().take()
    }

    pub(crate) fn dispatcher(&self) -> Arc<AndroidDispatcher> {
        Arc::clone(&self.dispatcher)
    }

    pub(crate) fn opened_window(&self) -> Option<AndroidEditorWindow> {
        self.opened_window.borrow().clone()
    }
}

impl Platform for AndroidEditorPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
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

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        on_finish_launching();
    }

    fn quit(&self) {}
    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<OsString>) {}
    fn activate(&self, _ignoring_other_apps: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::new(AndroidDisplay {
            bounds: self.initial_bounds,
        })]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.displays().into_iter().next()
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
        let scale_factor = self
            .opened_window
            .borrow()
            .as_ref()
            .map_or(self.initial_scale, |window| {
                window.state.borrow().scale_factor
            });
        let window = AndroidEditorWindow::new(
            options.bounds,
            scale_factor,
            #[cfg(target_os = "android")]
            Rc::clone(&self.gpu_context),
        );
        // A shown window draws to the `SurfaceView`; a hidden one (a full-document capture)
        // renders offscreen.
        if options.show {
            *self.opened_window.borrow_mut() = Some(window.clone());
        } else {
            #[cfg(target_os = "android")]
            window.attach_offscreen();
        }
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn open_url(&self, url: &str) {
        crate::editor_selection::enqueue_pending_open_url(url);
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
    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::from("AffineAndroidHost"))
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        Ok(PathBuf::from(name))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}
    fn is_cursor_visible(&self) -> bool {
        false
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.clipboard.borrow().clone()
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        *self.pending_clipboard_write.borrow_mut() = Some(
            crate::editor_selection::serialize_clipboard_item_json(&item),
        );
        *self.clipboard.borrow_mut() = Some(item);
    }

    #[cfg(target_os = "linux")]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "linux")]
    fn write_to_primary(&self, _item: ClipboardItem) {}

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
        Box::new(AndroidKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn android_dispatcher_drains_immediate_and_delayed_tasks_deterministically() {
        let dispatcher = Arc::new(AndroidDispatcher::new());
        let fg_executor = ForegroundExecutor::new(dispatcher.clone());
        let bg_executor = BackgroundExecutor::new(dispatcher.clone());
        let immediate_hits = Arc::new(AtomicUsize::new(0));
        let delayed_hits = Arc::new(AtomicUsize::new(0));

        let imm_clone = Arc::clone(&immediate_hits);
        let imm_task = fg_executor.spawn(async move {
            imm_clone.fetch_add(1, Ordering::SeqCst);
        });
        let del_clone = Arc::clone(&delayed_hits);
        let del_bg = bg_executor.clone();
        let del_task = fg_executor.spawn(async move {
            del_bg.timer(Duration::from_millis(500)).await;
            del_clone.fetch_add(1, Ordering::SeqCst);
        });

        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        dispatcher.set_waker(Some(Arc::new(move || {
            let _ = wake_tx.send(());
        })));
        let pending = dispatcher.drain_ready();
        assert_eq!(immediate_hits.load(Ordering::SeqCst), 1);
        assert_eq!(delayed_hits.load(Ordering::SeqCst), 0);
        assert!(pending.is_some(), "timer must report remaining delay");
        while wake_rx.try_recv().is_ok() {}

        dispatcher.advance_test_clock(Duration::from_millis(501));
        let mut remaining = dispatcher.drain_ready();
        if delayed_hits.load(Ordering::SeqCst) == 0 {
            wake_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("delayed timer must invoke dispatcher waker without sleep polling");
            remaining = dispatcher.drain_ready();
        }
        assert_eq!(delayed_hits.load(Ordering::SeqCst), 1);
        assert!(remaining.is_none());
        drop((imm_task, del_task));
    }

    #[test]
    fn android_open_url_allows_only_http_and_https_and_queues_for_jni() {
        let platform = AndroidEditorPlatform::new(412.0, 915.0, 2.75);
        while take_pending_open_url_global().is_some() {}
        for bad in [
            "javascript:alert(1)",
            "file:///data/local/tmp",
            "intent:#Intent;end",
            "http://example.com/\r\n",
        ] {
            platform.open_url(bad);
        }
        assert_eq!(take_pending_open_url_global(), None);

        platform.open_url("  https://affine.pro/mobile  ");
        assert_eq!(
            take_pending_open_url_global().as_deref(),
            Some("https://affine.pro/mobile")
        );
    }
}
