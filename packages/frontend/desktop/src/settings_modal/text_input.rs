//! Single-line IME-aware text input control for settings forms.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use ui::{
    App, Bounds, ClipboardItem, Context, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Render, Styled, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px,
};
use ui_kit::inline_input::Utf16ImeBuffer;

use super::controls::{FocusStop, FocusStops, push_focus_stop};
use crate::{
    DesktopFlexExt, DesktopPalette,
    widgets::{
        LinePaint, input_canvas, single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost},
    },
};

pub(crate) type InputCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub(crate) type CancelCallback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Default)]
pub(crate) struct SettingsTabInputs(Rc<RefCell<Vec<TabInput>>>);

struct TabInput {
    input: WeakEntity<SettingsTextInput>,
    /// Value supplied by the page. A search field only reports composition.
    saved: Option<String>,
}

impl SettingsTabInputs {
    pub(super) fn track(&self, input: &Entity<SettingsTextInput>, saved: Option<&str>) {
        self.0.borrow_mut().push(TabInput {
            input: input.downgrade(),
            saved: saved.map(str::to_owned),
        });
    }

    pub(crate) fn protects_tab_change(&self, app: &App) -> bool {
        self.0.borrow().iter().any(|entry| {
            entry.input.upgrade().is_some_and(|input| {
                let input = input.read(app);
                input.core.composing()
                    || entry.saved.as_deref().is_some_and(|saved| {
                        let text = input.text();
                        if saved.is_empty() {
                            !text.is_empty()
                        } else {
                            text.trim() != saved.trim()
                        }
                    })
            })
        })
    }
}

pub(crate) struct SettingsTextInput {
    id: ElementId,
    snapshot: ui::SnapshotId,
    core: SingleLineCore,
    source: String,
    focus: FocusHandle,
    placeholder: &'static str,
    palette: DesktopPalette,
    stop_bounds: Rc<Cell<Bounds<Pixels>>>,
    disabled: bool,
    search: bool,
    on_change: Option<InputCallback>,
    on_submit: Option<InputCallback>,
    on_cancel: Option<CancelCallback>,
}

impl SettingsTextInput {
    pub(super) fn new(
        id: ElementId,
        snapshot: ui::SnapshotId,
        text: String,
        placeholder: &'static str,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> Self {
        Self {
            id,
            snapshot,
            core: SingleLineCore::new(text.clone()),
            source: text,
            focus: cx.focus_handle(),
            placeholder,
            palette,
            stop_bounds: Rc::new(Cell::new(Bounds::default())),
            disabled: false,
            search: false,
            on_change: None,
            on_submit: None,
            on_cancel: None,
        }
    }

    pub(super) fn set_search_style(&mut self) {
        self.search = true;
    }

    pub(super) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(super) fn sync(
        &mut self,
        text: &str,
        disabled: bool,
        palette: DesktopPalette,
        on_change: Option<InputCallback>,
        on_submit: Option<InputCallback>,
        on_cancel: Option<CancelCallback>,
        window: &Window,
    ) {
        self.disabled = disabled;
        self.palette = palette;
        self.on_change = on_change;
        self.on_submit = on_submit;
        self.on_cancel = on_cancel;
        if self.core.buffer.text().trim() == text {
            self.source = text.to_owned();
        } else if !self.focus.is_focused(window) && self.source != text {
            self.source = text.to_owned();
            self.reset_buffer();
        }
    }

    pub(super) fn commit_source(&mut self, text: &str, cx: &mut Context<Self>) {
        self.source = text.to_owned();
        cx.notify();
    }

    pub(super) fn limit_utf16(&mut self, limit: usize) {
        self.core.buffer.max_utf16_len = Some(limit);
    }

    fn reset_buffer(&mut self) {
        let (limit, multiline) = (self.core.buffer.max_utf16_len, self.core.buffer.multiline);
        self.core.buffer = Utf16ImeBuffer::new(self.source.clone(), multiline);
        self.core.buffer.max_utf16_len = limit;
        self.core.caret_affinity = ui::CaretAffinity::Downstream;
    }

