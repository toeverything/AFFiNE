//! Live interactive `Entity<PlaygroundView>` host manager for workbench panes and `PeekView`.
//!
//! Mounts real editable `PlaygroundView` entities (Page + Edgeless, slash menu, `@` linked-doc
//! menu, IME input, tables, databases, and spatial authoring) with `hide_chrome: true` and
//! keeps multiple panes viewing the same `doc_id` bidirectionally synchronized via incremental
//! Yjs V1 state-vector diffs (`encode_diff_v1`).

mod blobs;
mod directory;
mod mount;
mod pane_focus;
mod presentation;
mod references;
mod settings_sync;
mod shell_state;
#[cfg(not(target_family = "wasm"))]
mod sqlite_media;

pub(crate) use references::{
    MiddlePress, configure_open_doc_host, reference_modifiers, reference_pointer_listeners,
};

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::try_random_client_id;
use playground::{PlaygroundMode, PlaygroundView};
use ui::{Context, Entity};
use ui_tokens::ThemeMode;

use crate::{
    contributions::EditorViewState,
    doc_store::{DesktopDocStore, DocEditImpact},
    split_view::{DocViewMode, PaneId},
    workbench::{
        DesktopShellView, LocalWorkspaces,
        page_header::{KeyedPageSlot, PageSlotsFingerprint},
    },
};

use self::{
    blobs::WorkspaceBlobs,
    directory::{DesktopDirectory, PageFolds, ProjectionRoot},
};

struct MountedEditor {
    #[cfg(not(target_family = "wasm"))]
    sqlite_media: sqlite_media::SqliteMedia,
    workspace_id: String,
    doc_id: String,
    page_folds: Option<Rc<PageFolds>>,
    blob_cursor: usize,
    seen_blob_seq: u64,
    resync_all_blobs: bool,
    host_manages_blobs: bool,
    last_synced_store_rev: u64,
    last_synced_store_sv: Vec<u8>,
    last_seen_view_rev: u64,
    last_seen_view_sv: Vec<u8>,
    last_synced_mode: Rc<Cell<PlaygroundMode>>,
    last_slots_fingerprint: Option<PageSlotsFingerprint>,
    last_page_full_width: Option<bool>,
    embeds_shielded: Option<bool>,
    embedded_rect: crate::pane_render::EmbeddedRect,
    outline_rail: crate::views_extra::OutlineRailSlot,
    host_input: mount::EditorInput,
    view_state: EditorViewState,
    shell_state: shell_state::EditorShellState,
    capture: Rc<Cell<bool>>,
    fullscreen: Rc<Cell<bool>>,
    entity: Entity<PlaygroundView>,
    awareness: Option<affine_client::space_sync::AwarenessWorkspace>,
    _subscription: ui::Subscription,
}

impl MountedEditor {
    fn projection_root(&self) -> ProjectionRoot<'_> {
        ProjectionRoot {
            doc_id: &self.doc_id,
            folds: self.page_folds.as_ref(),
        }
    }

    fn hide(&mut self, cx: &mut Context<DesktopShellView>) {
        if self.embeds_shielded.take().is_none() && self.awareness.is_none() {
            return;
        }
        self.entity.update(cx, |view, cx| {
            view.dismiss_host_undo_notice(cx);
            view.cancel_media_pick();
            view.invalidate_download_feedback();
            view.clear_wasm_html_embeds();
            if self.awareness.take().is_some() {
                view.clear_embedded_awareness(cx);
            }
        });
    }

    fn shield_embeds(&mut self, shielded: bool, cx: &mut Context<DesktopShellView>) {
        if self.embeds_shielded != Some(shielded) {
            self.embeds_shielded = Some(shielded);
            self.entity
                .update(cx, |view, cx| view.set_host_embeds_shielded(shielded, cx));
        }
    }
}

/// Manages mounted interactive `Entity<PlaygroundView>` instances across split panes and `PeekView`.
#[derive(Default)]
pub struct DesktopEditorHost {
    pub(crate) reference_shift: Rc<Cell<bool>>,
    pub(crate) reference_middle_press: Rc<RefCell<Option<MiddlePress>>>,
    pub(crate) workspace_origins: HashMap<String, String>,
    pane_editors: HashMap<PaneId, MountedEditor>,
    workspace_blobs: HashMap<String, WorkspaceBlobs>,
    local_workspaces: Weak<LocalWorkspaces>,
    directories: HashMap<String, DesktopDirectory>,
    peek_editor: Option<MountedEditor>,
    rendered_panes_this_frame: Vec<PaneId>,
    focused_pane: Option<PaneId>,
    peek_rendered_this_frame: bool,
    syncing: bool,
    host_settings: settings_sync::HostEditorSettings,
    stage: Option<presentation::Stage>,
    pub(super) today: Option<affine_client::domain::CivilDate>,
    last_state_today_text: String,
    last_state_today: Option<affine_client::domain::CivilDate>,
    last_store_today: Option<affine_client::domain::CivilDate>,
}

#[derive(Default)]
pub(crate) struct DocumentSync {
    pub(crate) changed: bool,
    pub(crate) shell_changed: bool,
    pub(crate) excerpt_changed: bool,
}

fn to_pg_mode(mode: DocViewMode) -> PlaygroundMode {
    match mode {
        DocViewMode::Page => PlaygroundMode::Page,
        DocViewMode::Edgeless => PlaygroundMode::Edgeless,
    }
}

fn playground_page_title_differs(view: &PlaygroundView, doc_id: &str, title: &str) -> bool {
    view.document()
        .workspace
        .list_pages_shared()
        .ok()
        .is_some_and(|pages| {
            pages
                .iter()
                .find(|p| p.id == doc_id)
                .is_some_and(|p| p.title != title)
        })
}

fn apply_update_to_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    title: &str,
    update: &[u8],
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    let has_update = !update.is_empty() && update != [0, 0];
    let title_changed = playground_page_title_differs(view, doc_id, title);
    if !has_update && !title_changed {
        return view
            .document()
            .workspace
            .page(doc_id)
            .map_or((0, Vec::new()), |page| {
                (
                    page.revision(),
                    page.encode_state_vector_v1().unwrap_or_default(),
                )
            });
    }
    view.edit_document(cx, |doc_state| {
        if has_update && let Ok(page) = doc_state.workspace.ensure_page(doc_id) {
            let _ = page.apply_remote_update_v1(update);
            if page.inner().client_required()
                && let Ok(cid) = try_random_client_id()
            {
                page.inner_mut().set_client(cid);
            }
        }
        if title_changed {
            let _ = doc_state.workspace.set_page_title(doc_id, title);
        }
    });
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

