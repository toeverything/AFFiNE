use std::sync::Arc;

use blocksuite_editor::directory::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId, EditorDocMode,
    EditorDocPreview, EditorDocSummary, WorkspaceDocDirectory,
};
use blocksuite_playground_doc::read::PageSnapshot;
use playground::{PlaygroundMode, PlaygroundView, room_client::DocState};
use ui::{Context, Entity};
use ui_tokens::ThemeMode;

use super::{
    DesktopEditorHost, MountedEditor, directory,
    mount::{EditorInput, bind_awareness, load_doc_into_playground},
    settings_sync,
    sync::apply_update_to_playground,
};
use crate::{
    doc_store::DesktopDocStore, playground_theme_for, split_view::PaneId,
    workbench::DesktopShellView,
};

pub(super) struct ReadonlyPreviewDirectory(pub(super) directory::DesktopDirectory);

impl WorkspaceDocDirectory for ReadonlyPreviewDirectory {
    fn resolve_mention_user(
        &self,
        user_id: &str,
    ) -> blocksuite_editor::directory::MentionUserState {
        self.0.resolve_mention_user(user_id)
    }

    fn members_revision(&self) -> u64 {
        self.0.members_revision()
    }

    fn search_members(
        &self,
        query: &str,
    ) -> Vec<blocksuite_editor::directory::EditorMemberSummary> {
        self.0.search_members(query)
    }

    fn member_search_has_more(&self, query: &str) -> bool {
        self.0.member_search_has_more(query)
    }

    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.0.has_doc(id)
    }

    fn doc_presence(&self, id: &EditorDocId) -> blocksuite_editor::directory::DocPresence {
        self.0.doc_presence(id)
    }

    fn query_linked_docs(&self, request: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        self.0.query_linked_docs(request)
    }

    fn rename_doc_title(
        &mut self,
        _id: &EditorDocId,
        _title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }

    fn create_linked_doc(
        &mut self,
        _title: &str,
        _mode: EditorDocMode,
        _intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }

    fn has_create_intent(&self, _intent_id: &str) -> bool {
        false
    }

    fn is_create_intent_linked(&self, _intent_id: &str) -> bool {
        false
    }

    fn mark_create_intent_linked(&mut self, _intent_id: &str) {}

    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.0.doc_preview(id)
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.0.doc_display(id)
    }

    fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
        self.0.doc_snapshot(id)
    }

    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        self.0.snapshot_doc_ids()
    }

    fn ensure_journal_doc(
        &mut self,
        _date: &str,
        _relative: blocksuite_editor::directory::JournalDay,
    ) -> Result<EditorDocSummary, DirectoryError> {
        Err(DirectoryError::Other("Workspace is read-only.".into()))
    }
}

impl DesktopEditorHost {
    pub(crate) fn history_preview_context(
        &self,
        workspace_id: &str,
        store: &DesktopDocStore,
        doc: &mut DocState,
    ) -> impl FnOnce(&mut PlaygroundView, &mut Context<PlaygroundView>) + use<> {
        doc.blobs.replace_synced(Self::workspace_blob_entries(
            self.workspace_blobs.get(workspace_id),
        ));
        let directory = self
            .directories
            .get(workspace_id)
            .cloned()
            .unwrap_or_else(|| directory::DesktopDirectory::new(workspace_id.to_owned()));
        directory.refresh_before_mount(store);
        let settings = settings_sync::HostEditorSettings {
            editor_font: self.host_settings.editor_font.clone(),
            hide_code_line_numbers: self.host_settings.hide_code_line_numbers,
            edgeless_defaults: self.host_settings.edgeless_defaults.clone(),
            edgeless_scroll_zoom: self.host_settings.edgeless_scroll_zoom,
            doc_canvas_view: self.host_settings.doc_canvas_view,
            locale: self.host_settings.locale,
        };
        move |view, cx| {
            view.set_doc_directory(Box::new(ReadonlyPreviewDirectory(directory)));
            settings.apply_to_new_view(view, cx);
        }
    }

