use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use affine_client::space_sync::AwarenessWorkspace;
use blocksuite_editor::directory::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId, EditorDocMode,
    EditorDocPreview, EditorDocSummary, WorkspaceDocDirectory,
};
use blocksuite_playground_doc::read::PageSnapshot;
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState};
use ui::{AppContext as _, Context, Entity};
use ui_tokens::ThemeMode;

use super::{
    DesktopEditorHost, MountedEditor, apply_update_to_playground, blobs::WorkspaceBlobs,
    configure_open_doc_host, directory, load_doc_into_playground, settings_sync,
};
use crate::{
    doc_store::DesktopDocStore,
    playground_theme_for,
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

struct ReadonlyPreviewDirectory(directory::DesktopDirectory);

/// Read only the media of the current page from a read-only backup.
#[cfg(not(target_family = "wasm"))]
pub(super) fn load_sqlite_media(
    view: &PlaygroundView,
    backing: &crate::sqlite_loader::SqliteLazyBacking,
    cx: &Context<PlaygroundView>,
) {
    use blocksuite_playground_doc::read::BlockContent;

    let Some(root) = view.page_snapshot().and_then(|page| page.root.as_ref()) else {
        return;
    };
    let sources: std::collections::BTreeSet<_> = root
        .walk()
        .filter_map(|node| match &node.content {
            BlockContent::Image { source_id, .. } | BlockContent::Attachment { source_id, .. }
                if !source_id.is_empty() =>
            {
                Some(source_id.clone())
            }
            _ => None,
        })
        .collect();
    if sources.is_empty() {
        return;
    }
    let generation = view.page_generation();
    let backing = backing.clone();
    cx.spawn(async move |editor, cx| {
        let blobs = cx
            .background_executor()
            .spawn(async move {
                sources
                    .into_iter()
                    .filter_map(|key| {
                        let bytes = backing.load_blob(&key).ok().flatten()?;
                        Some((key, Arc::new(bytes)))
                    })
                    .collect::<std::collections::HashMap<_, _>>()
            })
            .await;
        if !blobs.is_empty() {
            let _ = editor.update(cx, |view, cx| {
                if view.page_generation() == generation {
                    view.edit_document(cx, |doc| doc.blobs.replace_synced(blobs));
                }
            });
        }
    })
    .detach();
}

fn bind_awareness(
    view: &mut PlaygroundView,
    doc_id: &str,
    store: &DesktopDocStore,
    cx: &mut Context<PlaygroundView>,
) -> Option<AwarenessWorkspace> {
    let Some((workspace, wake, name)) = store.editor_awareness() else {
        view.clear_embedded_awareness(cx);
        return None;
    };
    let Ok(editor) = workspace.attach(doc_id, wake) else {
        view.clear_embedded_awareness(cx);
        return None;
    };
    let (client_id, publish, receive) = editor.into_io();
    view.set_embedded_awareness(doc_id, name, client_id, publish, receive, cx);
    Some(workspace.clone())
}

impl WorkspaceDocDirectory for ReadonlyPreviewDirectory {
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

    fn workspace_blob_entries(
        blobs: Option<&WorkspaceBlobs>,
    ) -> std::collections::HashMap<String, Arc<Vec<u8>>> {
        blobs
            .into_iter()
            .flat_map(|blobs| blobs.entries.values())
            .cloned()
            .collect()
    }

    /// Mount a new interactive editor for `doc_id`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mount_editor(
        &mut self,
        pane_id: Option<PaneId>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<MountedEditor> {
        let entry = store.get_doc(doc_id)?;
        let readonly = readonly || store.is_readonly_sqlite() || entry.meta.trashed;
        let directory = directory::resolve_workspace_directory(
            &mut self.directories,
            &mut self.today,
            &mut self.last_store_today,
            store,
        )
        .clone();
        directory.refresh_before_mount(store);
        let workspace_id = &store.active_workspace().id;
        let origin = self.workspace_origins.get(workspace_id).map(String::as_str);
        let blobs = self.workspace_blobs.get(workspace_id);
        let initial_blobs = Self::workspace_blob_entries(blobs);
        let shell = cx.weak_entity();
        let last_synced_mode = Rc::new(Cell::new(pg_mode));
        let pending_open_doc = Rc::new(RefCell::new(None::<(String, bool)>));
        let reference_shift = self.reference_shift.clone();
        let effective_theme = settings_sync::effective_doc_theme(pg_mode, doc_id, theme, store);
        let entity = cx.new(|cx| {
            PlaygroundView::with_options(
                PlaygroundOptions {
                    theme: playground_theme_for(effective_theme),
                    mode: pg_mode,
                    hide_chrome: true,
                    page_readonly: readonly,
                    edgeless_readonly: readonly,
                    database_readonly: readonly,
                    ..PlaygroundOptions::default()
                },
                cx,
            )
        });
        let pending_open_cb = pending_open_doc.clone();
        let fullscreen_changed = Rc::new(Cell::new(false));
        let fullscreen_callback = fullscreen_changed.clone();
        let (view_rev, view_sv, awareness) = entity.update(cx, |view, cx| {
            view.set_block_link_origin(origin);
            view.set_web_desktop_link_mode(cfg!(target_arch = "wasm32"));
            view.set_embedded_bounds(width, height);
            self.host_settings.apply_to_new_view(view, cx);
            #[cfg(not(target_arch = "wasm32"))]
            {
                view.register_platform_file_pickers(cx);
                let editor = cx.weak_entity();
                view.set_on_blob_download(Some(Box::new(move |blob, origin, app| {
                    crate::import_export::save_blob(blob, origin, editor.clone(), app)
                })));
            }
            if let Some(pane_id) = pane_id {
                bind_doc_info(view, pane_id, workspace_id, shell.clone(), cx);
                view.set_on_presentation_fullscreen_change(move |_| fullscreen_callback.set(true));
            }
            view.set_doc_directory(Box::new(directory.clone()));
            let settings_shell = shell.clone();
            view.set_on_doc_canvas_view_change(Some(Box::new(move |doc_canvas_view, app| {
                let shell = settings_shell.clone();
                app.defer(move |app| {
                    let _ = shell.update(app, |shell, cx| {
                        shell.state.editor_settings.doc_canvas_view = doc_canvas_view;
                        crate::workbench::editor_prefs::save_editor_settings_to(
                            shell.state.prefs_path.as_deref(),
                            &shell.state.editor_settings,
                        );
                        shell.editor_host.sync_doc_canvas_view(doc_canvas_view, cx);
                        cx.notify();
                    });
                });
            })));
            configure_open_doc_host(view, pane_id, shell.clone());
            view.set_on_active_doc_changed(Box::new(move |target_doc| {
                *pending_open_cb.borrow_mut() =
                    Some((target_doc.to_string(), reference_shift.get()));
            }));
            view.set_document_block_link_handler(move |target, url, app| {
                let shell = shell.clone();
                let url = url.to_owned();
                app.defer(move |app| {
                    if shell
                        .update(app, |shell, cx| shell.open_document_block_link(target, cx))
                        .ok()
                        != Some(true)
                    {
                        app.open_url(&url);
                    }
                });
            });
            let (rev, state) = load_doc_into_playground(
                view,
                doc_id,
                store,
                &entry.session,
                Some(initial_blobs),
                cx,
            );
            view.set_embedded_awareness_active(
                pane_id.is_none() || pane_id == self.focused_pane,
                cx,
            );
            let awareness = bind_awareness(view, doc_id, store, cx);
            (rev, state, awareness)
        });
        let last_mode_obs = last_synced_mode.clone();
        let observed_workspace = workspace_id.clone();
        let was_presenting = Cell::new(false);
        let mut last_frame_selection = std::collections::BTreeSet::new();
        let subscription = cx.observe(&entity, move |this: &mut DesktopShellView, view, cx| {
            if pane_id.is_some() {
                use blocksuite_editor::edgeless::{EdgelessTool, EdgelessToolbarHost};
                let presenting = view.read(cx).edgeless_active_tool() == EdgelessTool::Present;
                if presenting != was_presenting.replace(presenting) && presenting {
                    view.update(cx, |view, cx| view.set_presentation_fullscreen(true, cx));
                    cx.notify();
                }
            }
            if pane_id.is_some() {
                let selection = view.read(cx).edgeless_selection();
                if &last_frame_selection != selection {
                    last_frame_selection.clone_from(selection);
                    if pane_id == Some(this.state.split.active().id)
                        && this.state.inspector_tab == Some(crate::DocInspectorTab::Frame)
                    {
                        cx.notify();
                    }
                }
            }
            if fullscreen_changed.replace(false) {
                cx.notify();
            }
            if let Some((target_doc, peek)) = pending_open_doc.borrow_mut().take() {
                if observed_workspace == this.state.store.active_workspace().id {
                    this.open_editor_reference(pane_id, &target_doc, None, peek, cx);
                }
            }
            let view_mode = view.read(cx).mode();
            if view_mode != last_mode_obs.get() {
                last_mode_obs.set(view_mode);
                let next_mode = match view_mode {
                    PlaygroundMode::Page => DocViewMode::Page,
                    PlaygroundMode::Edgeless => DocViewMode::Edgeless,
                };
                if let Some(pid) = pane_id {
                    if let Some(pane) = this.state.split.panes.iter_mut().find(|p| p.id == pid)
                        && pane.active_mode() != next_mode
                    {
                        pane.set_mode(next_mode);
                        cx.notify();
                    }
                } else if let Some(peek) = &this.editor_host().peek_editor
                    && peek.entity == view
                    && peek.workspace_id == this.state.store.active_workspace().id
                    && this.state.peek_view.doc_id.as_deref() == Some(peek.doc_id.as_str())
                {
                    this.state.peek_view.mode = Some(next_mode);
                    cx.notify();
                }
            }
            this.sync_editors_from_observer(cx);
        });
        Some(MountedEditor {
            workspace_id: workspace_id.clone(),
            doc_id: doc_id.to_string(),
            blob_cursor: blobs.map_or(0, |blobs| blobs.revision),
            seen_blob_seq: 0,
            resync_all_blobs: false,
            last_synced_store_rev: entry.revision,
            last_synced_store_sv: entry.session.encode_state_vector_v1().unwrap_or_default(),
            last_seen_view_rev: view_rev,
            last_seen_view_sv: view_sv,
            last_synced_mode,
            last_slots_fingerprint: None,
            entity,
            awareness,
            _subscription: subscription,
        })
    }

    /// Update a mounted editor: sync bounds, theme, mode, and read-only state, then load a
    /// switched document or apply the store diff since the last synced revision.
    ///
    /// When the editor already shows `doc_id` at the current store revision, encodes no state
    /// vector and copies no buffer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_mounted(
        mounted: &mut MountedEditor,
        origin: Option<&str>,
        doc_id: &str,
        pg_mode: PlaygroundMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let entry = store.get_doc(doc_id)?;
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
        let base_sv = if !mounted.last_seen_view_sv.is_empty() {
            &mounted.last_seen_view_sv
        } else {
            &mounted.last_synced_store_sv
        };
        mounted.last_synced_mode.set(pg_mode);
        let synced = entity.update(cx, |view, cx| {
            view.set_block_link_origin(origin);
            view.set_theme(pg_theme, cx);
            view.set_mode_immediate(pg_mode, cx);
            view.set_readonly_immediate(readonly, cx);
            view.set_embedded_bounds(width, height);
            let sync = if switched_doc {
                view.clear_wasm_html_embeds();
                Some(load_doc_into_playground(
                    view,
                    doc_id,
                    store,
                    &entry.session,
                    None,
                    cx,
                ))
            } else if stale {
                let update = if base_sv.is_empty() {
                    entry.session.encode_update_v1()
                } else {
                    entry.session.encode_diff_v1(base_sv)
                };
                Some(apply_update_to_playground(
                    view,
                    doc_id,
                    &update.unwrap_or_default(),
                    cx,
                ))
            } else {
                None
            };
            if switched_doc || awareness_changed {
                mounted.awareness = bind_awareness(view, doc_id, store, cx);
            } else if let Some((_, _, name)) = awareness {
                view.set_embedded_awareness_name(name, cx);
            }
            sync
        });
        if let Some((view_rev, view_sv)) = synced {
            if switched_doc {
                mounted.doc_id = doc_id.to_string();
                mounted.last_slots_fingerprint = None;
            }
            mounted.last_synced_store_rev = entry.revision;
            mounted.last_synced_store_sv =
                entry.session.encode_state_vector_v1().unwrap_or_default();
            mounted.last_seen_view_rev = view_rev;
            mounted.last_seen_view_sv = view_sv;
        }
        Some(entity)
    }
}

fn bind_doc_info(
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
                                || shell.has_blocking_modal()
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
