//! Load and edit the active mobile page in `PlaygroundView` and write its CRDT updates back.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use affine_client::{
    InsertedMediaBlock, PickedMediaInput, PickedMediaKind, Scope, prepare_ingested_blob,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    block_flow::EditorTypography,
};
use ui::{Context, Entity, Window, prelude::*};
use ui_tokens::ThemeMode;

use super::media_ingest::PreparedMedia;
use super::page_content::{page_session, state_vector, sync_playground_edits_back, toc_entries};
use super::page_directory::{
    MobileDirShared, MobileShellDocDirectory, ScopedCreatedDoc, drain_editor_events,
    sync_directory_snapshot,
};
use crate::{
    editor_awareness::PageAwareness,
    shell_actions::try_workspace_bridge,
    state::{DocMode, MobileAppState, MobileSheet},
};

/// Write gates of the embedded editor: `page` gates Page text and Database edits, `edgeless`
/// gates Edgeless authoring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct EditorGates {
    pub page: bool,
    pub edgeless: bool,
}

/// Selection UI that a native host draws over the embedded editor. Web and tests keep the
/// default, where the GPU editor draws all of it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NativeSelectionUi {
    /// The host shows the system selection handles, magnifier, and edit menu.
    pub native_selection_ui: bool,
    /// The host also draws the caret and the selection highlight (iOS `UITextInteraction`).
    pub native_suppresses_gpu_caret_and_selection: bool,
}

/// Create the embedded `Entity<PlaygroundView>` configured for the mobile shell.
pub(super) fn create_mobile_playground(
    (theme, locale): (ThemeMode, ui_i18n::Locale),
    form_factor: FormFactor,
    mode: PlaygroundMode,
    gates: EditorGates,
    selection_ui: NativeSelectionUi,
    scope: Scope,
    host_manages_blobs: bool,
    shared: Rc<RefCell<MobileDirShared>>,
    cx: &mut Context<super::MobileShellView>,
) -> Entity<PlaygroundView> {
    let mut options = PlaygroundOptions::for_form_factor(form_factor);
    options.theme = if theme == ThemeMode::Dark {
        PlaygroundTheme::Dark
    } else {
        PlaygroundTheme::Light
    };
    options.mode = mode;
    options.locale = locale;
    options.hide_chrome = true;
    options.page_readonly = gates.page;
    options.edgeless_readonly = gates.edgeless;
    options.database_readonly = gates.page;
    options.native_selection_ui = selection_ui.native_selection_ui;
    options.native_suppresses_gpu_caret_and_selection =
        selection_ui.native_suppresses_gpu_caret_and_selection;
    options.host_manages_blobs = host_manages_blobs;

    let (shell, open_shared) = (cx.weak_entity(), shared.clone());
    cx.new(|cx| {
        let mut pv = PlaygroundView::with_options(options, cx);
        pv.set_doc_directory(Box::new(MobileShellDocDirectory::new(shared)));
        super::mentions::bind_mention_handler(&mut pv, &shell, &open_shared);
        super::link_preview::bind_editor_link_preview_handler(&mut pv, &shell);
        super::page_directory::bind_open_doc_events(&mut pv, &shell, open_shared);
        super::notices::bind_editor_notices(&mut pv, scope, shell, cx);
        pv
    })
}

struct DirectorySnapshot {
    workspace_id: String,
    docs_rev: u64,
    bulk_rev: u64,
    locale: crate::Locale,
    today: String,
}

/// Encapsulates `MobileShellView`'s embedded `PlaygroundView` entity and incremental CRDT sync
/// bookkeeping (`encode_diff_v1` via state vector, zero whole-doc rebuild on remote updates).
#[derive(Default)]
pub(crate) struct EmbeddedPageEditor {
    entity: Option<Entity<PlaygroundView>>,
    pub(crate) dir: Rc<RefCell<MobileDirShared>>,
    pub(super) mentions: super::mentions::MobileMentions,
    loaded_doc: Option<(Scope, String)>,
    /// The page of the route has no content to show, so the editor of the page before it hides.
    waiting: bool,
    /// The last content without a page root, so frames do not decode it again.
    rejected: Option<(Scope, String, u64)>,
    /// CRDT cache revision of the loaded document that the editor content already contains.
    synced_crdt_rev: Option<u64>,
    dir_snapshot: Option<DirectorySnapshot>,
    last_seen_view_sv: Vec<u8>,
    pub(super) last_doc_rev: u64,
    /// Gates last applied to the editor; `None` until the first sync of a new editor.
    applied_gates: Option<EditorGates>,
    selection_ui: NativeSelectionUi,
    syncing: Rc<Cell<bool>>,
    last_synced_mode: Rc<Cell<Option<PlaygroundMode>>>,
    _observer: Option<ui::Subscription>,
    awareness: PageAwareness,
    pub(crate) blob_bridge: Option<std::sync::Weak<std::sync::Mutex<crate::MobileWorkspaceBridge>>>,
}

#[cfg(not(target_family = "wasm"))]
impl super::MobileShellView {
    pub(crate) fn set_editor_awareness_workspace(
        &mut self,
        workspace: Option<(
            affine_client::space_sync::AwarenessWorkspace,
            affine_client::doc_sync::SyncWake,
        )>,
    ) {
        self.page_editor.awareness = PageAwareness {
            workspace: workspace.map(|(workspace, wake)| {
                (self.state.active_workspace().scope.clone(), workspace, wake)
            }),
            doc_id: None,
        };
    }

