//! Single-line IME input for account dialogs.

use std::rc::Rc;

use ui::{
    App, Context, ElementId, FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, Styled, Window, div, px,
};

use super::view::MODAL_ID;
use crate::{
    DesktopFlexExt, DesktopPalette,
    widgets::{
        ClickPreedit, LinePaint, input_canvas, single_line_ime,
        single_line_input::{
            EditKeyOutcome, LineStyle, SingleLineCore, SingleLineHost, consume_key, notify_ime,
        },
    },
};

type SubmitCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type EditCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

#[derive(Clone, Copy)]
pub(crate) struct SignInInputTheme {
    pub bg: Hsla,
    pub border_idle: Hsla,
    pub border_error: Hsla,
    pub placeholder: Hsla,
}

pub(crate) struct CloudTextInput {
    id: ElementId,
    snapshot: ui::SnapshotId,
    core: SingleLineCore,
    invalid: bool,
    focus: FocusHandle,
    placeholder: &'static str,
    palette: DesktopPalette,
    sign_in_theme: Option<SignInInputTheme>,
    disabled: bool,
    on_submit: Option<SubmitCallback>,
    on_edit: Option<EditCallback>,
}

impl CloudTextInput {
    pub(crate) fn new(
        id: ElementId,
        snapshot: ui::SnapshotId,
        text: &str,
        placeholder: &'static str,
        secret: bool,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> Self {
        Self {
            id,
            snapshot,
            invalid: false,
            placeholder,
            palette,
            sign_in_theme: None,
            core: SingleLineCore {
                secret,
                hide_glyphs: secret,
                ..SingleLineCore::new(text.to_owned())
            },
            focus: cx.focus_handle(),
            disabled: false,
            on_submit: None,
            on_edit: None,
        }
    }

    pub(crate) fn sync(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        on_submit: SubmitCallback,
    ) {
        self.disabled = disabled;
        self.palette = palette;
        self.on_submit = Some(on_submit);
    }

    pub(crate) fn sync_sign_in(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        placeholder: &'static str,
        invalid: bool,
        on_submit: SubmitCallback,
        on_edit: EditCallback,
    ) {
        self.sync(disabled, palette, on_submit);
        self.sign_in_theme = None;
        self.placeholder = placeholder;
        self.invalid = invalid;
        self.on_edit = Some(on_edit);
    }

    pub(super) fn sync_sign_in_themed(
        &mut self,
        disabled: bool,
        palette: DesktopPalette,
        theme: SignInInputTheme,
        placeholder: &'static str,
        invalid: bool,
        on_submit: SubmitCallback,
        on_edit: EditCallback,
    ) {
        self.sync_sign_in(disabled, palette, placeholder, invalid, on_submit, on_edit);
        self.sign_in_theme = Some(theme);
    }

    pub(crate) fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn text(&self) -> &str {
        self.core.buffer.text()
    }

    pub(crate) fn is_composing(&self) -> bool {
        self.core.composing()
    }

    pub(crate) fn clear(&mut self) {
        self.core.buffer = Default::default();
    }

    pub(super) fn submission(&self) -> Option<String> {
        (!self.disabled && !self.core.composing()).then(|| self.text().to_owned())
    }

    pub(super) fn password_visible(&self) -> bool {
        self.core.secret && !self.core.hide_glyphs
    }

    pub(super) fn toggle_password_visibility(&mut self) {
        self.core.hide_glyphs = self.core.secret && !self.core.hide_glyphs;
    }

    fn notify_edited(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.on_edit {
            // Only the email field needs to expose its draft to the dialog.
            edit(self.core.edit_payload(), window, cx);
        }
        self.notify_changed(window, cx);
    }

    fn notify_changed(&self, window: &Window, cx: &mut Context<Self>) {
        notify_ime(&self.focus, window);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let stroke = &event.keystroke;
        match self.core.handle_edit_key(stroke, window, cx) {
            EditKeyOutcome::Edited => self.notify_edited(window, cx),
            EditKeyOutcome::Handled
                if matches!(stroke.key.as_str(), "backspace" | "delete")
                    || (stroke.key == "x"
                        && !self.core.secret
                        && (stroke.modifiers.platform || stroke.modifiers.control)) =>
            {
                self.notify_edited(window, cx);
            }
            EditKeyOutcome::Handled => {
                self.notify_changed(window, cx);
                if stroke.key == "escape" {
                    consume_key(window, cx);
                }
            }
            EditKeyOutcome::Unhandled if stroke.key == "enter" && !stroke.modifiers.modified() => {
                if let Some(submit) = self.on_submit.clone()
                    && let Some(value) = self.submission()
                {
                    submit(value, window, cx);
                }
                consume_key(window, cx);
            }
            EditKeyOutcome::Unhandled
                if stroke.key != "tab"
                    && stroke.key != "v"
                    && (stroke.modifiers.control || stroke.modifiers.platform) =>
            {
                consume_key(window, cx)
            }
            _ => {}
        }
    }
}

impl Render for CloudTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = !self.disabled && self.focus.is_focused(window);
        let palette = self.palette;
        let disabled = self.disabled;
        let (height, pad_x, bg_color, border_idle, border_error) = match self.sign_in_theme {
            Some(theme) => (
                px(40.0),
                px(12.0),
                theme.bg,
                theme.border_idle,
                theme.border_error,
            ),
            None => (
                px(32.0),
                px(10.0),
                palette.bg_elevated,
                palette.border,
                palette.danger,
            ),
        };
        let caret_inset = if self.sign_in_theme.is_some() {
            px(9.0)
        } else {
            px(6.0)
        };
        let mut root = div()
            .id(self.id.clone())
            .snapshot(self.snapshot.to_owned(), Some(ui::snap_id!("{MODAL_ID}")))
            .snapshot_text(self.placeholder)
            .snapshot_focused(focused)
            .relative()
            .track_focus(&self.focus)
            .h(height)
            .px(pad_x)
            .rounded(px(8.0))
            .bg(bg_color)
            .border_1()
            .border_color(if self.invalid {
                border_error
            } else if focused {
                palette.accent
            } else {
                border_idle
            })
            .flex()
            .items_center()
            .child(
                input_canvas(
                    cx.entity(),
                    self.focus.clone(),
                    self.line_style(),
                    LinePaint {
                        caret_inset,
                        caret_width: px(1.5),
                        selection_inset: px(5.0),
                        mark_inset: px(4.0),
                        centered: true,
                        ..palette.into()
                    },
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
                .tab_index(0)
                .cursor(ui::CursorStyle::IBeam)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                        let style = this.line_style();
                        if this.core.click(
                            event,
                            &this.focus,
                            style,
                            ClickPreedit::Discard,
                            window,
                            cx,
                        ) {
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

impl SingleLineHost for CloudTextInput {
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
            muted: self
                .sign_in_theme
                .map_or(self.palette.text_secondary, |theme| theme.placeholder),
            ..LineStyle::new(px(if self.sign_in_theme.is_some() {
                15.0
            } else {
                13.0
            }))
        }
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
        if self.ime_active() {
            edit(&mut self.core);
            self.notify_edited(window, cx);
        }
    }
}
single_line_ime!(CloudTextInput);

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use ui::{AppContext as _, Application, EntityInputHandler, HeadlessPlatform, WindowOptions};

    use super::*;

    #[test]
    fn disabled_unmark_clears_preedit_without_emitting_edit_and_unblocks_submission() {
        let platform = HeadlessPlatform::new(320, 120, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        let palette = crate::palette_for(ui_tokens::ThemeMode::Light);
        let edit_calls = Rc::new(Cell::new(0usize));
        let edit_calls_cb = edit_calls.clone();
        let on_submit: SubmitCallback = Rc::new(|_, _, _| {});
        let on_edit: EditCallback = Rc::new(move |_, _, _| {
            edit_calls_cb.set(edit_calls_cb.get() + 1);
        });

        let handle = app
            .update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut input = CloudTextInput::new(
                            "cloud-input".into(),
                            ui::snap_id!("cloud-input"),
                            "hello",
                            "Email",
                            false,
                            palette,
                            cx,
                        );
                        input.sync_sign_in(
                            false,
                            palette,
                            "Email",
                            false,
                            on_submit.clone(),
                            on_edit.clone(),
                        );
                        input
                    })
                })
            })
            .expect("window");

        app.update(|cx| {
            handle
                .update(cx, |input, window, cx| {
                    input.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                    assert!(input.core.composing());
                    assert_eq!(input.marked_text_range(window, cx), Some(5..7));
                    let edits_before_disable = edit_calls.get();

                    input.sync(true, palette, on_submit.clone());
                    input.unmark_text(window, cx);
                    assert_eq!(input.text(), "hello");
                    assert!(!input.core.composing());
                    assert_eq!(input.marked_text_range(window, cx), None);
                    assert_eq!(edit_calls.get(), edits_before_disable);

                    input.sync(false, palette, on_submit.clone());
                    assert_eq!(input.submission().as_deref(), Some("hello"));
                })
                .expect("input");
        });
    }
}
