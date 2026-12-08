use std::collections::{BTreeMap, BTreeSet};

use ui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::icons;

use crate::DesktopPalette;

pub(super) fn local_time(ms: i64, offset: i32) -> (i64, String) {
    let minute = ms.div_euclid(60_000) + i64::from(offset);
    let day = minute.div_euclid(1440);
    let clock = minute.rem_euclid(1440);
    (day, format!("{:02}:{:02}", clock / 60, clock % 60))
}

pub(super) struct Days {
    pub(super) generation: u64,
    pub(super) days: BTreeMap<i64, Vec<AnyElement>>,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for Days {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(("history-days", self.generation), app, |_, _| {
            BTreeSet::<i64>::new()
        });
        let palette = self.palette;
        let mut list = div().flex().flex_col().gap(px(8.0));
        for (day, rows) in self.days.into_iter().rev() {
            let collapsed = state.read(app).contains(&day);
            let state = state.clone();
            let (year, month, date) = blocksuite_editor::block_flow::civil_from_days(day);
            let label = format!("{year:04}-{month:02}-{date:02}");
            let heading = div()
                .id(("history-day", day as u64))
                .snapshot(
                    ui::snap_id!("desktop.history.day.{label}"),
                    Some("desktop.history.timeline"),
                )
                .snapshot_text(label.clone())
                .snapshot_focused(!collapsed)
                .h(px(30.0))
                .px(px(6.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    svg()
                        .data(
                            if collapsed {
                                icons::TOGGLE_RIGHT
                            } else {
                                icons::ARROW_DOWN_SMALL
                            }
                            .svg
                            .as_bytes(),
                        )
                        .size(px(16.0))
                        .text_color(palette.text_secondary),
                )
                .child(label)
                .on_click(move |_, window, app| {
                    state.update(app, |days, _| {
                        if !days.remove(&day) {
                            days.insert(day);
                        }
                    });
                    window.refresh();
                });
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(heading)
                    .children((!collapsed).then_some(rows).into_iter().flatten()),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::local_time;

    #[test]
    fn local_day_and_time_use_each_versions_offset() {
        for (ms, offset, expected) in [
            (0, 0, (0, "00:00")),
            (0, -60, (-1, "23:00")),
            (82_800_000, 60, (1, "00:00")),
        ] {
            assert_eq!(local_time(ms, offset), (expected.0, expected.1.to_owned()));
        }
    }
}
