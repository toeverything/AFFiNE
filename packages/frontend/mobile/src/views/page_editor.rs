//! Load and edit the active mobile page in `PlaygroundView` and write its CRDT updates back.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use affine_client::{
    InsertedMediaBlock, PickedMediaInput, PickedMediaKind, Scope, prepare_ingested_blob,
};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::WorkspaceSession as DocWorkspaceSession,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    block_flow::EditorTypography, room_client::DocState,
};
use ui::{Context, Entity, Window, prelude::*};
use ui_tokens::ThemeMode;

use super::media_ingest::PreparedMedia;
use super::page_directory::{
    EditorShellEvent, MobileDirShared, MobileShellDocDirectory, ScopedCreatedDoc,
    drain_editor_events, sync_directory_snapshot,
};
use crate::{
    doc_summary::doc_summary_from_snapshot,
    editor_awareness::PageAwareness,
    state::{
        DocMode, MobileAppState, MobileDocBlock, MobileDocRecord, MobileSheet, TocEntry,
        WorkspaceData,
    },
    workspace_bridge::snapshot_blocks,
};

/// Populate `DocState` from `doc` inside a real `PageDocSession` with a clean undo stack.
pub(super) fn load_doc_into_playground_state(
    doc_state: &mut DocState,
    ws_id: &str,
    doc: &MobileDocRecord,
    crdt_update: Option<&[u8]>,
) {
    let client_id = doc_state.awareness.local_client_id();
    let Ok(mut ws) = DocWorkspaceSession::new(ws_id, client_id) else {
        return;
    };
    let now_i64 = doc.updated_at_ms.max(1);
    let now_ms = now_i64 as u64;
    let _ = ws.create_page(&doc.id, &doc.title, now_i64);
    if let Ok(page) = ws.ensure_page(&doc.id) {
        if let Some(update) = crdt_update
            && !update.is_empty()
        {
            let _ = page.apply_remote_update_v1(update);
            if page.inner().client_required() {
                let Ok(next_id) = blocksuite_playground_doc::try_random_client_id() else {
                    return;
                };
                page.inner_mut().set_client(next_id);
            }
        } else {
            let _ = page.add_block(
                "page-root",
                BlockSpec::Page {
                    title: doc.title.clone(),
                },
                None,
                None,
                now_ms,
            );
            let _ = page.add_block(
                "note-root",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                now_ms,
            );
            let mut add = |id: &str, spec| {
                let _ = page.add_block(id, spec, Some("note-root"), None, now_ms);
            };
            if doc.blocks.is_empty() {
                add(
                    "body-p-0",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: doc.body_preview.clone(),
                    },
                );
            } else {
                for block in &doc.blocks {
                    match block {
                        MobileDocBlock::Paragraph { id, text } => add(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: text.clone(),
                            },
                        ),
                        MobileDocBlock::Image {
                            id,
                            blob_key,
                            caption,
                            width,
                            height,
                            byte_size,
                            ..
                        } => add(
                            id,
                            BlockSpec::SizedImage {
                                source_id: blob_key.clone(),
                                caption: caption.clone(),
                                width: f64::from(*width),
                                height: f64::from(*height),
                                xywh: None,
                                size: i64::try_from(*byte_size).unwrap_or(i64::MAX),
                            },
                        ),
                        MobileDocBlock::Attachment {
                            id,
                            blob_key,
                            name,
                            mime_type,
                            byte_size,
                            ..
                        } => add(
                            id,
                            BlockSpec::Attachment {
                                name: name.clone(),
                                size: *byte_size as i64,
                                mime_type: mime_type.clone(),
                                source_id: blob_key.clone(),
                                caption: String::new(),
                                embed: false,
                            },
                        ),
                    }
                }
            }
        }
        let history = page.undo_stack_id();
        let _ = page.inner_mut().clear_stack_history(history, true, true);
    }
    doc_state.workspace = ws;
}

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
        super::notices::bind_editor_notices(&mut pv, scope, shell, cx);
        pv.set_on_active_doc_changed(Box::new(move |doc_id| {
            open_shared
                .borrow_mut()
                .pending_events
                .push(EditorShellEvent::OpenDoc(doc_id.to_string()));
        }));
        pv
    })
}

