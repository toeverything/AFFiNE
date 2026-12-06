//! Document grouping and collapsible group headers for `DocsExplorer`.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use affine_store::directory::DocMode;
use blocksuite_editor::{block_flow::civil_from_days, database::parse_date_input_ms};
use ui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, DocRowKey, ExplorerState, LocalZone, normalize_timestamp, resolve_tag_color,
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    STAR_FILLED_SVG, STAR_ICON_SVG,
    doc_store::{
        DesktopDocMeta, DesktopDocStore, DocViews, ExplorerGroupBy, ExplorerPropertySnapshot,
        PageWidth,
    },
    i18n::{Locale, WorkbenchStrings, journal_label, not_journal_label, workbench_for},
};

const DAY_MS: i64 = 86_400_000;
pub(super) const GROUP_HEADER_PREFIX: &str = "\0hdr:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum GroupHeaderIcon {
    None,
    TagDot(u32),
    Favorite(bool),
    Page,
    Edgeless,
    Journal,
    PageWidth,
    Checkbox(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExplorerGroup {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) icon: GroupHeaderIcon,
    pub(super) doc_ids: Vec<String>,
}

fn local_day(ms: i64, zone: &LocalZone) -> i64 {
    let offset_ms = i64::from(zone.offset_minutes(ms)) * 60_000;
    (ms + offset_ms).div_euclid(DAY_MS)
}

fn format_day_key(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    format!("{year:04}-{month:02}-{date:02}")
}

fn format_day_label(day: i64, today_day: Option<i64>, t: &'static WorkbenchStrings) -> String {
    if let Some(today) = today_day {
        if day == today {
            return t.today.into();
        }
        if day + 1 == today {
            return t.yesterday.into();
        }
    }
    format_day_key(day)
}

