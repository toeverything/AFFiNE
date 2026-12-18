//! Tests for All docs Display menu Grouping & Ordering parity (`#508`), covering
//! `Created by`, `Last edited by`, `Edgeless theme`, `Template`, `Tags`, `Page width`,
//! `Doc mode`, and `Journal` grouping/ordering, empty buckets, cache invalidation,
//! preference persistence, and cloud/local menu rendering.

use std::{cell::RefCell, sync::Arc};

use affine_store::{
    directory::DocMode,
    workspace_db::{NavigationEdit, WorkspaceDbTableName, WorkspaceTag},
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    cache::{ExplorerOrderLru, RevSet},
    tests::ExplorerShell,
};
use crate::{
    DesktopAppState, WorkspaceKind,
    doc_store::{DesktopDocStore, DisplayPreference, ExplorerGroupBy, ExplorerOrder, PageWidth},
};

fn resolve(
    slot: &RefCell<ExplorerOrderLru>,
    store: &DesktopDocStore,
    ids: &[String],
    order: ExplorerOrder,
    ascending: bool,
    group_by: Option<ExplorerGroupBy>,
) -> super::cache::CachedExplorerOrder {
    let empty = RevSet::default();
    slot.borrow_mut().resolve(
        store,
        None,
        Arc::from(ids),
        order,
        ascending,
        group_by,
        &empty,
        false,
        &empty,
        "2026-12-03",
        ThemeMode::Light,
        Locale::En,
        "en",
    )
}

fn read_all_docs_prefs(shell: &ExplorerShell) -> DisplayPreference {
    let mut out = None;
    shell.update(|view, _, cx| {
        let ws = view.state.store.active_workspace().id.clone();
        view.explorer_prefs.update(cx, |prefs, _| {
            out = Some(
                prefs
                    .workspace_prefs(&ws)
                    .route_state(crate::doc_store::ExplorerRouteScope::AllDocs)
                    .active_prefs()
                    .clone(),
            );
        });
    });
    out.expect("all docs prefs")
}

fn assert_vertical_order(shell: &ExplorerShell, ids: &[&str], ctx: &str) {
    let mut prev_y = -1.0_f32;
    for &id in ids {
        assert!(shell.contains(id), "missing {ctx} item {id}");
        let b = shell.bounds(id);
        assert!(
            b.y > prev_y,
            "{ctx} order broken at {id}: {b:?} <= {prev_y}"
        );
        prev_y = b.y;
    }
}

fn assert_submenu_audit_clean(shell: &ExplorerShell, width: u32, height: u32, ctx: &str) {
    shell.update(|_, window, _| {
        let violations: Vec<_> = ui::audit_frame_snapshot(window.frame_snapshot())
            .into_iter()
            .filter(|v| {
                v.rule != "text-truncation"
                    && (height >= 800
                        || v.element_id.contains("desktop.explorer.menu")
                        || v.element_id.contains("desktop.explorer.submenu")
                        || v.element_id.contains("desktop.explorer.display."))
            })
            .collect();
        assert!(
            violations.is_empty(),
            "{ctx} {width}x{height}: {violations:?}"
        );
    });
}

#[test]
fn group_by_and_order_prefs_json_round_trip() {
    let groups = [
        ExplorerGroupBy::CreatedBy,
        ExplorerGroupBy::UpdatedBy,
        ExplorerGroupBy::EdgelessTheme,
        ExplorerGroupBy::Template,
        ExplorerGroupBy::Tags,
        ExplorerGroupBy::PageWidth,
        ExplorerGroupBy::DocPrimaryMode,
        ExplorerGroupBy::Journal,
    ];
    let orders = [
        ExplorerOrder::Title,
        ExplorerOrder::Tags,
        ExplorerOrder::CreatedBy,
        ExplorerOrder::UpdatedBy,
        ExplorerOrder::Updated,
        ExplorerOrder::Created,
        ExplorerOrder::EdgelessTheme,
        ExplorerOrder::PageWidth,
        ExplorerOrder::Template,
        ExplorerOrder::DocPrimaryMode,
        ExplorerOrder::Journal,
        ExplorerOrder::Property("prop-priority".into()),
    ];
    for (idx, order) in orders.into_iter().enumerate() {
        let mut pref = DisplayPreference::default();
        pref.group_by = Some(groups[idx % groups.len()].clone());
        pref.order = order.clone();
        pref.ascending = idx % 2 == 0;
        let json = serde_json::to_string(&pref).expect("serialize");
        let back: DisplayPreference = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, pref, "round-trip failed for {order:?}");
    }
}

