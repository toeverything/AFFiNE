//! Authoritative writers for built-in document properties (`pageWidth`, `edgelessColorTheme`,
//! `isTemplate`, `journal`) in `db$docProperties`.

use affine_client::ClientResult;

use crate::state::MobileAppState;

use super::MobileWorkspaceBridge;

impl MobileWorkspaceBridge {
    /// Persist `pageWidth` (`"standard"` or `"fullWidth"`) for an untrashed writable document.
    pub(crate) fn set_doc_page_width(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        width: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if self.session.space_id() != ws_id
            || !self.is_for(state.active_workspace())
            || self.session.sync_status() == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !state.can_edit_doc_properties(ws_id, doc_id)
            || !matches!(width, "standard" | "fullWidth")
        {
            return Ok(false);
        }
        let changed = self.session.set_doc_page_width(doc_id, width, now_ms)?;
        if changed {
            self.sync_into_state(state, now_ms);
        }
        Ok(changed)
    }

    /// Persist `edgelessColorTheme` (`"system"`, `"light"`, or `"dark"`) for an untrashed
    /// writable document.
    pub(crate) fn set_doc_edgeless_theme(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        theme: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if self.session.space_id() != ws_id
            || !self.is_for(state.active_workspace())
            || self.session.sync_status() == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !state.can_edit_doc_properties(ws_id, doc_id)
            || !matches!(theme, "system" | "light" | "dark")
        {
            return Ok(false);
        }
        let changed = self.session.set_doc_edgeless_theme(doc_id, theme, now_ms)?;
        if changed {
            self.sync_into_state(state, now_ms);
        }
        Ok(changed)
    }

    /// Persist `isTemplate` for an untrashed writable document.
    pub(crate) fn set_doc_template(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        is_template: bool,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if self.session.space_id() != ws_id
            || !self.is_for(state.active_workspace())
            || self.session.sync_status() == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !state.can_edit_doc_properties(ws_id, doc_id)
        {
            return Ok(false);
        }
        let changed = self
            .session
            .set_doc_is_template(doc_id, is_template, now_ms)?;
        if changed {
            self.sync_into_state(state, now_ms);
        }
        Ok(changed)
    }

    /// Persist `journal` (`Some("YYYY-MM-DD")` or `None` to clear) for an untrashed writable
    /// document.
    pub(crate) fn set_doc_journal_date_value(
        &mut self,
        state: &mut MobileAppState,
        ws_id: &str,
        doc_id: &str,
        date: Option<&str>,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if self.session.space_id() != ws_id
            || !self.is_for(state.active_workspace())
            || self.session.sync_status() == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !state.can_edit_doc_properties(ws_id, doc_id)
        {
            return Ok(false);
        }
        self.session.set_doc_journal_date(doc_id, date, now_ms)?;
        self.sync_into_state(state, now_ms);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use affine_client::{HostKind, SqliteWorkspaceStore, WorkspaceSession};
    use affine_store::workspace_db::{PendingDocUpdate, WorkspaceDb, WorkspaceDbTableName};
    use serde_json::{Value, json};
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileWorkspaceBridge,
        state::{DocMode, PropertyDefinitionChange},
    };

    fn seed_doc_property_field(
        db: &mut WorkspaceDb,
        doc_id: &str,
        field: &str,
        value: Value,
    ) -> Option<Vec<u8>> {
        let table = WorkspaceDbTableName::DocProperties;
        let fields = [(field, Some(value))];
        db.patch_db_row_fields(table, doc_id, &fields).unwrap()
    }

