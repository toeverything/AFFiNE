use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons::SEARCH;

use crate::{
    DesktopFlexExt as _,
    widgets::{
        single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost, SingleLineInput},
    },
    workbench::DesktopShellView,
};

pub(crate) struct TextField {
    field: SingleLineInput,
    pub(crate) focus: FocusHandle,
    shell: Entity<DesktopShellView>,
    snapshot: (SharedString, &'static str),
    search: bool,
    tag_search: bool,
    min_height: f32,
    pad_x: f32,
}

impl TextField {
    pub(super) fn tag_search(
        focus: FocusHandle,
        shell: Entity<DesktopShellView>,
        on_change: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        let mut field = Self::new(
            focus,
            shell,
            (
                "desktop.explorer.tag_search".into(),
                "desktop.explorer.menu",
            ),
            "",
            String::new(),
            on_change,
        );
        field.tag_search = true;
        field
    }

    pub(crate) fn new(
        focus: FocusHandle,
        shell: Entity<DesktopShellView>,
        snapshot: (SharedString, &'static str),
        placeholder: &'static str,
        text: String,
        on_change: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        let mut field = SingleLineInput::new(text, placeholder);
        field.on_change = Some(Rc::new(on_change));
        Self {
            field,
            focus,
            shell,
            snapshot,
            search: true,
            tag_search: false,
            min_height: 30.0,
            pad_x: 8.0,
        }
    }

    pub(crate) fn plain(mut self, size: f32) -> Self {
        self.search = false;
        self.field.size = px(size);
        self
    }

    pub(crate) fn box_metrics(mut self, min_height: f32, pad_x: f32) -> Self {
        self.min_height = min_height;
        self.pad_x = pad_x;
        self
    }

    pub(crate) fn text(&self) -> &str {
        self.field.core.buffer.text()
    }

    pub(super) fn matches(&self, label: &str) -> bool {
        label
            .to_lowercase()
            .contains(&self.field.core.buffer.text().trim().to_lowercase())
    }

    pub(crate) fn composing(&self) -> bool {
        self.field.core.composing()
    }
}

impl Render for TextField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, tag_placeholder) = {
            let shell = self.shell.read(cx);
            (
                shell.state.theme,
                self.tag_search
                    .then(|| Key::CollabSurfacesSearchTags.t(shell.state.locale())),
            )
        };
        if let Some(placeholder) = tag_placeholder {
            self.field.placeholder = placeholder;
        }
        let palette = crate::palette_for(theme);
        let (id, parent) = self.snapshot.clone();
        let text = self.field.core.buffer.text();
        // A plain field reports its value. A search field also reports its prompt.
        let text = if text.is_empty() {
            self.search
                .then(|| SharedString::new_static(self.field.placeholder))
        } else {
            Some(text.to_owned().into())
        };
        let field = div()
            .id(ui::ElementId::Name(id.clone()))
            .snapshot(ui::snap_id!("{id}"), Some(ui::snap_id!("{parent}")))
            .when_some(text, |field, text| field.snapshot_text(text))
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(self.min_height))
            .px(px(self.pad_x))
            .children(self.search.then(|| {
                svg()
                    .data(SEARCH.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary)
            }));
        let height = (self.field.size * 1.5).max(px(22.0));
        self.field.present(
            palette,
            &self.focus,
            cx,
            move |line| {
                field.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(height)
                        .overflow_hidden()
                        .child(line.size_full()),
                )
            },
            |host| &mut host.field,
            false,
        )
    }
}

impl SingleLineHost for TextField {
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
single_line_ime!(TextField);
