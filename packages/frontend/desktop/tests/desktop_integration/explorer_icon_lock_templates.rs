use std::{cell::RefCell, collections::HashSet, path::PathBuf, rc::Rc};

use affine_desktop::{
    DesktopAppState, DesktopDocStore, DesktopRoute, DesktopShellView, DocViewMode,
    doc_store::{ExplorerIconData, ExplorerIconKind, TemplateDocSettings},
    register_desktop_fonts,
};
use affine_store::workspace_db::{SettingsRow, UserdataTableName, WorkspaceDbTableName};
use serde_json::json;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, audit_frame_snapshot, point, px, size,
};
use ui_tokens::ThemeMode;

struct ShellHarness {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl ShellHarness {
    fn open(state: DesktopAppState, width: u32, height: u32) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let init_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let init_out = init_cell.clone();
        let state_cell = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("register desktop fonts");
            let initial_state = state_cell.borrow_mut().take().expect("state");
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial_state, cx)),
                )
                .expect("open headless window");
            *init_out.borrow_mut() = Some(handle);
        });
        let handle = init_cell.borrow_mut().take().expect("window handle");
        let window = platform.windows().into_iter().next().expect("window");
        Self {
            platform,
            app,
            handle,
            window,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| self.handle.update(cx, f).expect("update shell"));
        self.platform.run_until_parked();
        out
    }

    fn frame(&self) -> ui::FrameSnapshot {
        self.window.request_frame();
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .expect("snapshot")
        })
    }

    fn click_snapshot(&self, id: &str) {
        let snap = self.frame();
        let bounds = snap
            .elements
            .get(id)
            .unwrap_or_else(|| panic!("missing snapshot element `{id}`"))
            .bounds;
        self.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn save_png(&self, path: &PathBuf) {
        let snap = self.frame();
        let violations = audit_frame_snapshot(&snap);
        assert!(
            violations.is_empty(),
            "frame audit violations for {}: {violations:?}",
            path.display()
        );
        let img = self
            .app
            .update(|cx| {
                self.handle
                    .update(cx, |_, window, _| window.render_to_image())
                    .expect("render")
            })
            .expect("image");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        img.save(path).expect("save png");
    }
}

fn collect_block_ids(store: &DesktopDocStore, doc_id: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    if let Some(entry) = store.get_doc(doc_id)
        && let Some(root) = &entry.snapshot().root
    {
        for child in &root.children {
            if child.is_page_visible_note() {
                for node in child.walk() {
                    if node.id != child.id {
                        ids.insert(node.id.clone());
                    }
                }
            }
        }
    }
    ids
}

