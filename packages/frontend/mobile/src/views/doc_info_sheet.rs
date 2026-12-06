//! Document dates, tags, breadcrumb, and backlinks.

use affine_client::{BacklinkCompleteness, BreadcrumbAction, BreadcrumbCrumb, ContextState};
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{a11y::a11y_bounds_probe_clipped, state::MobileAppState, strings::MobileStrings};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, format_utc_ms, row_dir};

/// One read-only `(id, icon, label, value)` row of the sheet.
pub(crate) type InfoRow = (&'static str, IconDef, &'static str, String);

/// Time and link rows of the document info of `doc_id`, in display order.
pub(crate) fn doc_info_rows(state: &MobileAppState, doc_id: &str) -> (Vec<InfoRow>, Vec<InfoRow>) {
    let strings = state.locale().strings();
    let mut times = Vec::new();
    if let Some(created) = state.active_workspace().doc_created_ms.get(doc_id) {
        times.push((
            "mobile.sheet.doc_info.created",
            icons::DATE_TIME,
            strings.doc_info_created,
            format_utc_ms(*created),
        ));
    }
    if let Some(doc) = state.doc_by_id(doc_id) {
        times.push((
            "mobile.sheet.doc_info.updated",
            icons::EDIT,
            strings.doc_info_updated,
            format_utc_ms(doc.updated_at_ms),
        ));
    }
    let links = vec![
        (
            "mobile.sheet.doc_info.backlinks",
            icons::LINKED_PAGE,
            strings.backlinks_label,
            state
                .page_session
                .doc_info
                .as_ref()
                .map_or_else(String::new, |info| info.backlinks.items.len().to_string()),
        ),
        (
            "mobile.sheet.doc_info.outgoing_links",
            icons::LINK,
            strings.outgoing_links,
            state.outgoing_link_count(doc_id).to_string(),
        ),
    ];
    (times, links)
}

