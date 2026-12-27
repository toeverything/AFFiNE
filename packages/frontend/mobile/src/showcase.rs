//! Deterministic showcase state factory with two fully isolated workspaces for offline
//! verification, interactive integration tests, and offscreen gallery rendering.

use affine_client::{
    DirectKind, FolderForestCache, LinkGraph, NavHistory, NavTarget, Origin, Scope,
    WeightedSearchEngine, WorkspaceSyncStatus,
};
use affine_store::workspace_db::FolderRow;
use blocksuite_playground_doc::refs::{DocRefEdge, OutboundRefKind};
use ui_kit::Sheet;
use ui_tokens::ThemeMode;

use crate::{
    Locale,
    state::{
        MobileAppState, MobileCollection, MobileDocBlock, MobileDocRecord, MobileRoute,
        MobileSheet, MobileTab, SettingsState, ThemePreference, WorkspaceData, WorkspaceSummary,
    },
};

fn build_primary_workspace(locale: Locale, today_date: &str) -> WorkspaceData {
    let scope = Scope::new(affine_store::LOCAL_USER_ID, "", "ws-mobile-rust");
    let folder_rows = vec![
        FolderRow {
            id: "f-eng".into(),
            parent_id: None,
            data: match locale {
                Locale::ZhHans => "工程研发".into(),
                Locale::Ar => "الهندسة".into(),
                _ => "Engineering".into(),
            },
            folder_type: "folder".into(),
            index: "a0".into(),
        },
        FolderRow {
            id: "f-mobile".into(),
            parent_id: Some("f-eng".into()),
            data: match locale {
                Locale::ZhHans => "移动端架构".into(),
                Locale::Ar => "تطبيق الجوال".into(),
                _ => "Mobile Rust".into(),
            },
            folder_type: "folder".into(),
            index: "a0".into(),
        },
        FolderRow {
            id: "f-product".into(),
            parent_id: None,
            data: match locale {
                Locale::ZhHans => "产品规范".into(),
                Locale::Ar => "مواصفات المنتج".into(),
                _ => "Product Specs".into(),
            },
            folder_type: "folder".into(),
            index: "a1".into(),
        },
        FolderRow {
            id: "l-arch-eng".into(),
            parent_id: Some("f-mobile".into()),
            data: "doc-arch".into(),
            folder_type: "doc".into(),
            index: "a0".into(),
        },
        FolderRow {
            id: "l-arch-prod".into(),
            parent_id: Some("f-product".into()),
            data: "doc-arch".into(),
            folder_type: "doc".into(),
            index: "a0".into(),
        },
        FolderRow {
            id: "l-sync-eng".into(),
            parent_id: Some("f-mobile".into()),
            data: "doc-sync".into(),
            folder_type: "doc".into(),
            index: "a1".into(),
        },
    ];

    let docs = vec![
        MobileDocRecord {
            id: "doc-arch".into(),
            title: match locale {
                Locale::ZhHans => "移动外壳与面包屑规范".into(),
                Locale::Ar => "مواصفات واجهة الجوال ومسار التنقل".into(),
                _ => {
                    "Mobile Shell & Breadcrumb Spec".into()
                },
            },
            body_preview: match locale {
                Locale::ZhHans => "纯 Rust 移动外壳，采用逻辑 RTL 几何、四级窄屏面包屑折叠与多帧率确定性回放。".into(),
                Locale::Ar => "واجهة جوال بلغة Rust مع هندسة RTL منطقية وطي مسار التنقل وإعادة تشغيل حتمية.".into(),
                _ => "Pure Rust mobile shell with logical RTL geometry, 4-tier breadcrumb collapse, and deterministic frame replay.".into(),
            },
            tags: vec!["rust".into(), "mobile".into()],
            updated_date_ms: Some(1_764_000_900),
            updated_at_ms: 1_764_000_900,
            is_favorite: true,
            trashed: false,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 3,
            outgoing_edges: Vec::new(),
            blocks: vec![MobileDocBlock::Paragraph {
                id: "b-arch-1".into(),
                text: match locale {
                    Locale::ZhHans => "纯 Rust 移动外壳，采用逻辑 RTL 几何、四级窄屏面包屑折叠与多帧率确定性回放。".into(),
                    Locale::Ar => "واجهة جوال بلغة Rust مع هندسة RTL منطقية وطي مسار التنقل وإعادة تشغيل حتمية.".into(),
                    _ => "Pure Rust mobile shell with logical RTL geometry, 4-tier breadcrumb collapse, and deterministic frame replay.".into(),
                },
            }],
        },
        MobileDocRecord {
            id: "doc-sync".into(),
            title: match locale {
                Locale::ZhHans => "离线同步协议 v1".into(),
                Locale::Ar => "بروتوكول المزامنة دون اتصال v1".into(),
                _ => "Offline Sync Protocol v1".into(),
            },
            body_preview: match locale {
                Locale::ZhHans => "SQLite 五步共库存储与无 I/O SpaceSync 引擎，保障零丢数据覆盖升级。".into(),
                Locale::Ar => "تخزين SQLite مشترك ومحرك SpaceSync لترقيات الجوال دون فقدان البيانات.".into(),
                _ => "SQLite 5-step shared storage and sans-I/O SpaceSync engine for zero-loss mobile upgrades.".into(),
            },
            tags: vec!["sync".into(), "rust".into()],
            updated_date_ms: Some(1_764_000_700),
            updated_at_ms: 1_764_000_700,
            is_favorite: true,
            trashed: false,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 2,
            outgoing_edges: vec![DocRefEdge {
                source_doc_id: "doc-sync".into(),
                target_doc_id: "doc-arch".into(),
                source_block_id: "b-sync-1".into(),
                kind: OutboundRefKind::InlineMention,
            }],
            blocks: vec![MobileDocBlock::Paragraph {
                id: "b-sync-1".into(),
                text: match locale {
                    Locale::ZhHans => "SQLite 五步共库存储与无 I/O SpaceSync 引擎，保障零丢数据覆盖升级。".into(),
                    Locale::Ar => "تخزين SQLite مشترك ومحرك SpaceSync لترقيات الجوال دون فقدان البيانات.".into(),
                    _ => "SQLite 5-step shared storage and sans-I/O SpaceSync engine for zero-loss mobile upgrades.".into(),
                },
            }],
        },
        MobileDocRecord {
            id: "doc-journal".into(),
            title: affine_i18n::mobile_journal_title(locale, &today_date),
            body_preview: match locale {
                Locale::ZhHans => "完成移动端外壳面包屑布局、烘焙微动效图标与生产无障碍地标。".into(),
                Locale::Ar => "اكتمل تخطيط مسار التنقل والأيقونات المتحركة وإمكانية الوصول.".into(),
                _ => "Completed Mobile Shell breadcrumb layout, micro-icons, and accessibility landmarks.".into(),
            },
            tags: vec!["daily".into()],
            updated_date_ms: Some(1_764_000_800),
            updated_at_ms: 1_764_000_800,
            is_favorite: false,
            trashed: false,
            journal_date: Some(today_date.to_string()),
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: vec![DocRefEdge {
                source_doc_id: "doc-journal".into(),
                target_doc_id: "doc-arch".into(),
                source_block_id: "b-j-1".into(),
                kind: OutboundRefKind::EmbedLinkedDoc,
            }],
            blocks: Vec::new(),
        },
        MobileDocRecord {
            id: "doc-trash".into(),
            title: match locale {
                Locale::ZhHans => "旧版 Capacitor 备忘".into(),
                Locale::Ar => "ملاحظات Capacitor القديمة".into(),
                _ => "Legacy Capacitor Notes".into(),
            },
            body_preview: "Retired legacy wrapper notes.".into(),
            tags: vec![],
            updated_date_ms: Some(1_763_900_000),
            updated_at_ms: 1_763_900_000,
            is_favorite: false,
            trashed: true,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        },
    ];

    let mut link_graph = LinkGraph::new();
    for doc in &docs {
        link_graph.replace_edges(&doc.id, doc.outgoing_edges.clone(), doc.clock);
    }

    let mut history = NavHistory::new();
    history.push(
        scope.clone(),
        NavTarget::Home,
        Origin::Direct(DirectKind::Home),
        None,
    );

    WorkspaceData {
        summary: WorkspaceSummary {
            id: "ws-mobile-rust".into(),
            name: match locale {
                Locale::ZhHans => "AFFiNE 核心研发".into(),
                Locale::Ar => "نواة AFFiNE".into(),
                _ => "AFFiNE Core".into(),
            },
            doc_count: 3,
            is_cloud: false,
        },
        scope,
        folders_resolved: true,
        folder_rows,
        folder_revision: 1,
        folder_cache: FolderForestCache::new(),
        docs,
        collections: vec![
            MobileCollection {
                id: "col-core".into(),
                name: match locale {
                    Locale::ZhHans => "核心架构".into(),
                    Locale::Ar => "البنية الأساسية".into(),
                    _ => "Core Architecture".into(),
                },
                doc_ids: vec!["doc-arch".into()],
            },
            MobileCollection {
                id: "col-sync".into(),
                name: match locale {
                    Locale::ZhHans => "离线与同步".into(),
                    Locale::Ar => "المزامنة دون اتصال".into(),
                    _ => "Offline & Sync".into(),
                },
                doc_ids: vec!["doc-sync".into(), "doc-journal".into()],
            },
        ],
        tags: vec![
            ("rust".into(), "Rust".into()),
            ("sync".into(), "Sync".into()),
        ],
        tag_colors: [
            ("rust".into(), "var(--affine-palette-line-red)".into()),
            ("sync".into(), "var(--affine-palette-line-blue)".into()),
        ]
        .into_iter()
        .collect(),
        link_graph,
        workspace_index_seeded: true,
        history,
        recent_doc_ids: Vec::new(),
        collection_rules: Default::default(),
        catalog_read_only: false,
        doc_roles: Default::default(),
        sync_status: WorkspaceSyncStatus::Offline,
        doc_crdt_updates: std::collections::BTreeMap::new(),
        previews: Default::default(),
        local_blobs: std::collections::BTreeMap::new(),
        store_backed: false,
        doc_created_ms: std::collections::BTreeMap::new(),
        doc_properties: Vec::new(),
        tags_property_deleted: false,
        template_docs: Default::default(),
        doc_page_widths: std::collections::BTreeMap::new(),
        doc_edgeless_themes: std::collections::BTreeMap::new(),
        doc_creators: std::collections::BTreeMap::new(),
        doc_updaters: std::collections::BTreeMap::new(),
        favorite_records: None,
        navigation_revision: 0,
        revisions: Default::default(),
        derived: Default::default(),
    }
}