#[test]
fn explorer_icon_crdt_roundtrip_soft_delete_and_unknown_field_preservation() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    for (kind, id, expected_key) in [
        (ExplorerIconKind::Doc, "doc-arch", "doc:doc-arch"),
        (ExplorerIconKind::Collection, "col-1", "collection:col-1"),
        (ExplorerIconKind::Folder, "f-1", "folder:f-1"),
        (ExplorerIconKind::Tag, "tag-1", "tag:tag-1"),
    ] {
        assert_eq!(kind.row_key(id), expected_key);
        let emoji = ExplorerIconData::emoji("📝");
        assert!(store.set_explorer_icon(kind, id, Some(&emoji)));
        assert_eq!(store.explorer_icon(kind, id), Some(emoji));
    }

    // Seed an unknown 0.27.5 key on doc:doc-arch and confirm update + soft-delete preserve it.
    let key = ExplorerIconKind::Doc.row_key("doc-arch");
    store
        .directory
        .db_mut()
        .upsert_db_row(
            WorkspaceDbTableName::ExplorerIcon,
            &json!({
                "id": key,
                "icon": { "type": "emoji", "unicode": "📝" },
                "extraMeta": 42,
            }),
        )
        .expect("seed extra key");
    assert!(store.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("🚀"))));
    assert!(!store.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("🚀"))));

    let table = store
        .directory
        .db()
        .db_table(WorkspaceDbTableName::ExplorerIcon)
        .expect("explorerIcon table");
    let raw = table.get_raw_row(&key).expect("live row");
    assert_eq!(raw.get("extraMeta"), Some(&json!(42)));
    assert_eq!(
        raw.get("icon"),
        Some(&json!({ "type": "emoji", "unicode": "🚀" }))
    );

    // Export SQLite backup and verify db$explorerIcon bytes persist with unknown fields intact.
    let backup = store
        .export_workspace_backup(10_000)
        .expect("export backup");
    let nonce = blocksuite_playground_doc::try_random_client_id().expect("nonce");
    let tmp_path = std::env::temp_dir().join(format!("affine-p3d4-icon-{nonce:x}.affine"));
    std::fs::write(&tmp_path, &backup.bytes).expect("write sqlite");
    let (mut reopened, _) =
        affine_desktop::sqlite_loader::open_sqlite_workspace(tmp_path.clone()).expect("reopen");
    let icon_bytes = reopened
        .sqlite_backing
        .as_ref()
        .expect("sqlite backing")
        .load_doc_update(&WorkspaceDbTableName::ExplorerIcon.local_doc_id())
        .expect("load explorerIcon doc")
        .expect("explorerIcon snapshot bytes");
    let mut check_db = affine_store::workspace_db::WorkspaceDb::new(
        reopened.active_workspace().id.clone(),
        reopened.directory.db().user_id(),
        99,
    );
    check_db
        .load_db_table(WorkspaceDbTableName::ExplorerIcon, &icon_bytes)
        .expect("decode db$explorerIcon");
    let persisted_raw = check_db
        .db_table(WorkspaceDbTableName::ExplorerIcon)
        .expect("explorerIcon table")
        .get_raw_row(&key)
        .expect("persisted row");
    assert_eq!(persisted_raw.get("extraMeta"), Some(&json!(42)));
    assert_eq!(
        persisted_raw.get("icon"),
        Some(&json!({ "type": "emoji", "unicode": "🚀" }))
    );
    // Read-only SQLite rejects icon mutations with zero writeback.
    assert!(reopened.is_readonly_sqlite());
    assert!(!reopened.set_doc_icon("doc-arch", Some(&ExplorerIconData::emoji("⭐"))));
    assert!(!reopened.set_doc_icon("doc-arch", None));
    let _ = std::fs::remove_file(tmp_path);

    // Clearing soft-deletes the row ($$DELETED = true) without losing unknown fields.
    assert!(store.set_doc_icon("doc-arch", None));
    assert!(store.doc_icon("doc-arch").is_none());
    assert!(
        store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::ExplorerIcon)
            .expect("table")
            .is_soft_deleted(&key)
            .expect("soft deleted")
    );
}

fn has_page_header(harness: &ShellHarness) -> bool {
    harness
        .frame()
        .elements
        .keys()
        .any(|id| ui::harness::local_id_of(id).starts_with("desktop.page_header."))
}

