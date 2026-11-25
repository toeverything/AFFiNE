//! Project saved workspace collection filters into the shared rule evaluator.

use std::{collections::BTreeMap, sync::Arc};

use affine_client::{
    WorkspaceSession,
    domain::{
        CivilDate, CollectionRule, FilterParams, FilterRule, FilterScope, PropertyKind,
        PropertySource, read_property_columns,
    },
};
use affine_store::workspace_db::WorkspaceDb;

use crate::state::{MobileCollection, MobileDocProperty};

/// The properties of the workspace that the shell shows, in the order of their `index`, with
/// the value of each document.
pub(super) fn doc_properties(db: &WorkspaceDb) -> Vec<MobileDocProperty> {
    let mut columns = read_property_columns(db);
    WorkspaceSession::custom_property_definitions(db)
        .into_iter()
        .filter_map(|row| {
            let column = columns.remove(&row.id)?;
            (column.kind != PropertyKind::Other).then(|| MobileDocProperty {
                id: row.id,
                name: row.name.unwrap_or_default(),
                kind: column.kind,
                show: row.show.unwrap_or_else(|| "always-show".to_string()),
                values: column.values,
            })
        })
        .collect()
}

pub(super) fn project(
    db: &WorkspaceDb,
    today: Option<CivilDate>,
    tags: &[(String, String)],
) -> (Vec<MobileCollection>, BTreeMap<String, Vec<CollectionRule>>) {
    let saved = db
        .root()
        .navigation_collections()
        .ok()
        .flatten()
        .unwrap_or_default();
    let properties = saved
        .iter()
        .flat_map(|collection| &collection.filters)
        .any(|filter| filter.kind == "property")
        .then(|| Arc::new(PropertySource::new(read_property_columns(db))));
    let scope = Arc::new(FilterScope {
        today,
        tags: Some(tags.iter().map(|(id, _)| id.clone()).collect()),
        properties,
        ..FilterScope::default()
    });
    let mut collection_rules = BTreeMap::new();
    let collections = saved
        .into_iter()
        .map(|collection| {
            let rules = collection
                .filters
                .into_iter()
                .map(|filter| {
                    CollectionRule::Filter(FilterRule::new(
                        FilterParams {
                            kind: filter.kind,
                            key: filter.key,
                            method: filter.method,
                            value: filter.value,
                        },
                        Arc::clone(&scope),
                    ))
                })
                .collect();
            collection_rules.insert(collection.id.clone(), rules);
            MobileCollection {
                id: collection.id,
                name: collection.name,
                doc_ids: collection.allow_list,
            }
        })
        .collect();
    (collections, collection_rules)
}
