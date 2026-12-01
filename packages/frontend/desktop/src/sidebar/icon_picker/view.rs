use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    IconPicker,
    catalog::{COLORS, Entry, HANDS, Tab, color_index, entries, recent_entries},
};
use crate::{
    DesktopFlexExt, motion::anchored_overlay::TriggerBounds, sidebar::popover::measure_trigger,
    widgets::single_line_input::consume_key, workbench::page_header::emoji_font,
};

const WIDTH: f32 = 390.0;
const HEIGHT: f32 = 400.0;
const CELL: f32 = 32.0;

impl Render for IconPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.field.core.display_text();
        if query != self.query {
            self.query = query;
            self.selected = None;
            self.scroll = 0.0;
        }
        let width = (f32::from(window.viewport_size().width) - 16.0).clamp(CELL + 24.0, WIDTH);
        let height = (f32::from(window.viewport_size().height) - 16.0).min(HEIGHT);
        let columns = ((width - 24.0) / CELL).floor().max(1.0) as usize;
        let entries: Rc<[Entry]> = entries(self.tab, &self.query, self.skin).into();
        let palette = self.palette;
        let theme = self.theme;
        let locale = Locale::parse(&self.language);
        let prefix = self.prefix;
        let color = self.color.as_str();
        let tint = crate::playground_theme_for(theme)
            .css_color(color)
            .unwrap_or(palette.accent);
        let mut tabs = div().flex().items_center().gap(px(12.0));
        for (tab, text, id) in [
            (Tab::Emoji, Key::DocPageHeaderEmoji.t(locale), "emoji_tab"),
            (Tab::Icons, Key::ShellMenuIcons.t(locale), "icons_tab"),
        ] {
            let selected = tab == self.tab;
            tabs = tabs.child(
                div()
                    .id(id)
                    .snapshot(
                        ui::snap_id!("{prefix}.{id}"),
                        Some(ui::snap_id!("{prefix}")),
                    )
                    .snapshot_text(text)
                    .relative()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(14.0))
                    .text_color(if selected {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .child(text)
                    .children(selected.then(|| {
                        div()
                            .absolute()
                            .bottom(px(0.0))
                            .w_full()
                            .h(px(2.0))
                            .bg(palette.accent)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch(tab);
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            );
        }
        let remove = self.pick.clone();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink(0.0)
            .border_b(px(0.5))
            .border_color(palette.border)
            .child(tabs)
            .child(
                div()
                    .id("remove")
                    .snapshot(
                        ui::snap_id!("{prefix}.remove"),
                        Some(ui::snap_id!("{prefix}")),
                    )
                    .snapshot_text(Key::ShellMenuRemove.t(locale))
                    .rounded(px(4.0))
                    .px(px(6.0))
                    .py(px(3.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .cursor_pointer()
                    .hover(move |style| style.bg(palette.bg_hover))
                    .child(Key::ShellMenuRemove.t(locale))
                    .on_click(move |_, window, app| remove(None, window, app)),
            );

        let field = self.field.present(
            palette,
            &self.focus,
            cx,
            |input| {
                div()
                    .id("search")
                    .snapshot(
                        ui::snap_id!("{prefix}.search"),
                        Some(ui::snap_id!("{prefix}")),
                    )
                    .h(px(32.0))
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .overflow_hidden()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_canvas)
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .gap(px(6.0))
                    .child(
                        svg()
                            .data(icons::SEARCH.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_secondary),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h(px(20.0))
                            .child(input.absolute().inset_0()),
                    )
            },
            |this| &mut this.field,
            false,
        );
        let mut search = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink(0.0)
            .child(field);
        let control_bounds = TriggerBounds::default();
        let (trigger_id, trigger_label, preview) = match self.tab {
            Tab::Icons => (
                "color",
                Key::ShellMenuChooseColor.t(locale),
                div()
                    .size(px(14.0))
                    .rounded(px(7.0))
                    .bg(tint)
                    .into_any_element(),
            ),
            Tab::Emoji => (
                "skin",
                Key::ShellMenuSkinTone.t(locale),
                emoji(HANDS[self.skin].into(), palette.text_primary),
            ),
        };
        search = search.child(
            div()
                .id(trigger_id)
                .snapshot(
                    ui::snap_id!("{prefix}.{trigger_id}"),
                    Some(ui::snap_id!("{prefix}")),
                )
                .snapshot_text(trigger_label)
                .relative()
                .child(measure_trigger(control_bounds.clone()))
                .size(px(32.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(palette.bg_hover))
                .child(preview)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette_open = !this.palette_open;
                    cx.notify();
                })),
        );
        let swatches = self.palette_open.then(|| self.swatches(control_bounds, cx));

        let recent = recent_entries(self.tab, cx);
        let recent_height = if recent.is_empty() {
            0.0
        } else {
            recent.len().div_ceil(columns) as f32 * CELL + 28.0
        };
        let recent = (!recent.is_empty()).then(|| {
            let mut group = div()
                .id("recent")
                .snapshot(
                    ui::snap_id!("{prefix}.recent"),
                    Some(ui::snap_id!("{prefix}")),
                )
                .flex_shrink(0.0)
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(20.0))
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(Key::ShellMenuRecent.t(locale)),
                );
            for (row, chunk) in recent.chunks(columns).enumerate() {
                let mut line = div().flex().h(px(CELL));
                for (column, item) in chunk.iter().enumerate() {
                    let index = row * columns + column;
                    line = line.child(self.cell(item, index, true, tint));
                }
                group = group.child(line);
            }
            group
        });
        let icons_header = (self.tab == Tab::Icons && !entries.is_empty()).then(|| {
            div()
                .h(px(30.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(Key::ShellMenuIcons.t(locale))
        });
        let header_height = if icons_header.is_some() { 30.0 } else { 0.0 };
        let height_for_results = (height - 108.0 - recent_height - header_height).max(0.0);
        let row_count = entries.len().div_ceil(columns);
        let max_scroll = (row_count as f32 * CELL - height_for_results).max(0.0);
        let offset = self.scroll.clamp(0.0, max_scroll);
        let visible =
            ui_kit::VirtualList::fixed(row_count, CELL).window(height_for_results, offset, CELL);
        let mut grid = div().flex().flex_col();
        for (row_index, row) in entries
            .chunks(columns)
            .enumerate()
            .take(visible.visible_range.end)
            .skip(visible.visible_range.start)
        {
            let mut line = div().flex().flex_shrink(0.0).h(px(CELL));
            for (column, entry) in row.iter().enumerate() {
                line = line.child(self.cell(entry, row_index * columns + column, false, tint));
            }
            grid = grid.child(line);
        }
        if entries.is_empty() {
            grid = grid.child(
                div()
                    .py(px(28.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(Key::DocPageHeaderNoMatchingIcons.t(locale)),
            );
        }
        let results = div()
            .id("results")
            .snapshot(
                ui::snap_id!("{prefix}.results"),
                Some(ui::snap_id!("{prefix}")),
            )
            .relative()
            .h(px(height_for_results))
            .overflow_hidden()
            .child(
                grid.absolute()
                    .top(px(visible.leading_spacer - offset))
                    .w_full(),
            )
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let mut axis = ScrollAxis::new(this.scroll, max_scroll);
                if axis.apply(wheel_delta(event, height_for_results).1) {
                    this.scroll = axis.offset;
                    cx.notify();
                }
                cx.stop_propagation();
            }));
        let weak = cx.weak_entity();
        div()
            .id(prefix)
            .snapshot(
                ui::snap_id!("{prefix}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .relative()
            .w(px(width))
            .h(px(height))
            .p(px(12.0))
            .bg(palette.bg_elevated)
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .occlude()
            .capture_key_down(move |event, window, app| {
                let Ok(action) = weak.update(app, |this, cx| {
                    if this.field.core.composing() || event.keystroke.modifiers.modified() {
                        return None;
                    }
                    let key = event.keystroke.key.as_str();
                    let action = match key {
                        "escape" if this.close_palette() => None,
                        "escape" => Some((None, true)),
                        "enter" => entries
                            .get(this.selected.unwrap_or(0))
                            .map(|entry| (Some(entry.data(&this.color)), false)),
                        "up" | "down" | "left" | "right"
                            if !entries.is_empty()
                                && (matches!(key, "up" | "down") || this.selected.is_some()) =>
                        {
                            let last = entries.len() - 1;
                            let next = match (key, this.selected) {
                                ("up", None) => last,
                                (_, None) => 0,
                                ("up", Some(i)) => i.saturating_sub(columns),
                                ("down", Some(i)) => (i + columns).min(last),
                                ("left", Some(i)) => i.saturating_sub(1),
                                (_, Some(i)) => (i + 1).min(last),
                            };
                            this.selected = Some(next);
                            let top = (next / columns) as f32 * CELL;
                            let min = (top + CELL - height_for_results).max(0.0);
                            this.scroll = this.scroll.clamp(min, top.max(min)).min(max_scroll);
                            None
                        }
                        _ => return None,
                    };
                    consume_key(window, cx);
                    cx.notify();
                    action.map(|(value, dismiss)| {
                        (value, dismiss, this.pick.clone(), this.dismiss.clone())
                    })
                }) else {
                    return;
                };
                if let Some((value, should_dismiss, pick, dismiss)) = action {
                    if should_dismiss {
                        dismiss(window, app);
                    } else {
                        pick(value, window, app);
                    }
                }
            })
            .child(header)
            .child(search)
            .children(recent)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(icons_header)
                    .child(results),
            )
            .children(swatches)
    }
}

impl IconPicker {
    fn cell(&self, entry: &Entry, index: usize, recent: bool, tint: ui::Hsla) -> Stateful<Div> {
        let prefix = self.prefix;
        let palette = self.palette;
        let (snapshot, glyph) = match entry {
            Entry::Emoji(emoji_index, glyph) => {
                let snapshot = if recent {
                    ui::snap_id!("{prefix}.recent.entry.{index}")
                } else if prefix == "desktop.page_header.icon_picker" {
                    ui::snap_id!("desktop.page_header.icon_picker.emoji.{emoji_index}")
                } else {
                    ui::snap_id!("{prefix}.emoji.{emoji_index}")
                };
                (snapshot, emoji(glyph.clone(), palette.text_primary))
            }
            Entry::Icon(icon) => {
                let snapshot = if recent {
                    ui::snap_id!("{prefix}.recent.entry.{index}")
                } else {
                    ui::snap_id!("{prefix}.icon.{}", icon.name)
                };
                (
                    snapshot,
                    svg()
                        .data(icon.svg.as_bytes())
                        .size(px(20.0))
                        .text_color(tint)
                        .into_any_element(),
                )
            }
        };
        let data = entry.data(&self.color);
        let selected =
            (!recent && self.selected == Some(index)) || entry.is_current(self.current.as_ref());
        let pick = self.pick.clone();
        let mut cell = div()
            .id((if recent { "recent_entry" } else { "entry" }, index))
            .snapshot(snapshot, Some(ui::snap_id!("{prefix}")))
            .snapshot_text(data.display_glyph().unwrap_or_default().to_owned())
            .size(px(CELL))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if selected {
                palette.bg_active
            } else {
                ui::transparent_black()
            })
            .hover(move |s| s.bg(palette.bg_hover))
            .child(glyph)
            .on_click(move |_, window, app| pick(Some(data.clone()), window, app));
        if selected && !recent && entry.is_current(self.current.as_ref()) {
            cell = cell.child(div().snapshot(
                ui::snap_id!("{prefix}.current"),
                Some(ui::snap_id!("{prefix}")),
            ));
        }
        cell
    }

    fn swatches(&self, trigger: TriggerBounds, cx: &Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let prefix = self.prefix;
        let tab = self.tab;
        let mut row = div()
            .id("swatches")
            .snapshot(
                ui::snap_id!("{prefix}.swatches"),
                Some(ui::snap_id!("{prefix}")),
            )
            .absolute()
            .right(px(12.0))
            .top(px(89.0))
            .p(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(self.theme, "--affine-menu-shadow"))
            .occlude()
            .on_mouse_down_out(cx.listener(move |this, event: &ui::MouseDownEvent, _, cx| {
                if !trigger
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position))
                    && this.close_palette()
                {
                    cx.notify();
                }
            }));
        let current = match tab {
            Tab::Icons => color_index(&self.color),
            Tab::Emoji => Some(self.skin),
        };
        let options = match tab {
            Tab::Icons => COLORS.as_slice(),
            Tab::Emoji => HANDS.as_slice(),
        };
        for (index, option) in options.iter().enumerate() {
            let icon = match tab {
                Tab::Icons => {
                    let Some(tint) = crate::playground_theme_for(self.theme).css_color(option)
                    else {
                        continue;
                    };
                    div()
                        .size(px(14.0))
                        .rounded(px(7.0))
                        .bg(tint)
                        .into_any_element()
                }
                Tab::Emoji => emoji((*option).into(), palette.text_primary),
            };
            let key = match tab {
                Tab::Icons => "swatch",
                Tab::Emoji => "skin",
            };
            row = row.child(
                div()
                    .id((key, index))
                    .snapshot(
                        ui::snap_id!("{prefix}.{key}.{index}"),
                        Some(ui::snap_id!("{prefix}")),
                    )
                    .size(px(24.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if current == Some(index) {
                        palette.bg_active
                    } else {
                        ui::transparent_black()
                    })
                    .hover(move |s| s.bg(palette.bg_hover))
                    .child(icon)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match tab {
                            Tab::Icons => this.color = COLORS[index].to_owned(),
                            Tab::Emoji => this.skin = index,
                        }
                        this.close_palette();
                        cx.notify();
                    })),
            );
        }
        row
    }
}

fn emoji(glyph: ui::SharedString, color: ui::Hsla) -> AnyElement {
    div()
        .font(emoji_font())
        .text_size(px(22.0))
        .text_color(color)
        .child(glyph)
        .into_any_element()
}
