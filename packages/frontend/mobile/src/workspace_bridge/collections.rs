//! Single-pass workspace property and saved collection projection into the mobile shell.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use affine_client::{
    WorkspaceSession,
    domain::{
        CivilDate, CollectionRule, DocPropertyFacts, FilterParams, FilterRule, FilterScope,
        PropertyColumn, PropertyColumns, PropertyKind, PropertySource,
    },
};
use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDb, WorkspaceDbTableName};

use crate::state::{DocMode, MobileCollection, MobileDocProperty, is_addable_property_kind};

/// Built-in document properties, custom properties, and collection rules projected from a
/// workspace database in one pass over `DocCustomPropertyInfo` and one pass over `DocProperties`.
pub(super) struct ProjectedProperties {
    pub(super) edgeless: HashSet<String>,
    pub(super) journals: BTreeMap<String, String>,
    pub(super) page_widths: BTreeMap<String, String>,
    pub(super) edgeless_themes: BTreeMap<String, String>,
    pub(super) creators: BTreeMap<String, String>,
    pub(super) updaters: BTreeMap<String, String>,
    pub(super) doc_properties: Vec<MobileDocProperty>,
    pub(super) tags_property_deleted: bool,
    pub(super) collections: Vec<MobileCollection>,
    pub(super) collection_rules: BTreeMap<String, Vec<CollectionRule>>,
    /// Documents that `isTemplate` marks as templates.
    pub(super) templates: BTreeSet<String>,
}

struct ScannedProperties {
    /// Every definition row, deleted ones included.
    definitions: Vec<DocCustomPropertyInfoRow>,
    columns: PropertyColumns,
    edgeless: HashSet<String>,
    journals: BTreeMap<String, String>,
    page_widths: BTreeMap<String, String>,
    edgeless_themes: BTreeMap<String, String>,
    creators: BTreeMap<String, String>,
    updaters: BTreeMap<String, String>,
    templates: BTreeSet<String>,
    facts: Option<DocPropertyFacts>,
}

/// Read custom property definitions once, then scan `DocProperties` once via
/// `for_each_row_field` without materializing `DocPropertiesRow` JSON maps.
///
/// The `DocProperties` scan always runs even when `columns` is empty so workspaces without custom
/// properties still project `primaryMode`, `journal`, and `pageWidth`. With `collect_facts`, the
/// same scan also collects the fields that the built-in property filters read.
fn scan_workspace_properties(db: &WorkspaceDb, collect_facts: bool) -> ScannedProperties {
    let definitions = WorkspaceSession::custom_property_definitions(db);
    let mut columns: PropertyColumns = definitions
        .iter()
        .filter(|row| row.is_deleted != Some(true))
        .map(|row| {
            (
                row.id.clone(),
                PropertyColumn {
                    kind: PropertyKind::parse(&row.property_type),
                    values: BTreeMap::new(),
                },
            )
        })
        .collect();

    let mut edgeless = HashSet::new();
    let mut journals = BTreeMap::new();
    let mut page_widths = BTreeMap::new();
    let mut edgeless_themes = BTreeMap::new();
    let mut creators = BTreeMap::new();
    let mut updaters = BTreeMap::new();
    let mut facts = collect_facts.then(DocPropertyFacts::default);
    let mut templates = BTreeSet::new();
    if let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties) {
        let has_columns = !columns.is_empty();
        let mut template_candidates = Vec::new();
        table.for_each_row_field(|doc, field, read_text| match field {
            "primaryMode" => {
                if let Some(mode) = read_text()
                    && DocMode::from_wire(Some(mode.as_str())) == DocMode::Edgeless
                {
                    edgeless.insert(doc.to_owned());
                }
            }
            "journal" => {
                if let Some(date) = read_text() {
                    journals.insert(doc.to_owned(), date);
                }
            }
            "pageWidth" => {
                if let Some(width) = read_text()
                    && matches!(width.as_str(), "standard" | "fullWidth")
                {
                    page_widths.insert(doc.to_owned(), width);
                }
            }
            "edgelessColorTheme" => {
                let theme = read_text();
                if let Some(ref theme) = theme
                    && matches!(theme.as_str(), "light" | "dark")
                {
                    edgeless_themes.insert(doc.to_owned(), theme.clone());
                }
                if let Some(facts) = facts.as_mut() {
                    let _ = facts.visit(doc, field, &|| theme.clone());
                }
            }
            "createdBy" => {
                let raw = read_text();
                if let Some(ref user_id) = raw {
                    let trimmed = user_id.trim();
                    if !trimmed.is_empty() {
                        creators.insert(doc.to_owned(), trimmed.to_owned());
                    }
                }
                if let Some(facts) = facts.as_mut() {
                    let _ = facts.visit(doc, field, &|| raw.clone());
                }
            }
            "updatedBy" => {
                let raw = read_text();
                if let Some(ref user_id) = raw {
                    let trimmed = user_id.trim();
                    if !trimmed.is_empty() {
                        updaters.insert(doc.to_owned(), trimmed.to_owned());
                    }
                }
                if let Some(facts) = facts.as_mut() {
                    let _ = facts.visit(doc, field, &|| raw.clone());
                }
            }
            _ => {
                if field == "isTemplate" {
                    template_candidates.push(doc.to_owned());
                }
                if facts
                    .as_mut()
                    .is_some_and(|facts| facts.visit(doc, field, read_text))
                {
                    return;
                }
                if has_columns
                    && let Some(id) = field.strip_prefix("custom:")
                    && let Some(column) = columns.get_mut(id)
                    && let Some(value) = read_text()
                {
                    column.values.insert(doc.to_owned(), value);
                }
            }
        });
        // The flag is a boolean, which the text reader of the scan does not read.
        table.for_each_selected_row_bool(&template_candidates, "isTemplate", |doc, flag| {
            if flag {
                templates.insert(doc.to_owned());
            }
        });
    }

    ScannedProperties {
        definitions,
        columns,
        edgeless,
        journals,
        page_widths,
        edgeless_themes,
        creators,
        updaters,
        templates,
        facts,
    }
}