fn build_personal_workspace(locale: Locale) -> WorkspaceData {
    let scope = Scope::new(affine_store::LOCAL_USER_ID, "", "ws-personal");
    let folder_rows = vec![
        FolderRow {
            id: "f-reading".into(),
            parent_id: None,
            data: match locale {
                Locale::ZhHans => "阅读清单".into(),
                Locale::Ar => "قائمة القراءة".into(),
                _ => "Reading List".into(),
            },
            folder_type: "folder".into(),
            index: "a0".into(),
        },
        FolderRow {
            id: "l-personal-book".into(),
            parent_id: Some("f-reading".into()),
            data: "doc-personal-1".into(),
            folder_type: "doc".into(),
            index: "a0".into(),
        },
    ];
    let docs = vec![
        MobileDocRecord {
            id: "doc-personal-1".into(),
            title: match locale {
                Locale::ZhHans => "周末随笔记录".into(),
                Locale::Ar => "ملاحظات نهاية الأسبوع".into(),
                _ => "Weekend Field Notes".into(),
            },
            body_preview: "Isolated personal workspace document with zero cross-workspace leakage."
                .into(),
            tags: vec!["personal".into()],
            updated_date_ms: Some(1_764_001_000),
            updated_at_ms: 1_764_001_000,
            is_favorite: true,
            trashed: false,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        },
        MobileDocRecord {
            id: "doc-personal-2".into(),
            title: match locale {
                Locale::ZhHans => "出行清单".into(),
                Locale::Ar => "قائمة السفر".into(),
                _ => "Travel Checklist".into(),
            },
            body_preview: "Passport, charger, and offline maps.".into(),
            tags: vec!["personal".into()],
            updated_date_ms: Some(1_764_000_500),
            updated_at_ms: 1_764_000_500,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: vec![DocRefEdge {
                source_doc_id: "doc-personal-2".into(),
                target_doc_id: "doc-personal-1".into(),
                source_block_id: "b-p-1".into(),
                kind: OutboundRefKind::InlineMention,
            }],
            blocks: Vec::new(),
        },
    ];
    let mut link_graph = LinkGraph::new();
    for doc in &docs {
        link_graph.replace_edges(&doc.id, doc.outgoing_edges.clone(), doc.clock);
    }

    let mut history = NavHistory::new();
    history.push(
        scope.clone(),
        NavTarget::Home,
        Origin::Direct(DirectKind::Home),
        None,
    );

    WorkspaceData {
        summary: WorkspaceSummary {
            id: "ws-personal".into(),
            name: match locale {
                Locale::ZhHans => "个人笔记".into(),
                Locale::Ar => "ملاحظات شخصية".into(),
                _ => "Personal Notes".into(),
            },
            doc_count: 2,
            is_cloud: false,
        },
        scope,
        folders_resolved: true,
        folder_rows,
        folder_revision: 1,
        folder_cache: FolderForestCache::new(),
        docs,
        collections: vec![MobileCollection {
            id: "col-personal".into(),
            name: "Personal".into(),
            doc_ids: vec!["doc-personal-1".into(), "doc-personal-2".into()],
        }],
        tags: vec![("personal".into(), "Personal".into())],
        tag_colors: [(
            "personal".into(),
            "var(--affine-palette-line-purple)".into(),
        )]
        .into_iter()
        .collect(),
        link_graph,
        workspace_index_seeded: true,
        history,
        recent_doc_ids: Vec::new(),
        collection_rules: Default::default(),
        catalog_read_only: false,
        doc_roles: Default::default(),
        sync_status: WorkspaceSyncStatus::Offline,
        doc_crdt_updates: std::collections::BTreeMap::new(),
        previews: Default::default(),
        local_blobs: std::collections::BTreeMap::new(),
        store_backed: false,
        doc_created_ms: std::collections::BTreeMap::new(),
        doc_properties: Vec::new(),
        tags_property_deleted: false,
        template_docs: Default::default(),
        doc_page_widths: std::collections::BTreeMap::new(),
        doc_edgeless_themes: std::collections::BTreeMap::new(),
        doc_creators: std::collections::BTreeMap::new(),
        doc_updaters: std::collections::BTreeMap::new(),
        favorite_records: None,
        navigation_revision: 0,
        revisions: Default::default(),
        derived: Default::default(),
    }
}

