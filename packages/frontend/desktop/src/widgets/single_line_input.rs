use std::{ops::Range, rc::Rc, sync::LazyLock};

use ui::{
    App, Bounds, ClipboardItem, Context, Div, EntityInputHandler, Font, Hsla, IntoElement,
    Keystroke, MouseDownEvent, Pixels, Point, ShapedLine, SharedString, TextRun, Window, fill,
    point, px, size,
};
use ui_kit::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};

use super::{ClickPreedit, PresentedInput, input_canvas};
use crate::DesktopPalette;

static DEFAULT_FONT: LazyLock<Font> = LazyLock::new(|| {
    let mut font = ui::font(ui_tokens::FONT_SANS);
    font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
    font
});

#[derive(Clone, Copy)]
pub(crate) struct LineStyle {
    pub size: Pixels,
    pub font: Option<fn() -> Font>,
    pub placeholder: &'static str,
    pub text: Hsla,
    pub muted: Hsla,
}

impl LineStyle {
    pub(crate) fn new(size: Pixels) -> Self {
        Self {
            size,
            font: None,
            placeholder: "",
            text: Hsla::default(),
            muted: Hsla::default(),
        }
    }
}

pub(crate) struct SingleLineCore {
    pub buffer: Utf16ImeBuffer,
    pub secret: bool,
    pub hide_glyphs: bool,
    pub bounds: Option<Bounds<Pixels>>,
    pub caret_affinity: ui::CaretAffinity,
}

impl Default for SingleLineCore {
    fn default() -> Self {
        Self {
            buffer: Utf16ImeBuffer::default(),
            secret: false,
            hide_glyphs: false,
            bounds: None,
            caret_affinity: ui::CaretAffinity::Downstream,
        }
    }
}

impl std::ops::Deref for SingleLineCore {
    type Target = Utf16ImeBuffer;

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EditKeyOutcome {
    Unhandled,
    ComposingIntercepted,
    Handled,
    Edited,
}

impl SingleLineCore {
    pub(crate) fn new(text: String) -> Self {
        Self {
            buffer: Utf16ImeBuffer::new(text, false),
            ..Self::default()
        }
    }

    pub(crate) fn composing(&self) -> bool {
        self.buffer.composing()
    }

    pub(crate) fn edit_payload(&self) -> &str {
        if self.secret { "" } else { self.buffer.text() }
    }

