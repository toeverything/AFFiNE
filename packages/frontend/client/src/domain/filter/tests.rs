use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::property::js_number;
use super::*;

#[test]
fn workspace_property_ids_select_all_document_metadata_filter_types() {
    use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName};
    use serde_json::json;

    let mut db = WorkspaceDb::new("workspace", "user", 1);
    let types = [
        ("journal", "is", Some("true")),
        ("docPrimaryMode", "is", Some("edgeless")),
        ("pageWidth", "is", Some("fullWidth")),
        ("edgelessTheme", "is", Some("dark")),
        ("createdAt", "after", Some("2026-12-01")),
        ("updatedAt", "is-not-empty", None),
        ("createdBy", "include", Some("another,member")),
        ("updatedBy", "include", Some("another,editor")),
        ("tags", "include-all", Some("important")),
        ("template", "is", Some("true")),
    ];
    for (kind, _, _) in types {
        db.upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &json!({
                "id": format!("copy-{kind}"), "type": kind,
            }),
        )
        .unwrap();
    }
    db.upsert_db_row(
        WorkspaceDbTableName::DocProperties,
        &json!({
            "id": "populated", "isTemplate": true, "createdBy": "member", "updatedBy": "editor",
            "edgelessColorTheme": "dark",
        }),
    )
    .unwrap();
    let source = Arc::new(PropertySource::default());
    source.replace_workspace(&db);
    let scope = FilterScope {
        properties: Some(source),
        ..FilterScope::default()
    };
    let tags = [String::from("important")];
    let empty = DocFacts {
        id: "empty",
        title: "",
        tags: &[],
        mode: "page",
        page_width: None,
        favorite: false,
        journal: false,
        trashed: false,
        created: None,
        updated: None,
    };
    let populated = DocFacts {
        id: "populated",
        tags: &tags,
        mode: "edgeless",
        page_width: Some("fullWidth"),
        journal: true,
        created: Some(1_796_342_400_000),
        updated: Some(1_796_342_400_000),
        ..empty
    };
    for (kind, method, value) in types.into_iter().chain([
        ("createdAt", "is-not-empty", None),
        ("updatedAt", "after", Some("2026-12-01")),
        ("tags", "is-not-empty", None),
    ]) {
        let filter =
            CompiledFilter::new("property", &format!("copy-{kind}"), method, value, &scope);
        let mut scratch = String::new();
        assert_eq!(
            filter.matches(&populated, &mut scratch),
            Some(true),
            "{kind} {method}"
        );
        assert_eq!(
            filter.matches(&empty, &mut scratch),
            Some(false),
            "{kind} {method}"
        );
    }
}

#[test]
fn system_people_and_shared_filters_read_workspace_facts() {
    use affine_store::workspace_db::{WorkspaceDb, WorkspaceDbTableName};
    use serde_json::json;

    let mut db = WorkspaceDb::new("workspace", "user", 1);
    db.upsert_db_row(
        WorkspaceDbTableName::DocProperties,
        &json!({ "id": "doc", "createdBy": "lin", "updatedBy": "mei" }),
    )
    .unwrap();
    let source = Arc::new(PropertySource::default());
    source.replace_workspace(&db);
    let known = FilterScope {
        properties: Some(source),
        shared: Some(BTreeSet::from(["doc".to_owned()])),
        ..FilterScope::default()
    };
    let unknown = FilterScope::default();
    let doc = DocFacts {
        id: "doc",
        title: "",
        tags: &[],
        mode: "page",
        page_width: None,
        favorite: false,
        journal: false,
        trashed: false,
        created: None,
        updated: None,
    };
    let other = DocFacts { id: "other", ..doc };
    // (key, method, value, doc, known facts, unknown facts)
    for (key, method, value, facts, expected, without) in [
        ("createdBy", "include", Some("lin"), &doc, Some(true), None),
        (
            "createdBy",
            "include",
            Some("mei,lin"),
            &doc,
            Some(true),
            None,
        ),
        ("createdBy", "include", Some("mei"), &doc, Some(false), None),
        ("createdBy", "include", Some(""), &doc, Some(false), None),
        ("createdBy", "include", None, &doc, Some(false), None),
        (
            "createdBy",
            "include",
            Some("lin"),
            &other,
            Some(false),
            None,
        ),
        ("updatedBy", "include", Some("mei"), &doc, Some(true), None),
        (
            "updatedBy",
            "include",
            Some(",mei,"),
            &doc,
            Some(true),
            None,
        ),
        ("updatedBy", "include", Some("lin"), &doc, Some(false), None),
        (
            "updatedBy",
            "include",
            Some("mei"),
            &other,
            Some(false),
            None,
        ),
        ("updatedBy", "is", Some("mei"), &doc, None, None),
        ("shared", "is", Some("true"), &doc, Some(true), None),
        ("shared", "is", Some("true"), &other, Some(false), None),
        ("shared", "is", Some("false"), &doc, Some(false), None),
        ("shared", "is", Some("false"), &other, Some(true), None),
        ("shared", "is", Some("maybe"), &doc, None, None),
        ("shared", "is", None, &doc, None, None),
        ("shared", "is-not", Some("true"), &doc, None, None),
    ] {
        let mut scratch = String::new();
        for (scope, expected) in [(&known, expected), (&unknown, without)] {
            let filter = CompiledFilter::new("system", key, method, value, scope);
            assert_eq!(
                filter.matches(facts, &mut scratch),
                expected,
                "{key} {method} {value:?} {}",
                facts.id
            );
        }
    }
    // A stored collection filter reads the same facts.
    let rule = |key: &str, value: &str| {
        CollectionRule::Filter(FilterRule::new(
            FilterParams {
                kind: "system".into(),
                key: key.into(),
                method: if key == "shared" { "is" } else { "include" }.into(),
                value: Some(value.into()),
            },
            Arc::new(known.clone()),
        ))
    };
    assert!(collection_holds(&[rule("updatedBy", "mei")], &doc));
    assert!(collection_holds(&[rule("shared", "false")], &other));
    assert!(!collection_holds(&[rule("createdBy", "mei")], &doc));
}