    pub(crate) fn release_hidden_editor_awareness(&mut self, cx: &mut Context<Self>) {
        let doc = self.page_editor.awareness.doc_id.as_deref();
        if doc.is_some()
            && (self.public_view.is_some() || doc != self.state.page_doc_id())
            && let Some(editor) = &self.page_editor.entity
        {
            editor.update(cx, PlaygroundView::clear_embedded_awareness);
            self.page_editor.awareness.doc_id = None;
        }
    }
}

impl EmbeddedPageEditor {
    pub(super) fn entity(&self) -> Option<&Entity<PlaygroundView>> {
        self.entity.as_ref().filter(|_| !self.waiting)
    }

    pub(super) fn mounted(&self) -> Option<&Entity<PlaygroundView>> {
        self.entity.as_ref()
    }

    /// Use `selection_ui` from the next sync on. The options of an editor are fixed when it is
    /// made, so a change drops the current editor.
    pub(super) fn set_selection_ui(&mut self, selection_ui: NativeSelectionUi) {
        if self.selection_ui != selection_ui {
            self.selection_ui = selection_ui;
            self.drop_editor();
        }
    }

    fn drop_editor(&mut self) {
        self.entity = None;
        self._observer = None;
        self.loaded_doc = None;
        self.applied_gates = None;
        self.last_seen_view_sv.clear();
        self.last_synced_mode.set(None);
        self.awareness.doc_id = None;
    }

    pub(super) fn drain_events(
        &self,
        state: &mut MobileAppState,
        now_ms: f64,
    ) -> Vec<ScopedCreatedDoc> {
        drain_editor_events(state, &self.dir, now_ms)
    }

    /// Keep the edits of the loaded page that no sync took yet, before the editor shows another
    /// page or takes newer content of the same one.
    fn capture_local_edits(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        cx: &mut Context<super::MobileShellView>,
    ) {
        let (Some((scope, loaded)), Some(entity)) = (&self.loaded_doc, self.entity.clone()) else {
            return;
        };
        let ws = state.active_workspace();
        if entity.read(cx).doc_rev() == self.last_doc_rev
            || self.synced_crdt_rev.is_none()
            || scope != &ws.scope
            || ws.doc(loaded).is_none()
            || state.page_readonly(loaded)
        {
            return;
        }
        let cached = ws.doc_crdt_revision(loaded);
        let newer = cached.is_some() && cached != self.synced_crdt_rev;
        if loaded == doc_id && !newer {
            return;
        }
        let loaded = loaded.clone();
        self.syncing.set(true);
        if newer && let Some(update) = ws.doc_crdt_updates().get(&loaded) {
            entity.update(cx, |pv, cx| {
                pv.edit_document(cx, |doc| {
                    if let Ok(page) = doc.workspace.ensure_page(&loaded) {
                        let _ = page.apply_remote_update_v1(update);
                    }
                });
            });
        }
        let pv = entity.read(cx);
        self.synced_crdt_rev = sync_playground_edits_back(state, &loaded, pv);
        self.last_seen_view_sv = state_vector(pv, &loaded);
        self.last_doc_rev = pv.doc_rev();
        self.syncing.set(false);
    }