    pub(crate) fn handle_edit_key(
        &mut self,
        stroke: &Keystroke,
        window: &mut Window,
        cx: &mut App,
    ) -> EditKeyOutcome {
        use EditKeyOutcome::*;
        let key = stroke.key.as_str();
        let mods = stroke.modifiers;
        if self.composing() {
            return match key {
                "escape" => {
                    self.buffer.cancel_preedit();
                    consume_key(window, cx);
                    Handled
                }
                "enter" | "tab" => {
                    cx.stop_propagation();
                    ComposingIntercepted
                }
                _ => ComposingIntercepted,
            };
        }

        if key == "tab" {
            return Unhandled;
        }

        let command = mods.platform || mods.control;
        let outcome = match key {
            "c" | "x" if command => {
                let selection = self.buffer.selected_text();
                if !self.secret && !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                        self.caret_affinity = ui::CaretAffinity::Downstream;
                        Edited
                    } else {
                        Handled
                    }
                } else {
                    Handled
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return Unhandled;
                };
                self.buffer.replace(None, &text);
                self.caret_affinity = ui::CaretAffinity::Downstream;
                Edited
            }
            _ => match self.buffer.key_with_word(
                key,
                mods.shift,
                command,
                mods.alt || (mods.control && !mods.platform),
            ) {
                Some(Some(_)) => {
                    self.caret_affinity = ui::CaretAffinity::Downstream;
                    Edited
                }
                Some(None) => {
                    self.caret_affinity = ui::CaretAffinity::Downstream;
                    Handled
                }
                None => return Unhandled,
            },
        };
        consume_key(window, cx);
        outcome
    }

    pub(crate) fn ime_text(
        &self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
    ) -> String {
        let (text, range) = if self.secret {
            self.buffer.masked_text_for_range(range, '•')
        } else {
            self.buffer.text_for_range(range)
        };
        *adjusted = Some(range);
        text
    }

    pub(crate) fn ime_index(
        &self,
        position: Point<Pixels>,
        style: LineStyle,
        window: &Window,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        bounds.contains(&position).then(|| {
            self.shape(style, bounds, window)
                .index_and_affinity_at_x(position.x)
                .0
        })
    }

    pub(crate) fn click(
        &mut self,
        event: &MouseDownEvent,
        focus: &ui::FocusHandle,
        style: LineStyle,
        preedit: ClickPreedit,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        window.focus(focus, cx);
        window.request_virtual_keyboard();
        let Some(bounds) = self.bounds else {
            return false;
        };
        let (mut index, affinity) = self
            .shape(style, bounds, window)
            .index_and_affinity_at_x(event.position.x);
        if preedit == ClickPreedit::Commit {
            self.buffer.unmark();
        } else if let Some(pre) = &self.buffer.preedit {
            let shown_end = pre.replacement.start + utf16_len(&pre.text);
            index = if index >= shown_end {
                pre.replacement.end + (index - shown_end)
            } else {
                index.min(pre.replacement.start)
            };
        }
        let text = self.buffer.text();
        let index = utf16_len(&text[..utf16_to_byte(text, index)]);
        self.buffer.move_caret(index, event.modifiers.shift);
        self.caret_affinity = affinity;
        true
    }

    pub(crate) fn shape(
        &self,
        style: LineStyle,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) -> InputLine {
        let empty = self.buffer.text().is_empty() && !self.composing();
        let text = if empty {
            SharedString::new_static(style.placeholder)
        } else {
            let shown = self.buffer.display_text();
            if self.hide_glyphs {
                "•".repeat(utf16_len(&shown)).into()
            } else {
                shown.into()
            }
        };
        let run = TextRun {
            len: text.len(),
            font: style
                .font
                .map_or_else(|| DEFAULT_FONT.clone(), |font| font()),
            color: if empty { style.muted } else { style.text },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let direction = window.layout_direction();
        let base_direction = if direction.is_rtl() {
            ui::BaseDirection::Rtl
        } else {
            ui::BaseDirection::Ltr
        };
        let line = window.text_system().shape_line_with_direction(
            text,
            style.size,
            &[run],
            None,
            base_direction,
        );
        let (selection, reversed) = self.buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let x = if empty {
            px(0.0)
        } else {
            line.caret_x_for_index(utf16_to_byte(&line.text, caret), self.caret_affinity)
        };
        let origin_x = single_line_origin_x(bounds, line.width, x, empty, direction);
        InputLine {
            line,
            bounds,
            origin: point(origin_x, bounds.top()),
            empty,
            direction,
            caret_affinity: self.caret_affinity,
            selection,
            marked: self.buffer.marked_range(),
        }
    }
}

pub(crate) fn single_line_origin_x(
    bounds: Bounds<Pixels>,
    line_width: Pixels,
    caret_x: Pixels,
    empty: bool,
    direction: ui::Direction,
) -> Pixels {
    let visible = bounds.size.width.max(px(0.0));
    let content_width = line_width + px(1.0);
    if content_width <= visible {
        let align = if direction.is_rtl() {
            (visible - content_width).max(px(0.0))
        } else {
            px(0.0)
        };
        return bounds.left() + align;
    }
    let max_scroll = (content_width - visible).max(px(0.0));
    let target_x = if empty {
        if direction.is_rtl() {
            line_width
        } else {
            px(0.0)
        }
    } else {
        caret_x
    };
    let scroll = if direction.is_rtl() {
        target_x.clamp(px(0.0), max_scroll)
    } else {
        (target_x - (visible - px(1.0)).max(px(0.0))).clamp(px(0.0), max_scroll)
    };
    bounds.left() - scroll
}