#[test]
fn civil_dates_round_trip_and_start_relative_ranges() {
    for text in ["1969-12-31", "1970-01-01", "2000-02-29", "2026-12-03"] {
        let date = CivilDate::parse(text).unwrap();
        assert_eq!(date.to_string(), text);
    }
    for text in ["2026-02-29", "2026-13-01", "2026-1-01", "x026-01-01"] {
        assert_eq!(CivilDate::parse(text), None, "{text}");
    }
    assert_eq!(
        CivilDate::from_unix_ms(-1),
        CivilDate::parse("1969-12-31").unwrap()
    );
    // 2026-12-03 is a Thursday.
    let today = CivilDate::parse("2026-12-03").unwrap();
    for (method, start) in [
        ("last-3-days", "2026-11-30"),
        ("last-30-days", "2026-11-03"),
        ("this-week", "2026-11-29"),
        ("this-month", "2026-12-01"),
        ("this-quarter", "2026-10-01"),
        ("this-year", "2026-01-01"),
    ] {
        assert_eq!(today.range_start(method).unwrap().to_string(), start);
    }
}

#[test]
fn collection_filters_match_like_the_web_client() {
    let date = |text| CivilDate::parse(text);
    // Noon UTC of a date.
    let noon = |text| date(text).map(|date: CivilDate| i64::from(date.0) * 86_400_000 + 43_200_000);
    let scope = Arc::new(FilterScope {
        today: date("2026-12-03"),
        calendar: LocalCalendar::default(),
        tags: Some(BTreeSet::from(["a".into(), "b".into(), "c".into()])),
        created: BTreeMap::from([("doc".into(), noon("2026-11-01").unwrap())]),
        properties: None,
        shared: None,
    });
    let tags = vec!["a".to_owned(), "b".to_owned(), "deleted".to_owned()];
    let doc = DocFacts {
        id: "doc",
        title: "Weekly Standup",
        tags: &tags,
        mode: "edgeless",
        page_width: None,
        favorite: true,
        journal: false,
        trashed: false,
        created: None,
        updated: noon("2026-12-02"),
    };
    let rule = |key: &str, method: &str, value: Option<&str>| {
        FilterRule::new(
            FilterParams {
                kind: "system".into(),
                key: key.into(),
                method: method.into(),
                value: value.map(Into::into),
            },
            scope.clone(),
        )
    };
    for (key, method, value, expected) in [
        ("tags", "include-all", Some("a,b"), Some(true)),
        ("tags", "include-all", Some("a,c"), Some(false)),
        ("tags", "include-all", Some("a,missing"), Some(true)),
        ("tags", "include-all", Some("missing"), Some(false)),
        ("tags", "include-any-of", Some("c,b"), Some(true)),
        ("tags", "not-include-all", Some("a,c"), Some(true)),
        ("tags", "not-include-any-of", Some("c"), Some(true)),
        ("tags", "not-include-any-of", Some(""), Some(false)),
        ("tags", "is-not-empty", None, Some(true)),
        ("tags", "is-empty", None, Some(false)),
        ("createdAt", "after", Some("2026-11-01"), Some(true)),
        ("createdAt", "before", Some("2026-10-31"), Some(false)),
        ("createdAt", "last-30-days", None, Some(false)),
        ("createdAt", "this-quarter", None, Some(true)),
        (
            "updatedAt",
            "between",
            Some("2026-12-01,2026-12-02"),
            Some(true),
        ),
        ("updatedAt", "this-week", None, Some(true)),
        ("updatedAt", "is-empty", None, Some(false)),
        ("favorite", "is", Some("true"), Some(true)),
        ("favorite", "is", Some("maybe"), None),
        ("journal", "is", Some("false"), Some(true)),
        ("journal", "is-not", Some("false"), Some(false)),
        ("docPrimaryMode", "is", Some("edgeless"), Some(true)),
        ("docPrimaryMode", "is-not", Some("edgeless"), Some(false)),
        ("pageWidth", "is", Some("standard"), Some(true)),
        ("pageWidth", "is-not", Some("fullWidth"), Some(true)),
        ("title", "match", Some("standup"), Some(true)),
        ("shared", "is", Some("true"), None),
        ("tags", "unknown", None, None),
    ] {
        assert_eq!(
            rule(key, method, value).matches(&doc),
            expected,
            "{key} {method} {value:?}"
        );
    }

    let filter = |key, method, value| CollectionRule::Filter(rule(key, method, value));
    let unsupported = || filter("shared", "is", Some("true"));
    let edgeless = || filter("docPrimaryMode", "is", Some("edgeless"));
    let journal = || filter("journal", "is", Some("true"));
    let listed = || CollectionRule::IncludeDocIds(vec!["doc".into()]);
    for (rules, expected) in [
        (vec![], false),
        (vec![listed()], true),
        (vec![edgeless()], true),
        (vec![edgeless(), journal()], false),
        (vec![journal(), listed()], true),
        (
            vec![
                CollectionRule::IncludeDocIds(vec!["other".into()]),
                listed(),
            ],
            true,
        ),
        (
            vec![
                CollectionRule::IncludeDocIds(vec!["other".into()]),
                edgeless(),
            ],
            true,
        ),
        (
            vec![CollectionRule::IncludeDocIds(vec!["other".into()])],
            false,
        ),
        (vec![edgeless(), unsupported()], true),
        (vec![unsupported(), edgeless()], false),
    ] {
        assert_eq!(collection_holds(&rules, &doc), expected, "{rules:?}");
        let compiled = CompiledCollection::new(&rules);
        let mut scratch = String::new();
        assert_eq!(compiled.matches(&doc, &mut scratch), expected, "{rules:?}");
        assert!(!compiled.matches(
            &DocFacts {
                trashed: true,
                ..doc
            },
            &mut scratch
        ));
    }
    let trashed = DocFacts {
        trashed: true,
        ..doc
    };
    assert!(!collection_holds(&[listed()], &trashed));
}

