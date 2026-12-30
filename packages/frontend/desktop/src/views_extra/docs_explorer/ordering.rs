//! Document ordering for `DocsExplorer`, aligned with JS `0.27.5` `OrderByProvider`.

use std::{cmp::Ordering, collections::HashMap};

use affine_client::domain::{BuiltinPropertySnapshot, EdgelessThemeValue};
use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui_i18n::Locale;

use super::{
    DocOrder,
    grouping::{ExplorerGroup, GroupHeaderIcon, cmp_lowercase},
    order_docs,
};
use crate::doc_store::{
    DesktopDocMeta, DesktopDocStore, DocViews, ExplorerOrder, ExplorerPropertySnapshot, PageWidth,
};

impl From<DocOrder> for ExplorerOrder {
    fn from(order: DocOrder) -> Self {
        match order {
            DocOrder::Updated => Self::Updated,
            DocOrder::Created => Self::Created,
            DocOrder::Title => Self::Title,
        }
    }
}

fn dir(cmp: Ordering, ascending: bool) -> Ordering {
    if ascending { cmp } else { cmp.reverse() }
}

fn cmp_optional_str(a: Option<&str>, b: Option<&str>, ascending: bool) -> Ordering {
    match (a, b) {
        (Some(la), Some(lb)) => dir(la.cmp(lb), ascending),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_optional_f64(a: Option<f64>, b: Option<f64>, ascending: bool) -> Ordering {
    match (a, b) {
        (Some(na), Some(nb)) => dir(na.total_cmp(&nb), ascending),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sorted_tag_key(doc: &DesktopDocMeta, views: &DocViews) -> String {
    let mut ids: Vec<&str> = views
        .defined_doc_tags(&doc.tags)
        .into_iter()
        .map(|tag| tag.definition.id.as_str())
        .collect();
    affine_client::sort_slice(&mut ids);
    ids.dedup();
    ids.join(",")
}

/// Orders `docs` according to `order` and `ascending`, reusing the single-source
/// `BuiltinPropertySnapshot` for `createdBy`, `updatedBy`, `edgelessTheme`, and `template`.
pub(super) fn order_explorer_docs<'a>(
    props: &ExplorerPropertySnapshot,
    views: &DocViews,
    builtin_props: &BuiltinPropertySnapshot,
    mut docs: Vec<&'a DesktopDocMeta>,
    order: &ExplorerOrder,
    ascending: bool,
) -> Vec<&'a DesktopDocMeta> {
    match order {
        ExplorerOrder::Updated => order_docs(
            &props.created_at_ms,
            docs,
            None,
            DocOrder::Updated,
            ascending,
        ),
        ExplorerOrder::Created => order_docs(
            &props.created_at_ms,
            docs,
            None,
            DocOrder::Created,
            ascending,
        ),
        ExplorerOrder::Title => {
            order_docs(&props.created_at_ms, docs, None, DocOrder::Title, ascending)
        }
        ExplorerOrder::Tags => {
            let mut keyed: Vec<_> = docs
                .into_iter()
                .map(|doc| (doc, sorted_tag_key(doc, views)))
                .collect();
            affine_client::sort_slice_by(&mut keyed, |(_, ka), (_, kb)| dir(ka.cmp(kb), ascending));
            keyed.into_iter().map(|(doc, _)| doc).collect()
        }
        ExplorerOrder::CreatedBy | ExplorerOrder::UpdatedBy => {
            let is_created = matches!(order, ExplorerOrder::CreatedBy);
            affine_client::sort_slice_by(&mut docs, |a, b| {
                let va = if is_created {
                    builtin_props.doc(&a.id).created_by
                } else {
                    builtin_props.doc(&a.id).updated_by
                };
                let vb = if is_created {
                    builtin_props.doc(&b.id).created_by
                } else {
                    builtin_props.doc(&b.id).updated_by
                };
                cmp_optional_str(va, vb, ascending)
            });
            docs
        }
        ExplorerOrder::EdgelessTheme => {
            let rank = |doc: &DesktopDocMeta| match builtin_props.doc(&doc.id).edgeless_theme {
                EdgelessThemeValue::Dark => 0u8,
                EdgelessThemeValue::Light => 1u8,
                EdgelessThemeValue::System => 2u8,
            };
            affine_client::sort_slice_by(&mut docs, |a, b| dir(rank(a).cmp(&rank(b)), ascending));
            docs
        }
        ExplorerOrder::PageWidth => {
            let rank = |doc: &DesktopDocMeta| match doc.page_width {
                Some(PageWidth::Full) => 0u8,
                _ => 1u8,
            };
            affine_client::sort_slice_by(&mut docs, |a, b| dir(rank(a).cmp(&rank(b)), ascending));
            docs
        }
        ExplorerOrder::Template => {
            affine_client::sort_slice_by(&mut docs, |a, b| {
                let ta = builtin_props.doc(&a.id).is_template;
                let tb = builtin_props.doc(&b.id).is_template;
                dir(ta.cmp(&tb), ascending)
            });
            docs
        }
        ExplorerOrder::DocPrimaryMode => {
            let rank = |doc: &DesktopDocMeta| match doc.default_mode {
                DocMode::Edgeless => 0u8,
                DocMode::Page => 1u8,
            };
            affine_client::sort_slice_by(&mut docs, |a, b| dir(rank(a).cmp(&rank(b)), ascending));
            docs
        }
        ExplorerOrder::Journal => {
            affine_client::sort_slice_by(&mut docs, |a, b| {
                dir(
                    a.journal_date.is_some().cmp(&b.journal_date.is_some()),
                    ascending,
                )
            });
            docs
        }
        ExplorerOrder::Property(prop_id) => {
            let prop_type = props
                .custom_defs
                .iter()
                .find(|d| &d.id == prop_id)
                .map(|d| d.property_type.as_str())
                .unwrap_or("text");
            let raw_val = |doc: &DesktopDocMeta| -> Option<&str> {
                props
                    .custom_values
                    .get(&doc.id)
                    .and_then(|map| map.get(prop_id))
                    .map(String::as_str)
                    .filter(|v| !v.is_empty())
            };
            if let Some(builtin) = match prop_type {
                "createdBy" => Some(ExplorerOrder::CreatedBy),
                "updatedBy" => Some(ExplorerOrder::UpdatedBy),
                "createdAt" => Some(ExplorerOrder::Created),
                "updatedAt" => Some(ExplorerOrder::Updated),
                "edgelessTheme" => Some(ExplorerOrder::EdgelessTheme),
                "pageWidth" => Some(ExplorerOrder::PageWidth),
                "template" => Some(ExplorerOrder::Template),
                "journal" => Some(ExplorerOrder::Journal),
                "docPrimaryMode" => Some(ExplorerOrder::DocPrimaryMode),
                _ => None,
            } {
                return order_explorer_docs(props, views, builtin_props, docs, &builtin, ascending);
            }
            match prop_type {
                "checkbox" => {
                    affine_client::sort_slice_by(&mut docs, |a, b| {
                        let ca = raw_val(a) == Some("true");
                        let cb = raw_val(b) == Some("true");
                        dir(ca.cmp(&cb), ascending)
                    });
                }
                "number" => {
                    let parse_num = |doc: &DesktopDocMeta| {
                        raw_val(doc)
                            .and_then(|v| v.parse::<f64>().ok())
                            .filter(|n| !n.is_nan())
                    };
                    affine_client::sort_slice_by(&mut docs, |a, b| {
                        cmp_optional_f64(parse_num(a), parse_num(b), ascending)
                    });
                }
                _ => {
                    affine_client::sort_slice_by(&mut docs, |a, b| {
                        cmp_optional_str(raw_val(a), raw_val(b), ascending)
                    });
                }
            }
            docs
        }
    }
}

pub(super) fn group_by_member(
    docs: &[&DesktopDocMeta],
    store: &DesktopDocStore,
    builtin_props: &BuiltinPropertySnapshot,
    is_created: bool,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let mut by_user: HashMap<&str, Vec<String>> = HashMap::new();
    let mut missing = Vec::new();
    for doc in docs {
        let builtin = builtin_props.doc(&doc.id);
        let user = if is_created {
            builtin.created_by
        } else {
            builtin.updated_by
        };
        if let Some(uid) = user {
            by_user.entry(uid).or_default().push(doc.id.clone());
        } else {
            missing.push(doc.id.clone());
        }
    }
    let unknown = Key::CollabDiscussionUnknownUser.t(locale);
    let mut out: Vec<ExplorerGroup> = by_user
        .into_iter()
        .map(|(uid, doc_ids)| ExplorerGroup {
            key: uid.to_owned(),
            label: store.member_display_name(uid).unwrap_or(unknown).to_owned(),
            icon: GroupHeaderIcon::Member,
            doc_ids: doc_ids.into(),
        })
        .collect();
    affine_client::sort_slice_by(&mut out, |a, b| {
        cmp_lowercase(&a.label, &b.label).then_with(|| a.key.cmp(&b.key))
    });
    if !missing.is_empty() {
        out.push(ExplorerGroup {
            key: String::new(),
            label: Key::ShellWorkbenchNoValue.t(locale).into(),
            icon: GroupHeaderIcon::None,
            doc_ids: missing.into(),
        });
    }
    out
}

pub(super) fn group_by_edgeless_theme(
    docs: &[&DesktopDocMeta],
    builtin_props: &BuiltinPropertySnapshot,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let (mut sys, mut light, mut dark) = (Vec::new(), Vec::new(), Vec::new());
    for doc in docs {
        match builtin_props.doc(&doc.id).edgeless_theme {
            EdgelessThemeValue::System => sys.push(doc.id.clone()),
            EdgelessThemeValue::Light => light.push(doc.id.clone()),
            EdgelessThemeValue::Dark => dark.push(doc.id.clone()),
        }
    }
    [
        ("system", Key::SettingsEdgelessDefaultThemeAuto, sys),
        ("light", Key::SettingsEdgelessDefaultThemeLight, light),
        ("dark", Key::SettingsEdgelessDefaultThemeDark, dark),
    ]
    .into_iter()
    .filter(|(_, _, ids)| !ids.is_empty())
    .map(|(key, label, ids)| ExplorerGroup {
        key: key.into(),
        label: label.t(locale).into(),
        icon: GroupHeaderIcon::Edgeless,
        doc_ids: ids.into(),
    })
    .collect()
}

pub(super) fn group_by_template(
    docs: &[&DesktopDocMeta],
    builtin_props: &BuiltinPropertySnapshot,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let (mut templates, mut other) = (Vec::new(), Vec::new());
    for doc in docs {
        if builtin_props.doc(&doc.id).is_template {
            templates.push(doc.id.clone());
        } else {
            other.push(doc.id.clone());
        }
    }
    let mut out = Vec::new();
    if !templates.is_empty() {
        out.push(ExplorerGroup {
            key: "true".into(),
            label: Key::ShellWorkbenchTemplate.t(locale).into(),
            icon: GroupHeaderIcon::Template,
            doc_ids: templates.into(),
        });
    }
    if !other.is_empty() {
        out.push(ExplorerGroup {
            key: "false".into(),
            label: Key::ShellLabelsNotTemplate.t(locale).into(),
            icon: GroupHeaderIcon::None,
            doc_ids: other.into(),
        });
    }
    out
}
