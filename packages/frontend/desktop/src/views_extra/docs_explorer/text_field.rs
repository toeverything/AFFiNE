//! A one-line text field with IME support: the `Search tags` field of the tag switcher
//! (`TagSelectorMenu`) and the fields of the collection editor.

use std::{ops::Range, rc::Rc};

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels,
    Point, Render, ShapedLine, SharedString, Styled, TextAlign, TextRun, UTF16Selection, Window,
    canvas, div, fill, point, prelude::FluentBuilder as _, px, size, svg,
};
use ui_tokens::icons::SEARCH;

use crate::{DesktopFlexExt as _, DesktopPalette, workbench::DesktopShellView};

/// Receives the text after each edit.
type OnChange = Rc<dyn Fn(&str, &mut App)>;

pub(super) struct TextField {
    buffer: Utf16ImeBuffer,
    pub(super) focus: FocusHandle,
    shell: Entity<DesktopShellView>,
    bounds: Option<Bounds<Pixels>>,
    /// The snapshot ID of the field and of its parent.
    snapshot: (SharedString, &'static str),
    placeholder: &'static str,
    /// Shows the search icon before the text.
    search: bool,
    text_size: Pixels,
    on_change: OnChange,
}

impl TextField {
    /// The `Search tags` field. The explorer filters the switcher rows by the query, so each
    /// edit renders it again.
    pub(super) fn tag_search(
        focus: FocusHandle,
        shell: Entity<DesktopShellView>,
        on_change: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        Self::new(
            focus,
            shell,
            (
                "desktop.explorer.tag_search".into(),
                "desktop.explorer.menu",
            ),
            "Search tags",
            String::new(),
            on_change,
        )
    }

    pub(super) fn new(
        focus: FocusHandle,
        shell: Entity<DesktopShellView>,
        snapshot: (SharedString, &'static str),
        placeholder: &'static str,
        text: String,
        on_change: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        Self {
            buffer: Utf16ImeBuffer::new(text, false),
            focus,
            shell,
            bounds: None,
            snapshot,
            placeholder,
            search: true,
            text_size: px(14.0),
            on_change: Rc::new(on_change),
        }
    }

    fn current_palette(&self, cx: &App) -> DesktopPalette {
        crate::palette_for(self.shell.read(cx).state.theme)
    }

    /// Hide the search icon and show the text at `size`.
    pub(super) fn plain(mut self, size: f32) -> Self {
        self.search = false;
        self.text_size = px(size);
        self
    }

    /// Whether `label` contains the query, ignoring case.
    pub(super) fn matches(&self, label: &str) -> bool {
        label
            .to_lowercase()
            .contains(&self.buffer.text().trim().to_lowercase())
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        (self.on_change)(self.buffer.text(), cx);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let key = stroke.key.as_str();
        let command = stroke.modifiers.platform || stroke.modifiers.control;
        if self.buffer.composing() {
            if key == "escape" {
                self.buffer.cancel_preedit();
                self.changed(window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        match key {
            "c" | "x" if command => {
                let selection = self.buffer.selected_text();
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selection.to_owned()));
                    if key == "x" {
                        self.buffer.replace(None, "");
                    }
                }
            }
            "v" if command => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    // Web clipboard events deliver text through the input handler.
                    return;
                };
                self.buffer.replace(None, &text);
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
                .is_some() => {}
            // `Escape` reaches the parent, which closes the switcher or the dialog.
            _ => return,
        }
        self.changed(window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    fn line(&self, bounds: Bounds<Pixels>, window: &Window, palette: DesktopPalette) -> InputLine {
        let shown = self.buffer.display_text();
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
                palette.text_muted
            } else {
                palette.text_primary
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), self.text_size, &[run], None);
        let x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let scroll = (x - (bounds.size.width - px(1.0)).max(px(0.0))).max(px(0.0));
        InputLine {
            line,
            origin: point(bounds.origin.x - scroll, bounds.origin.y),
            bounds,
            empty,
        }
    }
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

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (selection, _) = self.buffer.shown_selection();
        let marked = self.buffer.marked_range();
        let focused = self.focus.is_focused(window);
        let entity = cx.entity();
        let layout_entity = entity.clone();
        let focus = self.focus.clone();
        let palette = self.current_palette(cx);
        let (id, parent) = self.snapshot.clone();
        let line_height = (self.text_size * 1.5).max(px(22.0));
        let text = self.buffer.text().to_owned();
        div()
            .id(ui::ElementId::Name(id.clone()))
            .snapshot(id, Some(parent))
            .when(!text.is_empty(), |field| field.snapshot_text(text))
            .track_focus(&self.focus)
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(30.0))
            .px(px(8.0))
            .cursor(ui::CursorStyle::IBeam)
            .children(self.search.then(|| {
                svg()
                    .data(SEARCH.svg.as_bytes())
                    .size(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary)
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(line_height)
                    .overflow_hidden()
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let field = layout_entity.read(cx);
                                field.line(bounds, window, field.current_palette(cx))
                            },
                            move |bounds, layout, window, cx| {
                                entity.update(cx, |field, _| field.bounds = Some(bounds));
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, entity),
                                    cx,
                                );
                                if !selection.is_empty() {
                                    let bytes = utf16_to_byte(&layout.line.text, selection.start)
                                        ..utf16_to_byte(&layout.line.text, selection.end);
                                    for rect in layout.line.selection_rects_for_range(bytes) {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(
                                                    layout.origin.x + rect.origin.x,
                                                    bounds.origin.y,
                                                ),
                                                size(rect.size.width, bounds.size.height),
                                            ),
                                            palette.accent_soft,
                                        ));
                                    }
                                }
                                let _ = layout.line.paint(
                                    layout.origin,
                                    bounds.size.height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                if let Some(range) = marked {
                                    let mark = layout.range_bounds(range);
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(mark.origin.x, mark.bottom() - px(1.0)),
                                            size(mark.size.width, px(1.0)),
                                        ),
                                        palette.accent,
                                    ));
                                }
                                if focused && selection.is_empty() {
                                    window.paint_quad(fill(
                                        layout.range_bounds(selection),
                                        palette.accent,
                                    ));
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &ui::MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if let Some(bounds) = this.bounds {
                        let palette = this.current_palette(cx);
                        let index = this
                            .line(bounds, window, palette)
                            .index_at_x(event.position.x);
                        this.buffer.unmark();
                        this.buffer.move_caret(index, event.modifiers.shift);
                        this.changed(window, cx);
                    }
                    window.request_virtual_keyboard();
                    cx.stop_propagation();
                }),
            )
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, range) = self.buffer.text_for_range(range);
        *adjusted = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.buffer.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked_range()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        self.changed(window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(range, text);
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
        self.buffer.mark(range, text, selected);
        self.changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let palette = self.current_palette(cx);
        Some(self.line(bounds, window, palette).range_bounds(range))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        let palette = self.current_palette(cx);
        bounds
            .contains(&position)
            .then(|| self.line(bounds, window, palette).index_at_x(position.x))
    }
}
