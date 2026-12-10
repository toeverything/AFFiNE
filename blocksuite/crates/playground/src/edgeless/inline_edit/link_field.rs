//! URL input for a selected canvas label.

use std::{ops::Range, rc::Rc};

use blocksuite_editor::i18n::{Key, Locale};
use ui::{
    App, Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle, MouseButton,
    Pixels, Point, Render, UTF16Selection, Window, canvas, div, point, prelude::*, px,
};
use y_octo::{TextDeltaOp, TextInsert};

use crate::{
    overlays::{LinkBar, normalize_url},
    rich_text::{
        CaretPosition, LaidOutRichParagraph, RichParagraph, RichParagraphStyle, WrapAffinity,
    },
    theme::PlaygroundTheme,
};

type Submit = dyn Fn(Option<String>, &mut Window, &mut App);

pub(super) struct LabelLinkField {
    pub(super) focus: FocusHandle,
    input: LinkBar,
    theme: PlaygroundTheme,
    locale: Locale,
    existing: bool,
    submit: Rc<Submit>,
    bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
}

impl LabelLinkField {
    pub(super) fn new(
        theme: PlaygroundTheme,
        locale: Locale,
        url: Option<String>,
        focus: FocusHandle,
        submit: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        let existing = url.is_some();
        let mut input = LinkBar::new(url.unwrap_or_default());
        input.input.select_all();
        Self {
            focus,
            input,
            theme,
            locale,
            existing,
            submit: Rc::new(submit),
            bounds: Default::default(),
        }
    }

    pub(super) fn composing(&self) -> bool {
        self.input.composing()
    }

    fn layout(
        input: &LinkBar,
        theme: PlaygroundTheme,
        window: &Window,
    ) -> Option<LaidOutRichParagraph> {
        let mut style = RichParagraphStyle::from_theme(theme.mode());
        style.font_size = 13.0;
        style.line_height = 20.0;
        let delta = vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(input.text()),
            format: None,
        }];
        Some(
            RichParagraph::from_delta(delta)
                .ok()?
                .layout(window.text_system(), &style, 1e6),
        )
    }

    fn text_origin(
        input: &LinkBar,
        layout: &LaidOutRichParagraph,
        bounds: Bounds<Pixels>,
    ) -> Point<Pixels> {
        let (_, caret_x) = layout.caret_line_and_x(Self::caret(input));
        let scroll = (caret_x - (bounds.size.width - px(12.0))).max(px(0.0));
        point(
            bounds.origin.x + px(5.0) - scroll,
            bounds.center().y - px(10.0),
        )
    }

    fn caret(input: &LinkBar) -> CaretPosition {
        let (range, reversed) = input.shown_selection();
        CaretPosition {
            utf16_offset: if reversed { range.start } else { range.end } as u64,
            affinity: WrapAffinity::Upstream,
        }
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }
}

impl Render for LabelLinkField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.input.clone();
        let bounds_cell = Rc::clone(&self.bounds);
        let entity = cx.entity();
        let focus = self.focus.clone();
        let theme = self.theme;
        let locale = self.locale;
        let palette = theme.palette();
        let valid = !normalize_url(&input.text()).is_empty();
        let submit = Rc::clone(&self.submit);
        let remove = Rc::clone(&self.submit);
        let field = div()
            .id("edgeless-label-url")
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(26.0))
            .overflow_hidden()
            .rounded(px(4.0))
            .bg(palette.hover)
            .snapshot(
                "edgeless.label_format.link_input",
                Some("edgeless.label_format"),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, ev: &ui::MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    view.input.unmark();
                    let index = view.character_index_for_point(ev.position, window, cx);
                    if let Some(index) = index {
                        view.input.select(index..index);
                    }
                    window.request_virtual_keyboard();
                    view.changed(window, cx);
                    cx.stop_propagation();
                }),
            )
            .when(input.text().is_empty(), |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(5.0))
                        .top(px(4.0))
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .child(Key::EditorEdgelessLabelLinkPlaceholder.t(locale)),
                )
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        bounds_cell.set(Some(bounds));
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        if let Some(layout) = Self::layout(&input, theme, window) {
                            let (sel, _) = input.shown_selection();
                            let selection = [(
                                sel.start as u64..sel.end as u64,
                                palette.brand.opacity(0.22),
                            )];
                            layout.paint_at(
                                Self::text_origin(&input, &layout, bounds),
                                &selection,
                                &[(Self::caret(&input), palette.brand)],
                                None,
                                window,
                                cx,
                            );
                        }
                    },
                )
                .size_full(),
            );
        let button = |id, label, enabled| {
            div()
                .id(id)
                .flex_none()
                .px(px(5.0))
                .rounded(px(4.0))
                .text_size(px(13.0))
                .text_color(if enabled {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .when(enabled, |el| {
                    el.cursor_pointer().hover(|s| s.bg(palette.hover))
                })
                .child(label)
        };
        let mut apply = button("apply", Key::EditorCommonApply.t(locale), valid).snapshot(
            "edgeless.label_format.link_apply",
            Some("edgeless.label_format"),
        );
        if valid {
            apply = apply.on_click(cx.listener(move |view, _, window, cx| {
                let url = normalize_url(&view.input.clone().into_committed_text());
                if !url.is_empty() {
                    submit(Some(url), window, cx);
                }
            }));
        }
        div()
            .id("edgeless-label-link")
            .track_focus(&self.focus)
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .on_key_down(cx.listener(|view, ev: &ui::KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                let modifiers = ev.keystroke.modifiers;
                let cmd = modifiers.secondary(cx);
                match key {
                    "escape" if view.input.composing() => view.input.cancel_preedit(),
                    "escape" => (view.submit)(None, window, cx),
                    _ if view.input.composing() || ev.prefer_character_input => return,
                    "enter" => {
                        let url = normalize_url(view.input.url());
                        if !url.is_empty() {
                            (view.submit)(Some(url), window, cx);
                        }
                    }
                    "v" if cmd => {
                        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                            view.input.replace(None, &text);
                        }
                    }
                    "c" | "x" if cmd => {
                        let selected = view.input.selected_text();
                        if !selected.is_empty() {
                            cx.write_to_clipboard(ui::ClipboardItem::new_string(selected.into()));
                            if key == "x" {
                                view.input.replace(None, "");
                            }
                        }
                    }
                    _ if view.input.key(key, &modifiers, cmd) => {}
                    _ => return,
                }
                view.changed(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(field)
            .child(apply)
            .when(self.existing, |row| {
                row.child(
                    button("remove", Key::EditorCommonRemove.t(locale), true)
                        .snapshot(
                            "edgeless.label_format.link_remove",
                            Some("edgeless.label_format"),
                        )
                        .on_click(move |_, window, cx| remove(Some(String::new()), window, cx)),
                )
            })
    }
}

impl EntityInputHandler for LabelLinkField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.input.text_for_range(range);
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.input.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.input.marked_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.unmark();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.replace(range, text);
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.mark(range, text, selected);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = Self::layout(&self.input, self.theme, window)?;
        let local = layout.caret_rect(CaretPosition {
            utf16_offset: range.end as u64,
            affinity: WrapAffinity::Upstream,
        });
        let origin = Self::text_origin(&self.input, &layout, bounds);
        Some(Bounds::new(local.origin + origin, local.size))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds.get()?;
        let layout = Self::layout(&self.input, self.theme, window)?;
        let local = point - Self::text_origin(&self.input, &layout, bounds);
        Some(layout.hit_test(local).utf16_offset as usize)
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.select(range);
        self.changed(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.input.text().encode_utf16().count())
    }
}