fn group_box(palette: MobilePalette) -> ui::Div {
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

fn info_row(
    id: String,
    (icon, label, value): (IconDef, &str, String),
    trailing_accent: bool,
    palette: MobilePalette,
    dir: Direction,
    published: bool,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    row_dir(dir)
        .id(id.clone())
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .gap(px(10.0))
        .when(published, |row| {
            row.snapshot(id.clone(), Some("mobile.sheet.panel"))
        })
        .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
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
    viewport_h: f32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    const GAP: f32 = 10.0;
    const HEADING_H: f32 = 18.0;
    const ROW_H: f32 = 44.0;
    const BORDER: f32 = 1.0;
    let compact = viewport_h < 460.0;
    let chrome = if compact { 108.0 } else { 120.0 };
    let max_viewport = (viewport_h - chrome).max(44.0);
    let viewport = if state.sheet_extent.viewport > 0.0 {
        state.sheet_extent.viewport
    } else {
        max_viewport
    };
    let scroll = state.sheet_scroll_y;
    let visible = |top: f32| top >= scroll - 0.5 && top + ROW_H <= scroll + viewport + 0.5;
    let ws_id = state.active_workspace_id().to_string();
    let doc_id = state.page_doc_id().unwrap_or_default().to_string();
    let writable = state.can_write_doc(&ws_id, &doc_id);
    let doc_tags = state
        .doc_by_id(&doc_id)
        .map(|doc| doc.tags.as_slice())
        .unwrap_or_default();
    let heading = |text: &'static str| {
        div()
            .w_full()
            .h(px(HEADING_H))
            .flex_shrink(0.0)
            .ps(px(4.0), dir)
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(text)
    };

    let mut content = div().w_full().flex().flex_col().gap(px(GAP));
    let mut top = 0.0;
    if let Some(info) = state.page_session.doc_info.as_ref() {
        content = content.child(heading(strings.current_trail_heading));
        top += HEADING_H + GAP + BORDER;
        let mut crumbs = group_box(palette);
        for (index, crumb) in info.breadcrumb.crumbs.iter().enumerate() {
            let id = format!("mobile.sheet.doc_info.crumb.{}", crumb.id);
            let label = doc_info_crumb_label(state, crumb);
            let mut row = info_row(
                id,
                (icons::FOLDER, &label, String::new()),
                false,
                palette,
                dir,
                visible(top),
                a11y_bounds,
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
                (icons::FOLDER, strings.location_trail_title, String::new()),
                false,
                palette,
                dir,
                visible(top),
                a11y_bounds,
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
        content = content
            .child(crumbs)
            .child(heading(strings.backlinks_label));
        top += BORDER + GAP + HEADING_H + GAP + BORDER;

        let mut backlinks = group_box(palette);
        for (index, backlink) in info.backlinks.items.iter().enumerate() {
            let title = state.doc_by_id(&backlink.source_doc_id).map_or_else(
                || backlink.source_doc_id.clone(),
                |doc| doc.display_title(state.locale()),
            );
            let mut row = info_row(
                format!("mobile.sheet.backlink.{index}"),
                (icons::LINKED_PAGE, &title, String::new()),
                false,
                palette,
                dir,
                visible(top),
                a11y_bounds,
            );
            if index > 0 {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            if accepts_input {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_doc_info_backlink(index, t);
                    cx.notify();
                }));
            }
            backlinks = backlinks.child(row);
            top += ROW_H;
        }
        if info.backlinks.items.is_empty()
            || info.backlinks.completeness != BacklinkCompleteness::Ready
        {
            let label = strings.backlinks_pill_label(
                state.locale(),
                info.backlinks.items.len(),
                info.backlinks.completeness == BacklinkCompleteness::Ready,
            );
            backlinks = backlinks.child(
                div()
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .align_start_for(dir)
                    .child(label),
            );
            top += ROW_H;
        }
        content = content.child(backlinks);
        top += BORDER + GAP;
    }

    let (times, links) = doc_info_rows(state, &doc_id);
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
                a11y_bounds,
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
    content = content.child(heading(strings.tags));
    top += HEADING_H + GAP + BORDER;
    let mut tags = group_box(palette);
    for (index, (tag_id, name)) in state.active_workspace().tags.iter().enumerate() {
        let selected = doc_tags.contains(tag_id);
        let mut row = info_row(
            doc_info_tag_id(tag_id),
            (
                icons::TAG,
                name,
                if selected { "✓" } else { "" }.to_string(),
            ),
            true,
            palette,
            dir,
            visible(top),
            a11y_bounds,
        );
        if index > 0 {
            row = row.border_t(px(BORDER)).border_color(palette.border);
        }
        if writable && accepts_input {
            let (ws_id, doc_id, tag_id) = (ws_id.clone(), doc_id.clone(), tag_id.clone());
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if this.state.can_write_doc(&ws_id, &doc_id) {
                    this.toggle_doc_tag_action(&ws_id, &doc_id, &tag_id, t);
                }
                cx.notify();
            }));
        }
        tags = tags.child(row);
        top += ROW_H;
    }
    if state.active_workspace().tags.is_empty() {
        tags = tags.child(
            div()
                .w_full()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .px(px(14.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(strings.empty_list_label),
        );
        top += ROW_H;
    }
    content = content.child(tags);
    top += 2.0 * BORDER + GAP;
    let mut link_counts = group_box(palette);
    for (index, (id, icon, label, value)) in links.into_iter().enumerate() {
        let mut row = info_row(
            id.to_string(),
            (icon, label, value),
            false,
            palette,
            dir,
            visible(top),
            a11y_bounds,
        );
        if index > 0 {
            row = row.border_t(px(BORDER)).border_color(palette.border);
        }
        link_counts = link_counts.child(row);
        top += ROW_H;
    }
    content.child(link_counts).into_any_element()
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
        return locale
            .strings()
            .owner_multi_location_label(locale, owner_doc_title, *count);
    }
    crumb.label.clone()
}

/// Accessibility ID of the tag row of `tag_id` in the `Doc Info` sheet.
pub(crate) fn doc_info_tag_id(tag_id: &str) -> String {
    format!("mobile.sheet.doc_info.tag.{tag_id}")
}