    /// Show page `doc_id` in the editor. A page of a store shows only its stored content:
    /// without a content that has a page root there is no editor.
    pub(super) fn sync(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        content_w: f32,
        window: &mut Window,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let resolved_theme = state.resolved_theme();
        self.capture_local_edits(state, doc_id, cx);
        self.waiting = true;
        state.doc_by_id(doc_id)?;
        let ws = state.active_workspace();
        let crdt_rev = ws.doc_crdt_revision(doc_id);
        let is_loaded = (self.loaded_doc.as_ref())
            .is_some_and(|(scope, id)| scope == &ws.scope && id == doc_id);
        if !is_loaded && ws.store_backed && crdt_rev.is_none()
            || self.rejected.as_ref().is_some_and(|(scope, id, rev)| {
                scope == &ws.scope && id == doc_id && Some(*rev) == crdt_rev
            })
        {
            return None;
        }
        let page = state.page_readonly(doc_id);
        let gates = EditorGates {
            page,
            edgeless: page || !state.settings.enable_mobile_edgeless_editing,
        };
        let mode = match state.page_view_mode(doc_id) {
            DocMode::Page => PlaygroundMode::Page,
            DocMode::Edgeless => PlaygroundMode::Edgeless,
        };
        let reveal = state.take_page_reveal(doc_id);
        let ws = state.active_workspace();
        let scope = ws.scope.clone();
        let (ws_id, docs_rev, bulk_rev, locale) = (
            ws.scope.workspace_id.as_str(),
            ws.docs_revision(),
            ws.doc_bulk_revision(),
            state.locale(),
        );
        let snapshot = self.dir_snapshot.as_ref().filter(|snapshot| {
            snapshot.workspace_id == ws_id
                && snapshot.bulk_rev == bulk_rev
                && snapshot.locale == locale
                && snapshot.today == state.today_date
        });
        let display_changed = if snapshot.is_none_or(|snapshot| snapshot.docs_rev != docs_rev) {
            let since = snapshot.map(|snapshot| (snapshot.docs_rev, snapshot.bulk_rev));
            let changed = sync_directory_snapshot(state, &self.dir, since);
            self.dir_snapshot = Some(DirectorySnapshot {
                workspace_id: ws_id.to_owned(),
                docs_rev,
                bulk_rev,
                locale,
                today: state.today_date.clone(),
            });
            changed
        } else {
            false
        };

        let form_factor = if content_w >= 720.0 {
            FormFactor::Tablet
        } else {
            FormFactor::Phone
        };
        if self
            .entity
            .as_ref()
            .is_some_and(|e| e.read(cx).form_factor() != form_factor)
            || self
                .loaded_doc
                .as_ref()
                .is_some_and(|(scope, _)| scope != &ws.scope)
        {
            self.drop_editor();
        }

        let entity = if let Some(existing) = self.entity.clone() {
            existing
        } else {
            let created = create_mobile_playground(
                (resolved_theme, locale),
                form_factor,
                mode,
                gates,
                self.selection_ui,
                scope,
                ws.summary.is_cloud,
                self.dir.clone(),
                cx,
            );
            let syncing_obs = self.syncing.clone();
            let last_mode_obs = self.last_synced_mode.clone();
            let sub = cx.observe(
                &created,
                move |shell: &mut super::MobileShellView, editor, cx| {
                    if syncing_obs.get() {
                        return;
                    }
                    shell.follow_keyboard_toolbar(&editor, cx);
                    shell.sync_inline_mentions(cx);
                    let crate::state::MobileRoute::Page(active_doc_id) = shell.state.route.clone()
                    else {
                        return;
                    };
                    let (matches_active, view_mode) = {
                        let pv = editor.read(cx);
                        (
                            pv.active_page_id() == Some(active_doc_id.as_str()),
                            pv.mode(),
                        )
                    };
                    if !matches_active {
                        return;
                    }
                    if last_mode_obs.replace(Some(view_mode)) != Some(view_mode) {
                        let next = match view_mode {
                            PlaygroundMode::Page => DocMode::Page,
                            PlaygroundMode::Edgeless => DocMode::Edgeless,
                        };
                        if shell.state.page_view_mode(&active_doc_id) != next {
                            let now_ms = shell.now_ms(cx);
                            shell.state.set_page_view_mode(&active_doc_id, next, now_ms);
                            cx.notify();
                        }
                    }
                    if shell.state.page_readonly(&active_doc_id) {
                        return;
                    }
                    let pv = editor.read(cx);
                    let rev = pv.doc_rev();
                    if rev == shell.page_editor.last_doc_rev {
                        return;
                    }
                    syncing_obs.set(true);
                    let prev_sv = &shell.page_editor.last_seen_view_sv;
                    let (maybe_diff, next_sv) = pv
                        .document()
                        .workspace
                        .page(&active_doc_id)
                        .map_or((None, None), |page| {
                            let diff = if prev_sv.is_empty() {
                                page.encode_update_v1().ok()
                            } else {
                                page.encode_diff_v1(prev_sv).ok()
                            };
                            let sv = page.encode_state_vector_v1().ok();
                            (diff, sv)
                        });
                    if let Some(sv) = next_sv {
                        shell.page_editor.last_seen_view_sv = sv;
                    }
                    let crdt_rev = sync_playground_edits_back(&mut shell.state, &active_doc_id, pv);
                    let ui_now_ms = shell.now_ms(cx);
                    let now_ms = shell.doc_edit_time_ms(ui_now_ms);
                    // While a tick holds the session, or before it holds the page, the shell cache
                    // keeps the edit for the next tick.
                    if let Some(shared) = &shell.workspace_bridge
                        && let Ok(mut bridge) = try_workspace_bridge(shared)
                        && bridge.can_write_active_doc(
                            &shell.state,
                            shell.state.active_workspace_id(),
                            &active_doc_id,
                        )
                        && bridge.session().is_doc_loaded(&active_doc_id)
                    {
                        let _ = if let Some(diff) = maybe_diff.as_deref() {
                            bridge.merge_local_doc_diff(&active_doc_id, diff, now_ms)
                        } else {
                            bridge.sync_from_state(&shell.state, now_ms).map(|n| n > 0)
                        };
                    }
                    shell.page_editor.synced_crdt_rev = crdt_rev;
                    shell.page_editor.last_doc_rev = rev;
                    syncing_obs.set(false);
                    shell.sync_inline_mentions(cx);
                    cx.notify();
                },
            );
            self.entity = Some(created.clone());
            self._observer = Some(sub);
            created
        };

        let pg_theme = match resolved_theme {
            ThemeMode::Light => PlaygroundTheme::Light,
            ThemeMode::Dark => PlaygroundTheme::Dark,
        };
        let reverted =
            state.page_readonly(doc_id) && entity.read(cx).doc_rev() != self.last_doc_rev;
        let ws = state.active_workspace();
        let crdt_rev = ws.doc_crdt_revision(doc_id);
        let hydrated = self.synced_crdt_rev.is_none() && crdt_rev.is_some();
        let switched_doc = reverted
            || hydrated
            || self
                .loaded_doc
                .as_ref()
                .is_none_or(|(scope, id)| scope != &ws.scope || id != doc_id);
        let remote_changed =
            !switched_doc && crdt_rev.is_some() && crdt_rev != self.synced_crdt_rev;
        if switched_doc {
            crate::MobileWorkspaceBridge::prewarm_doc_off_lock(
                self.blob_bridge.as_ref(),
                state.active_workspace_mut(),
                doc_id,
                true,
            );
        }
        let ws = state.active_workspace();
        let session = if switched_doc {
            let doc = ws.doc(doc_id)?;
            let update = ws.doc_crdt_updates().get(doc_id).map(Vec::as_slice);
            let client_id = entity.read(cx).document().awareness.local_client_id();
            let session = page_session(client_id, &ws.scope.workspace_id, doc, update);
            if session.is_none() {
                self.rejected = crdt_rev.map(|rev| (ws.scope.clone(), doc_id.to_owned(), rev));
                return None;
            }
            session
        } else {
            None
        };
        self.waiting = false;
        let directory_only = display_changed && entity.read(cx).doc_rev() == self.last_doc_rev;

        self.syncing.set(true);
        self.last_synced_mode.set(Some(mode));
        let editor_font_style = state.settings.editor_font_style;
        let (doc_rev, next_sv) = entity.update(cx, |pv, cx| {
            pv.set_theme(pg_theme, cx);
            pv.set_locale(locale, cx);
            pv.set_mode_immediate(mode, cx);
            if pv.editor_font_style() != editor_font_style {
                if let Some(family) = crate::page_serif_family(cx, editor_font_style) {
                    let typography =
                        EditorTypography::new(editor_font_style, pv.editor_font_size())
                            .with_serif_family(family.into());
                    pv.set_editor_typography(typography, cx);
                } else {
                    pv.set_editor_font_style(editor_font_style, cx);
                }
            }
            if self.applied_gates != Some(gates) {
                pv.set_page_readonly(gates.page, cx);
                pv.set_readonly_immediate(gates.page, cx);
                pv.set_edgeless_readonly(gates.edgeless, window, cx);
                self.applied_gates = Some(gates);
            }
            let crdt_update = ws.doc_crdt_updates().get(doc_id).map(Vec::as_slice);
            if let Some(session) = session {
                pv.edit_document(cx, |doc_state| {
                    doc_state.workspace = session;
                    crate::MobileWorkspaceBridge::sync_doc_local_blobs(doc_state, doc_id, ws);
                });
                pv.set_active_page_id(doc_id, cx);
            } else if remote_changed && let Some(update) = crdt_update {
                // Apply remote/bridge CRDT updates incrementally without replacing the session
                // or wiping the user's undo stack.
                pv.edit_document(cx, |doc_state| {
                    if let Ok(page) = doc_state.workspace.ensure_page(doc_id) {
                        let _ = page.apply_remote_update_v1(update);
                    }
                });
            } else if display_changed {
                // Run a layout pass. Block fingerprints reuse bodies whose links did not change.
                pv.edit_document(cx, |_| ());
            }
            if let Some(reveal) = reveal {
                reveal.apply(pv, cx);
            }
            self.awareness.sync(state, doc_id, pv, cx);
            let doc_rev = pv.doc_rev();
            // The state vector only changes together with the document revision.
            let next_sv = (switched_doc
                || remote_changed
                || (!directory_only && doc_rev != self.last_doc_rev))
                .then(|| state_vector(pv, doc_id));
            (doc_rev, next_sv)
        });
        if switched_doc || remote_changed {
            super::mentions::defer_mention_sync(cx);
            self.loaded_doc = Some((ws.scope.clone(), doc_id.to_string()));
            self.synced_crdt_rev = crdt_rev;
            self.last_seen_view_sv = next_sv.unwrap_or_default();
            self.last_doc_rev = doc_rev;
        } else if directory_only {
            self.last_doc_rev = doc_rev;
        } else if doc_rev != self.last_doc_rev {
            self.synced_crdt_rev = sync_playground_edits_back(state, doc_id, entity.read(cx));
            if let Some(sv) = next_sv {
                self.last_seen_view_sv = sv;
            }
            self.last_doc_rev = doc_rev;
        }
        self.syncing.set(false);
        let pv = entity.read(cx);
        if state.active_sheet == MobileSheet::Toc && pv.mode() == PlaygroundMode::Page {
            let session = &mut state.page_session;
            if switched_doc
                || session
                    .toc_key
                    .as_ref()
                    .is_none_or(|(id, rev)| id != doc_id || *rev != doc_rev)
            {
                session.toc = toc_entries(pv);
                session.toc_key = Some((doc_id.to_owned(), doc_rev));
            } else {
                let active = pv.active_outline_heading();
                for entry in &mut session.toc {
                    entry.active = entry.heading.as_deref() == active;
                }
            }
        }
        Some(entity)
    }

