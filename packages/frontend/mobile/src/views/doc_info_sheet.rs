//! Document dates, tags, breadcrumb, and backlinks.

use affine_client::{BacklinkCompleteness, BreadcrumbAction, BreadcrumbCrumb, ContextState};
use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{LogicalStyled, VirtualList, VirtualWindow};
use ui_tokens::{IconDef, icons};

use crate::locale_format;
use crate::{
    a11y::a11y_bounds_probe_clipped,
    state::{DocMode, MobileAppState, MobileDocRecord, MobileSheet, stored_doc_time},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_info_properties::{BORDER, GAP, HEADING_H},
    format_local_ms, row_dir,
    sheet_motion::{page_banner_h, sheet_scroll_viewport_estimate},
};

impl MobileAppState {
    pub(crate) const BACKLINK_ROW_HEIGHT: f32 = 44.0;

    /// Height of the scroll viewport of the open sheet, or an estimate before it is measured.
    pub(crate) fn sheet_list_viewport(&self, viewport_h: f32) -> f32 {
        if self.sheet_extent.viewport > 0.0 {
            self.sheet_extent.viewport
        } else {
            let sheet = if self.active_sheet == MobileSheet::None {
                self.closing_sheet.unwrap_or(MobileSheet::None)
            } else {
                self.active_sheet
            };
            let banner_h = page_banner_h(self);
            sheet_scroll_viewport_estimate(sheet, viewport_h, self.sheet_safe_top, banner_h)
                .max(Self::BACKLINK_ROW_HEIGHT)
        }
    }

    /// The rows inside the sheet viewport of a list of `rows` rows of `row_h` whose first row
    /// is at content offset `top`. The spacers of the window sum to the rows that it leaves out.
    pub(crate) fn sheet_list_window(
        &self,
        top: f32,
        rows: usize,
        row_h: f32,
        viewport_h: f32,
    ) -> VirtualWindow {
        let viewport = self.sheet_list_viewport(viewport_h);
        let list = VirtualList::fixed(rows, row_h);
        // Intersect the sheet viewport with the list before the list clamps its scroll offset.
        let start = (self.sheet_scroll_y - top).clamp(0.0, list.total_height());
        let end = (self.sheet_scroll_y + viewport - top).clamp(0.0, list.total_height());
        list.window(end - start, start, 0.0)
    }

    /// The backlink rows inside the viewport, when the first backlink row is at content offset
    /// `top`. The view and the accessibility rows give the `top` of their own layout cursor.
    pub(crate) fn doc_info_backlink_window_at(&self, top: f32, viewport_h: f32) -> VirtualWindow {
        let rows = self
            .page_session
            .doc_info
            .as_ref()
            .filter(|info| !info.backlinks_collapsed)
            .map_or(0, |info| info.backlinks.items.len());
        self.sheet_list_window(top, rows, Self::BACKLINK_ROW_HEIGHT, viewport_h)
    }
}

/// One read-only `(id, icon, label, value)` row of the sheet.
pub(crate) type InfoRow = (&'static str, IconDef, &'static str, String);

/// Time rows of the document info of `doc_id`, in display order.
pub(crate) fn doc_info_times(state: &MobileAppState, doc_id: &str) -> Vec<InfoRow> {
    let locale = state.locale();
    let mut times = Vec::new();
    // Early workspaces stored Unix seconds in these millisecond fields.
    let created = state.active_workspace().doc_created_ms.get(doc_id).copied();
    if let Some(created) = created.and_then(stored_doc_time) {
        times.push((
            "mobile.sheet.doc_info.created",
            icons::HISTORY,
            Key::MobileShellDocInfoCreated.t(locale),
            format_local_ms(created, state.utc_offset_minutes),
        ));
    }
    if let Some(updated) = state
        .doc_by_id(doc_id)
        .and_then(|doc| stored_doc_time(doc.updated_at_ms))
    {
        times.push((
            "mobile.sheet.doc_info.updated",
            icons::DATE_TIME,
            Key::MobileShellDocInfoUpdated.t(locale),
            format_local_ms(updated, state.utc_offset_minutes),
        ));
    }
    times
}

fn reference_icon(doc: Option<&MobileDocRecord>, today: &str) -> IconDef {
    let Some(doc) = doc else {
        return icons::LINKED_PAGE;
    };
    if doc.journal_date.is_some() {
        return crate::home_model::HomeDocIcon::from_doc(doc, today).icon_def();
    }
    match doc.primary_mode {
        DocMode::Page => icons::LINKED_PAGE,
        DocMode::Edgeless => icons::LINKED_EDGELESS,
    }
}

