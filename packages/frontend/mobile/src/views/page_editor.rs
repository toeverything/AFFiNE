//! Live [`playground::PlaygroundView`] host bridge for the mobile `Page` route.
//!
//! Hydrates the active workspace document from its authoritative Yjs V1 CRDT update bytes into a
//! real editable `Entity<PlaygroundView>` with `hide_chrome = true`, registers a re-entrancy-safe
//! `cx.observe` writeback back into [`MobileAppState`], and handles media ingestion dynamically.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use affine_client::{PickedMediaInput, PickedMediaKind, Scope, ingest_media_into_doc_session};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
    session::WorkspaceSession as DocWorkspaceSession,
};
use playground::{
    FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    room_client::DocState,
};
use ui::{Context, Entity, Window, prelude::*};
use ui_tokens::ThemeMode;

use super::page_directory::{
    EditorShellEvent, MobileDirShared, MobileShellDocDirectory, drain_editor_events,
    sync_directory_snapshot,
};
use crate::{
    state::{DocMode, MobileAppState, MobileDocBlock, MobileDocRecord, MobileSheet, TocEntry},
    workspace_bridge::blocks_from_snapshot,
};

/// Build a deterministic lightweight solid-accent PNG for showcase image blocks that do not
/// carry external blob bytes, so `BlockFlow` renders a crisp image preview without panicking.
#[cfg(not(target_family = "wasm"))]
fn deterministic_preview_png(width: u32, height: u32) -> Vec<u8> {
    let w = width.clamp(16, 128);
    let h = height.clamp(16, 96);
    let mut img = image::RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let fx = (x as f32) / (w as f32);
        let fy = (y as f32) / (h as f32);
        let r = (36.0 + 70.0 * fx) as u8;
        let g = (118.0 + 62.0 * fy) as u8;
        let b = (218.0 + 28.0 * (1.0 - fx)) as u8;
        *px = image::Rgba([r, g, b, 255]);
    }
    let mut out = Vec::new();
    let _ = image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

