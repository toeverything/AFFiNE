//! Live pure-Rust BlockSuite GPU editor runtime hosted inside `AffineIosHost`.
//!
//! Owns the embedded GPUI [`ui::ApplicationHandle`], [`IosEditorWindow`], and
//! [`playground::PlaygroundView`] so `UITextInput`, touch gestures, hardware keys,
//! and Metal frame rendering all talk to one authoritative `PlatformInputHandler`
//! and CRDT document (zero host text copy).

use std::{ffi::c_void, rc::Rc};

use playground::{FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundView};
use ui::{
    App, AppContext, Application, ApplicationHandle, Bounds, Edges, Entity, Render,
    TextInputStateChange, Window, WindowBounds, WindowInsets, WindowOptions, point, px, size,
};

use super::{
    AffineWindowInsets, IosHostState,
    editor_platform::{IosEditorPlatform, IosEditorWindow},
    runtime_root::{EditorView, RuntimeRoot, ShellHost},
};

mod input;

pub(crate) struct IosEditorKeyboardLayout;

impl ui::PlatformKeyboardLayout for IosEditorKeyboardLayout {
    fn id(&self) -> &str {
        "ios.editor"
    }

    fn name(&self) -> &str {
        "iOS"
    }
}

#[derive(Debug)]
pub(crate) struct IosEditorDisplay {
    pub(crate) bounds: Bounds<ui::Pixels>,
}

impl ui::PlatformDisplay for IosEditorDisplay {
    fn id(&self) -> ui::DisplayId {
        ui::DisplayId::new(0)
    }

    fn uuid(&self) -> anyhow::Result<uuid::Uuid> {
        Ok(uuid::Uuid::nil())
    }

    fn bounds(&self) -> Bounds<ui::Pixels> {
        self.bounds
    }

    fn refresh_interval(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(1) / 120)
    }
}

/// Live GPU editor runtime embedded in `AffineIosHost`.
pub(crate) struct IosEditorRuntime {
    pub(crate) app: ApplicationHandle,
    pub(crate) platform: Rc<IosEditorPlatform>,
    pub(crate) window: IosEditorWindow,
    pub(crate) root: RuntimeRoot,
    pub(crate) shell: Option<ShellHost>,
    #[cfg(not(target_os = "ios"))]
    pub(crate) dispatcher: std::sync::Arc<super::editor_fallback::SyncHostDispatcher>,
    form_factor: FormFactor,
    frame_count: u64,
    last_frame_timestamp_sec: f64,
    pub(crate) endpoint_tokens: Vec<(u64, playground::SelectionEndpointAnchor)>,
    pub(crate) next_endpoint_token: u64,
}

