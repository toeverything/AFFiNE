//! Curated emoji/icon picker popover for the Page Header (`db$explorerIcon`).

use std::ops::Range;

use blocksuite_editor::{
    inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte},
    scroll::{ScrollAxis, wheel_delta},
};
use ui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, ElementInputHandler, Entity, EntityId,
    EntityInputHandler, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Pixels, Point, ShapedLine, SharedString, SnapshotId,
    StatefulInteractiveElement, Styled, TextAlign, TextRun, UTF16Selection, Window, canvas, div,
    fill, point, prelude::FluentBuilder as _, px, size, svg,
};
use ui_tokens::icons;

use super::{PageHeaderOverlay, emoji_font};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{ExplorerIconData, matching_explorer_emoji},
    workbench::DesktopShellView,
};

const PICKER_WIDTH: f32 = 300.0;
const PICKER_HEIGHT: f32 = 316.0;
const GRID_COLUMNS: usize = 8;

pub(super) fn render(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let current = shell.state.store.doc_icon(&overlay.doc_id);
    let current_emoji = current.as_ref().and_then(ExplorerIconData::emoji_str);
    let has_icon = current.is_some();

    let left = overlay
        .anchor_x
        .clamp(8.0, (vp_w - PICKER_WIDTH - 8.0).max(8.0));
    let top = overlay
        .anchor_y
        .clamp(8.0, (vp_h - PICKER_HEIGHT - 8.0).max(8.0));

    let search = overlay.search.read(cx);
    let query = search.buffer.display_text();
    let matches: Vec<(usize, &'static str)> = matching_explorer_emoji(&query).collect();
    let selected = search.selected;
    let results = PickerResults {
        count: matches.len(),
        columns: GRID_COLUMNS,
        row_height: 32.0,
        gap: 4.0,
        max_height: PICKER_HEIGHT - 100.0,
    };
    let copy = crate::i18n::page_header(&shell.state.display_language);
    let search_bar = picker_search_bar(
        &overlay.search,
        (
            "page_header.icon_picker.search",
            ui::snap_id!("desktop.page_header.icon_picker.search"),
            "desktop.page_header.icon_picker",
        ),
        copy.search_emoji,
        icons::SEARCH.svg,
        30.0,
        palette,
        cx,
    );

    let grid = if matches.is_empty() {
        div()
            .py(px(28.0))
            .flex()
            .justify_center()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child(copy.no_matching_icons)
            .into_any_element()
    } else {
        results.viewport(
            &overlay.search,
            "page_header.icon_picker.results",
            ui::snap_id!("desktop.page_header.icon_picker.results"),
            cx,
            |rows| {
                let emoji_cell_font = emoji_font();
                let mut grid = div().flex().flex_col().gap(px(results.gap));
                for (row_index, row_chunk) in matches
                    .chunks(GRID_COLUMNS)
                    .enumerate()
                    .take(rows.end)
                    .skip(rows.start)
                {
                    let mut row = div().flex().items_center().gap(px(2.0));
                    for (column, &(idx, emoji)) in row_chunk.iter().enumerate() {
                        let active = selected == Some(row_index * GRID_COLUMNS + column);
                        let doc_id = overlay.doc_id.clone();
                        let pane_id = overlay.pane_id;
                        let tab_id = overlay.tab_id;
                        row = row.child(
                            div()
                                .id(("page_header.icon_picker.emoji", idx))
                                .snapshot(
                                    ui::snap_id!("desktop.page_header.icon_picker.emoji.{idx}"),
                                    Some("desktop.page_header.icon_picker"),
                                )
                                .size(px(32.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .font(emoji_cell_font.clone())
                                .text_size(px(18.0))
                                .bg(if active || current_emoji == Some(emoji) {
                                    palette.bg_active
                                } else {
                                    ui::transparent_black()
                                })
                                .hover(move |s| s.bg(palette.bg_hover))
                                .child(emoji)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    set_icon(
                                        this,
                                        pane_id,
                                        tab_id,
                                        &doc_id,
                                        Some(emoji),
                                        window,
                                        cx,
                                    );
                                })),
                        );
                    }
                    grid = grid.child(row);
                }
                grid
            },
        )
    };

    let remove_doc_id = overlay.doc_id.clone();
    let remove_pane_id = overlay.pane_id;
    let remove_tab_id = overlay.tab_id;
    let footer = div()
        .pt(px(6.0))
        .border_t(px(0.5))
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(copy.emoji),
        )
        .child(
            div()
                .id("page_header.icon_picker.remove")
                .snapshot(
                    ui::snap_id!("desktop.page_header.icon_picker.remove"),
                    Some("desktop.page_header.icon_picker"),
                )
                .snapshot_text(copy.remove_icon)
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if has_icon {
                    palette.danger
                } else {
                    palette.text_muted
                })
                .when(!has_icon, |el| el.opacity(0.45))
                .when(has_icon, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(palette.bg_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            set_icon(
                                this,
                                remove_pane_id,
                                remove_tab_id,
                                &remove_doc_id,
                                None,
                                window,
                                cx,
                            );
                        }))
                })
                .child(copy.remove_icon),
        );

    let card = div()
        .id("page_header.icon_picker")
        .snapshot(
            ui::snap_id!("desktop.page_header.icon_picker"),
            Some("desktop.shell.root"),
        )
        .track_focus(&shell.page_header_focus)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(PICKER_WIDTH))
        .h(px(PICKER_HEIGHT))
        .p(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .occlude()
        .on_key_down(cx.listener(move |this, event, window, cx| {
            handle_picker_key(
                this,
                results,
                event,
                window,
                cx,
                |this, selected, window, cx| {
                    let Some(overlay) = this.page_header_overlay.as_ref() else {
                        return;
                    };
                    let query = overlay.search.read(cx).buffer.text();
                    let picked = matching_explorer_emoji(query).nth(selected.unwrap_or(0));
                    if let Some((_, emoji)) = picked {
                        let doc = overlay.doc_id.clone();
                        set_icon(
                            this,
                            overlay.pane_id,
                            overlay.tab_id,
                            &doc,
                            Some(emoji),
                            window,
                            cx,
                        );
                    }
                },
            );
        }))
        .child(search_bar)
        .child(grid)
        .child(footer);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("desktop.page_header.icon_picker.dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_page_header_overlay(window, cx);
                })),
        )
        .child(card)
        .into_any_element()
}