#[cfg(target_family = "wasm")]
fn deterministic_preview_png(_width: u32, _height: u32) -> Vec<u8> {
    Vec::new()
}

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
            for block in &doc.blocks {
                if let MobileDocBlock::Image {
                    blob_key,
                    width,
                    height,
                    ..
                } = block
                    && !doc_state.blobs.contains_key(blob_key)
                    && !blob_key.is_empty()
                {
                    let png = deterministic_preview_png(*width, *height);
                    if !png.is_empty() {
                        doc_state.blobs.insert(blob_key.clone(), Arc::new(png));
                    }
                }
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
            if doc.blocks.is_empty() {
                let _ = page.add_block(
                    "body-p-0",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: doc.body_preview.clone(),
                    },
                    Some("note-root"),
                    None,
                    now_ms,
                );
            } else {
                for block in &doc.blocks {
                    match block {
                        MobileDocBlock::Paragraph { id, text } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: text.clone(),
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                        }
                        MobileDocBlock::Image {
                            id,
                            blob_key,
                            caption,
                            width,
                            height,
                            ..
                        } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Image {
                                    source_id: blob_key.clone(),
                                    caption: caption.clone(),
                                    width: f64::from(*width),
                                    height: f64::from(*height),
                                    xywh: None,
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                            if !doc_state.blobs.contains_key(blob_key) && !blob_key.is_empty() {
                                let png = deterministic_preview_png(*width, *height);
                                if !png.is_empty() {
                                    doc_state.blobs.insert(blob_key.clone(), Arc::new(png));
                                }
                            }
                        }
                        MobileDocBlock::Attachment {
                            id,
                            blob_key,
                            name,
                            mime_type,
                            byte_size,
                            ..
                        } => {
                            let _ = page.add_block(
                                id,
                                BlockSpec::Attachment {
                                    name: name.clone(),
                                    size: *byte_size as i64,
                                    mime_type: mime_type.clone(),
                                    source_id: blob_key.clone(),
                                    caption: String::new(),
                                    embed: false,
                                },
                                Some("note-root"),
                                None,
                                now_ms,
                            );
                        }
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

impl EditorGates {
    fn for_doc(state: &MobileAppState, doc_id: &str) -> Self {
        let page = state.page_readonly(doc_id);
        Self {
            page,
            edgeless: page || !state.settings.enable_mobile_edgeless_editing,
        }
    }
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
    theme: ThemeMode,
    viewport_w: f32,
    mode: PlaygroundMode,
    gates: EditorGates,
    selection_ui: NativeSelectionUi,
    shared: Rc<RefCell<MobileDirShared>>,
    cx: &mut Context<super::MobileShellView>,
) -> Entity<PlaygroundView> {
    let form_factor = if viewport_w >= 720.0 {
        FormFactor::Tablet
    } else {
        FormFactor::Phone
    };
    let mut options = PlaygroundOptions::for_form_factor(form_factor);
    options.theme = match theme {
        ThemeMode::Light => PlaygroundTheme::Light,
        ThemeMode::Dark => PlaygroundTheme::Dark,
    };
    options.mode = mode;
    options.hide_chrome = true;
    options.page_readonly = gates.page;
    options.edgeless_readonly = gates.edgeless;
    options.database_readonly = gates.page;
    options.native_selection_ui = selection_ui.native_selection_ui;
    options.native_suppresses_gpu_caret_and_selection =
        selection_ui.native_suppresses_gpu_caret_and_selection;

    let open_shared = shared.clone();
    cx.new(|cx| {
        let mut pv = PlaygroundView::with_options(options, cx);
        pv.set_doc_directory(Box::new(MobileShellDocDirectory::new(shared)));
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
    let title = snap
        .root
        .as_ref()
        .and_then(|root| match &root.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let blocks = blocks_from_snapshot(snap, &|_| None);
    let body_preview = blocks
        .iter()
        .find_map(|b| match b {
            MobileDocBlock::Paragraph { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let ws = state.active_workspace_mut();
    if ws
        .doc(doc_id)
        .is_some_and(|d| d.title != title || d.body_preview != body_preview || d.blocks != blocks)
        && let Some(doc) = ws.doc_mut(doc_id)
    {
        doc.title = title;
        doc.body_preview = body_preview;
        doc.blocks = blocks;
    }
    crdt_rev.or_else(|| ws.doc_crdt_revision(doc_id))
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
    locale: crate::strings::MobileLocale,
    today: String,
}

/// Encapsulates `MobileShellView`'s embedded `PlaygroundView` entity and incremental CRDT sync
/// bookkeeping (`encode_diff_v1` via state vector, zero whole-doc rebuild on remote updates).
#[derive(Default)]
pub(super) struct EmbeddedPageEditor {
    entity: Option<Entity<PlaygroundView>>,
    dir: Rc<RefCell<MobileDirShared>>,
    loaded_doc: Option<(Scope, String)>,
    /// CRDT cache revision of the loaded document that the editor content already contains.
    synced_crdt_rev: Option<u64>,
    dir_snapshot: Option<DirectorySnapshot>,
    last_seen_view_sv: Vec<u8>,
    last_doc_rev: u64,
    /// Gates last applied to the editor; `None` until the first sync of a new editor.
    applied_gates: Option<EditorGates>,
    selection_ui: NativeSelectionUi,
    syncing: Rc<std::cell::Cell<bool>>,
    _observer: Option<ui::Subscription>,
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
    }

    pub(super) fn drain_events(&self, state: &mut MobileAppState, now_ms: f64) {
        drain_editor_events(state, &self.dir, now_ms);
        if let Some((id, _)) = &state.page_session.toc_key
            && (state.page_doc_id() != Some(id.as_str())
                || state.page_view_mode(id) != DocMode::Page
                || (state.active_sheet != MobileSheet::Toc
                    && state.closing_sheet != Some(MobileSheet::Toc)))
        {
            state.page_session.release_toc();
        }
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
        let gates = EditorGates::for_doc(state, doc_id);
        let mode = match state.page_view_mode(doc_id) {
            DocMode::Page => PlaygroundMode::Page,
            DocMode::Edgeless => PlaygroundMode::Edgeless,
        };
        let reveal = state.take_toc_reveal();
        let ws = state.active_workspace();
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
        {
            self.drop_editor();
        }

        let entity = if let Some(existing) = self.entity.clone() {
            existing
        } else {
            let created = create_mobile_playground(
                resolved_theme,
                content_w,
                mode,
                gates,
                self.selection_ui,
                self.dir.clone(),
                cx,
            );
            let syncing_obs = self.syncing.clone();
            let sub = cx.observe(
                &created,
                move |shell: &mut super::MobileShellView, editor, cx| {
                    if syncing_obs.get() {
                        return;
                    }
                    let crate::state::MobileRoute::Page(active_doc_id) = shell.state.route.clone()
                    else {
                        return;
                    };
                    let pv = editor.read(cx);
                    if pv.active_page_id() != Some(active_doc_id.as_str())
                        || shell.state.page_readonly(&active_doc_id)
                    {
                        return;
                    }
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
                    let now_ms = shell.now_ms(cx).max(1.0) as i64;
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
        let (doc_rev, next_sv) = entity.update(cx, |pv, cx| {
            pv.set_theme(pg_theme, cx);
            pv.set_mode_immediate(mode, cx);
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
            if let Some(heading) = reveal {
                pv.reveal_outline_heading(heading, cx);
            }
            let doc_rev = pv.doc_rev();
            // The state vector only changes together with the document revision.
            let next_sv = (switched_doc
                || remote_changed
                || (!directory_only && doc_rev != self.last_doc_rev))
                .then(|| {
                    pv.document()
                        .workspace
                        .page(doc_id)
                        .and_then(|p| p.encode_state_vector_v1().ok())
                        .unwrap_or_default()
                });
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
        if state.page_readonly(doc_id)
            || self.loaded_doc.as_ref().is_none_or(|(workspace, page)| {
                workspace != &state.active_workspace().scope || page != doc_id
            })
        {
            return None;
        }
        let editor = self.entity.as_ref()?;
        let view = editor.read(cx);
        if view.page_readonly()
            || view.active_page_id() != Some(doc_id)
            || view.document().workspace.page(doc_id).is_none()
        {
            return None;
        }
        Some(editor.clone())
    }

    pub(super) fn ingest_media(
        &mut self,
        state: &mut MobileAppState,
        input: &PickedMediaInput,
        block_id: &str,
        now_ms: i64,
        cx: &mut Context<super::MobileShellView>,
    ) -> Option<affine_client::InsertedMediaBlock> {
        let crate::state::MobileRoute::Page(doc_id) = state.route.clone() else {
            return None;
        };
        let editor = self.media_editor(state, &doc_id, cx)?;
        self.syncing.set(true);
        let res = editor.update(cx, |pv, cx| {
            ingest_media_into_playground(pv, &doc_id, input, block_id, now_ms, cx)
        });
        if let Some(inserted) = &res {
            // The workspace keeps the bytes, so a move to the cloud uploads them.
            if !input.bytes.is_empty() {
                state.active_workspace_mut().put_local_blob(
                    &inserted.blob.key,
                    &inserted.blob.mime_type,
                    input.bytes.clone(),
                );
            }
            let pv = editor.read(cx);
            let doc_rev = pv.doc_rev();
            self.synced_crdt_rev = sync_playground_edits_back(state, &doc_id, pv);
            if state.doc_by_id(&doc_id).is_some() {
                self.loaded_doc = Some((state.active_workspace().scope.clone(), doc_id.clone()));
                self.last_seen_view_sv = pv
                    .document()
                    .workspace
                    .page(&doc_id)
                    .and_then(|page| page.encode_state_vector_v1().ok())
                    .unwrap_or_default();
            }
            self.last_doc_rev = doc_rev;
            cx.notify();
        }
        self.syncing.set(false);
        res
    }
}

/// Insert a local image or attachment directly through `PlaygroundView`'s real `PageDocSession`
/// so it is rendered immediately and reverted by a single `undo()`.
///
/// Dynamically resolves the first page-visible Note under the page root (creating one if absent)
/// rather than hardcoding a fixed note id.
pub(super) fn ingest_media_into_playground(
    pv: &mut PlaygroundView,
    doc_id: &str,
    input: &PickedMediaInput,
    block_id: &str,
    now_ms: i64,
    cx: &mut Context<PlaygroundView>,
) -> Option<affine_client::InsertedMediaBlock> {
    let mut inserted = None;
    pv.edit_document(cx, |doc_state| {
        if let Some(page) = doc_state.workspace.page_mut(doc_id) {
            let parent_note_id = page
                .read_page_snapshot()
                .ok()
                .and_then(|snap| {
                    snap.root.as_ref().and_then(|root| {
                        root.children
                            .iter()
                            .find(|n| n.is_page_visible_note())
                            .map(|n| n.id.clone())
                    })
                })
                .or_else(|| {
                    let root_id = page
                        .read_page_snapshot()
                        .ok()
                        .and_then(|snap| snap.root.as_ref().map(|r| r.id.clone()))?;
                    let fallback_note_id = format!("note-{now_ms}");
                    page.add_block(
                        &fallback_note_id,
                        BlockSpec::Note { xywh: None },
                        Some(&root_id),
                        None,
                        now_ms.max(0) as u64,
                    )
                    .ok()?;
                    Some(fallback_note_id)
                });
            if let Some(parent_id) = parent_note_id
                && let Ok(res) =
                    ingest_media_into_doc_session(page, input, &parent_id, None, block_id, now_ms)
            {
                if matches!(res.blob.kind, PickedMediaKind::Image) && !input.bytes.is_empty() {
                    doc_state
                        .blobs
                        .insert(res.blob.key.clone(), Arc::new(input.bytes.clone()));
                }
                inserted = Some(res);
            }
        }
    });
    inserted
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
    use crate::{MobileDocRecord, MobileLocale, MobileShellView, seed_showcase_state};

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
            let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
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
}
