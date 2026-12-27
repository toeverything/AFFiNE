//! Projection of [`WorkspaceSession`] folders, root metadata, properties, favorites, and
//! dirty document snapshots into [`MobileAppState`].

use super::*;

impl MobileWorkspaceBridge {
    /// Project `db$folders` into `state` when its revision changed.
    pub(super) fn sync_folders_into_state(&mut self, state: &mut MobileAppState, folders_rev: u64) {
        if self.projected_folders_rev == Some(folders_rev) {
            return;
        }
        let persisted_folders: Vec<FolderRow> = {
            let dir = self.session.directory().lock_directory();
            dir.db()
                .db_table(WorkspaceDbTableName::Folders)
                .and_then(|table| table.list_rows::<FolderRow>().ok())
                .unwrap_or_default()
        };
        let persisted_ids: HashSet<&str> =
            persisted_folders.iter().map(|r| r.id.as_str()).collect();
        let ws = state.active_workspace_mut();
        let before_len = ws.folder_rows.len();
        ws.folder_rows
            .retain(|r| persisted_ids.contains(r.id.as_str()));
        let mut folders_changed = ws.folder_rows.len() != before_len;
        let mut folder_idx: HashMap<String, usize> = ws
            .folder_rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), i))
            .collect();
        for row in persisted_folders {
            if let Some(&idx) = folder_idx.get(&row.id) {
                if ws.folder_rows[idx] != row {
                    ws.folder_rows[idx] = row;
                    folders_changed = true;
                }
            } else {
                let idx = ws.folder_rows.len();
                folder_idx.insert(row.id.clone(), idx);
                ws.folder_rows.push(row);
                folders_changed = true;
            }
        }
        if folders_changed {
            ws.folder_revision += 1;
        }
        self.projected_folders_rev = Some(folders_rev);
    }

    /// Project root metadata, folders, document properties, and favorites when their revisions change.
    /// Pages that left the root document (for example after a permanent delete in another
    /// session) leave the shell with their cached bytes; shell-only drafts that never reached
    /// the root document stay. The first projection evicts non-session showcase docs.
    pub(super) fn sync_root_and_folders_into_state(&mut self, state: &mut MobileAppState) {
        let (root_rev, folders_rev, props_rev, favorites_rev, custom_props_rev) = {
            let dir = self.session.directory().lock_directory();
            let db = dir.db();
            let root_rev = db.root().revision();
            let folders_rev = db
                .db_table(WorkspaceDbTableName::Folders)
                .map(|t| t.revision())
                .unwrap_or(0);
            let props_rev = db
                .db_table(WorkspaceDbTableName::DocProperties)
                .map(|table| table.revision())
                .unwrap_or(0);
            let favorites_rev = db
                .userdata_table(UserdataTableName::Favorite)
                .map(|table| table.revision());
            (
                root_rev,
                folders_rev,
                props_rev,
                favorites_rev,
                property_table_revisions(db).0,
            )
        };
        let today = CivilDate::parse(&state.today_date);
        self.sync_folders_into_state(state, folders_rev);
        if self.projected_root_rev == Some(root_rev)
            && self.projected_doc_props_rev == Some(props_rev)
            && self.projected_favorites_rev == favorites_rev
            && self.projected_custom_props_rev == custom_props_rev
            && self.projected_filter_date == today
        {
            return;
        }
        let (persisted_pages, journals, favorite_records, edgeless, targets) = {
            let dir = self.session.directory().lock_directory();
            let db = dir.db();
            let pages = db.root().list_pages().unwrap_or_default();
            // The tag options of `meta.properties.tags` are the only tags a document can carry.
            let raw_tags = db
                .root()
                .navigation_tags()
                .ok()
                .flatten()
                .unwrap_or_default();
            let mut tags = Vec::with_capacity(raw_tags.len());
            let mut tag_colors = BTreeMap::new();
            for tag in raw_tags {
                if !tag.color.is_empty() {
                    tag_colors.insert(tag.id.clone(), tag.color);
                }
                tags.push((tag.id, tag.name));
            }
            let projected = collections::project_properties_and_collections(db, today, &tags);
            let favorite_records = db.favorites();
            let targets = NavigationTargets {
                tags,
                tag_colors,
                collections: projected.collections,
                collection_rules: projected.collection_rules,
                page_widths: projected.page_widths,
                edgeless_themes: projected.edgeless_themes,
                creators: projected.creators,
                updaters: projected.updaters,
                doc_properties: projected.doc_properties,
                tags_property_deleted: projected.tags_property_deleted,
                templates: projected.templates,
            };
            (
                pages,
                projected.journals,
                favorite_records,
                projected.edgeless,
                targets,
            )
        };
        let persisted_ids: HashSet<String> = persisted_pages.iter().map(|p| p.id.clone()).collect();
        let ws_id = state.active_workspace_id().to_string();
        if !self.pruned_non_session_docs {
            let ws = state.active_workspace_mut();
            ws.docs_mut().retain(|d| persisted_ids.contains(&d.id));
            // A new session holds no page yet: every card summary is checked against the store.
            ws.previews.retain(|id| persisted_ids.contains(id));
            ws.restart_previews();
            let stale: Vec<String> = ws
                .doc_crdt_updates()
                .keys()
                .filter(|id| !persisted_ids.contains(*id))
                .cloned()
                .collect();
            for id in &stale {
                ws.remove_doc_crdt_update(id);
            }
            self.synced_crdt_rev
                .retain(|id, _| persisted_ids.contains(id));
            self.synced_state_title
                .retain(|id, _| persisted_ids.contains(id));
            self.projected_session_rev
                .retain(|id, _| persisted_ids.contains(id));
            self.pruned_non_session_docs = true;
        } else if self.projected_workspace.as_deref() == Some(ws_id.as_str()) {
            let removed: BTreeSet<String> = self
                .session_doc_ids
                .iter()
                .filter(|id| !persisted_ids.contains(*id) && state.doc_by_id(id).is_some())
                .cloned()
                .collect();
            if !removed.is_empty() {
                state.forget_docs(&removed, state.last_now_ms);
                self.forget_bridged_docs(&removed);
            }
        }
        state.active_workspace_mut().set_navigation_targets(targets);
        state.reconcile_projected_property_definition();
        let ws = state.active_workspace_mut();
        let favorites: HashSet<_> = favorite_records
            .iter()
            .filter(|record| record.target.kind == FavoriteKind::Doc)
            .map(|record| record.target.id.as_str())
            .collect();
        let mut added = Vec::new();
        for page in persisted_pages {
            let updated_at_ms = page.updated_date_ms.unwrap_or(page.create_date_ms);
            let previous_created_ms = ws
                .doc_created_ms
                .insert(page.id.clone(), page.create_date_ms);
            let journal_date = journals.get(&page.id).cloned();
            let is_favorite = favorites.contains(page.id.as_str());
            let primary_mode = if edgeless.contains(&page.id) {
                DocMode::Edgeless
            } else {
                DocMode::Page
            };
            if let Some(existing) = ws.doc(&page.id) {
                let title = if page.title.is_empty() {
                    existing.title.clone()
                } else {
                    page.title
                };
                let visibility_changed = existing.trashed != page.trashed;
                let unchanged = existing.title == title
                    && existing.tags == page.tags
                    && previous_created_ms == Some(page.create_date_ms)
                    && existing.updated_date_ms == page.updated_date_ms
                    && existing.updated_at_ms == updated_at_ms
                    && existing.is_favorite == is_favorite
                    && existing.trashed == page.trashed
                    && existing.journal_date == journal_date
                    && existing.primary_mode == primary_mode;
                if !unchanged && let Some(doc) = ws.doc_mut(&page.id) {
                    doc.title = title.clone();
                    doc.tags = page.tags;
                    doc.updated_date_ms = page.updated_date_ms;
                    doc.updated_at_ms = updated_at_ms;
                    doc.is_favorite = is_favorite;
                    doc.trashed = page.trashed;
                    doc.journal_date = journal_date;
                    doc.primary_mode = primary_mode;
                }
                if visibility_changed {
                    if page.trashed {
                        ws.link_graph.mark_trashed(&page.id);
                    } else if let Some(doc) = ws.doc(&page.id) {
                        let (edges, clock) = (doc.outgoing_edges.clone(), doc.clock);
                        ws.link_graph.replace_edges(&page.id, edges, clock);
                    }
                }
                self.synced_state_title.insert(page.id, title);
            } else {
                self.synced_state_title
                    .insert(page.id.clone(), page.title.clone());
                if !page.trashed {
                    ws.link_graph.replace_edges(&page.id, Vec::new(), 1);
                }
                added.push(MobileDocRecord {
                    id: page.id,
                    title: page.title,
                    body_preview: String::new(),
                    tags: page.tags,
                    updated_date_ms: page.updated_date_ms,
                    updated_at_ms,
                    is_favorite,
                    trashed: page.trashed,
                    journal_date,
                    primary_mode,
                    clock: 1,
                    outgoing_edges: Vec::new(),
                    blocks: Vec::new(),
                });
            }
        }
        if !added.is_empty() {
            ws.docs_mut().extend(added);
        }
        ws.summary.doc_count = ws.active_doc_count();
        self.session_doc_ids = persisted_ids;
        self.projected_workspace = Some(ws_id);
        self.projected_root_rev = Some(root_rev);
        self.projected_doc_props_rev = Some(props_rev);
        self.projected_custom_props_rev = custom_props_rev;
        self.projected_filter_date = today;
        state
            .active_workspace_mut()
            .set_favorite_records(favorite_records);
        self.projected_favorites_rev = favorites_rev;
    }

    /// Store the session's CRDT bytes of `doc_id` in the shell cache and remember that the
    /// session already has them.
    fn cache_session_bytes(&mut self, state: &mut MobileAppState, doc_id: &str) {
        if let Some(update_v1) = self.session.doc_update_v1(doc_id)
            && !update_v1.is_empty()
        {
            let rev = state
                .active_workspace_mut()
                .set_doc_crdt_update(doc_id, update_v1);
            state.active_workspace_mut().settle_stored_page(doc_id);
            self.synced_crdt_rev.insert(doc_id.to_string(), rev);
        }
    }

    /// Refresh the blocks and preview of `doc_id` in `state` from the session snapshot.
    fn project_doc_blocks(&self, state: &mut MobileAppState, doc_id: &str) {
        let ws = state.active_workspace_mut();
        let Some(existing) = ws.doc(doc_id) else {
            return;
        };
        let Some(snap) = self.session.doc_snapshot(doc_id) else {
            return;
        };
        let summary = crate::doc_summary::doc_summary_from_snapshot(&snap);
        let preview_changed = existing.body_preview != summary;
        let blocks = blocks_from_snapshot(&snap, &|k| self.session.blob_record(k).cloned());
        let blocks_changed = existing.blocks != blocks;
        let edges = blocksuite_playground_doc::refs::extract_outbound_doc_refs(&snap);
        let edges_changed = existing.outgoing_edges != edges;
        // One write marks the document changed once for its blocks, summary, and outgoing edges.
        if (blocks_changed || preview_changed || edges_changed)
            && let Some(doc) = ws.doc_mut(doc_id)
        {
            if blocks_changed {
                doc.blocks = blocks;
            }
            if preview_changed {
                doc.body_preview.clone_from(&summary);
            }
            if edges_changed {
                doc.outgoing_edges.clone_from(&edges);
                doc.clock = doc.clock.saturating_add(1);
                let clock = doc.clock;
                let trashed = doc.trashed;
                if !trashed {
                    ws.link_graph.replace_edges(doc_id, edges, clock);
                }
            }
        }
        if snap.root.is_some() {
            ws.mark_outbound_refs_ready(doc_id);
        }
        ws.previews.mark_live(doc_id);
    }

    /// Project a single document's authoritative CRDT update and blocks into `state` on demand.
    pub(super) fn sync_single_doc_into_state(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        include_crdt_bytes: bool,
    ) {
        let Some(rev) = self.session.doc_instance_version(doc_id) else {
            return;
        };
        let ws = state.active_workspace();
        let rev_unchanged = self.projected_session_rev.get(doc_id) == Some(&rev)
            && ws.stored_page_base(doc_id).is_none();
        let cached = state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(doc_id);
        if rev_unchanged && (cached || !include_crdt_bytes) {
            return;
        }
        if include_crdt_bytes || cached {
            self.cache_session_bytes(state, doc_id);
        }
        if !rev_unchanged {
            self.project_doc_blocks(state, doc_id);
        }
        self.projected_session_rev.insert(doc_id.to_string(), rev);
    }

    /// Synchronize bidirectionally: first merge any newer embedded-editor CRDT edits from `state`
    /// into `self.session`, then incrementally project changed root metadata and dirty loaded
    /// documents into `state` in O(1) when nothing changed. Returns whether anything the shell
    /// shows changed (sync status, documents, cached bytes, folders, route, or sheet).
    pub fn sync_into_state(&mut self, state: &mut MobileAppState, now_ms: i64) -> bool {
        // The session projects only into its own workspace of its own account.
        if !self.is_for(state.active_workspace()) {
            return false;
        }
        let before = VisibleStamp::of(state);
        let merged = self.sync_from_state(state, now_ms).is_ok();
        let status = self.session.sync_status();
        state.set_sync_status(status);
        state.apply_bridge_sync_status(status, state.last_now_ms);
        // A revoked permission seals the workspace and can select another one: the session
        // writes nothing more into the shell.
        if status == affine_client::WorkspaceSyncStatus::PermissionRevoked
            || !self.is_for(state.active_workspace())
        {
            return before != VisibleStamp::of(state);
        }
        self.sync_root_and_folders_into_state(state);

        let active_doc_id = match &state.route {
            crate::state::MobileRoute::Page(id) => Some(id.clone()),
            _ => None,
        };
        let ws = state.active_workspace();
        let mut pinned = ws.needed_pages().clone();
        pinned.extend(active_doc_id);
        let dirty_docs: Vec<_> = self
            .session
            .open_doc_versions()
            .filter(|(id, rev)| {
                self.projected_session_rev.get(*id) != Some(rev)
                    || ws.stored_page_base(id).is_some()
                    || (ws.needed_pages().contains(*id) && ws.doc_crdt_revision(id).is_none())
            })
            // An edit that did not merge stays in the shell.
            .filter(|(id, _)| {
                merged || self.synced_crdt_rev.get(*id).copied() == ws.doc_crdt_revision(id)
            })
            .map(|(id, rev)| (id.to_string(), rev))
            .collect();
        for (doc_id, rev) in dirty_docs {
            if pinned.contains(&doc_id)
                || state
                    .active_workspace()
                    .doc_crdt_updates()
                    .contains_key(&doc_id)
            {
                self.cache_session_bytes(state, &doc_id);
            }
            self.project_doc_blocks(state, &doc_id);
            self.projected_session_rev.insert(doc_id, rev);
        }
        if merged {
            self.session.set_pinned_open_docs(pinned);
            for doc_id in self.session.evict_idle_open_docs().doc_ids {
                self.release_projected_page(state, &doc_id);
            }
        }
        before != VisibleStamp::of(state)
    }
}