#[test]
fn grouping_by_member_theme_and_template_handles_empty_buckets_and_cache_invalidation() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-03");
    let ws_id = store.active_workspace().id.clone();
    store.workspaces[store.active_workspace_idx].kind = WorkspaceKind::Cloud;

    let d1 = store.create_doc("Doc 1", DocMode::Page, None, 2_000_000_000_100);
    let d2 = store.create_doc("Doc 2", DocMode::Page, None, 2_000_000_000_200);
    let d3 = store.create_doc("Doc 3", DocMode::Page, None, 2_000_000_000_300);
    let d4 = store.create_doc("Doc 4", DocMode::Page, None, 2_000_000_000_400);
    let ids = vec![d1.clone(), d2.clone(), d3.clone(), d4.clone()];

    for row in [
        serde_json::json!({
            "id": d1,
            "createdBy": "u-mei",
            "updatedBy": "u-lin",
            "edgelessColorTheme": "dark",
            "isTemplate": true,
        }),
        serde_json::json!({
            "id": d2,
            "createdBy": "u-lin",
            "updatedBy": "u-ghost",
            "edgelessColorTheme": "light",
            "isTemplate": false,
        }),
        serde_json::json!({
            "id": d3,
            "createdBy": "u-ghost",
            "updatedBy": "u-lin",
        }),
    ] {
        store
            .directory
            .db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
            .unwrap();
    }

    let slot = RefCell::new(ExplorerOrderLru::default());
    let grp =
        |store: &mut DesktopDocStore, by: ExplorerGroupBy| -> Vec<(String, String, Vec<String>)> {
            resolve(&slot, store, &ids, ExplorerOrder::Title, true, Some(by))
                .groups
                .iter()
                .map(|g| (g.key.clone(), g.label.clone(), g.doc_ids.to_vec()))
                .collect()
        };
    // Before member_labels are populated, known IDs fall back to "Unknown user", unset -> "No value".
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::CreatedBy),
        vec![
            ("u-ghost".into(), "Unknown user".into(), vec![d3.clone()]),
            ("u-lin".into(), "Unknown user".into(), vec![d2.clone()]),
            ("u-mei".into(), "Unknown user".into(), vec![d1.clone()]),
            (String::new(), "No value".into(), vec![d4.clone()]),
        ]
    );

    // Populating member_labels refreshes labels and sorts buckets by display label.
    assert!(store.set_workspace_member_labels(
        &ws_id,
        [
            ("u-lin".into(), "Lin Chen".into()),
            ("u-mei".into(), "Mei Zhou".into()),
        ],
    ));
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::CreatedBy),
        vec![
            ("u-lin".into(), "Lin Chen".into(), vec![d2.clone()]),
            ("u-mei".into(), "Mei Zhou".into(), vec![d1.clone()]),
            ("u-ghost".into(), "Unknown user".into(), vec![d3.clone()]),
            (String::new(), "No value".into(), vec![d4.clone()]),
        ]
    );
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::UpdatedBy),
        vec![
            (
                "u-lin".into(),
                "Lin Chen".into(),
                vec![d1.clone(), d3.clone()]
            ),
            ("u-ghost".into(), "Unknown user".into(), vec![d2.clone()]),
            (String::new(), "No value".into(), vec![d4.clone()]),
        ]
    );
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::EdgelessTheme),
        vec![
            ("system".into(), "Auto".into(), vec![d3.clone(), d4.clone()]),
            ("light".into(), "Light".into(), vec![d2.clone()]),
            ("dark".into(), "Dark".into(), vec![d1.clone()]),
        ]
    );
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::Template),
        vec![
            ("true".into(), "Template".into(), vec![d1.clone()]),
            (
                "false".into(),
                "Not Template".into(),
                vec![d2.clone(), d3.clone(), d4.clone()]
            ),
        ]
    );

    // Direct db$docProperties write (without touch_meta) invalidates cache via properties_cache_key.
    store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({
                "id": d4,
                "isTemplate": true,
                "edgelessColorTheme": "dark",
                "createdBy": "u-lin",
            }),
        )
        .unwrap();
    assert_eq!(
        grp(&mut store, ExplorerGroupBy::Template),
        vec![
            (
                "true".into(),
                "Template".into(),
                vec![d1.clone(), d4.clone()]
            ),
            (
                "false".into(),
                "Not Template".into(),
                vec![d2.clone(), d3.clone()]
            ),
        ]
    );
}

