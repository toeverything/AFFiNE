//! Document grouping and collapsible group headers for `DocsExplorer`.

use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
};

use affine_client::domain::BuiltinPropertySnapshot;
use affine_i18n::Key;
use affine_store::directory::DocMode;
use blocksuite_editor::{block_flow::civil_from_days, database::parse_date_input_ms};
use ui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;
use ui_tokens::{ThemeMode, icons};

use super::{
    Controls, DocRowKey, ExplorerState, LocalZone, normalize_timestamp,
    ordering::{group_by_edgeless_theme, group_by_member, group_by_template},
};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    STAR_FILLED_SVG, STAR_ICON_SVG,
    doc_store::{
        DesktopDocMeta, DesktopDocStore, DocViews, ExplorerGroupBy, ExplorerPropertySnapshot,
        PageWidth,
    },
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
    Member,
    Template,
    Checkbox(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExplorerGroup {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) icon: GroupHeaderIcon,
    pub(super) doc_ids: Rc<[String]>,
}

fn lower_cow(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.to_lowercase())
    }
}

pub(super) fn cmp_lowercase(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()));
    }
    lower_cow(a).as_ref().cmp(lower_cow(b).as_ref())
}

fn local_day(ms: i64, zone: &LocalZone) -> i64 {
    let offset_ms = i64::from(zone.offset_minutes(ms)) * 60_000;
    (ms + offset_ms).div_euclid(DAY_MS)
}

fn format_day_key(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    format!("{year:04}-{month:02}-{date:02}")
}

fn format_day_label(day: i64, today_day: Option<i64>, locale: Locale) -> String {
    if let Some(today) = today_day {
        if day == today {
            return Key::ShellWorkbenchToday.t(locale).into();
        }
        if day + 1 == today {
            return Key::ShellWorkbenchYesterday.t(locale).into();
        }
    }
    format_day_key(day)
}

