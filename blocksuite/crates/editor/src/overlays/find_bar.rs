use std::{ops::Range, rc::Rc};

use ui::{
    AnyElement, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, KeyDownEvent, MouseButton, Pixels, Point, ShapedLine, SnapshotId, Subscription,
    UTF16Selection, Window, canvas, div, point, prelude::*, px, size, svg,
};
use ui_tokens::icons;

use crate::{
    i18n::{Key, Locale, editor_find_bar_count},
    theme::Palette,
};

use super::{
    LinkBar,
    input_field::{SingleLineInputSpec, paint_single_line_input_inner_sized, single_line_scroll_x},
    utf16_to_byte,
};

const PANEL: &str = "overlay.page_find";
const FONT_SIZE: f32 = 15.0;
const BUTTON_WIDTH: f32 = 30.0;
const COMPACT_BUTTON_WIDTH: f32 = 24.0;
const MIN_QUERY_WIDTH: f32 = 72.0;
const ROW_GAP: f32 = 4.0;

#[derive(Clone, Copy)]
pub enum FindBarAction {
    Previous,
    Next,
    ToggleCase,
    ToggleWholeWord,
    ToggleReplace,
    Replace,
    ReplaceAll,
    Close,
}

pub struct FindBarInput {
    pub focus: FocusHandle,
    field: LinkBar,
    geometry: Option<InputGeometry>,
    _blur: Subscription,
}

struct InputGeometry {
    bounds: Bounds<Pixels>,
    line: Rc<ShapedLine>,
    scroll: f32,
}

impl InputGeometry {
    fn index_at(&self, x: Pixels) -> usize {
        let x = x - self.bounds.origin.x + px(self.scroll);
        let byte = self.line.closest_index_for_x(x);
        self.line
            .text
            .get(..byte)
            .map_or(0, |text| text.encode_utf16().count())
    }

    fn x_at(&self, offset: usize) -> f32 {
        f32::from(
            self.line
                .x_for_index(utf16_to_byte(&self.line.text, offset)),
        ) - self.scroll
    }
}

impl FindBarInput {
    pub fn new(query: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = LinkBar::new(query);
        field.select(0..field.url().encode_utf16().count());
        let focus = cx.focus_handle();
        let blur = cx.on_focus_out(&focus, window, |input, _, _, cx| {
            input.cancel_composition(cx);
        });
        Self {
            focus,
            field,
            geometry: None,
            _blur: blur,
        }
    }

    pub fn query(&self) -> &str {
        self.field.url()
    }

    pub fn select_query(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        if let Some(query) = query {
            self.field = LinkBar::new(query);
        }
        self.field
            .select(0..self.field.url().encode_utf16().count());
        cx.notify();
    }

    pub fn composing(&self) -> bool {
        self.field.composing()
    }

    pub fn cancel_composition(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.field.composing() {
            return false;
        }
        self.field.cancel_preedit();
        cx.notify();
        true
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.prefer_character_input
            || matches!(event.keystroke.key.as_str(), "escape" | "up" | "down")
        {
            return;
        }
        let stroke = &event.keystroke;
        let command = stroke.modifiers.secondary(cx);
        let key = stroke.key.as_str();
        if command && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.field.replace(None, &text.replace(['\n', '\r'], " "));
            }
        } else if command && matches!(key, "c" | "x") {
            let selected = self.field.selected_text();
            if !selected.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
                if key == "x" {
                    self.field.replace(None, "");
                }
            }
        } else if !self.field.key(key, &stroke.modifiers, command) {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
}

