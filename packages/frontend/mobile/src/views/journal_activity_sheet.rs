//! `Today's activity` of a journal: the documents created and updated on its date, as the
//! `0.27.5` `JournalTodayActivityMenuItem` lists them.

use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::{
    a11y::a11y_bounds_probe_clipped,
    home_model::HomeDocIcon,
    state::{MobileAppState, MobileDocRecord},
};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, row_dir};

/// Accessibility ID of the row of `doc_id` in the `created` or `updated` list.
pub(crate) fn journal_activity_row_id(updated: bool, doc_id: &str) -> String {
    let list = if updated { "updated" } else { "created" };
    format!("mobile.sheet.journal_activity.{list}.{doc_id}")
}

/// Height of the `Created` and `Updated` titles.
pub(crate) const TITLE_H: f32 = 20.0;
/// Height of a document row and of the empty row of a list.
pub(crate) const ROW_H: f32 = 48.0;
/// Gap between the titles and the lists.
pub(crate) const GAP: f32 = 10.0;
/// Border width of a list.
pub(crate) const BORDER: f32 = 1.0;

/// The untrashed documents of `ids`, in the order of `ids`. A document can go to the trash
/// after the sheet read the list.
pub(crate) fn journal_activity_docs<'a>(
    state: &'a MobileAppState,
    ids: &[String],
) -> Vec<&'a MobileDocRecord> {
    ids.iter()
        .filter_map(|id| state.doc_by_id(id))
        .filter(|doc| !doc.trashed)
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_journal_activity_content(
    state: &MobileAppState,
    viewport_h: f32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let viewport = state.sheet_list_viewport(viewport_h);
    let scroll = state.sheet_scroll_y;
    let visible = |top: f32| top >= scroll - 0.5 && top + ROW_H <= scroll + viewport + 0.5;
    let Some(activity) = state.listed_journal_activity() else {
        return div().into_any_element();
    };
    let mut content = div().w_full().flex().flex_col().gap(px(GAP));
    let mut top = 0.0;
    for (updated, ids) in [(false, &activity.created), (true, &activity.updated)] {
        let (title, empty) = if updated {
            (
                Key::MobileShellJournalUpdatedToday.t(locale),
                Key::MobileShellJournalUpdatedEmpty.t(locale),
            )
        } else {
            (
                Key::MobileShellJournalCreatedToday.t(locale),
                Key::MobileShellJournalCreatedEmpty.t(locale),
            )
        };
        content = content.child(
            div()
                .w_full()
                .h(px(TITLE_H))
                .ps(px(4.0), dir)
                .text_size(px(15.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(title),
        );
        top += TITLE_H + GAP + BORDER;
        let mut list = div()
            .w_full()
            .rounded(px(22.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        let docs = journal_activity_docs(state, ids);
        let window = state.sheet_list_window(top, docs.len(), ROW_H, viewport_h);
        list = list.when(window.leading_spacer > 0.0, |list| {
            list.child(div().h(px(window.leading_spacer)).flex_shrink(0.0))
        });
        top += window.leading_spacer;
        for index in window.visible_range {
            let doc = docs[index];
            let icon = HomeDocIcon::from_doc(doc, &state.today_date).icon_def();
            let id = journal_activity_row_id(updated, &doc.id);
            let mut row = row_dir(dir)
                .id(id.clone())
                .relative()
                .h(px(ROW_H))
                .flex_shrink(0.0)
                .ps(px(14.0), dir)
                .pe(px(14.0), dir)
                .gap(px(10.0))
                .when(visible(top), |row| {
                    row.snapshot(
                        ui::snap_id!("{id}"),
                        Some(ui::snap_id!("mobile.sheet.panel")),
                    )
                })
                .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(20.0))
                        .h(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .child(doc.display_title(locale)),
                );
            if index > 0 {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            if accepts_input {
                let doc_id = doc.id.clone();
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_journal_activity(&doc_id, t);
                    cx.notify();
                }));
            }
            list = list.child(row);
            top += ROW_H;
        }
        list = list.when(window.trailing_spacer > 0.0, |list| {
            list.child(div().h(px(window.trailing_spacer)).flex_shrink(0.0))
        });
        top += window.trailing_spacer;
        if docs.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .text_size(px(14.0))
                    .text_color(palette.text_subtle)
                    .align_start_for(dir)
                    .child(empty),
            );
            top += ROW_H;
        }
        content = content.child(list);
        top += BORDER + GAP;
    }
    content.into_any_element()
}