#[test]
fn page_header_icon_picker_page_width_and_mode_visibility() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let harness = ShellHarness::open(state, 1280, 800);
    let doc_id = harness.update(|shell, _, _| {
        shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned()
    });

    // Page mode mounts the icon picker above the title and the closed table below it.
    let snap = harness.frame();
    assert!(snap.elements.contains_key("desktop.page_header.add_icon"));
    assert!(
        snap.elements
            .contains_key("desktop.page_header.properties_toggle")
    );
    assert!(!snap.elements.contains_key("desktop.page_header.add_tag"));

    // Open Icon Picker, pick first emoji, confirm CRDT updated, then remove icon.
    harness.click_snapshot("desktop.page_header.add_icon");
    let picker_snap = harness.frame();
    assert!(
        picker_snap
            .elements
            .contains_key("desktop.page_header.icon_picker")
    );
    harness.click_snapshot("desktop.page_header.icon_picker.emoji.0");
    let chosen = harness.update(|shell, _, _| shell.state.store.doc_icon(&doc_id));
    assert_eq!(chosen, Some(ExplorerIconData::emoji("📝")));
    let after_pick = harness.frame();
    assert!(after_pick.elements.contains_key("desktop.page_header.icon"));

    harness.click_snapshot("desktop.page_header.icon");
    harness.click_snapshot("desktop.page_header.icon_picker.remove");
    assert!(
        harness
            .update(|shell, _, _| shell.state.store.doc_icon(&doc_id))
            .is_none()
    );

    // Open the table, show its hidden rows, and change the page width.
    harness.click_snapshot("desktop.page_header.properties_toggle");
    harness.click_snapshot("desktop.page_header.properties.more");
    let initial_full =
        harness.update(|shell, _, _| shell.state.store.effective_page_full_width(&doc_id));
    harness.click_snapshot(if initial_full {
        "desktop.page_header.prop.width.standard"
    } else {
        "desktop.page_header.prop.width.full"
    });
    let toggled_full =
        harness.update(|shell, _, _| shell.state.store.effective_page_full_width(&doc_id));
    assert_ne!(initial_full, toggled_full);

    // Edgeless mode and non-doc routes must NOT mount Page Header.
    harness.update(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    assert!(!has_page_header(&harness));

    harness.update(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    assert!(!has_page_header(&harness));
}

#[test]
fn lock_page_is_pure_view_session_state_and_fail_closed() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let doc_id = state
        .split
        .active()
        .active_route()
        .doc_id()
        .expect("active doc")
        .to_owned();
    state.open_doc_in_split(&doc_id);
    let harness = ShellHarness::open(state, 1280, 800);
    let _ = harness.frame();

    let (p0, t0, p1, t1, props_before, root_before) = harness.update(|shell, _, _| {
        let p0 = shell.state.split.panes[0].id;
        let t0 = shell.state.split.panes[0].active_tab().id;
        let p1 = shell.state.split.panes[1].id;
        let t1 = shell.state.split.panes[1].active_tab().id;
        let props = shell
            .state
            .store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|t| t.encode_update_v1().ok());
        let root = shell
            .state
            .store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .ok();
        (p0, t0, p1, t1, props, root)
    });

    // Lock pane 0 via topbar control; pane 1 viewing the same doc stays editable.
    harness.click_snapshot("desktop.topbar.lock_toggle");
    let (locked0, ro0, locked1, ro1, props_after, root_after) = harness.update(|shell, _, _| {
        let props = shell
            .state
            .store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|t| t.encode_update_v1().ok());
        let root = shell
            .state
            .store
            .directory
            .db()
            .root()
            .encode_update_v1()
            .ok();
        (
            shell.is_pane_locked(p0, t0, &doc_id),
            shell.is_pane_readonly(p0, t0, &doc_id),
            shell.is_pane_locked(p1, t1, &doc_id),
            shell.is_pane_readonly(p1, t1, &doc_id),
            props,
            root,
        )
    });
    assert!(locked0 && ro0);
    assert!(!locked1 && !ro1);
    assert_eq!(
        props_before, props_after,
        "Lock page must never write db$docProperties"
    );
    assert_eq!(
        root_before, root_after,
        "Lock page must never write workspaceRoot"
    );

    // Clicking the locked badge in topbar unlocks pane 0.
    let locked_snap = harness.frame();
    assert_eq!(
        locked_snap.elements["desktop.topbar.lock_toggle"]
            .text
            .as_deref(),
        Some("Locked")
    );
    harness.click_snapshot("desktop.topbar.lock_toggle");
    assert!(harness.update(|shell, _, _| !shell.is_pane_locked(p0, t0, &doc_id)));

    // Fail-closed: readonly SQLite workspace cannot unlock or show lock toggle.
    harness.update(|shell, _, cx| {
        shell.state.store.sqlite_backing =
            Some(affine_desktop::sqlite_loader::SqliteLazyBacking::new(
                PathBuf::from("readonly-lock-test.affine"),
                "ws-ro",
                0,
            ));
        assert!(!shell.toggle_pane_lock(p0, t0, &doc_id));
        assert!(shell.is_pane_readonly(p0, t0, &doc_id));
        cx.notify();
    });
    let ro_snap = harness.frame();
    assert!(!ro_snap.elements.contains_key("desktop.topbar.lock_toggle"));
}