/// What the shell shows of `state`, compared before and after a sync.
#[derive(PartialEq)]
struct VisibleStamp {
    workspace: usize,
    sync_status: affine_client::WorkspaceSyncStatus,
    docs_rev: u64,
    crdt_generation: u64,
    navigation_revision: u64,
    folder_revision: u64,
    route: crate::state::MobileRoute,
    sheet: crate::state::MobileSheet,
}

impl VisibleStamp {
    fn of(state: &MobileAppState) -> Self {
        let ws = state.active_workspace();
        Self {
            workspace: state.active_workspace_idx,
            sync_status: ws.sync_status,
            docs_rev: ws.docs_revision(),
            crdt_generation: ws.crdt_generation(),
            navigation_revision: ws.navigation_revision,
            folder_revision: ws.folder_revision,
            route: state.route.clone(),
            sheet: state.active_sheet,
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_client::HostKind;
    use affine_store::{
        directory::{CreateDocId, CreateDocRequest, DocId, WorkspaceDirectory},
        workspace_db::WorkspaceDb,
    };
    use serde_json::json;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale, MobileSheet, seed_showcase_state,
        views::doc_info_editors::{DOC_INFO_DEFINITION_CONFIRM, DOC_INFO_PROPERTY_FIELD},
    };

    const PROPERTY_ID: &str = "projected-property";
    const PROPERTY_TABLE: WorkspaceDbTableName = WorkspaceDbTableName::DocCustomPropertyInfo;

    fn put_property(db: &mut WorkspaceDb) {
        db.upsert_db_row(
            PROPERTY_TABLE,
            &json!({
                "id": PROPERTY_ID,
                "type": "text",
                "name": "Original",
                "index": "a0",
                "isDeleted": false,
            }),
        )
        .unwrap();
    }

    fn doc_info_projection() -> (MobileWorkspaceBridge, MobileAppState) {
        let mut db = WorkspaceDb::new("ws-mobile-rust", "local", 1);
        db.initialize_meta().unwrap();
        put_property(&mut db);
        let mut directory = WorkspaceDirectory::new(db);
        directory
            .create_doc(CreateDocRequest {
                id: CreateDocId::explicit(DocId::new("projection-doc").unwrap()),
                title: "Projection".into(),
                mode: DocMode::Page,
                now_ms: 1,
            })
            .unwrap();
        let session =
            WorkspaceSession::from_local_workspace_db(directory.into_db(), 1, HostKind::Native, 1)
                .unwrap();
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12");
        assert!(bridge.sync_into_state(&mut state, 1));
        state.open_document("projection-doc", 1.0);
        state.open_sheet(MobileSheet::DocInfo, 1.0);
        assert!(state.toggle_doc_property_definition(PROPERTY_ID));
        (bridge, state)
    }

    /// A session projects nothing into a workspace with another ID or another account, a local
    /// one included, also the first time, and nothing once a revoked permission or an account
    /// switch shows another workspace after a projection.
    #[test]
    fn a_session_projects_only_into_its_workspace_of_its_account() {
        let session = |server: &str| {
            WorkspaceSession::new(
                "ws-mobile-rust",
                "user-1",
                1,
                HostKind::Native,
                server,
                "https://app.affine.pro",
                1,
            )
            .unwrap()
        };
        fn cloud(state: &mut MobileAppState, user: &str) {
            let ws = state.active_workspace_mut();
            ws.scope = affine_client::Scope::new(user, "https://app.affine.pro", "ws-mobile-rust");
            ws.summary.is_cloud = true;
        }
        type Case = (&'static str, Option<&'static str>, fn(&mut MobileAppState));
        let cases: [Case; 7] = [
            (
                "a local session, a cloud workspace",
                Some("local"),
                |state| cloud(state, "user-1"),
            ),
            (
                "a cloud session, a local workspace",
                Some("affine-cloud"),
                |_| {},
            ),
            (
                "a cloud session, another account",
                Some("affine-cloud"),
                |state| cloud(state, "user-2"),
            ),
            (
                "a local session, another workspace",
                Some("local"),
                |state| {
                    state.active_workspace_mut().scope.workspace_id = "ws-other".into();
                },
            ),
            (
                "a cloud session, another workspace",
                Some("affine-cloud"),
                |state| {
                    cloud(state, "user-1");
                    state.active_workspace_mut().scope.workspace_id = "ws-other".into();
                },
            ),
            ("another workspace after a projection", None, |state| {
                state.active_workspace_mut().scope.workspace_id = "ws-other".into();
            }),
            ("another account after a projection", None, |state| {
                cloud(state, "user-2")
            }),
        ];
        for (case, server, shown) in cases {
            let (mut bridge, mut state) = match server {
                Some(server) => (
                    MobileWorkspaceBridge::new(session(server)),
                    seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12"),
                ),
                None => doc_info_projection(),
            };
            shown(&mut state);
            let before = state.active_workspace().clone();
            assert!(!bridge.sync_into_state(&mut state, 2), "{case}");
            let ws = state.active_workspace();
            assert_eq!(ws.docs_revision(), before.docs_revision(), "{case}");
            assert_eq!(ws.doc_properties, before.doc_properties, "{case}");
            assert_eq!(ws.docs().len(), before.docs().len(), "{case}");
        }
    }

    #[test]
    fn doc_info_projection_resets_name_draft_only_when_the_displayed_name_changes() {
        let (mut bridge, mut state) = doc_info_projection();
        assert!(state.start_doc_property_name(PROPERTY_ID, "Original".into()));
        let mut field = state.active_text_field().unwrap();
        field.replace(Some(0..8), "Local draft");
        field.replace_and_mark(Some(6..11), "draft", None);
        let draft = state.page_session.property_field.clone();

        assert!(
            bridge
                .session_mut()
                .edit_custom_property(PROPERTY_ID, None, Some("hide-when-empty"), false, 2)
                .unwrap()
        );
        assert!(bridge.sync_into_state(&mut state, 2));
        assert_eq!(
            state.active_workspace().doc_properties[0].show,
            "hide-when-empty"
        );
        assert_eq!(state.page_session.property_field, draft);

        assert!(
            bridge
                .session_mut()
                .edit_custom_property(PROPERTY_ID, Some("Remote"), None, false, 3)
                .unwrap()
        );
        assert!(bridge.sync_into_state(&mut state, 3));
        assert_eq!(state.active_workspace().doc_properties[0].name, "Remote");
        let field = state.active_text_field().unwrap();
        assert_eq!(field.text.as_str(), "Remote");
        assert_eq!(field.selected_range(), 6..6);
        assert_eq!(*field.preedit, None);
        assert_eq!(state.take_doc_property_name(), None);
        assert_eq!(
            state.doc_property_definition_open(),
            Some((PROPERTY_ID, false))
        );
    }

    #[test]
    fn doc_info_projection_delete_clears_editor_and_focus_even_if_the_property_returns() {
        for confirming in [false, true] {
            let (mut bridge, mut state) = doc_info_projection();
            if confirming {
                assert!(state.set_doc_property_delete_confirm(true));
                state.focused_a11y_id = Some(DOC_INFO_DEFINITION_CONFIRM.into());
            } else {
                assert!(state.start_doc_property_name(PROPERTY_ID, "Original".into()));
                state
                    .active_text_field()
                    .unwrap()
                    .replace(Some(0..8), "Stale draft");
                state.focused_a11y_id = Some(DOC_INFO_PROPERTY_FIELD.into());
            }
            assert_eq!(
                state.doc_property_definition_open(),
                Some((PROPERTY_ID, confirming))
            );

            assert!(
                bridge
                    .session_mut()
                    .edit_custom_property(PROPERTY_ID, None, None, true, 2)
                    .unwrap()
            );
            assert!(bridge.sync_into_state(&mut state, 2));
            assert!(state.active_workspace().doc_properties.is_empty());
            assert_eq!(state.doc_property_definition_open(), None);
            assert!(state.active_text_field().is_none());
            assert!(state.page_session.property_field_target.is_none());
            assert!(state.page_session.property_field.text.is_empty());
            assert_eq!(state.focused_a11y_id.as_deref(), Some("app.sheet.dialog"));

            put_property(bridge.session().directory().lock_directory().db_mut());
            assert!(bridge.sync_into_state(&mut state, 3));
            assert_eq!(state.active_workspace().doc_properties[0].name, "Original");
            assert_eq!(state.doc_property_definition_open(), None);
            assert!(state.toggle_doc_property_definition(PROPERTY_ID));
            assert_eq!(state.take_doc_property_name(), None);
        }
    }
}