impl MobileShellView {
    pub(super) fn open_today_journal(&mut self, now_ms: f64) -> bool {
        let today = self.state.today_date.clone();
        let reset = self.state.page_session.reset_journal_calendar();
        self.pick_journal_day(&today, now_ms) || reset
    }

    pub(super) fn pick_journal_day(&mut self, date: &str, now_ms: f64) -> bool {
        let Some(shared) = &self.workspace_bridge else {
            return self.state.open_journal_date(date, now_ms);
        };
        let time = self.doc_edit_time_ms(now_ms);
        let mut bridge = shared.lock().unwrap_or_else(|error| error.into_inner());
        match bridge.prepare_journal_date(&mut self.state, date, time) {
            Ok(doc_id) => self.state.show_journal_date(date, doc_id, now_ms),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, audit_frame_snapshot,
        point, prelude::*, px, size,
    };
    use ui_tokens::{ThemeMode, icons};

    use super::journal_activity_row_id;
    use crate::{
        Locale,
        home_model::HomeDocIcon,
        register_mobile_fonts,
        showcase::seed_showcase_state,
        state::{DocMode, JournalActivity, MobileSheet},
        views::MobileShellView,
    };

    #[test]
    fn journal_activity_sheet_renders_distinct_past_today_and_future_journal_icons() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let today = state.today_date.clone();
        let ws = state.active_workspace_mut();
        let mut docs = ws.docs().to_vec();
        assert!(docs.len() >= 3, "showcase needs at least 3 docs");
        let past_id = docs[0].id.clone();
        let today_id = docs[1].id.clone();
        let future_id = docs[2].id.clone();
        docs[0].journal_date = Some("2026-11-24".into());
        docs[0].primary_mode = DocMode::Page;
        docs[1].journal_date = Some("2026-11-25".into());
        docs[1].primary_mode = DocMode::Edgeless;
        docs[2].journal_date = Some("2026-11-26".into());
        docs[2].primary_mode = DocMode::Page;
        for (doc, expected) in [
            (&docs[0], icons::YESTERDAY),
            (&docs[1], icons::TODAY),
            (&docs[2], icons::TOMORROW),
        ] {
            assert_eq!(HomeDocIcon::from_doc(doc, &today).icon_def(), expected);
        }
        let mut probe = docs[0].clone();
        probe.journal_date = None;
        for (mode, expected) in [
            (DocMode::Page, icons::PAGE),
            (DocMode::Edgeless, icons::EDGELESS),
        ] {
            probe.primary_mode = mode;
            assert_eq!(HomeDocIcon::from_doc(&probe, &today).icon_def(), expected);
        }
        *ws.docs_mut() = docs;
        state.open_sheet(MobileSheet::JournalActivity, 0.0);
        state.settle_animations(1_000.0);
        state.page_session.journal_activity = Some(JournalActivity {
            created: vec![past_id.clone(), today_id.clone(), future_id.clone()],
            updated: Vec::new(),
        });

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let slot = Rc::new(RefCell::new(None));
        let win_slot = slot.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let wh = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(390.0), px(844.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .unwrap();
            *win_slot.borrow_mut() = Some(wh);
        });
        let win = slot.borrow_mut().take().unwrap();
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        let (snap, img) = app.update(|cx| {
            win.update(cx, |_, window, _| {
                (
                    window.frame_snapshot().clone(),
                    window.render_to_image().unwrap(),
                )
            })
            .unwrap()
        });
        let violations = audit_frame_snapshot(&snap);
        assert!(violations.is_empty(), "frame violations: {violations:?}");

        let icon_patch = |doc_id: &str| -> Vec<[u8; 4]> {
            let row = snap.elements[&journal_activity_row_id(false, doc_id)].bounds;
            let x0 = (row.x + 14.0).round() as u32;
            let y0 = (row.y + (row.height - 20.0) * 0.5).round() as u32;
            let mut pixels = Vec::with_capacity(400);
            for dy in 0..20 {
                for dx in 0..20 {
                    pixels.push(img.get_pixel(x0 + dx, y0 + dy).0);
                }
            }
            pixels
        };
        let past_px = icon_patch(&past_id);
        let today_px = icon_patch(&today_id);
        let future_px = icon_patch(&future_id);
        assert_ne!(
            past_px, today_px,
            "past and today journal icons must differ"
        );
        assert_ne!(
            today_px, future_px,
            "today and future journal icons must differ"
        );
        assert_ne!(
            past_px, future_px,
            "past and future journal icons must differ"
        );
    }
}