#[test]
fn templates_save_use_and_journal_default_template_application() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let tpl_id = state
        .split
        .active()
        .active_route()
        .doc_id()
        .expect("active doc")
        .to_owned();
    let sentinel = "Template checklist item alpha";
    state
        .store
        .append_paragraph(&tpl_id, sentinel, 1_764_301_500);
    let harness = ShellHarness::open(state, 1280, 800);

    // Mark the page as a template, as the `Template` property does.
    harness.update(|shell, _, cx| {
        assert!(shell.state.store.set_doc_is_template(&tpl_id, true));
        cx.notify();
    });

    // Template docs keep the title-bar `Template` badge without a permanent top banner.
    let tpl_snap = harness.frame();
    assert!(
        !tpl_snap
            .elements
            .contains_key("desktop.page_header.template_banner")
    );
    assert!(
        !tpl_snap
            .elements
            .contains_key("desktop.page_header.use_template")
    );

    let tpl_block_ids =
        harness.update(|shell, _, _| collect_block_ids(&shell.state.store, &tpl_id));
    assert!(!tpl_block_ids.is_empty());

    // Invoke `use_template_doc` (sidebar template entry) and verify deep clone with fresh doc ID,
    // fresh block IDs, and neither `isTemplate` nor `journal` inherited.
    harness.update(|shell, _, cx| {
        assert!(shell.use_template_doc(&tpl_id, cx).is_some());
    });
    let _ = harness.frame();
    let new_doc_id = harness.update(|shell, _, _| {
        shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("new doc")
            .to_owned()
    });
    assert_ne!(new_doc_id, tpl_id);
    harness.update(|shell, _, _| {
        assert!(!shell.state.store.doc_is_template(&new_doc_id));
        let entry = shell.state.store.get_doc(&new_doc_id).expect("cloned doc");
        assert!(entry.meta.journal_date.is_none());
        let new_block_ids = collect_block_ids(&shell.state.store, &new_doc_id);
        assert!(!new_block_ids.is_empty());
        assert!(
            new_block_ids.is_disjoint(&tpl_block_ids),
            "cloned blocks must have fresh IDs distinct from source template"
        );
        let joined: String = entry
            .snapshot()
            .root
            .as_ref()
            .expect("root")
            .walk()
            .filter_map(|n| match &n.content {
                blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                    Some(text.plain.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains(sentinel),
            "cloned body missing sentinel text"
        );
    });

    // Configure Journal Default Template in userdata$<uid>$settings (`key = "templateDoc"`).
    harness.update(|shell, _, cx| {
        assert!(
            shell
                .state
                .store
                .set_template_settings(TemplateDocSettings {
                    enable_page_template: false,
                    page_template_id: None,
                    journal_template_id: Some(tpl_id.clone()),
                })
        );
        let settings_row = shell
            .state
            .store
            .directory
            .db()
            .userdata_table(UserdataTableName::Settings)
            .expect("settings table")
            .get_row::<SettingsRow>("templateDoc")
            .expect("read row")
            .expect("templateDoc row");
        assert_eq!(
            settings_row.value.get("journalTemplateId"),
            Some(&json!(tpl_id))
        );
        shell.state.today_date = "2026-12-07".into();
        shell.state.navigate_active_pane(DesktopRoute::Journals);
        cx.notify();
    });

    // Create a fresh journal from `/journals` and verify default template applied.
    harness.click_snapshot("desktop.journals.create");
    harness.update(|shell, _, _| {
        let journal_id = shell
            .state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("created journal")
            .to_owned();
        assert_ne!(journal_id, tpl_id);
        assert!(!shell.state.store.doc_is_template(&journal_id));
        let entry = shell.state.store.get_doc(&journal_id).expect("journal doc");
        assert_eq!(entry.meta.journal_date.as_deref(), Some("2026-12-07"));
        let prop_row = shell
            .state
            .store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .expect("docProperties")
            .get_raw_row(&journal_id)
            .expect("journal docProperties row");
        assert_eq!(prop_row.get("journal"), Some(&json!("2026-12-07")));
        let journal_block_ids = collect_block_ids(&shell.state.store, &journal_id);
        assert!(!journal_block_ids.is_empty());
        assert!(journal_block_ids.is_disjoint(&tpl_block_ids));
    });
}

#[test]
fn template_clone_failure_leaves_zero_half_baked_docs_and_retry_succeeds() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let tpl_id = store.visible_docs()[0].id.clone();
    store.append_paragraph(&tpl_id, "Atomic template body", 1_764_301_600);
    assert!(store.set_doc_is_template(&tpl_id, true));

    let docs_before = store.visible_docs().len();
    let all_ids_before: HashSet<String> = store.docs.keys().cloned().collect();

    // Simulate a broken/empty template Y.Doc (no affine:page root) whose body cannot be cloned.
    let saved_session = std::mem::replace(
        store
            .docs
            .get_mut(&tpl_id)
            .expect("template entry")
            .try_session_mut()
            .unwrap(),
        blocksuite_playground_doc::session::PageDocSession::new(&tpl_id, 1)
            .expect("empty page session"),
    );
    assert!(
        store
            .create_doc_from_template(&tpl_id, 1_764_301_650)
            .is_none(),
        "clone failure must abort before creating a document"
    );
    assert_eq!(store.visible_docs().len(), docs_before);
    assert_eq!(
        store.docs.keys().cloned().collect::<HashSet<_>>(),
        all_ids_before
    );
    // Cold-reopen a real SQLite backup to verify zero half-baked doc rows persisted on disk.
    let fail_backup = store
        .export_workspace_backup(1_764_301_660)
        .expect("export sqlite backup after failed clone");
    let fail_path =
        std::env::temp_dir().join(format!("p3-d4-tpl-fail-{}.affine", std::process::id()));
    std::fs::write(&fail_path, &fail_backup.bytes).expect("write fail backup");
    let (reopened_after_fail, _) = affine_desktop::sqlite_loader::open_sqlite_workspace(&fail_path)
        .expect("cold reopen after failed clone");
    let _ = std::fs::remove_file(&fail_path);
    assert_eq!(reopened_after_fail.visible_docs().len(), docs_before);
    assert_eq!(
        reopened_after_fail
            .directory
            .db()
            .root()
            .list_pages()
            .expect("list pages")
            .len(),
        all_ids_before.len()
    );

    // Restoring the valid template session and retrying creates exactly one document
    // whose cloned body survives real SQLite backup + cold reopen.
    store
        .docs
        .get_mut(&tpl_id)
        .expect("template entry")
        .replace_session(saved_session);
    let created_id = store
        .create_doc_from_template(&tpl_id, 1_764_301_700)
        .expect("retry after hydration should succeed");
    assert_eq!(store.visible_docs().len(), docs_before + 1);
    assert!(!store.doc_is_template(&created_id));
    let cloned_blocks = collect_block_ids(&store, &created_id);
    let tpl_blocks = collect_block_ids(&store, &tpl_id);
    assert!(!cloned_blocks.is_empty());
    assert!(cloned_blocks.is_disjoint(&tpl_blocks));

    let ok_backup = store
        .export_workspace_backup(1_764_301_750)
        .expect("export sqlite backup after retry");
    let ok_path = std::env::temp_dir().join(format!("p3-d4-tpl-ok-{}.affine", std::process::id()));
    std::fs::write(&ok_path, &ok_backup.bytes).expect("write ok backup");
    let (mut reopened_after_ok, _) = affine_desktop::sqlite_loader::open_sqlite_workspace(&ok_path)
        .expect("cold reopen after retry");
    let _ = reopened_after_ok.ensure_doc_hydrated(&created_id);
    let _ = std::fs::remove_file(&ok_path);
    assert_eq!(reopened_after_ok.visible_docs().len(), docs_before + 1);
    let reopened_entry = reopened_after_ok
        .get_doc(&created_id)
        .expect("reopened cloned doc");
    let reopened_text: String = reopened_entry
        .snapshot()
        .root
        .as_ref()
        .expect("root")
        .walk()
        .filter_map(|n| match &n.content {
            blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                Some(text.plain.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        reopened_text.contains("Atomic template body"),
        "cloned template body must survive SQLite cold reopen"
    );
}

#[test]
fn template_use_copies_transferable_doc_properties_and_strips_template_and_journal() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let tpl_id = store.visible_docs()[0].id.clone();
    store.append_paragraph(&tpl_id, "Transferable props body", 1_764_301_800);
    assert!(store.set_doc_is_template(&tpl_id, true));
    assert!(store.set_doc_page_width(&tpl_id, affine_desktop::doc_store::PageWidth::Full));
    // Write additional 0.27.5 db$docProperties fields + journal flag directly on the template row.
    {
        let mut row = store
            .directory
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|table| table.get_raw_row(&tpl_id))
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        row.insert("id".into(), json!(tpl_id));
        row.insert("edgelessColorTheme".into(), json!("dark"));
        row.insert("custom:owner".into(), json!("design-team"));
        row.insert("journal".into(), json!("2026-12-06"));
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::Value::Object(row),
            )
            .expect("write template properties");
    }

    let created_id = store
        .create_doc_from_template(&tpl_id, 1_764_301_900)
        .expect("create from template");
    let entry = store.get_doc(&created_id).expect("created doc");
    assert_eq!(
        entry.meta.page_width,
        Some(affine_desktop::doc_store::PageWidth::Full)
    );
    assert!(entry.meta.journal_date.is_none());
    assert!(!store.doc_is_template(&created_id));

    let copied_row = store
        .directory
        .db()
        .db_table(WorkspaceDbTableName::DocProperties)
        .expect("docProperties table")
        .get_raw_row(&created_id)
        .expect("copied docProperties row");
    assert_eq!(copied_row.get("pageWidth"), Some(&json!("fullWidth")));
    assert_eq!(copied_row.get("edgelessColorTheme"), Some(&json!("dark")));
    assert_eq!(copied_row.get("custom:owner"), Some(&json!("design-team")));
    assert_eq!(copied_row.get("isTemplate"), None);
    assert_eq!(copied_row.get("journal"), None);

    // Journal creation using the same template must also copy transferable db$docProperties
    // while keeping its own `journal` date and never inheriting `isTemplate`.
    assert!(store.set_template_settings(TemplateDocSettings {
        enable_page_template: false,
        page_template_id: None,
        journal_template_id: Some(tpl_id.clone()),
    }));
    let journal_id = store.open_or_create_journal("2026-12-12", 1_764_302_000);
    let journal_entry = store.get_doc(&journal_id).expect("journal doc");
    assert_eq!(
        journal_entry.meta.journal_date.as_deref(),
        Some("2026-12-12")
    );
    assert_eq!(
        journal_entry.meta.page_width,
        Some(affine_desktop::doc_store::PageWidth::Full)
    );
    assert!(!store.doc_is_template(&journal_id));
    let journal_row = store
        .directory
        .db()
        .db_table(WorkspaceDbTableName::DocProperties)
        .expect("docProperties table")
        .get_raw_row(&journal_id)
        .expect("journal docProperties row");
    assert_eq!(journal_row.get("pageWidth"), Some(&json!("fullWidth")));
    assert_eq!(journal_row.get("edgelessColorTheme"), Some(&json!("dark")));
    assert_eq!(journal_row.get("custom:owner"), Some(&json!("design-team")));
    assert_ne!(journal_row.get("journal"), Some(&json!("2026-12-06")));
    assert_eq!(journal_row.get("isTemplate"), None);
}