pub(super) fn group_docs(
    group_by: &ExplorerGroupBy,
    docs: &[&DesktopDocMeta],
    store: &DesktopDocStore,
    props: &ExplorerPropertySnapshot,
    today_date: &str,
    theme: ThemeMode,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let t = workbench_for(locale);
    let today_day = parse_date_input_ms(today_date, &|_| 0).map(|ms| ms.div_euclid(DAY_MS));
    let zone = LocalZone::system();

    match group_by {
        ExplorerGroupBy::CreatedAt | ExplorerGroupBy::UpdatedAt => {
            let is_created = matches!(group_by, ExplorerGroupBy::CreatedAt);
            let mut dated: BTreeMap<i64, Vec<String>> = BTreeMap::new();
            let mut missing: Vec<String> = Vec::new();
            for doc in docs {
                let ts = if is_created {
                    props.created_at_ms.get(&doc.id).copied()
                } else {
                    normalize_timestamp(doc.updated_at_ms)
                };
                if let Some(ms) = ts {
                    let day = local_day(ms, &zone);
                    dated.entry(day).or_default().push(doc.id.clone());
                } else {
                    missing.push(doc.id.clone());
                }
            }
            let mut out: Vec<ExplorerGroup> = dated
                .into_iter()
                .rev()
                .map(|(day, doc_ids)| ExplorerGroup {
                    key: format_day_key(day),
                    label: format_day_label(day, today_day, t),
                    icon: GroupHeaderIcon::None,
                    doc_ids,
                })
                .collect();
            if !missing.is_empty() {
                out.push(ExplorerGroup {
                    key: String::new(),
                    label: if is_created {
                        t.no_date
                    } else {
                        t.never_updated
                    }
                    .into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: missing,
                });
            }
            out
        }
        ExplorerGroupBy::Tags => {
            let views = store.views();
            let mut by_tag: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut untagged: Vec<String> = Vec::new();
            for doc in docs {
                let mut placed = false;
                let mut seen = BTreeSet::new();
                for tag in &doc.tags {
                    if seen.insert(tag.as_str()) {
                        by_tag.entry(tag.clone()).or_default().push(doc.id.clone());
                        placed = true;
                    }
                }
                if !placed {
                    untagged.push(doc.id.clone());
                }
            }
            let mut tagged: Vec<ExplorerGroup> = by_tag
                .into_iter()
                .map(|(tag_id, doc_ids)| {
                    let label = views.tag_label(&tag_id).to_owned();
                    let color = resolve_tag_color(&tag_id, store, theme);
                    ExplorerGroup {
                        key: tag_id,
                        label,
                        icon: GroupHeaderIcon::TagDot(color),
                        doc_ids,
                    }
                })
                .collect();
            tagged.sort_by(|a, b| {
                a.label
                    .to_lowercase()
                    .cmp(&b.label.to_lowercase())
                    .then_with(|| a.key.cmp(&b.key))
            });
            if !untagged.is_empty() {
                tagged.push(ExplorerGroup {
                    key: String::new(),
                    label: t.untagged.into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: untagged,
                });
            }
            tagged
        }
        ExplorerGroupBy::Favourites => {
            let (mut fav, mut rest) = (Vec::new(), Vec::new());
            for doc in docs {
                if doc.is_favorite {
                    fav.push(doc.id.clone());
                } else {
                    rest.push(doc.id.clone());
                }
            }
            let mut out = Vec::new();
            if !fav.is_empty() {
                out.push(ExplorerGroup {
                    key: "true".into(),
                    label: t.favourited.into(),
                    icon: GroupHeaderIcon::Favorite(true),
                    doc_ids: fav,
                });
            }
            if !rest.is_empty() {
                out.push(ExplorerGroup {
                    key: "false".into(),
                    label: t.not_favourited.into(),
                    icon: GroupHeaderIcon::Favorite(false),
                    doc_ids: rest,
                });
            }
            out
        }
        ExplorerGroupBy::DocPrimaryMode => {
            let (mut page, mut edgeless) = (Vec::new(), Vec::new());
            for doc in docs {
                match doc.default_mode {
                    DocMode::Page => page.push(doc.id.clone()),
                    DocMode::Edgeless => edgeless.push(doc.id.clone()),
                }
            }
            let mut out = Vec::new();
            if !page.is_empty() {
                out.push(ExplorerGroup {
                    key: "page".into(),
                    label: t.page.into(),
                    icon: GroupHeaderIcon::Page,
                    doc_ids: page,
                });
            }
            if !edgeless.is_empty() {
                out.push(ExplorerGroup {
                    key: "edgeless".into(),
                    label: t.edgeless.into(),
                    icon: GroupHeaderIcon::Edgeless,
                    doc_ids: edgeless,
                });
            }
            out
        }
        ExplorerGroupBy::PageWidth => {
            let (mut full, mut standard) = (Vec::new(), Vec::new());
            for doc in docs {
                match doc.page_width {
                    Some(PageWidth::Full) => full.push(doc.id.clone()),
                    _ => standard.push(doc.id.clone()),
                }
            }
            let mut out = Vec::new();
            if !full.is_empty() {
                out.push(ExplorerGroup {
                    key: "fullWidth".into(),
                    label: t.full_width.into(),
                    icon: GroupHeaderIcon::PageWidth,
                    doc_ids: full,
                });
            }
            if !standard.is_empty() {
                out.push(ExplorerGroup {
                    key: "standard".into(),
                    label: t.standard_width.into(),
                    icon: GroupHeaderIcon::PageWidth,
                    doc_ids: standard,
                });
            }
            out
        }
        ExplorerGroupBy::Journal => {
            let (mut journals, mut other) = (Vec::new(), Vec::new());
            for doc in docs {
                if doc.journal_date.is_some() {
                    journals.push(doc.id.clone());
                } else {
                    other.push(doc.id.clone());
                }
            }
            let mut out = Vec::new();
            if !journals.is_empty() {
                out.push(ExplorerGroup {
                    key: "true".into(),
                    label: journal_label(locale).into(),
                    icon: GroupHeaderIcon::Journal,
                    doc_ids: journals,
                });
            }
            if !other.is_empty() {
                out.push(ExplorerGroup {
                    key: "false".into(),
                    label: not_journal_label(locale).into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: other,
                });
            }
            out
        }
        ExplorerGroupBy::Property(prop_id) => {
            let prop_type = props
                .custom_defs
                .iter()
                .find(|d| &d.id == prop_id)
                .map(|d| d.property_type.as_str())
                .unwrap_or("text");
            if prop_type == "checkbox" {
                let (mut checked, mut unchecked) = (Vec::new(), Vec::new());
                for doc in docs {
                    let is_true = props
                        .custom_values
                        .get(&doc.id)
                        .and_then(|map| map.get(prop_id))
                        .is_some_and(|v| v == "true");
                    if is_true {
                        checked.push(doc.id.clone());
                    } else {
                        unchecked.push(doc.id.clone());
                    }
                }
                let mut out = Vec::new();
                if !checked.is_empty() {
                    out.push(ExplorerGroup {
                        key: "true".into(),
                        label: t.checked.into(),
                        icon: GroupHeaderIcon::Checkbox(true),
                        doc_ids: checked,
                    });
                }
                if !unchecked.is_empty() {
                    out.push(ExplorerGroup {
                        key: "false".into(),
                        label: t.unchecked.into(),
                        icon: GroupHeaderIcon::Checkbox(false),
                        doc_ids: unchecked,
                    });
                }
                return out;
            }
            let mut buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut empty = Vec::new();
            for doc in docs {
                if let Some(val) = props
                    .custom_values
                    .get(&doc.id)
                    .and_then(|map| map.get(prop_id))
                    .filter(|s| !s.is_empty())
                {
                    buckets.entry(val.clone()).or_default().push(doc.id.clone());
                } else {
                    empty.push(doc.id.clone());
                }
            }
            let mut out: Vec<ExplorerGroup> = buckets
                .into_iter()
                .map(|(val, doc_ids)| ExplorerGroup {
                    key: val.clone(),
                    label: val,
                    icon: GroupHeaderIcon::None,
                    doc_ids,
                })
                .collect();
            if prop_type == "number" {
                out.sort_by(|a, b| match (a.key.parse::<f64>(), b.key.parse::<f64>()) {
                    (Ok(na), Ok(nb)) => na.total_cmp(&nb).then_with(|| a.key.cmp(&b.key)),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => a.key.cmp(&b.key),
                });
            }
            if !empty.is_empty() {
                out.push(ExplorerGroup {
                    key: String::new(),
                    label: t.no_value.into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: empty,
                });
            }
            out
        }
    }
}

