use affine_i18n::Key;
use ui::{
    Context, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window,
    div, px,
};
use ui_i18n::Locale;

use crate::{
    DesktopPalette,
    widgets::{
        single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost, SingleLineInput},
    },
};

pub(super) struct NameInput {
    initial_text: String,
    field: SingleLineInput,
    focus: FocusHandle,
    palette: DesktopPalette,
}

impl NameInput {
    pub(super) fn new(
        text: String,
        focus: FocusHandle,
        palette: DesktopPalette,
        language: &str,
    ) -> Self {
        let mut field = SingleLineInput::new(
            text.clone(),
            Key::ShellWorkbenchNameLabel.t(Locale::parse(language)),
        );
        field.consume_commands = true;
        field.core.buffer.select_all();
        Self {
            initial_text: text,
            field,
            focus,
            palette,
        }
    }

    pub(super) fn text(&self) -> &str {
        self.field.core.buffer.text()
    }

    pub(super) fn changes_name_to(&self, name: &str) -> bool {
        self.text() != self.initial_text && name != self.initial_text
    }

    pub(super) fn composing(&self) -> bool {
        self.field.core.composing()
    }
}

impl Render for NameInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = div()
            .id("desktop.sidebar.rename")
            .snapshot(
                ui::snap_id!("desktop.sidebar.rename"),
                Some(ui::snap_id!("desktop.sidebar.tree_menu")),
            )
            .relative()
            .h(px(30.0))
            .rounded(px(4.0))
            .bg(self.palette.bg_canvas)
            .overflow_hidden();
        self.field.present(
            self.palette,
            &self.focus,
            cx,
            |line| {
                field.child(
                    div()
                        .absolute()
                        .top(px(4.0))
                        .bottom(px(4.0))
                        .left(px(6.0))
                        .right(px(6.0))
                        .child(line.size_full()),
                )
            },
            |host| &mut host.field,
            true,
        )
    }
}

impl SingleLineHost for NameInput {
    fn input(&self) -> &SingleLineCore {
        &self.field.core
    }
    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.field.core
    }
    fn line_style(&self) -> LineStyle {
        self.field.style()
    }
    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(self.input_mut());
        self.field.changed(&self.focus, window, cx);
        cx.notify();
    }
}
single_line_ime!(NameInput);