pub(super) fn group_docs(
    group_by: &ExplorerGroupBy,
    docs: &[&DesktopDocMeta],
    store: &DesktopDocStore,
    (props, builtin_props): (&ExplorerPropertySnapshot, &BuiltinPropertySnapshot),
    today_date: &str,
    theme: ThemeMode,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let today_day = parse_date_input_ms(today_date, &|_| 0).map(|ms| ms.div_euclid(DAY_MS));
    let zone = LocalZone::system();

    match group_by {
        ExplorerGroupBy::CreatedAt | ExplorerGroupBy::UpdatedAt => {
            let is_created = matches!(group_by, ExplorerGroupBy::CreatedAt);
            let mut dated: HashMap<i64, Vec<String>> = HashMap::new();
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
            let mut dated: Vec<_> = dated.into_iter().collect();
            dated.sort_unstable_by_key(|(day, _)| *day);
            let mut out: Vec<ExplorerGroup> = dated
                .into_iter()
                .rev()
                .map(|(day, doc_ids)| ExplorerGroup {
                    key: format_day_key(day),
                    label: format_day_label(day, today_day, locale),
                    icon: GroupHeaderIcon::None,
                    doc_ids: doc_ids.into(),
                })
                .collect();
            if !missing.is_empty() {
                out.push(ExplorerGroup {
                    key: String::new(),
                    label: if is_created {
                        Key::ShellWorkbenchNoDate.t(locale)
                    } else {
                        Key::ShellWorkbenchNeverUpdated.t(locale)
                    }
                    .into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: missing.into(),
                });
            }
            out
        }
        ExplorerGroupBy::CreatedBy => group_by_member(docs, store, builtin_props, true, locale),
        ExplorerGroupBy::UpdatedBy => group_by_member(docs, store, builtin_props, false, locale),
        ExplorerGroupBy::EdgelessTheme => group_by_edgeless_theme(docs, builtin_props, locale),
        ExplorerGroupBy::Template => group_by_template(docs, builtin_props, locale),
        ExplorerGroupBy::Tags => {
            let views = store.views();
            let tokens = crate::theme_tokens_for(theme);
            let mut by_tag: HashMap<&str, (&str, u32, Vec<String>)> = HashMap::new();
            let mut untagged: Vec<String> = Vec::new();
            for doc in docs {
                let defined = views.defined_doc_tags(&doc.tags);
                if defined.is_empty() {
                    untagged.push(doc.id.clone());
                } else {
                    for tag in defined {
                        let id = tag.definition.id.as_str();
                        if let Some((_, _, ids)) = by_tag.get_mut(id) {
                            ids.push(doc.id.clone());
                        } else {
                            by_tag.insert(
                                id,
                                (
                                    tag.definition.name.as_str(),
                                    tag.color(tokens),
                                    vec![doc.id.clone()],
                                ),
                            );
                        }
                    }
                }
            }
            let mut tagged: Vec<ExplorerGroup> = by_tag
                .into_iter()
                .map(|(tag_id, (label, color, doc_ids))| ExplorerGroup {
                    key: tag_id.to_owned(),
                    label: label.to_owned(),
                    icon: GroupHeaderIcon::TagDot(color),
                    doc_ids: doc_ids.into(),
                })
                .collect();
            tagged
                .sort_by(|a, b| cmp_lowercase(&a.label, &b.label).then_with(|| a.key.cmp(&b.key)));
            if !untagged.is_empty() {
                tagged.push(ExplorerGroup {
                    key: String::new(),
                    label: Key::ShellWorkbenchUntagged.t(locale).into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: untagged.into(),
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
                    label: Key::ShellWorkbenchFavourited.t(locale).into(),
                    icon: GroupHeaderIcon::Favorite(true),
                    doc_ids: fav.into(),
                });
            }
            if !rest.is_empty() {
                out.push(ExplorerGroup {
                    key: "false".into(),
                    label: Key::ShellWorkbenchNotFavourited.t(locale).into(),
                    icon: GroupHeaderIcon::Favorite(false),
                    doc_ids: rest.into(),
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
                    label: Key::ShellWorkbenchPage.t(locale).into(),
                    icon: GroupHeaderIcon::Page,
                    doc_ids: page.into(),
                });
            }
            if !edgeless.is_empty() {
                out.push(ExplorerGroup {
                    key: "edgeless".into(),
                    label: Key::ShellWorkbenchEdgeless.t(locale).into(),
                    icon: GroupHeaderIcon::Edgeless,
                    doc_ids: edgeless.into(),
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
                    label: Key::ShellWorkbenchFullWidth.t(locale).into(),
                    icon: GroupHeaderIcon::PageWidth,
                    doc_ids: full.into(),
                });
            }
            if !standard.is_empty() {
                out.push(ExplorerGroup {
                    key: "standard".into(),
                    label: Key::ShellWorkbenchStandardWidth.t(locale).into(),
                    icon: GroupHeaderIcon::PageWidth,
                    doc_ids: standard.into(),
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
                    label: Key::ShellLabelsJournal.t(locale).into(),
                    icon: GroupHeaderIcon::Journal,
                    doc_ids: journals.into(),
                });
            }
            if !other.is_empty() {
                out.push(ExplorerGroup {
                    key: "false".into(),
                    label: Key::ShellLabelsNotJournal.t(locale).into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: other.into(),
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
            if let Some(builtin) = match prop_type {
                "createdBy" => Some(ExplorerGroupBy::CreatedBy),
                "updatedBy" => Some(ExplorerGroupBy::UpdatedBy),
                "createdAt" => Some(ExplorerGroupBy::CreatedAt),
                "updatedAt" => Some(ExplorerGroupBy::UpdatedAt),
                "edgelessTheme" => Some(ExplorerGroupBy::EdgelessTheme),
                "pageWidth" => Some(ExplorerGroupBy::PageWidth),
                "template" => Some(ExplorerGroupBy::Template),
                "journal" => Some(ExplorerGroupBy::Journal),
                "docPrimaryMode" => Some(ExplorerGroupBy::DocPrimaryMode),
                _ => None,
            } {
                return group_docs(
                    &builtin,
                    docs,
                    store,
                    (props, builtin_props),
                    today_date,
                    theme,
                    locale,
                );
            }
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
                        label: Key::ShellWorkbenchChecked.t(locale).into(),
                        icon: GroupHeaderIcon::Checkbox(true),
                        doc_ids: checked.into(),
                    });
                }
                if !unchecked.is_empty() {
                    out.push(ExplorerGroup {
                        key: "false".into(),
                        label: Key::ShellWorkbenchUnchecked.t(locale).into(),
                        icon: GroupHeaderIcon::Checkbox(false),
                        doc_ids: unchecked.into(),
                    });
                }
                return out;
            }
            let mut buckets: HashMap<&str, Vec<String>> = HashMap::new();
            let mut empty = Vec::new();
            for doc in docs {
                if let Some(val) = props
                    .custom_values
                    .get(&doc.id)
                    .and_then(|map| map.get(prop_id))
                    .filter(|s| !s.is_empty())
                {
                    buckets
                        .entry(val.as_str())
                        .or_default()
                        .push(doc.id.clone());
                } else {
                    empty.push(doc.id.clone());
                }
            }
            let mut buckets: Vec<_> = buckets.into_iter().collect();
            buckets.sort_unstable_by_key(|(key, _)| *key);
            let mut out: Vec<ExplorerGroup> = buckets
                .into_iter()
                .map(|(val, doc_ids)| ExplorerGroup {
                    key: val.to_owned(),
                    label: val.to_owned(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: doc_ids.into(),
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
                    label: Key::ShellWorkbenchNoValue.t(locale).into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: empty.into(),
                });
            }
            out
        }
    }
}