#[test]
fn journal_falls_back_to_enabled_page_template_when_no_dedicated_journal_template() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let tpl_id = store.visible_docs()[0].id.clone();
    let sentinel = "Fallback page template sentinel";
    store.append_paragraph(&tpl_id, sentinel, 1_764_302_100);
    assert!(store.set_doc_is_template(&tpl_id, true));
    assert!(store.set_doc_page_width(&tpl_id, affine_desktop::doc_store::PageWidth::Full));

    // When journal_template_id is None and enable_page_template is true, journal creation
    // falls back to page_template_id (0.27.5 journal.ts:62).
    assert!(store.set_template_settings(TemplateDocSettings {
        enable_page_template: true,
        page_template_id: Some(tpl_id.clone()),
        journal_template_id: None,
    }));
    let journal_id = store.open_or_create_journal("2026-12-13", 1_764_302_200);
    let journal_entry = store.get_doc(&journal_id).expect("journal doc");
    assert_eq!(
        journal_entry.meta.page_width,
        Some(affine_desktop::doc_store::PageWidth::Full)
    );
    let joined: String = journal_entry
        .snapshot()
        .root
        .as_ref()
        .expect("root")
        .walk()
        .filter_map(|n| match &n.content {
            blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                Some(text.plain.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains(sentinel),
        "journal without dedicated template must fall back to enabled page template"
    );

    // When enable_page_template is false, journal creation does not use page_template_id.
    assert!(store.set_template_settings(TemplateDocSettings {
        enable_page_template: false,
        page_template_id: Some(tpl_id),
        journal_template_id: None,
    }));
    let plain_journal_id = store.open_or_create_journal("2026-12-14", 1_764_302_300);
    let plain_entry = store.get_doc(&plain_journal_id).expect("plain journal doc");
    assert_eq!(plain_entry.meta.page_width, None);
    let plain_text: String = plain_entry
        .snapshot()
        .root
        .as_ref()
        .expect("root")
        .walk()
        .filter_map(|n| match &n.content {
            blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } => {
                Some(text.plain.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!plain_text.contains(sentinel));
}

#[test]
fn explorer_icon_survives_sqlite_backup_and_cold_reopen() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let doc_id = store.visible_docs()[0].id.clone();
    assert!(store.set_doc_icon(&doc_id, Some(&ExplorerIconData::emoji("🚀"))));
    let backup = store
        .export_workspace_backup(1_764_302_400)
        .expect("export sqlite backup");

    let tmp_path =
        std::env::temp_dir().join(format!("p3-d4-cold-icon-{}.affine", std::process::id()));
    std::fs::write(&tmp_path, &backup.bytes).expect("write sqlite backup");
    let reopened = affine_desktop::sqlite_loader::open_sqlite_workspace(&tmp_path);
    let (mut reopened_store, _) = reopened.expect("open_sqlite_workspace");
    let _ = reopened_store.ensure_doc_hydrated(&doc_id);

    assert_eq!(
        reopened_store.doc_icon(&doc_id),
        Some(ExplorerIconData::emoji("🚀")),
        "cold SQLite reopen must preload db$explorerIcon"
    );
    let mut state = DesktopAppState::from_doc_store(reopened_store, ThemeMode::Light, "2026-12-06");
    state.navigate_active_pane(DesktopRoute::Doc(doc_id));
    state.split.active_mut().set_mode(DocViewMode::Page);
    let harness = ShellHarness::open(state, 1280, 800);
    let snap = harness.frame();
    let _ = std::fs::remove_file(&tmp_path);
    assert!(
        snap.elements.contains_key("desktop.page_header.icon"),
        "page header must render the preloaded emoji icon after cold SQLite reopen"
    );
}

#[test]
fn split_pane_page_header_uses_distinct_snapshot_ids_opens_its_own_tag_picker_and_prunes_closed_tab_locks()
 {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
    let doc_id = state
        .split
        .active()
        .active_route()
        .doc_id()
        .expect("active doc")
        .to_owned();
    state.open_doc_in_split(&doc_id);
    let harness = ShellHarness::open(state, 1280, 800);

    let (p0, t0, p1, t1) = harness.update(|shell, _, cx| {
        let p0 = shell.state.split.panes[0].id;
        let t0 = shell.state.split.panes[0].active_tab().id;
        let p1 = shell.state.split.panes[1].id;
        let t1 = shell.state.split.panes[1].active_tab().id;
        assert!(shell.toggle_pane_lock(p1, t1, &doc_id));
        assert!(shell.is_pane_readonly(p1, t1, &doc_id));
        assert!(!shell.is_pane_readonly(p0, t0, &doc_id));
        cx.notify();
        (p0, t0, p1, t1)
    });

    let split_snap = harness.frame();
    assert!(
        split_snap
            .elements
            .contains_key("desktop.page_header.properties_toggle"),
        "pane 0 keeps the unscoped page header IDs"
    );
    assert!(
        split_snap
            .elements
            .contains_key("desktop.pane.1.page_header.properties_toggle"),
        "pane 1 uses pane-scoped page header IDs"
    );

    // Each pane opens the tag picker of its own tab, and the locked pane opens none.
    const PICKER: &str = "desktop.page_header.tag_picker";
    harness.click_snapshot("desktop.page_header.properties_toggle");
    harness.click_snapshot("desktop.pane.1.page_header.properties_toggle");
    let _ = harness.frame();
    harness.click_snapshot("desktop.pane.1.page_header.prop.tags.value");
    assert!(!harness.frame().elements.contains_key(PICKER));
    let value = harness.frame().elements["desktop.page_header.prop.tags.value"].bounds;
    harness.click_snapshot("desktop.page_header.prop.tags.value");
    let picker = harness.frame().elements[PICKER].bounds;
    assert!(
        (value.x..value.x + value.width).contains(&picker.x),
        "the picker of pane 0 opens below its value: {picker:?} {value:?}"
    );

    // Closing pane 1 and redrawing must prune pane 1's stale lock entry.
    harness.update(|shell, _, cx| {
        assert!(shell.state.split.close_pane(1));
        cx.notify();
    });
    let _ = harness.frame();
    harness.update(|shell, _, _| {
        assert!(!shell.is_pane_locked(p1, t1, &doc_id));
        assert!(!shell.is_pane_locked(p0, t0, &doc_id));
    });
}

#[test]
fn capture_p3_d4_after_screenshots_when_requested() {
    let Ok(dir) = std::env::var("P3_D4_AFTER_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-06");
        let doc_id = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("active doc")
            .to_owned();
        state
            .store
            .set_doc_icon(&doc_id, Some(&ExplorerIconData::emoji("🚀")));
        state.store.set_doc_is_template(&doc_id, true);
        let harness = ShellHarness::open(state, 1280, 800);
        // Expand properties drawer to show icon + tags + properties + template banner together.
        harness.click_snapshot("desktop.page_header.properties_toggle");
        harness.save_png(&dir.join(format!("after-{tag}.png")));

        if theme == ThemeMode::Light {
            // Capture Icon Picker open in Light mode.
            harness.click_snapshot("desktop.page_header.icon");
            harness.save_png(&dir.join("after-icon-picker-light.png"));
        } else {
            // Capture Lock page active in Dark mode.
            harness.click_snapshot("desktop.topbar.lock_toggle");
            harness.save_png(&dir.join("after-locked-dark.png"));
        }
    }
}