/// Reflect edits made inside `PlaygroundView` back into `MobileAppState`:
/// persists the authoritative Yjs V1 CRDT update bytes in `WorkspaceData::doc_crdt_updates`,
/// and updates `MobileDocRecord` title/preview/blocks purely as derived read-only projections.
/// Returns the CRDT cache revision that now matches the editor. A workspace that a cloud switch
/// fences keeps its bytes.
pub(super) fn sync_playground_edits_back(
    state: &mut MobileAppState,
    doc_id: &str,
    pv: &PlaygroundView,
) -> Option<u64> {
    if state.page_readonly(doc_id) {
        return state.active_workspace().doc_crdt_revision(doc_id);
    }
    let crdt_rev = pv
        .document()
        .workspace
        .page(doc_id)
        .and_then(|page| page.encode_update_v1().ok())
        .filter(|update_v1| !update_v1.is_empty())
        .map(|update_v1| {
            state
                .active_workspace_mut()
                .set_doc_crdt_update(doc_id, update_v1)
        });
    let snap = pv.page_snapshot()?;
    let ws = state.active_workspace_mut();
    sync_document_projection(ws, doc_id, snap);
    crdt_rev.or_else(|| ws.doc_crdt_revision(doc_id))
}

fn sync_document_projection(ws: &mut WorkspaceData, doc_id: &str, snap: &PageSnapshot) {
    if ws.doc(doc_id).is_none() {
        return;
    }
    // The editor shows the page, so its summary wins over a stored one.
    ws.previews.mark_live(doc_id);
    let Some(doc) = ws.doc(doc_id) else {
        return;
    };
    let title = snap.title();
    let preview = doc_summary_from_snapshot(snap);
    let mut blocks = snapshot_blocks(snap, &|_| None).peekable();
    let unchanged = doc
        .blocks
        .iter()
        .take_while(|old| blocks.next_if(|block| block.matches(old)).is_some())
        .count();
    if unchanged == doc.blocks.len()
        && blocks.peek().is_none()
        && doc.title == title
        && doc.body_preview == preview
    {
        return;
    }

    if let Some(doc) = ws.doc_mut(doc_id) {
        let mut len = unchanged;
        for block in blocks {
            if let Some(old) = doc.blocks.get_mut(len) {
                if !block.matches(old) {
                    *old = block.into_block();
                }
            } else {
                doc.blocks.push(block.into_block());
            }
            len += 1;
        }
        if len < doc.blocks.len() {
            doc.blocks.truncate(len);
            if len <= doc.blocks.capacity() / 4 {
                doc.blocks.shrink_to_fit();
            }
        }
        if doc.title != title {
            doc.title = title.to_owned();
        }
        if doc.body_preview != preview {
            doc.body_preview.clone_from(&preview);
        }
    }
}