pub(super) fn build_grouped_row_keys(
    groups: &[ExplorerGroup],
    docs_by_id: &BTreeMap<&str, &DesktopDocMeta>,
    views: &DocViews,
    collapsed: &BTreeSet<String>,
    (selecting, selected): (bool, &BTreeSet<String>),
) -> Vec<DocRowKey> {
    let mut keys = Vec::new();
    for group in groups {
        let is_collapsed = collapsed.contains(&group.key);
        let selected_count = if selecting {
            group
                .doc_ids
                .iter()
                .filter(|id| selected.contains(*id))
                .count()
        } else {
            0
        };
        let header_meta = DesktopDocMeta {
            id: format!("{GROUP_HEADER_PREFIX}{}", group.key),
            title: group.label.clone(),
            summary: format!(
                "{is_collapsed}:{selected_count}:{selecting}:{:?}",
                group.icon
            ),
            default_mode: DocMode::Page,
            page_width: None,
            tags: Vec::new(),
            is_favorite: false,
            trashed: false,
            journal_date: None,
            updated_at_ms: group.doc_ids.len() as i64,
            outgoing_refs: Vec::new(),
        };
        keys.push(DocRowKey::explorer(&header_meta, views).full_width());
        if is_collapsed {
            continue;
        }
        for doc_id in &group.doc_ids {
            if let Some(doc) = docs_by_id.get(doc_id.as_str()).copied() {
                keys.push(DocRowKey::explorer(doc, views));
            }
        }
    }
    keys
}