    pub(super) fn media_editor(
        &self,
        state: &MobileAppState,
        doc_id: &str,
        cx: &ui::App,
    ) -> Option<Entity<PlaygroundView>> {
        let (scope, page) = self.loaded_doc.as_ref()?;
        if scope != &state.active_workspace().scope || page != doc_id || state.page_readonly(doc_id)
        {
            return None;
        }
        let editor = self.entity.as_ref()?;
        let view = editor.read(cx);
        (!view.page_readonly()
            && view.active_page_id() == Some(doc_id)
            && view.document().workspace.page(doc_id).is_some())
        .then(|| editor.clone())
    }

    pub(super) fn ingest_media(
        &mut self,
        state: &mut MobileAppState,
        input: &PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<InsertedMediaBlock> {
        let doc_id = state.page_doc_id()?.to_owned();
        let editor = self.media_editor(state, &doc_id, cx)?;
        let record = prepare_ingested_blob(input, now_ms).ok()?;
        let media = PreparedMedia {
            record,
            cache: Some(Arc::new(input.bytes.clone())),
            caption: input.caption.clone(),
            replace: None,
        };
        self.insert_media(state, editor, media, block_id, cx)
    }

    pub(super) fn insert_media(
        &mut self,
        state: &mut MobileAppState,
        editor: Entity<PlaygroundView>,
        media: PreparedMedia,
        block_id: &str,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<InsertedMediaBlock> {
        let doc_id = state.page_doc_id()?.to_owned();
        self.syncing.set(true);
        let inserted = editor.update(cx, |pv, cx| {
            pv.edit_document(cx, |doc| {
                let page = doc.workspace.page_mut(&doc_id)?;
                let inserted = media.insert_block(page, block_id)?;
                if let Some(bytes) = &media.cache
                    && (media.record.kind == PickedMediaKind::Image || media.replace.is_some())
                {
                    doc.blobs
                        .insert(media.record.key.clone(), Arc::clone(bytes));
                }
                Some(inserted)
            })
        });
        self.syncing.set(false);
        let inserted = inserted?;
        let pv = editor.read(cx);
        if let Some(bytes) = media.cache {
            let record = &media.record;
            state
                .active_workspace_mut()
                .put_local_blob(&record.key, &record.mime_type, bytes);
        }
        self.synced_crdt_rev = sync_playground_edits_back(state, &doc_id, pv);
        self.last_seen_view_sv = state_vector(pv, &doc_id);
        self.last_doc_rev = pv.doc_rev();
        cx.notify();
        Some(inserted)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use affine_client::{DirectKind, Origin};
    use playground::directory::{DocQueryRequest, EditorDocId, WorkspaceDocDirectory};
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        prelude::*, px, size,
    };
    use ui_tokens::ThemeMode;

    use super::MobileShellDocDirectory;
    use crate::{Locale, MobileDocRecord, MobileShellView, seed_showcase_state};

    #[derive(Clone, Copy)]
    enum Step {
        Open(usize, &'static str),
        Edit(&'static str, fn(&mut MobileDocRecord)),
    }

    fn retitle(doc: &mut MobileDocRecord) {
        doc.title.push_str(" v2");
    }

    fn trash(doc: &mut MobileDocRecord) {
        doc.trashed = true;
    }

    fn touch(doc: &mut MobileDocRecord) {
        doc.body_preview.push('!');
    }

    /// `(title, preview title)` of every document the editor directory lists, by id.
    type Listing = BTreeMap<String, (String, String)>;

    fn listing_of(v: &MobileShellView) -> (Listing, Vec<(String, bool)>) {
        let dir = MobileShellDocDirectory::new(v.page_editor.dir.clone());
        let page = dir
            .query_linked_docs(&DocQueryRequest::new("", 1_000))
            .expect("query editor directory");
        let previews = |id: &str| dir.doc_preview(&EditorDocId::new(id)).map(|p| p.title);
        let listed = page
            .items
            .iter()
            .map(|m| {
                let id = m.doc.id.as_str().to_string();
                let preview = previews(&id).unwrap_or_default();
                (id, (m.doc.title.clone(), preview))
            })
            .collect();
        let any_ids = v.state.workspace_store.iter().flat_map(|ws| ws.docs());
        let has_preview = any_ids
            .map(|d| (d.id.clone(), previews(&d.id).is_some()))
            .collect();
        (listed, has_preview)
    }

    fn expected_of(v: &MobileShellView) -> (Listing, Vec<(String, bool)>) {
        let locale = v.state.locale();
        let ws = v.state.active_workspace();
        // A trashed document keeps its preview, so a reference shows its title.
        let active = |id: &str| ws.doc(id).is_some();
        let listed = ws
            .docs()
            .iter()
            .filter(|d| !d.trashed)
            .map(|d| {
                (
                    d.id.clone(),
                    (d.display_title(locale), d.display_title(locale)),
                )
            })
            .collect();
        let any_ids = v.state.workspace_store.iter().flat_map(|ws| ws.docs());
        let has_preview = any_ids.map(|d| (d.id.clone(), active(&d.id))).collect();
        (listed, has_preview)
    }

    #[test]
    fn editor_directory_lists_active_docs_and_previews_every_doc_of_current_workspace() {
        use Step::*;
        let cases: &[(&str, bool, &[Step])] = &[
            (
                "personal then primary",
                false,
                &[Open(1, "doc-personal-1"), Open(0, "doc-arch")],
            ),
            (
                "edited primary then personal",
                false,
                &[
                    Open(0, "doc-arch"),
                    Edit("doc-sync", retitle),
                    Open(1, "doc-personal-1"),
                ],
            ),
            (
                "edited primary, personal, primary",
                false,
                &[
                    Open(0, "doc-arch"),
                    Edit("doc-sync", retitle),
                    Open(1, "doc-personal-2"),
                    Open(0, "doc-journal"),
                    Edit("doc-journal", retitle),
                ],
            ),
            (
                "same doc id in both workspaces",
                true,
                &[
                    Open(0, "doc-arch"),
                    Open(1, "doc-arch"),
                    Open(0, "doc-sync"),
                ],
            ),
            (
                "trash and trashed edits",
                false,
                &[
                    Open(0, "doc-arch"),
                    Edit("doc-sync", trash),
                    Edit("doc-trash", touch),
                ],
            ),
        ];
        for (name, collide, steps) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
            if *collide {
                let personal = &mut state.workspace_store[1];
                let mut twin: MobileDocRecord = personal.docs()[0].clone();
                twin.id = "doc-arch".into();
                twin.title = "Personal Arch".into();
                personal.docs_mut().push(twin);
            }
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
            let handle_out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, move |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .expect("open headless window");
                *handle_out.borrow_mut() = Some(win);
            });
            let window = handle.borrow_mut().take().expect("window handle");
            let headless = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            for (at, step) in steps.iter().enumerate() {
                app.update(|cx| {
                    window.update(cx, |v, _, cx| {
                        match *step {
                            Open(idx, id) => {
                                v.state.select_workspace(idx, 0.0);
                                v.state.open_doc(id, Origin::Direct(DirectKind::AllDocs));
                            }
                            Edit(id, edit) => {
                                edit(v.state.active_workspace_mut().doc_mut(id).expect("doc"))
                            }
                        }
                        cx.notify();
                    })
                })
                .expect("apply step");
                platform.run_until_parked();
                headless.request_frame();
                let (actual, expected) = app
                    .update(|cx| window.update(cx, |v, _, _| (listing_of(v), expected_of(v))))
                    .expect("read directory");
                assert_eq!(actual, expected, "{name}: after step {at}");
            }
        }
    }

    /// The shell of `state` in a 390 x 844 headless window, after its first frame.
    fn mount(
        state: crate::MobileAppState,
    ) -> (
        Rc<HeadlessPlatform>,
        ui::ApplicationHandle,
        WindowHandle<MobileShellView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register mobile fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            let win = cx
                .open_window(options, move |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .expect("open headless window");
            *handle_out.borrow_mut() = Some(win);
        });
        let window = handle.borrow_mut().take().expect("window handle");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        headless.request_frame();
        (platform, app, window, headless)
    }