#[test]
fn ordering_all_extended_properties_matches_js_asc_desc_and_empty_placement() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-03");
    for (id, name) in [("tag-a", "Alpha"), ("tag-b", "Beta")] {
        store
            .directory
            .db_mut()
            .edit_navigation(
                &NavigationEdit::CreateTag(WorkspaceTag {
                    id: id.into(),
                    name: name.into(),
                    color: "var(--affine-tag-blue)".into(),
                }),
                2_000_000_000,
            )
            .unwrap();
    }
    store.load_navigation();

    let d1 = store.create_doc("A", DocMode::Edgeless, None, 2_000_000_000_100);
    let d2 = store.create_doc(
        "B",
        DocMode::Page,
        Some("2026-12-03".into()),
        2_000_000_000_200,
    );
    let d3 = store.create_doc("C", DocMode::Page, None, 2_000_000_000_300);
    store.docs.get_mut(&d1).unwrap().meta.tags = vec!["tag-b".into(), "orphan-z".into()];
    store.docs.get_mut(&d2).unwrap().meta.tags = vec!["tag-a".into(), "tag-b".into()];
    store.docs.get_mut(&d3).unwrap().meta.tags = vec!["orphan-only".into()];
    store.docs.get_mut(&d1).unwrap().meta.page_width = Some(PageWidth::Full);
    store.docs.get_mut(&d2).unwrap().meta.page_width = Some(PageWidth::Standard);
    store.docs.get_mut(&d3).unwrap().meta.page_width = None;
    store.touch_meta();

    for row in [
        serde_json::json!({
            "id": d1,
            "createdBy": "u-b",
            "updatedBy": "u-a",
            "edgelessColorTheme": "dark",
            "isTemplate": true,
        }),
        serde_json::json!({
            "id": d2,
            "createdBy": "u-a",
            "updatedBy": "u-b",
            "edgelessColorTheme": "light",
            "isTemplate": false,
        }),
    ] {
        store
            .directory
            .db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
            .unwrap();
    }

    let ids = vec![d1.clone(), d2.clone(), d3.clone()];
    let slot = RefCell::new(ExplorerOrderLru::default());
    let mut ordered = |order: ExplorerOrder, asc: bool| -> Vec<String> {
        resolve(&slot, &mut store, &ids, order, asc, None)
            .order_ids
            .as_ref()
            .clone()
    };

    // Tags: d3="", d2="tag-a,tag-b", d1="tag-b" (dangling tags ignored).
    assert_eq!(
        ordered(ExplorerOrder::Tags, true),
        vec![d3.clone(), d2.clone(), d1.clone()]
    );
    assert_eq!(
        ordered(ExplorerOrder::Tags, false),
        vec![d1.clone(), d2.clone(), d3.clone()]
    );

    // CreatedBy / UpdatedBy: empty (d3) ALWAYS last in both ASC and DESC.
    assert_eq!(
        ordered(ExplorerOrder::CreatedBy, true),
        vec![d2.clone(), d1.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(ExplorerOrder::CreatedBy, false),
        vec![d1.clone(), d2.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(ExplorerOrder::UpdatedBy, true),
        vec![d1.clone(), d2.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(ExplorerOrder::UpdatedBy, false),
        vec![d2.clone(), d1.clone(), d3.clone()]
    );

    // EdgelessTheme: dark < light < system (d3 unset -> system).
    assert_eq!(
        ordered(ExplorerOrder::EdgelessTheme, true),
        vec![d1.clone(), d2.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(ExplorerOrder::EdgelessTheme, false),
        vec![d3.clone(), d2.clone(), d1.clone()]
    );

    // PageWidth: fullWidth (d1) < standard (d2, d3).
    assert_eq!(ordered(ExplorerOrder::PageWidth, true)[0], d1);
    assert_eq!(ordered(ExplorerOrder::PageWidth, false)[2], d1);

    // Template: false (d2, d3) < true (d1).
    assert_eq!(ordered(ExplorerOrder::Template, true)[2], d1);
    assert_eq!(ordered(ExplorerOrder::Template, false)[0], d1);

    // DocPrimaryMode: edgeless (d1) < page (d2, d3).
    assert_eq!(ordered(ExplorerOrder::DocPrimaryMode, true)[0], d1);
    assert_eq!(ordered(ExplorerOrder::DocPrimaryMode, false)[2], d1);

    // Journal: false (d1, d3) < true (d2).
    assert_eq!(ordered(ExplorerOrder::Journal, true)[2], d2);
    assert_eq!(ordered(ExplorerOrder::Journal, false)[0], d2);

    // Stable tie-breaking: reverse-ordered IDs with equal values keep source order (no doc-ID sort).
    let z_id = store.create_doc("Z", DocMode::Page, None, 2_000_000_000_400);
    let a_id = store.create_doc("A2", DocMode::Page, None, 2_000_000_000_500);
    let mut rev_ids = vec![z_id, a_id];
    rev_ids.sort_by(|a, b| b.cmp(a));
    for order in [
        ExplorerOrder::Tags,
        ExplorerOrder::CreatedBy,
        ExplorerOrder::UpdatedBy,
        ExplorerOrder::EdgelessTheme,
        ExplorerOrder::PageWidth,
        ExplorerOrder::Template,
        ExplorerOrder::DocPrimaryMode,
        ExplorerOrder::Journal,
    ] {
        for asc in [true, false] {
            let out = resolve(&slot, &mut store, &rev_ids, order.clone(), asc, None)
                .order_ids
                .as_ref()
                .clone();
            assert_eq!(out, rev_ids, "tie order broken for {order:?} asc={asc}");
        }
    }
}

#[test]
fn ordering_by_custom_workspace_properties_handles_checkbox_number_text_and_empty_values() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-03");
    let status_id = store
        .create_workspace_custom_property("Status", "text")
        .expect("text prop");
    let score_id = store
        .create_workspace_custom_property("Score", "number")
        .expect("number prop");
    let done_id = store
        .create_workspace_custom_property("Done", "checkbox")
        .expect("checkbox prop");

    let d1 = store.create_doc("D1", DocMode::Page, None, 2_000_000_000_100);
    let d2 = store.create_doc("D2", DocMode::Page, None, 2_000_000_000_200);
    let d3 = store.create_doc("D3", DocMode::Page, None, 2_000_000_000_300);
    let d4 = store.create_doc("D4", DocMode::Page, None, 2_000_000_000_400);
    for row in [
        serde_json::json!({
            "id": d1,
            format!("custom:{status_id}"): "Beta",
            format!("custom:{score_id}"): "10",
            format!("custom:{done_id}"): "true",
        }),
        serde_json::json!({
            "id": d2,
            format!("custom:{status_id}"): "Alpha",
            format!("custom:{score_id}"): "2",
            format!("custom:{done_id}"): "false",
        }),
        serde_json::json!({
            "id": d3,
            format!("custom:{score_id}"): "NaN",
        }),
    ] {
        store
            .directory
            .db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
            .unwrap();
    }
    let ids = vec![d4.clone(), d3.clone(), d1.clone(), d2.clone()];
    let slot = RefCell::new(ExplorerOrderLru::default());
    let mut ordered = |prop: &str, asc: bool| -> Vec<String> {
        resolve(
            &slot,
            &mut store,
            &ids,
            ExplorerOrder::Property(prop.to_owned()),
            asc,
            None,
        )
        .order_ids
        .as_ref()
        .clone()
    };

    // Text: empty (d4, d3) always last in source order for both ASC and DESC.
    assert_eq!(
        ordered(&status_id, true),
        vec![d2.clone(), d1.clone(), d4.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(&status_id, false),
        vec![d1.clone(), d2.clone(), d4.clone(), d3.clone()]
    );

    // Number: numeric comparison (2 < 10); empty & NaN (d4, d3) always last in source order.
    assert_eq!(
        ordered(&score_id, true),
        vec![d2.clone(), d1.clone(), d4.clone(), d3.clone()]
    );
    assert_eq!(
        ordered(&score_id, false),
        vec![d1.clone(), d2.clone(), d4.clone(), d3.clone()]
    );

    // Checkbox: unset defaults to false; ties keep source order (d4, d3, d2).
    assert_eq!(
        ordered(&done_id, true),
        vec![d4.clone(), d3.clone(), d2.clone(), d1.clone()]
    );
    assert_eq!(
        ordered(&done_id, false),
        vec![d1.clone(), d4.clone(), d3.clone(), d2.clone()]
    );
}

#[test]
fn custom_system_type_properties_dispatch_to_builtin_and_unsupported_types_are_filtered() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let ws_id = state.store.active_workspace().id.clone();
    state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
    assert!(state.store.set_workspace_member_labels(
        &ws_id,
        [
            ("u-lin".into(), "Lin Chen".into()),
            ("u-mei".into(), "Mei Zhou".into()),
        ],
    ));

    use ExplorerGroupBy as G;
    use ExplorerOrder as O;
    let cases = [
        ("Extra Creator", "createdBy", G::CreatedBy, O::CreatedBy),
        ("Extra Editor", "updatedBy", G::UpdatedBy, O::UpdatedBy),
        ("Extra Created", "createdAt", G::CreatedAt, O::Created),
        ("Extra Updated", "updatedAt", G::UpdatedAt, O::Updated),
        (
            "Extra Theme",
            "edgelessTheme",
            G::EdgelessTheme,
            O::EdgelessTheme,
        ),
        ("Extra Width", "pageWidth", G::PageWidth, O::PageWidth),
        ("Extra Template", "template", G::Template, O::Template),
        ("Second Journal", "journal", G::Journal, O::Journal),
        (
            "Second Mode",
            "docPrimaryMode",
            G::DocPrimaryMode,
            O::DocPrimaryMode,
        ),
    ];
    let created: Vec<(String, &str, ExplorerGroupBy, ExplorerOrder)> = cases
        .into_iter()
        .map(|(name, kind, grp, ord)| {
            let id = state
                .store
                .create_workspace_custom_property(name, kind)
                .unwrap_or_else(|| panic!("create custom {kind}"));
            (id, kind, grp, ord)
        })
        .collect();

    let unsupported_id = "prop-unsupported".to_owned();
    state
        .store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &serde_json::json!({
                "id": unsupported_id,
                "name": "Legacy Unknown",
                "type": "unknown",
                "index": "zz",
            }),
        )
        .unwrap();

    let d_page = state
        .store
        .create_doc("Plain", DocMode::Page, None, 2_000_000_000_100);
    let d_journal = state.store.create_doc(
        "Daily",
        DocMode::Page,
        Some("2026-12-03".into()),
        2_000_000_000_200,
    );
    let d_edgeless = state
        .store
        .create_doc("Board", DocMode::Edgeless, None, 2_000_000_000_300);
    state
        .store
        .docs
        .get_mut(&d_edgeless)
        .unwrap()
        .meta
        .page_width = Some(PageWidth::Full);
    state.store.touch_meta();
    for row in [
        serde_json::json!({
            "id": d_page,
            "createdBy": "u-mei",
            "updatedBy": "u-lin",
            "edgelessColorTheme": "dark",
            "isTemplate": true,
        }),
        serde_json::json!({
            "id": d_journal,
            "createdBy": "u-lin",
            "updatedBy": "u-mei",
            "edgelessColorTheme": "light",
            "isTemplate": false,
        }),
    ] {
        state
            .store
            .directory
            .db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)
            .unwrap();
    }
    let ids = vec![d_page, d_journal, d_edgeless];
    let slot = RefCell::new(ExplorerOrderLru::default());

    for (prop_id, kind, builtin_grp, builtin_ord) in &created {
        for asc in [true, false] {
            let a = resolve(
                &slot,
                &mut state.store,
                &ids,
                builtin_ord.clone(),
                asc,
                None,
            );
            let b = resolve(
                &slot,
                &mut state.store,
                &ids,
                O::Property(prop_id.clone()),
                asc,
                None,
            );
            assert_eq!(b.order_ids, a.order_ids, "{kind} asc={asc}");
        }
        let ga = resolve(
            &slot,
            &mut state.store,
            &ids,
            O::Title,
            true,
            Some(builtin_grp.clone()),
        );
        let gb = resolve(
            &slot,
            &mut state.store,
            &ids,
            O::Title,
            true,
            Some(G::Property(prop_id.clone())),
        );
        assert_eq!(gb.groups, ga.groups, "{kind} grouping");
    }

    // Menus show all 9 extra system-type custom properties, persist Property(id), and hide unknown.
    let shell = ExplorerShell::open(1280, 800, state);
    shell.click("desktop.explorer.display");
    shell.click("desktop.explorer.display.grouping");
    for (prop_id, kind, _, _) in &created {
        assert!(
            shell.contains(&format!("desktop.explorer.display.group.prop.{prop_id}")),
            "missing custom group item for {kind}"
        );
    }
    assert!(!shell.contains(&format!(
        "desktop.explorer.display.group.prop.{unsupported_id}"
    )));
    let first_prop = created[0].0.clone();
    shell.click(&format!("desktop.explorer.display.group.prop.{first_prop}"));
    assert_eq!(
        read_all_docs_prefs(&shell).group_by,
        Some(ExplorerGroupBy::Property(first_prop.clone()))
    );

    shell.click("desktop.explorer.display.ordering");
    for (prop_id, kind, _, _) in &created {
        assert!(
            shell.contains(&format!("desktop.explorer.display.order.prop.{prop_id}")),
            "missing custom order item for {kind}"
        );
    }
    assert!(!shell.contains(&format!(
        "desktop.explorer.display.order.prop.{unsupported_id}"
    )));
    shell.click(&format!("desktop.explorer.display.order.prop.{first_prop}"));
    let p = read_all_docs_prefs(&shell);
    assert_eq!(p.order, ExplorerOrder::Property(first_prop));
    assert!(p.ascending);
}