    /// Update a mounted editor: sync bounds, theme, mode, and read-only state, then load a
    /// switched document or apply the store diff since the last synced revision.
    ///
    /// When the editor already shows `doc_id` at the current store revision, encodes no state
    /// vector and copies no buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_mounted(
        mounted: &mut MountedEditor,
        deferred_local_updates: &mut Vec<(String, String, Vec<u8>)>,
        origin: Option<&str>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        failed_blobs: Option<&std::collections::BTreeSet<String>>,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let entry = store.get_doc(doc_id)?;
        let entry_session = entry.try_session()?;
        let readonly = readonly || store.is_readonly_sqlite() || entry.meta.trashed;
        let switched_doc = mounted.doc_id != doc_id;
        let awareness = store.editor_awareness();
        let awareness_changed = match (&mounted.awareness, &awareness) {
            (Some(before), Some((after, _, _))) => !before.same_replica(after),
            (None, None) => false,
            _ => true,
        };
        let stale = entry.revision > mounted.last_synced_store_rev;
        let pg_theme = playground_theme_for(theme);
        let entity = mounted.entity.clone();
        let name = awareness.as_ref().map(|(_, _, name)| *name);
        let input = &mounted.host_input;
        let bounds_changed =
            input.bounds != (width, height) || mounted.embedded_rect.get().is_none();
        if !switched_doc
            && !stale
            && !awareness_changed
            && input.awareness_name.as_deref() == name
            && input.origin.as_deref() == origin
            && input.theme == pg_theme
            && mounted.last_synced_mode.get() == pg_mode
            && mounted.view_state.page_readonly == readonly
            && mounted.view_state.edgeless_readonly == readonly
            && !bounds_changed
        {
            return Some(entity);
        }
        mounted.host_input = EditorInput {
            origin: origin.map(str::to_owned),
            theme: pg_theme,
            bounds: (width, height),
            awareness_name: name.map(str::to_owned),
        };
        if bounds_changed {
            mounted.embedded_rect.set(None);
        }
        if switched_doc {
            Self::stash_unapplied_local_edits(deferred_local_updates, mounted, cx);
        }
        let base_sv = if !mounted.last_seen_view_sv.is_empty() {
            &mounted.last_seen_view_sv
        } else {
            &mounted.last_synced_store_sv
        };
        mounted.last_synced_mode.set(pg_mode);
        let synced = entity.update(cx, |view, cx| {
            // Keep same-turn changes visible to the host actions.
            mounted.view_state.refresh(view);
            view.set_block_link_origin(origin);
            view.set_theme(pg_theme, cx);
            view.set_mode_immediate(pg_mode, cx);
            view.set_readonly_immediate(readonly, cx);
            if bounds_changed {
                view.set_embedded_bounds(width, height);
                cx.notify();
            }
            let sync = if switched_doc {
                view.clear_wasm_html_embeds();
                let is_cloud = store.synced_session(&mounted.workspace_id).is_some();
                let initial = if is_cloud {
                    let mut prewarmed = std::collections::HashMap::new();
                    Self::prewarm_doc_initial_blobs(
                        &mounted.workspace_id,
                        entry_session,
                        store,
                        &mut prewarmed,
                    );
                    Some(prewarmed)
                } else {
                    None
                };
                let res = load_doc_into_playground(view, doc_id, store, entry_session, initial, cx);
                #[cfg(not(target_family = "wasm"))]
                mounted
                    .sqlite_media
                    .load(view, store.sqlite_backing.as_ref(), cx);
                if let Some(failed) = failed_blobs {
                    view.reconcile_host_failed_image_blobs(failed, cx);
                }
                Some(res)
            } else if stale {
                let update = if base_sv.is_empty() {
                    entry_session.encode_update_v1()
                } else {
                    entry_session.encode_diff_v1(base_sv)
                };
                let res = apply_update_to_playground(
                    view,
                    doc_id,
                    &entry.meta.title,
                    &update.unwrap_or_default(),
                    cx,
                );
                if let Some(failed) = failed_blobs {
                    view.reconcile_host_failed_image_blobs(failed, cx);
                }
                Some(res)
            } else {
                None
            };
            if switched_doc || awareness_changed {
                mounted.awareness = bind_awareness(view, doc_id, store, cx);
            } else if let Some((_, _, name)) = awareness {
                view.set_embedded_awareness_name(name, cx);
            }
            mounted.view_state.refresh(view);
            mounted.shell_state.sync(view);
            directory::PageFolds::sync(&mut mounted.page_folds, view);
            sync
        });
        if let Some((view_rev, view_sv)) = synced {
            if switched_doc {
                mounted.doc_id = doc_id.to_string();
                mounted.has_unapplied_local_edits = false;
                mounted.host_manages_blobs = store.synced_session(&mounted.workspace_id).is_some()
                    || store.has_readonly_sqlite_backing();
                mounted.last_slots_fingerprint = None;
                mounted.last_page_full_width = None;
                mounted.outline_rail = Default::default();
            }
            mounted.last_synced_store_rev = entry.revision;
            mounted.last_synced_store_sv =
                entry_session.encode_state_vector_v1().unwrap_or_default();
            if switched_doc || !mounted.has_unapplied_local_edits {
                mounted.last_seen_view_rev = view_rev;
                mounted.last_seen_view_sv = view_sv;
            }
        }
        Some(entity)
    }
}

pub(super) fn bind_doc_info(
    view: &mut PlaygroundView,
    pane_id: PaneId,
    workspace: &str,
    shell: ui::WeakEntity<DesktopShellView>,
    cx: &Context<PlaygroundView>,
) {
    let workspace = workspace.to_owned();
    let editor = cx.weak_entity();
    let app = cx.to_async();
    view.set_on_open_doc_info(Box::new(move |target| {
        let (workspace, shell, editor) = (workspace.clone(), shell.clone(), editor.clone());
        let target = target.to_owned();
        app.spawn(async move |cx| {
            cx.update(|app| {
                app.defer(move |app| {
                    let _ = app.with_window(editor.entity_id(), |window, app| {
                        let _ = shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != workspace
                                || editor.upgrade() != shell.editor_host().pane_entity(pane_id)
                                || shell.has_open_shell_overlay()
                            {
                                return;
                            }
                            let Some(index) = shell
                                .state
                                .split
                                .panes
                                .iter()
                                .position(|pane| pane.id == pane_id)
                            else {
                                return;
                            };
                            shell.state.split.focus_pane(index);
                            shell.show_sidebar_doc_dialog(&target, false, window, cx);
                        });
                    });
                })
            });
        })
        .detach();
    }));
}