    #[test]
    fn mobile_editor_uses_workspace_image_bytes_and_leaves_missing_blobs_empty() {
        use affine_client::blob_ingest::BlobUploadState;
        use affine_store::blob::compute_blob_key;

        use crate::state::MobileDocBlock;

        let bytes = b"\x89PNG\r\n\x1a\n fixture".to_vec();
        let key = compute_blob_key(&bytes);
        for available in [false, true] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let workspace = state.active_workspace_mut();
            let doc = workspace.doc_mut("doc-arch").expect("fixture page");
            doc.blocks = vec![MobileDocBlock::Image {
                id: "image-1".into(),
                blob_key: key.clone(),
                caption: String::new(),
                width: 64,
                height: 48,
                byte_size: bytes.len(),
                mime_type: "image/png".into(),
                upload_state: BlobUploadState::Uploaded,
            }];
            if available {
                workspace.put_local_blob(&key, "image/png", bytes.clone());
            }
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            let (_platform, app, window, _headless) = mount(state);
            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    let editor = shell.page_editor.entity().expect("open editor").read(cx);
                    let actual = editor.document().blobs.get(&key);
                    assert_eq!(
                        actual.map(|blob| blob.as_slice()),
                        available.then_some(bytes.as_slice())
                    );
                })
            })
            .expect("read the editor blobs");
        }
    }

    #[test]
    fn shell_locale_sets_the_locale_of_the_page_editor() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        let (platform, app, window, headless) = mount(state);
        for locale in [Locale::En, Locale::ZhHans, Locale::Ar, Locale::En] {
            app.update(|cx| {
                window.update(cx, |v, _, cx| {
                    v.state.settings.locale = locale;
                    cx.notify();
                })
            })
            .expect("set the shell locale");
            platform.run_until_parked();
            headless.request_frame();
            let actual = app
                .update(|cx| {
                    window.update(cx, |v, _, cx| {
                        v.page_editor
                            .entity()
                            .expect("mounted editor")
                            .read(cx)
                            .locale()
                    })
                })
                .expect("read the editor locale");
            assert_eq!(actual, locale);
        }
    }

    #[test]
    fn settings_font_style_syncs_playground_editor_typography() {
        use playground::EditorFontStyle::{Mono, Sans, Serif};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        let (platform, app, window, headless) = mount(state);

        for (expected, next_option) in [
            (Sans, "mobile.sheet.setting.font_style.serif"),
            (Serif, "mobile.sheet.setting.font_style.mono"),
            (Mono, "mobile.sheet.setting.font_style.sans"),
            (Sans, "mobile.sheet.setting.font_style.sans"),
        ] {
            headless.request_frame();
            let actual = app
                .update(|cx| {
                    window.update(cx, |v, _, cx| {
                        v.page_editor
                            .entity()
                            .expect("mounted editor")
                            .read(cx)
                            .editor_font_style()
                    })
                })
                .expect("read editor font style");
            assert_eq!(actual, expected);
            app.update(|cx| {
                window.update(cx, |v, _, cx| {
                    v.state
                        .activate_setting(crate::state::SettingsGroupId::FontStyle, 10.0);
                    assert!(v.state.select_setting_picker_option(
                        crate::state::SettingPickerKind::FontStyle,
                        next_option,
                        20.0,
                    ));
                    cx.notify();
                })
            })
            .expect("select font style");
            platform.run_until_parked();
        }
    }

    #[test]
    fn page_serif_font_uses_one_load_for_all_editors_and_shapes_title_and_body() {
        use std::cell::Cell;

        use playground::{EditorFontStyle::*, PlaygroundView, block_flow::FlowKind};
        use ui_tokens::{FONT_CODE, FONT_SANS};

        thread_local! {
            static LOADS: Cell<u32> = const { Cell::new(0) };
        }

        for (loader, serif, changes_width) in [
            (
                (|_| {
                    LOADS.set(LOADS.get() + 1);
                    "Source Serif 4"
                }) as fn(&ui::TextSystem) -> &'static str,
                "Source Serif 4",
                true,
            ),
            (
                |_: &ui::TextSystem| {
                    LOADS.set(LOADS.get() + 1);
                    FONT_SANS
                },
                FONT_SANS,
                false,
            ),
        ] {
            LOADS.set(0);
            let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let (platform, app, window, headless) = mount(state);
            app.update(|cx| {
                crate::set_page_serif_font_loader(cx, loader);
                #[cfg(not(any(
                    target_family = "wasm",
                    target_os = "ios",
                    target_os = "android"
                )))]
                PlaygroundView::register_editor_serif(cx);
                window.update(cx, |shell, _, cx| {
                    shell
                        .state
                        .open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                    cx.notify();
                })
            })
            .unwrap();

            let mut widths = Vec::new();
            for (style, family, loads, reopen) in [
                (Sans, FONT_SANS, 0, false),
                (Serif, serif, 1, false),
                (Mono, FONT_CODE, 1, false),
                (Serif, serif, 1, true),
                (Sans, FONT_SANS, 1, false),
            ] {
                app.update(|cx| {
                    crate::set_page_serif_font_loader(cx, loader);
                    window.update(cx, |shell, _, cx| {
                        if reopen {
                            shell.page_editor.drop_editor();
                        }
                        shell.state.settings.editor_font_style = style;
                        cx.notify();
                    })
                })
                .unwrap();
                platform.run_until_parked();
                headless.request_frame();

                let measured = app
                    .update(|cx| {
                        window.update(cx, |shell, _, cx| {
                            let editor = shell.page_editor.entity().unwrap().read(cx);
                            assert_eq!(editor.editor_font_style(), style);
                            assert_eq!(editor.editor_font_family().as_ref(), family);
                            let layout = editor.flow_layout().unwrap();
                            [
                                FlowKind::Title,
                                FlowKind::Paragraph(
                                    blocksuite_playground_doc::schema::ParagraphType::Text,
                                ),
                            ]
                            .map(|kind| {
                                layout
                                    .blocks
                                    .iter()
                                    .find(|block| block.body.kind == kind)
                                    .unwrap()
                                    .body
                                    .text
                                    .as_ref()
                                    .unwrap()
                                    .layout
                                    .natural_width()
                            })
                        })
                    })
                    .unwrap();
                assert_eq!(LOADS.get(), loads);
                widths.push(measured);
            }

            for column in 0..2 {
                assert_eq!(widths[0][column], widths[4][column]);
                assert_eq!(widths[1][column], widths[3][column]);
                assert_ne!(widths[1][column], widths[2][column]);
                assert_eq!(widths[0][column] != widths[1][column], changes_width);
            }
            eprintln!(
                "{serif}: title and body widths in Sans, Serif, Mono, Serif, Sans: {widths:?}"
            );
        }
    }

    #[test]
    fn edgeless_note_view_in_page_syncs_mobile_mode_across_click_touch_readonly_and_immersive() {
        use playground::PlaygroundMode;
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase};

        use crate::state::{DocMode, MobileDocBlock, MobileRoute};

        let cases = [
            (
                "click_default_edgeless_readonly",
                false,
                false,
                false,
                false,
            ),
            ("touch_default_edgeless_readonly", true, false, false, false),
            ("touch_page_readonly", true, true, false, false),
            (
                "click_writable_landscape_immersive",
                false,
                false,
                true,
                true,
            ),
        ];

        for (name, use_touch, page_readonly, edgeless_editing, landscape) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-10");
            state.settings.enable_mobile_edgeless_editing = edgeless_editing;
            {
                let ws = state.active_workspace_mut();
                if page_readonly {
                    ws.catalog_read_only = true;
                }
                let doc = ws.doc_mut("doc-arch").expect("fixture doc");
                doc.primary_mode = DocMode::Edgeless;
                doc.blocks = vec![MobileDocBlock::Paragraph {
                    id: "note-jump-p1".into(),
                    text: "Jump into page body".into(),
                }];
            }
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            assert_eq!(state.page_readonly("doc-arch"), page_readonly, "{name}");

            let (width, height) = if landscape { (844, 390) } else { (390, 844) };
            let platform = HeadlessPlatform::new(width, height, 1.0);
            let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
            let handle_out = handle.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).expect("register mobile fonts");
                let bounds = Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(width as f32), px(height as f32)),
                );
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                };
                let win = cx
                    .open_window(options, move |_, cx| {
                        cx.new(|cx| MobileShellView::new(state, cx))
                    })
                    .expect("open headless window");
                *handle_out.borrow_mut() = Some(win);
            });
            let window = handle.borrow_mut().take().expect("window handle");
            let headless = platform
                .windows()
                .into_iter()
                .next()
                .expect("headless window");
            let pump = || {
                platform.run_until_parked();
                headless.request_frame();
                platform.run_until_parked();
                headless.request_frame();
            };
            pump();

            let trigger_view_in_page = || {
                let target = app
                    .update(|cx| {
                        window.update(cx, |_, window, _| {
                            let b = window.frame_snapshot().elements
                                ["edgeless.note.note-root.header.view_in_page"]
                                .bounds;
                            point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                        })
                    })
                    .expect("read view_in_page button bounds");
                if use_touch {
                    for phase in [TouchPhase::Started, TouchPhase::Ended] {
                        headless.dispatch_input(PlatformInput::Touch(TouchEvent {
                            id: TouchId(1),
                            position: target,
                            phase,
                            ..TouchEvent::default()
                        }));
                    }
                } else {
                    headless.simulate_click(target);
                }
                pump();
            };

            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    assert_eq!(
                        shell.state.route,
                        MobileRoute::Page("doc-arch".into()),
                        "{name}"
                    );
                    assert_eq!(
                        shell.state.page_view_mode("doc-arch"),
                        DocMode::Edgeless,
                        "{name}"
                    );
                    assert_eq!(
                        shell.page_editor.entity().unwrap().read(cx).mode(),
                        PlaygroundMode::Edgeless,
                        "{name}"
                    );
                    if landscape {
                        assert!(
                            shell.state.page_chrome_hidden(width as f32, height as f32),
                            "{name}: landscape edgeless should start immersive"
                        );
                    }
                })
            })
            .expect("verify initial edgeless state");

            trigger_view_in_page();

            app.update(|cx| {
                window.update(cx, |shell, window, cx| {
                    assert_eq!(
                        shell.state.route,
                        MobileRoute::Page("doc-arch".into()),
                        "{name}"
                    );
                    assert_eq!(
                        shell.state.page_view_mode("doc-arch"),
                        DocMode::Page,
                        "{name}: shell view_mode must sync to Page"
                    );
                    assert_eq!(
                        shell.state.doc_by_id("doc-arch").unwrap().primary_mode,
                        DocMode::Edgeless,
                        "{name}: view_in_page must keep doc primary_mode unchanged"
                    );
                    assert_eq!(
                        shell.page_editor.entity().unwrap().read(cx).mode(),
                        PlaygroundMode::Page,
                        "{name}: PlaygroundView must stay in Page across shell redraws"
                    );
                    assert!(
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("page.block.note-jump-p1"),
                        "{name}: Page mode must show the first block of the note"
                    );
                    if landscape {
                        assert!(
                            !shell.state.page_chrome_hidden(width as f32, height as f32),
                            "{name}: switching to Page must exit immersive chrome"
                        );
                    }
                    // Switch back to Edgeless from the shell and verify a second view_in_page works.
                    shell
                        .state
                        .set_page_view_mode("doc-arch", DocMode::Edgeless, 100.0);
                    cx.notify();
                })
            })
            .expect("verify switched page state");
            pump();

            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    assert_eq!(
                        shell.state.page_view_mode("doc-arch"),
                        DocMode::Edgeless,
                        "{name}"
                    );
                    assert_eq!(
                        shell.page_editor.entity().unwrap().read(cx).mode(),
                        PlaygroundMode::Edgeless,
                        "{name}"
                    );
                })
            })
            .expect("verify switch back to edgeless");

            trigger_view_in_page();

            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    assert_eq!(
                        shell.state.page_view_mode("doc-arch"),
                        DocMode::Page,
                        "{name}"
                    );
                    assert_eq!(
                        shell.page_editor.entity().unwrap().read(cx).mode(),
                        PlaygroundMode::Page,
                        "{name}"
                    );
                })
            })
            .expect("verify second view_in_page switch");
        }
    }

    #[test]
    fn read_only_touch_tap_on_a_reference_opens_its_mode_or_not_found_only_in_its_workspace() {
        use playground::{
            block_flow::{FlowTextLayout, page_geometry_with_full_width},
            rich_text::DecorationKind,
        };
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase};

        use crate::state::{DocMode, MobileDocBlock, MobileRoute};

        // A tap opens the target in its workspace. A workspace switch before the shell takes
        // the tap drops it.
        for (target, mode, elements, shown, switch) in [
            (
                "doc-sync",
                "edgeless",
                &["shape-1"][..],
                Some(DocMode::Edgeless),
                false,
            ),
            ("doc-missing", "page", &[][..], None, false),
            ("doc-sync", "edgeless", &["shape-1"][..], None, true),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
            let doc = state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .expect("doc");
            doc.primary_mode = DocMode::Page;
            doc.blocks = vec![MobileDocBlock::Paragraph {
                id: "p-ref".into(),
                text: "Go  there".into(),
            }];
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            let (platform, app, window, headless) = mount(state);
            let pump = || {
                platform.run_until_parked();
                headless.request_frame();
                platform.run_until_parked();
            };
            pump();
            // The reference covers the second space of `Go  there`.
            let delta: Vec<_> = serde_json::from_value(serde_json::json!([
                { "retain": 3 },
                {
                    "retain": 1,
                    "format": { "reference": {
                        "type": "LinkedPage",
                        "pageId": target,
                        "params": { "mode": mode, "elementIds": elements },
                    } },
                },
            ]))
            .expect("reference delta");
            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    let editor = shell.page_editor.entity().expect("editor").clone();
                    editor.update(cx, |view, cx| {
                        view.edit_page(cx, move |page| {
                            page.apply_text_delta("p-ref", "prop:text", &delta, 10)
                        })
                        .expect("reference edit");
                    });
                    cx.notify();
                })
            })
            .expect("add reference");
            // The shell stores the edit before the page turns read-only.
            pump();
            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    assert!(shell.state.toggle_page_readonly());
                    cx.notify();
                })
            })
            .expect("read-only page");
            pump();
            let chip = app
                .update(|cx| {
                    window.update(cx, |shell, window, cx| {
                        let editor = shell.page_editor.entity().expect("editor").read(cx);
                        assert!(editor.page_readonly());
                        let layout = editor.flow_layout().expect("layout");
                        let block = layout.block("p-ref").expect("paragraph");
                        let text = block.body.text.as_ref().expect("text");
                        let FlowTextLayout::Rich(rich) = &text.layout else {
                            panic!("rich paragraph");
                        };
                        let chip = rich
                            .inline_decorations()
                            .iter()
                            .find(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                            .expect("reference chip");
                        let (origin, size) = editor.canvas_rect(window);
                        let column = page_geometry_with_full_width(
                            size.width.into(),
                            editor.is_current_page_full_width(),
                        );
                        point(
                            origin.x
                                + px(column.column_x + block.x + text.x)
                                + chip.bounds.center().x,
                            origin.y
                                + px(block.y + text.y - editor.scroll_offset())
                                + chip.bounds.center().y,
                        )
                    })
                })
                .expect("chip position");
            for phase in [TouchPhase::Started, TouchPhase::Ended] {
                headless.dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(1),
                    position: chip,
                    phase,
                    ..TouchEvent::default()
                }));
            }
            headless.request_frame();
            let switched = switch.then(|| {
                app.update(|cx| {
                    window.update(cx, |shell, _, cx| {
                        shell.state.select_workspace(1, 5_000.0);
                        cx.notify();
                        shell.state.route.clone()
                    })
                })
                .expect("switch workspace")
            });
            pump();
            pump();
            app.update(|cx| {
                window.update(cx, |shell, window, _| {
                    if let Some(route) = &switched {
                        assert_eq!(&shell.state.route, route, "stale tap of {target}");
                        return;
                    }
                    assert_eq!(
                        shell.state.route,
                        MobileRoute::Page(target.into()),
                        "{target}"
                    );
                    match shown {
                        Some(mode) => assert_eq!(shell.state.page_view_mode(target), mode),
                        None => assert!(
                            window
                                .frame_snapshot()
                                .elements
                                .contains_key("mobile.page.not_found"),
                            "{target}"
                        ),
                    }
                })
            })
            .expect("opened reference");
        }
    }
}