impl IosEditorRuntime {
    pub(crate) fn new(
        width_pt: f32,
        height_pt: f32,
        scale_factor: f32,
        form_factor: FormFactor,
        load_showcase: bool,
    ) -> Option<Self> {
        let mut options = PlaygroundOptions::for_form_factor(form_factor);
        options.native_selection_ui = true;
        options.native_suppresses_gpu_caret_and_selection = true;
        Self::open(
            width_pt,
            height_pt,
            scale_factor,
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
        width_pt: f32,
        height_pt: f32,
        scale_factor: f32,
        form_factor: FormFactor,
        shell: Option<ShellHost>,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
        root: fn(ui::WindowHandle<V>) -> RuntimeRoot,
    ) -> Option<Self> {
        let w = if width_pt.is_finite() && width_pt > 1.0 {
            width_pt
        } else {
            390.0
        };
        let h = if height_pt.is_finite() && height_pt > 1.0 {
            height_pt
        } else {
            844.0
        };
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            2.0
        };

        let platform = Rc::new(IosEditorPlatform::new(w, h, scale));
        let platform_ref = Rc::clone(&platform);
        let root_slot: Rc<std::cell::RefCell<Option<RuntimeRoot>>> =
            Rc::new(std::cell::RefCell::new(None));
        let root_slot_init = Rc::clone(&root_slot);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(w), px(h)));

        let app = Application::with_platform(platform).run_embedded(move |cx| {
            let _ = affine_mobile::register_mobile_fonts(cx);
            let _ = playground::register_bundled_fonts(cx);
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

        let window = platform_ref.opened_window()?;
        let root = root_slot.borrow_mut().take()?;
        #[cfg(not(target_os = "ios"))]
        let dispatcher = platform_ref.fallback_dispatcher();
        let runtime = Self {
            app,
            platform: platform_ref,
            window,
            root,
            shell,
            #[cfg(not(target_os = "ios"))]
            dispatcher,
            form_factor,
            frame_count: 0,
            last_frame_timestamp_sec: 0.0,
            endpoint_tokens: Vec::with_capacity(256),
            next_endpoint_token: 1,
        };
        // Render initial frame so layout and `PlatformInputHandler` are live immediately.
        runtime.window.request_frame_now();
        runtime.window.state.borrow_mut().soft_keyboard_requested = false;
        Some(runtime)
    }

    /// The page editor that owns text input right now (see [`RuntimeRoot::editor`]).
    pub(crate) fn view(&self) -> EditorView {
        EditorView(self.root)
    }

    pub(crate) fn metal_layer_ptr(&self) -> *mut c_void {
        self.window.metal_layer_ptr()
    }

    pub(crate) fn window_handle(&self) -> IosEditorWindow {
        self.window.clone()
    }

    pub(crate) fn resize(&mut self, width_pt: f32, height_pt: f32, scale_factor: f32) {
        self.window.set_viewport(width_pt, height_pt, scale_factor);
        self.window.request_frame_now();
    }

    pub(crate) fn set_insets(&mut self, insets: AffineWindowInsets) {
        // `KeyboardAvoidanceCoordinator` computes `insets.ime_bottom` relative to
        // `hostView` (which is already framed inside `view.safeAreaInsets`), so
        // `insets.ime_bottom` is already the non-double-counted keyboard overlap
        // above the bottom safe area.
        let ime_above_safe = insets.ime_bottom.max(0.0);
        let ui_insets = WindowInsets {
            safe_area: Edges::default(),
            ime: Edges {
                top: px(0.0),
                right: px(0.0),
                bottom: px(ime_above_safe),
                left: px(0.0),
            },
            ..WindowInsets::default()
        };
        let prev = self.window.state.borrow().insets.clone();
        if prev != ui_insets {
            let was_wants_keyboard = self.wants_software_keyboard();
            self.window.set_insets(ui_insets);
            self.window.request_frame_now();
            // Prevent transient `ime_bottom == 0` samples during `becomeFirstResponder` or
            // keyboard frame transitions from flipping `keyboard_toolbar_dismissed = true`
            // in `PlaygroundView::render`. Explicit toolbar dismiss already cleared
            // `wants_software_keyboard()` before this inset update arrived.
            if ime_above_safe == 0.0 && was_wants_keyboard && !self.wants_software_keyboard() {
                self.restore_software_keyboard();
                self.window.request_frame_now();
            }
        }
    }

    pub(crate) fn request_frame(&mut self) {
        self.window.state.borrow_mut().dirty = true;
    }

    pub(crate) fn set_frame_wake_observer(&mut self, observer: Option<Rc<dyn Fn()>>) {
        self.window.state.borrow_mut().frame_wake_observer = observer;
    }

    pub(crate) fn is_dirty(&self) -> bool {
        #[cfg(not(target_os = "ios"))]
        if self.dispatcher.has_pending_tasks() {
            return true;
        }
        self.window.state.borrow().dirty
    }

    pub(crate) fn next_timer_delay_ms(&self) -> i64 {
        #[cfg(not(target_os = "ios"))]
        {
            self.dispatcher
                .drain_ready()
                .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
                .unwrap_or(-1)
        }
        #[cfg(target_os = "ios")]
        {
            -1
        }
    }

    #[cfg(all(test, not(target_os = "ios")))]
    pub(crate) fn drain_tasks(&self) -> Option<std::time::Duration> {
        self.dispatcher.drain_ready()
    }

    pub(crate) fn is_dark_theme(&self) -> bool {
        self.root_theme() == Some(playground::PlaygroundTheme::Dark)
    }

    pub(crate) fn set_dark_theme(&mut self, dark: bool) {
        if self.set_shell_system_dark(dark) {
            self.request_frame();
            return;
        }
        let target = if dark {
            playground::PlaygroundTheme::Dark
        } else {
            playground::PlaygroundTheme::Light
        };
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, _window, cx| {
                if view.theme() != target {
                    view.set_theme(target, cx);
                }
            });
        });
        self.request_frame();
    }

    pub(crate) fn clear_color_rgba(&self) -> u32 {
        match self.root_theme().map(|theme| theme.palette().background) {
            Some(hsla) => {
                let rgba: ui::Rgba = hsla.into();
                let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
                let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
                let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
                let a = (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u32;
                (r << 24) | (g << 16) | (b << 8) | a
            }
            None => IosHostState::DEFAULT_CLEAR_COLOR_RGBA,
        }
    }

    pub(crate) fn render_frame(&mut self, timestamp_sec: f64) -> u32 {
        #[cfg(not(target_os = "ios"))]
        let _ = self.dispatcher.drain_ready();
        if !self.is_dirty() {
            return 0;
        }
        self.sync_shell_workspace();
        self.window.request_frame_now();
        self.frame_count = self.frame_count.saturating_add(1);
        if timestamp_sec.is_finite() {
            self.last_frame_timestamp_sec = timestamp_sec;
        }
        self.clear_color_rgba()
    }

    pub(crate) fn set_form_factor(&mut self, form_factor: FormFactor) {
        self.form_factor = form_factor;
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, window, cx| {
                view.set_form_factor(form_factor, window, cx);
            });
        });
        self.window.request_frame_now();
        ui::PlatformWindow::text_input_state_changed(
            &self.window,
            TextInputStateChange::SelectionChanged,
        );
    }

    #[cfg(test)]
    pub(crate) fn form_factor(&self) -> FormFactor {
        self.form_factor
    }

    pub(crate) fn edgeless_readonly(&self) -> bool {
        self.app
            .update(|cx| {
                self.view()
                    .read_with(cx, |view, _| view.edgeless_readonly())
            })
            .unwrap_or(true)
    }

    pub(crate) fn database_readonly(&self) -> bool {
        self.app
            .update(|cx| {
                self.view()
                    .read_with(cx, |view, _| view.database_readonly())
            })
            .unwrap_or(true)
    }

    pub(crate) fn set_mode(&mut self, mode: PlaygroundMode) {
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, window, cx| {
                view.set_mode(mode, window, cx);
            });
        });
        self.window.request_frame_now();
        ui::PlatformWindow::text_input_state_changed(
            &self.window,
            TextInputStateChange::SelectionChanged,
        );
    }

    pub(crate) fn reset_empty_document(&mut self) {
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, window, cx| {
                view.load_empty_page_document(window, cx);
            });
        });
        self.window.request_frame_now();
    }

    pub(crate) fn load_showcase_document(&mut self) {
        let _ = self.app.update(|cx| {
            let _ = self.view().update(cx, |view, window, cx| {
                view.load_showcase_document(window, cx);
            });
        });
        self.window.request_frame_now();
    }

    pub(crate) fn set_page_readonly(&mut self, readonly: bool) {
        let _ = self.app.update(|cx| {
            let _ = self
                .view()
                .update(cx, |view, _, cx| view.set_page_readonly(readonly, cx));
        });
        self.window.request_frame_now();
        ui::PlatformWindow::text_input_state_changed(
            &self.window,
            TextInputStateChange::SelectionChanged,
        );
    }

    pub(crate) fn is_surface_readonly(&self) -> bool {
        if self.shell_search_focused() {
            return false;
        }
        self.app
            .update(|cx| {
                self.view().read_with(cx, |view, _| match view.mode() {
                    PlaygroundMode::Page => view.page_readonly(),
                    PlaygroundMode::Edgeless => view.edgeless_readonly(),
                })
            })
            .unwrap_or(true)
    }

    /// Platform back action: the page editor closes its own overlay first, then the shell
    /// closes a sheet or steps back through its route history.
    pub(crate) fn handle_back(&mut self) -> bool {
        let handled = self.app.update(|cx| {
            self.view()
                .update(cx, |v, w, cx| v.handle_back(w, cx))
                .unwrap_or(false)
        });
        if handled {
            self.window.request_frame_now();
        }
        handled || self.shell_back()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_editor_runtime_authoritative_ime_markdown_and_stage_one_readonly() {
        let mut rt =
            IosEditorRuntime::new(390.0, 844.0, 3.0, FormFactor::Phone, false).expect("runtime");
        assert!(rt.edgeless_readonly());
        assert!(rt.database_readonly());
        assert_eq!(rt.form_factor(), FormFactor::Phone);

        // H-S1 + H-S2: typing "# " converts paragraph into heading and clears "# " from focused block text.
        let seq_before = rt.text_input_change_seq();
        let prefix: Vec<u16> = "# Hello".encode_utf16().collect();
        rt.insert_text(&prefix);
        assert!(rt.text_input_change_seq() > seq_before);
        let text = String::from_utf16_lossy(&rt.utf16_text());
        assert!(
            text.contains("Hello"),
            "focused block text should contain Hello, got {text:?}"
        );

        // Block split on newline + block-start deleteBackward merge.
        let nl: Vec<u16> = "\n".encode_utf16().collect();
        rt.insert_text(&nl);
        let after_split = String::from_utf16_lossy(&rt.utf16_text());
        assert_eq!(after_split, "");
        rt.delete_backward();
        let after_merge = String::from_utf16_lossy(&rt.utf16_text());
        assert!(
            after_merge.contains("Hello"),
            "deleteBackward at block start should merge back into previous block, got {after_merge:?}"
        );

        // Tablet stays touch read-only; Desktop unlocks Edgeless authoring.
        rt.set_form_factor(FormFactor::Tablet);
        assert!(rt.edgeless_readonly());
        assert!(rt.database_readonly());
        rt.set_form_factor(FormFactor::Desktop);
        assert!(!rt.edgeless_readonly());
        assert!(!rt.database_readonly());

        // Explicit page_readonly=true blocks Enter, Backspace, and text insertion,
        // and is preserved across set_form_factor transitions.
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, _window, cx| {
                view.set_page_readonly(true, cx);
            });
        });
        rt.set_form_factor(FormFactor::Phone);
        let before_ro = String::from_utf16_lossy(&rt.utf16_text());
        let extra: Vec<u16> = "MUTATED".encode_utf16().collect();
        rt.insert_text(&extra);
        rt.dispatch_key_down("enter", None, false, false, false, false);
        rt.delete_backward();
        let after_ro = String::from_utf16_lossy(&rt.utf16_text());
        assert_eq!(
            after_ro, before_ro,
            "page_readonly=true must suppress text insertion, Enter, and Backspace"
        );
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn ios_editor_runtime_timer_drain_idle_caret_blink_and_toast_dismiss() {
        let mut rt =
            IosEditorRuntime::new(390.0, 844.0, 3.0, FormFactor::Phone, false).expect("runtime");
        // Clear selection so editor is completely idle (no blinking caret).
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, window, cx| {
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(None),
                    window,
                    cx,
                );
            });
        });
        let _ = rt.render_frame(1.0);
        assert!(
            !rt.is_dirty(),
            "idle iOS frame must leave is_dirty == false"
        );
        // Advance 5 seconds while idle: 0 dirty frames.
        rt.dispatcher
            .advance_test_clock(std::time::Duration::from_secs(5));
        let _ = rt.drain_tasks();
        assert!(
            !rt.is_dirty(),
            "5s idle with no focused caret must produce 0 dirty frames"
        );

        // Focus caret: caret blink timer (530ms) must wake and mark dirty when clock advances.
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, window, cx| {
                view.focus_first_text_block(window, cx);
            });
        });
        let _ = rt.render_frame(2.0);
        assert!(!rt.is_dirty());
        let next_ms = rt.next_timer_delay_ms();
        assert!(
            next_ms > 0 && next_ms <= 600,
            "focused caret must schedule blink timer within 600ms, got {next_ms}"
        );
        rt.dispatcher
            .advance_test_clock(std::time::Duration::from_millis(550));
        let _ = rt.drain_tasks();
        assert!(
            rt.is_dirty(),
            "advancing clock past caret blink interval must mark frame dirty"
        );
        assert_ne!(rt.render_frame(2.55), 0);
        assert!(!rt.is_dirty());

        // Mobile read-only database toast must auto-dismiss after 2500ms and mark dirty.
        rt.load_showcase_document();
        let _ = rt.render_frame(3.0);
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, window, cx| {
                view.dispatch_overlay(
                    playground::overlays::OverlayEvent::SetSelection(None),
                    window,
                    cx,
                );
                let _ =
                    view.click_database_point("showcase-database", 10.0, 10.0, Some(window), cx);
                // Explicitly open a record sheet / readonly tap to guarantee toast is shown.
                view.open_database_record_sheet("showcase-database", "showcase-db-row-1", cx);
            });
        });
        let _ = rt.render_frame(3.1);
        // Trigger a read-only database cell click to raise the auto-dismissing toast.
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, window, cx| {
                view.close_database_record_sheet(cx);
                let hits = view.database_hits("showcase-database").to_vec();
                if let Some(hit) = hits.iter().find(|h| {
                    matches!(
                        h.kind,
                        playground::database::DatabaseHitKind::OpenRecord { .. }
                            | playground::database::DatabaseHitKind::CellReadOnly
                    )
                }) {
                    let _ = view.click_database_point(
                        "showcase-database",
                        hit.rect.x + 2.0,
                        hit.rect.y + 2.0,
                        Some(window),
                        cx,
                    );
                }
            });
        });
        let _ = rt.render_frame(3.2);
        let has_toast_before = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |view, _| {
                    view.overlays().context_toast_message().is_some()
                })
            })
            .unwrap_or(false);
        assert!(has_toast_before, "readonly database tap must show toast");
        rt.dispatcher
            .advance_test_clock(std::time::Duration::from_millis(2500));
        let _ = rt.drain_tasks();
        assert!(
            rt.is_dirty(),
            "toast auto-dismiss timer must mark frame dirty via frame_waker"
        );
        let has_toast_after = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |view, _| {
                    view.overlays().context_toast_message().is_some()
                })
            })
            .unwrap_or(true);
        assert!(!has_toast_after, "toast must auto-dismiss after 2500ms");
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn touch_cold_start_showcase_does_not_request_keyboard_on_control_tap_and_supports_tail_undo() {
        let mut rt =
            IosEditorRuntime::new(390.0, 844.0, 3.0, FormFactor::Phone, true).expect("runtime");
        let _ = rt.render_frame(1.0);
        assert!(
            !rt.wants_software_keyboard() && !rt.take_software_keyboard_request(),
            "cold-start showcase on Phone must not pre-arm software keyboard"
        );

        // Scroll to showcase To-Do item and tap both its inner 24x24 checkbox AND outer 44x44
        // touch halo: toggles checked state, keeps scroll steady, and never requests keyboard.
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |v, _, cx| {
                assert!(v.scroll_to_block("showcase-todo-open", cx));
            });
        });
        let _ = rt.render_frame(1.1);
        let (inner_x, halo_x, check_y, scroll_before) = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    let layout = v.flow_layout().expect("layout");
                    let b = layout.block("showcase-todo-open").expect("todo-open");
                    let col_x = ((390.0 - b.rect().w) * 0.5).max(0.0);
                    let sy = playground::TOPBAR_HEIGHT + b.y - v.scroll_offset() + 12.0;
                    (col_x + b.x + 12.0, col_x + b.x - 6.0, sy, v.scroll_offset())
                })
            })
            .expect("coords");
        assert!(scroll_before > 50.0);
        let checked_0 = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    format!(
                        "{:?}",
                        v.page_snapshot()
                            .and_then(|s| s.block("showcase-todo-open"))
                    )
                })
            })
            .unwrap_or_default();
        rt.dispatch_touch(2, 0, inner_x, check_y);
        rt.dispatch_touch(2, 2, inner_x, check_y);
        let _ = rt.render_frame(1.2);
        assert!(
            !rt.take_software_keyboard_request() && !rt.wants_software_keyboard(),
            "checkbox inner tap after cold start must not request software keyboard"
        );
        let checked_1 = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    format!(
                        "{:?}",
                        v.page_snapshot()
                            .and_then(|s| s.block("showcase-todo-open"))
                    )
                })
            })
            .unwrap_or_default();
        assert_ne!(checked_1, checked_0, "inner checkbox tap must toggle todo");
        rt.dispatch_touch(3, 0, halo_x, check_y);
        rt.dispatch_touch(3, 2, halo_x, check_y);
        let _ = rt.render_frame(1.3);
        assert!(
            !rt.take_software_keyboard_request() && !rt.wants_software_keyboard(),
            "checkbox 44x44 halo tap after cold start must not request software keyboard"
        );
        let checked_2 = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    format!(
                        "{:?}",
                        v.page_snapshot()
                            .and_then(|s| s.block("showcase-todo-open"))
                    )
                })
            })
            .unwrap_or_default();
        assert_eq!(
            checked_2, checked_0,
            "halo checkbox tap must toggle todo back"
        );
        let scroll_after = rt
            .app
            .update(|cx| rt.view().read_with(cx, |v, _| v.scroll_offset()))
            .unwrap_or(0.0);
        assert!((scroll_after - scroll_before).abs() < 1.0);

        // Scroll to bottom, tap empty canvas space below last block -> requests keyboard;
        // Undo + typing writes into a visible editable block (never Surface EdgelessText).
        for step in 0..16_u64 {
            let tid = 10 + step;
            rt.dispatch_touch(tid, 0, 195.0, 720.0);
            for y in [560.0_f32, 400.0, 240.0, 120.0] {
                rt.dispatch_touch(tid, 1, 195.0, y);
            }
            rt.dispatch_touch(tid, 2, 195.0, 120.0);
            let _ = rt.render_frame(2.0 + step as f64 * 0.05);
        }
        let _ = rt.take_software_keyboard_request();
        rt.dispatch_touch(99, 0, 195.0, 828.0);
        rt.dispatch_touch(99, 2, 195.0, 828.0);
        let _ = rt.render_frame(3.0);
        assert!(
            rt.take_software_keyboard_request() && rt.wants_software_keyboard(),
            "tapping empty tail below page must edge-request software keyboard"
        );
        rt.dispatch_key_down("z", Some("z"), false, true, false, false);
        let _ = rt.render_frame(3.1);
        assert!(
            !rt.wants_software_keyboard(),
            "undoing empty-tail append from cold-start (no prior caret) must clear keyboard state"
        );
        let zy: Vec<u16> = "ZY".encode_utf16().collect();
        rt.insert_text(&zy);
        assert!(rt.utf16_text().is_empty());
        let et_debug = rt
            .app
            .update(|cx| {
                rt.view().read_with(cx, |v, _| {
                    assert!(v.document_selection().is_none());
                    format!(
                        "{:?}",
                        v.page_snapshot()
                            .and_then(|s| s.block("showcase-edgeless-text-p"))
                    )
                })
            })
            .unwrap_or_default();
        assert!(
            !et_debug.contains("ZY"),
            "typing after cold-start tail undo must never mutate hidden EdgelessText, got {et_debug}"
        );

        // Tap tail again and type into the newly appended visible Page paragraph.
        rt.dispatch_touch(100, 0, 195.0, 828.0);
        rt.dispatch_touch(100, 2, 195.0, 828.0);
        let _ = rt.render_frame(3.2);
        assert!(rt.take_software_keyboard_request() && rt.wants_software_keyboard());
        rt.insert_text(&zy);
        let focused_text = String::from_utf16_lossy(&rt.utf16_text());
        assert_eq!(focused_text, "ZY");
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn ios_editor_runtime_transient_zero_insets_restores_toolbar_and_scene() {
        let mut rt =
            IosEditorRuntime::new(390.0, 844.0, 3.0, FormFactor::Phone, false).expect("runtime");
        let _ = rt.render_frame(1.0);
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |view, window, cx| {
                view.focus_first_text_block(window, cx);
            });
        });
        let _ = rt.render_frame(1.1);

        let toolbar_visible = |rt: &mut IosEditorRuntime| -> bool {
            rt.app
                .update(|cx| rt.view().read_with(cx, |v, _| v.keyboard_toolbar_visible()))
                .unwrap_or(false)
        };
        let has_docked_toolbar_quad = |rt: &mut IosEditorRuntime| -> bool {
            rt.app.update(|cx| {
                cx.update_window(rt.root.window(), |_, window, _| {
                    window.rendered_scene().quads.iter().any(|q| {
                        let y = q.bounds.origin.y.as_f32();
                        let h = q.bounds.size.height.as_f32();
                        let w = q.bounds.size.width.as_f32();
                        y >= (844.0 - 64.0) * 3.0 && h <= 56.0 * 3.0 && w >= 200.0 * 3.0
                    })
                })
                .unwrap_or(false)
            })
        };

        assert!(rt.wants_software_keyboard());
        assert!(toolbar_visible(&mut rt));
        assert!(has_docked_toolbar_quad(&mut rt));

        // Keyboard rises to 300pt.
        rt.set_insets(AffineWindowInsets {
            safe_top: 59.0,
            safe_right: 0.0,
            safe_bottom: 34.0,
            safe_left: 0.0,
            ime_bottom: 300.0,
        });
        assert!(rt.wants_software_keyboard());
        assert!(toolbar_visible(&mut rt));
        assert!(!rt.is_dirty());

        // Transient 300 -> 0 while editor still wants keyboard: must restore toolbar
        // visibility and rendered frame immediately before returning.
        rt.set_insets(AffineWindowInsets {
            safe_top: 59.0,
            safe_right: 0.0,
            safe_bottom: 34.0,
            safe_left: 0.0,
            ime_bottom: 0.0,
        });
        assert!(rt.wants_software_keyboard());
        assert!(
            toolbar_visible(&mut rt),
            "transient ime_bottom -> 0 must keep keyboard_toolbar_visible() true"
        );
        assert!(
            has_docked_toolbar_quad(&mut rt),
            "rendered scene must contain the docked keyboard toolbar immediately after set_insets"
        );
        assert!(!rt.is_dirty());

        // Pure safe_top change while ime_bottom stays 0.0 must render at most one frame
        // and keep keyboard toolbar state untouched.
        let frame_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let orig_cb = rt
            .window
            .state
            .borrow_mut()
            .request_frame
            .take()
            .expect("request_frame callback");
        let counter = std::rc::Rc::clone(&frame_count);
        let wrapped: Box<dyn FnMut(ui::RequestFrameOptions)> = Box::new({
            let mut cb = orig_cb;
            move |opts| {
                counter.set(counter.get() + 1);
                cb(opts);
            }
        });
        rt.window.state.borrow_mut().request_frame = Some(wrapped);
        rt.set_insets(AffineWindowInsets {
            safe_top: 47.0,
            safe_right: 0.0,
            safe_bottom: 34.0,
            safe_left: 0.0,
            ime_bottom: 0.0,
        });
        assert!(
            frame_count.get() <= 1,
            "pure safe_top change at ime_bottom == 0 must render at most one frame"
        );
        assert!(rt.wants_software_keyboard());
        assert!(toolbar_visible(&mut rt));
        assert!(has_docked_toolbar_quad(&mut rt));
        assert!(!rt.is_dirty());

        // Explicit toolbar dismiss before 300 -> 0 must stay dismissed, and
        // restore_software_keyboard() must wake and redraw once on demand.
        rt.set_insets(AffineWindowInsets {
            safe_top: 59.0,
            safe_right: 0.0,
            safe_bottom: 34.0,
            safe_left: 0.0,
            ime_bottom: 300.0,
        });
        let _ = rt.app.update(|cx| {
            let _ = rt.view().update(cx, |v, _, cx| {
                v.set_software_keyboard_visible(false, cx);
            });
        });
        assert!(!rt.wants_software_keyboard());
        assert!(!toolbar_visible(&mut rt));
        rt.set_insets(AffineWindowInsets {
            safe_top: 59.0,
            safe_right: 0.0,
            safe_bottom: 34.0,
            safe_left: 0.0,
            ime_bottom: 0.0,
        });
        assert!(!rt.wants_software_keyboard());
        assert!(!toolbar_visible(&mut rt));
        assert!(!has_docked_toolbar_quad(&mut rt));

        let woke = std::rc::Rc::new(std::cell::Cell::new(false));
        let woke_obs = std::rc::Rc::clone(&woke);
        rt.set_frame_wake_observer(Some(std::rc::Rc::new(move || {
            woke_obs.set(true);
        })));
        rt.restore_software_keyboard();
        assert!(rt.wants_software_keyboard());
        assert!(
            woke.get(),
            "restore_software_keyboard must wake frame observer"
        );
        assert!(
            rt.is_dirty(),
            "restore_software_keyboard must mark frame dirty"
        );
        assert_ne!(rt.render_frame(2.1), 0);
        assert!(toolbar_visible(&mut rt));
        assert!(has_docked_toolbar_quad(&mut rt));
        assert!(!rt.is_dirty());
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn ios_editor_runtime_coalesced_move_samples_do_not_amplify_frame_requests() {
        let mut rt =
            IosEditorRuntime::new(390.0, 844.0, 3.0, FormFactor::Phone, false).expect("runtime");
        let _ = rt.render_frame(0.1);
        let frame_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let counter = std::rc::Rc::clone(&frame_count);
        let orig_cb = rt
            .window
            .state
            .borrow_mut()
            .request_frame
            .take()
            .expect("request_frame callback");
        let wrapped: Box<dyn FnMut(ui::RequestFrameOptions)> = Box::new({
            let mut cb = orig_cb;
            move |opts| {
                counter.set(counter.get() + 1);
                cb(opts);
            }
        });
        rt.window.state.borrow_mut().request_frame = Some(wrapped);

        rt.dispatch_touch_at(1, 0, 120.0, 300.0, Some(100));
        frame_count.set(0);

        // A 4-sample coalesced Moved batch must request exactly one frame at the tail.
        rt.dispatch_touch_moved_batch(
            1,
            &[120.0, 120.0, 120.0, 120.0],
            &[290.0, 275.0, 255.0, 230.0],
            &[104, 108, 112, 116],
        );
        assert_eq!(
            frame_count.get(),
            1,
            "4-sample coalesced Moved batch must trigger exactly one request_frame_now"
        );
        rt.dispatch_touch_at(1, 2, 120.0, 230.0, Some(120));
    }
}
