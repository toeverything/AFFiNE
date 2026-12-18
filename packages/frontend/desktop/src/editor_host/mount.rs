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
use blocksuite_playground_doc::{
    read::PageSnapshot,
    session::{PageDocSession, WorkspaceSession},
    try_random_client_id,
};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundView, room_client::DocState};
use ui::{AppContext as _, Context, Entity};
use ui_tokens::ThemeMode;

use super::{
    DesktopEditorHost, MountedEditor, apply_update_to_playground, blobs::WorkspaceBlobs,
    configure_open_doc_host, directory, settings_sync, shell_state::EditorShellState,
};
use crate::{
    contributions::EditorViewState,
    doc_store::DesktopDocStore,
    playground_theme_for,
    split_view::{DocViewMode, PaneId},
    workbench::DesktopShellView,
};

pub(super) struct EditorInput {
    origin: Option<String>,
    pub(super) theme: playground::PlaygroundTheme,
    bounds: (f32, f32),
    awareness_name: Option<String>,
}

struct ReadonlyPreviewDirectory(directory::DesktopDirectory);

fn load_doc_into_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    store: &DesktopDocStore,
    source_session: &PageDocSession,
    initial_blobs: Option<std::collections::HashMap<String, Arc<Vec<u8>>>>,
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    view.cancel_media_pick();
    let workspace_id = &store.active_workspace().id;
    let initial_title = store
        .get_doc(doc_id)
        .map_or("", |entry| entry.meta.title.as_str());
    let update = source_session.encode_update_v1().unwrap_or_default();
    let host_manages_blobs =
        store.synced_session(workspace_id).is_some() || store.has_readonly_sqlite_backing();
    view.set_host_manages_blobs(host_manages_blobs, cx);
    view.edit_document(cx, |doc_state| {
        if let Ok(client_id) = try_random_client_id()
            && let Ok(mut ws) = WorkspaceSession::new(workspace_id, client_id)
        {
            let _ = ws.initialize_meta();
            let _ = ws.create_page(doc_id, initial_title, 0);
            if let Ok(page) = ws.ensure_page(doc_id)
                && !update.is_empty()
            {
                let _ = page.apply_remote_update_v1(&update);
                if page.inner().client_required()
                    && let Ok(cid) = try_random_client_id()
                {
                    page.inner_mut().set_client(cid);
                }
            }
            doc_state.workspace = ws;
            if store.has_readonly_sqlite_backing() {
                doc_state.blobs = Default::default();
            } else if let Some(blobs) = initial_blobs {
                doc_state.blobs.replace_synced(blobs);
            }
        }
    });
    view.set_active_page_id(doc_id, cx);
    #[cfg(not(target_family = "wasm"))]
    if let Some(backing) = &store.sqlite_backing {
        load_sqlite_media(view, backing, cx);
    }
    view.document()
        .workspace
        .page(doc_id)
        .map_or((0, Vec::new()), |page| {
            (
                page.revision(),
                page.encode_state_vector_v1().unwrap_or_default(),
            )
        })
}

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
    let mut sources: std::collections::BTreeMap<String, bool> = std::collections::BTreeMap::new();
    for node in root.walk() {
        match &node.content {
            BlockContent::Image { source_id, .. } if !source_id.is_empty() => {
                *sources.entry(source_id.clone()).or_insert(false) = true;
            }
            BlockContent::Attachment { source_id, .. } if !source_id.is_empty() => {
                sources.entry(source_id.clone()).or_insert(false);
            }
            _ => {}
        }
    }
    if sources.is_empty() {
        return;
    }
    let generation = view.page_generation();
    let backing = backing.clone();
    cx.spawn(async move |editor, cx| {
        let (found, missing) = cx
            .background_executor()
            .spawn(async move {
                let mut found = std::collections::HashMap::new();
                let mut missing = Vec::new();
                for (key, is_image) in sources {
                    match backing.load_blob(&key).ok().flatten() {
                        Some(bytes) => {
                            found.insert(key, Arc::new(bytes));
                        }
                        None if is_image => {
                            missing.push((key, std::task::Poll::Ready(None)));
                        }
                        None => {}
                    }
                }
                (found, missing)
            })
            .await;
        let _ = editor.update(cx, |view, cx| {
            if view.page_generation() == generation {
                if !found.is_empty() {
                    view.edit_document(cx, |doc| doc.blobs.replace_synced(found));
                }
                if !missing.is_empty() {
                    view.set_embedded_image_blobs(missing, cx);
                }
            }
        });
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
    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.0.has_doc(id)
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
        let entry_session = entry.try_session()?;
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
        let host_manages_blobs =
            store.synced_session(workspace_id).is_some() || store.has_readonly_sqlite_backing();
        let entity = cx.new(|cx| {
            PlaygroundView::with_options(
                PlaygroundOptions {
                    theme: playground_theme_for(effective_theme),
                    mode: pg_mode,
                    hide_chrome: true,
                    page_readonly: readonly,
                    edgeless_readonly: readonly,
                    database_readonly: readonly,
                    host_manages_blobs,
                    ..PlaygroundOptions::default()
                },
                cx,
            )
        });
        let pending_open_cb = pending_open_doc.clone();
        let capture = Rc::new(Cell::new(false));
        let fullscreen = Rc::new(Cell::new(false));
        let fullscreen_callback = fullscreen.clone();
        let fullscreen_observer = fullscreen.clone();
        let pg_theme = playground_theme_for(effective_theme);
        let initial = entity.update(cx, |view, cx| {
            view.set_block_link_origin(origin);
            view.set_edgeless_capture_flag(capture.clone());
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
                view.set_on_presentation_fullscreen_change(move |value| {
                    fullscreen_callback.set(value)
                });
            }
            let import_shell = shell.clone();
            view.set_import_doc_handler(Some(Box::new(move |on_imported, window, app| {
                let shell = import_shell.clone();
                window.defer(app, move |window, app| {
                    let _ = shell.update(app, |shell, cx| {
                        shell.show_doc_import_with_callback(on_imported, window, cx);
                    });
                });
            })));
            view.set_doc_directory(Box::new(directory.clone()));
            crate::workbench::bind_editor_notices(view, pane_id, workspace_id, shell.clone(), cx);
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
                entry_session,
                Some(initial_blobs),
                cx,
            );
            if let Some(blobs) = blobs {
                view.reconcile_host_failed_image_blobs(&blobs.failed, cx);
            }
            view.set_embedded_awareness_active(
                pane_id.is_none() || pane_id == self.focused_pane,
                cx,
            );
            let awareness = bind_awareness(view, doc_id, store, cx);
            let mut shell_state = EditorShellState::default();
            shell_state.sync(view);
            (
                rev,
                state,
                awareness,
                EditorViewState::from(&*view),
                shell_state,
            )
        });
        let (view_rev, view_sv, awareness, view_state, shell_state) = initial;
        let last_mode_obs = last_synced_mode.clone();
        let observed_workspace = workspace_id.clone();
        let was_presenting = Cell::new(false);
        let mut was_fullscreen = false;
        let mut last_frame_selection = std::collections::BTreeSet::new();
        let subscription = cx.observe(&entity, move |this: &mut DesktopShellView, view, cx| {
            if pane_id.is_some() {
                use blocksuite_editor::edgeless::{EdgelessTool, EdgelessToolbarHost};
                let presenting = view.read(cx).edgeless_active_tool() == EdgelessTool::Present;
                if presenting != was_presenting.replace(presenting) && presenting {
                    view.update(cx, |view, cx| view.set_presentation_fullscreen(true, cx));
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
            let fullscreen = fullscreen_observer.get();
            if fullscreen != was_fullscreen {
                was_fullscreen = fullscreen;
                cx.notify();
            }
            if let Some((target_doc, peek)) = pending_open_doc.borrow_mut().take() {
                if observed_workspace == this.state.store.active_workspace().id {
                    this.open_editor_reference(pane_id, &target_doc, None, peek, cx);
                }
            }
            let editor = view.read(cx);
            let view_mode = editor.mode();
            let mounted = match pane_id {
                Some(id) => this.editor_host.pane_editors.get_mut(&id),
                None => this.editor_host.peek_editor.as_mut(),
            };
            if let Some(mounted) = mounted
                && mounted.entity == view
            {
                let shell_changed = mounted.shell_state.sync(editor);
                let view_changed = mounted.view_state.refresh(editor);
                if shell_changed || view_changed {
                    cx.notify();
                }
            }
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
            host_manages_blobs,
            last_synced_store_rev: entry.revision,
            last_synced_store_sv: entry
                .try_session()
                .and_then(|session| session.encode_state_vector_v1().ok())
                .unwrap_or_default(),
            last_seen_view_rev: view_rev,
            last_seen_view_sv: view_sv,
            last_synced_mode,
            last_slots_fingerprint: None,
            last_page_full_width: None,
            embeds_shielded: None,
            embedded_rect: Rc::default(),
            outline_rail: Default::default(),
            view_state,
            shell_state,
            host_input: EditorInput {
                origin: origin.map(str::to_owned),
                theme: pg_theme,
                bounds: (width, height),
                awareness_name: awareness
                    .as_ref()
                    .and_then(|_| store.editor_awareness().map(|(_, _, name)| name.to_owned())),
            },
            capture,
            fullscreen,
            entity,
            awareness,
            _subscription: subscription,
        })
    }

    pub(crate) fn pane_entity_and_state(
        &self,
        pane: PaneId,
    ) -> Option<(Entity<PlaygroundView>, EditorViewState)> {
        let mounted = self.pane_editors.get(&pane)?;
        Some((mounted.entity.clone(), mounted.view_state))
    }

    pub(super) fn flush_before_mount(
        &mut self,
        pane: Option<PaneId>,
        doc_id: &str,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) {
        let mounted = match pane {
            Some(pane) => self.pane_editors.get(&pane),
            None => self.peek_editor.as_ref(),
        };
        if mounted.is_some_and(|mounted| {
            mounted.workspace_id != store.active_workspace().id
                || mounted.doc_id != doc_id
                || store
                    .get_doc(doc_id)
                    .is_some_and(|entry| entry.revision > mounted.last_synced_store_rev)
        }) {
            self.sync_all(store, cx);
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
                let res = load_doc_into_playground(view, doc_id, store, entry_session, None, cx);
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
            sync
        });
        if let Some((view_rev, view_sv)) = synced {
            if switched_doc {
                mounted.doc_id = doc_id.to_string();
                mounted.host_manages_blobs = store.synced_session(&mounted.workspace_id).is_some()
                    || store.has_readonly_sqlite_backing();
                mounted.last_slots_fingerprint = None;
                mounted.last_page_full_width = None;
                mounted.outline_rail = Default::default();
            }
            mounted.last_synced_store_rev = entry.revision;
            mounted.last_synced_store_sv =
                entry_session.encode_state_vector_v1().unwrap_or_default();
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