/// The `Backlinks` or `Outgoing links` row with its count, and a chevron when it has links to
/// expand or collapse (`expanded`).
#[allow(clippy::too_many_arguments)]
fn links_header(
    id: &str,
    (icon, label): (IconDef, &'static str),
    count: usize,
    expanded: Option<bool>,
    published: bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    let row = info_row(
        id.to_string(),
        (icon, label, count.to_string()),
        false,
        palette,
        dir,
        published,
        Some(a11y_bounds),
    );
    let Some(expanded) = expanded else {
        return row;
    };
    let chevron = if expanded {
        icons::ARROW_UP_SMALL
    } else {
        icons::ARROW_DOWN_SMALL
    };
    row.child(
        svg()
            .data(chevron.svg.as_bytes())
            .w(px(16.0))
            .h(px(16.0))
            .flex_shrink(0.0)
            .text_color(palette.text_secondary),
    )
}

pub(super) fn group_box(palette: MobilePalette) -> ui::Div {
    div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
}

/// Section heading above a group of rows.
pub(super) fn heading(text: &'static str, palette: MobilePalette, dir: Direction) -> ui::Div {
    div()
        .w_full()
        .h(px(HEADING_H))
        .flex_shrink(0.0)
        .ps(px(4.0), dir)
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .align_start_for(dir)
        .child(text)
}

pub(super) fn info_row_frame(
    id: String,
    dir: Direction,
    published: bool,
    a11y_bounds: Option<&A11yBoundsMap>,
) -> ui::Stateful<ui::Div> {
    row_dir(dir)
        .id(id.clone())
        .relative()
        .w_full()
        .h(px(MobileAppState::BACKLINK_ROW_HEIGHT))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .gap(px(10.0))
        .when(published, |row| {
            row.snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
        })
        .when_some(a11y_bounds, |row, bounds| {
            row.child(a11y_bounds_probe_clipped(id, bounds.clone()))
        })
}

pub(super) fn info_row(
    id: String,
    (icon, label, value): (IconDef, &str, String),
    trailing_accent: bool,
    palette: MobilePalette,
    dir: Direction,
    published: bool,
    a11y_bounds: Option<&A11yBoundsMap>,
) -> ui::Stateful<ui::Div> {
    info_row_frame(id, dir, published, a11y_bounds)
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .w(px(18.0))
                .h(px(18.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .overflow_hidden()
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .text_size(px(13.0))
                .text_color(if trailing_accent {
                    palette.accent
                } else {
                    palette.text_secondary
                })
                .child(value),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_doc_info_content(
    state: &MobileAppState,
    (viewport_h, content_width): (f32, f32),
    accepts_input: bool,
    text_focus: (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;
    let viewport = state.sheet_list_viewport(viewport_h);
    let scroll = state.sheet_scroll_y;
    let visible = |top: f32| top >= scroll - 0.5 && top + ROW_H <= scroll + viewport + 0.5;
    let ws_id = state.active_workspace_id().to_string();
    let doc_id = state.page_doc_id().unwrap_or_default().to_string();
    let writable = state.can_edit_doc_properties(&ws_id, &doc_id);
    let doc_tags = state
        .doc_by_id(&doc_id)
        .map(|doc| doc.tags.as_slice())
        .unwrap_or_default();
    let info = state.page_session.doc_info.as_ref();

    let mut content = div().w_full().flex().flex_col().gap(px(GAP));
    let mut top = 0.0;
    if let Some(info) = info {
        content = content.child(heading(
            Key::MobileShellCurrentTrailHeading.t(locale),
            palette,
            dir,
        ));
        top += HEADING_H + GAP + BORDER;
        let mut crumbs = group_box(palette);
        for (index, crumb) in info.breadcrumb.crumbs.iter().enumerate() {
            let id = format!("mobile.sheet.doc_info.crumb.{}", crumb.id);
            let label = doc_info_crumb_label(state, crumb);
            let mut row = info_row(
                id,
                (doc_info_crumb_icon(state, crumb), &label, String::new()),
                false,
                palette,
                dir,
                visible(top),
                Some(a11y_bounds),
            );
            if index > 0 {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            if accepts_input && crumb.action != BreadcrumbAction::None {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_doc_info_crumb(index, t);
                    cx.notify();
                }));
            }
            crumbs = crumbs.child(row);
            top += ROW_H;
        }
        if !info.breadcrumb.crumbs.iter().any(|crumb| crumb.is_switcher) {
            let mut row = info_row(
                "mobile.sheet.doc_info.location_trail".to_string(),
                (
                    icons::FOLDER,
                    Key::MobileShellLocationTrailTitle.t(locale),
                    String::new(),
                ),
                false,
                palette,
                dir,
                visible(top),
                Some(a11y_bounds),
            );
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.open_sheet_from(
                        crate::state::MobileSheet::LocationAndTrail,
                        Some("mobile.page.more_btn"),
                        t,
                    );
                    cx.notify();
                }));
            }
            crumbs = crumbs.child(row);
            top += ROW_H;
        }
        content = content.child(crumbs);
        top += BORDER + GAP;
    }

    let times = doc_info_times(state, &doc_id);
    if !times.is_empty() {
        let mut group = group_box(palette);
        top += BORDER;
        for (index, (id, icon, label, value)) in times.into_iter().enumerate() {
            let mut row = info_row(
                id.to_string(),
                (icon, label, value),
                false,
                palette,
                dir,
                visible(top),
                Some(a11y_bounds),
            );
            if index > 0 {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            group = group.child(row);
            top += ROW_H;
        }
        content = content.child(group);
        top += BORDER + GAP;
    }
    let properties = super::doc_info_properties::render_doc_properties(
        state,
        &ws_id,
        &doc_id,
        doc_tags,
        (writable, accepts_input),
        &visible,
        &mut top,
        text_focus,
        palette,
        dir,
        locale,
        content_width - 2.0 * BORDER,
        a11y_bounds,
        window,
        cx,
    );
    content = content.children(properties);
    content = content.children(super::doc_info_databases::render_database_backlinks(
        state,
        accepts_input,
        &visible,
        &mut top,
        text_focus,
        palette,
        dir,
        locale,
        a11y_bounds,
        window,
        cx,
    ));

    // `Backlinks` and `Outgoing links`, shown only when non-empty (matching `0.27.5` `DocInfoSheet`).
    let targets = state.outgoing_link_targets(&doc_id);
    let has_backlinks = info.is_some_and(|info| !info.backlinks.items.is_empty());
    let has_outgoing = !targets.is_empty();
    if has_backlinks || has_outgoing {
        top += GAP;
    }
    if let Some(info) = info
        && !info.backlinks.items.is_empty()
    {
        let count = info.backlinks.items.len();
        top += BORDER;
        let mut header = links_header(
            DOC_INFO_BACKLINKS_ID,
            (icons::LINKED_PAGE, Key::MobileShellBacklinksLabel.t(locale)),
            count,
            Some(!info.backlinks_collapsed),
            visible(top),
            palette,
            dir,
            a11y_bounds,
        );
        if accepts_input {
            header = header.on_click(cx.listener(|this, _, _, cx| {
                this.state.toggle_doc_info_backlinks();
                cx.notify();
            }));
        }
        let mut backlinks = group_box(palette).child(header);
        top += ROW_H;
        let window = state.doc_info_backlink_window_at(top, viewport_h);
        backlinks = backlinks.when(window.leading_spacer > 0.0, |list| {
            list.child(div().h(px(window.leading_spacer)).flex_shrink(0.0))
        });
        top += window.leading_spacer;
        for index in window.visible_range {
            let backlink = &info.backlinks.items[index];
            let source = state.doc_by_id(&backlink.source_doc_id);
            let title = source.map_or_else(
                || backlink.source_doc_id.clone(),
                |doc| doc.display_title(state.locale()),
            );
            let icon = reference_icon(source, &state.today_date);
            let id = format!("mobile.sheet.backlink.{index}");
            let mut row = info_row(
                id.clone(),
                (icon, &title, String::new()),
                false,
                palette,
                dir,
                false,
                None,
            )
            .ps(px(28.0), dir)
            .border_t(px(BORDER))
            .border_color(palette.border);
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_doc_info_backlink(index, t);
                    cx.notify();
                }));
            }
            // The separator is inside the row. Measure the full hit area, including its border.
            backlinks = backlinks.child(
                div()
                    .relative()
                    .w_full()
                    .h(px(ROW_H))
                    .flex_shrink(0.0)
                    .when(visible(top), |row| {
                        row.snapshot(
                            ui::snap_id!("{id}"),
                            Some(ui::snap_id!("mobile.sheet.panel")),
                        )
                    })
                    .child(row)
                    .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone())),
            );
            top += ROW_H;
        }
        backlinks = backlinks.when(window.trailing_spacer > 0.0, |list| {
            list.child(div().h(px(window.trailing_spacer)).flex_shrink(0.0))
        });
        top += window.trailing_spacer;
        if info.backlinks.completeness != BacklinkCompleteness::Ready {
            let label = locale_format::backlinks_pill_label(state.locale(), count, false);
            backlinks = backlinks.child(
                div()
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .border_t(px(BORDER))
                    .border_color(palette.border)
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(label),
            );
            top += ROW_H;
        }
        content = content.child(backlinks);
        top += BORDER;
        if has_outgoing {
            top += GAP;
        }
    }

    if !targets.is_empty() {
        let collapsed = info.is_none_or(|info| info.outgoing_collapsed);
        top += BORDER;
        let mut header = links_header(
            OUTGOING_LINKS_ID,
            (icons::LINK, Key::MobileShellOutgoingLinks.t(locale)),
            targets.len(),
            Some(!collapsed),
            visible(top),
            palette,
            dir,
            a11y_bounds,
        );
        if accepts_input {
            header = header.on_click(cx.listener(|this, _, _, cx| {
                this.state.toggle_doc_info_outgoing();
                cx.notify();
            }));
        }
        let mut outgoing = group_box(palette).child(header);
        top += ROW_H;
        let rows = if collapsed { 0 } else { targets.len() };
        let window = state.sheet_list_window(top, rows, ROW_H, viewport_h);
        outgoing = outgoing.when(window.leading_spacer > 0.0, |list| {
            list.child(div().h(px(window.leading_spacer)).flex_shrink(0.0))
        });
        top += window.leading_spacer;
        for index in window.visible_range {
            let target = targets[index];
            let icon = reference_icon(Some(target), &state.today_date);
            let mut row = info_row(
                doc_info_outgoing_id(index),
                (icon, &target.display_title(state.locale()), String::new()),
                false,
                palette,
                dir,
                visible(top),
                Some(a11y_bounds),
            )
            .ps(px(28.0), dir)
            .border_t(px(BORDER))
            .border_color(palette.border);
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_doc_info_outgoing(index, t);
                    cx.notify();
                }));
            }
            outgoing = outgoing.child(row);
            top += ROW_H;
        }
        outgoing = outgoing.when(window.trailing_spacer > 0.0, |list| {
            list.child(div().h(px(window.trailing_spacer)).flex_shrink(0.0))
        });
        content = content.child(outgoing);
    }
    let _ = top;
    content.into_any_element()
}