    pub(crate) fn text(&self) -> &str {
        self.core.buffer.text()
    }

    /// Mask the input as a password field.
    pub(crate) fn set_secret(&mut self, secret: bool) {
        self.core.secret = secret;
        self.core.hide_glyphs = secret;
    }

    /// Keep the line breaks of pasted text, as a PEM key needs. The input still shows one line,
    /// and `Enter` still submits.
    pub(crate) fn set_multiline(&mut self, multiline: bool) {
        self.core.buffer.multiline = multiline;
    }

    pub(super) fn register_stop(&self, stops: &mut FocusStops) -> Option<FocusStop> {
        (!self.disabled)
            .then(|| push_focus_stop(self.focus.clone(), self.stop_bounds.clone(), stops))
    }

    fn notify_changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn emit_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_change {
            let value = self.core.buffer.text().to_owned();
            cb(value, window, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        if self.core.composing() {
            match key {
                "escape" => {
                    self.core.buffer.cancel_preedit();
                    self.notify_changed(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
                "enter" => cx.stop_propagation(),
                _ => {}
            }
            return;
        }

        match key {
            "up" | "down" if self.search && !stroke.modifiers.modified() => return,
            "escape" => {
                if let Some(cancel) = &self.on_cancel {
                    cancel(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                } else if self.core.buffer.text() != self.source {
                    self.reset_buffer();
                    self.emit_change(window, cx);
                    self.notify_changed(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
                return;
            }
            "enter" if !stroke.modifiers.modified() => {
                if let Some(submit) = &self.on_submit {
                    let value = self.core.buffer.text().to_owned();
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        self.source = trimmed.to_owned();
                    }
                    submit(value, window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            "c" | "x" if command && self.core.secret => {}
            "c" | "x" if command => {
                let selection = self.core.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.core.buffer.replace(None, "");
                        self.core.caret_affinity = ui::CaretAffinity::Downstream;
                        self.emit_change(window, cx);
                    }
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                self.core.buffer.replace(None, &text);
                self.core.caret_affinity = ui::CaretAffinity::Downstream;
                self.emit_change(window, cx);
            }
            _ if self
                .core
                .buffer
                .key_with_word(
                    key,
                    stroke.modifiers.shift,
                    command,
                    stroke.modifiers.alt
                        || (stroke.modifiers.control && !stroke.modifiers.platform),
                )
                .is_some() =>
            {
                self.core.caret_affinity = ui::CaretAffinity::Downstream;
                self.emit_change(window, cx);
            }
            _ if command => {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        self.notify_changed(window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }
}

impl Render for SettingsTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = !self.disabled && self.focus.is_focused(window);
        let palette = self.palette;
        let disabled = self.disabled;
        let paint = LinePaint {
            selection_inset: px(5.0),
            caret_inset: px(6.0),
            caret_width: px(1.5),
            mark_inset: px(4.0),
            centered: true,
            solid_selection: false,
            ..palette.into()
        };
        // `ui::SnapshotId` is `Copy` in plain lib builds, but `!Copy` when `dev-dependencies` enables `ui/harness`.
        #[allow(clippy::clone_on_copy)]
        let snapshot = self.snapshot.clone();
        let mut root = div()
            .id(self.id.clone())
            .snapshot(snapshot, Some(ui::snap_id!("{}", super::MODAL_ID)))
            .snapshot_focused(focused)
            .relative()
            .h(px(32.0))
            .when(self.search, |field| field.min_w_0().flex_1())
            .when(!self.search, |field| {
                field
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(if focused {
                        palette.accent
                    } else {
                        palette.border
                    })
            })
            .flex()
            .items_center()
            .child(
                input_canvas(
                    cx.entity(),
                    self.focus.clone(),
                    self.line_style(),
                    paint,
                    false,
                    false,
                )
                .w_full()
                .h_full(),
            );
        if disabled {
            root = root.opacity(0.6).cursor(ui::CursorStyle::Arrow);
        } else {
            root = root
                .track_focus(&self.focus)
                .cursor(ui::CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        if let Some(bounds) = this.core.bounds {
                            let line = this.core.shape(this.line_style(), bounds, window);
                            let (index, affinity) = line.index_and_affinity_at_x(event.position.x);
                            this.core.buffer.move_caret(index, event.modifiers.shift);
                            this.core.caret_affinity = affinity;
                            this.notify_changed(window, cx);
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(Self::key_down));
        }
        root
    }
}

impl SingleLineHost for SettingsTextInput {
    const REPLACE_EMPTY_PREEDIT: bool = true;

    fn input(&self) -> &SingleLineCore {
        &self.core
    }

    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.core
    }

    fn line_style(&self) -> LineStyle {
        LineStyle {
            placeholder: self.placeholder,
            text: if self.disabled {
                self.palette.text_secondary
            } else {
                self.palette.text_primary
            },
            muted: self.palette.text_muted,
            ..LineStyle::new(px(13.0))
        }
    }

    fn set_input_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.core.bounds = Some(bounds);
        self.stop_bounds.set(bounds);
    }

    fn ime_active(&self) -> bool {
        !self.disabled
    }

    fn ime_cancel_preedit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.core.buffer.cancel_preedit();
        self.notify_changed(window, cx);
    }

    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(&mut self.core);
        self.emit_change(window, cx);
        self.notify_changed(window, cx);
    }
}

single_line_ime!(SettingsTextInput);

pub(crate) fn keyed_input(
    key: impl Into<ElementId>,
    snapshot: ui::SnapshotId,
    initial_text: &str,
    placeholder: &'static str,
    disabled: bool,
    palette: DesktopPalette,
    on_change: Option<InputCallback>,
    on_submit: Option<InputCallback>,
    on_cancel: Option<CancelCallback>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Entity<SettingsTextInput> {
    let key = key.into();
    let state_key = ("desktop.settings.text_input.state", ui::hash(&key));
    let entity = window.use_keyed_state(state_key, app, |_, cx| {
        SettingsTextInput::new(
            key,
            snapshot,
            initial_text.to_owned(),
            placeholder,
            palette,
            cx,
        )
    });
    let saved = on_submit.is_some().then_some(initial_text);
    entity.update(app, |input, _| {
        input.sync(
            initial_text,
            disabled,
            palette,
            on_change,
            on_submit,
            on_cancel,
            window,
        );
        input.register_stop(stops);
    });
    stops.track_input(&entity, saved);
    entity
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, Bounds, EntityInputHandler, HeadlessPlatform, Keystroke,
        WindowBounds, WindowOptions, point, size,
    };
    use ui_kit::inline_input::utf16_len;

    use super::*;
    use crate::settings_modal::controls::{ScrollRegion, scroll_area};

    #[test]
    fn a_secret_input_masks_painting_and_input_method_and_copies_nothing() {
        let platform = HeadlessPlatform::new(400, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("desktop fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(400.0), px(120.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            cx.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let palette = crate::palette_for(ui_tokens::ThemeMode::Light);
                    let mut input = SettingsTextInput::new(
                        "secret".into(),
                        ui::snap_id!("secret"),
                        String::new(),
                        "",
                        palette,
                        cx,
                    );
                    input.set_secret(true);
                    input
                })
            })
            .expect("window")
        });
        let password = "pä s😀";
        let units = utf16_len(password);
        app.update(|cx| {
            handle
                .update(cx, |input, window, cx| {
                    window.focus(&input.focus, cx);
                    input.replace_text_in_range(None, password, window, cx);
                    let mut adjusted = None;
                    let ime = input.text_for_range(0..units, &mut adjusted, window, cx);
                    assert_eq!(ime, Some("•".repeat(units)));
                    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(300.0), px(32.0)));
                    assert_eq!(
                        input
                            .core
                            .shape(input.line_style(), bounds, window)
                            .shaped_text(),
                        "•".repeat(units)
                    );
                    assert_eq!(input.text(), password);
                })
                .expect("input");
        });
        // The Edit menu sends the same keystrokes, so these are every way to copy or cut.
        for key in ["ctrl-a", "ctrl-c", "ctrl-x", "cmd-a", "cmd-c", "cmd-x"] {
            app.update(|cx| {
                ui::AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)
                    })
                    .unwrap()
            });
        }
        app.update(|cx| {
            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), None);
            let text = handle
                .update(cx, |input, _, _| input.text().to_owned())
                .unwrap();
            assert_eq!(text, password);
        });
    }

    #[test]
    fn disabled_unmark_clears_preedit_without_emitting_on_change() {
        use std::cell::Cell;

        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let palette = crate::palette_for(ui_tokens::ThemeMode::Light);
        let changes = Rc::new(Cell::new(0usize));
        let changes_cb = changes.clone();
        let on_change: InputCallback = Rc::new(move |_, _, _| {
            changes_cb.set(changes_cb.get() + 1);
        });

        let handle = app
            .update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        SettingsTextInput::new(
                            "settings-ime".into(),
                            ui::snap_id!("settings-ime"),
                            "hello".into(),
                            "",
                            palette,
                            cx,
                        )
                    })
                })
            })
            .expect("window");

        app.update(|cx| {
            handle
                .update(cx, |input, window, cx| {
                    input.sync(
                        "hello",
                        false,
                        palette,
                        Some(on_change.clone()),
                        None,
                        None,
                        window,
                    );
                    input.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                    assert!(input.core.composing());
                    assert_eq!(input.marked_text_range(window, cx), Some(5..7));
                    let changes_before_disable = changes.get();

                    input.sync(
                        "hello",
                        true,
                        palette,
                        Some(on_change.clone()),
                        None,
                        None,
                        window,
                    );
                    input.unmark_text(window, cx);
                    assert_eq!(input.text(), "hello");
                    assert!(!input.core.composing());
                    assert_eq!(input.marked_text_range(window, cx), None);
                    assert_eq!(changes.get(), changes_before_disable);
                })
                .expect("input");
        });
    }

    #[test]
    fn tab_and_shift_tab_reveal_offscreen_inputs_after_first_frame() {
        struct ScrollHost {
            top: Entity<SettingsTextInput>,
            bottom: Entity<SettingsTextInput>,
            stops: Rc<RefCell<FocusStops>>,
            region: Rc<RefCell<Option<ScrollRegion>>>,
        }

        impl Render for ScrollHost {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let region = ScrollRegion::use_state("test.settings.input.scroll", window, cx);
                *self.region.borrow_mut() = Some(region.clone());
                let mut stops = FocusStops::default();
                stops.set_scroll(Some(region.clone()));
                self.top.read(cx).register_stop(&mut stops);
                self.bottom.read(cx).register_stop(&mut stops);
                *self.stops.borrow_mut() = stops;
                div().w(px(320.0)).h(px(100.0)).child(
                    scroll_area(
                        "test-settings-scroll",
                        &region,
                        div()
                            .flex()
                            .flex_col()
                            .child(self.top.clone())
                            .child(div().h(px(240.0)))
                            .child(self.bottom.clone()),
                    )
                    .h(px(100.0)),
                )
            }
        }

        let platform = HeadlessPlatform::new(360, 140, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let palette = crate::palette_for(ui_tokens::ThemeMode::Light);
        let stops = Rc::new(RefCell::new(FocusStops::default()));
        let region = Rc::new(RefCell::new(None::<ScrollRegion>));
        let handle = app
            .update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    let top = cx.new(|cx| {
                        SettingsTextInput::new(
                            "top-input".into(),
                            ui::snap_id!("top-input"),
                            String::new(),
                            "Top",
                            palette,
                            cx,
                        )
                    });
                    let bottom = cx.new(|cx| {
                        SettingsTextInput::new(
                            "bottom-input".into(),
                            ui::snap_id!("bottom-input"),
                            String::new(),
                            "Bottom",
                            palette,
                            cx,
                        )
                    });
                    let stops = stops.clone();
                    let region = region.clone();
                    cx.new(|_| ScrollHost {
                        top,
                        bottom,
                        stops,
                        region,
                    })
                })
            })
            .expect("window");

        let window = platform.windows().pop().expect("headless window");
        window.request_frame();
        platform.run_until_parked();

        // First Tab focuses top (visible); second Tab focuses bottom (initially off-screen) and scrolls down.
        app.update(|cx| {
            handle
                .update(cx, |host, window, cx| {
                    let scroll = region.borrow().clone().expect("scroll region");
                    assert_eq!(scroll.offset(), 0.0);
                    assert!(stops.borrow().step(false, window, cx));
                    assert!(host.top.read(cx).focus_handle().is_focused(window));
                    assert!(stops.borrow().step(false, window, cx));
                    assert!(host.bottom.read(cx).focus_handle().is_focused(window));
                    assert!(
                        scroll.offset() > 0.0,
                        "stepping forward to off-screen input should scroll it into view"
                    );
                })
                .expect("step forward");
        });

        window.request_frame();
        platform.run_until_parked();

        // Shift+Tab steps back to top (now off-screen above) and scrolls back up.
        app.update(|cx| {
            handle
                .update(cx, |host, window, cx| {
                    let scroll = region.borrow().clone().expect("scroll region");
                    assert!(stops.borrow().step(true, window, cx));
                    assert!(host.top.read(cx).focus_handle().is_focused(window));
                    assert_eq!(
                        scroll.offset(),
                        0.0,
                        "stepping backward to top input should scroll back to top"
                    );
                })
                .expect("step backward");
        });
    }

    #[test]
    fn settings_text_input_click_preserves_rtl_mixed_bidi_caret_affinity() {
        let platform = HeadlessPlatform::new(320, 80, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app
            .update(|cx| {
                crate::register_desktop_fonts(cx).expect("fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(320.0), px(80.0)),
                        ))),
                        ..Default::default()
                    },
                    |window, cx| {
                        window.set_root_layout_direction(ui::Direction::Rtl);
                        cx.new(|cx| {
                            SettingsTextInput::new(
                                "settings.rtl_bidi_test".into(),
                                ui::snap_id!("settings.rtl_bidi_test"),
                                "abאב".to_owned(),
                                "",
                                crate::palette_for(ui_tokens::ThemeMode::Light),
                                cx,
                            )
                        })
                    },
                )
            })
            .expect("window");

        let window = platform.windows().pop().expect("headless window");
        window.request_frame();
        platform.run_until_parked();

        let click_point = app.update(|cx| {
            handle
                .update(cx, |input, window, _| {
                    let bounds = input.core.bounds.expect("input bounds");
                    let line = input.core.shape(input.line_style(), bounds, window);
                    let latin_span = line.range_bounds(0..2);
                    point(latin_span.right() - px(0.5), bounds.center().y)
                })
                .expect("measure")
        });

        window.simulate_click(click_point);
        window.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |input, window, _| {
                    let bounds = input.core.bounds.expect("input bounds");
                    let line = input.core.shape(input.line_style(), bounds, window);
                    let caret_idx = input.core.buffer.shown_selection().0.start;
                    let caret = line.range_bounds(caret_idx..caret_idx);
                    assert_eq!(input.core.caret_affinity, ui::CaretAffinity::Upstream);
                    assert!(
                        (caret.left() - click_point.x).abs() <= px(3.0),
                        "click at {:?} redrew caret at {:?}",
                        click_point.x,
                        caret.left()
                    );
                })
                .expect("verify")
        });
    }
}