/// Outline of the editor's page as `0.27.5` `MobileOutlineMenu` lists it: nothing in Edgeless
/// mode or without headings, else the title (when not empty) and every H1–H6 heading.
fn toc_entries(pv: &PlaygroundView) -> Vec<TocEntry> {
    if pv.mode() != PlaygroundMode::Page {
        return Vec::new();
    }
    let Some(snapshot) = pv.page_snapshot() else {
        return Vec::new();
    };
    let headings = playground::extract_toc_headings(snapshot);
    if headings.is_empty() {
        return Vec::new();
    }
    let active = pv.active_outline_heading();
    let title = snapshot
        .root
        .as_ref()
        .and_then(|root| match &root.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .filter(|title| !title.is_empty());
    let title_entry = title.map(|text| TocEntry {
        heading: None,
        level: 0,
        text,
        active: active.is_none(),
    });
    title_entry
        .into_iter()
        .chain(headings.into_iter().map(|h| TocEntry {
            active: active == Some(h.block_id.as_str()),
            heading: Some(h.block_id),
            level: h.level,
            text: h.text,
        }))
        .collect()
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
    loaded_doc: Option<(Scope, String)>,
    /// CRDT cache revision of the loaded document that the editor content already contains.
    synced_crdt_rev: Option<u64>,
    dir_snapshot: Option<DirectorySnapshot>,
    last_seen_view_sv: Vec<u8>,
    last_doc_rev: u64,
    /// Gates last applied to the editor; `None` until the first sync of a new editor.
    applied_gates: Option<EditorGates>,
    selection_ui: NativeSelectionUi,
    syncing: Rc<Cell<bool>>,
    last_synced_mode: Rc<Cell<Option<PlaygroundMode>>>,
    _observer: Option<ui::Subscription>,
    awareness: PageAwareness,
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

    pub(super) fn sync(
        &mut self,
        state: &mut MobileAppState,
        doc_id: &str,
        content_w: f32,
        window: &mut Window,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let resolved_theme = state.resolved_theme();
        state.doc_by_id(doc_id)?;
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
                    if let Some(shared) = &shell.workspace_bridge {
                        let mut bridge = shared.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = if let Some(diff) = maybe_diff.as_deref() {
                            bridge.merge_local_doc_diff(&active_doc_id, diff, now_ms)
                        } else {
                            bridge.sync_from_state(&shell.state, now_ms).map(|n| n > 0)
                        };
                    }
                    shell.page_editor.synced_crdt_rev = crdt_rev;
                    shell.page_editor.last_doc_rev = rev;
                    syncing_obs.set(false);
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
        // A fenced workspace keeps its bytes, so the editor reloads them over an edit that
        // reached it anyway.
        let reverted =
            state.page_readonly(doc_id) && entity.read(cx).doc_rev() != self.last_doc_rev;
        let ws = state.active_workspace();
        let crdt_rev = ws.doc_crdt_revision(doc_id);
        // Load the first stored update over the cold page's preview block tree.
        let hydrated = self.synced_crdt_rev.is_none() && crdt_rev.is_some();
        let switched_doc = reverted
            || hydrated
            || self
                .loaded_doc
                .as_ref()
                .is_none_or(|(scope, id)| scope != &ws.scope || id != doc_id);
        let remote_changed =
            !switched_doc && crdt_rev.is_some() && crdt_rev != self.synced_crdt_rev;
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
            // A phone editor starts with Database edits gated, so the first sync applies the
            // gates too. Each gate change leaves the editor in one consistent state.
            if self.applied_gates != Some(gates) {
                pv.set_page_readonly(gates.page, cx);
                pv.set_readonly_immediate(gates.page, cx);
                pv.set_edgeless_readonly(gates.edgeless, window, cx);
                self.applied_gates = Some(gates);
            }
            let crdt_update = ws.doc_crdt_updates().get(doc_id).map(Vec::as_slice);
            if switched_doc && let Some(doc) = ws.doc(doc_id) {
                pv.edit_document(cx, |doc_state| {
                    load_doc_into_playground_state(
                        doc_state,
                        &ws.scope.workspace_id,
                        doc,
                        crdt_update,
                    );
                    // Use the bytes of this workspace. The editor handles missing bytes.
                    doc_state.blobs.extend_synced(
                        ws.local_blobs()
                            .iter()
                            .map(|(key, blob)| (key.clone(), Arc::clone(&blob.bytes))),
                    );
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

fn state_vector(pv: &PlaygroundView, doc_id: &str) -> Vec<u8> {
    pv.document()
        .workspace
        .page(doc_id)
        .and_then(|p| p.encode_state_vector_v1().ok())
        .unwrap_or_default()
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
        let active = |id: &str| ws.doc(id).is_some_and(|d| !d.trashed);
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
    fn editor_directory_lists_only_active_docs_of_current_workspace() {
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

        for expected in [Sans, Serif, Mono, Sans] {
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
                    cx.notify();
                })
            })
            .expect("cycle font style");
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
                                FlowKind::Paragraph(super::ParagraphType::Text),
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
}

#[cfg(test)]
mod projection_tests {
    use affine_client::{BlobUploadState, IngestedBlobRecord};
    use blocksuite_playground_doc::{
        read::{BlockNode, NoteDisplayMode, RichText},
        schema::ListType,
    };

    use super::*;
    use crate::{Locale, seed_showcase_state, workspace_bridge::blocks_from_snapshot};

    const ID: &str = "doc-arch";

    fn node(id: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: id.to_owned(),
            flavour: String::new(),
            version: None,
            content,
            props: Default::default(),
            children: Vec::new(),
        }
    }

    fn paragraph(id: &str, text: &str) -> BlockNode {
        node(
            id,
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: rich(text),
                collapsed: false,
                text_align: None,
            },
        )
    }

    fn rich(text: &str) -> RichText {
        RichText {
            plain: text.to_owned(),
            ..Default::default()
        }
    }

    fn fixture() -> PageSnapshot {
        let mut root = node(
            "page",
            BlockContent::Page {
                title: rich("Title"),
            },
        );
        let mut note = node(
            "note",
            BlockContent::Note {
                hidden: false,
                xywh: String::new(),
                background: serde_json::Value::Null,
                display_mode: NoteDisplayMode::Both,
            },
        );
        let mut list = node(
            "list",
            BlockContent::List {
                kind: ListType::Bulleted,
                checked: false,
                collapsed: false,
                text: rich("  List text  "),
                order: None,
                numbered_index: None,
                text_align: None,
            },
        );
        list.children.push(paragraph("nested", "Nested text"));
        note.children = vec![
            paragraph("first", "  First text  "),
            list,
            node(
                "image",
                BlockContent::Image {
                    source_id: "image-blob".into(),
                    width: Some(80.0),
                    height: None,
                    caption: "Caption".into(),
                    text_align: None,
                },
            ),
            node(
                "attachment",
                BlockContent::Attachment {
                    name: "File".into(),
                    size: 42,
                    mime_type: "text/plain".into(),
                    source_id: "file-blob".into(),
                    caption: String::new(),
                    embed: false,
                },
            ),
            paragraph("last", "Last text"),
        ];
        root.children.push(note);
        PageSnapshot {
            doc_id: ID.to_owned(),
            root: Some(root),
            detached: vec![paragraph("detached", "Detached text")],
            surface_ref_registration: Arc::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn image_projection_uses_blob_metadata_or_local_defaults() {
        let snapshot = fixture();
        let lookup = |key: &str| {
            (key == "image-blob").then(|| IngestedBlobRecord {
                key: key.into(),
                filename: "example.webp".into(),
                mime_type: "image/webp".into(),
                byte_size: 321,
                dimensions: Some((120, 100)),
                kind: PickedMediaKind::Image,
                upload_state: BlobUploadState::Uploaded,
                created_at_ms: 0,
            })
        };
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &snapshot);
        let with_metadata = blocks_from_snapshot(&snapshot, &lookup);

        for (blocks, mime_type, byte_size, upload_state) in [
            (
                with_metadata.as_slice(),
                "image/webp",
                321,
                BlobUploadState::Uploaded,
            ),
            (
                &ws.doc(ID).unwrap().blocks[..],
                "image/png",
                0,
                BlobUploadState::Queued,
            ),
        ] {
            assert_eq!(
                blocks
                    .iter()
                    .find(|block| matches!(block, MobileDocBlock::Image { .. })),
                Some(&MobileDocBlock::Image {
                    id: "image".into(),
                    blob_key: "image-blob".into(),
                    caption: "Caption".into(),
                    width: 80,
                    height: 400,
                    byte_size,
                    mime_type: mime_type.into(),
                    upload_state,
                })
            );
        }
    }

    #[test]
    fn document_projection_matches_rebuild_and_marks_each_change_once() {
        use BlockContent::{Attachment, Image, Page, Paragraph};

        let before = fixture();
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &before);
        assert_eq!(
            ws.doc(ID).unwrap().body_preview,
            doc_summary_from_snapshot(&before)
        );
        let original = ws.clone();

        for case in [
            "unchanged",
            "format only",
            "first edit",
            "middle edit",
            "last edit",
            "first empty",
            "insert",
            "delete",
            "reorder",
            "append",
            "image replacement",
            "attachment replacement",
            "title only",
            "stale preview",
            "no root",
        ] {
            let mut ws = original.clone();
            let mut after = before.clone();
            let root = after.root.as_mut().unwrap();
            let blocks = &mut root.children[0].children;
            match case {
                "format only" => {
                    let Paragraph { kind, .. } = &mut blocks[0].content else {
                        unreachable!()
                    };
                    *kind = ParagraphType::H2;
                }
                "first edit" => blocks[0] = paragraph("first", "Changed"),
                "middle edit" => blocks[1].children[0] = paragraph("nested", "Changed"),
                "last edit" => blocks[4] = paragraph("last", "Changed"),
                "first empty" => blocks[0] = paragraph("first", " \n "),
                "insert" => blocks.insert(2, paragraph("new", "New text")),
                "delete" => {
                    blocks.remove(2);
                }
                "reorder" => blocks.swap(0, 4),
                "append" => blocks.push(paragraph("new", "New text")),
                "image replacement" => {
                    let Image { height, .. } = &mut blocks[2].content else {
                        unreachable!()
                    };
                    *height = Some(100.0);
                }
                "attachment replacement" => {
                    let Attachment { size, .. } = &mut blocks[3].content else {
                        unreachable!()
                    };
                    *size += 1;
                }
                "title only" => {
                    root.content = Page {
                        title: rich("New title"),
                    }
                }
                "stale preview" => ws.doc_mut(ID).unwrap().body_preview = "Stale".into(),
                "no root" => after.root = None,
                "unchanged" => {}
                _ => unreachable!(),
            }

            let expected = blocks_from_snapshot(&after, &|_| None);
            let preview = doc_summary_from_snapshot(&after);
            let revision = ws.docs_revision();
            let bulk = ws.doc_bulk_revision();
            sync_document_projection(&mut ws, ID, &after);
            let doc = ws.doc(ID).unwrap();
            assert_eq!(doc.blocks, expected, "{case}");
            assert_eq!(doc.body_preview, preview, "{case}");
            let title = match case {
                "title only" => "New title",
                "no root" => "",
                _ => "Title",
            };
            assert_eq!(doc.title, title, "{case}");
            assert_eq!(
                doc.updated_at_ms,
                original.doc(ID).unwrap().updated_at_ms,
                "{case}"
            );
            let count = ws.doc_changes_since(revision, bulk).unwrap().count();
            assert_eq!(
                count,
                usize::from(!matches!(case, "unchanged" | "format only")),
                "{case}"
            );
        }
    }

    #[test]
    fn document_projection_reuses_matching_text_and_releases_a_large_removed_tail() {
        let mut snapshot = fixture();
        let blocks = &mut snapshot.root.as_mut().unwrap().children[0].children;
        blocks.extend((0..128).map(|i| paragraph(&format!("p-{i}"), &"Text ".repeat(128))));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &snapshot);
        let doc = ws.doc(ID).unwrap();
        let keep = &doc.blocks[1];
        let MobileDocBlock::Paragraph { id, text } = keep else {
            unreachable!()
        };
        let storage = (id.as_ptr(), text.as_ptr());
        let capacity = doc.blocks.capacity();

        let blocks = &mut snapshot.root.as_mut().unwrap().children[0].children;
        blocks.truncate(3);
        blocks[1].children[0] = paragraph("nested", "Edited text");
        sync_document_projection(ws, ID, &snapshot);
        let doc = ws.doc(ID).unwrap();
        let MobileDocBlock::Paragraph { id, text } = &doc.blocks[1] else {
            unreachable!()
        };
        assert_eq!(storage, (id.as_ptr(), text.as_ptr()));
        assert_eq!(doc.body_preview, doc_summary_from_snapshot(&snapshot));
        assert_eq!(doc.blocks.len(), 4);
        assert!(doc.blocks.capacity() < capacity);
    }

    impl crate::views::MobileShellView {
        pub(crate) fn editor_dir_adapter(
            &self,
        ) -> crate::views::page_directory::MobileShellDocDirectory {
            crate::views::page_directory::MobileShellDocDirectory::new(self.page_editor.dir.clone())
        }

        pub(crate) fn drain_editor_events_for_test(
            &mut self,
            now_ms: f64,
        ) -> Vec<crate::views::page_directory::ScopedCreatedDoc> {
            self.page_editor.drain_events(&mut self.state, now_ms)
        }
    }
}