pub(crate) fn single_line_range_bounds(
    line: &ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    empty: bool,
    direction: ui::Direction,
    affinity: ui::CaretAffinity,
) -> Bounds<Pixels> {
    let max_left = (bounds.right() - px(1.0)).max(bounds.left());
    if empty {
        let left = if direction.is_rtl() {
            max_left
        } else {
            bounds.left()
        };
        return Bounds::new(point(left, bounds.top()), size(px(1.0), bounds.size.height));
    }
    if range.start == range.end {
        let x = origin.x + line.caret_x_for_index(utf16_to_byte(&line.text, range.start), affinity);
        let left = x.clamp(bounds.left(), max_left);
        return Bounds::new(point(left, bounds.top()), size(px(1.0), bounds.size.height));
    }
    let (lo, hi) = if range.start <= range.end {
        (range.start, range.end)
    } else {
        (range.end, range.start)
    };
    let bytes = utf16_to_byte(&line.text, lo)..utf16_to_byte(&line.text, hi);
    let rects = line.selection_rects_for_range(bytes);
    if !rects.is_empty() {
        let mut min_x = Pixels::MAX;
        let mut max_x = Pixels::MIN;
        for rect in rects {
            min_x = min_x.min(origin.x + rect.left());
            max_x = max_x.max(origin.x + rect.right());
        }
        let left = min_x.clamp(bounds.left(), max_left);
        let right = max_x.max(left + px(1.0)).min(bounds.right());
        return Bounds::new(
            point(left, bounds.top()),
            size((right - left).max(px(1.0)), bounds.size.height),
        );
    }
    let x = origin.x + line.caret_x_for_index(utf16_to_byte(&line.text, lo), affinity);
    let left = x.clamp(bounds.left(), max_left);
    Bounds::new(point(left, bounds.top()), size(px(1.0), bounds.size.height))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_marked_underline(
    line: &ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    range: &Range<usize>,
    fallback: Bounds<Pixels>,
    inset_y: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let y = bounds.bottom() - inset_y;
    if !range.is_empty() {
        let (lo, hi) = if range.start <= range.end {
            (range.start, range.end)
        } else {
            (range.end, range.start)
        };
        let bytes = utf16_to_byte(&line.text, lo)..utf16_to_byte(&line.text, hi);
        let rects = line.selection_rects_for_range(bytes);
        if !rects.is_empty() {
            for rect in rects {
                let left = (origin.x + rect.left()).clamp(bounds.left(), bounds.right());
                let right = (origin.x + rect.right()).clamp(left, bounds.right());
                if right > left {
                    window.paint_quad(fill(
                        Bounds::new(point(left, y), size(right - left, px(1.0))),
                        color,
                    ));
                }
            }
            return;
        }
    }
    window.paint_quad(fill(
        Bounds::new(
            point(fallback.left(), fallback.bottom() - inset_y),
            size(fallback.size.width, px(1.0)),
        ),
        color,
    ));
}

pub(crate) fn consume_key(window: &mut Window, cx: &mut App) {
    window.prevent_default();
    cx.stop_propagation();
}

pub(crate) fn notify_ime(focus: &ui::FocusHandle, window: &Window) {
    window.notify_text_input_changed(focus);
    window.notify_text_selection_changed(focus);
}

pub(crate) struct InputLine {
    pub(super) line: ShapedLine,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) origin: Point<Pixels>,
    empty: bool,
    direction: ui::Direction,
    caret_affinity: ui::CaretAffinity,
    pub(super) selection: Range<usize>,
    pub(super) marked: Option<Range<usize>>,
}

impl InputLine {
    #[cfg(test)]
    pub(crate) fn shaped_text(&self) -> &str {
        self.line.text.as_ref()
    }

    pub(crate) fn index_and_affinity_at_x(&self, x: Pixels) -> (usize, ui::CaretAffinity) {
        if self.empty {
            return (0, ui::CaretAffinity::Downstream);
        }
        let (byte, affinity) = ui::LineLayout::index_for_x(
            &self.line,
            x.clamp(self.bounds.left(), self.bounds.right()) - self.origin.x,
        );
        (utf16_len(&self.line.text[..byte]), affinity)
    }