/// Create a deterministic showcase state populated with two fully isolated workspaces, folders,
/// multi-location documents, trails, journals, backlinks, and searchable content.
pub fn seed_showcase_state(locale: Locale, theme: ThemeMode, today_date: &str) -> MobileAppState {
    let primary = build_primary_workspace(locale, today_date);
    let personal = build_personal_workspace(locale);

    let mut settings = SettingsState::default();
    settings.locale = locale;
    settings.theme_preference = match theme {
        ThemeMode::Light => ThemePreference::Light,
        ThemeMode::Dark => ThemePreference::Dark,
    };

    let mut state = MobileAppState {
        workspace_store: vec![primary, personal],
        active_workspace_idx: 0,
        workspace_visit: 0,
        active_tab: MobileTab::Home,
        route: MobileRoute::Home,
        route_visit: (0, MobileRoute::Home),
        active_sheet: MobileSheet::None,
        closing_sheet: None,
        contrib_sub_overlay_active: false,
        contrib_sub_overlay_cancelled: false,
        contrib_sheet_title: None,
        contrib_sheet_presentation: crate::contributions::ContributedPresentation::BottomSheet,
        contrib_sheet_bound_doc_id: None,
        contrib_home_header_a11y: Vec::new(),
        contrib_page_header_a11y: Vec::new(),
        contrib_keyboard_toolbar_a11y: Vec::new(),
        contrib_editor_keyboard_a11y: Vec::new(),
        contrib_edgeless_selection_a11y: Vec::new(),
        pending_delete_target: None,
        sheet_trigger_a11y_id: None,
        focused_a11y_id: None,
        sheet_motion: Sheet::new(),
        tab_anim_start_ms: 0.0,
        last_now_ms: 0.0,
        motion_policy: ui_kit::MotionPolicy::LIVE,
        notifications: Default::default(),
        line_toasts: Default::default(),
        page_overlay_active: false,
        explorer_scroll_y: 0.0,
        explorer_scroll_by_seq: std::collections::HashMap::new(),
        home_scroll_y: 0.0,
        home: Default::default(),
        search_scroll_y: 0.0,
        settings_scroll_y: 0.0,
        page_scroll_y: 0.0,
        sheet_scroll_y: 0.0,
        today_date: today_date.to_string(),
        utc_offset_minutes: 0,
        selected_journal_date: today_date.to_string(),
        search_query: match locale {
            Locale::ZhHans => "同步".into(),
            Locale::Ar => "المزامنة".into(),
            _ => "Sync".into(),
        },
        search_selection: 0..0,
        search_reversed: false,
        search_preedit: None,
        search_scroll: Default::default(),
        search_engine: WeightedSearchEngine::default(),
        block_search: Default::default(),
        settings,
        system_dark: matches!(theme, ThemeMode::Dark),
        font_scale: 1.0,
        page_session: Default::default(),
        sheet_extent: Default::default(),
        sheet_safe_top: 0.0,
        export: Default::default(),
        cloud: Default::default(),
        collab: Default::default(),
        context_actions: Vec::new(),
        discussion: Default::default(),
        telemetry: Default::default(),
    };
    // The seeded query reads as typed: the caret sits after it.
    let end = state.search_query.encode_utf16().count();
    state.search_selection = end..end;
    state
}