pub(super) fn build_grouped_row_keys(
    groups: &[ExplorerGroup],
    docs_by_id: &HashMap<&str, &DesktopDocMeta>,
    views: &DocViews,
    collapsed: &BTreeSet<String>,
    (selecting, selected): (bool, &BTreeSet<String>),
) -> Vec<DocRowKey> {
    let mut keys = Vec::new();
    for group in groups {
        let is_collapsed = collapsed.contains(&group.key);
        let selected_count = if selecting && !selected.is_empty() {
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
            updated_date_ms: None,
            updated_at_ms: group.doc_ids.len() as i64,
            outgoing_refs: Vec::new(),
        };
        keys.push(DocRowKey::explorer(&header_meta, views).full_width());
        if is_collapsed {
            continue;
        }
        for doc_id in group.doc_ids.iter() {
            if let Some(doc) = docs_by_id.get(doc_id.as_str()).copied() {
                keys.push(DocRowKey::explorer(doc, views).in_group(&group.key));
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
        GroupHeaderIcon::Member => Some(svg_icon(
            icons::MEMBER.svg.as_bytes(),
            palette.text_secondary,
        )),
        GroupHeaderIcon::Template => Some(svg_icon(
            icons::TEMPLATE.svg.as_bytes(),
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

/// `DocGroupHeader` of `0.27.5`: `<label> · <count>`, the `selected/total` count in select mode,
/// and two 24 px targets for the collapse toggle and `Select all`.
/// Hover shows their glyph and label. The targets take clicks on the first frame.
pub(super) fn render_group_header(
    group: &ExplorerGroup,
    collapsed: bool,
    (selecting, writable): (bool, bool),
    selected: &BTreeSet<String>,
    palette: DesktopPalette,
    controls: &Controls,
    app: &App,
) -> AnyElement {
    let key = group.key.clone();
    let hover_group = "desktop-explorer-group-hdr";
    let show_on_hover = |element: Div| {
        element.opacity(0.0).group_hover(hover_group, |mut style| {
            style.opacity = Some(1.0);
            style
        })
    };
    let state = &controls.shell.read(app).state;
    let (locale, theme) = (state.locale(), state.theme);
    let tertiary = crate::theme_color(
        crate::theme_tokens_for(theme),
        "--affine-v2-text-tertiary",
        crate::theme_tokens_for(theme).text_secondary,
    );
    let selected_count = if selected.is_empty() {
        0
    } else {
        group
            .doc_ids
            .iter()
            .filter(|id| selected.contains(*id))
            .count()
    };
    let all_selected = !group.doc_ids.is_empty() && selected_count == group.doc_ids.len();
    let meta = |states: Vec<(&'static str, bool)>| ui_kit::SnapshotMeta {
        fit: None,
        states: states
            .into_iter()
            .map(|(name, flag)| (name, ui_kit::SnapshotState::Flag(flag)))
            .collect(),
    };
    let markers = [
        ui_kit::snapshot_meta(&ui::snap_id!("desktop.explorer.group_header.{key}"), || {
            meta(vec![("expanded", !collapsed)])
        }),
        ui_kit::snapshot_meta(&ui::snap_id!("desktop.explorer.group_select.{key}"), || {
            meta(vec![
                ("expanded", !collapsed),
                ("select_mode", selecting),
                ("checked", all_selected),
            ])
        }),
    ];
    let chevron = if collapsed {
        icons::TOGGLE_RIGHT.svg.as_bytes()
    } else {
        icons::TOGGLE_DOWN.svg.as_bytes()
    };

    let select_btn = div()
        .id(("desktop.explorer.group_select", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_select.{key}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .flex_shrink(0.0)
        .h(px(24.0))
        .flex()
        .items_center()
        .px(px(4.0))
        .rounded(px(4.0))
        .text_size(px(12.0))
        .line_height(px(20.0))
        .text_color(palette.text_secondary)
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(show_on_hover(
            div()
                .snapshot(
                    ui::snap_id!("desktop.explorer.group_select_label.{key}"),
                    Some(ui::snap_id!("desktop.explorer.group_select.{key}")),
                )
                .child(if all_selected {
                    Key::ShellWorkbenchClearSelection.t(locale)
                } else {
                    Key::ShellWorkbenchSelectAll.t(locale)
                }),
        ))
        .on_click({
            let state = controls.state.clone();
            let focus = controls.focus.clone();
            let ids = Rc::clone(&group.doc_ids);
            move |_, window, app| {
                app.stop_propagation();
                window.focus(&focus, app);
                state.update(app, |state: &mut ExplorerState, cx| {
                    state.selecting = true;
                    if all_selected {
                        for id in ids.iter() {
                            state.selected.remove(id);
                        }
                    } else {
                        for id in ids.iter() {
                            state.selected.insert(id.clone());
                        }
                    }
                    state.popup = None;
                    cx.notify();
                });
            }
        });

    let icon = header_icon(group.icon, palette);
    let content = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(4.0))
        .when(icon.is_none(), |content| content.pl(px(4.0)))
        .text_size(px(15.0))
        .line_height(px(24.0))
        .text_color(palette.text_secondary)
        .children(icon)
        .child(div().min_w_0().truncate().child(group.label.clone()))
        .child(div().flex_shrink(0.0).child("·"))
        .child(
            div()
                .flex_shrink(0.0)
                .child(group.doc_ids.len().to_string()),
        );

    div()
        .id(("desktop.explorer.group_header", ui::hash(&key)))
        .snapshot(
            ui::snap_id!("desktop.explorer.group_header.{key}"),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .group(hover_group)
        .w_full()
        .h(px(24.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(content)
        .when(selecting, |row| {
            row.child(
                div()
                    .flex_shrink(0.0)
                    .ms(px(12.0), ui::Direction::Ltr)
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .text_color(tertiary)
                    .child(format!("{selected_count}/{}", group.doc_ids.len())),
            )
        })
        .child(
            div()
                .id(("desktop.explorer.group_toggle", ui::hash(&group.key)))
                .snapshot(
                    ui::snap_id!("desktop.explorer.group_toggle.{}", group.key),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .size(px(24.0))
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .rounded(px(4.0))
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
                .child(show_on_hover(
                    div()
                        .snapshot(
                            ui::snap_id!("desktop.explorer.group_toggle_icon.{key}"),
                            Some(ui::snap_id!("desktop.explorer.group_toggle.{key}")),
                        )
                        .child(
                            svg()
                                .data(chevron)
                                .size(px(16.0))
                                .text_color(crate::theme_color(
                                    crate::theme_tokens_for(theme),
                                    "--affine-v2-icon-primary",
                                    crate::theme_tokens_for(theme).icon,
                                )),
                        ),
                )),
        )
        .child(div().flex_1())
        .when(writable, |row| row.child(select_btn))
        .children(markers.into_iter().flatten())
        .into_any_element()
}

pub(super) fn group_display_order(groups: &[ExplorerGroup]) -> Rc<Vec<String>> {
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    for group in groups {
        for id in group.doc_ids.iter() {
            if seen.insert(id.as_str()) {
                order.push(id.clone());
            }
        }
    }
    Rc::new(order)
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        sync::Arc,
    };

    use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
    use ui::{
        AppContext, Application, Bounds, Context, Entity, HeadlessPlatform, MouseButton,
        MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Window, WindowBounds,
        WindowOptions, point, px, size,
    };

    use super::*;
    use crate::{
        DesktopAppState, DesktopShellView, palette_for, register_desktop_fonts,
        views_extra::{
            PaneLocation,
            docs_explorer::cache::{ExplorerOrderCache, RevSet},
        },
    };

    #[test]
    fn cmp_lowercase_and_tag_grouping_match_to_lowercase_without_uppercase_inversion() {
        let labels = [
            "[draft]",
            "_alpha",
            "Alpha",
            "beta",
            "Éclair",
            "eclair",
            "İstanbul",
            "zebra",
            "文档",
        ];
        for &lhs in &labels {
            for &rhs in &labels {
                assert_eq!(
                    cmp_lowercase(lhs, rhs),
                    lhs.to_lowercase().cmp(&rhs.to_lowercase()),
                    "mismatch comparing {lhs:?} vs {rhs:?}"
                );
            }
        }

        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        for (idx, name) in ["zebra", "_alpha", "Beta", "[draft]", "Alpha", "Éclair"]
            .into_iter()
            .enumerate()
        {
            store
                .directory
                .db_mut()
                .edit_navigation(
                    &NavigationEdit::CreateTag(WorkspaceTag {
                        id: format!("tag-{idx}"),
                        name: name.into(),
                        color: "var(--affine-tag-blue)".into(),
                    }),
                    2_000_000_000 + idx as i64,
                )
                .expect("create tag");
        }
        store.load_navigation();

        let d0 = store.create_doc("One", DocMode::Page, None, 2_000_000_010);
        let d1 = store.create_doc("Two", DocMode::Page, None, 2_000_000_020);
        // Include duplicate tag ids on one document to verify deduplication without per-doc BTreeSet.
        store.docs.get_mut(&d0).expect("d0").meta.tags = vec![
            "tag-0".into(),
            "tag-1".into(),
            "tag-1".into(),
            "tag-3".into(),
            "tag-5".into(),
        ];
        store.docs.get_mut(&d1).expect("d1").meta.tags = vec!["tag-2".into(), "tag-4".into()];
        store.touch_meta();

        let props = store.explorer_property_snapshot();
        let builtin = store.builtin_property_snapshot();
        let docs = [&store.docs[&d0].meta, &store.docs[&d1].meta];
        let groups = group_docs(
            &ExplorerGroupBy::Tags,
            &docs,
            &store,
            (&props, &builtin),
            "2026-12-03",
            ThemeMode::Light,
            Locale::En,
        );
        let tag_labels: Vec<&str> = groups
            .iter()
            .filter(|g| !g.key.is_empty())
            .map(|g| g.label.as_str())
            .collect();
        assert_eq!(
            tag_labels,
            vec!["[draft]", "_alpha", "Alpha", "Beta", "zebra", "Éclair"]
        );
        let alpha_group = groups
            .iter()
            .find(|g| g.key == "tag-1")
            .expect("_alpha group");
        assert_eq!(
            alpha_group.doc_ids.iter().filter(|id| *id == &d0).count(),
            1
        );
    }

    #[test]
    fn tag_grouping_places_dangling_only_docs_in_untagged_without_orphan_header() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        let d_only_orphan = store.create_doc("Orphan Only", DocMode::Page, None, 2_000_000_010);
        let d_mixed = store.create_doc("Mixed", DocMode::Page, None, 2_000_000_020);
        store.docs.get_mut(&d_only_orphan).expect("d0").meta.tags = vec!["ZMUt3P1UEZ".into()];
        store.docs.get_mut(&d_mixed).expect("d1").meta.tags =
            vec!["ZMUt3P1UEZ".into(), "rust".into()];
        store.touch_meta();

        let props = store.explorer_property_snapshot();
        let builtin = store.builtin_property_snapshot();
        let docs = [&store.docs[&d_only_orphan].meta, &store.docs[&d_mixed].meta];
        let groups = group_docs(
            &ExplorerGroupBy::Tags,
            &docs,
            &store,
            (&props, &builtin),
            "2026-12-10",
            ThemeMode::Light,
            Locale::En,
        );
        assert!(
            !groups
                .iter()
                .any(|g| g.key == "ZMUt3P1UEZ" || g.label == "ZMUt3P1UEZ")
        );
        let rust_group = groups.iter().find(|g| g.key == "rust").expect("rust group");
        assert_eq!(rust_group.doc_ids.as_ref(), &[d_mixed]);
        let untagged = groups
            .iter()
            .find(|g| g.key.is_empty())
            .expect("untagged group");
        assert_eq!(untagged.doc_ids.as_ref(), &[d_only_orphan]);
    }

    struct HeaderTestView {
        shell: Entity<DesktopShellView>,
        location: PaneLocation,
        group: ExplorerGroup,
        strong_count_delta: Rc<Cell<usize>>,
        controls_slot: Rc<RefCell<Option<Controls>>>,
    }

    impl ui::Render for HeaderTestView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let controls = Controls::keyed(self.shell.clone(), self.location.clone(), window, cx);
            *self.controls_slot.borrow_mut() = Some(controls.clone());
            let (selecting, selected) = {
                let state = controls.state.read(cx);
                (state.selecting, state.selected.clone())
            };
            let before = Rc::strong_count(&self.group.doc_ids);
            let element = render_group_header(
                &self.group,
                false,
                (selecting, true),
                &selected,
                palette_for(ThemeMode::Light),
                &controls,
                cx,
            );
            let after = Rc::strong_count(&self.group.doc_ids);
            self.strong_count_delta.set(after - before);
            element
        }
    }

    #[test]
    fn grouped_1000_docs_share_rc_doc_ids_and_group_select_all_enters_select_mode_without_collapsing()
     {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let mut created_ids = Vec::with_capacity(1_000);
        for idx in 0..1_000 {
            let id = state.store.create_doc(
                format!("Group Doc {idx:04}"),
                DocMode::Page,
                None,
                2_000_000_000_000 + idx as i64,
            );
            created_ids.push(id);
        }

        let slot = RefCell::new(None);
        let collapsed = RevSet::default();
        let empty = RevSet::default();
        let visible = Arc::clone(&state.store.views().visible);
        let cached = ExplorerOrderCache::resolve(
            &slot,
            &mut state.store,
            visible,
            super::super::DocOrder::Created,
            true,
            Some(ExplorerGroupBy::DocPrimaryMode),
            &collapsed,
            false,
            &empty,
            "2026-12-03",
            ThemeMode::Light,
            Locale::En,
            "en",
        );

        let page_group = cached.group_by_key("page").expect("page group lookup");
        assert!(cached.group_by_key("missing-group").is_none());
        assert!(page_group.doc_ids.len() >= 1_000);
        assert_eq!(
            group_display_order(&cached.groups).len(),
            cached.order_ids.len()
        );
        let group = page_group.clone();
        assert!(Rc::ptr_eq(&group.doc_ids, &page_group.doc_ids));
        drop(cached);

        let platform = HeadlessPlatform::new(960, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let strong_count_delta = Rc::new(Cell::new(0));
        let controls_slot = Rc::new(RefCell::new(None));
        let delta_ref = Rc::clone(&strong_count_delta);
        let controls_ref = Rc::clone(&controls_slot);
        let group_for_view = group.clone();
        let handle = app
            .update(|cx| {
                register_desktop_fonts(cx).expect("fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(960.0), px(200.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        let shell = cx.new(|cx| DesktopShellView::new(state, cx));
                        let location = PaneLocation::read(shell.read(cx), 0).expect("pane 0");
                        cx.new(|_| HeaderTestView {
                            shell,
                            location,
                            group: group_for_view,
                            strong_count_delta: delta_ref,
                            controls_slot: controls_ref,
                        })
                    },
                )
            })
            .expect("open window");
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();

        // render_group_header shares the existing Rc<[String]> without cloning 1,000 Strings.
        assert_eq!(strong_count_delta.get(), 1);
        let expected_ptr = Rc::as_ptr(&group.doc_ids);

        let click_select = || {
            let bounds = app
                .update(|cx| {
                    handle.update(cx, |_, window, _| {
                        window.frame_snapshot().elements["desktop.explorer.group_select.page"]
                            .bounds
                    })
                })
                .expect("bounds");
            let pos = point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            );
            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                ..Default::default()
            }));
            window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Default::default(),
                click_count: 1,
                ..Default::default()
            }));
            window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Default::default(),
                click_count: 1,
            }));
            window.request_frame();
        };

        // Outside select mode, Select all starts select mode and inserts every document in the
        // group, and the group stays expanded.
        app.update(|cx| {
            let controls = controls_slot.borrow().as_ref().expect("controls").clone();
            assert!(!controls.state.read(cx).selecting);
        });
        click_select();
        let selected_len = app.update(|cx| {
            let controls = controls_slot.borrow().as_ref().expect("controls").clone();
            let st = controls.state.read(cx);
            assert!(st.selecting);
            assert!(!st.collapsed_groups.contains("page"));
            for id in &created_ids {
                assert!(st.selected.contains(id), "missing selected doc {id}");
            }
            st.selected.len()
        });
        assert_eq!(selected_len, group.doc_ids.len());
        assert_eq!(Rc::as_ptr(&group.doc_ids), expected_ptr);

        // Second click: Clear selection removes every document in the group.
        click_select();
        app.update(|cx| {
            let controls = controls_slot.borrow().as_ref().expect("controls").clone();
            assert!(controls.state.read(cx).selected.is_empty());
        });
    }
}