    pub(crate) fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        single_line_range_bounds(
            &self.line,
            self.origin,
            self.bounds,
            range,
            self.empty,
            self.direction,
            self.caret_affinity,
        )
    }
}

pub(crate) trait SingleLineHost: EntityInputHandler {
    const REPLACE_EMPTY_PREEDIT: bool = false;
    fn input(&self) -> &SingleLineCore;
    fn input_mut(&mut self) -> &mut SingleLineCore;
    fn line_style(&self) -> LineStyle;
    fn set_input_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.input_mut().bounds = Some(bounds);
    }
    fn ime_active(&self) -> bool {
        true
    }
    fn ime_cancel_preedit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.input_mut().buffer.cancel_preedit();
        cx.notify();
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    );
}

type Change = Rc<dyn Fn(&str, &mut App)>;
type Action = Rc<dyn Fn(&str, &mut Window, &mut App)>;

pub(crate) struct SingleLineInput {
    pub core: SingleLineCore,
    pub placeholder: &'static str,
    pub size: Pixels,
    pub consume_commands: bool,
    pub on_change: Option<Change>,
    pub on_submit: Option<Action>,
    pub on_cancel: Option<Action>,
}

impl SingleLineInput {
    pub(crate) fn new(text: String, placeholder: &'static str) -> Self {
        Self {
            core: SingleLineCore::new(text),
            placeholder,
            size: px(14.0),
            consume_commands: false,
            on_change: None,
            on_submit: None,
            on_cancel: None,
        }
    }

    pub(crate) fn style(&self) -> LineStyle {
        LineStyle {
            placeholder: self.placeholder,
            ..LineStyle::new(self.size)
        }
    }

    pub(crate) fn changed(&self, focus: &ui::FocusHandle, window: &Window, cx: &mut App) {
        notify_ime(focus, window);
        if let Some(change) = &self.on_change {
            change(self.core.edit_payload(), cx);
        }
    }

