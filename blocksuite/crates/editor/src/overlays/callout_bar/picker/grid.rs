use std::rc::Rc;

use ui::{App, Div, Window, div, prelude::*, px};

use super::{
    FONT_SANS, FlowRect, GAP, Key, OverlayEvent, OverlayHost, PICKER_ID, PickerItem, PickerPanel,
    PickerState, SEARCH_FONT, icon, place,
};

const HEADER: f32 = 22.0;
const ICONS_HEADER: f32 = 30.0;

type Dispatch = Rc<dyn Fn(&OverlayEvent, &mut Window, &mut App)>;

impl<V: OverlayHost> PickerPanel<V> {
    pub(super) fn grid(
        &self,
        matches: Vec<(usize, PickerItem)>,
        recent: Vec<PickerItem>,
        search: &PickerState,
        dispatch: Dispatch,
    ) -> (ui::Stateful<Div>, f32) {
        let step = self.tile + GAP;
        let show_icons = search.show_icons;
        let palette = self.palette;
        let hover = palette.hover;
        let tint = palette
            .theme
            .css_color(
                self.glyph_color
                    .as_deref()
                    .unwrap_or("var(--affine-v2-block-callout-icon-blue)"),
            )
            .unwrap_or(palette.icon);
        let mut emoji_font = ui::font(FONT_SANS);
        emoji_font.fallbacks = Some(crate::default_font_fallbacks());
        let count = matches.len();
        let recent_height = if recent.is_empty() {
            0.0
        } else {
            HEADER + recent.len().div_ceil(self.columns) as f32 * step
        };
        let icons_header = if show_icons && count > 0 {
            ICONS_HEADER
        } else {
            0.0
        };
        let results_top = recent_height + icons_header;
        let results_height = if count == 0 {
            (self.grid_height - recent_height).max(32.0)
        } else {
            count.div_ceil(self.columns) as f32 * step - GAP
        };
        let content_height = results_top + results_height;
        let max_scroll = (content_height - self.grid_height).max(0.0);
        let offset = search.scroll_y.min(max_scroll);
        let mut grid = div()
            .id("callout-emoji-grid")
            .relative()
            .flex_none()
            .h(px(self.grid_height))
            .overflow_hidden();
        if recent_height > 0.0 {
            grid = grid.child(
                place(FlowRect::new(
                    0.0,
                    -offset,
                    self.rect.w - 2.0 * self.pad,
                    HEADER,
                ))
                .flex()
                .items_center()
                .text_size(px(SEARCH_FONT))
                .text_color(palette.text_secondary)
                .child(Key::EditorCalloutIconPickerRecent.t(self.locale)),
            );
        }
        if icons_header > 0.0 {
            grid = grid.child(
                place(FlowRect::new(
                    0.0,
                    recent_height - offset,
                    self.rect.w - 2.0 * self.pad,
                    icons_header,
                ))
                .flex()
                .items_center()
                .text_size(px(SEARCH_FONT))
                .text_color(palette.text_secondary)
                .child(Key::EditorCalloutIconPickerIcons.t(self.locale)),
            );
        }
        let items = recent
            .into_iter()
            .enumerate()
            .map(|(slot, choice)| (true, HEADER, slot, slot, choice))
            .chain(
                matches
                    .into_iter()
                    .enumerate()
                    .map(|(slot, (index, choice))| (false, results_top, slot, index, choice)),
            );
        for (recent, top, slot, index, choice) in items {
            let y = top + (slot / self.columns) as f32 * step - offset;
            if y + self.tile <= 0.0 || y >= self.grid_height {
                continue;
            }
            let x = (slot % self.columns) as f32 * step;
            let label = ui::SharedString::from(choice.label().to_owned());
            let selected = self.current_icon == label.as_ref();
            let event = self.select(choice.clone());
            let item_dispatch = dispatch.clone();
            let mut item = place(FlowRect::new(x, y, self.tile, self.tile))
                .id((
                    if recent {
                        "callout-recent"
                    } else if show_icons {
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
                    PickerItem::Glyph(glyph) => icon(glyph.name, 20.0, tint).into_any_element(),
                });
            if y >= 0.0 && y + self.tile <= self.grid_height {
                item = item
                    .snapshot(
                        ui::snap_id!(
                            "overlay.callout_icon_picker.{}.{index}",
                            if recent {
                                "recent"
                            } else if show_icons {
                                "glyph"
                            } else {
                                "item"
                            }
                        ),
                        Some(ui::snap_id!("{PICKER_ID}")),
                    )
                    .snapshot_focused(selected)
                    .snapshot_text(label);
            }
            grid = grid.child(item);
        }
        if count == 0 {
            let empty = if show_icons {
                Key::EditorCalloutIconPickerNoIcons
            } else {
                Key::EditorCalloutIconPickerNoEmoji
            }
            .t(self.locale);
            grid = grid.child(
                place(FlowRect::new(
                    0.0,
                    recent_height - offset,
                    self.rect.w - 2.0 * self.pad,
                    results_height,
                ))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(SEARCH_FONT))
                .text_color(palette.text_secondary)
                .snapshot(
                    ui::snap_id!("overlay.callout_icon_picker.empty"),
                    Some(ui::snap_id!("{PICKER_ID}")),
                )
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

        (grid, max_scroll)
    }
}
