//! Live pure-Rust BlockSuite editor runtime for the Android thin host.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use playground::{FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundView};
use ui::{
    App, AppContext, Application, ApplicationHandle, Bounds, Edges, Entity, KeyDownEvent,
    Keystroke, Modifiers, PlatformInput, Render, ScrollDelta, ScrollEvent, ScrollSource,
    TouchEvent, TouchId, TouchPhase, Window, WindowBounds, WindowInsets, WindowOptions, point, px,
    size,
};

use crate::{
    LogicalWindowInsets,
    editor_platform::{AndroidDispatcher, AndroidEditorPlatform, AndroidEditorWindow},
    runtime_root::{EditorView, RuntimeRoot, ShellHost},
};

mod ime;
#[cfg(test)]
mod ime_tests;

pub const KEYCODE_DPAD_UP: i32 = 19;
pub const KEYCODE_DPAD_DOWN: i32 = 20;
pub const KEYCODE_DPAD_LEFT: i32 = 21;
pub const KEYCODE_DPAD_RIGHT: i32 = 22;
pub const KEYCODE_TAB: i32 = 61;
pub const KEYCODE_ENTER: i32 = 66;
pub const KEYCODE_DEL: i32 = 67;
pub const KEYCODE_ESCAPE: i32 = 111;
pub const KEYCODE_FORWARD_DEL: i32 = 112;
pub const KEYCODE_NUMPAD_ENTER: i32 = 160;

pub(crate) struct AndroidEditorRuntime {
    pub(crate) app: ApplicationHandle,
    pub(crate) platform: Rc<AndroidEditorPlatform>,
    pub(crate) dispatcher: Arc<AndroidDispatcher>,
    pub(crate) window: AndroidEditorWindow,
    pub(crate) root: RuntimeRoot,
    pub(crate) shell: Option<ShellHost>,
    form_factor: FormFactor,
    /// Preserved selection when `setComposingRegion` marks a span outside the current caret
    /// (matches AOSP `BaseInputConnection.setComposingRegion`, which must not alter selection).
    preserved_selection_during_composing_region: Option<(usize, usize)>,
}

thread_local! {
    static ANDROID_EDITORS: RefCell<BTreeMap<i64, AndroidEditorRuntime>> =
        const { RefCell::new(BTreeMap::new()) };
}

pub(crate) fn attach_editor(handle: i64, runtime: Option<AndroidEditorRuntime>) {
    if let Some(rt) = runtime {
        ANDROID_EDITORS.with(|map| {
            map.borrow_mut().insert(handle, rt);
        });
    }
}

pub(crate) fn detach_editor(handle: i64) {
    ANDROID_EDITORS.with(|map| {
        map.borrow_mut().remove(&handle);
    });
}

pub(crate) fn with_editor_mut<R>(
    handle: i64,
    f: impl FnOnce(&mut AndroidEditorRuntime) -> R,
) -> Option<R> {
    ANDROID_EDITORS.with(|map| map.borrow_mut().get_mut(&handle).map(f))
}

impl AndroidEditorRuntime {
    pub(crate) fn new(
        width_dp: f32,
        height_dp: f32,
        density: f32,
        form_factor: FormFactor,
        load_showcase: bool,
    ) -> Option<Self> {
        let mut options = PlaygroundOptions::for_form_factor(form_factor);
        options.native_selection_ui = true;
        Self::open(
            width_dp,
            height_dp,
            density,
            form_factor,
            None,
            move |window, cx| {
                let entity = cx.new(|cx| PlaygroundView::with_options(options, cx));
                entity.update(cx, |view, cx| {
                    if !load_showcase {
                        view.load_empty_page_document(window, cx);
                    } else if !form_factor.is_touch_form_factor() {
                        view.focus_first_text_block(window, cx);
                    }
                });
                entity
            },
            RuntimeRoot::Editor,
        )
    }