    pub(super) fn action(&self, key: &str) -> Option<&Action> {
        match key {
            "enter" => self.on_submit.as_ref(),
            "escape" => self.on_cancel.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn present<T: SingleLineHost, L>(
        &self,
        palette: DesktopPalette,
        focus: &ui::FocusHandle,
        cx: &Context<T>,
        layout: L,
        get: fn(&mut T) -> &mut Self,
        always_caret: bool,
    ) -> impl IntoElement + use<T, L>
    where
        L: FnOnce(ui::Canvas<InputLine>) -> ui::Stateful<Div>,
    {
        ui::ViewElement::new(PresentedInput {
            field: layout(input_canvas(
                cx.entity(),
                focus.clone(),
                LineStyle {
                    text: palette.text_primary,
                    muted: palette.text_muted,
                    ..self.style()
                },
                palette.into(),
                true,
                always_caret,
            )),
            focus: focus.clone(),
            entity: cx.entity(),
            get,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, FocusHandle, HeadlessPlatform,
        HeadlessWindow, InteractiveElement, KeyDownEvent, ParentElement, PlatformInput,
        PlatformInputHandler, PlatformWindow, Render, Styled, WindowHandle, WindowOptions, div,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{palette_for, register_desktop_fonts, widgets::single_line_ime};

    struct Field {
        input: SingleLineInput,
        focus: FocusHandle,
        theme: ThemeMode,
        bubbled: Rc<RefCell<Vec<String>>>,
    }

    impl Render for Field {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bubbled = self.bubbled.clone();
            div()
                .on_key_down(move |event, _, _| {
                    bubbled.borrow_mut().push(event.keystroke.key.clone())
                })
                .child(self.input.present(
                    palette_for(self.theme),
                    &self.focus,
                    cx,
                    |line| {
                        div()
                            .id("field")
                            .w(px(180.0))
                            .h(px(36.0))
                            .child(line.size_full())
                    },
                    |field| &mut field.input,
                    false,
                ))
        }
    }

    impl SingleLineHost for Field {
        fn input(&self) -> &SingleLineCore {
            &self.input.core
        }
        fn input_mut(&mut self) -> &mut SingleLineCore {
            &mut self.input.core
        }
        fn line_style(&self) -> LineStyle {
            self.input.style()
        }
        fn ime_edit(
            &mut self,
            window: &mut Window,
            cx: &mut Context<Self>,
            edit: impl FnOnce(&mut SingleLineCore),
        ) {
            edit(&mut self.input.core);
            self.input.changed(&self.focus, window, cx);
            cx.notify();
        }
    }
    single_line_ime!(Field);

    struct TestField {
        app: ApplicationHandle,
        handle: WindowHandle<Field>,
        window: HeadlessWindow,
        platform: Rc<HeadlessPlatform>,
    }

    impl TestField {
        fn new(text: &'static str) -> Self {
            let platform = HeadlessPlatform::new(240, 80, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                register_desktop_fonts(cx).expect("fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| Field {
                        input: SingleLineInput::new(text.into(), "Empty field"),
                        focus: cx.focus_handle(),
                        theme: ThemeMode::Light,
                        bubbled: Rc::default(),
                    })
                })
                .expect("window")
            });
            let window = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            let fixture = Self {
                app,
                handle,
                window,
                platform,
            };
            fixture.frame();
            fixture.window.simulate_click(point(px(9.0), px(9.0)));
            fixture.frame();
            fixture.with_field(|field, window, _| assert!(field.focus.is_focused(window)));
            fixture
        }

        fn with_field<T>(
            &self,
            f: impl FnOnce(&mut Field, &mut Window, &mut Context<Field>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("field"))
        }

        fn frame(&self) {
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn key(&self, key: &'static str) -> (bool, bool) {
            let result = self.app.update(|cx| {
                AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        let event = KeyDownEvent {
                            keystroke: Keystroke::parse(key).expect("key"),
                            is_held: false,
                            prefer_character_input: false,
                        };
                        let propagate = window
                            .dispatch_event(PlatformInput::KeyDown(event), cx)
                            .propagate;
                        (propagate, window.default_prevented())
                    })
                    .expect("window")
            });
            self.frame();
            result
        }

