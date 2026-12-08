mod header;

use std::{ops::Range, rc::Rc};

use ui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementInputHandler, EntityInputHandler,
    FocusHandle, IntoElement, KeyDownEvent, MouseButton, Pixels, Point, ShapedLine, SharedString,
    UTF16Selection, Window, canvas, div, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, FormFactor},
    inline_input::{utf16_len, utf16_to_byte},
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};

use super::{
    CalloutAction, OverlayEvent, OverlayHost, OverlayScene, POPOVER_BORDER, POPOVER_EDGE_MARGIN,
    Placement, TOOLBAR_RADIUS, icon, place, place_popover,
};
use super::{
    LinkBar, SingleLineInputSpec, data::matching_emoji, paint_single_line_input_inner_sized,
    single_line_scroll_x,
};

const PICKER_ID: &str = "overlay.callout_icon_picker";
const PAD: f32 = 8.0;
const COMPACT_PAD: f32 = 2.0;
const SEARCH_PAD: f32 = 8.0;
const GAP: f32 = 4.0;
const SCROLL_GUTTER: f32 = 6.0;
const ICON_SIZE: f32 = 16.0;
const SEARCH_FONT: f32 = 13.0;
const SEARCH_CARET_HEIGHT: f32 = 16.0;

pub(super) struct PickerPanel<V: OverlayHost> {
    pub rect: FlowRect,
    toolbar: FlowRect,
    trigger: FlowRect,
    block_id: String,
    current_icon: String,
    glyph_color: Option<String>,
    scope: (u64, u64),
    palette: Palette,
    columns: usize,
    tile: f32,
    field_height: f32,
    grid_height: f32,
    pad: f32,
    view: ui::WeakEntity<V>,
    doc_id: String,
}

impl<V: OverlayHost> PickerPanel<V> {
    pub(super) fn new(
        toolbar: FlowRect,
        block_world: FlowRect,
        block_id: String,
        current_icon: String,
        scope: (u64, u64),
        scene: &OverlayScene<'_>,
        palette: Palette,
        cx: &Context<V>,
    ) -> Self {
        let desktop = scene.form_factor == FormFactor::Desktop;
        let touch = scene.is_touch || !desktop;
        let mut viewport = scene.popover_viewport();
        let trigger_world = if desktop {
            FlowRect::new(block_world.x + 8.0, block_world.y + 8.0, 28.0, 28.0)
        } else {
            FlowRect::new(block_world.x, block_world.y, 44.0, 44.0)
        };
        let trigger = scene.world_to_screen(&trigger_world);
        let (tile, field_height, max_columns) = if touch {
            (44.0, 44.0, 6)
        } else {
            (32.0, 32.0, 7)
        };
        let step = tile + GAP;
        let regular_chrome = 2.0 * (PAD + POPOVER_BORDER);
        let compact = touch
            && viewport.h - 2.0 * POPOVER_EDGE_MARGIN
                < regular_chrome + field_height + 2.0 * tile + 2.0 * GAP;
        let pad = if compact { COMPACT_PAD } else { PAD };
        let chrome = 2.0 * (pad + POPOVER_BORDER);
        let fixed_h = chrome + 2.0 * field_height + 2.0 * GAP;
        if compact && viewport.h < fixed_h + tile + 2.0 * POPOVER_EDGE_MARGIN {
            // Use the full space above the keyboard if the editor bars leave too little room.
            viewport.y = 0.0;
            viewport.h = (scene.window.1 - scene.bottom_inset.max(0.0)).max(0.0);
        }
        let height_budget = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
        let grid_height = (4.0 * step - GAP).min((height_budget - fixed_h).max(0.0));
        let max_width = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
        let columns =
            (((max_width - chrome - SCROLL_GUTTER + GAP) / step) as usize).clamp(1, max_columns);
        let width = (columns as f32 * step - GAP + chrome + SCROLL_GUTTER).min(max_width);
        let placement = if touch {
            Placement::Above
        } else {
            Placement::BelowStart
        };
        let mut anchor = if touch { toolbar } else { trigger };
        if !touch && scene.direction.is_rtl() {
            anchor.x = anchor.right() - width;
        }
        let mut rect = place_popover(
            anchor,
            (width, (fixed_h + grid_height).min(height_budget)),
            viewport,
            placement,
            GAP,
            POPOVER_EDGE_MARGIN,
        )
        .rect;
        rect.y = rect
            .y
            .min((viewport.bottom() - POPOVER_EDGE_MARGIN - rect.h).floor());
        let glyph_color = scene
            .snapshot
            .block(&block_id)
            .and_then(|block| block.props.get("prop:icon"))
            .filter(|icon| icon.get("type").and_then(|ty| ty.as_str()) == Some("affine-icon"))
            .and_then(|icon| icon.get("color").and_then(|color| color.as_str()))
            .filter(|color| !color.trim().is_empty())
            .map(str::to_owned);
        Self {
            rect,
            toolbar: toolbar.translated(scene.pane_origin.x.into(), scene.pane_origin.y.into()),
            trigger: trigger.translated(scene.pane_origin.x.into(), scene.pane_origin.y.into()),
            block_id,
            current_icon,
            glyph_color,
            scope,
            palette,
            columns,
            tile,
            field_height,
            grid_height,
            pad,
            view: cx.weak_entity(),
            doc_id: scene.snapshot.doc_id.clone(),
        }
    }

