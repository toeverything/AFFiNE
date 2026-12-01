use std::{ops::Range, rc::Rc, sync::LazyLock};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, ClipboardItem, Context, Div, EntityInputHandler, Font, Hsla, IntoElement,
    Keystroke, MouseDownEvent, Pixels, Point, ShapedLine, SharedString, TextRun, UTF16Selection,
    Window, point, px, size,
};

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

#[derive(Default)]
pub(crate) struct SingleLineCore {
    pub buffer: Utf16ImeBuffer,
    pub secret: bool,
    pub hide_glyphs: bool,
    pub bounds: Option<Bounds<Pixels>>,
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
                Edited
            }
            _ => match self.buffer.key_with_word(
                key,
                mods.shift,
                command,
                mods.alt || (mods.control && !mods.platform),
            ) {
                Some(Some(_)) => Edited,
                Some(None) => Handled,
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
            let len = utf16_len(self.buffer.text())
                - self
                    .buffer
                    .preedit
                    .as_ref()
                    .map_or(0, |p| p.replacement.len())
                + self.buffer.marked_range().map_or(0, |r| r.len());
            let start = range.start.min(len);
            let range = start..range.end.clamp(start, len);
            ("•".repeat(range.len()), range)
        } else {
            self.buffer.text_for_range(range)
        };
        *adjusted = Some(range);
        text
    }

    pub(crate) fn ime_selection(&self) -> UTF16Selection {
        let (range, reversed) = self.buffer.shown_selection();
        UTF16Selection { range, reversed }
    }

    pub(crate) fn ime_index(
        &self,
        position: Point<Pixels>,
        style: LineStyle,
        window: &Window,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        bounds
            .contains(&position)
            .then(|| self.shape(style, bounds, window).index_at_x(position.x))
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
        let mut index = self
            .shape(style, bounds, window)
            .index_at_x(event.position.x);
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
        let line = window
            .text_system()
            .shape_line(text, style.size, &[run], None);
        let selection = self.ime_selection();
        let caret = if selection.reversed {
            selection.range.start
        } else {
            selection.range.end
        };
        let x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let scroll = (x - (bounds.size.width - px(1.0)).max(px(0.0))).max(px(0.0));
        InputLine {
            line,
            bounds,
            origin: point(bounds.left() - scroll, bounds.top()),
            empty,
            selection: selection.range,
            marked: self.buffer.marked_range(),
        }
    }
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
    pub(super) selection: Range<usize>,
    pub(super) marked: Option<Range<usize>>,
}

impl InputLine {
    fn index_at_x(&self, x: Pixels) -> usize {
        if self.empty {
            return 0;
        }
        let byte = self
            .line
            .closest_index_for_x(x.clamp(self.bounds.left(), self.bounds.right()) - self.origin.x);
        utf16_len(&self.line.text[..byte])
    }

    pub(crate) fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x = |offset| {
            self.origin.x
                + self
                    .line
                    .x_for_index(utf16_to_byte(&self.line.text, offset))
        };
        let (a, b) = (x(range.start), x(range.end));
        let right = self.bounds.right();
        let left = a.min(b).clamp(
            self.bounds.left(),
            (right - px(1.0)).max(self.bounds.left()),
        );
        Bounds::new(
            point(left, self.bounds.top()),
            size(
                (b.max(a).max(left + px(1.0))).min(right) - left,
                self.bounds.size.height,
            ),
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
}
