use std::collections::BTreeSet;

use affine_i18n::Key;
use ui::prelude::FluentBuilder as _;
use ui::{
    App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{HEADER_HEIGHT, MODAL_SNAPSHOT_ID, dates};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{HistoryModalState, view::action_button},
};

pub(super) fn render_timeline(
    shell: &DesktopShellView,
    history: &HistoryModalState,
    width: f32,
    direction: ui::Direction,
    locale: Locale,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> ui::Div {
    let mut rows = Vec::with_capacity(history.entries.len());
    for (idx, entry) in history.entries.iter().enumerate() {
        let selected = history.selected_idx == Some(idx);
        let local = dates::local_time(
            entry.timestamp_ms,
            shell.local_zone.offset_minutes(entry.timestamp_ms),
        );
        let time = local.clock(locale);
        let author = entry
            .editor_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let name = author.unwrap_or(Key::DocHistoryUnnamed.t(locale));
        let row = div()
            .id(("history-entry", idx))
            .snapshot(
                ui::snap_id!("desktop.history.entry.{idx}"),
                Some(ui::snap_id!("desktop.history.timeline")),
            )
            .snapshot_text(ui::snap_id!("{time}\n{name}"))
            .w_full()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .when(!history.restoring, |el| {
                el.cursor_pointer()
                    .hover(move |style| style.bg(palette.hover_color))
                    .on_click(
                        cx.listener(move |shell, _, _, cx| shell.select_history_entry(idx, cx)),
                    )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(time)
                    .when(selected, |row| {
                        row.child("·").child(
                            div()
                                .text_color(palette.accent)
                                .child(Key::DocHistoryDatesCurrent.t(locale)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(avatar(author, entry.editor_avatar_url.as_deref()))
                    .child(div().min_w_0().truncate().child(name.to_owned())),
            );
        rows.push((local.day, idx, row.into_any_element()));
    }

    let more = history.has_more.then(|| {
        action_button(
            "history-load-more",
            if history.loading_list {
                Key::DocHistoryLoading.t(locale)
            } else {
                Key::CollabDiscussionLoadMore.t(locale)
            },
            palette,
            false,
            history.is_busy(),
        )
        .snapshot(ui::snap_id!("desktop.history.load_more"), None)
        .on_click(cx.listener(|shell, _, _, cx| shell.load_more_doc_history(cx)))
        .into_any_element()
    });
    let mut scroll = div()
        .id("history-timeline-scroll")
        .flex_1()
        .min_h_0()
        .pt(px(4.0))
        .pb(px(16.0));
    scroll.style().overflow.y = Some(ui::Overflow::Scroll);
    let today = crate::state::parse_day(&shell.state.today_date);
    affine_client::sort_slice_by(&mut rows, |(a_day, a_idx, _), (b_day, b_idx, _)| {
        (*a_day, *a_idx).cmp(&(*b_day, *b_idx))
    });
    let mut groups: Vec<(i64, Vec<ui::AnyElement>)> = Vec::new();
    for (day, _, row) in rows {
        match groups.last_mut() {
            Some((last_day, group)) if *last_day == day => group.push(row),
            _ => groups.push((day, vec![row])),
        }
    }
    div()
        .snapshot(
            ui::snap_id!("desktop.history.timeline"),
            Some(ui::snap_id!("{MODAL_SNAPSHOT_ID}")),
        )
        .w(px(width))
        .h_full()
        .flex_shrink(0.0)
        .border_start_1(direction)
        .border_color(palette.border)
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(HEADER_HEIGHT))
                .flex_shrink(0.0)
                .px(px(12.0))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(palette.border)
                .text_size(px(14.0))
                .font_weight(FontWeight::BOLD)
                .child(Key::DocHistoryTimelineTitle.t(locale)),
        )
        .child(scroll.child(ui::ViewElement::new(Days {
            generation: history.generation,
            groups,
            today,
            locale,
            palette,
            more,
        })))
}

fn avatar(name: Option<&str>, url: Option<&str>) -> ui::Div {
    let name = name.unwrap_or("");
    let initials = name
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    let hash = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let color = [0x51689b, 0x705189, 0x336a61, 0x875044, 0x805b31][hash as usize % 5];
    let fallback = move || {
        div()
            .size_full()
            .rounded(px(11.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(ui::rgb(color))
            .text_color(ui::rgb(0xffffff))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .child(initials.clone())
            .into_any_element()
    };
    let face = match url.filter(|url| url.starts_with("https://") || url.starts_with("http://")) {
        Some(url) => ui::img(url.to_owned())
            .size_full()
            .rounded(px(11.0))
            .object_fit(ui::ObjectFit::Cover)
            .with_fallback(fallback.clone())
            .with_loading(fallback)
            .into_any_element(),
        None => fallback(),
    };
    div()
        .size(px(22.0))
        .flex_shrink(0.0)
        .rounded(px(11.0))
        .overflow_hidden()
        .child(face)
}

struct Days {
    generation: u64,
    groups: Vec<(i64, Vec<ui::AnyElement>)>,
    today: Option<i64>,
    locale: Locale,
    palette: DesktopPalette,
    more: Option<ui::AnyElement>,
}

impl RenderOnce for Days {
    fn render(mut self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(("history-days", self.generation), app, |_, _| {
            BTreeSet::<i64>::new()
        });
        let palette = self.palette;
        let mut list = div().flex().flex_col().gap(px(8.0)).px(px(8.0));
        let last_day = self.groups.first().map(|(day, _)| *day);
        for (day, rows) in self.groups.into_iter().rev() {
            let collapsed = state.read(app).contains(&day);
            let state = state.clone();
            let label = dates::day_label(day, self.today, self.locale);
            let heading = div()
                .id(("history-day", day as u64))
                .snapshot(
                    ui::snap_id!("desktop.history.day.{day}"),
                    Some(ui::snap_id!("desktop.history.timeline")),
                )
                .snapshot_text(label.clone())
                .h(px(24.0))
                .px(px(4.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(
                    svg()
                        .data(
                            if collapsed {
                                icons::TOGGLE_RIGHT
                            } else {
                                icons::TOGGLE_DOWN
                            }
                            .svg
                            .as_bytes(),
                        )
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                )
                .child(div().min_w_0().truncate().child(label))
                .on_click(move |_, window, app| {
                    state.update(app, |days, _| {
                        if !days.remove(&day) {
                            days.insert(day);
                        }
                    });
                    window.refresh();
                });
            let mut group = div().flex().flex_col().gap(px(8.0)).child(heading);
            if !collapsed {
                group = group.child(
                    div()
                        .relative()
                        .pl(px(24.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .absolute()
                                .left(px(15.5))
                                .top_0()
                                .h_full()
                                .w(px(1.0))
                                .bg(palette.border),
                        )
                        .children(rows)
                        .children((Some(day) == last_day).then(|| self.more.take()).flatten()),
                );
            }
            list = list.child(group);
        }
        list
    }
}
