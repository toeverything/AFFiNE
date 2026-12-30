//! Document grouping and collapsible group headers for `DocsExplorer`.

mod header;
mod property;
#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use affine_client::domain::BuiltinPropertySnapshot;
use affine_i18n::Key;
use affine_store::directory::DocMode;
use blocksuite_editor::{block_flow::civil_from_days, database::parse_date_input_ms};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

#[cfg(test)]
use super::DocOrder;
use super::{
    Controls, DocRowKey, ExplorerState, LocalZone, normalize_timestamp,
    ordering::{group_by_edgeless_theme, group_by_member, group_by_template},
};
use crate::doc_store::{
    DesktopDocMeta, DesktopDocStore, ExplorerGroupBy, ExplorerPropertySnapshot, PageWidth,
};

pub(super) use header::{build_grouped_row_keys, render_group_header};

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
        ExplorerGroupBy::CreatedAt => {
            let mut dated: HashMap<i64, Vec<String>> = HashMap::new();
            let mut missing: Vec<String> = Vec::new();
            for doc in docs {
                if let Some(ms) = props.created_at_ms.get(&doc.id).copied() {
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
                    label: Key::ShellWorkbenchNoDate.t(locale).into(),
                    icon: GroupHeaderIcon::None,
                    doc_ids: missing.into(),
                });
            }
            out
        }
        ExplorerGroupBy::UpdatedAt => {
            let mut bucket_index: HashMap<Option<i64>, usize> = HashMap::new();
            let mut buckets: Vec<(Option<i64>, Vec<String>)> = Vec::new();
            for doc in docs {
                let day = doc
                    .updated_date_ms
                    .and_then(normalize_timestamp)
                    .map(|ms| local_day(ms, &zone));
                if let Some(&idx) = bucket_index.get(&day) {
                    buckets[idx].1.push(doc.id.clone());
                } else {
                    bucket_index.insert(day, buckets.len());
                    buckets.push((day, vec![doc.id.clone()]));
                }
            }
            buckets
                .into_iter()
                .map(|(day, doc_ids)| match day {
                    Some(day) => ExplorerGroup {
                        key: format_day_key(day),
                        label: format_day_label(day, today_day, locale),
                        icon: GroupHeaderIcon::None,
                        doc_ids: doc_ids.into(),
                    },
                    None => ExplorerGroup {
                        key: String::new(),
                        label: Key::ShellWorkbenchNeverUpdated.t(locale).into(),
                        icon: GroupHeaderIcon::None,
                        doc_ids: doc_ids.into(),
                    },
                })
                .collect()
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
            affine_client::sort_slice_by(&mut tagged, |a, b| {
                cmp_lowercase(&a.label, &b.label).then_with(|| a.key.cmp(&b.key))
            });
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
        ExplorerGroupBy::Property(prop_id) => property::group_by_property(
            prop_id,
            docs,
            store,
            (props, builtin_props),
            today_date,
            theme,
            locale,
        ),
    }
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