/// Project document properties and saved collection filters.
pub(super) fn project_properties_and_collections(
    db: &WorkspaceDb,
    today: Option<CivilDate>,
    tags: &[(String, String)],
) -> ProjectedProperties {
    let saved = db
        .root()
        .navigation_collections()
        .ok()
        .flatten()
        .unwrap_or_default();
    let needs_property_source = saved
        .iter()
        .flat_map(|collection| &collection.filters)
        .any(|filter| filter.kind == "property");
    let ScannedProperties {
        definitions,
        mut columns,
        edgeless,
        journals,
        page_widths,
        edgeless_themes,
        creators,
        updaters,
        templates,
        facts,
    } = scan_workspace_properties(db, needs_property_source);

    let properties = facts.map(|facts| {
        let source = PropertySource::default();
        source.replace_workspace_with_scanned(db, &definitions, columns.clone(), facts);
        Arc::new(source)
    });
    let tags_property_deleted = definitions
        .iter()
        .any(|row| row.id == "tags" && row.is_deleted == Some(true));
    let doc_properties = definitions
        .into_iter()
        .filter_map(|row| {
            let column = columns.remove(&row.id)?;
            is_addable_property_kind(&row.property_type).then(|| MobileDocProperty {
                id: row.id,
                name: row.name.unwrap_or_default(),
                kind: column.kind,
                property_type: row.property_type,
                show: row.show.unwrap_or_else(|| "always-show".to_string()),
                values: column.values,
            })
        })
        .collect();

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

    ProjectedProperties {
        edgeless,
        journals,
        page_widths,
        edgeless_themes,
        creators,
        updaters,
        doc_properties,
        tags_property_deleted,
        collections,
        collection_rules,
        templates,
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{
        HostKind,
        domain::{DocFacts, read_property_columns},
    };
    use affine_store::{
        directory::{CreateDocId, CreateDocRequest, DocId, WorkspaceDirectory},
        workspace_db::{CollectionFilter, DocPropertiesRow, NavigationEdit, WorkspaceCollection},
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, MobileWorkspaceBridge, seed_showcase_state};

    fn legacy_built_in_props(
        db: &WorkspaceDb,
    ) -> (
        HashSet<String>,
        BTreeMap<String, String>,
        BTreeMap<String, String>,
    ) {
        let rows = db
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|table| table.list_rows::<DocPropertiesRow>().ok())
            .unwrap_or_default();
        let mut edgeless = HashSet::new();
        let mut journals = BTreeMap::new();
        let mut page_widths = BTreeMap::new();
        for row in rows {
            if DocMode::from_wire(row.primary_mode.as_deref()) == DocMode::Edgeless {
                edgeless.insert(row.id.clone());
            }
            if let Some(date) = row.journal {
                journals.insert(row.id.clone(), date);
            }
            if let Some(width @ ("standard" | "fullWidth")) = row.page_width.as_deref() {
                page_widths.insert(row.id, width.to_string());
            }
        }
        (edgeless, journals, page_widths)
    }

    fn legacy_doc_properties(db: &WorkspaceDb) -> Vec<MobileDocProperty> {
        let mut columns = read_property_columns(db);
        WorkspaceSession::custom_property_definitions(db)
            .into_iter()
            .filter_map(|row| {
                let column = columns.remove(&row.id)?;
                is_addable_property_kind(&row.property_type).then(|| MobileDocProperty {
                    id: row.id,
                    name: row.name.unwrap_or_default(),
                    kind: column.kind,
                    property_type: row.property_type,
                    show: row.show.unwrap_or_else(|| "always-show".to_string()),
                    values: column.values,
                })
            })
            .collect()
    }

    /// A saved property filter as `(key, method, value)`.
    type PropertyFilter = (&'static str, &'static str, Option<&'static str>);

    const FACT_DOCS: [&str; 4] = ["d1", "d2", "d3", "d-missing"];

    fn doc_facts(id: &str) -> DocFacts<'_> {
        DocFacts {
            id,
            title: "",
            tags: &[],
            mode: "page",
            page_width: None,
            favorite: false,
            journal: false,
            trashed: false,
            created: None,
            updated: None,
        }
    }

    /// A workspace with custom and built-in property values on three documents and one saved
    /// collection per `(key, method, value)` filter. With `tombstone`, the built-in `createdBy`
    /// property is deleted.
    fn workspace_with_property_filters(tombstone: bool, filters: &[PropertyFilter]) -> WorkspaceDb {
        let mut db = WorkspaceDb::new("ws-facts", "u1", 3);
        db.initialize_meta().unwrap();
        let info = WorkspaceDbTableName::DocCustomPropertyInfo;
        let mut definitions = vec![
            serde_json::json!({"id": "p_text", "name": "Status", "type": "text", "index": "a1"}),
            serde_json::json!({"id": "p_gone", "type": "text", "isDeleted": true, "index": "a2"}),
            serde_json::json!({"id": "second-template", "type": "template", "index": "a3"}),
        ];
        if tombstone {
            definitions.push(serde_json::json!({
                "id": "createdBy", "type": "createdBy", "isDeleted": true, "index": "a0000006",
            }));
        }
        for row in definitions {
            db.upsert_db_row(info, &row).unwrap();
        }
        for row in [
            serde_json::json!({
                "id": "d1", "isTemplate": true, "createdBy": "u-alice",
                "edgelessColorTheme": "dark", "custom:p_text": "ready", "custom:p_gone": "old",
            }),
            serde_json::json!({
                "id": "d2", "isTemplate": false, "createdBy": "u-bob", "custom:p_text": "draft",
            }),
            serde_json::json!({"id": "d3", "isTemplate": "true", "edgelessColorTheme": "light"}),
        ] {
            db.upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                .unwrap();
        }
        for (index, (key, method, value)) in filters.iter().enumerate() {
            db.edit_navigation(
                &NavigationEdit::CreateCollection(WorkspaceCollection {
                    id: format!("col-{index}"),
                    name: (*key).into(),
                    allow_list: Vec::new(),
                    filters: vec![CollectionFilter {
                        kind: "property".into(),
                        key: (*key).into(),
                        method: (*method).into(),
                        value: value.map(str::to_owned),
                    }],
                }),
                100,
            )
            .unwrap();
        }
        db
    }

    fn projected_filter(projection: &ProjectedProperties, index: usize) -> &FilterRule {
        match &projection.collection_rules[&format!("col-{index}")][0] {
            CollectionRule::Filter(filter) => filter,
            rule => panic!("expected a property filter, got {rule:?}"),
        }
    }

    #[test]
    fn single_pass_property_source_matches_rescan_and_keeps_deleted_built_in_tombstone() {
        const FILTERS: [PropertyFilter; 7] = [
            ("p_text", "is", Some("ready")),
            ("p_gone", "is", Some("old")),
            ("template", "is", Some("true")),
            ("second-template", "is", Some("false")),
            ("createdBy", "include", Some("u-alice")),
            ("edgelessTheme", "is", Some("system")),
            ("edgelessTheme", "is-not", Some("dark")),
        ];
        for tombstone in [true, false] {
            let db = workspace_with_property_filters(tombstone, &FILTERS);
            let projection = project_properties_and_collections(&db, None, &[]);
            let rescanned = PropertySource::default();
            rescanned.replace_workspace(&db);
            let rescanned_scope = Arc::new(FilterScope {
                tags: Some(Default::default()),
                properties: Some(Arc::new(rescanned)),
                ..FilterScope::default()
            });
            for (index, (key, method, value)) in FILTERS.into_iter().enumerate() {
                let single_pass = projected_filter(&projection, index);
                let source = single_pass
                    .scope()
                    .properties
                    .as_ref()
                    .expect("property source");
                assert_eq!(source.read().as_ref(), &read_property_columns(&db));
                let rescan = FilterRule::new(
                    FilterParams {
                        kind: "property".into(),
                        key: key.into(),
                        method: method.into(),
                        value: value.map(str::to_owned),
                    },
                    Arc::clone(&rescanned_scope),
                );
                for doc in FACT_DOCS {
                    assert_eq!(
                        single_pass.matches(&doc_facts(doc)),
                        rescan.matches(&doc_facts(doc)),
                        "tombstone {tombstone}, filter {key} {method} {value:?}, doc {doc}"
                    );
                }
            }
            let created_by = projected_filter(&projection, 4).matches(&doc_facts("d1"));
            assert_eq!(created_by, if tombstone { None } else { Some(true) });
            assert_eq!(
                projected_filter(&projection, 1).matches(&doc_facts("d1")),
                None
            );
        }
    }

    #[test]
    fn single_pass_property_filters_match_custom_template_creator_and_edgeless_theme_fields() {
        type Expected = [Option<bool>; 4];
        const CASES: [(PropertyFilter, Expected); 7] = [
            (
                ("p_text", "is", Some("ready")),
                [Some(true), Some(false), Some(false), Some(false)],
            ),
            (
                ("p_text", "is-not", Some("ready")),
                [Some(false), Some(true), Some(true), Some(true)],
            ),
            (
                ("template", "is", Some("true")),
                [Some(true), Some(false), Some(false), Some(false)],
            ),
            (
                ("second-template", "is", Some("false")),
                [Some(false), Some(true), Some(true), Some(true)],
            ),
            (
                ("createdBy", "include", Some("u-bob,u-carol")),
                [Some(false), Some(true), Some(false), Some(false)],
            ),
            (
                ("edgelessTheme", "is", Some("light")),
                [Some(false), Some(false), Some(true), Some(false)],
            ),
            (
                ("edgelessTheme", "is", Some("system")),
                [Some(false), Some(true), Some(false), Some(true)],
            ),
        ];
        let filters = CASES.map(|(filter, _)| filter);
        let db = workspace_with_property_filters(false, &filters);
        let projection = project_properties_and_collections(&db, None, &[]);
        assert_eq!(projection.doc_properties, legacy_doc_properties(&db));
        for (index, ((key, method, value), expected)) in CASES.into_iter().enumerate() {
            let filter = projected_filter(&projection, index);
            let actual = FACT_DOCS.map(|doc| filter.matches(&doc_facts(doc)));
            assert_eq!(actual, expected, "filter {key} {method} {value:?}");
        }
    }

    #[test]
    fn single_pass_projects_built_in_doc_properties_without_custom_property_definitions() {
        let mut db = WorkspaceDb::new("ws-no-custom", "u1", 1);
        db.initialize_meta().unwrap();
        let mut dir = WorkspaceDirectory::new(db);
        for (id, title) in [
            ("doc-edgeless", "Canvas"),
            ("doc-journal", "Daily"),
            ("doc-standard", "Standard"),
            ("doc-deleted", "Deleted"),
        ] {
            dir.create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new(id).unwrap()),
                title: title.into(),
                mode: DocMode::Page,
                now_ms: 100,
            })
            .unwrap();
        }
        let table = WorkspaceDbTableName::DocProperties;
        for row in [
            serde_json::json!({
                "id": "doc-edgeless",
                "primaryMode": "edgeless",
                "pageWidth": "fullWidth"
            }),
            serde_json::json!({
                "id": "doc-journal",
                "primaryMode": "page",
                "journal": "2026-12-09",
                "pageWidth": "unsupportedWidth"
            }),
            serde_json::json!({
                "id": "doc-standard",
                "pageWidth": "standard"
            }),
            serde_json::json!({
                "id": "doc-deleted",
                "primaryMode": "edgeless",
                "journal": "2026-12-01",
                "pageWidth": "fullWidth"
            }),
        ] {
            dir.db_mut().upsert_db_row(table, &row).unwrap();
        }
        dir.db_mut()
            .soft_delete_db_row(table, "doc-deleted")
            .unwrap();

        let db = dir.into_db();
        assert!(WorkspaceSession::custom_property_definitions(&db).is_empty());

        let projected = project_properties_and_collections(&db, None, &[]);
        let (exp_edgeless, exp_journals, exp_widths) = legacy_built_in_props(&db);
        assert_eq!(projected.edgeless, exp_edgeless);
        assert_eq!(projected.journals, exp_journals);
        assert_eq!(projected.page_widths, exp_widths);
        assert!(projected.doc_properties.is_empty());

        let session =
            WorkspaceSession::from_local_workspace_db(db, 1, HostKind::Native, 200).unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        crate::show_session_workspace(&mut state, bridge.session());
        bridge.sync_into_state(&mut state, 200);

        let ws = state.active_workspace();
        assert_eq!(
            ws.doc("doc-edgeless").unwrap().primary_mode,
            DocMode::Edgeless
        );
        assert_eq!(
            ws.doc_page_widths.get("doc-edgeless").map(String::as_str),
            Some("fullWidth")
        );
        assert_eq!(
            ws.doc("doc-journal").unwrap().journal_date.as_deref(),
            Some("2026-12-09")
        );
        assert!(!ws.doc_page_widths.contains_key("doc-journal"));
        assert_eq!(
            ws.doc_page_widths.get("doc-standard").map(String::as_str),
            Some("standard")
        );
        assert_eq!(ws.doc("doc-deleted").unwrap().primary_mode, DocMode::Page);
        assert_eq!(ws.doc("doc-deleted").unwrap().journal_date, None);
    }

    #[test]
    fn a_saved_template_property_rule_reads_the_shared_document_flag() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        db.initialize_meta().unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &serde_json::json!({
                "id": "second-template", "name": "Template 2", "type": "template",
            }),
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({
                "id": "template-page", "isTemplate": true,
            }),
        )
        .unwrap();
        db.edit_navigation(
            &NavigationEdit::CreateCollection(WorkspaceCollection {
                id: "templates".into(),
                name: "Templates".into(),
                allow_list: Vec::new(),
                filters: vec![CollectionFilter {
                    kind: "property".into(),
                    key: "second-template".into(),
                    method: "is".into(),
                    value: Some("true".into()),
                }],
            }),
            100,
        )
        .unwrap();

        let projection = project_properties_and_collections(&db, None, &[]);
        let CollectionRule::Filter(filter) = &projection.collection_rules["templates"][0] else {
            panic!("expected property filter");
        };
        for (id, expected) in [("template-page", true), ("ordinary-page", false)] {
            assert_eq!(
                filter.matches(&DocFacts {
                    id,
                    title: "",
                    tags: &[],
                    mode: "page",
                    page_width: None,
                    favorite: false,
                    journal: false,
                    trashed: false,
                    created: None,
                    updated: None,
                }),
                Some(expected)
            );
        }
        assert_eq!(projection.doc_properties.len(), 1);
        assert_eq!(projection.doc_properties[0].id, "second-template");
        assert_eq!(projection.doc_properties[0].property_type, "template");
    }

    #[test]
    fn templates_project_from_the_boolean_document_flag() {
        let mut db = WorkspaceDb::new("workspace", "user", 1);
        db.initialize_meta().unwrap();
        for row in [
            serde_json::json!({"id": "flagged", "isTemplate": true}),
            serde_json::json!({"id": "cleared", "isTemplate": false}),
            serde_json::json!({"id": "text-flag", "isTemplate": "true"}),
            serde_json::json!({"id": "plain", "primaryMode": "page"}),
        ] {
            db.upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
                .unwrap();
        }
        let projection = project_properties_and_collections(&db, None, &[]);
        assert_eq!(
            projection.templates,
            BTreeSet::from(["flagged".to_string()])
        );
    }

    #[test]
    fn single_pass_matches_legacy_multi_pass_across_all_property_kinds_and_filters() {
        let mut db = WorkspaceDb::new("ws-rich-props", "u1", 2);
        db.initialize_meta().unwrap();
        let info = WorkspaceDbTableName::DocCustomPropertyInfo;
        let props = WorkspaceDbTableName::DocProperties;

        for row in [
            serde_json::json!({
                "id": "p_text",
                "name": "Status",
                "type": "text",
                "show": "always-show",
                "index": "a2"
            }),
            serde_json::json!({
                "id": "p_num",
                "name": "Score",
                "type": "number",
                "show": "hide-when-empty",
                "index": "a0"
            }),
            serde_json::json!({
                "id": "p_check",
                "name": "Done",
                "type": "checkbox",
                "index": "a1"
            }),
            serde_json::json!({
                "id": "p_date",
                "name": "Due",
                "type": "date",
                "show": "always-hide",
                "index": "a3"
            }),
            serde_json::json!({
                "id": "p_select",
                "name": "Stage",
                "type": "select",
                "index": "a4"
            }),
            serde_json::json!({
                "id": "p_multi",
                "name": "Labels",
                "type": "multiSelect",
                "index": "a5"
            }),
            serde_json::json!({
                "id": "p_other",
                "name": "Rating",
                "type": "rating",
                "index": "a6"
            }),
            serde_json::json!({
                "id": "p_deleted",
                "name": "Removed",
                "type": "text",
                "isDeleted": true,
                "index": "a7"
            }),
        ] {
            db.upsert_db_row(info, &row).unwrap();
        }

        for row in [
            serde_json::json!({
                "id": "d1",
                "primaryMode": "edgeless",
                "journal": "2026-12-08",
                "pageWidth": "fullWidth",
                "custom:p_text": "ready",
                "custom:p_num": "42",
                "custom:p_check": "true",
                "custom:p_date": "2026-12-10",
                "custom:p_select": "beta",
                "custom:p_multi": "mobile,perf",
                "custom:p_other": "5",
                "custom:p_deleted": "ignored"
            }),
            serde_json::json!({
                "id": "d2",
                "primaryMode": "page",
                "pageWidth": "standard",
                "custom:p_text": 123,
                "custom:p_num": "7",
                "custom:p_check": "false",
                "custom:p_select": "alpha"
            }),
            serde_json::json!({
                "id": "d3",
                "primaryMode": "edgeless",
                "custom:p_text": "trashed"
            }),
        ] {
            db.upsert_db_row(props, &row).unwrap();
        }
        db.soft_delete_db_row(props, "d3").unwrap();

        let scanned = scan_workspace_properties(&db, false);
        assert_eq!(scanned.columns, read_property_columns(&db));
        assert_eq!(scanned.columns["p_select"].kind, PropertyKind::Other);
        assert_eq!(scanned.columns["p_multi"].kind, PropertyKind::Other);
        assert_eq!(scanned.columns["p_other"].kind, PropertyKind::Other);
        assert!(!scanned.columns.contains_key("p_deleted"));

        let (exp_edgeless, exp_journals, exp_widths) = legacy_built_in_props(&db);
        let exp_doc_props = legacy_doc_properties(&db);

        // Case 1: no property-filtered collection (zero-clone fast path)
        let without_filter = project_properties_and_collections(&db, None, &[]);
        assert_eq!(without_filter.edgeless, exp_edgeless);
        assert_eq!(without_filter.journals, exp_journals);
        assert_eq!(without_filter.page_widths, exp_widths);
        assert_eq!(without_filter.doc_properties, exp_doc_props);
        let projected_ids: Vec<&str> = without_filter
            .doc_properties
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(projected_ids, vec!["p_num", "p_check", "p_text", "p_date"]);

        // Case 2: saved collections with property filters (supported + PropertyKind::Other)
        for (cid, key, method, value) in [
            ("col-text", "p_text", "is", Some("ready")),
            ("col-other", "p_select", "is", Some("beta")),
        ] {
            db.edit_navigation(
                &NavigationEdit::CreateCollection(WorkspaceCollection {
                    id: cid.into(),
                    name: cid.into(),
                    allow_list: Vec::new(),
                    filters: vec![CollectionFilter {
                        kind: "property".into(),
                        key: key.into(),
                        method: method.into(),
                        value: value.map(str::to_owned),
                    }],
                }),
                500,
            )
            .unwrap();
        }

        let with_filter = project_properties_and_collections(&db, None, &[]);
        assert_eq!(with_filter.edgeless, exp_edgeless);
        assert_eq!(with_filter.journals, exp_journals);
        assert_eq!(with_filter.page_widths, exp_widths);
        assert_eq!(with_filter.doc_properties, exp_doc_props);

        let d1_facts = DocFacts {
            id: "d1",
            title: "Doc 1",
            tags: &[],
            mode: "edgeless",
            page_width: Some("fullWidth"),
            favorite: false,
            journal: true,
            trashed: false,
            created: Some(100),
            updated: Some(100),
        };
        let d2_facts = DocFacts {
            id: "d2",
            ..d1_facts
        };
        let CollectionRule::Filter(text_rule) = &with_filter.collection_rules["col-text"][0] else {
            panic!("expected filter rule for col-text");
        };
        let source_columns = text_rule
            .scope()
            .properties
            .as_ref()
            .expect("property filter attaches PropertySource")
            .read();
        assert_eq!(source_columns.as_ref(), &read_property_columns(&db));
        assert_eq!(text_rule.matches(&d1_facts), Some(true));
        assert_eq!(text_rule.matches(&d2_facts), Some(false));

        // PropertyKind::Other stays in PropertySource so the evaluator treats it as unsupported
        // rather than missing, matching read_property_columns(db).
        let CollectionRule::Filter(other_rule) = &with_filter.collection_rules["col-other"][0]
        else {
            panic!("expected filter rule for col-other");
        };
        assert_eq!(other_rule.matches(&d1_facts), None);
    }

    #[test]
    fn edgeless_color_theme_projects_light_and_dark_from_doc_properties() {
        let mut db = WorkspaceDb::new("ws-edgeless-theme", "u1", 902);
        db.initialize_meta().unwrap();
        let table = WorkspaceDbTableName::DocProperties;
        for row in [
            serde_json::json!({ "id": "d-dark", "edgelessColorTheme": "dark" }),
            serde_json::json!({ "id": "d-light", "edgelessColorTheme": "light" }),
            serde_json::json!({ "id": "d-system", "edgelessColorTheme": "system" }),
        ] {
            db.upsert_db_row(table, &row).unwrap();
        }
        let projected = project_properties_and_collections(&db, None, &[]);
        assert_eq!(
            projected.edgeless_themes.get("d-dark").map(String::as_str),
            Some("dark")
        );
        assert_eq!(
            projected.edgeless_themes.get("d-light").map(String::as_str),
            Some("light")
        );
        assert!(!projected.edgeless_themes.contains_key("d-system"));
    }
}