    fn select(&self, item: PickerItem) -> OverlayEvent {
        OverlayEvent::CalloutAction {
            block_id: self.block_id.clone(),
            action: match item {
                PickerItem::Emoji(unicode) => CalloutAction::SetIcon(unicode.to_owned()),
                PickerItem::Glyph(glyph) => CalloutAction::SetGlyph {
                    name: glyph.name,
                    color: self.glyph_color.clone(),
                },
            },
        }
    }
}

#[derive(Clone, Copy)]
enum PickerItem {
    Emoji(&'static str),
    Glyph(&'static ui_tokens::icons::IconDef),
}

impl PickerItem {
    fn label(self) -> &'static str {
        match self {
            Self::Emoji(unicode) => unicode,
            Self::Glyph(glyph) => glyph.name.strip_suffix("Icon").unwrap_or(glyph.name),
        }
    }
}

fn matching_icons(query: &str) -> impl Iterator<Item = (usize, PickerItem)> {
    use ui_tokens::icons;
    let query = query.trim().to_ascii_lowercase();
    [
        &icons::INFORMATION,
        &icons::WARNING,
        &icons::QUOTE,
        &icons::DONE,
        &icons::TODAY,
        &icons::FOLDER,
        &icons::PAGE,
        &icons::LINK,
        &icons::EDIT,
        &icons::PALETTE,
        &icons::SEARCH,
        &icons::SMILE_SOLID,
    ]
    .into_iter()
    .map(PickerItem::Glyph)
    .enumerate()
    .filter(move |(_, item)| item.label().to_ascii_lowercase().contains(&query))
}

struct SearchHitTest {
    bounds: Bounds<Pixels>,
    line: ShapedLine,
    scroll_x: f32,
}

impl SearchHitTest {
    fn index_at_x(&self, x: Pixels) -> usize {
        let byte = self
            .line
            .closest_index_for_x(x - self.bounds.origin.x + px(self.scroll_x));
        utf16_len(&self.line.text[..byte])
    }
}

struct PickerState {
    field: LinkBar,
    search_hit_test: Option<SearchHitTest>,
    show_icons: bool,
    scroll_y: f32,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

impl PickerState {
    fn finish(&self, window: &mut Window, cx: &mut App) {
        if self.focus.is_focused(window) {
            if let Some(focus) = &self.previous_focus {
                focus.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.scroll_y = 0.0;
        cx.notify();
    }

    fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let secondary = modifiers.secondary(cx);
        let key = stroke.key.as_str();
        if event.prefer_character_input {
            return false;
        }

        if key == "escape" && self.field.composing() {
            self.field.cancel_preedit();
            self.changed(cx);
        } else if secondary && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.field.replace(None, &text);
                self.changed(cx);
            }
        } else if secondary && matches!(key, "c" | "x") {
            let selected = self.field.selected_text();
            if !selected.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
                if key == "x" {
                    self.field.replace(None, "");
                    self.changed(cx);
                }
            }
        } else if let Some(splice) = self
            .field
            .input
            .key_with_modifiers(key, &modifiers, secondary)
        {
            if splice.is_some() {
                self.changed(cx);
            } else {
                cx.notify();
            }
        } else if !secondary && stroke.key_char.is_some() {
            return false;
        }
        window.notify_text_input_changed(&self.focus);
        window.notify_text_selection_changed(&self.focus);
        true
    }
}