impl DesktopEditorHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronize any local edits made in any mounted `Entity<PlaygroundView>` back into
    /// `DesktopDocStore` and broadcast incremental diffs (`encode_diff_v1`) to all other mounted
    /// views sharing the same `doc_id`.
    ///
    /// Returns `true` if any document update was applied or fanned out. Guarded against
    /// re-entrant observer notifications.
    pub fn sync_all(
        &mut self,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        let media_changed = self.sync_blobs(store, true, cx);
        self.sync_documents(store, true, cx).changed | media_changed
    }

    pub(crate) fn sync_documents(
        &mut self,
        store: &mut DesktopDocStore,
        collect_editor_changes: bool,
        cx: &mut Context<DesktopShellView>,
    ) -> DocumentSync {
        if self.syncing {
            return DocumentSync::default();
        }
        self.syncing = true;

        let directory = directory::resolve_workspace_directory(
            &mut self.directories,
            &mut self.today,
            &mut self.last_store_today,
            store,
        );
        let created = directory.commit_creates(store);
        let mut result = DocumentSync {
            changed: created,
            shell_changed: created,
            excerpt_changed: false,
        };
        if directory.has_pending_creates() {
            self.syncing = false;
            return result;
        }
        let workspace_id = &store.active_workspace().id;

        // 1. Collect incremental view-originated edits (`O(delta)` via `encode_diff_v1`).
        // Track the originating slot (`Some(pane_id)` for panes, `None` for peek) so step 3
        // can skip echoing a sole writer's own edit (including DeleteSets that `encode_diff_v1`
        // re-emits) back into itself.
        let mut dirty_updates: Vec<(Option<PaneId>, String, Vec<u8>, u64)> = Vec::new();
        for (slot, mounted) in self
            .pane_editors
            .iter_mut()
            .map(|(&pane_id, mounted)| (Some(pane_id), mounted))
            .chain(self.peek_editor.iter_mut().map(|mounted| (None, mounted)))
        {
            if !(collect_editor_changes || created) || &mounted.workspace_id != workspace_id {
                continue;
            }
            let doc = mounted.entity.read(cx).document();
            let prev_sv = &mounted.last_seen_view_sv;
            let (view_rev, next_sv, maybe_update) = doc.workspace.page(&mounted.doc_id).map_or(
                (mounted.last_seen_view_rev, None, None),
                |page| {
                    let rev = page.revision();
                    if rev > mounted.last_seen_view_rev {
                        let diff = if prev_sv.is_empty() {
                            page.encode_update_v1().ok()
                        } else {
                            page.encode_diff_v1(prev_sv).ok()
                        };
                        let sv = page.encode_state_vector_v1().ok();
                        (rev, sv, diff)
                    } else {
                        (rev, None, None)
                    }
                },
            );
            if let Some(bytes) = maybe_update {
                mounted.last_seen_view_rev = view_rev;
                if let Some(sv) = next_sv {
                    mounted.last_seen_view_sv = sv;
                }
                if !bytes.is_empty() && bytes.as_slice() != [0, 0] {
                    dirty_updates.push((
                        slot,
                        mounted.doc_id.clone(),
                        bytes,
                        mounted.last_synced_store_rev,
                    ));
                }
            }
        }

        // 2. Apply view-originated incremental edits into `DesktopDocStore`.
        // Keep each touched doc's pre-apply revision, post-apply revision, and sole writer
        // (`None` once more than one mounted editor writes to the same doc).
        let mut applied_sources: HashMap<String, (u64, u64, Option<Option<PaneId>>)> =
            HashMap::new();
        let single_writer = dirty_updates.len() == 1;
        let meta_revision = store.derived.meta_rev;
        for (slot, doc_id, bytes, synced_rev) in dirty_updates {
            let pre_rev = store.get_doc(&doc_id).map_or(0, |entry| entry.revision);
            let impact = if single_writer && synced_rev == pre_rev {
                store.apply_mounted_doc_update(&doc_id, &bytes, &|instance, revision| {
                    directory.release_text_snapshot(&doc_id, instance, revision);
                })
            } else {
                store
                    .apply_remote_doc_update(&doc_id, &bytes)
                    .then_some(DocEditImpact::Shell)
            };
            if let Some(impact) = impact {
                result.changed = true;
                result.shell_changed |= impact == DocEditImpact::Shell;
                result.excerpt_changed |= impact == DocEditImpact::Excerpt;
                let post_rev = store.get_doc(&doc_id).map_or(0, |entry| entry.revision);
                applied_sources
                    .entry(doc_id)
                    .and_modify(|(_, recorded_post, sole)| {
                        *recorded_post = post_rev;
                        if *sole != Some(slot) {
                            *sole = None;
                        }
                    })
                    .or_insert((pre_rev, post_rev, Some(slot)));
            }
        }

        let active = directory.workspace_id.as_str();
        let shown = self
            .pane_editors
            .values()
            .chain(self.peek_editor.iter())
            .filter(|mounted| mounted.workspace_id == active)
            .map(MountedEditor::projection_root);
        let loaded = directory.load_shown_docs(store, shown, cx);
        result.changed |= loaded;
        result.shell_changed |= loaded || store.derived.meta_rev != meta_revision;
        let (content_changed, display_changed) = directory.refresh_changes(store);

        // 3. Fan out the store changes to the mounted editors.
        let workspace_id = &store.active_workspace().id;
        for (slot, mounted) in self
            .pane_editors
            .iter_mut()
            .map(|(&pane_id, mounted)| (Some(pane_id), mounted))
            .chain(self.peek_editor.iter_mut().map(|mounted| (None, mounted)))
            .filter(|(_, mounted)| &mounted.workspace_id == workspace_id)
        {
            let preview_changed = directory.shows_any_with_display(
                store,
                &mounted.doc_id,
                &content_changed,
                &display_changed,
            );
            if preview_changed {
                // A card or link of this document shows content or metadata that changed in another document.
                mounted.entity.update(cx, |view, cx| {
                    view.edit_document(cx, |_| ());
                    #[cfg(not(target_family = "wasm"))]
                    mounted
                        .sqlite_media
                        .load(view, store.sqlite_backing.as_ref(), cx);
                });
            }
            #[cfg(not(target_family = "wasm"))]
            if !preview_changed {
                mounted.sqlite_media.sync(
                    &mounted.entity,
                    store.sqlite_backing.as_ref(),
                    collect_editor_changes,
                    cx,
                );
            }
            let Some(entry) = store
                .get_doc(&mounted.doc_id)
                .filter(|entry| entry.revision > mounted.last_synced_store_rev)
            else {
                continue;
            };
            // Skip echoing a sole writer's own edit back into itself so incremental text edits
            // keep `dirty_text` and run `relayout_in_place`.
            let sole_self_edit =
                applied_sources
                    .get(&mounted.doc_id)
                    .is_some_and(|&(pre_rev, post_rev, sole)| {
                        sole == Some(slot)
                            && pre_rev <= mounted.last_synced_store_rev
                            && entry.revision == post_rev
                    });
            let Some(entry_session) = entry.try_session() else {
                continue;
            };
            if sole_self_edit {
                mounted.last_synced_store_rev = entry.revision;
                mounted.last_synced_store_sv =
                    entry_session.encode_state_vector_v1().unwrap_or_default();
                if let Some(blobs) = self.workspace_blobs.get(workspace_id)
                    && !blobs.failed.is_empty()
                {
                    mounted.entity.update(cx, |view, cx| {
                        view.reconcile_host_failed_image_blobs(&blobs.failed, cx);
                    });
                }
                continue;
            }
            let base_sv = if !mounted.last_seen_view_sv.is_empty() {
                &mounted.last_seen_view_sv
            } else {
                &mounted.last_synced_store_sv
            };
            let update = if base_sv.is_empty() {
                entry_session.encode_update_v1().ok()
            } else {
                entry_session.encode_diff_v1(base_sv).ok()
            };
            if let Some(update) = update {
                let has_update = !update.is_empty() && update.as_slice() != [0, 0];
                let title_changed = playground_page_title_differs(
                    mounted.entity.read(cx),
                    &mounted.doc_id,
                    &entry.meta.title,
                );
                if has_update || title_changed {
                    let failed = self.workspace_blobs.get(workspace_id).map(|b| &b.failed);
                    let (new_view_rev, new_view_sv) = mounted.entity.update(cx, |view, cx| {
                        let res = apply_update_to_playground(
                            view,
                            &mounted.doc_id,
                            &entry.meta.title,
                            &update,
                            cx,
                        );
                        if let Some(failed) = failed {
                            view.reconcile_host_failed_image_blobs(failed, cx);
                        }
                        res
                    });
                    // Loading linked documents can bring in an update after collection.
                    // Keep the last collected version until the observer reads the merged view.
                    if collect_editor_changes || created {
                        mounted.last_seen_view_rev = new_view_rev;
                        mounted.last_seen_view_sv = new_view_sv;
                    }
                    result.changed = true;
                    result.shell_changed |= !applied_sources.contains_key(&mounted.doc_id);
                }
                mounted.last_synced_store_rev = entry.revision;
                mounted.last_synced_store_sv =
                    entry_session.encode_state_vector_v1().unwrap_or_default();
            }
        }

        self.syncing = false;
        result
    }

    /// Load the known targets before the editor mounts.
    fn load_shown_docs(
        &mut self,
        store: &mut DesktopDocStore,
        doc_id: &str,
        cx: &Context<DesktopShellView>,
    ) {
        let directory = directory::resolve_workspace_directory(
            &mut self.directories,
            &mut self.today,
            &mut self.last_store_today,
            store,
        );
        let shown = self
            .pane_editors
            .values()
            .chain(self.peek_editor.iter())
            .filter(|mounted| mounted.workspace_id == directory.workspace_id)
            .map(MountedEditor::projection_root);
        let opening = (!shown.clone().any(|root| root.doc_id == doc_id))
            .then(|| ProjectionRoot::stored(doc_id));
        directory.load_shown_docs(store, shown.chain(opening), cx);
        directory.refresh_before_mount(store);
    }

    /// Ensure an interactive `Entity<PlaygroundView>` is mounted for `pane_id` showing `doc_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_pane_editor(
        &mut self,
        pane_id: PaneId,
        doc_id: &str,
        mode: DocViewMode,
        theme: ThemeMode,
        readonly: bool,
        _origin_x: f32,
        _origin_y: f32,
        pane_width: f32,
        pane_height: f32,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        if store.ensure_doc_hydrated(doc_id).is_err() {
            return None;
        }
        self.load_shown_docs(store, doc_id, cx);
        self.flush_before_mount(Some(pane_id), doc_id, store, cx);
        let origin = self
            .workspace_origins
            .get(&store.active_workspace().id)
            .map(String::as_str);
        let pg_mode = to_pg_mode(mode);
        let effective_theme = settings_sync::effective_doc_theme(pg_mode, doc_id, theme, store);
        let failed_blobs = self
            .workspace_blobs
            .get(&store.active_workspace().id)
            .map(|b| &b.failed);
        if let Some(mounted) = self.pane_editors.get_mut(&pane_id)
            && mounted.workspace_id == store.active_workspace().id
        {
            let entity = Self::update_mounted(
                mounted,
                origin,
                doc_id,
                pg_mode,
                effective_theme,
                readonly,
                pane_width,
                pane_height,
                store,
                failed_blobs,
                cx,
            );
            if entity.is_some() {
                self.rendered_panes_this_frame.push(pane_id);
            }
            return entity;
        }
        if let Some(previous) = self.pane_editors.remove(&pane_id) {
            previous.entity.read(cx).clear_wasm_html_embeds();
        }
        let mounted = self.mount_editor(
            Some(pane_id),
            doc_id,
            pg_mode,
            theme,
            readonly,
            pane_width,
            pane_height,
            store,
            cx,
        )?;
        let entity = mounted.entity.clone();
        self.pane_editors.insert(pane_id, mounted);
        self.rendered_panes_this_frame.push(pane_id);
        Some(entity)
    }

    /// Ensure an interactive `Entity<PlaygroundView>` is mounted for the centered `PeekView`.
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_peek_editor(
        &mut self,
        doc_id: &str,
        mode: DocViewMode,
        theme: ThemeMode,
        readonly: bool,
        width: f32,
        height: f32,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        if store.ensure_doc_hydrated(doc_id).is_err() {
            return None;
        }
        self.load_shown_docs(store, doc_id, cx);
        self.flush_before_mount(None, doc_id, store, cx);
        let origin = self
            .workspace_origins
            .get(&store.active_workspace().id)
            .map(String::as_str);
        let pg_mode = to_pg_mode(mode);
        let effective_theme = settings_sync::effective_doc_theme(pg_mode, doc_id, theme, store);
        let failed_blobs = self
            .workspace_blobs
            .get(&store.active_workspace().id)
            .map(|b| &b.failed);
        if let Some(mounted) = self.peek_editor.as_mut()
            && mounted.workspace_id == store.active_workspace().id
        {
            let entity = Self::update_mounted(
                mounted,
                origin,
                doc_id,
                pg_mode,
                effective_theme,
                readonly,
                width,
                height,
                store,
                failed_blobs,
                cx,
            );
            if entity.is_some() {
                self.peek_rendered_this_frame = true;
            }
            return entity;
        }
        if let Some(previous) = self.peek_editor.take() {
            previous.entity.read(cx).clear_wasm_html_embeds();
        }
        let mounted = self.mount_editor(
            None, doc_id, pg_mode, theme, readonly, width, height, store, cx,
        )?;
        let entity = mounted.entity.clone();
        self.peek_editor = Some(mounted);
        self.peek_rendered_this_frame = true;
        Some(entity)
    }

    /// Reset per-frame render tracking before building workbench panes and modals.
    pub(crate) fn begin_html_embed_frame(&mut self) {
        self.rendered_panes_this_frame.clear();
        self.peek_rendered_this_frame = false;
    }

    /// Clear HTML embeds for unrendered panes / closed `PeekView` and shield rendered panes
    /// whenever a top-level workbench modal covers the canvas.
    pub(crate) fn sync_html_embeds(
        &mut self,
        panes_shielded: bool,
        cx: &mut Context<DesktopShellView>,
    ) {
        for (pane_id, mounted) in &mut self.pane_editors {
            if self.rendered_panes_this_frame.contains(pane_id) {
                mounted.shield_embeds(panes_shielded, cx);
            } else {
                mounted.hide(cx);
            }
        }
        if let Some(mounted) = &mut self.peek_editor {
            if self.peek_rendered_this_frame {
                mounted.shield_embeds(false, cx);
            } else {
                mounted.hide(cx);
            }
        }
    }

    /// Drop any mounted pane editors for panes that have been closed.
    pub fn retain_panes(&mut self, active_ids: &[PaneId], cx: &Context<DesktopShellView>) {
        self.pane_editors.retain(|id, mounted| {
            let keep = active_ids.contains(id);
            if !keep {
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
            keep
        });
    }

    pub(crate) fn edgeless_capture_stage(&self) -> Option<Entity<PlaygroundView>> {
        self.peek_editor
            .iter()
            .chain(self.pane_editors.values())
            .find(|mounted| mounted.capture.get())
            .map(|mounted| mounted.entity.clone())
    }

    /// Sync host page slots and page width onto a mounted editor, notifying the
    /// cached `PlaygroundView` only when a slot fingerprint or page width actually changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_page_slots(
        &mut self,
        pane_id: Option<PaneId>,
        doc_id: &str,
        above_title: Option<KeyedPageSlot>,
        title: Option<KeyedPageSlot>,
        below_title: Option<KeyedPageSlot>,
        page_footer: Option<KeyedPageSlot>,
        effective_full_width: bool,
        window: &mut ui::Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        let mounted = match pane_id {
            Some(id) => self.pane_editors.get_mut(&id),
            None => self.peek_editor.as_mut(),
        };
        let Some(mounted) = mounted else {
            return;
        };
        let fingerprint = PageSlotsFingerprint {
            above_title: above_title.as_ref().map(|slot| slot.key),
            title: title.as_ref().map(|slot| slot.key),
            below_title: below_title.as_ref().map(|slot| slot.key),
            page_footer: page_footer.as_ref().map(|slot| slot.key),
        };
        let slots_changed = mounted.last_slots_fingerprint != Some(fingerprint);
        let width_changed = mounted.last_page_full_width != Some(effective_full_width);
        if !slots_changed && !width_changed {
            return;
        }
        mounted.last_slots_fingerprint = Some(fingerprint);
        mounted.last_page_full_width = Some(effective_full_width);
        mounted.entity.update(cx, |editor, cx| {
            if slots_changed {
                editor.set_page_slots(
                    above_title.map(|slot| slot.slot),
                    below_title.map(|slot| slot.slot),
                );
                editor.set_page_title_slot(title.map(|slot| slot.slot), window, cx);
                editor.set_page_footer_slot(page_footer.map(|slot| slot.slot));
            }
            if width_changed {
                editor.set_page_full_width(doc_id, effective_full_width);
            }
            cx.notify();
        });
    }

    pub(crate) fn embedded_rect_probe(&self, pane_id: Option<PaneId>) -> Option<ui::AnyElement> {
        let mounted = match pane_id {
            Some(id) => self.pane_editors.get(&id),
            None => self.peek_editor.as_ref(),
        }?;
        Some(crate::pane_render::embedded_rect_probe(
            mounted.entity.clone(),
            Some(mounted.embedded_rect.clone()),
        ))
    }

    pub(crate) fn pane_page_writable(&self, pane: PaneId, doc: &str) -> bool {
        self.pane_editors.get(&pane).is_some_and(|mounted| {
            mounted.doc_id == doc
                && mounted.view_state.mode == PlaygroundMode::Page
                && !mounted.view_state.page_readonly
        })
    }

    /// Return the mounted `Entity<PlaygroundView>` for `pane_id`, if any.
    pub fn pane_entity(&self, pane_id: PaneId) -> Option<Entity<PlaygroundView>> {
        self.pane_editors.get(&pane_id).map(|m| m.entity.clone())
    }

    pub(crate) fn toggle_pane_presentation(
        &self,
        pane_id: PaneId,
        doc_id: &str,
        window: &mut ui::Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if let Some(mounted) = self.pane_editors.get(&pane_id)
            && mounted.doc_id == doc_id
        {
            mounted
                .entity
                .update(cx, |view, cx| view.toggle_presentation(window, cx));
        }
    }

    pub(crate) fn outline_rail(
        &mut self,
        pane: PaneId,
    ) -> Option<&mut crate::views_extra::OutlineRailSlot> {
        Some(&mut self.pane_editors.get_mut(&pane)?.outline_rail)
    }

    /// Heading at the reading position of the Page editor of `pane_id` while it shows
    /// `doc_id`. `None` means the document title, above the first heading.
    pub(crate) fn active_outline_heading<'a>(
        &self,
        pane_id: PaneId,
        doc_id: &str,
        cx: &'a ui::App,
    ) -> Option<&'a str> {
        let mounted = self.pane_editors.get(&pane_id)?;
        if mounted.doc_id != doc_id {
            return None;
        }
        let view = mounted.entity.read(cx);
        let id = view.active_outline_heading()?;
        view.shared_page_snapshot()
            .is_some_and(|snap| snap.block(id).is_some())
            .then_some(id)
    }

    /// Return the mounted `Entity<PlaygroundView>` for `PeekView`, if any.
    pub fn peek_entity(&self) -> Option<Entity<PlaygroundView>> {
        self.peek_editor.as_ref().map(|m| m.entity.clone())
    }
}