#[test]
fn custom_property_filters_match_like_the_web_client() {
    let column = |kind: &str, values: [(&str, &str); 2]| PropertyColumn {
        kind: PropertyKind::parse(kind),
        values: values
            .into_iter()
            .map(|(doc, value)| (doc.into(), value.into()))
            .collect(),
    };
    let columns = PropertyColumns::from([
        ("state".into(), column("text", [("a", "ready"), ("b", "")])),
        ("score".into(), column("number", [("a", "5"), ("b", "")])),
        (
            "done".into(),
            column("checkbox", [("a", "true"), ("b", "false")]),
        ),
        (
            "due".into(),
            column("date", [("a", "2026-12-01"), ("b", "")]),
        ),
        ("rating".into(), column("rating", [("a", "3"), ("b", "")])),
    ]);
    let scope = Arc::new(FilterScope {
        today: CivilDate::parse("2026-12-03"),
        properties: Some(Arc::new(PropertySource::new(columns))),
        ..FilterScope::default()
    });
    let rule = |key: &str, method: &str, value: Option<&str>, scope: &Arc<FilterScope>| {
        FilterRule::new(
            FilterParams {
                kind: "property".into(),
                key: key.into(),
                method: method.into(),
                value: value.map(Into::into),
            },
            Arc::clone(scope),
        )
    };
    let doc = |id| DocFacts {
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
    };
    // Document `c` has no value for any property.
    const T: Option<bool> = Some(true);
    const F: Option<bool> = Some(false);
    for (key, method, value, expected) in [
        ("state", "is", Some("ready"), [T, F, F]),
        ("state", "is", Some(""), [F, T, F]),
        ("state", "is", None, [F, F, T]),
        ("state", "is-not", Some("ready"), [F, T, T]),
        ("state", "is-not-empty", None, [T, F, F]),
        ("state", "is-empty", None, [F, T, T]),
        ("state", "contains", Some("r"), [None; 3]),
        ("score", "=", Some("5"), [T, F, F]),
        ("score", "=", Some("0"), [F, T, F]),
        ("score", "=", None, [F, F, F]),
        ("score", "≠", Some("5"), [F, T, F]),
        ("score", ">", Some("1"), [T, F, F]),
        ("score", "<", Some("1"), [F, T, F]),
        ("score", "≥", Some(" 5 "), [T, F, F]),
        ("score", "≤", Some("5"), [T, T, F]),
        ("score", "is-empty", None, [F, T, T]),
        ("score", "is-not-empty", None, [T, F, F]),
        ("score", "is", Some("5"), [None; 3]),
        ("done", "is", Some("true"), [T, F, F]),
        ("done", "is", Some("false"), [F, T, T]),
        ("done", "is-not", Some("true"), [F, T, T]),
        ("done", "is-empty", None, [None; 3]),
        ("due", "after", Some("2026-11-30"), [T, F, F]),
        ("due", "before", Some("2026-11-30"), [F, F, F]),
        ("due", "between", Some("2026-12-01,2026-12-01"), [T, F, F]),
        ("due", "this-month", None, [T, F, F]),
        ("due", "is-empty", None, [F, T, T]),
        ("due", "between", Some("2026-12-01"), [None; 3]),
        ("due", "after", None, [None; 3]),
        ("rating", "is", Some("3"), [None; 3]),
        ("deleted", "is", Some("ready"), [None; 3]),
    ] {
        let rule = rule(key, method, value, &scope);
        let actual = ["a", "b", "c"].map(|id| rule.matches(&doc(id)));
        assert_eq!(actual, expected, "{key} {method} {value:?}");
    }
    // A prepared filter reads the current properties: new values, a new type, and a
    // deleted property.
    let ready = rule("state", "is", Some("ready"), &scope);
    let source = scope.properties.as_ref().unwrap();
    for (columns, expected) in [
        (
            PropertyColumns::from([(
                "state".into(),
                column("text", [("a", "draft"), ("b", "ready")]),
            )]),
            [F, T, F],
        ),
        (
            PropertyColumns::from([("state".into(), column("number", [("a", "1"), ("b", "")]))]),
            [None; 3],
        ),
        (PropertyColumns::new(), [None; 3]),
    ] {
        source.replace(columns);
        assert_eq!(["a", "b", "c"].map(|id| ready.matches(&doc(id))), expected);
    }
    // Without the custom properties of the workspace, a property filter is an error.
    let unread = Arc::new(FilterScope::default());
    assert_eq!(
        rule("state", "is", Some("ready"), &unread).matches(&doc("a")),
        None
    );
}