/// Accessibility ID of the `Backlinks` row, which expands and collapses the backlinks.
pub(crate) const DOC_INFO_BACKLINKS_ID: &str = "mobile.sheet.doc_info.backlinks";

/// Accessibility ID of the `Outgoing links` row, which expands and collapses the links.
pub(crate) const OUTGOING_LINKS_ID: &str = "mobile.sheet.doc_info.outgoing_links";

/// Accessibility ID of outgoing link `index` of the expanded `Outgoing links`.
pub(crate) fn doc_info_outgoing_id(index: usize) -> String {
    format!("mobile.sheet.doc_info.outgoing.{index}")
}

/// Icon of a crumb of `Current Trail`: a folder, or the icon of the document for the crumb of the
/// open document (`HomeDocIcon`, so a journal shows its day).
pub(crate) fn doc_info_crumb_icon(state: &MobileAppState, crumb: &BreadcrumbCrumb) -> IconDef {
    let doc = state
        .page_doc_id()
        .filter(|_| crumb.is_current && !crumb.is_switcher)
        .and_then(|doc_id| state.doc_by_id(doc_id));
    doc.map_or(icons::FOLDER, |doc| {
        crate::home_model::HomeDocIcon::from_doc(doc, &state.today_date).icon_def()
    })
}

pub(crate) fn doc_info_crumb_label(state: &MobileAppState, crumb: &BreadcrumbCrumb) -> String {
    if crumb.is_switcher
        && let Some(info) = &state.page_session.doc_info
        && let ContextState::MultiLocation {
            count,
            owner_doc_title,
            ..
        } = &info.breadcrumb.context
    {
        let locale = state.locale();
        return affine_i18n::mobile_doc_info_owner_multi_location(locale, &owner_doc_title, count);
    }
    crumb.label.clone()
}

