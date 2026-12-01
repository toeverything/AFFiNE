use std::collections::HashMap;

use affine_store::directory::{DocMode, DocQuery};

use super::normalize_timestamp;
use crate::doc_store::{DesktopDocMeta, DesktopDocStore};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DocOrder {
    #[default]
    Updated,
    Created,
    Title,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum SortValue {
    Time(Option<i64>),
    Title(String),
}

pub(super) fn order_docs<'a>(
    store: &DesktopDocStore,
    docs: Vec<&'a DesktopDocMeta>,
    mode: Option<DocMode>,
    order: DocOrder,
    ascending: bool,
) -> Vec<&'a DesktopDocMeta> {
    let created = if order == DocOrder::Created {
        store
            .directory
            .query_docs(&DocQuery::default(), None)
            .ok()
            .map(|page| {
                page.entries
                    .into_iter()
                    .filter_map(|entry| {
                        Some((entry.id, normalize_timestamp(entry.create_date_ms)?))
                    })
                    .collect::<HashMap<_, _>>()
            })
    } else {
        None
    };
    let mut docs: Vec<_> = docs
        .into_iter()
        .filter(|doc| mode.is_none_or(|mode| mode == doc.default_mode))
        .map(|doc| {
            let key = match order {
                DocOrder::Updated => SortValue::Time(normalize_timestamp(doc.updated_at_ms)),
                DocOrder::Created => SortValue::Time(
                    affine_store::directory::DocId::new(&doc.id)
                        .ok()
                        .and_then(|id| created.as_ref()?.get(&id))
                        .copied(),
                ),
                DocOrder::Title => SortValue::Title(doc.title.to_lowercase()),
            };
            (doc, key)
        })
        .collect();
    docs.sort_by(|(a, key_a), (b, key_b)| {
        let order = key_a.cmp(key_b);
        let order = if ascending { order } else { order.reverse() };
        order.then_with(|| a.id.cmp(&b.id))
    });
    docs.into_iter().map(|(doc, _)| doc).collect()
}