    #[tokio::test]
    async fn builtin_doc_properties_and_implicit_tags_delete_readd_survive_sqlite_reopen() {
        let workspace_id = "ws-mobile-rust";
        let path =
            std::env::temp_dir().join(format!("doc-info-builtin-props-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let open = || SqliteWorkspaceStore::open(&path, "workspace", "local", workspace_id);
        async fn load(store: &SqliteWorkspaceStore, actor: u64) -> WorkspaceSession {
            store
                .load_workspace_session(
                    affine_store::LOCAL_USER_ID,
                    actor,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    0,
                )
                .await
                .unwrap()
        }

        let store = open().await.unwrap();
        let mut bridge = MobileWorkspaceBridge::new(load(&store, 9911).await);
        let mut state = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        bridge.sync_into_state(&mut state, 1);
        let created = bridge
            .create_and_open_document_in_folder(&mut state, "Builtin Props", None, None, 2)
            .unwrap();
        let doc_id = created.id.as_str().to_owned();
        let scope = state.active_workspace().scope.clone();

        // Write all five writable built-in properties and seed createdBy/updatedBy.
        assert!(
            bridge
                .set_doc_primary_mode(&mut state, workspace_id, &doc_id, DocMode::Edgeless, 10)
                .unwrap()
        );
        assert!(
            bridge
                .set_doc_page_width(&mut state, workspace_id, &doc_id, "fullWidth", 11)
                .unwrap()
        );
        assert!(
            bridge
                .set_doc_edgeless_theme(&mut state, workspace_id, &doc_id, "dark", 12)
                .unwrap()
        );
        assert!(
            bridge
                .set_doc_template(&mut state, workspace_id, &doc_id, true, 13)
                .unwrap()
        );
        assert!(
            bridge
                .set_doc_journal_date_value(
                    &mut state,
                    workspace_id,
                    &doc_id,
                    Some("2026-12-09"),
                    14
                )
                .unwrap()
        );
        let (diff, diff2) = {
            let mut dir = bridge.session().directory().lock_directory();
            let diff =
                seed_doc_property_field(dir.db_mut(), &doc_id, "createdBy", json!("u-alice"))
                    .unwrap();
            let diff2 = seed_doc_property_field(dir.db_mut(), &doc_id, "updatedBy", json!("u-bob"))
                .unwrap();
            (diff, diff2)
        };
        let table_doc_id = WorkspaceDbTableName::DocProperties.local_doc_id();
        bridge.session.enqueue_pending_persist_updates(vec![
            PendingDocUpdate {
                doc_id: table_doc_id.clone(),
                update: diff,
            },
            PendingDocUpdate {
                doc_id: table_doc_id,
                update: diff2,
            },
        ]);

        // Read-only guard blocks built-in property writes.
        state.active_workspace_mut().catalog_read_only = true;
        assert!(
            !bridge
                .set_doc_page_width(&mut state, workspace_id, &doc_id, "standard", 15)
                .unwrap()
        );
        assert!(
            !bridge
                .set_doc_edgeless_theme(&mut state, workspace_id, &doc_id, "light", 16)
                .unwrap()
        );
        assert!(
            !bridge
                .set_doc_template(&mut state, workspace_id, &doc_id, false, 17)
                .unwrap()
        );
        assert!(
            !bridge
                .set_doc_journal_date_value(&mut state, workspace_id, &doc_id, None, 18)
                .unwrap()
        );
        state.active_workspace_mut().catalog_read_only = false;

        // Implicit `tags` property can be deleted without pre-existing DocCustomPropertyInfo row.
        assert!(
            bridge
                .edit_doc_property_definition(
                    &mut state,
                    &scope,
                    "tags",
                    PropertyDefinitionChange::Delete,
                    19,
                )
                .unwrap()
        );
        assert!(state.active_workspace().tags_property_deleted);

        bridge
            .flush_session_mutations(&state, &store, 20)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;

        // Reopen from SQLite and verify all 5 built-in writes, createdBy/updatedBy projection,
        // zero spurious custom:* writes, and deleted implicit `tags` persisted cleanly.
        let reopened = open().await.unwrap();
        let mut bridge = MobileWorkspaceBridge::new(load(&reopened, 9912).await);
        bridge.sync_into_state(&mut state, 21);
        let ws = state.active_workspace();
        assert_eq!(ws.doc(&doc_id).unwrap().primary_mode, DocMode::Edgeless);
        assert_eq!(
            ws.doc_page_widths.get(&doc_id).map(String::as_str),
            Some("fullWidth")
        );
        assert_eq!(
            ws.doc_edgeless_themes.get(&doc_id).map(String::as_str),
            Some("dark")
        );
        assert!(ws.template_docs.contains(&doc_id));
        assert_eq!(
            ws.doc(&doc_id).unwrap().journal_date.as_deref(),
            Some("2026-12-09")
        );
        assert_eq!(
            ws.doc_creators.get(&doc_id).map(String::as_str),
            Some("u-alice")
        );
        assert_eq!(
            ws.doc_updaters.get(&doc_id).map(String::as_str),
            Some("u-bob")
        );
        assert!(ws.tags_property_deleted);
        {
            let dir = bridge.session().directory().lock_directory();
            let row = dir
                .db()
                .db_table(WorkspaceDbTableName::DocProperties)
                .and_then(|t| {
                    t.get_row::<serde_json::Map<String, Value>>(&doc_id)
                        .ok()
                        .flatten()
                })
                .unwrap();
            assert!(row.keys().all(|k| !k.starts_with("custom:")));
        }

        // Re-add `tags` and verify persistence across a second reopen.
        assert!(
            bridge
                .create_doc_property_by_wire(&mut state, workspace_id, "tags", "Tags", 22)
                .unwrap()
        );
        assert!(!state.active_workspace().tags_property_deleted);
        bridge
            .flush_session_mutations(&state, &reopened, 23)
            .await
            .unwrap();
        reopened.checkpoint().await.unwrap();
        reopened.close().await;

        let reopened2 = open().await.unwrap();
        let mut bridge2 = MobileWorkspaceBridge::new(load(&reopened2, 9913).await);
        bridge2.sync_into_state(&mut state, 24);
        assert!(!state.active_workspace().tags_property_deleted);
        reopened2.close().await;
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn doc_info_journal_date_set_change_and_explicit_clear_survive_sqlite_reopen() {
        let workspace_id = "ws-mobile-rust";
        let path =
            std::env::temp_dir().join(format!("doc-info-journal-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let open = || SqliteWorkspaceStore::open(&path, "workspace", "local", workspace_id);
        async fn load(store: &SqliteWorkspaceStore, actor: u64) -> WorkspaceSession {
            store
                .load_workspace_session(
                    affine_store::LOCAL_USER_ID,
                    actor,
                    HostKind::Native,
                    "local",
                    "https://app.affine.pro",
                    0,
                )
                .await
                .unwrap()
        }

        let store = open().await.unwrap();
        let mut bridge = MobileWorkspaceBridge::new(load(&store, 9941).await);
        let mut state = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        bridge.sync_into_state(&mut state, 1);
        let doc_id = bridge
            .create_and_open_document_in_folder(&mut state, "Journal Clear", None, None, 2)
            .unwrap()
            .id
            .as_str()
            .to_owned();

        assert!(
            bridge
                .set_doc_journal_date_value(
                    &mut state,
                    workspace_id,
                    &doc_id,
                    Some("2026-12-11"),
                    10,
                )
                .unwrap()
        );
        assert_eq!(
            state.doc_by_id(&doc_id).unwrap().journal_date.as_deref(),
            Some("2026-12-11")
        );
        assert!(
            bridge
                .set_doc_journal_date_value(
                    &mut state,
                    workspace_id,
                    &doc_id,
                    Some("2026-12-15"),
                    11,
                )
                .unwrap()
        );
        assert_eq!(
            state.doc_by_id(&doc_id).unwrap().journal_date.as_deref(),
            Some("2026-12-15")
        );
        assert!(
            bridge
                .set_doc_journal_date_value(&mut state, workspace_id, &doc_id, None, 12)
                .unwrap()
        );
        assert_eq!(state.doc_by_id(&doc_id).unwrap().journal_date, None);

        bridge
            .flush_session_mutations(&state, &store, 20)
            .await
            .unwrap();
        store.checkpoint().await.unwrap();
        store.close().await;

        let reopened = open().await.unwrap();
        let mut bridge2 = MobileWorkspaceBridge::new(load(&reopened, 9942).await);
        let mut state2 = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        bridge2.sync_into_state(&mut state2, 30);
        assert_eq!(state2.doc_by_id(&doc_id).unwrap().journal_date, None);

        reopened.close().await;
        std::fs::remove_dir_all(path).unwrap();
    }
}