#[test]
fn display_menu_grouping_and_ordering_submenus_show_all_items_with_zero_audit_violations() {
    for (width, height) in [(1280, 800), (520, 800), (520, 320)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
        let status_id = state
            .store
            .create_workspace_custom_property("Status", "text")
            .expect("custom prop");
        let shell = ExplorerShell::open(width, height, state);

        shell.click("desktop.explorer.display");
        shell.click("desktop.explorer.display.grouping");
        if height >= 800 {
            assert_vertical_order(
                &shell,
                &[
                    "desktop.explorer.display.group.tags",
                    "desktop.explorer.display.group.createdBy",
                    "desktop.explorer.display.group.updatedBy",
                    "desktop.explorer.display.group.updatedAt",
                    "desktop.explorer.display.group.createdAt",
                    "desktop.explorer.display.group.edgelessTheme",
                    "desktop.explorer.display.group.pageWidth",
                    "desktop.explorer.display.group.template",
                    "desktop.explorer.display.group.docPrimaryMode",
                    "desktop.explorer.display.group.journal",
                    "desktop.explorer.display.group.favourites",
                    "desktop.explorer.display.group.remove",
                ],
                "grouping",
            );
        }
        assert_submenu_audit_clean(&shell, width, height, "grouping submenu");

        // Switch to Ordering submenu and verify order + custom prop + first-click asc=true + audit.
        shell.click("desktop.explorer.display.ordering");
        if height >= 800 {
            let custom_order_id = format!("desktop.explorer.display.order.prop.{status_id}");
            assert_vertical_order(
                &shell,
                &[
                    "desktop.explorer.display.order.title",
                    "desktop.explorer.display.order.tags",
                    "desktop.explorer.display.order.createdBy",
                    "desktop.explorer.display.order.updatedBy",
                    "desktop.explorer.display.order.updated",
                    "desktop.explorer.display.order.created",
                    "desktop.explorer.display.order.edgelessTheme",
                    "desktop.explorer.display.order.pageWidth",
                    "desktop.explorer.display.order.template",
                    "desktop.explorer.display.order.docPrimaryMode",
                    "desktop.explorer.display.order.journal",
                    custom_order_id.as_str(),
                ],
                "ordering",
            );
            // Clicking an inactive item (including Created) defaults to ascending=true, second click toggles false.
            shell.click("desktop.explorer.display.order.created");
            let p1 = read_all_docs_prefs(&shell);
            assert_eq!(p1.order, ExplorerOrder::Created);
            assert!(p1.ascending, "first click must be ascending");
            shell.click("desktop.explorer.display.order.created");
            let p2 = read_all_docs_prefs(&shell);
            assert_eq!(p2.order, ExplorerOrder::Created);
            assert!(!p2.ascending, "second click must toggle descending");
            shell.click(&custom_order_id);
            let p3 = read_all_docs_prefs(&shell);
            assert_eq!(p3.order, ExplorerOrder::Property(status_id.clone()));
            assert!(p3.ascending);
        }
        assert_submenu_audit_clean(&shell, width, height, "ordering submenu");
    }
}