impl EntityInputHandler for FindBarInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.field.text_for_range(range);
        *adjusted = Some(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (range, reversed) = self.field.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.field.marked_range()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.field.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(text, "\n" | "\r") {
            self.field.replace(range, &text.replace(['\n', '\r'], " "));
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.mark(range, text, selection);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let geometry = self.geometry.as_ref()?;
        let room = f32::from(geometry.bounds.size.width).max(0.0);
        let (start, end) = (geometry.x_at(range.start), geometry.x_at(range.end));
        let left = start.min(end).clamp(0.0, (room - 1.0).max(0.0));
        let right = start.max(end).clamp(left, room);
        Some(Bounds::new(
            point(
                geometry.bounds.origin.x + px(left),
                geometry.bounds.origin.y + px(6.0),
            ),
            size(px((right - left).max(1.0)), px(18.0)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let geometry = self.geometry.as_ref()?;
        geometry
            .bounds
            .contains(&point)
            .then(|| geometry.index_at(point.x))
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.field.text().encode_utf16().count())
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.select(range);
        cx.notify();
    }
}

pub struct FindBarLayout {
    pub can_replace: bool,
    pub status: String,
    pub count: (usize, usize),
    pub match_case: bool,
    pub whole_word: bool,
    pub edgeless: bool,
    pub width: f32,
    pub right: f32,
    pub top: f32,
    pub locale: Locale,
}

pub fn find_bar(
    input: Entity<FindBarInput>,
    replacement: Option<Entity<FindBarInput>>,
    layout: FindBarLayout,
    palette: &Palette,
    dispatch: impl Fn(FindBarAction, &mut Window, &mut ui::App) + 'static,
    window: &mut Window,
    cx: &mut ui::App,
) -> AnyElement {
    let dispatch = Rc::new(dispatch);
    let FindBarLayout {
        count,
        match_case,
        locale,
        ..
    } = layout;
    let badge = if input.read(cx).query().is_empty() {
        None
    } else if count.1 == 0 {
        Some(Key::EditorFindBarNoMatches.t(locale).to_owned())
    } else {
        Some(editor_find_bar_count(locale, &count.0, &count.1))
    };
    let focused = input.read(cx).focus.is_focused(window);
    let field = input_field(
        input.clone(),
        "pf-query",
        ui::snap_id!("overlay.page_find.query"),
        if layout.edgeless {
            Key::EditorFindBarFindInEdgeless
        } else {
            Key::EditorFindBarFindInPage
        }
        .t(locale),
        palette,
        cx,
    );
    let replace_open = replacement.is_some();

    let button_width = if layout.width < 340.0 {
        COMPACT_BUTTON_WIDTH
    } else {
        BUTTON_WIDTH
    };
    let keys_dispatch = dispatch.clone();
    let button =
        |id: &'static str, snapshot: SnapshotId, label, action, content, active, enabled: bool| {
            let dispatch = dispatch.clone();
            div()
                .id(id)
                .w(px(button_width))
                .h(px(30.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_size(px(13.0))
                .text_color(if active { palette.brand } else { palette.icon })
                .when(active, |el| el.bg(palette.brand.opacity(0.13)))
                .when(!enabled, |el| el.opacity(0.38))
                .when(enabled, |el| {
                    let hover = palette.hover;
                    el.cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .on_click(move |_, window, cx| dispatch(action, window, cx))
                })
                .snapshot(snapshot, Some(PANEL))
                .snapshot_text(label)
                .child(content)
        };

    let toggle = layout.can_replace.then(|| {
        button(
            "pf-toggle-replace",
            ui::snap_id!("overlay.page_find.toggle_replace"),
            if replace_open {
                Key::EditorFindBarHideReplace
            } else {
                Key::EditorFindBarShowReplace
            }
            .t(locale),
            FindBarAction::ToggleReplace,
            icon(
                if replace_open {
                    icons::ARROW_DOWN_SMALL
                } else {
                    icons::ARROW_RIGHT_SMALL
                },
                palette.icon,
            ),
            false,
            true,
        )
    });
    let row = div()
        .h(px(48.0))
        .flex()
        .items_center()
        .gap(px(ROW_GAP))
        .children(toggle);
    let replacement_key_field = replacement.clone();
    let panel = div()
        .id("pf-panel")
        .absolute()
        .right(px(layout.right))
        .top(px(layout.top))
        .w(px(layout.width))
        .px(px(7.0))
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border(px(0.5))
        .border_color(palette.border)
        .bg(palette.panel)
        .shadow(palette.theme.shadows("--affine-popover-shadow").into())
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(move |event, window, cx| {
            let replacement = replacement_key_field
                .as_ref()
                .filter(|field| field.read(cx).focus.is_focused(window));
            if replacement.unwrap_or(&input).read(cx).field.composing()
                || event.prefer_character_input
            {
                return;
            }
            let modifiers = event.keystroke.modifiers;
            if event.keystroke.key == "tab"
                && modifiers.number_of_modifiers() == u8::from(modifiers.shift)
                && let Some(replace) = &replacement_key_field
            {
                let focus = if replacement.is_some() {
                    &input
                } else {
                    replace
                }
                .read(cx)
                .focus
                .clone();
                focus.focus(window, cx);
                window.notify_text_input_changed(&focus);
                window.notify_text_selection_changed(&focus);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            let action = match event.keystroke.key.as_str() {
                "enter" if replace_open && modifiers.secondary(cx) => FindBarAction::ReplaceAll,
                "enter" if replacement.is_some() => FindBarAction::Replace,
                "up" => FindBarAction::Previous,
                "enter" if event.keystroke.modifiers.shift => FindBarAction::Previous,
                "enter" | "down" => FindBarAction::Next,
                _ => return,
            };
            keys_dispatch(action, window, cx);
            window.prevent_default();
            cx.stop_propagation();
        })
        .snapshot(
            ui::snap_id!("overlay.page_find"),
            Some(if layout.edgeless {
                crate::edgeless::EDGELESS_VIEWPORT_ID
            } else {
                crate::block_flow::PAGE_SURFACE_ID
            }),
        );
    let row = row
        .child(
            div()
                .flex_1()
                .min_w(px(MIN_QUERY_WIDTH))
                .overflow_hidden()
                .flex()
                .items_center()
                .h(px(32.0))
                .gap(px(5.0))
                .px(px(5.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if focused {
                    palette.focus_ring
                } else {
                    palette.border
                })
                .text_color(palette.icon)
                .child(icon(icons::SEARCH, palette.icon))
                .child(field),
        )
        .children(badge.map(|badge| {
            div()
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .px(px(6.0))
                .truncate()
                .text_size(px(12.0))
                .text_align(ui::TextAlign::Center)
                .text_color(palette.text_secondary)
                .snapshot(ui::snap_id!("overlay.page_find.count"), Some(PANEL))
                .snapshot_text(badge.as_str())
                .child(badge)
        }))
        .child(button(
            "pf-case",
            ui::snap_id!("overlay.page_find.case"),
            Key::EditorFindBarMatchCase.t(locale),
            FindBarAction::ToggleCase,
            div().child("Aa").into_any_element(),
            match_case,
            true,
        ))
        .child(button(
            "pf-whole-word",
            ui::snap_id!("overlay.page_find.whole_word"),
            Key::EditorFindBarMatchWholeWord.t(locale),
            FindBarAction::ToggleWholeWord,
            div().underline().child("ab").into_any_element(),
            layout.whole_word,
            true,
        ))
        .child(button(
            "pf-previous",
            ui::snap_id!("overlay.page_find.previous"),
            Key::EditorFindBarPreviousMatch.t(locale),
            FindBarAction::Previous,
            icon(icons::ARROW_UP_SMALL, palette.icon),
            false,
            count.1 > 0,
        ))
        .child(button(
            "pf-next",
            ui::snap_id!("overlay.page_find.next"),
            Key::EditorFindBarNextMatch.t(locale),
            FindBarAction::Next,
            icon(icons::ARROW_DOWN_SMALL, palette.icon),
            false,
            count.1 > 0,
        ))
        .child(button(
            "pf-close",
            ui::snap_id!("overlay.page_find.close"),
            Key::EditorFindBarClose.t(locale),
            FindBarAction::Close,
            icon(icons::CLOSE, palette.icon),
            false,
            true,
        ));
    let mut panel = panel.child(row);
    if let Some(replacement) = replacement {
        let focused = replacement.read(cx).focus.is_focused(window);
        let field = input_field(
            replacement,
            "pf-replacement",
            ui::snap_id!("overlay.page_find.replacement"),
            Key::EditorFindBarReplaceWith.t(locale),
            palette,
            cx,
        );
        let replace_button = |id: &'static str, snapshot: SnapshotId, label, action| {
            let dispatch = dispatch.clone();
            div()
                .id(id)
                .flex_none()
                .px(px(6.0))
                .py(px(5.0))
                .whitespace_nowrap()
                .rounded(px(4.0))
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .when(count.1 == 0, |el| el.opacity(0.38))
                .when(count.1 > 0, |el| {
                    let hover = palette.hover;
                    el.cursor_pointer()
                        .hover(move |style| style.bg(hover))
                        .on_click(move |_, window, cx| dispatch(action, window, cx))
                })
                .snapshot(snapshot, Some(PANEL))
                .snapshot_text(label)
                .child(label)
        };
        panel = panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pb(px(7.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .px(px(5.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if focused {
                                palette.focus_ring
                            } else {
                                palette.border
                            })
                            .child(field),
                    )
                    .child(replace_button(
                        "pf-replace",
                        ui::snap_id!("overlay.page_find.replace"),
                        Key::EditorFindBarReplace.t(locale),
                        FindBarAction::Replace,
                    ))
                    .child(replace_button(
                        "pf-replace-all",
                        ui::snap_id!("overlay.page_find.replace_all"),
                        Key::EditorFindBarReplaceAll.t(locale),
                        FindBarAction::ReplaceAll,
                    )),
            )
            .when(!layout.status.is_empty(), |el| {
                el.child(
                    div()
                        .pb(px(7.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .snapshot(
                            ui::snap_id!("overlay.page_find.replace_status"),
                            Some(PANEL),
                        )
                        .snapshot_text(layout.status.as_str())
                        .child(layout.status),
                )
            });
    }
    panel.into_any_element()
}

fn input_field(
    input: Entity<FindBarInput>,
    id: &'static str,
    snapshot: SnapshotId,
    placeholder: &'static str,
    palette: &Palette,
    cx: &ui::App,
) -> AnyElement {
    let state = input.read(cx);
    let focus = state.focus.clone();
    let shown: ui::SharedString = state.field.text().into();
    let text = shown.clone();
    let palette = *palette;
    let paint_input = input.clone();
    let click_input = input.clone();
    let register_focus = focus.clone();
    let keys = input.clone();
    div()
        .id(id)
        .flex_1()
        .min_w(px(0.0))
        .track_focus(&focus)
        .cursor(ui::CursorStyle::IBeam)
        .text_size(px(FONT_SIZE))
        .on_key_down(move |event, window, cx| {
            keys.update(cx, |state, cx| state.key_down(event, window, cx));
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            click_input.update(cx, |state, cx| {
                if state.focus.is_focused(window)
                    && let Some(geometry) = &state.geometry
                {
                    let index = geometry.index_at(event.position.x);
                    state.field.select(index..index);
                }
                state.focus.focus(window, cx);
                cx.notify();
            });
            cx.stop_propagation();
        })
        .child(
            canvas(
                move |bounds, window, cx| {
                    let state = paint_input.read(cx);
                    let room = f32::from(bounds.size.width).max(1.0);
                    let styled = paint_single_line_input_inner_sized(
                        &state.field,
                        &text,
                        SingleLineInputSpec {
                            text_room: room,
                            inner_height: 30.0,
                            caret_height: 18.0,
                            caret_top: 6.0,
                            placeholder,
                            focused: state.focus.is_focused(window),
                        },
                        FONT_SIZE,
                        &palette,
                        window,
                    );
                    let (selection, reversed) = state.field.shown_selection();
                    let caret = if reversed {
                        selection.start
                    } else {
                        selection.end
                    };
                    let line = Rc::new(styled.line);
                    let caret_x = line.x_for_index(utf16_to_byte(&text, caret));
                    let scroll = single_line_scroll_x(line.width().into(), caret_x.into(), room);
                    paint_input.update(cx, |state, _| {
                        state.geometry = Some(InputGeometry {
                            bounds,
                            line,
                            scroll,
                        });
                    });
                    let mut inner = styled.inner.into_any_element();
                    inner.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                    (paint_input, inner)
                },
                move |bounds, (entity, mut inner), window, cx| {
                    inner.paint(window, cx);
                    window.handle_input(
                        &register_focus,
                        ElementInputHandler::new(bounds, entity),
                        cx,
                    );
                },
            )
            .w_full()
            .h(px(30.0)),
        )
        .snapshot(snapshot, Some(PANEL))
        .snapshot_text(shown.as_str())
        .into_any_element()
}

fn icon(icon: icons::IconDef, color: ui::Hsla) -> AnyElement {
    svg()
        .data(icon.svg.as_bytes())
        .text_color(color)
        .size(px(18.0))
        .flex_none()
        .into_any_element()
}
