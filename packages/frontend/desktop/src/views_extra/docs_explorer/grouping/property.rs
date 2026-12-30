//! Custom workspace property grouping for `DocsExplorer`.

use std::collections::HashMap;

use affine_client::domain::BuiltinPropertySnapshot;
use affine_i18n::Key;
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use crate::doc_store::{
    DesktopDocMeta, DesktopDocStore, ExplorerGroupBy, ExplorerPropertySnapshot,
};

use super::{ExplorerGroup, GroupHeaderIcon, group_docs};

pub(super) fn group_by_property(
    prop_id: &str,
    docs: &[&DesktopDocMeta],
    store: &DesktopDocStore,
    (props, builtin_props): (&ExplorerPropertySnapshot, &BuiltinPropertySnapshot),
    today_date: &str,
    theme: ThemeMode,
    locale: Locale,
) -> Vec<ExplorerGroup> {
    let prop_type = props
        .custom_defs
        .iter()
        .find(|d| d.id == prop_id)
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
    affine_client::sort_slice_by(&mut buckets, |(a_key, _), (b_key, _)| a_key.cmp(b_key));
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
        affine_client::sort_slice_by(&mut out, |a, b| {
            match (a.key.parse::<f64>(), b.key.parse::<f64>()) {
                (Ok(na), Ok(nb)) => na.total_cmp(&nb).then_with(|| a.key.cmp(&b.key)),
                (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                (Err(_), Err(_)) => a.key.cmp(&b.key),
            }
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