        fn ime<T>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> T) -> T {
            let mut window = self.window.clone();
            let mut handler = window.take_input_handler().expect("focused IME handler");
            let result = f(&mut handler);
            window.set_input_handler(handler);
            self.frame();
            result
        }
    }

    #[test]
    fn key_propagation_depends_on_preedit_and_callbacks() {
        let field = TestField::new("");
        let actions = Rc::new(RefCell::new(Vec::new()));
        for key in ["enter", "escape", "tab", "shift-tab"] {
            assert_eq!(field.key(key), (true, false), "{key}");
        }
        field.with_field(|field, _, cx| {
            let submit = actions.clone();
            let entity = cx.entity();
            field.input.on_submit = Some(Rc::new(move |_, _, app| {
                entity.update(app, |_, _| submit.borrow_mut().push("submit"));
            }));
            let cancel = actions.clone();
            let entity = cx.entity();
            field.input.on_cancel = Some(Rc::new(move |_, _, app| {
                entity.update(app, |_, _| cancel.borrow_mut().push("cancel"));
            }));
        });
        for key in ["cmd-enter", "ctrl-escape"] {
            assert_eq!(field.key(key), (true, false), "{key}");
        }
        field.with_field(|field, _, _| field.bubbled.borrow_mut().clear());

        field.ime(|ime| ime.replace_and_mark_text_in_range(None, "中文", Some(2..2)));
        for key in ["enter", "tab", "shift-tab"] {
            assert_eq!(field.key(key), (false, false), "{key}");
            assert_eq!(field.ime(|ime| ime.marked_text_range()), Some(0..2));
        }
        assert_eq!(field.key("escape"), (false, true));
        assert_eq!(field.ime(|ime| ime.marked_text_range()), None);
        assert!(actions.borrow().is_empty());
        field.with_field(|field, _, _| assert!(field.bubbled.borrow().is_empty()));

        assert_eq!(field.key("enter"), (false, true));
        assert_eq!(field.key("escape"), (false, true));
        assert_eq!(field.key("tab"), (true, false));
        assert_eq!(&*actions.borrow(), &["submit", "cancel"]);
    }

    #[test]
    fn command_capture_keeps_workbench_shortcuts_out_of_the_name_field() {
        let field = TestField::new("");
        for (capture, command) in [(false, (true, false)), (true, (false, true))] {
            field.with_field(|field, _, _| field.input.consume_commands = capture);
            for key in ["cmd-k", "ctrl-n"] {
                assert_eq!(field.key(key), command, "{key}");
            }
            for key in ["tab", "cmd-v", "ctrl-v", "enter", "escape"] {
                assert_eq!(field.key(key), (true, false), "{key}");
            }
        }
    }

    #[test]
    fn visible_password_masks_ime_and_edit_payload_and_blocks_clipboard() {
        let field = TestField::new("a🔑z");
        let edits = Rc::new(RefCell::new(Vec::new()));
        field.with_field(|field, _, cx| {
            field.input.core.secret = true;
            field.input.core.hide_glyphs = false;
            field.input.core.buffer.select_all();
            let edits = edits.clone();
            field.input.on_change = Some(Rc::new(move |text, _| {
                edits.borrow_mut().push(text.to_owned())
            }));
            cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        });

        for key in ["cmd-c", "cmd-x", "ctrl-c", "ctrl-x"] {
            assert_eq!(field.key(key), (false, true), "{key}");
            field.with_field(|field, _, cx| {
                assert_eq!(field.input.core.buffer.text(), "a🔑z");
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("sentinel")
                );
            });
        }
        field.ime(|ime| {
            let mut adjusted = None;
            assert_eq!(
                ime.text_for_range(0..4, &mut adjusted).as_deref(),
                Some("••••")
            );
            assert_eq!(adjusted, Some(0..4));
            assert_eq!(
                ime.text_for_range(2..3, &mut adjusted).as_deref(),
                Some("•")
            );
            ime.replace_text_in_range(Some(4..4), "!");
        });
        assert_eq!(field.key("cmd-v"), (false, true));
        field.with_field(|field, _, _| assert_eq!(field.input.core.buffer.text(), "a🔑z!sentinel"));
        assert!(edits.borrow().iter().all(String::is_empty));
        assert!(!edits.borrow().is_empty());
    }

    #[test]
    fn pointer_focus_retains_each_fields_preedit_policy() {
        let field = TestField::new("ab");
        for (preedit, expected) in [
            (ClickPreedit::Discard, "ab"),
            (ClickPreedit::Commit, "ab中文"),
        ] {
            field.with_field(|field, window, cx| {
                let style = field.input.style();
                let core = &mut field.input.core;
                core.buffer.select(2..2);
                core.buffer.mark(None, "中文", None);
                let event = MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: core.bounds.expect("paint bounds").origin,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                };
                assert!(core.click(&event, &field.focus, style, preedit, window, cx));
                assert!(field.focus.is_focused(window));
                assert!(!core.composing());
                assert_eq!(core.buffer.text(), expected);
            });
        }
    }

    #[test]
    fn discarding_preedit_maps_pointer_offsets_to_the_original_text() {
        let field = TestField::new("a🔑bcde");
        for (shown_offset, original_offset) in [(0, 0), (2, 1), (5, 3), (6, 4)] {
            field.with_field(|field, window, cx| {
                let style = field.input.style();
                let core = &mut field.input.core;
                core.buffer.mark(Some(1..3), "中文🚀", None);
                let bounds = core.bounds.expect("paint bounds");
                let line = core.shape(style, bounds, window);
                let event = MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: line.range_bounds(shown_offset..shown_offset).origin,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                };
                assert!(core.click(
                    &event,
                    &field.focus,
                    style,
                    ClickPreedit::Discard,
                    window,
                    cx
                ));
                assert_eq!(
                    core.buffer.shown_selection().0,
                    original_offset..original_offset
                );
                assert_eq!(core.buffer.text(), "a🔑bcde");
            });
        }
    }

    #[test]
    fn masked_emoji_preserves_preedit_and_caret_offsets() {
        let field = TestField::new("a🔑z");
        field.with_field(|field, window, _| {
            let core = &mut field.input.core;
            core.secret = true;
            core.hide_glyphs = true;
            core.buffer.mark(Some(3..4), "🚀", Some(2..2));
            let bounds = core.bounds.expect("paint bounds");
            let line = core.shape(LineStyle::new(px(14.0)), bounds, window);
            assert_eq!(line.line.text.as_str(), "•••••");
            assert_eq!(line.selection, 5..5);
            assert_eq!(line.marked, Some(3..5));
            assert!(line.range_bounds(3..5).size.width > line.range_bounds(5..5).size.width);
            let caret = line.range_bounds(5..5).origin;
            assert_eq!(
                core.ime_index(caret, LineStyle::new(px(14.0)), window),
                Some(5)
            );
        });
    }

    #[test]
    fn drawing_a_live_field_uses_the_current_theme_for_text_and_placeholder() {
        for text in ["", "Query"] {
            let field = TestField::new(text);
            for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Light] {
                field.with_field(|field, _, cx| {
                    field.theme = mode;
                    cx.notify();
                });
                field.frame();
                field.with_field(|_, window, _| {
                    let palette = palette_for(mode);
                    let color = if text.is_empty() {
                        palette.text_muted
                    } else {
                        palette.text_primary
                    };
                    let scene = window.rendered_scene();
                    let mut glyphs = scene
                        .monochrome_sprites
                        .iter()
                        .map(|glyph| glyph.color)
                        .chain(scene.subpixel_sprites.iter().map(|glyph| glyph.color))
                        .peekable();
                    assert!(glyphs.peek().is_some());
                    assert!(glyphs.all(|painted| painted == color));
                });
            }
        }
    }

    #[test]
    fn empty_text_reuses_the_static_placeholder() {
        const PLACEHOLDER: &str = "A placeholder longer than an inline shared string";
        let field = TestField::new("");
        field.with_field(|field, window, _| {
            let bounds = field.input.core.bounds.expect("paint bounds");
            let style = LineStyle {
                placeholder: PLACEHOLDER,
                ..field.input.style()
            };
            let line = field.input.core.shape(style, bounds, window);
            assert_eq!(line.line.text.as_str().as_ptr(), PLACEHOLDER.as_ptr());
        });
    }

    #[test]
    fn single_line_origin_and_rtl_hit_caret_geometry_mirror_between_ltr_and_rtl() {
        let bounds = Bounds::new(point(px(10.0), px(0.0)), size(px(100.0), px(28.0)));
        // Table-driven origin_x check covering short, empty, and overflowing lines in LTR vs RTL.
        let origin_cases = [
            // (line_width, caret_x, empty, direction, expected_origin_x)
            (40.0, 20.0, false, ui::Direction::Ltr, 10.0),
            (40.0, 20.0, false, ui::Direction::Rtl, 69.0),
            (0.0, 0.0, true, ui::Direction::Ltr, 10.0),
            (0.0, 0.0, true, ui::Direction::Rtl, 109.0),
            (250.0, 0.0, true, ui::Direction::Ltr, 10.0),
            (250.0, 0.0, true, ui::Direction::Rtl, -141.0),
            (250.0, 180.0, false, ui::Direction::Ltr, -71.0),
            // RTL overflow: start (250) and leftward selection (180) keep the trailing 70px visible;
            // mid (100) scrolls by 100; end (0) aligns flush at left edge.
            (250.0, 250.0, false, ui::Direction::Rtl, -141.0),
            (250.0, 180.0, false, ui::Direction::Rtl, -141.0),
            (250.0, 100.0, false, ui::Direction::Rtl, -90.0),
            (250.0, 0.0, false, ui::Direction::Rtl, 10.0),
        ];
        for (line_width, caret_x, empty, direction, expected) in origin_cases {
            assert_eq!(
                single_line_origin_x(bounds, px(line_width), px(caret_x), empty, direction),
                px(expected),
                "line_width={line_width} caret_x={caret_x} empty={empty} dir={direction:?}"
            );
        }

        // Live SingleLineCore shaping, caret placement, and pointer hit round-trip in LTR & RTL.
        let field = TestField::new("مرحبا");
        field.with_field(|field, window, _| {
            let bounds = field.input.core.bounds.expect("paint bounds");
            let style = field.input.style();

            window.set_root_layout_direction(ui::Direction::Ltr);
            let ltr = field.input.core.shape(style, bounds, window);
            assert_eq!(ltr.origin.x, bounds.left());

            window.set_root_layout_direction(ui::Direction::Rtl);
            let rtl = field.input.core.shape(style, bounds, window);
            assert!(
                rtl.origin.x > bounds.left(),
                "short RTL text must align to trailing edge: origin={:?} bounds={:?}",
                rtl.origin.x,
                bounds
            );
            assert!(
                (rtl.origin.x + rtl.line.width + px(1.0) - bounds.right()).abs() <= px(0.5),
                "short RTL text right edge must sit 1px inside bounds right"
            );
            // Caret at logical start (index 0) is near right edge; caret at end is near origin.x.
            let start_caret = rtl.range_bounds(0..0);
            let end_caret = rtl.range_bounds(5..5);
            assert!(
                start_caret.left() > end_caret.left(),
                "RTL start caret ({:?}) must sit right of end caret ({:?})",
                start_caret.left(),
                end_caret.left()
            );
            // Clicking at right edge maps near logical start (0); left of text maps near end (5).
            assert_eq!(rtl.index_and_affinity_at_x(bounds.right()).0, 0);
            assert_eq!(rtl.index_and_affinity_at_x(bounds.left()).0, 5);

            // Empty field in RTL places caret at the right edge even with an ASCII placeholder.
            let empty_core = SingleLineCore::new(String::new());
            let empty_rtl = empty_core.shape(style, bounds, window);
            assert_eq!(
                empty_rtl.range_bounds(0..0).left(),
                bounds.right() - px(1.0)
            );
            window.set_root_layout_direction(ui::Direction::Ltr);
            let empty_ltr = empty_core.shape(style, bounds, window);
            assert_eq!(empty_ltr.range_bounds(0..0).left(), bounds.left());

            // Mixed bidi ("abאב") in RTL paragraph: non-empty range_bounds uses selection rects
            // rather than collapsing to 1px, and pointer click preserves caret affinity.
            window.set_root_layout_direction(ui::Direction::Rtl);
            let mut bidi_core = SingleLineCore::new("abאב".to_owned());
            bidi_core.bounds = Some(bounds);
            let bidi_line = bidi_core.shape(style, bounds, window);
            let latin_span = bidi_line.range_bounds(0..2);
            assert!(
                latin_span.size.width > px(4.0),
                "RTL mixed-bidi range_bounds(0..2) must span 'ab', got {:?}",
                latin_span
            );
            let click_x = latin_span.right() - px(0.5);
            let (hit_idx, hit_affinity) = bidi_line.index_and_affinity_at_x(click_x);
            bidi_core.buffer.move_caret(hit_idx, false);
            bidi_core.caret_affinity = hit_affinity;
            let caret_after = bidi_core
                .shape(style, bounds, window)
                .range_bounds(hit_idx..hit_idx);
            assert!(
                (caret_after.left() - click_x).abs() <= px(3.0),
                "mixed-bidi click at {:?} hit ({hit_idx}, {hit_affinity:?}) and redrew at {:?}",
                click_x,
                caret_after.left()
            );
        });
    }
}
