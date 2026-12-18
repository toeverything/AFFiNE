//! Single-line IME-aware text input control for settings forms.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, ClipboardItem, Context, ElementId, ElementInputHandler, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    Render, ShapedLine, Styled, TextAlign, TextRun, WeakEntity, Window, canvas, div, fill, point,
    prelude::FluentBuilder as _, px, size,
};
use ui_kit::SingleLineImeHost;

use super::controls::{FocusStop, FocusStops, push_focus_stop};
use crate::{DesktopFlexExt, DesktopPalette};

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
                input.buffer.composing()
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
    buffer: Utf16ImeBuffer,
    source: String,
    focus: FocusHandle,
    placeholder: &'static str,
    palette: DesktopPalette,
    bounds: Option<Bounds<Pixels>>,
    stop_bounds: Rc<Cell<Bounds<Pixels>>>,
    disabled: bool,
    search: bool,
    /// Shows `•` for each UTF-16 unit, gives the input method only the mask, and copies nothing.
    secret: bool,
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
            buffer: Utf16ImeBuffer::new(text.clone(), false),
            source: text,
            focus: cx.focus_handle(),
            placeholder,
            palette,
            bounds: None,
            stop_bounds: Rc::new(Cell::new(Bounds::default())),
            disabled: false,
            search: false,
            secret: false,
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
        if self.buffer.text().trim() == text {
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
        self.buffer.max_utf16_len = Some(limit);
    }

    fn reset_buffer(&mut self) {
        let (limit, multiline) = (self.buffer.max_utf16_len, self.buffer.multiline);
        self.buffer = Utf16ImeBuffer::new(self.source.clone(), multiline);
        self.buffer.max_utf16_len = limit;
    }

    pub(crate) fn text(&self) -> &str {
        self.buffer.text()
    }

    /// Mask the input as a password field.
    pub(crate) fn set_secret(&mut self, secret: bool) {
        self.secret = secret;
    }

    /// Keep the line breaks of pasted text, as a PEM key needs. The input still shows one line,
    /// and `Enter` still submits.
    pub(crate) fn set_multiline(&mut self, multiline: bool) {
        self.buffer.multiline = multiline;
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
            let value = self.buffer.text().to_owned();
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
        if self.buffer.composing() {
            match key {
                "escape" => {
                    self.buffer.cancel_preedit();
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
                } else if self.buffer.text() != self.source {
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
                    let value = self.buffer.text().to_owned();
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
            "c" | "x" if command && self.secret => {}
            "c" | "x" if command => {
                let selection = self.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                        self.emit_change(window, cx);
                    }
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                self.buffer.replace(None, &text);
                self.emit_change(window, cx);
            }
            _ if self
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

    fn line(&self, bounds: Bounds<Pixels>, window: &Window) -> InputLine {
        let shown = self.buffer.display_text();
        let shown = if self.secret { mask(&shown) } else { shown };
        let (selection, reversed) = self.buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let empty = shown.is_empty();
        let text = if empty {
            self.placeholder.to_owned()
        } else {
            shown
        };
        let run = TextRun {
            len: text.len(),
            font,
            color: if empty {
                self.palette.text_muted
            } else if self.disabled {
                self.palette.text_secondary
            } else {
                self.palette.text_primary
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), px(13.0), &[run], None);
        let x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let scroll = (x - (bounds.size.width - px(1.0)).max(px(0.0))).max(px(0.0));
        let origin = point(bounds.origin.x - scroll, bounds.origin.y);
        InputLine {
            line,
            origin,
            bounds,
            empty,
        }
    }
}

/// The mask character of a secret input. It is one UTF-16 unit, so offsets stay aligned.
const MASK: char = '•';

/// One mask character for each UTF-16 unit of `text`.
fn mask(text: &str) -> String {
    MASK.to_string().repeat(utf16_len(text))
}

struct InputLine {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    empty: bool,
}

impl InputLine {
    fn index_at_x(&self, x: Pixels) -> usize {
        if self.empty {
            return 0;
        }
        let index = self.line.closest_index_for_x(x - self.origin.x);
        utf16_len(&self.line.text[..index])
    }

    fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x_at =
            |index| self.origin.x + self.line.x_for_index(utf16_to_byte(&self.line.text, index));
        let (start, end) = (x_at(range.start), x_at(range.end));
        let right = self.bounds.right();
        let left = start.min(end).clamp(
            self.bounds.origin.x,
            (right - px(1.0)).max(self.bounds.origin.x),
        );
        let width = end.max(start).max(left + px(1.0)).min(right) - left;
        Bounds::new(
            point(left, self.bounds.origin.y),
            size(width, self.bounds.size.height),
        )
    }
}

impl Render for SettingsTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let focused = !self.disabled && self.focus.is_focused(window);
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let stop_bounds = self.stop_bounds.clone();
        let focus = self.focus.clone();
        let palette = self.palette;
        let disabled = self.disabled;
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
                canvas(
                    move |bounds, window, cx| {
                        stop_bounds.set(bounds);
                        layout_entity.read(cx).line(bounds, window)
                    },
                    move |bounds, layout, window, cx| {
                        entity.update(cx, |field, _| field.bounds = Some(bounds));
                        if !disabled {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity),
                                cx,
                            );
                        }
                        if focused && !selection.is_empty() {
                            let bytes = utf16_to_byte(&layout.line.text, selection.start)
                                ..utf16_to_byte(&layout.line.text, selection.end);
                            for rect in layout.line.selection_rects_for_range(bytes) {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(
                                            layout.origin.x + rect.origin.x,
                                            bounds.origin.y + px(5.0),
                                        ),
                                        size(
                                            rect.size.width,
                                            (bounds.size.height - px(10.0)).max(px(1.0)),
                                        ),
                                    ),
                                    palette.accent_soft,
                                ));
                            }
                        }
                        let y = layout.origin.y
                            + (bounds.size.height - layout.line.font_size) / 2.0
                            - px(1.0);
                        let _ = layout.line.paint(
                            point(layout.origin.x, y),
                            layout.line.font_size,
                            TextAlign::Left,
                            Some(bounds.size.width),
                            window,
                            cx,
                        );
                        if let Some(marked) = marked.filter(|range| !range.is_empty()) {
                            let mark = layout.range_bounds(marked);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(mark.origin.x, bounds.bottom() - px(4.0)),
                                    size(mark.size.width, px(1.0)),
                                ),
                                palette.accent,
                            ));
                        }
                        if focused && selection.is_empty() {
                            let caret = layout.range_bounds(selection.start..selection.start);
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(caret.origin.x, bounds.origin.y + px(6.0)),
                                    size(px(1.5), (bounds.size.height - px(12.0)).max(px(1.0))),
                                ),
                                palette.accent,
                            ));
                        }
                    },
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
                        if let Some(bounds) = this.bounds {
                            let line = this.line(bounds, window);
                            let index = line.index_at_x(event.position.x);
                            this.buffer.move_caret(index, event.modifiers.shift);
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

impl SingleLineImeHost for SettingsTextInput {
    const REPLACE_EMPTY_PREEDIT: bool = true;

    fn ime_buffer(&self) -> &Utf16ImeBuffer {
        &self.buffer
    }

    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Utf16ImeBuffer),
    ) {
        edit(&mut self.buffer);
        self.emit_change(window, cx);
        self.notify_changed(window, cx);
    }

    fn ime_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.line(bounds, window).range_bounds(range_utf16))
    }

    fn ime_enabled(&self) -> bool {
        !self.disabled
    }

    fn ime_cancel_preedit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.cancel_preedit();
        self.notify_changed(window, cx);
    }

    fn ime_text(&self, range: Range<usize>, adjusted: &mut Option<Range<usize>>) -> String {
        let (text, covered) = if self.secret {
            self.buffer.masked_text_for_range(range, MASK)
        } else {
            self.buffer.text_for_range(range)
        };
        *adjusted = Some(covered);
        text
    }

    fn ime_character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.line(self.bounds?, window).index_at_x(point.x))
    }
}

ui_kit::impl_single_line_ime!(SettingsTextInput);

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
        WindowBounds, WindowOptions,
    };

    use super::*;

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
                        input.line(bounds, window).line.text.as_ref(),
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
                    assert!(input.buffer.composing());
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
                    assert!(!input.buffer.composing());
                    assert_eq!(input.marked_text_range(window, cx), None);
                    assert_eq!(changes.get(), changes_before_disable);
                })
                .expect("input");
        });
    }
}