impl<V: OverlayHost> PickerPanel<V> {
    fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let view = self.view.clone();
        let doc_id = self.doc_id.clone();
        let block_id = self.block_id.clone();
        let scope @ (generation, open_seq) = self.scope;
        let source = view
            .read_with(cx, |view, _| view.block_url(&doc_id, &block_id))
            .ok();
        let picker_id = SharedString::from(format!(
            "callout-picker-{}",
            source.as_deref().unwrap_or_default()
        ));
        let state = window.use_keyed_state(picker_id.clone(), cx, |window, cx| {
            let previous_focus = window.focused(cx);
            let focus = cx.focus_handle();
            let handle = window.window_handle();
            cx.on_release(move |state: &mut PickerState, cx| {
                let focus = state.focus.clone();
                let previous = state.previous_focus.clone();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        if focus.is_focused(window) {
                            if let Some(previous) = previous {
                                previous.focus(window, cx);
                            } else {
                                window.blur(cx);
                            }
                        }
                    });
                });
            })
            .detach();
            focus.focus(window, cx);
            PickerState {
                field: LinkBar::default(),
                search_hit_test: None,
                show_icons: false,
                scroll_y: 0.0,
                focus,
                previous_focus,
            }
        });
        let action_state = state.clone();
        let dispatch = Rc::new(
            move |event: &OverlayEvent, window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| {
                    if view.callout_picker_target_is_current(scope, &doc_id, &block_id) {
                        action_state.update(cx, |state, cx| state.finish(window, cx));
                        view.dispatch_overlay(event.clone(), window, cx);
                    }
                });
            },
        );
        let search = state.read(cx);
        let focus = state.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        let palette = self.palette;
        let hover = palette.hover;
        let mut emoji_font = ui::font(FONT_SANS);
        emoji_font.fallbacks = Some(crate::default_font_fallbacks());
        let shown: SharedString = search.field.text().into();
        let matches: Vec<_> = if search.show_icons {
            matching_icons(&shown).collect()
        } else {
            matching_emoji(&shown)
                .map(|(index, emoji)| (index, PickerItem::Emoji(emoji)))
                .collect()
        };
        let show_icons = search.show_icons;
        let first = matches.first().map(|&(_, item)| self.select(item));
        let input_width = self.rect.w - 2.0 * (self.pad + POPOVER_BORDER);
        let text_room =
            (input_width - 2.0 * (SEARCH_PAD + POPOVER_BORDER) - ICON_SIZE - GAP).max(0.0);
        let input_height = self.field_height - 2.0 * POPOVER_BORDER;
        let input_layout = paint_single_line_input_inner_sized(
            &search.field,
            &shown,
            SingleLineInputSpec {
                text_room,
                inner_height: input_height,
                caret_height: SEARCH_CARET_HEIGHT,
                caret_top: (input_height - SEARCH_CARET_HEIGHT) * 0.5,
                placeholder: if show_icons {
                    "Search icons"
                } else {
                    "Search emoji"
                },
                focused,
            },
            SEARCH_FONT,
            &palette,
            window,
        );
        let inner = input_layout.inner;
        let line = input_layout.line;
        let (selection, reversed) = search.field.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let caret_x = line.x_for_index(utf16_to_byte(&shown, caret));
        let scroll_x = single_line_scroll_x(line.width().into(), caret_x.into(), text_room);
        let input_state = state.clone();
        let click_state = state.clone();
        let input_focus = focus.clone();
        let click_focus = focus.clone();
        let input = div()
            .id("callout-emoji-search")
            .relative()
            .flex_none()
            .w(px(input_width))
            .h(px(self.field_height))
            .px(px(SEARCH_PAD))
            .gap(px(GAP))
            .rounded(px(4.0))
            .bg(palette.background)
            .border_1()
            .border_color(if focused {
                palette.brand
            } else {
                palette.border
            })
            .flex()
            .items_center()
            .overflow_hidden()
            .text_size(px(SEARCH_FONT))
            .cursor(CursorStyle::IBeam)
            .on_click(move |event, window, cx| {
                click_focus.focus(window, cx);
                click_state.update(cx, |state, cx| {
                    if let Some(hit_test) = &state.search_hit_test {
                        let index = hit_test.index_at_x(event.position().x);
                        if state.field.composing() {
                            state.field.unmark();
                            state.scroll_y = 0.0;
                        }
                        state.field.select(index..index);
                        window.notify_text_selection_changed(&click_focus);
                        cx.notify();
                    }
                });
                window.request_virtual_keyboard();
            })
            .snapshot("overlay.callout_icon_picker.search", Some(PICKER_ID))
            .snapshot_focused(focused)
            .snapshot_text(shown.clone())
            .child(icon("SearchIcon", ICON_SIZE, palette.text_secondary))
            .child(
                inner.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            input_state.update(cx, |state, _| {
                                state.search_hit_test = Some(SearchHitTest {
                                    bounds,
                                    line,
                                    scroll_x,
                                });
                            });
                            window.handle_input(
                                &input_focus,
                                ElementInputHandler::new(bounds, input_state),
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
            );

        let step = self.tile + GAP;
        let count = matches.len();
        let content_height = (count.div_ceil(self.columns) as f32 * step - GAP).max(0.0);
        let max_scroll = (content_height - self.grid_height).max(0.0);
        let offset = search.scroll_y.min(max_scroll);
        let dispatch_scroll_state = state.clone();
        let mut grid = div()
            .id("callout-emoji-grid")
            .relative()
            .flex_none()
            .h(px(self.grid_height))
            .overflow_hidden();
        for (slot, (index, choice)) in matches.into_iter().enumerate() {
            let y = (slot / self.columns) as f32 * step - offset;
            if y + self.tile <= 0.0 || y >= self.grid_height {
                continue;
            }
            let x = (slot % self.columns) as f32 * step;
            let label = choice.label();
            let selected = self.current_icon == label;
            let event = self.select(choice);
            let item_dispatch = dispatch.clone();
            let mut item = place(FlowRect::new(x, y, self.tile, self.tile))
                .id((
                    if show_icons {
                        "callout-glyph"
                    } else {
                        "callout-emoji"
                    },
                    index,
                ))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(palette.brand.opacity(0.14))
                        .border_1()
                        .border_color(palette.brand)
                })
                .hover(move |s| s.bg(hover))
                .font(emoji_font.clone())
                .text_size(px(if self.tile >= 44.0 { 21.0 } else { 18.0 }))
                .on_click(move |_, window, cx| {
                    item_dispatch(&event, window, cx);
                })
                .child(match choice {
                    PickerItem::Emoji(emoji) => div().child(emoji).into_any_element(),
                    PickerItem::Glyph(glyph) => {
                        icon(glyph.name, 20.0, palette.icon).into_any_element()
                    }
                });
            if y >= 0.0 && y + self.tile <= self.grid_height {
                item = item
                    .snapshot(
                        format_args!(
                            "overlay.callout_icon_picker.{}.{index}",
                            if show_icons { "glyph" } else { "item" }
                        ),
                        Some(PICKER_ID),
                    )
                    .snapshot_focused(selected)
                    .snapshot_text(label);
            }
            grid = grid.child(item);
        }
        if count == 0 {
            let empty = if show_icons {
                "No icons found"
            } else {
                "No emoji found"
            };
            grid = grid.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(SEARCH_FONT))
                    .text_color(palette.text_secondary)
                    .snapshot("overlay.callout_icon_picker.empty", Some(PICKER_ID))
                    .snapshot_text(empty)
                    .child(empty),
            );
        }
        if max_scroll > 0.0 {
            let thumb_h = (self.grid_height * self.grid_height / content_height)
                .max(12.0)
                .min(self.grid_height);
            let y = (self.grid_height - thumb_h) * offset / max_scroll;
            grid = grid.child(
                div()
                    .absolute()
                    .right(px(0.0))
                    .top(px(y))
                    .w(px(3.0))
                    .h(px(thumb_h))
                    .rounded(px(2.0))
                    .bg(palette.text_secondary.opacity(0.4)),
            );
        }

        let remove_dispatch = dispatch.clone();
        let remove_event = self.select(PickerItem::Emoji(""));
        let header = self.header(&state, show_icons, move |_, window, cx| {
            remove_dispatch(&remove_event, window, cx);
        });

        let keys = state.clone();
        let key_dispatch = dispatch.clone();
        let outside_dispatch = dispatch;
        let toolbar = self.toolbar;
        let trigger = self.trigger;
        let panel = self.rect;
        place(panel)
            .id(format!("{picker_id}:{generation}:{open_seq}"))
            .track_focus(&focus)
            .block_mouse_except_scroll()
            .on_scroll(move |event, window, cx| {
                let delta = f32::from(event.delta.pixel_delta(px(step)).y);
                dispatch_scroll_state.update(cx, |state, cx| {
                    let new_offset = (state.scroll_y - delta).clamp(0.0, max_scroll);
                    if state.scroll_y != new_offset {
                        state.scroll_y = new_offset;
                        cx.notify();
                    }
                });
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(move |event, window, cx| {
                let x = f32::from(event.position.x);
                let y = f32::from(event.position.y);
                if !toolbar.contains(x, y) && !trigger.contains(x, y) {
                    outside_dispatch(&OverlayEvent::CloseCalloutIconPicker, window, cx);
                }
            })
            .on_key_down(move |event, window, cx| {
                let event_to_send = match event.keystroke.key.as_str() {
                    "escape" if !keys.read(cx).field.composing() => {
                        Some(&OverlayEvent::CloseCalloutIconPicker)
                    }
                    "enter" if !keys.read(cx).field.composing() => first.as_ref(),
                    _ => None,
                };
                if let Some(event) = event_to_send {
                    key_dispatch(event, window, cx);
                } else if !keys.update(cx, |state, cx| state.key_down(event, window, cx)) {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
            })
            .p(px(self.pad))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(
                palette
                    .theme
                    .shadows("--affine-overlay-panel-shadow")
                    .into(),
            )
            .flex()
            .flex_col()
            .gap(px(GAP))
            .snapshot(PICKER_ID, Some("root.canvas"))
            .child(header)
            .child(input)
            .child(grid)
    }
}

impl<V: OverlayHost> Element for PickerPanel<V> {
    type RequestLayoutState = ui::AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (ui::LayoutId, Self::RequestLayoutState) {
        let mut panel = self.render(window, cx).into_any_element();
        let layout = panel.request_layout(window, cx);
        (layout, panel)
    }

    fn prepaint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: Bounds<Pixels>,
        panel: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        panel.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: Bounds<Pixels>,
        panel: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        panel.paint(window, cx);
    }
}