#[cfg(test)]
mod desktop_ui_tests;
#[cfg(test)]
mod record_peek_tests;
#[cfg(test)]
mod reference_open_tests;
#[cfg(test)]
mod workspace_data;

#[cfg(test)]
pub(crate) mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{
        Application, Bounds, HeadlessPlatform, MouseButton, MouseDownEvent, MouseUpEvent,
        PlatformInput, WindowBounds, WindowHandle, WindowOptions, point, prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopShellView, register_desktop_fonts};

    pub(crate) fn open_test_shell(
        state: DesktopAppState,
        width: u32,
        height: u32,
    ) -> (
        Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let state_cell = RefCell::new(Some(state));
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let _ = register_desktop_fonts(cx);
            let initial = state_cell.borrow_mut().take().unwrap();
            let wh = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(wh);
        });
        let wh = handle_cell.borrow_mut().take().unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        (platform, app, wh, hw)
    }

    #[test]
    fn blob_sync_skips_the_source_reaches_a_peer_and_resets_removed_workspace_cursors() {
        use super::{DesktopEditorHost, PlaygroundMode};
        use std::sync::Arc;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let (_, app, wh, _) = open_test_shell(state, 1280, 680);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let store = &mut shell.state_mut().store;
                let workspace_id = store.active_workspace().id.clone();
                let mut host = DesktopEditorHost::new();
                let mut mount = |host: &mut DesktopEditorHost| {
                    host.mount_editor(
                        None,
                        "doc-arch",
                        PlaygroundMode::Page,
                        ThemeMode::Light,
                        false,
                        640.0,
                        680.0,
                        store,
                        cx,
                    )
                    .unwrap()
                };
                let source = mount(&mut host);
                let peer = mount(&mut host);
                let source_view = source.entity.clone();
                let peer_view = peer.entity.clone();
                host.pane_editors.insert(0, source);

                let bytes = Arc::new(vec![1, 2, 3]);
                source_view.update(cx, |view, cx| {
                    view.edit_document(cx, |doc| {
                        doc.blobs.insert("upload".into(), bytes.clone());
                    });
                });
                assert!(!host.sync_all(store, cx));
                assert_eq!(host.pane_editors[&0].blob_cursor, 1);
                assert_eq!(host.workspace_blobs[&workspace_id].entries.len(), 1);

                host.peek_editor = Some(peer);
                assert!(host.sync_all(store, cx));
                assert!(Arc::ptr_eq(
                    &peer_view.read(cx).document().blobs["upload"],
                    &bytes,
                ));
                assert!(!host.sync_all(store, cx));

                let removed = "removed-workspace";
                let cache = host.workspace_blobs.remove(&workspace_id).unwrap();
                host.workspace_blobs.insert(removed.into(), cache);
                host.pane_editors.get_mut(&0).unwrap().workspace_id = removed.into();
                host.peek_editor = None;
                assert!(!host.sync_all(store, cx));
                assert!(!host.workspace_blobs.contains_key(removed));
                assert_eq!(host.pane_editors[&0].blob_cursor, 0);

                let mut restored = store.active_workspace().clone();
                restored.id = removed.into();
                store.workspaces.push(restored);
                assert!(!host.sync_all(store, cx));
                assert_eq!(host.pane_editors[&0].blob_cursor, 1);
                assert_eq!(host.workspace_blobs[removed].entries.len(), 1);
            })
            .unwrap();
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mounted_typing_survives_sidebar_switch_and_reaches_transport_on_tick() {
        use affine_client::{HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore};
        use affine_store::{DocRoute, WorkspaceResource};
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }
        use blocksuite_playground_doc::{read::BlockContent, session::PageDocSession};
        use memory_peer::MemoryDocumentPeer;
        use playground::overlays::{ActiveSelection, OverlayEvent};
        use std::sync::{Arc, Mutex};
        const URL: &str = "https://example.com";
        const DOC: &str = "doc-arch";
        const SPACE: &str = "ws-affine-desktop";
        const BODY: &str = "Typed in the mounted editor. ";
        for tick in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("desktop-mounted-{}-{tick}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let store = Arc::new(
                SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                    .await
                    .unwrap(),
            );
            let mut session = store
                .load_workspace_session(
                    "test",
                    41,
                    HostKind::Native,
                    "local",
                    "https://example.com",
                    1000,
                )
                .await
                .unwrap();
            let remote = MemoryDocumentPeer::default();
            session
                .bind_document_peer(Box::new(remote.clone()))
                .unwrap();
            let session = Arc::new(Mutex::new(session));
            let bridge = Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, "test")));
            let host = SqliteSyncHost::new(
                store.clone(),
                bridge.clone(),
                URL.into(),
                tokio::runtime::Handle::current(),
            );
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
            let (platform, app, window, hw) = open_test_shell(state, 1280, 800);
            hw.request_frame();
            platform.run_until_parked();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let mut tx = Some(tx);
            let switch = app.update(|cx| {
                window
                    .update(cx, |shell, w, cx| {
                        shell
                            .connect_workspace(
                                session.clone(),
                                host,
                                1000,
                                move |res| {
                                    if let Some(tx) = tx.take() {
                                        tx.send(res).unwrap();
                                    }
                                },
                                cx,
                            )
                            .unwrap();
                        let pane = shell.state.split.panes[0].id;
                        shell
                            .editor_host()
                            .pane_entity(pane)
                            .unwrap()
                            .update(cx, |pg, cx| {
                                pg.dispatch_overlay(
                                    OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                                        "p-1", 0,
                                    ))),
                                    w,
                                    cx,
                                );
                                ui::EntityInputHandler::replace_text_in_range(
                                    pg, None, BODY, w, cx,
                                );
                            });
                        let rect =
                            w.frame_snapshot().elements["desktop.sidebar.workspace_switcher"]
                                .bounds;
                        point(
                            px(rect.x + rect.width / 2.0),
                            px(rect.y + rect.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            platform.run_until_parked();
            let read_body = |page: &PageDocSession| {
                let snap = page.read_page_snapshot().unwrap();
                let BlockContent::Paragraph { text, .. } = &snap.block("p-1").unwrap().content
                else {
                    panic!("expected paragraph")
                };
                text.plain.clone()
            };
            if tick {
                session
                    .lock()
                    .unwrap()
                    .on_ws_open(&mut *bridge.lock().unwrap(), URL, 1000)
                    .unwrap();
                platform.advance_clock(SqliteSyncHost::INTERVAL);
                platform.run_until_parked();
                platform.scheduler().allow_parking();
                let mut completed = std::pin::pin!(async {
                    rx.await.unwrap().unwrap();
                });
                assert!(ui::Scheduler::block(
                    platform.scheduler().as_ref(),
                    None,
                    completed.as_mut(),
                    None
                ));
                let mut peer = PageDocSession::new(DOC, 42).unwrap();
                for push in remote.take_pushes() {
                    if matches!(&push.address.route, DocRoute::Workspace { resource: WorkspaceResource::Page(id), .. } if id == DOC)
                    {
                        peer.apply_remote_update_v1(&push.update_v1).unwrap();
                    }
                }
                assert!(read_body(&peer).starts_with(BODY));
            }
            hw.simulate_click(switch);
            hw.request_frame();
            platform.run_until_parked();
            let local_workspace = app.update(|cx| {
                window
                    .update(cx, |shell, w, _| {
                        assert_eq!(shell.state.store.active_workspace().id, SPACE);
                        assert!(shell.state.sidebar.workspace_menu_open);
                        let rect =
                            w.frame_snapshot().elements["desktop.sidebar.workspace.ws-local-scratch"]
                                .bounds;
                        point(
                            px(rect.x + rect.width / 2.0),
                            px(rect.y + rect.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            hw.simulate_click(local_workspace);
            hw.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |shell, _, _| {
                        assert_eq!(shell.state.store.active_workspace().id, "ws-local-scratch")
                    })
                    .unwrap()
            });
            store.close().await;
            let reopened = SqliteWorkspaceStore::open(&dir, "workspace", "local", SPACE)
                .await
                .unwrap();
            let page = reopened.load_doc_session(DOC, 43).await.unwrap().unwrap();
            assert!(read_body(&page).starts_with(BODY));
            reopened.close().await;
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn memory_workspace_replacement_reaches_mounted_peer_and_new_peek() {
        use crate::split_view::DocViewMode;
        use std::sync::Arc;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let (_, app, wh, _) = open_test_shell(state, 1280, 680);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let store = &mut shell.state_mut().store;
                let mut host = super::DesktopEditorHost::new();
                let mut pane = |host: &mut super::DesktopEditorHost, id| {
                    host.ensure_pane_editor(
                        id,
                        "doc-arch",
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        0.0,
                        0.0,
                        640.0,
                        680.0,
                        store,
                        cx,
                    )
                    .unwrap()
                };
                let source = pane(&mut host, 0);
                let peer = pane(&mut host, 1);
                for byte in [1, 2] {
                    let bytes = Arc::new(vec![byte]);
                    source.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            doc.blobs.insert("upload".into(), bytes.clone());
                        });
                    });
                    assert!(host.sync_all(store, cx));
                    assert!(Arc::ptr_eq(
                        &peer.read(cx).document().blobs["upload"],
                        &bytes
                    ));
                    assert!(!host.sync_all(store, cx));
                }
                let peek = host
                    .ensure_peek_editor(
                        "doc-arch",
                        DocViewMode::Page,
                        ThemeMode::Light,
                        false,
                        640.0,
                        680.0,
                        store,
                        cx,
                    )
                    .unwrap();
                assert_eq!(peek.read(cx).document().blobs["upload"].as_slice(), [2]);
                let cache = &host.workspace_blobs[&store.active_workspace().id];
                assert_eq!(cache.entries.len(), 1);
            })
            .unwrap();
        });
    }

    #[test]
    fn clicking_peek_body_moves_keyboard_input_to_the_peek_editor() {
        use blocksuite_playground_doc::read::BlockContent;
        use ui::PlatformWindow as _;
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_peek_view("doc-sync");
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        hw.request_frame();
        platform.run_until_parked();
        let text_of = |shell: &DesktopShellView, doc: &str| -> Vec<String> {
            let snap = &shell.state().store.get_doc(doc).unwrap().snapshot();
            snap.root
                .as_ref()
                .unwrap()
                .walk()
                .filter_map(|n| match &n.content {
                    BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                    _ => None,
                })
                .collect()
        };
        let (click, arch_before, sync_before) = app
            .update(|cx| {
                wh.update(cx, |shell, window, cx| {
                    let pg = shell.editor_host().peek_entity().unwrap();
                    let pg = pg.read(cx);
                    let layout = pg.flow_layout().expect("peek flow layout");
                    let block = layout.block("p-sync").expect("peek text block");
                    let (origin, canvas) = pg.canvas_rect(window);
                    let geom = playground::block_flow::page_geometry(f32::from(canvas.width));
                    let x = f32::from(origin.x) + geom.column_x + block.x + 12.0;
                    let y = f32::from(origin.y) + block.y - pg.scroll_offset()
                        + block.body.height * 0.5;
                    (
                        point(px(x), px(y)),
                        text_of(shell, "doc-arch"),
                        text_of(shell, "doc-sync"),
                    )
                })
            })
            .unwrap();
        hw.simulate_click(click);
        hw.request_frame();
        platform.run_until_parked();
        let mut platform_window = hw.clone();
        let mut handler = platform_window
            .take_input_handler()
            .expect("focused editor input handler");
        handler.replace_text_in_range(None, "Z");
        platform_window.set_input_handler(handler);
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |shell, _, _| {
                assert_eq!(text_of(shell, "doc-arch"), arch_before);
                let sync_after = text_of(shell, "doc-sync");
                assert_ne!(
                    sync_after, sync_before,
                    "typing must reach the peek document"
                );
                assert!(sync_after.iter().any(|t| t.contains('Z')));
            })
        })
        .unwrap();
    }

    #[test]
    fn cross_workspace_block_link_keeps_split_panes_on_their_own_workspace() {
        use blocksuite_playground_doc::read::BlockContent;
        const DOC: &str = "doc-arch";
        let marker = |index: usize| format!("Only in workspace {index}");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let mut other = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state.store.switch_workspace(1);
        state
            .store
            .docs
            .insert(DOC.into(), other.store.docs.remove(DOC).unwrap());
        for index in [1, 0] {
            state.store.switch_workspace(index);
            state
                .store
                .append_paragraph(DOC, &marker(index), 1_764_302_000)
                .unwrap();
        }
        state.open_split_edgeless_for_active_doc();
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        let frame = || {
            for _ in 0..2 {
                hw.request_frame();
                platform.run_until_parked();
            }
        };
        // Every mounted pane shows its workspace's room and that workspace's copy of `DOC`.
        let assert_panes = |expected_panes: usize, index: usize| {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let workspace = shell.state.store.workspaces[index].id.clone();
                    assert_eq!(shell.state.store.active_workspace().id, workspace);
                    assert_eq!(shell.state.split.panes.len(), expected_panes);
                    for pane in &shell.state.split.panes {
                        assert_eq!(pane.tabs.len(), 1, "{workspace}: tab count");
                        assert_eq!(pane.active_route().doc_id(), Some(DOC));
                        let pg = shell.editor_host().pane_entity(pane.id).unwrap();
                        let pg = pg.read(cx);
                        assert_eq!(pg.document().workspace.room(), workspace);
                        let snap = pg
                            .document()
                            .workspace
                            .page(DOC)
                            .unwrap()
                            .read_page_snapshot()
                            .unwrap();
                        let texts: Vec<String> = snap
                            .root
                            .unwrap()
                            .walk()
                            .filter_map(|n| match &n.content {
                                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                                _ => None,
                            })
                            .collect();
                        assert!(texts.contains(&marker(index)), "{workspace}: content");
                        assert!(!texts.contains(&marker(1 - index)), "{workspace}: leak");
                    }
                })
                .unwrap()
            });
        };
        frame();
        assert_panes(2, 0);
        let opened = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let target = playground::BlockLink {
                    origin: playground::default_block_link_origin(),
                    workspace_id: shell.state.store.workspaces[1].id.clone(),
                    doc_id: DOC.into(),
                    block_id: "p-1".into(),
                };
                shell.open_block_link(target, cx)
            })
            .unwrap()
        });
        assert!(opened);
        frame();
        assert_panes(1, 1);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state.switch_workspace(0);
                cx.notify();
            })
            .unwrap()
        });
        frame();
        assert_panes(2, 0);
    }

    #[test]
    fn short_window_contains_peek_close_and_split_actions() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_peek_view("doc-sync");
        let (platform, app, wh, hw) = open_test_shell(state, 720, 520);
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let frame = window.frame_snapshot();
                for id in [
                    "desktop.peek.modal",
                    "desktop.peek.close",
                    "desktop.peek.open_split",
                ] {
                    let b = &frame.elements[id].bounds;
                    assert!(b.width > 0.0 && b.height > 0.0);
                    assert!(b.x >= 0.0 && b.x + b.width <= 720.0, "{id}: {b:?}");
                    assert!(b.y >= 0.0 && b.y + b.height <= 520.0, "{id}: {b:?}");
                }
            })
            .unwrap()
        });
    }

    #[test]
    fn copied_code_links_open_their_workspace_document_and_block() {
        use playground::overlays::{ActiveSelection, OverlayEvent};
        use y_octo::{Any, TextAttributes};
        const DOC: &str = "doc-arch";
        const BLOCK: &str = "code &/行";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state.store.switch_workspace(1);
        let mut other = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        state
            .store
            .docs
            .insert(DOC.into(), other.store.docs.remove(DOC).unwrap());
        for index in [1, 0] {
            state.store.switch_workspace(index);
            let entry = state.store.docs.get_mut(DOC).unwrap();
            let note_id = entry.note_id.clone();
            for n in 0..24 {
                entry
                    .try_session_mut()
                    .unwrap()
                    .add_block(
                        &format!("body-{n}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("Line {n}"),
                        },
                        Some(&note_id),
                        None,
                        1,
                    )
                    .unwrap();
            }
            entry
                .try_session_mut()
                .unwrap()
                .add_block(
                    BLOCK,
                    BlockSpec::Code {
                        language: Some("rust".into()),
                        text: format!("// workspace {index}"),
                        caption: String::new(),
                    },
                    Some(&note_id),
                    None,
                    2,
                )
                .unwrap();
        }
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 680);
        let frame = || {
            hw.request_frame();
            platform.run_until_parked();
            platform.advance_clock(std::time::Duration::from_millis(200));
            hw.request_frame();
        };
        let click = |id: &str| {
            frame();
            let b = app.update(|cx| {
                wh.update(cx, |_, w, _| w.frame_snapshot().elements[id].bounds)
                    .unwrap()
            });
            hw.simulate_click(point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5)));
            platform.run_until_parked();
        };
        let mut links = Vec::new();
        for index in [0, 1] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state.switch_workspace(index);
                    cx.notify();
                })
                .unwrap()
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let workspace_id = &shell.state.store.active_workspace().id;
                    let pane = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    pane.update(cx, |pg, cx| {
                        assert_eq!(pg.document().workspace.room(), workspace_id);
                        assert!(pg.scroll_to_block(BLOCK, cx));
                    });
                })
                .unwrap()
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    let pane = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    pane.update(cx, |pg, cx| {
                        pg.dispatch_overlay(OverlayEvent::ToggleCodeMoreMenu(BLOCK.into()), w, cx);
                    });
                })
                .unwrap()
            });
            click("overlay.code_more_menu.copy_block_link");
            links.push(app.update(|cx| cx.read_from_clipboard().unwrap().text().unwrap()));
        }
        assert_ne!(links[0], links[1]);
        for (index, link) in links.iter().enumerate() {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let source = shell
                        .state
                        .create_new_doc(affine_store::directory::DocMode::Page);
                    let entry = shell.state.store.docs.get_mut(&source).unwrap();
                    let note_id = entry.note_id.clone();
                    entry
                        .try_session_mut()
                        .unwrap()
                        .add_block(
                            "source",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Open code".into(),
                            },
                            Some(&note_id),
                            None,
                            3,
                        )
                        .unwrap();
                    entry
                        .try_session_mut()
                        .unwrap()
                        .format_text(
                            "source",
                            "prop:text",
                            0,
                            9,
                            TextAttributes::from([("link".into(), Any::String(link.clone()))]),
                            4,
                        )
                        .unwrap();
                    cx.notify();
                })
                .unwrap()
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    let pane = shell.state.split.active();
                    assert_ne!(pane.active_route().doc_id(), Some(DOC));
                    let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                    editor.update(cx, |pg, cx| {
                        pg.dispatch_overlay(
                            OverlayEvent::SetSelection(Some(ActiveSelection::caret("source", 2))),
                            w,
                            cx,
                        )
                    });
                })
                .unwrap()
            });
            click("overlay.link_popup.open");
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, w, cx| {
                    assert_eq!(shell.state.store.active_workspace_idx, index);
                    let pane = shell.state.split.active();
                    assert_eq!(pane.active_route().doc_id(), Some(DOC));
                    let entity = shell.editor_host().pane_entity(pane.id).unwrap();
                    let pg = entity.read(cx);
                    assert_eq!(
                        pg.document().workspace.room(),
                        shell.state.store.workspaces[index].id
                    );
                    assert_eq!(pg.active_page_id(), Some(DOC));
                    assert!(pg.scroll_offset() > 0.0);
                    assert!(
                        w.frame_snapshot()
                            .elements
                            .contains_key(&format!("page.block.{BLOCK}"))
                    );
                })
                .unwrap()
            });
        }
    }

    #[test]
    fn split_view_live_observer_sync_and_close_pane_preserves_edits() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        state.open_split_edgeless_for_active_doc();
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);

        // Initial frame mounts both Left Page and Right Edgeless PlaygroundView entities.
        hw.request_frame();
        platform.run_until_parked();

        let (left_id, right_id, note_id) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let left_id = shell.state().split.panes[0].id;
                    let right_id = shell.state().split.panes[1].id;
                    let note_id = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .note_id
                        .clone();
                    (left_id, right_id, note_id)
                })
            })
            .unwrap();

        // 1. Edit directly inside Left pane's PlaygroundView -> cx.observe must sync to store + Right pane.
        app.update(|cx| {
            let left_pg = wh
                .update(cx, |shell, _, _| {
                    shell.editor_host().pane_entity(left_id).unwrap()
                })
                .unwrap();
            left_pg.update(cx, |pg, cx| {
                pg.edit_document(cx, |doc| {
                    let page = doc.workspace.ensure_page("doc-arch").unwrap();
                    let _ = page.add_block(
                        "p-live-sync",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Live observer sync check".into(),
                        },
                        Some(&note_id),
                        None,
                        1_764_320_000,
                    );
                });
            });
        });
        platform.run_until_parked();

        let (store_has_block, right_has_block) = app
            .update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let store_snap = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot()
                        .clone();
                    let store_has = store_snap.block("p-live-sync").is_some();
                    let right_pg = shell.editor_host().pane_entity(right_id).unwrap();
                    let right_snap = right_pg
                        .read(cx)
                        .document()
                        .workspace
                        .page("doc-arch")
                        .unwrap()
                        .read_page_snapshot()
                        .unwrap();
                    (store_has, right_snap.block("p-live-sync").is_some())
                })
            })
            .unwrap();
        assert!(
            store_has_block,
            "cx.observe must sync left edit into DesktopDocStore"
        );
        assert!(
            right_has_block,
            "cx.observe must fan out left edit to right Edgeless pane"
        );

        // 2. Edit inside Right pane and immediately close split pane -> sync before retain_panes preserves edit.
        app.update(|cx| {
            let right_pg = wh
                .update(cx, |shell, _, _| {
                    shell.editor_host().pane_entity(right_id).unwrap()
                })
                .unwrap();
            right_pg.update(cx, |pg, cx| {
                pg.edit_document(cx, |doc| {
                    let page = doc.workspace.ensure_page("doc-arch").unwrap();
                    let _ = page.add_block(
                        "p-before-close",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Edit before split close".into(),
                        },
                        Some(&note_id),
                        None,
                        1_764_320_100,
                    );
                });
            });
            let _ = wh.update(cx, |shell, _, cx| {
                shell.state_mut().split.close_pane(1);
                cx.notify();
            });
        });
        hw.request_frame();
        platform.run_until_parked();

        let preserved = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot()
                        .block("p-before-close")
                        .is_some()
                })
            })
            .unwrap();
        assert!(
            preserved,
            "closing a split pane must sync its PlaygroundView edits before pruning"
        );
    }

    #[test]
    fn split_right_pane_and_peek_view_embedded_origin_hit_testing() {
        // 1. Single-pane: click exact screen coordinates of `h1-1` (computed from canvas_rect +
        //    flow layout), type 'Z', and assert ONLY `h1-1` mutates while `p-1` stays untouched.
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        hw.request_frame();
        platform.run_until_parked();

        let (h1_click, p1_before) = app
            .update(|cx| {
                wh.update(cx, |shell, window, cx| {
                    let left_id = shell.state().split.panes[0].id;
                    let pg_entity = shell.editor_host().pane_entity(left_id).unwrap();
                    let pg = pg_entity.read(cx);
                    let layout = pg.flow_layout().expect("flow layout ready");
                    let h1 = layout.block("h1-1").expect("h1-1 in layout");
                    let (origin, canvas_size) = pg.canvas_rect(window);
                    let geom = playground::block_flow::page_geometry(f32::from(canvas_size.width));
                    let click_x = f32::from(origin.x) + geom.column_x + h1.x + 12.0;
                    let click_y = f32::from(origin.y) + h1.y + h1.body.height * 0.5;
                    let p1_text = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .snapshot()
                        .block("p-1")
                        .and_then(|b| match &b.content {
                            blocksuite_playground_doc::read::BlockContent::Paragraph {
                                text,
                                ..
                            } => Some(text.plain.clone()),
                            _ => None,
                        })
                        .unwrap();
                    (point(px(click_x), px(click_y)), p1_text)
                })
            })
            .unwrap();

        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: h1_click,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: h1_click,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        app.update(|cx| {
            let _ = wh.update(cx, |shell, window, cx| {
                let left_id = shell.state().split.panes[0].id;
                let pg = shell.editor_host().pane_entity(left_id).unwrap();
                pg.update(cx, |view, cx| {
                    ui::EntityInputHandler::replace_text_in_range(view, None, "Z", window, cx);
                });
            });
        });
        hw.request_frame();
        platform.run_until_parked();

        let (h1_after, p1_after) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let snap = &shell.state().store.get_doc("doc-arch").unwrap().snapshot();
                    let h1_t = match &snap.block("h1-1").unwrap().content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => text.plain.clone(),
                        other => panic!("expected paragraph for h1-1, got {other:?}"),
                    };
                    let p1_t = match &snap.block("p-1").unwrap().content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => text.plain.clone(),
                        other => panic!("expected paragraph for p-1, got {other:?}"),
                    };
                    (h1_t, p1_t)
                })
            })
            .unwrap();
        assert!(
            h1_after.contains('Z'),
            "clicking h1-1 screen coords and typing 'Z' must edit h1-1, got `{h1_after}`"
        );
        assert_eq!(
            p1_after, p1_before,
            "neighboring block p-1 must NOT be edited when clicking h1-1"
        );

        // 2. Open Split View (Left Page + Right Edgeless) and verify Right Edgeless pane click + PeekView click.
        let _ = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_split_edgeless_for_active_doc();
                cx.notify();
            })
        });
        hw.request_frame();
        platform.run_until_parked();

        let pos = point(px(1100.0), px(420.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        hw.request_frame();

        let _ = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_peek_view("doc-sync");
                cx.notify();
            })
        });
        hw.request_frame();
        platform.run_until_parked();

        let peek_mounted = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    shell.editor_host().peek_entity().is_some()
                })
            })
            .unwrap();
        assert!(
            peek_mounted,
            "PeekView must mount an interactive PlaygroundView"
        );

        let peek_pos = point(px(720.0), px(420.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            position: peek_pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            position: peek_pos,
            button: MouseButton::Left,
            click_count: 1,
            modifiers: Default::default(),
        }));
        hw.request_frame();
    }

    #[test]
    fn pane_switch_back_to_previously_edited_doc_avoids_client_id_collision() {
        let platform = HeadlessPlatform::new(1440, 900, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            playground::register_bundled_fonts(cx).unwrap();
        });
        let wh = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1440.0), px(900.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        DesktopShellView::new(
                            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28"),
                            cx,
                        )
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        platform.run_until_parked();

        let (pane_id, note_id) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let pane_id = shell.state().split.panes[0].id;
                    let note_id = shell
                        .state()
                        .store
                        .get_doc("doc-arch")
                        .unwrap()
                        .note_id
                        .clone();
                    (pane_id, note_id)
                })
            })
            .unwrap();

        // 1. Edit doc-arch in Pane 1.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let entity = shell.editor_host().pane_entity(pane_id).unwrap();
                entity.update(cx, |view, cx| {
                    view.edit_document(cx, |ds| {
                        let page = ds.workspace.ensure_page("doc-arch").unwrap();
                        page.add_block(
                            "p-first-pane",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "FIRST".into(),
                            },
                            Some(&note_id),
                            None,
                            1_764_360_000,
                        )
                        .unwrap();
                    });
                });
                shell.sync_editors_from_observer(cx);
            })
            .unwrap();
        });
        platform.run_until_parked();

        // 2. Switch Pane 1 to doc-sync, then switch back to doc-arch.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_doc_in_active_pane("doc-sync");
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_doc_in_active_pane("doc-arch");
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();

        // 3. Edit doc-arch AGAIN in Pane 1 — must NOT be rejected by y-octo client_required().
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let entity = shell.editor_host().pane_entity(pane_id).unwrap();
                entity.update(cx, |view, cx| {
                    let page = view.document().workspace.page("doc-arch").unwrap();
                    assert!(
                        !page.inner().client_required(),
                        "reopened doc-arch must never have client_required() == true"
                    );
                    view.edit_document(cx, |ds| {
                        let page = ds.workspace.ensure_page("doc-arch").unwrap();
                        page.add_block(
                            "p-second-pane",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "SECOND".into(),
                            },
                            Some(&note_id),
                            None,
                            1_764_360_100,
                        )
                        .unwrap();
                    });
                });
                shell.sync_editors_from_observer(cx);
            })
            .unwrap();
        });
        platform.run_until_parked();

        let (has_first, has_second) = app
            .update(|cx| {
                wh.update(cx, |shell, _, _| {
                    let snap = &shell.state().store.get_doc("doc-arch").unwrap().snapshot();
                    (
                        snap.block("p-first-pane").is_some(),
                        snap.block("p-second-pane").is_some(),
                    )
                })
            })
            .unwrap();
        assert!(has_first, "first edit must persist in DesktopDocStore");
        assert!(
            has_second,
            "second edit after switching away and back must succeed and sync"
        );
    }

    #[test]
    fn desktop_route_switches_peek_close_and_modals_reconcile_html_embeds() {
        use crate::{
            DesktopModal,
            peek_view::PeekAction,
            split_view::{DesktopRoute, DocViewMode},
        };
        use affine_store::directory::DocMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc_a = state.create_new_doc(DocMode::Page);
        let doc_b = state.create_new_doc(DocMode::Page);
        for (doc_id, html_id, html) in [
            (&doc_a, "html-a", "<h1>Pane A</h1>"),
            (&doc_b, "html-b", "<h1>Pane B</h1>"),
        ] {
            let entry = state.store.docs.get_mut(doc_id).unwrap();
            let note_id = entry.note_id.clone();
            entry
                .try_session_mut()
                .unwrap()
                .add_block(
                    html_id,
                    BlockSpec::Code {
                        language: Some("html".into()),
                        text: html.into(),
                        caption: String::new(),
                    },
                    Some(&note_id),
                    None,
                    1_764_400_000,
                )
                .unwrap();
        }
        state.open_doc_in_active_pane(&doc_a);
        state.open_doc_in_split(&doc_b);
        let pane_0 = state.split.panes[0].id;
        let pane_1 = state.split.panes[1].id;
        state.split.panes[1].set_mode(DocViewMode::Page);

        let (platform, app, wh, hw) = open_test_shell(state, 1440, 900);
        let frame = || {
            hw.request_frame();
            platform.run_until_parked();
        };
        let reconcile_pane = |cx: &mut ui::App, pane_id: crate::split_view::PaneId| {
            wh.update(cx, |shell, window, cx| {
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.read(cx).reconcile_wasm_html_embeds(
                    f32::from(window.viewport_size().width) * 0.5,
                    814.0,
                );
            })
            .unwrap();
        };
        frame();

        // Enable HTML code previews in both split panes and verify initial mounts.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                for (pane_id, block_id) in [(pane_0, "html-a"), (pane_1, "html-b")] {
                    let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                    pg.update(cx, |view, cx| {
                        view.set_html_code_preview_active(block_id, true, cx);
                    });
                }
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            reconcile_pane(cx, pane_0);
            reconcile_pane(cx, pane_1);
            wh.update(cx, |shell, _, cx| {
                let m0 = shell
                    .editor_host()
                    .pane_entity(pane_0)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                let m1 = shell
                    .editor_host()
                    .pane_entity(pane_1)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                assert_eq!(m0.len(), 1);
                assert!(m0[0].1, "pane 0 mount must start visible");
                assert_eq!(m1.len(), 1);
                assert!(m1[0].1, "pane 1 mount must start visible");
            })
            .unwrap();
        });

        // 1. Switching pane 0 to non-doc routes or missing docs clears ONLY pane 0's embeds.
        for route in [
            DesktopRoute::AllDocs,
            DesktopRoute::Journals,
            DesktopRoute::Trash,
            DesktopRoute::Doc("nonexistent-doc".into()),
        ] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state_mut().split.focus_pane(0);
                    shell.state_mut().navigate_active_pane(route.clone());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    let m0 = shell
                        .editor_host()
                        .pane_entity(pane_0)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    let m1 = shell
                        .editor_host()
                        .pane_entity(pane_1)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(
                        m0.is_empty(),
                        "route {route:?} must clear pane 0 HTML embeds, got {m0:?}"
                    );
                    assert_eq!(m1.len(), 1);
                    assert!(m1[0].1, "pane 1 mount must stay intact across pane 0 nav");
                })
                .unwrap();
            });
        }

        // Navigate pane 0 back to doc_a and re-enable HTML preview.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().split.focus_pane(0);
                shell
                    .state_mut()
                    .navigate_active_pane(DesktopRoute::Doc(doc_a.clone()));
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pg = shell.editor_host().pane_entity(pane_0).unwrap();
                pg.update(cx, |view, cx| {
                    view.set_html_code_preview_active("html-a", true, cx);
                });
            })
            .unwrap();
        });
        frame();
        app.update(|cx| reconcile_pane(cx, pane_0));

        // 2. Top-level modals (QuickSearch, Settings) shield background panes and restore on close.
        for open_modal in [
            |s: &mut DesktopAppState| s.open_quick_search(),
            |s: &mut DesktopAppState| s.open_settings(),
        ] {
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    open_modal(shell.state_mut());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    for pid in [pane_0, pane_1] {
                        let mounts = shell
                            .editor_host()
                            .pane_entity(pid)
                            .unwrap()
                            .read(cx)
                            .wasm_html_embed_mounts();
                        assert_eq!(mounts.len(), 1);
                        assert!(
                            !mounts[0].1,
                            "modal must shield pane {pid} HTML embed visibility"
                        );
                    }
                })
                .unwrap();
            });

            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    shell.state_mut().quick_search.close();
                    shell.state_mut().close_modal();
                    assert!(shell.state().modal.is_none());
                    cx.notify();
                })
                .unwrap();
            });
            frame();
            app.update(|cx| {
                wh.update(cx, |shell, _, cx| {
                    for pid in [pane_0, pane_1] {
                        let mounts = shell
                            .editor_host()
                            .pane_entity(pid)
                            .unwrap()
                            .read(cx)
                            .wasm_html_embed_mounts();
                        assert_eq!(mounts.len(), 1);
                        assert!(mounts[0].1, "closing modal must restore pane {pid} embed");
                    }
                })
                .unwrap();
            });
        }

        // 3. PeekView shields background panes while rendering its own HTML embed, and closing
        //    PeekView (or covering it with QuickSearch) clears peek_editor's scope and restores panes.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().open_peek_view(&doc_b);
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                peek.update(cx, |view, cx| {
                    view.set_html_code_preview_active("html-b", true, cx);
                });
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                peek.read(cx).reconcile_wasm_html_embeds(744.0, 444.0);
                let peek_mounts = peek.read(cx).wasm_html_embed_mounts();
                assert_eq!(peek_mounts.len(), 1);
                assert!(
                    peek_mounts[0].1,
                    "PeekView own HTML embed must stay visible"
                );
                for pid in [pane_0, pane_1] {
                    let mounts = shell
                        .editor_host()
                        .pane_entity(pid)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(!mounts[0].1, "PeekView must shield background pane {pid}");
                }
            })
            .unwrap();
        });

        // Opening QuickSearch while peek_view.doc_id is still set clears peek_editor's scope.
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                shell.state_mut().quick_search.open();
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(peek.read(cx).wasm_html_embed_mounts().is_empty());
                shell.state_mut().quick_search.close();
                shell.state_mut().apply_peek_action(PeekAction::Close);
                shell.state_mut().modal = Some(DesktopModal::Settings);
                shell.state_mut().close_modal();
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(
                    peek.read(cx).wasm_html_embed_mounts().is_empty(),
                    "closing PeekView must clear peek_editor HTML embeds"
                );
                for pid in [pane_0, pane_1] {
                    let mounts = shell
                        .editor_host()
                        .pane_entity(pid)
                        .unwrap()
                        .read(cx)
                        .wasm_html_embed_mounts();
                    assert!(
                        mounts[0].1,
                        "closing PeekView must restore pane {pid} HTML embed"
                    );
                }
                // 4. Closing split pane 1 clears its scope without affecting pane 0.
                shell.state_mut().split.close_pane(1);
                cx.notify();
            })
            .unwrap();
        });
        frame();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                assert!(shell.editor_host().pane_entity(pane_1).is_none());
                let m0 = shell
                    .editor_host()
                    .pane_entity(pane_0)
                    .unwrap()
                    .read(cx)
                    .wasm_html_embed_mounts();
                assert_eq!(m0.len(), 1);
                assert!(m0[0].1);
            })
            .unwrap();
        });
    }

    #[test]
    fn desktop_shell_embed_synced_open_and_note_open_in_page_survive_redraw() {
        use crate::{DocViewMode, split_view::DesktopRoute};
        use affine_store::directory::DocMode;
        use playground::PlaygroundMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let doc_101 = state.create_new_doc(DocMode::Page);
        let doc_102 = state.create_new_doc(DocMode::Edgeless);
        let note_id = {
            let entry = state.store.docs.get_mut(&doc_102).unwrap();
            let note_1 = entry.note_id.clone();
            let surf_id = entry
                .snapshot()
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| {
                    matches!(
                        n.content,
                        blocksuite_playground_doc::read::BlockContent::Surface { .. }
                    )
                })
                .unwrap()
                .id
                .clone();
            let commit = entry
                .try_session_mut()
                .unwrap()
                .structural_edit(1_764_400_000, |page| {
                    page.add_block(
                        "note-jump-p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H3,
                            text: "Jump Target Heading".into(),
                        },
                        Some(&note_1),
                        Some(0),
                        1_764_400_101,
                    )?;
                    page.add_block(
                        "embed-101",
                        BlockSpec::EmbedSyncedDoc {
                            page_id: doc_101.clone(),
                            caption: String::new(),
                        },
                        Some(&surf_id),
                        None,
                        1_764_400_102,
                    )?;
                    page.set_block_xywh("embed-101", [580.0, 90.0, 420.0, 220.0], 1_764_400_103)?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            entry.revision = entry.try_session_mut().unwrap().revision();
            {
                let snap = entry
                    .try_session()
                    .unwrap()
                    .read_page_snapshot_arc()
                    .unwrap();
                entry.set_snapshot(snap);
            }
            let _ = commit;
            note_1
        };
        state.open_doc_in_active_pane(&doc_102);

        let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
        let pump = || {
            for _ in 0..3 {
                hw.request_frame();
                platform.run_until_parked();
            }
        };
        pump();

        // 1. Click EmbedSyncedDoc header Open -> switches DesktopShellView active pane to doc_101.
        let embed_open_pt = app.update(|cx| {
            wh.update(cx, |shell, window, cx| {
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.update(cx, |v, cx| v.set_edgeless_camera(-20.0, 0.0, 1.0, cx));
                let _ = window;
                point(px(0.0), px(0.0))
            })
            .unwrap()
        });
        let _ = embed_open_pt;
        pump();
        let open_pt = app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let b =
                    window.frame_snapshot().elements["edgeless.block.embed-101.header.open"].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
        });
        hw.simulate_click(open_pt);
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                assert_eq!(
                    shell.state().split.active().active_route(),
                    &DesktopRoute::Doc(doc_101.clone()),
                    "EmbedSyncedDoc Open must route active pane to doc-101"
                );
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                assert_eq!(pg.read(cx).active_doc_id(), Some(doc_101.as_str()));
                // Switch back to doc_102 in Edgeless mode for Open in Page check.
                shell.state_mut().open_doc_in_active_pane(&doc_102);
                cx.notify();
            })
            .unwrap()
        });
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                pg.update(cx, |v, cx| v.set_edgeless_camera(-20.0, 0.0, 1.0, cx));
            })
            .unwrap()
        });
        pump();

        // 2. Click EdgelessNoteHeader `Open in Page` -> switches pane to Page and stays Page after redraws.
        let view_in_page_pt = app.update(|cx| {
            wh.update(cx, |_, window, _| {
                let header = format!("edgeless.note.{note_id}.header.view_in_page");
                let b = window.frame_snapshot().elements[&header].bounds;
                point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
            })
            .unwrap()
        });
        hw.simulate_click(view_in_page_pt);
        pump();
        app.update(|cx| {
            wh.update(cx, |shell, window, cx| {
                assert_eq!(
                    shell.state().split.active().active_mode(),
                    DocViewMode::Page,
                    "DesktopShellView pane mode must sync to Page"
                );
                let pane_id = shell.state().split.active().id;
                let pg = shell.editor_host().pane_entity(pane_id).unwrap();
                let view = pg.read(cx);
                assert_eq!(
                    view.mode(),
                    PlaygroundMode::Page,
                    "PlaygroundView must remain in Page mode across DesktopShellView redraws"
                );
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("page.block.note-jump-p1"),
                    "Open in Page must show the first block of the Page Note"
                );
            })
            .unwrap()
        });
    }

    #[test]
    fn peek_resolves_document_modes_and_keeps_editor_mode_changes() {
        use playground::PlaygroundMode;

        use crate::DocViewMode;

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let mut mounted = None;
        for (doc, preferred, expected) in [
            ("doc-board", None, PlaygroundMode::Edgeless),
            ("doc-arch", None, PlaygroundMode::Page),
            (
                "doc-arch",
                Some(DocViewMode::Edgeless),
                PlaygroundMode::Edgeless,
            ),
            ("doc-board", Some(DocViewMode::Page), PlaygroundMode::Page),
            ("doc-board", None, PlaygroundMode::Edgeless),
        ] {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        if preferred.is_some() {
                            shell.state.open_peek_view_with_mode(doc, preferred);
                        } else {
                            shell.state.open_peek_view(doc);
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let editor = shell.editor_host().peek_entity().unwrap();
                        assert_eq!(editor.read(cx).active_doc_id(), Some(doc));
                        assert_eq!(editor.read(cx).mode(), expected);
                        assert_eq!(shell.state.peek_view.mode, preferred);
                        assert_eq!(
                            mounted.get_or_insert_with(|| editor.clone()).entity_id(),
                            editor.entity_id()
                        );
                    })
                    .unwrap();
            });
        }
        let editor = mounted.unwrap();
        app.update(|cx| {
            editor.update(cx, |view, cx| {
                view.set_mode_immediate(PlaygroundMode::Page, cx)
            });
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert_eq!(shell.state.peek_view.mode, Some(DocViewMode::Page));
                    assert_eq!(editor.read(cx).mode(), PlaygroundMode::Page);
                })
                .unwrap();
        });
    }

    #[test]
    fn peek_promotes_the_explicit_mode_to_the_current_or_split_pane() {
        use playground::PlaygroundMode;

        use crate::DocViewMode;

        for (control, split) in [
            ("desktop.peek.open_current", false),
            ("desktop.peek.open_split", true),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_peek_view_with_mode("doc-arch", Some(DocViewMode::Edgeless));
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            window.request_frame();
            platform.run_until_parked();
            let click = app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let peek = shell.editor_host().peek_entity().unwrap();
                        assert_eq!(peek.read(cx).mode(), PlaygroundMode::Edgeless);
                        let bounds = window.frame_snapshot().elements[control].bounds;
                        point(
                            px(bounds.x + bounds.width / 2.0),
                            px(bounds.y + bounds.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            window.simulate_click(click);
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        assert!(!shell.state.peek_view.is_open());
                        assert_eq!(shell.state.peek_view.mode, None);
                        assert_eq!(shell.state.split.is_split(), split);
                        let pane = shell.state.split.active();
                        assert_eq!(pane.active_route().doc_id(), Some("doc-arch"));
                        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        assert_eq!(editor.read(cx).mode(), PlaygroundMode::Edgeless);
                    })
                    .unwrap();
            });
        }
    }

    pub(crate) fn add_presentation_frames(
        view: &mut playground::PlaygroundView,
        cx: &mut ui::Context<playground::PlaygroundView>,
    ) {
        view.edit_document(cx, |doc| {
            let page = doc.workspace.page_mut("doc-board").unwrap();
            for id in ["frame-notes", "frame-workbench"] {
                page.delete_block_subtree("surface-board", id, 4_998)
                    .unwrap();
            }
            page.add_surface_element(
                "surface-board",
                "shape-overview",
                "a6",
                blocksuite_playground_doc::schema::SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[155,380,220,66]".into(),
                    filled: true,
                    seed: 104,
                    text: Some("Spatial canvas".into()),
                },
                4_999,
            )
            .unwrap();
            for (id, title, index, xywh, children) in [
                (
                    "frame-intro",
                    "Overview",
                    "a0",
                    [0.0, 45.0, 530.0, 465.0],
                    &["note-board", "shape-overview"][..],
                ),
                (
                    "frame-flow",
                    "Route flow",
                    "a5",
                    [565.0, 55.0, 340.0, 350.0],
                    &["shape-sidebar", "shape-workbench", "conn-flow"][..],
                ),
            ] {
                page.add_frame_with_children(
                    Some("surface-board"),
                    id,
                    title,
                    index,
                    xywh,
                    children,
                    5_000,
                )
                .unwrap();
            }
        });
        view.set_edgeless_camera(-95.0, -155.0, 0.85, cx);
    }

    fn save_presentation_evidence(window: &ui::Window, theme: ThemeMode, stage: &str) {
        let Some(dir) = std::env::var_os("PRESENT_EVIDENCE_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let theme = match theme {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        window
            .render_to_image()
            .unwrap()
            .save(dir.join(format!("{stage}-{theme}.png")))
            .unwrap();
    }

    #[test]
    fn presentation_header_and_controls_use_the_mounted_editor() {
        const CONTROL: &str = "chrome.edgeless_toolbar.presentation";
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane("doc-board");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let frame = || {
                window.request_frame();
                platform.run_until_parked();
            };
            frame();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let pane = shell.state.split.active();
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        editor.update(cx, add_presentation_frames);
                    })
                    .unwrap();
            });
            frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        save_presentation_evidence(window, theme, "after");
                    })
                    .unwrap();
            });
            let click = |id: &str| {
                let position = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let b = window.frame_snapshot().elements[id].bounds;
                            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                        })
                        .unwrap()
                });
                window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
                window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
                frame();
            };
            let assert_progress = |count: &str| {
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let elements = &window.frame_snapshot().elements;
                            assert_eq!(
                                elements[&format!("{CONTROL}.current")].text.as_deref(),
                                Some(count)
                            );
                        })
                        .unwrap();
                });
            };

            click("desktop.topbar.present");
            assert_progress("1 / 2");
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        save_presentation_evidence(window, theme, "present")
                    })
                    .unwrap();
            });
            click(&format!("{CONTROL}.order"));
            click(&format!("{CONTROL}.order_menu.frame.1"));
            assert_progress("2 / 2");
            click(&format!("{CONTROL}.previous"));
            click(&format!("{CONTROL}.settings"));
            click(&format!("{CONTROL}.black"));
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let image = window.render_to_image().unwrap();
                        let viewport = window.frame_snapshot().elements["edgeless.viewport"].bounds;
                        let pixel = image.get_pixel(
                            (viewport.x + 3.0) as u32,
                            (viewport.y + viewport.height / 2.0) as u32,
                        );
                        assert_eq!(pixel.0, [0, 0, 0, 255]);
                        save_presentation_evidence(window, theme, "present-settings");
                    })
                    .unwrap();
            });
            click(&format!("{CONTROL}.hide"));
            click(&format!("{CONTROL}.show"));
            assert_progress("1 / 2");
            click(&format!("{CONTROL}.stop"));
            click("chrome.edgeless_toolbar.present");
            assert_progress("1 / 2");
            click(&format!("{CONTROL}.fullscreen"));
            click("desktop.topbar.present");
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        assert!(!window.frame_snapshot().elements.contains_key(CONTROL));
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn present_starts_from_the_toolbar_in_a_narrow_split_pane() {
        use crate::split_view::DocViewMode;
        use blocksuite_editor::edgeless::{EdgelessTool, EdgelessToolbarHost};

        for width in [700, 768] {
            for theme in [ThemeMode::Light, ThemeMode::Dark] {
                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                state.sidebar.open = true;
                state.sidebar.width = 248.0;
                state.open_doc_in_active_pane("doc-arch");
                state.split.active_mut().set_mode(DocViewMode::Page);
                state.open_doc_in_split_with_mode("doc-board".into(), DocViewMode::Edgeless);
                let left = state.split.panes[0].id;
                let right = state.split.panes[1].id;
                let (platform, app, handle, window) = open_test_shell(state, width, 800);
                let frame = || {
                    window.request_frame();
                    platform.run_until_parked();
                };
                frame();
                app.update(|cx| {
                    handle
                        .update(cx, |shell, _, cx| {
                            let editor = shell.editor_host().pane_entity(right).unwrap();
                            editor.update(cx, add_presentation_frames);
                        })
                        .unwrap();
                });
                frame();
                let center = app.update(|cx| {
                    handle
                        .update(cx, |shell, window, cx| {
                            let elements = &window.frame_snapshot().elements;
                            assert!(!elements.contains_key("desktop.topbar.1.present"));
                            assert_eq!(elements["desktop.sidebar"].bounds.width, 248.0);
                            let host = shell.editor_host();
                            let pg = host.pane_entity(right).unwrap();
                            let (origin, viewport) = pg.read(cx).canvas_rect(window);
                            let left_pg = host.pane_entity(left).unwrap();
                            let (left_origin, _) = left_pg.read(cx).canvas_rect(window);
                            assert_eq!(f32::from(left_origin.x), 248.0);
                            let pane_width = f32::from(viewport.width);
                            assert!((220.0..=260.0).contains(&pane_width), "{pane_width}");
                            let pane_x = f32::from(origin.x);
                            assert!(pane_x > f32::from(left_origin.x));
                            let present = &elements["chrome.edgeless_toolbar.present"];
                            let bounds = present.bounds;
                            assert!(present.interactive);
                            assert_eq!((bounds.width, bounds.height), (36.0, 28.0));
                            assert!(bounds.x >= pane_x + 8.0, "{width}: {bounds:?}");
                            assert!(
                                bounds.x + bounds.width <= pane_x + pane_width - 8.0,
                                "{width}: {bounds:?}, right pane {pane_x} + {pane_width}"
                            );
                            if width == 768 {
                                save_presentation_evidence(window, theme, "split-after");
                            }
                            point(
                                px(bounds.x + bounds.width / 2.0),
                                px(bounds.y + bounds.height / 2.0),
                            )
                        })
                        .unwrap()
                });
                window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
                window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: ui::Modifiers::default(),
                    click_count: 1,
                }));
                frame();
                app.update(|cx| {
                    handle
                        .update(cx, |shell, window, cx| {
                            let host = shell.editor_host();
                            for (pane, tool) in
                                [(left, EdgelessTool::Select), (right, EdgelessTool::Present)]
                            {
                                let pg = host.pane_entity(pane).unwrap();
                                assert_eq!(pg.read(cx).edgeless_active_tool(), tool);
                            }
                            if width == 768 {
                                save_presentation_evidence(window, theme, "split-present");
                            }
                        })
                        .unwrap();
                });
            }
        }
    }

    #[test]
    fn escape_stops_presentation_before_closing_center_peek() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-arch");
        state.open_peek_view_with_mode("doc-sync", Some(crate::DocViewMode::Edgeless));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let editor = shell.editor_host().peek_entity().unwrap();
                    editor.update(cx, |view, cx| view.toggle_presentation(window, cx));
                })
                .unwrap();
        });
        const TOOLBAR: &str = "chrome.edgeless_toolbar.presentation.current";
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    assert_eq!(
                        window.frame_snapshot().elements[TOOLBAR].text.as_deref(),
                        Some("0 / 0")
                    );
                })
                .unwrap();
        });
        for stays_open in [true, false] {
            app.update(|cx| {
                ui::AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse("escape").unwrap(), cx);
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        assert_eq!(shell.state.peek_view.is_open(), stays_open);
                        assert!(!window.frame_snapshot().elements.contains_key(TOOLBAR));
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn escape_dismisses_peek_shape_picker_before_restoring_source_focus() {
        use std::time::Duration;

        use playground::edgeless::{EdgelessTool, ShapePreset};
        use ui::{AnyWindowHandle, Keystroke};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-arch");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        let source_focus = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let pane = shell.state.split.active();
                    let source = shell.editor_host().pane_entity(pane.id).unwrap();
                    source.update(cx, |view, cx| view.focus_first_text_block(window, cx));
                    let focus = window.focused(cx).unwrap();
                    shell.state.open_peek_view("doc-board");
                    cx.notify();
                    focus
                })
                .unwrap()
        });
        window.request_frame();
        platform.run_until_parked();
        let peek_focus = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    peek.update(cx, |view, cx| {
                        view.edgeless_select_tool(
                            EdgelessTool::Shape(ShapePreset::Rect),
                            window,
                            cx,
                        );
                    });
                    assert!(peek.read(cx).editor_input_is_focused(window));
                    window.focused(cx).unwrap()
                })
                .unwrap()
        });
        const SHAPE_PICKER: &str = "chrome.edgeless_toolbar.shape_picker";
        platform.advance_clock(Duration::from_millis(230));
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    assert!(window.frame_snapshot().elements.contains_key(SHAPE_PICKER));
                })
                .unwrap();
        });

        for open in [true, false] {
            app.update(|cx| {
                AnyWindowHandle::from(handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
                    })
                    .unwrap();
            });
            platform.advance_clock(Duration::from_millis(230));
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        assert_eq!(shell.state.peek_view.is_open(), open);
                        assert!(!window.frame_snapshot().elements.contains_key(SHAPE_PICKER));
                        assert_eq!(peek_focus.is_focused(window), open);
                        assert_eq!(source_focus.is_focused(window), !open);
                    })
                    .unwrap();
            });
        }
    }

    struct ReferenceTestShell {
        platform: Rc<HeadlessPlatform>,
        app: ui::ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: ui::HeadlessWindow,
    }

    impl ReferenceTestShell {
        fn new() -> Self {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane("doc-arch");
            let (platform, app, handle, window) = open_test_shell(state, 1440, 900);
            let shell = Self {
                platform,
                app,
                handle,
                window,
            };
            shell.frame();
            shell
        }

        fn frame(&self) {
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn update<T>(
            &self,
            f: impl FnOnce(
                &mut DesktopShellView,
                &mut ui::Window,
                &mut ui::Context<DesktopShellView>,
            ) -> T,
        ) -> T {
            self.app.update(|cx| self.handle.update(cx, f).unwrap())
        }

        fn click_reference(&self, target: &str, mode: Option<&str>, shift: bool) {
            use blocksuite_editor::{
                block_flow::{FlowTextLayout, page_geometry_with_full_width},
                rich_text::DecorationKind,
            };
            use ui::{Modifiers, MouseMoveEvent};
            use y_octo::{Any, TextAttributes};

            if let Some(mode) = mode {
                self.update(|shell, _, cx| {
                    let pane = shell.state.split.active();
                    let source = shell.editor_host().pane_entity(pane.id).unwrap();
                    source.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut("doc-arch").unwrap();
                            let params = [("mode".into(), Any::String(mode.into()))];
                            let reference = [
                                ("type".into(), Any::String("LinkedPage".into())),
                                ("pageId".into(), Any::String(target.into())),
                                (
                                    "params".into(),
                                    Any::Object(Box::new(params.into_iter().collect())),
                                ),
                            ];
                            let attributes = TextAttributes::from([(
                                "reference".into(),
                                Any::Object(Box::new(reference.into_iter().collect())),
                            )]);
                            // The showcase quote has one UTF-16 unit for each reference.
                            let offset = if target == "doc-sync" { 11 } else { 17 };
                            page.format_text("q-1", "prop:text", offset, 1, attributes, 990)
                                .unwrap();
                        });
                    });
                });
                self.frame();
            }

            let position = self.update(|shell, window, cx| {
                let pane = shell.state.split.active();
                let source = shell.editor_host().pane_entity(pane.id).unwrap();
                let editor = source.read(cx);
                let layout = editor.flow_layout().unwrap();
                let quote = layout.block("q-1").unwrap();
                let text = quote.body.text.as_ref().unwrap();
                let FlowTextLayout::Rich(rich) = &text.layout else {
                    panic!("expected rich text in the reference block");
                };
                let chip = rich.inline_decorations().iter().find(|decoration| {
                    matches!(&decoration.kind, DecorationKind::ReferenceChip(reference)
                        if reference.page_id == target
                            && reference.params.as_ref().and_then(|params| params.mode.as_deref()) == mode)
                }).expect("reference chip with the requested mode");
                let (origin, size) = editor.canvas_rect(window);
                let geometry = page_geometry_with_full_width(
                    size.width.into(),
                    editor.is_current_page_full_width(),
                );
                point(
                    origin.x + px(geometry.column_x + quote.x + text.x) + chip.bounds.center().x,
                    origin.y + px(quote.y + text.y - editor.scroll_offset()) + chip.bounds.center().y,
                )
            });
            let modifiers = Modifiers {
                shift,
                ..Default::default()
            };
            self.window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    modifiers,
                    ..Default::default()
                }));
            self.window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
            self.window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                }));
            self.frame();
        }

        fn click_element(&self, id: &str) {
            let center = self.update(|_, window, _| {
                let bounds = window.frame_snapshot().elements[id].bounds;
                point(
                    px(bounds.x + bounds.width / 2.0),
                    px(bounds.y + bounds.height / 2.0),
                )
            });
            self.window.simulate_click(center);
            self.frame();
        }

        fn return_to_reference_source(&self) {
            let tab = self.update(|shell, _, _| {
                shell.state.split.panes[0]
                    .tabs
                    .iter()
                    .position(|tab| tab.route.doc_id() == Some("doc-arch"))
                    .unwrap()
            });
            self.click_element(&format!("desktop.app_tabs.tab.{tab}"));
            self.update(|shell, _, _| {
                assert_eq!(
                    shell.state.split.active().active_route().doc_id(),
                    Some("doc-arch")
                );
            });
        }

        fn escape(&self) {
            self.app.update(|cx| {
                ui::AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse("escape").unwrap(), cx);
                    })
                    .unwrap();
            });
            self.frame();
        }
    }

    #[test]
    fn inline_reference_click_uses_explicit_mode_or_document_default() {
        use playground::PlaygroundMode;

        for (target, mode, shift, expected) in [
            ("doc-sync", None, true, PlaygroundMode::Page),
            ("doc-board", None, true, PlaygroundMode::Edgeless),
            ("doc-sync", Some("edgeless"), true, PlaygroundMode::Edgeless),
            ("doc-board", Some("page"), true, PlaygroundMode::Page),
            ("doc-board", Some("unknown"), true, PlaygroundMode::Edgeless),
            ("doc-board", Some("page"), false, PlaygroundMode::Page),
            (
                "doc-sync",
                Some("EDGELESS"),
                false,
                PlaygroundMode::Edgeless,
            ),
        ] {
            let ui = ReferenceTestShell::new();
            ui.click_reference(target, mode, shift);
            ui.update(|shell, _, cx| {
                let pane = shell.state.split.active();
                let editor = if shift {
                    assert_eq!(pane.active_route().doc_id(), Some("doc-arch"));
                    assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(target));
                    shell.editor_host().peek_entity().unwrap()
                } else {
                    assert!(!shell.state.peek_view.is_open());
                    assert_eq!(pane.active_route().doc_id(), Some(target));
                    shell.editor_host().pane_entity(pane.id).unwrap()
                };
                assert_eq!(editor.read(cx).active_doc_id(), Some(target));
                assert_eq!(
                    editor.read(cx).mode(),
                    expected,
                    "{target}, {mode:?}, Shift={shift}"
                );
            });
        }
    }

    fn assert_peek_promotion_reuses_edgeless_tab() {
        use crate::DocViewMode;

        let ui = ReferenceTestShell::new();
        let open = || {
            ui.click_reference("doc-sync", Some("edgeless"), true);
            ui.click_element("desktop.peek.open_current");
            ui.update(|shell, _, _| {
                let pane = shell.state.split.active();
                assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
                assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
                assert_eq!(
                    pane.tabs
                        .iter()
                        .filter(|tab| {
                            tab.route.doc_id() == Some("doc-sync")
                                && tab.mode == DocViewMode::Edgeless
                        })
                        .count(),
                    1
                );
                pane.active_tab().id
            })
        };
        let first_tab = open();
        ui.update(|shell, _, cx| {
            let pane = shell.state.split.active_mut();
            assert_eq!(pane.tabs.len(), 1);
            assert!(pane.go_back());
            assert_eq!(pane.active_mode(), DocViewMode::Page);
            shell.state.split.sync_app_tab();
            cx.notify();
        });
        ui.frame();
        ui.update(|shell, _, cx| {
            let pane = shell.state.split.active_mut();
            assert!(pane.go_forward());
            assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
            assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
            assert_eq!(pane.active_tab().id, first_tab);
            assert!(pane.go_back());
            assert_eq!(pane.active_mode(), DocViewMode::Page);
            shell.state.split.sync_app_tab();
            cx.notify();
        });
        ui.frame();
        assert_eq!(open(), first_tab);
    }

    #[test]
    fn repeated_inline_reference_click_navigates_active_tab_and_returns_via_back() {
        use crate::DocViewMode;

        let ui = ReferenceTestShell::new();
        let source_tab = ui.update(|shell, _, _| {
            assert_eq!(shell.state.split.panes[0].tabs.len(), 1);
            shell.state.split.active().active_tab().id
        });
        for _ in 0..2 {
            ui.click_reference("doc-sync", Some("edgeless"), false);
            ui.update(|shell, _, cx| {
                let pane = shell.state.split.active_mut();
                assert_eq!(pane.tabs.len(), 1);
                assert_eq!(pane.active_tab().id, source_tab);
                assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
                assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
                assert!(pane.go_back());
                pane.set_mode(DocViewMode::Page);
                shell.state.split.sync_app_tab();
                cx.notify();
            });
            ui.frame();
            ui.update(|shell, _, _| {
                let pane = shell.state.split.active();
                assert_eq!(pane.tabs.len(), 1);
                assert_eq!(pane.active_tab().id, source_tab);
                assert_eq!(pane.active_route().doc_id(), Some("doc-arch"));
            });
        }
    }

    #[test]
    fn repeated_peek_promotion_reuses_the_edgeless_tab() {
        assert_peek_promotion_reuses_edgeless_tab();
    }

    #[test]
    fn reference_with_different_mode_leaves_the_parked_split_intact() {
        use crate::DocViewMode;

        let journal = "doc-journal-today";
        let target = "doc-sync";
        let ui = ReferenceTestShell::new();
        let parked_tab = ui.update(|shell, _, cx| {
            let state = &mut shell.state;
            state.open_header_doc_in_new_tab(target);
            let tab = state.split.active().active_tab().id;
            state.open_doc_in_split(journal);
            assert_eq!(state.split.active_pane, 1);
            assert_eq!(state.split.active().active_route().doc_id(), Some(journal));
            assert_eq!(state.split.active().active_mode(), DocViewMode::Page);
            cx.notify();
            tab
        });
        ui.frame();
        ui.return_to_reference_source();
        let source_tab = ui.update(|shell, _, _| shell.state.split.active().active_tab().id);
        ui.click_reference(target, Some("edgeless"), false);

        ui.update(|shell, _, _| {
            let split = &shell.state.split;
            assert_eq!(split.active_pane, 0);
            assert_eq!(split.active().active_tab().id, source_tab);
            assert_ne!(split.active().active_tab().id, parked_tab);
            assert_eq!(split.active().active_route().doc_id(), Some(target));
            assert_eq!(split.active().active_mode(), DocViewMode::Edgeless);
            assert!(!split.is_split());
            let [right] = split.app_tab_split_panes(parked_tab) else {
                panic!("expected one split pane for the parked tab");
            };
            assert_eq!(right.active_route().doc_id(), Some(journal));
            assert_eq!(right.active_mode(), DocViewMode::Page);
        });
    }

    #[test]
    fn inline_reference_in_split_left_pane_navigates_in_place_without_breaking_split() {
        use crate::DocViewMode;

        let journal = "doc-journal-today";
        let ui = ReferenceTestShell::new();
        let split_tab = ui.update(|shell, _, cx| {
            let state = &mut shell.state;
            let tab = state.split.active().active_tab().id;
            state.open_doc_in_split(journal);
            assert!(state.split.is_split());
            state.split.focus_pane(0);
            assert_eq!(
                state.split.active().active_route().doc_id(),
                Some("doc-arch")
            );
            cx.notify();
            tab
        });
        ui.frame();
        ui.click_reference("doc-board", None, false);

        ui.update(|shell, _, _| {
            let split = &shell.state.split;
            assert_eq!(split.panes.len(), 2);
            assert_eq!(split.active_pane, 0);
            assert_eq!(split.active().active_tab().id, split_tab);
            assert_eq!(split.active().active_route().doc_id(), Some("doc-board"));
            assert_eq!(split.active().active_mode(), DocViewMode::Edgeless);
            assert_eq!(split.panes[1].active_route().doc_id(), Some(journal));
            assert_eq!(split.panes[1].active_mode(), DocViewMode::Page);
        });
    }

    #[test]
    fn inline_reference_in_right_pane_navigates_that_pane_in_the_requested_mode() {
        use crate::DocViewMode;

        let ui = ReferenceTestShell::new();
        let left_tab = ui.update(|shell, _, cx| {
            let state = &mut shell.state;
            state.open_doc_in_active_pane("doc-journal-today");
            let tab = state.split.active().active_tab().id;
            state.open_doc_in_split("doc-arch");
            assert_eq!(state.split.active_pane, 1);
            assert_eq!(
                state.split.active().active_route().doc_id(),
                Some("doc-arch")
            );
            cx.notify();
            tab
        });
        ui.frame();
        ui.click_reference("doc-sync", Some("edgeless"), false);

        ui.update(|shell, _, _| {
            let split = &shell.state.split;
            assert_eq!(split.active_pane, 1);
            assert_eq!(split.active().active_route().doc_id(), Some("doc-sync"));
            assert_eq!(split.active().active_mode(), DocViewMode::Edgeless);
            let left = &split.panes[0];
            assert_eq!(left.active_tab().id, left_tab);
            assert_eq!(left.active_route().doc_id(), Some("doc-journal-today"));
            assert_eq!(left.active_mode(), DocViewMode::Page);
        });
    }

    #[test]
    fn escape_resets_peek_brush_or_shape_selection_before_restoring_source_focus() {
        for (hit, toolbar) in [
            (
                "chrome.edgeless_toolbar.brush",
                "chrome.edgeless_toolbar.brush_panel",
            ),
            (
                "edgeless.surface.shape-sidebar",
                "chrome.edgeless_element_toolbar",
            ),
        ] {
            let ui = ReferenceTestShell::new();
            let source_focus = ui.update(|shell, window, cx| {
                let pane = shell.state.split.active();
                let source = shell.editor_host().pane_entity(pane.id).unwrap();
                source.update(cx, |editor, cx| editor.focus_first_text_block(window, cx));
                window.focused(cx).unwrap()
            });
            ui.frame();
            ui.click_reference("doc-board", None, true);
            ui.click_element(hit);
            let peek_focus = ui.update(|shell, window, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(peek.read(cx).editor_input_is_focused(window));
                assert!(
                    window.frame_snapshot().elements.contains_key(toolbar),
                    "{hit}"
                );
                window.focused(cx).unwrap()
            });

            ui.escape();
            ui.update(|shell, window, _| {
                assert!(shell.state.peek_view.is_open(), "{hit}");
                assert!(
                    !window.frame_snapshot().elements.contains_key(toolbar),
                    "{hit}"
                );
                assert!(peek_focus.is_focused(window), "{hit}");
            });

            ui.escape();
            ui.update(|shell, window, _| {
                assert!(!shell.state.peek_view.is_open(), "{hit}");
                assert!(source_focus.is_focused(window), "{hit}");
            });
        }
    }
    #[test]
    fn copied_multi_block_links_reveal_both_blocks_from_pane_split_and_peek() {
        use blocksuite_playground_doc::session::PageDocSession;
        use playground::{
            editor_session::{DocPoint, DocumentSelection},
            overlays::{ActiveSelection, OverlayEvent},
        };
        use ui::MouseMoveEvent;
        use y_octo::{Any, TextAttributes};

        let ui = ReferenceTestShell::new();
        let add_paragraph = |page: &mut PageDocSession, note: &str, id: &str, text: &str| {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some(note),
                None,
                5_000,
            )
            .unwrap();
        };
        let active_editor = |shell: &DesktopShellView| {
            shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap()
        };
        ui.update(|shell, _, cx| {
            let editor = active_editor(shell);
            let note_id = shell
                .state
                .store
                .get_doc("doc-arch")
                .unwrap()
                .note_id
                .clone();
            editor.update(cx, |view, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut("doc-arch").unwrap();
                    for index in 0..60 {
                        let id = match index {
                            28 => "link-first".into(),
                            29 => "link-second".into(),
                            _ => format!("link-filler-{index}"),
                        };
                        add_paragraph(page, &note_id, &id, "Link target");
                    }
                });
                view.set_web_desktop_link_mode(true);
                view.reveal_linked_block("link-first".into(), cx);
            });
        });
        ui.frame();

        for menu in ["format", "grabber"] {
            ui.update(|shell, window, cx| {
                active_editor(shell).update(cx, |view, cx| {
                    view.select_document_range(
                        DocumentSelection {
                            anchor: DocPoint::new("link-first", 0),
                            focus: DocPoint::new("link-second", 11),
                        },
                        window,
                        cx,
                    );
                });
            });
            ui.frame();
            if menu == "format" {
                ui.click_element("overlay.format_toolbar.more");
                ui.click_element("overlay.format_toolbar.more.copy_link");
            } else {
                ui.update(|shell, _, cx| {
                    active_editor(shell).update(cx, |view, cx| {
                        view.reveal_linked_blocks(
                            vec!["link-first".into(), "link-second".into()],
                            cx,
                        );
                    });
                });
                ui.frame();
                let bounds = ui.update(|_, window, _| {
                    window.frame_snapshot().elements["page.block.link-first"].bounds
                });
                ui.window
                    .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(px(bounds.x + 12.0), px(bounds.y + 8.0)),
                        ..Default::default()
                    }));
                ui.frame();
                ui.click_element("overlay.drag_handle");
                ui.click_element("overlay.format_toolbar.more");
                ui.click_element("overlay.format_toolbar.more.copy_link");
            }
            let url = ui
                .app
                .update(|cx| cx.read_from_clipboard().unwrap().text().unwrap());
            assert!(url.contains("/desktop/?workspace="), "{url}");
            assert!(
                url.ends_with("&doc=doc-arch&blockIds=link-first%2Clink-second"),
                "{url}"
            );

            for source in ["same", "split", "peek"] {
                ui.update(|shell, _, cx| {
                    // Reset to the left pane before opening each entry point.
                    while shell.state.split.panes.len() > 1 {
                        shell.state.split.close_pane(1);
                    }
                    shell.state.open_doc_in_active_pane("doc-arch");
                    match source {
                        "split" => shell.state.open_doc_in_split("doc-sync"),
                        "peek" => shell
                            .state
                            .open_peek_view_with_mode("doc-sync", Some(crate::DocViewMode::Page)),
                        _ => {}
                    }
                    cx.notify();
                });
                ui.frame();
                ui.update(|shell, window, cx| {
                    let editor = if source == "peek" {
                        shell.editor_host().peek_entity().unwrap()
                    } else {
                        active_editor(shell)
                    };
                    editor.update(cx, |view, cx| {
                        let doc_id = view.active_page_id().unwrap().to_owned();
                        let note_id = shell.state.store.get_doc(&doc_id).unwrap().note_id.clone();
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(&doc_id).unwrap();
                            let id = format!("open-{menu}-{source}");
                            add_paragraph(page, &note_id, &id, "Open target");
                            page.format_text(
                                &id,
                                "prop:text",
                                0,
                                11,
                                TextAttributes::from([("link".into(), Any::String(url.clone()))]),
                                5_001,
                            )
                            .unwrap();
                        });
                        view.dispatch_overlay(
                            OverlayEvent::SetSelection(Some(ActiveSelection::caret(
                                format!("open-{menu}-{source}"),
                                2,
                            ))),
                            window,
                            cx,
                        );
                    });
                });
                ui.frame();
                ui.click_element("overlay.link_popup.open");
                ui.frame();
                ui.update(|shell, window, cx| {
                    assert!(!shell.state.peek_view.is_open(), "{source}");
                    let pane = shell.state.split.active();
                    assert_eq!(pane.active_route().doc_id(), Some("doc-arch"), "{source}");
                    assert_eq!(pane.active_mode(), crate::DocViewMode::Page, "{source}");
                    let editor = active_editor(shell);
                    let view = editor.read(cx);
                    assert_eq!(
                        view.block_selection(),
                        ["link-first", "link-second"],
                        "{source}"
                    );
                    assert!(view.scroll_offset() > 0.0, "{source}");
                    let (origin, _) = view.canvas_rect(window);
                    let frame = window.frame_snapshot();
                    let pane = shell.state.split.active_pane;
                    let first =
                        frame.elements[&format!("pane.{pane}/page.block.link-first")].bounds;
                    assert!(
                        (first.y - f32::from(origin.y) - 24.0).abs() <= 1.0,
                        "{source}: {first:?}"
                    );
                    assert!(
                        frame.elements.contains_key("page.block.link-second"),
                        "{source}"
                    );
                });
            }
            // The next menu starts in the revealed document in the left pane.
            ui.update(|shell, _, cx| {
                shell.state.split.focus_pane(0);
                shell.state.open_doc_in_active_pane("doc-arch");
                active_editor(shell).update(cx, |view, _| view.set_web_desktop_link_mode(true));
                cx.notify();
            });
            ui.frame();
        }
    }

    #[test]
    fn locked_pane_renders_without_readonly_flip_or_extra_notify() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
        hw.request_frame();
        platform.run_until_parked();

        let editor = app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let pane = shell.state.split.active();
                let doc_id = pane.active_route().doc_id().unwrap().to_owned();
                let editor = shell.editor_host.pane_entity(pane.id).unwrap();
                assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, &doc_id));
                cx.notify();
                editor
            })
            .unwrap()
        });

        let saw_false = std::rc::Rc::new(std::cell::Cell::new(false));
        let notifications = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let _obs = {
            let saw_false = saw_false.clone();
            let notifications = notifications.clone();
            app.update(|cx| {
                cx.observe(&editor, move |entity, cx| {
                    let view = entity.read(cx);
                    notifications.set(notifications.get() + 1);
                    if !view.page_readonly() || !view.edgeless_readonly() {
                        saw_false.set(true);
                    }
                })
            })
        };

        hw.request_frame();
        platform.run_until_parked();
        let after_first = notifications.get();
        assert!(!saw_false.get());
        app.update(|cx| {
            let view = editor.read(cx);
            assert!(view.page_readonly());
            assert!(view.edgeless_readonly());
        });

        // Second render frame must keep readonly=true with zero false->true flips or notifies.
        app.update(|cx| wh.update(cx, |_, _, cx| cx.notify()).unwrap());
        hw.request_frame();
        platform.run_until_parked();
        assert!(!saw_false.get());
        assert_eq!(notifications.get(), after_first);
        app.update(|cx| {
            let view = editor.read(cx);
            assert!(view.page_readonly());
            assert!(view.edgeless_readonly());
        });
    }

    #[test]
    fn peek_view_mounts_readonly_when_doc_is_not_editable() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::CanonicalOrigin;

        use crate::cloud::{AccountScope, CloudBinding};
        use crate::doc_store::{PendingUpdates, WorkspaceKind};

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        state.open_peek_view("doc-sync");
        let (platform, app, wh, hw) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let scope = AccountScope {
                    origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    user_id: "user-ro".into(),
                };
                let ws_id = shell.state.store.active_workspace().id.clone();
                let session = Arc::new(Mutex::new(
                    WorkspaceSession::new(&ws_id, "user-ro", 1, HostKind::Native, "", "", 1_000)
                        .unwrap(),
                ));
                let editor_updates = PendingUpdates::default();
                shell.cloud.binding = Some(CloudBinding {
                    scope: scope.clone(),
                    remote_id: "remote-ro".into(),
                    shell_id: ws_id,
                    session,
                    editor_updates,
                    doc_id: None,
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                shell
                    .cloud
                    .set_workspace_write_fenced(scope, "remote-ro".into(), true);
                assert!(!shell.can_edit_doc("doc-sync"));
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            wh.update(cx, |shell, _, cx| {
                let peek = shell.editor_host.peek_entity().unwrap();
                let view = peek.read(cx);
                assert!(view.page_readonly());
                assert!(view.edgeless_readonly());
            })
            .unwrap();
        });
    }
}