    /// Open the embedded window with the root view that `build` creates.
    pub(crate) fn open<V: Render>(
        width_dp: f32,
        height_dp: f32,
        density: f32,
        form_factor: FormFactor,
        shell: Option<ShellHost>,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
        root: fn(ui::WindowHandle<V>) -> RuntimeRoot,
    ) -> Option<Self> {
        let w = if width_dp.is_finite() && width_dp > 1.0 {
            width_dp
        } else {
            412.0
        };
        let h = if height_dp.is_finite() && height_dp > 1.0 {
            height_dp
        } else {
            915.0
        };
        let d = if density.is_finite() && density > 0.0 {
            density
        } else {
            2.625
        };

        let platform = Rc::new(AndroidEditorPlatform::new(w, h, d));
        let platform_ref = Rc::clone(&platform);
        #[cfg(target_os = "android")]
        let serif_platform = shell
            .as_ref()
            .map(|_| ui::Platform::text_system(platform.as_ref()));
        let root_slot: Rc<RefCell<Option<RuntimeRoot>>> = Rc::new(RefCell::new(None));
        let root_slot_init = Rc::clone(&root_slot);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(w), px(h)));

        let app = Application::with_platform(platform).run_embedded(move |cx| {
            let _ = affine_mobile::register_mobile_fonts(cx);
            let _ = playground::register_bundled_fonts(cx);
            #[cfg(target_os = "android")]
            if let Some(platform_text) = serif_platform {
                affine_mobile::set_page_serif_font_loader(cx, move |text| {
                    crate::editor_platform::serif::load(text, platform_text.as_ref())
                });
            }
            if let Ok(handle) = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                },
                move |window, cx| {
                    window.set_touch_gestures_enabled(true);
                    build(window, cx)
                },
            ) {
                *root_slot_init.borrow_mut() = Some(root(handle));
            }
        });

        let dispatcher = platform_ref.dispatcher();
        let window = platform_ref.opened_window()?;
        let root = root_slot.borrow_mut().take()?;
        let rt = Self {
            app,
            platform: platform_ref,
            dispatcher,
            window,
            root,
            shell,
            form_factor,
            preserved_selection_during_composing_region: None,
        };
        let _ = rt.dispatcher.drain_ready();
        rt.window.request_frame_now();
        rt.window.state.borrow_mut().soft_keyboard_requested = false;
        Some(rt)
    }

    /// The page editor that owns text input right now (see [`RuntimeRoot::editor`]).
    pub(crate) fn view(&self) -> EditorView {
        EditorView(self.root)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn attach_surface(
        &mut self,
        native_window: *mut core::ffi::c_void,
        width_px: u32,
        height_px: u32,
        density: f32,
    ) -> bool {
        let ok = self
            .window
            .attach_native_window(native_window, width_px, height_px);
        self.resize_px(width_px, height_px, density);
        ok
    }

    #[cfg(target_os = "android")]
    pub(crate) fn detach_surface(&mut self) {
        self.window.detach_native_window();
    }

    pub(crate) fn has_gpu_renderer(&self) -> bool {
        self.window.has_gpu_renderer()
    }

    pub(crate) fn drain_tasks(&self) -> Option<Duration> {
        self.dispatcher.drain_ready()
    }

    pub(crate) fn resize_px(&mut self, width_px: u32, height_px: u32, density: f32) {
        let d = if density.is_finite() && density > 0.0 {
            density
        } else {
            1.0
        };
        let w = (width_px as f32 / d).max(1.0);
        let h = (height_px as f32 / d).max(1.0);
        self.window.set_viewport(w, h, d);
        let _ = self.dispatcher.drain_ready();
        self.window.request_frame_now();
    }

    pub(crate) fn set_insets(&mut self, insets: LogicalWindowInsets) {
        let ui_insets = WindowInsets {
            safe_area: Edges {
                top: px(insets.safe_top.max(0.0)),
                right: px(insets.safe_right.max(0.0)),
                bottom: px(insets.safe_bottom.max(0.0)),
                left: px(insets.safe_left.max(0.0)),
            },
            ime: Edges {
                top: px(0.0),
                right: px(0.0),
                bottom: px(insets.ime_bottom.max(0.0)),
                left: px(0.0),
            },
            ..WindowInsets::default()
        };
        self.window.set_insets(ui_insets);
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.window.state.borrow().dirty
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.window.state.borrow_mut().dirty = true;
    }

    pub(crate) fn set_waker(&self, waker: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.dispatcher.set_waker(waker);
    }

    pub(crate) fn has_pending_main_tasks(&self) -> bool {
        self.dispatcher.has_pending_main_tasks()
    }

    pub(crate) fn is_dark_theme(&self) -> bool {
        self.root_theme() == Some(playground::PlaygroundTheme::Dark)
    }

    pub(crate) fn render_frame(&mut self) -> bool {
        let _ = self.dispatcher.drain_ready();
        if !self.is_dirty() {
            return false;
        }
        self.sync_shell_workspace();
        self.window.request_frame_now();
        true
    }

    pub(crate) fn set_form_factor_from_smallest_width_dp(&mut self, smallest_width_dp: i32) {
        let ff = FormFactor::from_android_smallest_width_dp(smallest_width_dp);
        self.set_form_factor(ff);
    }

    pub(crate) fn set_form_factor(&mut self, form_factor: FormFactor) {
        self.form_factor = form_factor;
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, window, cx| {
                view.set_form_factor(form_factor, window, cx);
            });
        });
        self.window.request_frame_now();
    }

    fn read_bool(&self, f: impl FnOnce(&PlaygroundView) -> bool, default: bool) -> bool {
        self.app
            .update(|cx| self.view().read_with(cx, |v, _| f(v)))
            .unwrap_or(default)
    }

    pub(crate) fn wants_software_keyboard(&self) -> bool {
        if self.shell_search_focused() {
            return true;
        }
        self.read_bool(PlaygroundView::wants_software_keyboard, false)
    }

    pub(crate) fn take_software_keyboard_request(&self) -> bool {
        std::mem::take(&mut self.window.state.borrow_mut().soft_keyboard_requested)
    }

    pub(crate) fn wants_code_input(&self) -> bool {
        self.read_bool(PlaygroundView::wants_code_input_mode, false)
    }

    pub(crate) fn edgeless_readonly(&self) -> bool {
        self.read_bool(PlaygroundView::edgeless_readonly, true)
    }

    pub(crate) fn database_readonly(&self) -> bool {
        self.read_bool(PlaygroundView::database_readonly, true)
    }

    pub(crate) fn is_page_readonly(&self) -> bool {
        self.read_bool(PlaygroundView::is_page_readonly, false)
    }

    pub(crate) fn active_doc_id(&self) -> Option<String> {
        self.app.update(|cx| {
            self.view()
                .read_with(cx, |v, _| v.active_doc_id().map(str::to_string))
                .ok()
                .flatten()
        })
    }

    pub(crate) fn active_page_snapshot_json(&self) -> Option<String> {
        self.app.update(|cx| {
            self.view()
                .read_with(cx, |v, _| v.active_page_snapshot_json())
                .ok()
                .flatten()
        })
    }

    pub(crate) fn append_shared_blocks_preserving_selection(
        &mut self,
        items: &[playground::overlays::SharedNoteBlockItem],
        now_ms: u64,
    ) -> Vec<String> {
        let committed = self.app.update(|cx| {
            self.view()
                .update(cx, |v, w, cx| {
                    v.append_shared_blocks_preserving_selection(items, now_ms, w, cx)
                })
                .unwrap_or_default()
        });
        if !committed.is_empty() {
            let _ = self.dispatcher.drain_ready();
            self.window.request_frame_now();
        }
        committed
    }

    pub(crate) fn set_mode(&mut self, mode: PlaygroundMode) {
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |v, w, cx| v.set_mode(mode, w, cx));
        });
        self.window.request_frame_now();
    }

    pub(crate) fn load_showcase_document(&mut self) {
        self.preserved_selection_during_composing_region = None;
        let _ = self.app.update(|cx| {
            let _ = self
                .view()
                .update(cx, |v, w, cx| v.load_showcase_document(w, cx));
        });
        self.window.request_frame_now();
    }

    pub(crate) fn reset_empty_document(&mut self) {
        self.preserved_selection_during_composing_region = None;
        let _ = self.app.update(|cx| {
            let _ = self
                .view()
                .update(cx, |v, w, cx| v.load_empty_page_document(w, cx));
        });
        self.window.request_frame_now();
    }

    #[cfg(test)]
    pub(crate) fn dispatch_touch(&mut self, pointer_id: u64, phase: u8, x_dp: f32, y_dp: f32) {
        self.dispatch_touch_at(pointer_id, phase, x_dp, y_dp, None);
    }

    pub(crate) fn dispatch_touch_at(
        &mut self,
        pointer_id: u64,
        phase: u8,
        x_dp: f32,
        y_dp: f32,
        timestamp_ms: Option<u64>,
    ) {
        self.preserved_selection_during_composing_region = None;
        if phase == 0 {
            self.window.state.borrow_mut().soft_keyboard_requested = false;
        }
        let touch_phase = match phase {
            0 => TouchPhase::Started,
            1 => TouchPhase::Moved,
            2 => TouchPhase::Ended,
            _ => TouchPhase::Cancelled,
        };
        let event = TouchEvent {
            id: TouchId(pointer_id),
            phase: touch_phase,
            position: point(px(x_dp), px(y_dp)),
            predicted_position: None,
            force: None,
            timestamp_ms,
        };
        let _ = self.window.dispatch_input(PlatformInput::Touch(event));
        if !matches!(touch_phase, TouchPhase::Started) {
            self.sync_shell_workspace();
            self.window.request_frame_now();
        }
        if matches!(touch_phase, TouchPhase::Ended) {
            self.request_keyboard_for_search_focus();
        }
    }

    pub(crate) fn dispatch_scroll_wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        let _ = self
            .window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        self.window.request_frame_now();
    }

    /// Platform back action: the page editor closes its own overlay first, then the shell
    /// closes a sheet or steps back through its route history.
    pub(crate) fn handle_back(&mut self) -> bool {
        let handled = self.app.update(|cx| {
            self.view()
                .update(cx, |v, w, cx| v.handle_back(w, cx))
                .unwrap_or(false)
        }) || self.shell_back();
        if handled {
            self.window.request_frame_now();
        }
        handled
    }

    pub(crate) fn dispatch_key_code(
        &mut self,
        key_code: i32,
        shift: bool,
        ctrl: bool,
        alt: bool,
    ) -> bool {
        let key_name = match key_code {
            KEYCODE_DEL => "backspace",
            KEYCODE_FORWARD_DEL => "delete",
            KEYCODE_ENTER | KEYCODE_NUMPAD_ENTER => "enter",
            KEYCODE_DPAD_LEFT => "left",
            KEYCODE_DPAD_RIGHT => "right",
            KEYCODE_DPAD_UP => "up",
            KEYCODE_DPAD_DOWN => "down",
            KEYCODE_ESCAPE => "escape",
            KEYCODE_TAB => "tab",
            _ => return false,
        };
        if key_code != KEYCODE_ESCAPE && self.shell_blocks_text_input() {
            return false;
        }
        if matches!(key_code, KEYCODE_ENTER | KEYCODE_NUMPAD_ENTER)
            && self.composing_range().is_some()
        {
            self.finish_composing_text();
        } else {
            self.preserved_selection_during_composing_region = None;
        }
        let event = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    control: ctrl,
                    alt,
                    shift,
                    platform: false,
                    function: false,
                },
                key: key_name.to_string(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        let _ = self.window.dispatch_input(PlatformInput::KeyDown(event));
        self.window.request_frame_now();
        true
    }

    pub(crate) fn text_input_change_seq(&self) -> u64 {
        self.window.state.borrow().text_input_change_seq
    }

    pub(crate) fn focused_block_hash(&self) -> u64 {
        self.app
            .update(|cx| {
                self.view().read_with(cx, |view, _| {
                    let Some(sel) = view.document_selection() else {
                        return 0;
                    };
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for b in sel.focus.block_id.as_bytes() {
                        h ^= u64::from(*b);
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                    h
                })
            })
            .unwrap_or(0)
    }

    pub(crate) fn ime_target_hash(&self) -> u64 {
        let focus = self
            .window
            .state
            .borrow()
            .input_handler
            .as_ref()
            .and_then(ui::PlatformInputHandler::focus_id);
        let mut hasher = DefaultHasher::new();
        (self.focused_block_hash(), focus).hash(&mut hasher);
        hasher.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_editor_runtime_gboard_composing_region_and_stage_one_readonly() {
        let mut rt =
            AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false).expect("rt");
        assert!(rt.edgeless_readonly());
        assert!(rt.database_readonly());

        // H-A1: Gboard backspace-into-word: " hello" -> setComposingRegion(1, 6) -> setComposingText("hellos")
        let hello: Vec<u16> = " hello".encode_utf16().collect();
        rt.commit_text_utf16(&hello, 1);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), " hello");

        rt.set_composing_region(1, 6);
        assert_eq!(rt.composing_range(), Some((1, 6)));

        let hellos: Vec<u16> = "hellos".encode_utf16().collect();
        rt.set_composing_text_utf16(&hellos, 1);
        assert_eq!(
            String::from_utf16_lossy(&rt.utf16_text()),
            " hellos",
            "Gboard composing region replacement must not duplicate 'hello'"
        );

        // KeyEvent ENTER splits block, KEYCODE_DEL at block start merges back.
        assert!(rt.dispatch_key_code(KEYCODE_ENTER, false, false, false));
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "");
        assert!(rt.dispatch_key_code(KEYCODE_DEL, false, false, false));
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), " hellos");

        // H-A1 surrogate pair alignment: "a😀b" has '😀' at UTF-16 [1..3).
        // Passing an interior surrogate index (1..2) must align to the full scalar range [1..3).
        rt.reset_empty_document();
        let emoji: Vec<u16> = "a😀b".encode_utf16().collect();
        rt.commit_text_utf16(&emoji, 1);
        rt.set_composing_region(1, 2);
        let replacement: Vec<u16> = "🎉".encode_utf16().collect();
        rt.set_composing_text_utf16(&replacement, 1);
        assert_eq!(
            String::from_utf16_lossy(&rt.utf16_text()),
            "a🎉b",
            "surrogate-pair composing region must align cleanly without splitting or duplicating"
        );

        // FormFactor Phone/Tablet read-only vs Desktop unlocked.
        rt.set_form_factor_from_smallest_width_dp(720);
        assert!(rt.edgeless_readonly());
        assert!(rt.database_readonly());
        rt.set_form_factor(FormFactor::Desktop);
        assert!(!rt.edgeless_readonly());
        assert!(!rt.database_readonly());
    }

    #[test]
    fn android_editor_runtime_frame_dirty_lifecycle_and_block_start_delete_surrounding() {
        let mut rt =
            AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false).expect("rt");
        // Initial frame clears dirty to false when idle.
        let _ = rt.render_frame();
        assert!(
            !rt.is_dirty(),
            "idle frame must leave is_dirty() == false for 0-fps idle"
        );
        assert!(
            !rt.render_frame(),
            "second idle render_frame() must skip GPU draw"
        );

        // 1. Delayed timer triggering cx.notify() must mark dirty == true and render on next tick.
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        rt.set_waker(Some(Arc::new(move || {
            let _ = wake_tx.send(());
        })));
        let view = rt.view();
        rt.app.update(|cx| {
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                bg.timer(Duration::from_millis(50)).await;
                let _ = cx.update(|cx| {
                    let _ = view.update(cx, |_, _, cx| cx.notify());
                });
            })
            .detach();
        });
        let _ = rt.drain_tasks();
        assert!(!rt.is_dirty());
        while wake_rx.try_recv().is_ok() {}
        rt.dispatcher.advance_test_clock(Duration::from_millis(60));
        let _ = rt.drain_tasks();
        while !rt.is_dirty() {
            wake_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("timer wakeup");
            let _ = rt.drain_tasks();
        }
        rt.set_waker(None);
        assert!(
            rt.is_dirty(),
            "timer-driven cx.notify() must set is_dirty() == true via frame_waker"
        );
        assert!(rt.render_frame(), "dirty frame must execute render_frame()");
        assert!(
            !rt.is_dirty(),
            "after idle draw, is_dirty() returns to false"
        );

        // 2. Requesting an animation frame *during* render_frame() must keep is_dirty() == true
        // immediately after render_frame() returns (continuous animation liveness).
        rt.set_mode(PlaygroundMode::Edgeless);
        assert!(rt.is_dirty(), "mode switch must mark dirty");
        assert!(
            rt.render_frame(),
            "first animation frame after mode switch must execute"
        );
        assert!(
            rt.is_dirty(),
            "request_animation_frame() called inside render_frame() must preserve is_dirty() == true"
        );
        rt.set_mode(PlaygroundMode::Page);
        let _ = rt.app.update(|cx| {
            let _ = rt
                .view()
                .update(cx, |v, w, cx| v.focus_first_text_block(w, cx));
        });
        let _ = rt.render_frame();

        // 3. Block-start deleteSurroundingText(1, 0) bridges to structural Backspace (merges blocks).
        let first: Vec<u16> = "Alpha".encode_utf16().collect();
        rt.commit_text_utf16(&first, 1);
        assert!(rt.dispatch_key_code(KEYCODE_ENTER, false, false, false));
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "");
        rt.delete_surrounding_text(1, 0);
        assert_eq!(
            String::from_utf16_lossy(&rt.utf16_text()),
            "Alpha",
            "deleteSurroundingText(1, 0) at block start must bridge to structural Backspace"
        );
    }

    #[test]
    fn android_edgeless_body_taps_request_keyboard_when_writable() {
        for (world_x, world_y, text) in [
            (842.0, 65.0, "Spatial Notes"),
            (839.0, 373.0, "Rotated EdgelessText on GPU"),
        ] {
            let mut rt = AndroidEditorRuntime::new(360.0, 640.0, 1.0, FormFactor::Phone, true)
                .expect("runtime");
            rt.set_mode(PlaygroundMode::Edgeless);
            let zoom = 0.53;
            let target_x = 130.0;
            let target_y = 245.0;
            let aim = |rt: &mut AndroidEditorRuntime, writable: bool| {
                rt.app.update(|cx| {
                    rt.view()
                        .update(cx, |v, w, cx| {
                            v.set_edgeless_readonly(!writable, w, cx);
                            let (origin, _) = v.canvas_rect(w);
                            v.set_edgeless_camera(
                                world_x - (target_x - f32::from(origin.x)) / zoom,
                                world_y - (target_y - f32::from(origin.y)) / zoom,
                                zoom,
                                cx,
                            );
                        })
                        .unwrap();
                });
                rt.window.request_frame_now();
            };
            let tap = |rt: &mut AndroidEditorRuntime, id| {
                rt.dispatch_touch(id, 0, target_x, target_y);
                rt.dispatch_touch(id, 2, target_x, target_y);
            };
            aim(&mut rt, false);
            tap(&mut rt, 1);
            assert!(!rt.take_software_keyboard_request() && !rt.wants_software_keyboard());

            rt.dispatcher.advance_test_clock(Duration::from_millis(500));
            aim(&mut rt, true);
            tap(&mut rt, 2);
            tap(&mut rt, 3);
            assert!(
                rt.take_software_keyboard_request() && rt.wants_software_keyboard(),
                "{text}"
            );
            assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), text);

            rt.app.update(|cx| {
                rt.view()
                    .update(cx, |v, _, cx| v.set_software_keyboard_visible(false, cx))
                    .unwrap();
            });
            assert!(!rt.wants_software_keyboard());
            assert!(rt.dispatch_key_code(KEYCODE_DPAD_RIGHT, false, false, false));
            assert!(!rt.take_software_keyboard_request());

            rt.dispatcher.advance_test_clock(Duration::from_millis(500));
            tap(&mut rt, 4);
            assert!(
                rt.take_software_keyboard_request() && rt.wants_software_keyboard(),
                "{text}"
            );
        }
    }

    #[test]
    fn android_touch_cold_start_showcase_checkbox_and_halo_do_not_request_keyboard() {
        let mut rt =
            AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, true).expect("rt");
        let _ = rt.render_frame();
        assert!(
            !rt.wants_software_keyboard() && !rt.take_software_keyboard_request(),
            "cold-start showcase on Android Phone must not pre-arm software keyboard"
        );

        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |v, _, cx| {
                assert!(v.scroll_to_block("showcase-todo-open", cx));
            });
        });
        rt.window.request_frame_now();
        let (inner_x, halo_x, check_y, scroll_before) = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    let layout = v.flow_layout().expect("layout");
                    let b = layout.block("showcase-todo-open").expect("todo-open");
                    let col_x = ((412.0 - b.rect().w) * 0.5).max(0.0);
                    let sy = playground::TOPBAR_HEIGHT + b.y - v.scroll_offset() + 12.0;
                    (col_x + b.x + 12.0, col_x + b.x - 6.0, sy, v.scroll_offset())
                })
            })
            .expect("coords");
        assert!(scroll_before > 50.0);

        rt.dispatch_touch(1, 0, inner_x, check_y);
        rt.dispatch_touch(1, 2, inner_x, check_y);
        assert!(!rt.take_software_keyboard_request() && !rt.wants_software_keyboard());

        rt.dispatch_touch(2, 0, halo_x, check_y);
        rt.dispatch_touch(2, 2, halo_x, check_y);
        assert!(!rt.take_software_keyboard_request() && !rt.wants_software_keyboard());

        let scroll_after = rt
            .app
            .update(|cx| rt.view().read_with(cx, |v, _| v.scroll_offset()))
            .unwrap_or(0.0);
        assert!((scroll_after - scroll_before).abs() < 1.0);
    }

    #[test]
    fn android_replace_text_utf16_preserves_handler_cursor_on_title_crlf_and_body_paragraph() {
        let mut rt =
            AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false).expect("rt");
        let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let crlf = units("\r\n");

        // 1. Focus page title ("ABCD"), replace_text_utf16(2, 2, "\r\n", 1) normalizes CRLF to
        //    a single space, lands at UTF-16 offset 3, and subsequent "X" yields "AB XCD".
        let root_id = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    v.page_snapshot().unwrap().root.as_ref().unwrap().id.clone()
                })
            })
            .expect("root id");
        let focus_title = |rt: &mut AndroidEditorRuntime, text: &str| {
            let view = rt.view();
            let root = root_id.clone();
            rt.app.update(|cx| {
                view.update(cx, |v, w, cx| {
                    v.dispatch_overlay(
                        playground::overlays::OverlayEvent::SetSelection(Some(
                            playground::overlays::ActiveSelection {
                                block_id: root,
                                start_utf16: 0,
                                end_utf16: 0,
                            },
                        )),
                        w,
                        cx,
                    );
                })
                .expect("focus title");
            });
            rt.window.request_frame_now();
            let old_len = rt.utf16_len();
            rt.replace_text_utf16(0, old_len, &units(text), 1);
        };

        focus_title(&mut rt, "ABCD");
        rt.replace_text_utf16(2, 2, &crlf, 1);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "AB CD");
        assert_eq!(rt.selection_range(), (3, 3));
        rt.commit_text_utf16(&units("X"), 1);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "AB XCD");

        // 2. new_cursor_pos > 1 advances relative to actual inserted end (3 + 1 = 4).
        focus_title(&mut rt, "ABCD");
        rt.replace_text_utf16(2, 2, &crlf, 2);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "AB CD");
        assert_eq!(rt.selection_range(), (4, 4));

        // 3. Body paragraph keeps literal "\r\n" and cursor at 4.
        rt.reset_empty_document();
        rt.commit_text_utf16(&units("ABCD"), 1);
        rt.replace_text_utf16(2, 2, &crlf, 1);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "AB\r\nCD");
        assert_eq!(rt.selection_range(), (4, 4));
    }
}