/// Store a page for `source` with a `Roadmap` database whose row `row-linked` links to `target`
/// and holds a value in each column of a shown type, followed by a plain row, so `Doc Info` of
/// `target` lists the linked row. The page keeps the title of `source`.
pub fn seed_showcase_database_backlink(
    state: &mut MobileAppState,
    source: &str,
    target: &str,
) -> blocksuite_playground_doc::DocResult<()> {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::{
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ParagraphType,
        },
        session::PageDocSession,
    };
    use serde_json::json;

    let column = |id: &str, kind: &str, name: &str, data| DatabaseColumnSpec {
        id: id.into(),
        column_type: kind.into(),
        name: name.into(),
        data,
    };
    let options = |items: &[(&str, &str, &str)]| {
        let items: Vec<_> = items
            .iter()
            .map(|(id, value, color)| json!({"id": id, "value": value, "color": color}))
            .collect();
        json!({ "options": items })
    };
    let columns = vec![
        column("col-title", "title", "Title", json!({})),
        column(
            "col-status",
            "select",
            "Status",
            options(&[
                ("opt-todo", "Todo", "var(--affine-tag-blue)"),
                ("opt-done", "Done", "var(--affine-tag-green)"),
            ]),
        ),
        column(
            "col-tags",
            "multi-select",
            "Tags",
            options(&[
                ("opt-rust", "Rust", "var(--affine-tag-purple)"),
                ("opt-ui", "UI", "var(--affine-tag-orange)"),
            ]),
        ),
        column("col-estimate", "number", "Estimate", json!({})),
        column("col-done", "checkbox", "Done", json!({})),
        column("col-due", "date", "Due", json!({})),
        column("col-notes", "rich-text", "Notes", json!({})),
        column("col-url", "link", "URL", json!({})),
        column("col-progress", "progress", "Progress", json!({})),
    ];
    let cells = BTreeMap::from([(
        "row-linked".to_string(),
        BTreeMap::from([
            (
                "col-status".into(),
                DatabaseCellSpec::Text("opt-todo".into()),
            ),
            (
                "col-tags".into(),
                DatabaseCellSpec::MultiSelect(vec!["opt-rust".into(), "opt-ui".into()]),
            ),
            ("col-estimate".into(), DatabaseCellSpec::Number(3.0)),
            ("col-done".into(), DatabaseCellSpec::Bool(true)),
            // 2026-12-04 00:00 UTC.
            (
                "col-due".into(),
                DatabaseCellSpec::Number(1_796_342_400_000.0),
            ),
            (
                "col-notes".into(),
                DatabaseCellSpec::RichText("Ship the panel".into()),
            ),
            (
                "col-url".into(),
                DatabaseCellSpec::Text("https://affine.pro".into()),
            ),
            ("col-progress".into(), DatabaseCellSpec::Integer(40)),
        ]),
    )]);
    let title = state
        .doc_by_id(source)
        .map(|doc| doc.title.clone())
        .unwrap_or_default();
    let mut page = PageDocSession::new(source, 11)?;
    page.add_block("root", BlockSpec::Page { title }, None, None, 1)?;
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        1,
    )?;
    let database = DatabaseSpec {
        title: "Roadmap".into(),
        columns,
        views: vec![DatabaseViewSpec {
            id: "view-table".into(),
            name: "Table".into(),
            mode: "table".into(),
            raw: json!({ "columns": [] }),
        }],
        cells,
    };
    let rows = [
        (
            "row-linked",
            BlockSpec::EmbedLinkedDoc {
                page_id: target.into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        ),
        (
            "row-plain",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Plain row".into(),
            },
        ),
    ];
    page.add_block(
        "db-roadmap",
        BlockSpec::Database(database),
        Some("note"),
        None,
        1,
    )?;
    for (id, spec) in rows {
        page.add_block(id, spec, Some("db-roadmap"), None, 1)?;
    }
    let update = page.encode_update_v1()?;
    state
        .active_workspace_mut()
        .set_doc_crdt_update(source, update);
    Ok(())
}

/// Show the workspace of `session` as the active workspace of `state`, as a host selects a
/// workspace before it mounts its session: the workspace takes the ID of the session, and for a
/// cloud session also its account, which signs in.
pub fn show_session_workspace(
    state: &mut MobileAppState,
    session: &affine_client::WorkspaceSession,
) {
    let id = session.space_id().to_owned();
    let scope = match session.account_scope() {
        Some(account) => {
            if !state.cloud.accounts.contains_key(account) {
                state.register_signed_in_account(
                    account.clone(),
                    &format!("{}@example.com", account.user_id),
                    "Cloud",
                    0.0,
                );
                state.close_sheet(0.0);
            }
            Scope::new(&account.user_id, account.origin.as_str(), &id)
        }
        None => Scope::new(affine_store::LOCAL_USER_ID, "", &id),
    };
    let ws = state.active_workspace_mut();
    ws.summary.is_cloud = session.account_scope().is_some();
    ws.summary.id.clone_from(&id);
    ws.scope = scope;
}