#[test]
fn js_number_reads_text_like_javascript() {
    for (text, expected) in [
        ("", 0.0),
        (" \n", 0.0),
        (" 12 ", 12.0),
        ("-1.5", -1.5),
        ("1.", 1.0),
        (".5", 0.5),
        ("1e3", 1000.0),
        ("0x10", 16.0),
        ("0b11", 3.0),
        ("Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
    ] {
        assert_eq!(js_number(text), expected, "{text:?}");
    }
    for text in [
        "abc", ".", "1e", "1_0", "inf", "NaN", "0x", "-0x10", "\u{85}1",
    ] {
        assert!(js_number(text).is_nan(), "{text:?}");
    }
}

#[test]
fn saved_filter_preparation_does_not_change_its_serialized_form_or_equality() {
    let params = FilterParams {
        kind: "system".into(),
        key: "title".into(),
        method: "match".into(),
        value: Some("A".into()),
    };
    let rule = FilterRule::new(params, Arc::new(FilterScope::default()));
    let json = serde_json::to_value(&rule).unwrap();
    assert_eq!(json.as_object().unwrap().len(), 1);
    let loaded: FilterRule = serde_json::from_value(json).unwrap();
    assert_eq!(loaded, rule);
    let doc = DocFacts {
        id: "id",
        title: "Memo a",
        tags: &[],
        mode: "page",
        page_width: None,
        favorite: false,
        journal: false,
        trashed: false,
        created: None,
        updated: None,
    };
    assert_eq!(loaded.matches(&doc), Some(true));
    assert_eq!(loaded, rule);
}

#[test]
fn compiled_title_filter_matches_unicode_lowercase_substrings() {
    let scope = FilterScope::default();
    let mut scratch = String::new();
    for needle in ["", "old", "É", "i", "\u{307}", "σ", "ς", "ΟΣ", "İ", "🌱"] {
        let filter = CompiledFilter::new("system", "title", "match", Some(needle), &scope);
        for title in [
            "",
            "OLD",
            "CAFÉ",
            "İstanbul",
            "ΟΣ",
            "Ο'ΣΑ",
            "ΟΣ\u{301}",
            "ǅΣ",
            "🌱",
        ] {
            let doc = DocFacts {
                id: "",
                title,
                tags: &[],
                mode: "page",
                page_width: None,
                favorite: false,
                journal: false,
                trashed: false,
                created: None,
                updated: None,
            };
            assert_eq!(
                filter.matches(&doc, &mut scratch),
                Some(title.to_lowercase().contains(&needle.to_lowercase())),
                "{title:?} / {needle:?}"
            );
        }
    }
}

#[test]
fn date_filters_compare_local_calendar_days_around_midnight() {
    // 2026-12-03 14:30Z and 15:30Z are 23:30 and 00:30 in Tokyo (UTC+9); 2026-12-04 07:30Z
    // and 08:30Z are 23:30 and 00:30 in Los Angeles (UTC-8).
    let tokyo = LocalCalendar::new(|_| 9 * 60);
    let los_angeles = LocalCalendar::new(|_| -8 * 60);
    let date = |text| CivilDate::parse(text);
    for (calendar, today, before, after) in [
        (&tokyo, "2026-12-04", 1_796_308_200_000, 1_796_311_800_000),
        (
            &los_angeles,
            "2026-12-04",
            1_796_369_400_000,
            1_796_373_000_000,
        ),
    ] {
        assert_eq!(calendar.date(before), date("2026-12-03").unwrap());
        assert_eq!(calendar.date(after), date("2026-12-04").unwrap());
        let scope = Arc::new(FilterScope {
            today: date(today),
            calendar: calendar.clone(),
            ..FilterScope::default()
        });
        let rule = |key: &str, method: &str, value: Option<&str>| {
            FilterRule::new(
                FilterParams {
                    kind: "system".into(),
                    key: key.into(),
                    method: method.into(),
                    value: value.map(Into::into),
                },
                scope.clone(),
            )
        };
        for (method, value, matches_before, matches_after) in [
            ("after", Some("2026-12-04"), false, true),
            ("before", Some("2026-12-03"), true, false),
            ("between", Some("2026-12-04,2026-12-04"), false, true),
            ("between", Some("2026-12-03,2026-12-03"), true, false),
            ("last-3-days", None, true, true),
            ("this-month", None, true, true),
        ] {
            for (key, created, updated) in [
                ("createdAt", Some(before), None),
                ("updatedAt", None, Some(before)),
            ] {
                let shifted = |ms: Option<i64>| ms.map(|_| after);
                for (ms, expected) in [
                    ((created, updated), matches_before),
                    ((shifted(created), shifted(updated)), matches_after),
                ] {
                    let doc = DocFacts {
                        id: "doc",
                        title: "",
                        tags: &[],
                        mode: "page",
                        page_width: None,
                        favorite: false,
                        journal: false,
                        trashed: false,
                        created: ms.0,
                        updated: ms.1,
                    };
                    assert_eq!(
                        rule(key, method, value).matches(&doc),
                        Some(expected),
                        "{calendar:?} {key} {method} {value:?} {ms:?}"
                    );
                }
            }
        }
    }
    // A creation time from the workspace pages also reads in the local zone.
    let scope = Arc::new(FilterScope {
        today: date("2026-12-04"),
        calendar: tokyo,
        created: BTreeMap::from([("doc".into(), 1_796_311_800_000)]),
        ..FilterScope::default()
    });
    let rule = FilterRule::new(
        FilterParams {
            kind: "system".into(),
            key: "createdAt".into(),
            method: "after".into(),
            value: Some("2026-12-04".into()),
        },
        scope,
    );
    let doc = DocFacts {
        id: "doc",
        title: "",
        tags: &[],
        mode: "page",
        page_width: None,
        favorite: false,
        journal: false,
        trashed: false,
        created: None,
        updated: None,
    };
    assert_eq!(rule.matches(&doc), Some(true));
}