fn header_icon(icon: GroupHeaderIcon, palette: DesktopPalette) -> Option<AnyElement> {
    let svg_icon = |data: &'static [u8], color| {
        div()
            .size(px(18.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .child(svg().data(data).size(px(15.0)).text_color(color))
            .into_any_element()
    };
    match icon {
        GroupHeaderIcon::None => None,
        GroupHeaderIcon::TagDot(rgb) => Some(
            div()
                .size(px(16.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(8.0))
                        .rounded(px(4.0))
                        .bg(ui::rgb(rgb & 0x00ff_ffff)),
                )
                .into_any_element(),
        ),
        GroupHeaderIcon::Favorite(true) => Some(svg_icon(STAR_FILLED_SVG, palette.accent)),
        GroupHeaderIcon::Favorite(false) => Some(svg_icon(STAR_ICON_SVG, palette.text_muted)),
        GroupHeaderIcon::Page => Some(svg_icon(DOC_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::Edgeless => Some(svg_icon(EDGELESS_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::Journal => Some(svg_icon(JOURNAL_ICON_SVG, palette.text_secondary)),
        GroupHeaderIcon::PageWidth => Some(svg_icon(
            icons::PAGE_WIDTH.svg.as_bytes(),
            palette.text_secondary,
        )),
        GroupHeaderIcon::Checkbox(true) => Some(svg_icon(
            icons::CHECKBOX_CHECKED_LINEAR.svg.as_bytes(),
            palette.accent,
        )),
        GroupHeaderIcon::Checkbox(false) => Some(svg_icon(
            icons::CHECKBOX_UNCHECKED.svg.as_bytes(),
            palette.text_muted,
        )),
    }
}

pub(super) fn render_group_header(
    group: &ExplorerGroup,
    collapsed: bool,
    (selecting, writable): (bool, bool),
    selected: &BTreeSet<String>,
    palette: DesktopPalette,
    controls: &Controls,
) -> AnyElement {
    let key = group.key.clone();
    let hover_group = "desktop-explorer-group-hdr";
    let selected_count = group
        .doc_ids
        .iter()
        .filter(|id| selected.contains(*id))
        .count();
    let all_selected = !group.doc_ids.is_empty() && selected_count == group.doc_ids.len();
    let chevron = if collapsed {
        icons::ARROW_RIGHT_SMALL.svg.as_bytes()
    } else {
        icons::ARROW_DOWN_SMALL.svg.as_bytes()
    };

    let mut select_btn = div()
        .id(("desktop.explorer.group_select", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_select.{key}"),
            Some("desktop.workbench"),
        )
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .text_size(px(12.0))
        .text_color(palette.text_secondary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_color).text_color(palette.text_primary))
        .child(if all_selected {
            "Clear selection"
        } else {
            "Select all"
        })
        .on_click({
            let state = controls.state.clone();
            let focus = controls.focus.clone();
            let ids = group.doc_ids.clone();
            move |_, window, app| {
                app.stop_propagation();
                window.focus(&focus, app);
                state.update(app, |state: &mut ExplorerState, cx| {
                    state.selecting = true;
                    if all_selected {
                        for id in &ids {
                            state.selected.remove(id);
                        }
                    } else {
                        for id in &ids {
                            state.selected.insert(id.clone());
                        }
                    }
                    cx.notify();
                });
            }
        });
    if !selecting {
        select_btn.style().visibility = Some(ui::Visibility::Hidden);
        select_btn = select_btn.group_hover(hover_group, |mut style| {
            style.visibility = Some(ui::Visibility::Visible);
            style
        });
    }

    div()
        .id(("desktop.explorer.group_header", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_header.{key}"),
            Some("desktop.workbench"),
        )
        .group(hover_group)
        .w_full()
        .h(px(24.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_overlay))
        .on_click({
            let state = controls.state.clone();
            let key = key.clone();
            move |_, _, app| {
                app.stop_propagation();
                state.update(app, |state, cx| {
                    if !state.collapsed_groups.remove(&key) {
                        state.collapsed_groups.insert(key.clone());
                    }
                    state.popup = None;
                    cx.notify();
                });
            }
        })
        .children(header_icon(group.icon, palette))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(group.label.clone()),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(palette.bg_pill)
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(group.doc_ids.len().to_string()),
        )
        .when(selecting, |row| {
            row.child(
                div()
                    .flex_shrink(0.0)
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(format!("{selected_count}/{}", group.doc_ids.len())),
            )
        })
        .child(
            div()
                .id(("desktop.explorer.group_toggle", ui::hash(&group.key)))
                .snapshot(
                    ui::snap_id!("desktop.explorer.group_toggle.{}", group.key),
                    Some("desktop.workbench"),
                )
                .size(px(20.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(chevron)
                        .size(px(14.0))
                        .text_color(palette.text_secondary),
                ),
        )
        .child(div().flex_1())
        .when(writable, |row| row.child(select_btn))
        .into_any_element()
}

pub(super) fn group_display_order(groups: &[ExplorerGroup]) -> Rc<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for group in groups {
        for id in &group.doc_ids {
            if seen.insert(id.clone()) {
                order.push(id.clone());
            }
        }
    }
    Rc::new(order)
}