fn set_icon(
    shell: &mut DesktopShellView,
    pane_id: crate::split_view::PaneId,
    tab_id: u64,
    doc_id: &str,
    emoji: Option<&str>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if !shell.is_pane_readonly(pane_id, tab_id, doc_id)
        && shell.can_edit_doc(doc_id)
        && shell
            .state
            .store
            .set_doc_icon(doc_id, emoji.map(ExplorerIconData::emoji).as_ref())
    {
        shell.flush_persistence();
    }
    shell.close_page_header_overlay(window, cx);
}

pub(super) struct PickerSearch {
    owner: EntityId,
    focus: FocusHandle,
    pub(super) buffer: Utf16ImeBuffer,
    pub(super) selected: Option<usize>,
    scroll: f32,
    bounds: Option<Bounds<Pixels>>,
}

impl PickerSearch {
    pub(super) fn new(owner: EntityId, focus: FocusHandle) -> Self {
        Self {
            owner,
            focus,
            buffer: Utf16ImeBuffer::new(String::new(), false),
            selected: None,
            scroll: 0.0,
            bounds: None,
        }
    }

    fn changed(&mut self, before: &str, window: &Window, cx: &mut Context<Self>) {
        if self.buffer.display_text() != before {
            self.selected = None;
            self.scroll = 0.0;
        }
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        App::notify(cx, self.owner);
    }

    fn caret(&self) -> usize {
        let (range, reversed) = self.buffer.shown_selection();
        if reversed { range.start } else { range.end }
    }
}

struct PickerLine {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
}

impl PickerLine {
    fn new(
        text: SharedString,
        caret: usize,
        color: ui::Hsla,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) -> Self {
        let run = TextRun {
            len: text.len(),
            font: emoji_font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, px(12.0), &[run], None);
        let x = line.x_for_index(utf16_to_byte(&line.text, caret));
        let origin = point(
            bounds.left() - (x - bounds.size.width + px(1.0)).max(px(0.0)),
            bounds.top(),
        );
        Self {
            line,
            origin,
            bounds,
        }
    }

    fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x = |offset| {
            self.origin.x
                + self
                    .line
                    .x_for_index(utf16_to_byte(&self.line.text, offset))
        };
        let start = x(range.start);
        let end = x(range.end);
        let left = self.bounds.left();
        let right = self.bounds.right().max(left + px(1.0));
        let start_clamped = start.min(end).clamp(left, right - px(1.0));
        let end_clamped = start.max(end).clamp(start_clamped + px(1.0), right);
        Bounds::new(
            point(start_clamped, self.bounds.top()),
            size(end_clamped - start_clamped, self.bounds.size.height),
        )
    }

    fn index_at(&self, x: Pixels) -> usize {
        let byte = self.line.closest_index_for_x(x - self.origin.x);
        utf16_len(&self.line.text[..byte])
    }
}

pub(super) fn picker_search_bar(
    entity: &Entity<PickerSearch>,
    (id, snapshot, parent): (&'static str, SnapshotId, &'static str),
    placeholder: &'static str,
    icon: &'static str,
    height: f32,
    palette: DesktopPalette,
    cx: &App,
) -> impl IntoElement {
    let search = entity.read(cx);
    let shown = search.buffer.display_text();
    let selection = search.buffer.shown_selection().0;
    let marked = search.buffer.marked_range();
    let caret = search.caret();
    let focus = search.focus.clone();
    let empty = shown.is_empty();
    let input = entity.clone();
    let mouse = entity.clone();
    div()
        .id(id)
        .snapshot(snapshot, Some(parent))
        .h(px(height))
        .flex_shrink(0.0)
        .px(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_canvas)
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            svg()
                .data(icon.as_bytes())
                .size(px(14.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .h(px(18.0))
                .min_w_0()
                .overflow_hidden()
                .children(empty.then(|| {
                    div()
                        .pl(px(2.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_muted)
                        .child(placeholder)
                }))
                .child(
                    canvas(
                        move |bounds, window, _| {
                            PickerLine::new(
                                shown.clone().into(),
                                caret,
                                palette.text_primary,
                                bounds,
                                window,
                            )
                        },
                        move |bounds, layout, window, cx| {
                            input.update(cx, |search, _| search.bounds = Some(bounds));
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, input.clone()),
                                cx,
                            );
                            if !selection.is_empty() {
                                window.paint_quad(fill(
                                    layout.range_bounds(selection.clone()),
                                    palette.accent_soft,
                                ));
                            }
                            let _ = layout.line.paint(
                                layout.origin,
                                bounds.size.height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            if let Some(range) = &marked {
                                let mark = layout.range_bounds(range.clone());
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(mark.left(), mark.bottom() - px(1.0)),
                                        size(mark.size.width, px(1.0)),
                                    ),
                                    palette.text_primary,
                                ));
                            }
                            if focus.is_focused(window) && selection.is_empty() {
                                window.paint_quad(fill(
                                    layout.range_bounds(caret..caret),
                                    palette.accent,
                                ));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            mouse.update(cx, |search, cx| {
                window.focus(&search.focus, cx);
                window.request_virtual_keyboard();
                if let Some(bounds) = search.bounds {
                    let before = search.buffer.display_text();
                    let line = PickerLine::new(
                        before.clone().into(),
                        search.caret(),
                        palette.text_primary,
                        bounds,
                        window,
                    );
                    search.buffer.unmark();
                    search
                        .buffer
                        .move_caret(line.index_at(event.position.x), event.modifiers.shift);
                    search.changed(&before, window, cx);
                }
            });
            cx.stop_propagation();
        })
}

impl EntityInputHandler for PickerSearch {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.buffer.text_for_range(range);
        *adjusted = Some(actual);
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
        let before = self.buffer.display_text();
        self.buffer.unmark();
        self.changed(&before, window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.buffer.display_text();
        self.buffer.replace(range, text);
        self.changed(&before, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.buffer.display_text();
        self.buffer.mark(range, text, selection);
        self.changed(&before, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(
            PickerLine::new(
                self.buffer.display_text().into(),
                self.caret(),
                ui::transparent_black(),
                bounds,
                window,
            )
            .range_bounds(range),
        )
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        bounds.contains(&point).then(|| {
            PickerLine::new(
                self.buffer.display_text().into(),
                self.caret(),
                ui::transparent_black(),
                bounds,
                window,
            )
            .index_at(point.x)
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct PickerResults {
    pub(super) count: usize,
    pub(super) columns: usize,
    pub(super) row_height: f32,
    pub(super) gap: f32,
    pub(super) max_height: f32,
}

impl PickerResults {
    fn content_height(self) -> f32 {
        (self.count.div_ceil(self.columns) as f32 * (self.row_height + self.gap) - self.gap)
            .max(0.0)
    }

    pub(super) fn viewport(
        self,
        search: &Entity<PickerSearch>,
        id: &'static str,
        snapshot: SnapshotId,
        cx: &App,
        render_rows: impl FnOnce(Range<usize>) -> Div,
    ) -> AnyElement {
        let height = self.content_height().min(self.max_height);
        let limit = self.content_height() - height;
        let offset = search.read(cx).scroll.clamp(0.0, limit);
        let rows = ui_kit::VirtualList::fixed(
            self.count.div_ceil(self.columns),
            self.row_height + self.gap,
        )
        .window(height, offset, 0.0);
        let top = rows.leading_spacer - offset;
        let list = render_rows(rows.visible_range);
        let search = search.clone();
        div()
            .id(id)
            .snapshot(snapshot, None)
            .relative()
            .h(px(height))
            .flex_shrink(0.0)
            .overflow_hidden()
            .on_scroll(move |event, _, cx| {
                search.update(cx, |search, cx| {
                    let mut axis = ScrollAxis::new(search.scroll, limit);
                    if axis.apply(wheel_delta(event, height).1) {
                        search.scroll = axis.offset;
                        App::notify(cx, search.owner);
                    }
                });
                cx.stop_propagation();
            })
            .child(list.absolute().left(px(0.0)).right(px(0.0)).top(px(top)))
            .into_any_element()
    }

    fn step(self, search: &mut PickerSearch, key: &str) {
        let Some(last) = self.count.checked_sub(1) else {
            return;
        };
        let selected = match (key, search.selected) {
            ("up", None) => last,
            (_, None) => 0,
            ("up", Some(i)) => i.checked_sub(self.columns).unwrap_or(i),
            ("down", Some(i)) if i / self.columns < last / self.columns => i + self.columns,
            ("down", Some(i)) => i,
            ("left", Some(i)) => i.saturating_sub(1),
            (_, Some(i)) => i + 1,
        }
        .min(last);
        search.selected = Some(selected);
        let top = (selected / self.columns) as f32 * (self.row_height + self.gap);
        let min = (top + self.row_height - self.max_height).max(0.0);
        search.scroll = search.scroll.clamp(min, top.max(min));
    }
}

pub(super) fn handle_picker_key(
    shell: &mut DesktopShellView,
    results: PickerResults,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
    submit: impl FnOnce(
        &mut DesktopShellView,
        Option<usize>,
        &mut Window,
        &mut Context<DesktopShellView>,
    ),
) {
    let Some(overlay) = shell.page_header_overlay.as_ref() else {
        return;
    };
    let key = event.keystroke.key.as_str();
    let modifiers = &event.keystroke.modifiers;
    let command = modifiers.platform || modifiers.control;
    let selected = overlay.search.read(cx).selected;
    let composing = overlay.search.read(cx).buffer.composing();
    match key {
        "escape" if !composing => shell.close_page_header_overlay(window, cx),
        _ if composing && key != "escape" => return,
        "enter" => submit(shell, selected, window, cx),
        _ => {
            let handled = overlay.search.update(cx, |search, cx| {
                if matches!(key, "up" | "down")
                    || (results.columns > 1
                        && selected.is_some()
                        && !command
                        && !modifiers.alt
                        && !modifiers.shift
                        && matches!(key, "left" | "right"))
                {
                    results.step(search, key);
                    App::notify(cx, search.owner);
                    return true;
                }
                let before = search.buffer.display_text();
                match key {
                    "escape" => search.buffer.cancel_preedit(),
                    "v" if command => {
                        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                        else {
                            return false;
                        };
                        search.buffer.replace(None, &text);
                    }
                    "c" | "x" if command => {
                        let text = search.buffer.selected_text();
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                            if key == "x" {
                                search.buffer.replace(None, "");
                            }
                        }
                    }
                    _ if search
                        .buffer
                        .key_with_modifiers(key, modifiers, command)
                        .is_some() => {}
                    _ => return false,
                }
                search.changed(&before, window, cx);
                true
            });
            if !handled {
                return;
            }
        }
    }
    window.prevent_default();
    cx.stop_propagation();
}