impl EntityInputHandler for PickerState {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.field.text_for_range(range);
        *adjusted_range = Some(actual);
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
        self.changed(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.replace(range, text);
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.field.mark(range, text, selected);
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let SearchHitTest {
            bounds,
            line,
            scroll_x,
        } = self.search_hit_test.as_ref()?;
        let x_at = |offset| {
            let byte = utf16_to_byte(&line.text, offset);
            (f32::from(line.x_for_index(byte)) - scroll_x).round()
        };
        let start = x_at(range_utf16.start);
        let end = x_at(range_utf16.end);
        let room = f32::from(bounds.size.width);
        let left = start.min(end).clamp(0.0, (room - 1.0).max(0.0));
        let right = start.max(end).clamp((left + 1.0).min(room), room);
        Some(Bounds::new(
            Point::new(
                bounds.origin.x + px(left),
                bounds.origin.y + (bounds.size.height - px(SEARCH_CARET_HEIGHT)) * 0.5,
            ),
            ui::size(px(right - left), px(SEARCH_CARET_HEIGHT)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let hit_test = self.search_hit_test.as_ref()?;
        hit_test
            .bounds
            .contains(&point)
            .then(|| hit_test.index_at_x(point.x))
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(utf16_len(&self.field.text()))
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

#[cfg(test)]
mod tests {
    use ui::{Application, HeadlessPlatform, TextRun, WindowOptions, point, size};

    use super::*;

    #[test]
    fn callout_search_ime_bounds_follow_utf16_ranges_and_scroll() {
        let platform = HeadlessPlatform::new(320, 200, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        app.update(|cx| {
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .expect("open window");
            window
                .update(cx, |_, window, cx| {
                    let state = cx.new(|cx| PickerState {
                        field: LinkBar::default(),
                        search_hit_test: None,
                        show_icons: false,
                        scroll_y: 0.0,
                        focus: cx.focus_handle(),
                        previous_focus: None,
                    });
                    state.update(cx, |state, cx| {
                        for query in ["rocket", "r🚀ocket"] {
                            state.field.replace(None, query);
                            let shown: SharedString = state.field.text().into();
                            let mut font = ui::font(FONT_SANS);
                            font.fallbacks = Some(crate::default_font_fallbacks());
                            let line = window.text_system().shape_line(
                                shown,
                                px(SEARCH_FONT),
                                &[TextRun {
                                    len: query.len(),
                                    font,
                                    color: Default::default(),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                }],
                                None,
                            );
                            let width = f32::from(line.width());
                            let room = if query == "rocket" {
                                200.0
                            } else {
                                width.round() - 3.0
                            };
                            let scroll_x = single_line_scroll_x(width, width, room);
                            let bounds =
                                Bounds::new(point(px(30.0), px(20.0)), size(px(room), px(32.0)));
                            let after_emoji = f32::from(line.x_for_index(5)).round() - scroll_x;
                            state.search_hit_test = Some(SearchHitTest {
                                bounds,
                                line,
                                scroll_x,
                            });
                            let mut ime_bounds = |range| {
                                state
                                    .bounds_for_range(range, bounds, window, cx)
                                    .expect("IME bounds")
                            };
                            let start =
                                Bounds::new(point(px(30.0), px(28.0)), size(px(1.0), px(16.0)));
                            assert_eq!(ime_bounds(0..0), start);
                            if query == "rocket" {
                                let end = ime_bounds(6..6);
                                assert_eq!(end.origin.x, start.origin.x + px(width.round()));
                                assert!(end.origin.x > start.origin.x);
                                assert_eq!(end.size, start.size);
                            } else {
                                assert_eq!(scroll_x, 4.0);
                                assert!(after_emoji > 0.0);
                                let end = ime_bounds(3..3);
                                assert_eq!(end.origin.x, start.origin.x + px(after_emoji));
                                assert_eq!(ime_bounds(1..1), ime_bounds(2..2));
                                assert_eq!(ime_bounds(1..3).right(), end.origin.x);
                                assert_eq!(ime_bounds(8..8).right(), bounds.right());
                            }
                            state.field = LinkBar::default();
                        }
                    });
                })
                .expect("update window");
        });
    }
}