/// Accessibility ID of the tag row of `tag_id` in the `Doc Info` sheet.
pub(crate) fn doc_info_tag_id(tag_id: &str) -> String {
    format!("mobile.sheet.doc_info.tag.{tag_id}")
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::{DocMode, doc_info_crumb_icon, doc_info_times, icons, reference_icon};
    use crate::{Locale, MobileSheet, showcase::seed_showcase_state};

    #[test]
    fn current_trail_shows_folders_and_the_icon_of_the_open_document() {
        // `(primary mode, journal date, icon of the open document)`.
        for (mode, date, expected) in [
            (DocMode::Page, None, icons::PAGE),
            (DocMode::Edgeless, None, icons::EDGELESS),
            (DocMode::Page, Some("2026-11-24"), icons::YESTERDAY),
            (DocMode::Edgeless, Some("2026-11-25"), icons::TODAY),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let doc = state.active_workspace_mut().doc_mut("doc-arch").unwrap();
            doc.primary_mode = mode;
            doc.journal_date = date.map(str::to_owned);
            state.open_document("doc-arch", 0.0);
            state.open_sheet(MobileSheet::DocInfo, 0.0);
            let crumbs = &state
                .page_session
                .doc_info
                .as_ref()
                .unwrap()
                .breadcrumb
                .crumbs;
            assert!(crumbs.len() >= 2, "{crumbs:?}");
            assert_eq!(crumbs.iter().filter(|crumb| crumb.is_current).count(), 1);
            for crumb in crumbs {
                let icon = if crumb.is_current {
                    expected
                } else {
                    icons::FOLDER
                };
                assert_eq!(
                    doc_info_crumb_icon(&state, crumb),
                    icon,
                    "{mode:?} {date:?} {crumb:?}"
                );
            }
        }
    }

    #[test]
    fn doc_info_dates_and_document_references_select_the_official_icons() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state
            .active_workspace_mut()
            .doc_created_ms
            .insert("doc-arch".into(), 1_763_712_000_000);
        let today = &state.today_date;
        let times = doc_info_times(&state, "doc-arch");
        for (row, expected) in [
            ("mobile.sheet.doc_info.created", icons::HISTORY),
            ("mobile.sheet.doc_info.updated", icons::DATE_TIME),
        ] {
            assert!(
                times
                    .iter()
                    .any(|(id, icon, _, _)| *id == row && *icon == expected),
                "{row}"
            );
        }
        assert_eq!(reference_icon(None, today), icons::LINKED_PAGE);
        let mut doc = state.doc_by_id("doc-sync").unwrap().clone();
        for (mode, date, icon) in [
            (DocMode::Page, None, icons::LINKED_PAGE),
            (DocMode::Edgeless, None, icons::LINKED_EDGELESS),
            (DocMode::Page, Some("2026-11-24"), icons::YESTERDAY),
            (DocMode::Edgeless, Some("2026-11-25"), icons::TODAY),
            (DocMode::Page, Some("2026-11-26"), icons::TOMORROW),
        ] {
            doc.primary_mode = mode;
            doc.journal_date = date.map(str::to_owned);
            assert_eq!(reference_icon(Some(&doc), today), icon);
        }
    }

    #[test]
    fn doc_info_times_read_unix_seconds_and_milliseconds_as_the_same_dates() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        // (stored created time, stored updated time, shown created, shown updated)
        for (created, updated, shown_created, shown_updated) in [
            (
                1_763_712_000,
                1_764_000_900,
                "2025-11-21 08:00",
                "2025-11-24 16:15",
            ),
            (
                1_763_712_000_000,
                1_764_000_900_000,
                "2025-11-21 08:00",
                "2025-11-24 16:15",
            ),
        ] {
            let ws = state.active_workspace_mut();
            ws.doc_created_ms.insert("doc-arch".into(), created);
            if let Some(doc) = ws.doc_mut("doc-arch") {
                doc.updated_at_ms = updated;
            }
            let shown: Vec<String> = doc_info_times(&state, "doc-arch")
                .into_iter()
                .map(|(_, _, _, value)| value)
                .collect();
            assert_eq!(
                shown,
                [shown_created, shown_updated],
                "{created} / {updated}"
            );
        }
    }

    #[test]
    fn doc_info_times_apply_positive_and_negative_utc_offsets_across_day_boundaries() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        // 2025-11-21 02:30 UTC and 2025-11-24 21:45 UTC
        let created_utc = 1_763_692_200_000;
        let updated_utc = 1_764_020_700_000;
        {
            let ws = state.active_workspace_mut();
            ws.doc_created_ms.insert("doc-arch".into(), created_utc);
            if let Some(doc) = ws.doc_mut("doc-arch") {
                doc.updated_at_ms = updated_utc;
            }
        }
        for (offset, expected_created, expected_updated) in [
            (0, "2025-11-21 02:30", "2025-11-24 21:45"),
            (330, "2025-11-21 08:00", "2025-11-25 03:15"),
            (-300, "2025-11-20 21:30", "2025-11-24 16:45"),
        ] {
            state.utc_offset_minutes = offset;
            let shown: Vec<String> = doc_info_times(&state, "doc-arch")
                .into_iter()
                .map(|(_, _, _, value)| value)
                .collect();
            assert_eq!(
                shown,
                [expected_created, expected_updated],
                "offset={offset}"
            );
        }
    }
}
