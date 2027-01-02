//! A picker result applies only to the page and workspace that requested it.

use std::{cell::Cell, rc::Rc, sync::Arc};

use affine_client::{AccountAccess, PickedMediaInput, PickedMediaKind};
use playground::PlaygroundView;
use ui::{App, Context};

use crate::{
    MobileSheet, MobileShellView,
    contributions::{MediaPickKind, PickStartError},
    host_sync_bridge::WorkspaceKey,
};

use super::media_ingest::PreparedMedia;

pub const MAX_PICKED_MEDIA_BYTES: usize = 32 * 1024 * 1024;

type ContributedMediaDone = Box<dyn FnOnce(Option<PickedMediaInput>, &mut App)>;

#[derive(Default)]
pub(super) struct NativeMedia {
    enabled: bool,
    source: Rc<Cell<u8>>,
    next_id: u32,
    slot: Option<NativeMediaSlot>,
    editor_request_id: Option<Rc<Cell<u64>>>,
    editor: Option<ui::WeakEntity<playground::PlaygroundView>>,
}

enum NativeMediaSlot {
    /// Accepted contributed pick waiting for the host to take and present the OS picker.
    QueuedContributed(ContributedMediaRequest),
    /// Contributed pick currently presented by the OS picker with a live owner.
    PresentedContributed(ContributedMediaRequest),
    /// Presented OS picker whose contributed owner was revoked; holds only `id` until OS reply
    /// so no second picker presents concurrently.
    PresentedOrphaned { id: u32 },
    /// Editor media pick currently presented by the OS picker.
    PresentedEditor(EditorMediaRequest),
}

struct ContributedMediaRequest {
    id: u32,
    kind: MediaPickKind,
    workspace: WorkspaceKey,
    account_epoch: Option<u64>,
    sheet_instance: u64,
    done: ContributedMediaDone,
}

struct EditorMediaRequest {
    id: u32,
    workspace: WorkspaceKey,
    page: String,
    editor_request_id: u64,
}

/// A native photo picker can return an empty MIME type. The editor supports the same
/// raster formats as its binary image decoder.
fn normalize_photo_mime(input: &mut PickedMediaInput) -> Option<()> {
    if input.mime_type.trim().is_empty() {
        input.mime_type = PlaygroundView::picked_image_mime(&input.bytes)?.into();
    }
    (input.kind() == PickedMediaKind::Image).then_some(())
}

impl MobileShellView {
    pub fn enable_native_media(&mut self) {
        self.native_media.enabled = true;
    }

    fn allocate_media_request_id(&mut self, kind_bits: u32) -> u32 {
        let id = self.native_media.next_id.wrapping_add(1) & 0x3fff_ffff;
        self.native_media.next_id = id;
        (id << 2) | (kind_bits & 3)
    }

    fn media_page(&self) -> Option<(WorkspaceKey, &str)> {
        let doc = self.state.page_doc_id()?;
        let workspace = self.state.active_workspace();
        if self.public_view.is_some()
            || self.state.active_sheet != MobileSheet::None
            || self.state.page_readonly(doc)
            || self.state.page_view_mode(doc) != crate::state::DocMode::Page
            || !self.connection.as_ref()?.is_workspace(workspace)
        {
            return None;
        }
        let key = WorkspaceKey::of(workspace);
        if key
            .account
            .as_ref()
            .is_some_and(|scope| self.state.cloud.effective_access(scope) != AccountAccess::Active)
        {
            return None;
        }
        Some((key, doc))
    }

    fn workspace_accessible_for_pick(&self, key: &WorkspaceKey) -> bool {
        match &key.account {
            None => true,
            Some(account) => {
                !matches!(
                    self.state.cloud.effective_access(account),
                    AccountAccess::Sealed | AccountAccess::SignedOut
                ) && !self.state.cloud.is_workspace_sealed(account, &key.space_id)
            }
        }
    }

    fn contributed_media_identity_live(
        &self,
        sheet_instance: u64,
        workspace: &WorkspaceKey,
        account_epoch: Option<u64>,
    ) -> bool {
        if self.public_view.is_some() || self.state.active_sheet != MobileSheet::Contributed {
            return false;
        }
        if !self
            .contributions
            .active_sheet
            .as_ref()
            .is_some_and(|sheet| sheet.instance_id == sheet_instance)
        {
            return false;
        }
        let current_workspace = WorkspaceKey::of(self.state.active_workspace());
        if &current_workspace != workspace || !self.workspace_accessible_for_pick(workspace) {
            return false;
        }
        let current_epoch = workspace
            .account
            .as_ref()
            .and_then(|account| self.state.cloud.session_epoch_for(account));
        current_epoch == account_epoch
    }

    fn contributed_media_owner_live(&self, req: &ContributedMediaRequest) -> bool {
        self.contributed_media_identity_live(req.sheet_instance, &req.workspace, req.account_epoch)
    }

    /// Drop any revoked contributed pick closure immediately: an unpresented queued request frees
    /// the slot right away, while an already-presented picker keeps an ID-only placeholder until
    /// the OS returns.
    pub(crate) fn reconcile_contributed_media(&mut self) {
        let action = match self.native_media.slot.as_ref() {
            Some(NativeMediaSlot::QueuedContributed(req))
                if !self.contributed_media_owner_live(req) =>
            {
                Some(None)
            }
            Some(NativeMediaSlot::PresentedContributed(req))
                if !self.contributed_media_owner_live(req) =>
            {
                Some(Some(req.id))
            }
            _ => None,
        };
        if let Some(orphan_id) = action {
            self.native_media.slot = orphan_id.map(|id| NativeMediaSlot::PresentedOrphaned { id });
        }
    }

    /// Whether `request` should bypass the mounted SQLite workspace store in the host sync bridge:
    /// true for a live contributed media pick and for any orphaned picker placeholder (including
    /// an orphaned editor pick whose page closed before the OS returned).
    pub fn is_contributed_media_request(&self, request: u32) -> bool {
        matches!(
            self.native_media.slot.as_ref(),
            Some(NativeMediaSlot::PresentedContributed(req)) if req.id == request
        ) || matches!(
            self.native_media.slot.as_ref(),
            Some(NativeMediaSlot::PresentedOrphaned { id }) if *id == request
        )
    }

    /// Consume a presented media picker reply whose target workspace is no longer mounted,
    /// releasing the single picker slot without writing to any document or store.
    pub fn consume_orphaned_media_request(&mut self, request: u32) -> bool {
        self.native_media
            .slot
            .take_if(|pending| match pending {
                NativeMediaSlot::PresentedEditor(req) => req.id == request,
                NativeMediaSlot::PresentedOrphaned { id } => *id == request,
                NativeMediaSlot::QueuedContributed(_)
                | NativeMediaSlot::PresentedContributed(_) => false,
            })
            .is_some()
    }

    #[cfg(test)]
    pub(crate) fn request_editor_media_pick_for_test(&mut self, source: u8) {
        self.native_media.source.set(source);
    }

    pub(crate) fn start_contributed_media_pick(
        &mut self,
        sheet_instance: u64,
        kind: MediaPickKind,
        done: ContributedMediaDone,
        cx: &mut Context<Self>,
    ) -> Result<(), PickStartError> {
        if !self.native_media.enabled {
            return Err(PickStartError::Unavailable);
        }
        self.reconcile_contributed_media();
        self.cancel_media_for_hidden_page();
        if self.public_view.is_some()
            || self.state.active_sheet != MobileSheet::Contributed
            || !self
                .contributions
                .active_sheet
                .as_ref()
                .is_some_and(|sheet| sheet.instance_id == sheet_instance)
        {
            return Err(PickStartError::Unavailable);
        }
        let workspace = WorkspaceKey::of(self.state.active_workspace());
        if !self.workspace_accessible_for_pick(&workspace) {
            return Err(PickStartError::Unavailable);
        }
        if self.native_media.slot.is_some() {
            return Err(PickStartError::Busy);
        }
        if self.native_media.source.get() != 0 {
            if self.media_page().is_some() {
                return Err(PickStartError::Busy);
            }
            self.native_media.source.set(0);
        }
        let account_epoch = workspace
            .account
            .as_ref()
            .and_then(|account| self.state.cloud.session_epoch_for(account));
        let id = self.allocate_media_request_id(kind.wire_bits());
        self.native_media.slot = Some(NativeMediaSlot::QueuedContributed(
            ContributedMediaRequest {
                id,
                kind,
                workspace,
                account_epoch,
                sheet_instance,
                done,
            },
        ));
        cx.notify();
        Ok(())
    }

    pub(super) fn cancel_media_for_hidden_page(&mut self) {
        let orphan_id = match self.native_media.slot.as_ref() {
            Some(NativeMediaSlot::PresentedEditor(request))
                if self.media_page().as_ref()
                    != Some(&(request.workspace.clone(), request.page.as_str())) =>
            {
                Some(request.id)
            }
            _ => None,
        };
        if let Some(id) = orphan_id {
            self.native_media.slot = Some(NativeMediaSlot::PresentedOrphaned { id });
        }
    }

    pub(super) fn bind_native_media(&mut self, cx: &mut Context<Self>) {
        self.bind_native_download(cx);
        if !self.native_media.enabled || self.connection.is_none() {
            return;
        }
        let Some(editor) = self.page_editor().cloned() else {
            return;
        };
        if self
            .native_media
            .editor
            .as_ref()
            .and_then(ui::WeakEntity::upgrade)
            .as_ref()
            == Some(&editor)
        {
            return;
        }
        self.native_media.source.set(0);
        if let Some(NativeMediaSlot::PresentedEditor(req)) = self.native_media.slot.as_ref() {
            let id = req.id;
            self.native_media.slot = Some(NativeMediaSlot::PresentedOrphaned { id });
        }
        self.native_media.editor = Some(editor.downgrade());
        self.native_media.editor_request_id = Some(editor.read(cx).media_picker_request_id());
        let source = self.native_media.source.clone();
        editor.update(cx, |editor, _| {
            let images = source.clone();
            editor.set_image_picker(Some(Rc::new(move || images.set(1))));
            editor.set_attachment_picker(Some(Rc::new(move || source.set(2))));
        });
    }

    /// Lower two bits carry the picker kind. The other bits carry the request ID.
    pub fn take_native_media_request(&mut self) -> u32 {
        self.reconcile_contributed_media();
        if matches!(
            self.native_media.slot,
            Some(NativeMediaSlot::QueuedContributed(_))
        ) {
            let Some(NativeMediaSlot::QueuedContributed(req)) = self.native_media.slot.take()
            else {
                return 0;
            };
            let request = req.id;
            self.native_media.slot = Some(NativeMediaSlot::PresentedContributed(req));
            self.native_media.source.set(0);
            return request;
        }
        let source = self.native_media.source.take();
        if source == 0 || self.native_media.slot.is_some() {
            return 0;
        }
        let Some((key, doc)) = self.media_page() else {
            return 0;
        };
        let doc = doc.to_owned();
        let request = self.allocate_media_request_id(u32::from(source));
        self.native_media.slot = Some(NativeMediaSlot::PresentedEditor(EditorMediaRequest {
            id: request,
            workspace: key,
            page: doc,
            editor_request_id: self
                .native_media
                .editor_request_id
                .as_ref()
                .map_or(0, |id| id.get()),
        }));
        request
    }

    /// Deliver a picker result to the matching contributed callback or store a content-addressed
    /// blob before publishing its document reference.
    pub fn ingest_native_media(
        &mut self,
        request: u32,
        mut input: PickedMediaInput,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(
            self.native_media.slot.as_ref(),
            Some(NativeMediaSlot::PresentedOrphaned { id }) if *id == request
        ) {
            self.native_media.slot = None;
            return false;
        }
        if matches!(
            self.native_media.slot.as_ref(),
            Some(NativeMediaSlot::PresentedContributed(req)) if req.id == request
        ) {
            let Some(NativeMediaSlot::PresentedContributed(req)) = self.native_media.slot.take()
            else {
                return false;
            };
            if !self.contributed_media_owner_live(&req) {
                return false;
            }
            let picked = if input.bytes.is_empty() || input.bytes.len() > MAX_PICKED_MEDIA_BYTES {
                None
            } else if req.kind == MediaPickKind::Image && normalize_photo_mime(&mut input).is_none()
            {
                None
            } else {
                Some(input)
            };
            let sheet_instance = req.sheet_instance;
            let workspace = req.workspace;
            let account_epoch = req.account_epoch;
            let done = req.done;
            let shell = cx.weak_entity();
            cx.defer(move |cx| {
                // Re-check owner identity when the deferred callback runs so a close/reopen or
                // workspace/account change in the same outer App update never delivers stale bytes.
                let still_live = shell.upgrade().is_some_and(|entity| {
                    entity.read(cx).contributed_media_identity_live(
                        sheet_instance,
                        &workspace,
                        account_epoch,
                    )
                });
                if still_live {
                    done(picked, cx);
                }
            });
            cx.notify();
            return true;
        }
        let Some(NativeMediaSlot::PresentedEditor(EditorMediaRequest {
            workspace: key,
            page: doc,
            editor_request_id,
            ..
        })) = self.native_media.slot.take_if(
            |pending| matches!(pending, NativeMediaSlot::PresentedEditor(req) if req.id == request),
        )
        else {
            return false;
        };
        let Some((shown, page)) = self.media_page() else {
            return false;
        };
        if shown != key || page != doc {
            return false;
        }
        let Some(editor) = self.page_editor.media_editor(&self.state, &doc, cx) else {
            return false;
        };
        let replace = if editor_request_id != 0 {
            let Ok(target) = editor.update(cx, |editor, _| {
                editor.complete_host_media_pick(editor_request_id)
            }) else {
                return false;
            };
            target
        } else {
            None
        };
        if input.bytes.is_empty() || input.bytes.len() > MAX_PICKED_MEDIA_BYTES {
            return false;
        }
        if request & 3 == 1 && normalize_photo_mime(&mut input).is_none() {
            return false;
        }
        let replacement_pdf = replace.is_some() && input.bytes.starts_with(b"%PDF-");
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return false;
        };
        let Ok(replica) = blocksuite_playground_doc::try_random_client_id() else {
            return false;
        };
        let Ok(mut record) = affine_client::prepare_ingested_blob(&input, now_ms) else {
            return false;
        };
        if replace.is_some() {
            record.kind = PickedMediaKind::Attachment;
            record.dimensions = None;
            if replacement_pdf {
                record.mime_type = "application/pdf".into();
            }
        }
        let bytes = Arc::new(input.bytes);
        let cache = (record.kind == PickedMediaKind::Image || replace.is_some())
            .then(|| Arc::clone(&bytes));
        // Keep sync from reading the blob before the editor accepts it.
        let mut bridge = shared.lock().unwrap_or_else(|error| error.into_inner());
        if !bridge.can_write_active_workspace(&self.state) {
            return false;
        }
        let peer = affine_store::sqlite::resolve_peer_key(
            key.account.as_ref(),
            None,
            bridge.session().auth().server_id(),
        );
        let Ok(created) = bridge.persist_picked_blob(&connection.host, &record, bytes, &peer)
        else {
            return false;
        };
        let key = record.key.clone();
        let media = PreparedMedia {
            record,
            cache,
            caption: input.caption,
            replace,
        };
        let block_id = format!("media-native-{replica}-{}", request >> 2);
        if self
            .page_editor
            .insert_media(&mut self.state, editor, media, &block_id, cx)
            .is_some()
        {
            bridge.keep_picked_blob(key);
            return true;
        }
        if created {
            bridge.discard_picked_blob(&connection.host, key, now_ms);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

    use affine_client::{
        HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore, prepare_ingested_blob,
    };
    use affine_store::{LOCAL_USER_ID, sqlite::SetBlob};
    use blocksuite_playground_doc::session::WorkspaceSession;
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, MobileWorkspaceBridge, seed_showcase_state};

    #[test]
    fn photo_picker_infers_empty_mime_and_skips_nonimages() {
        let png_magic = b"\x89PNG\r\n\x1a\n";
        for (bytes, mime, expected) in [
            (png_magic.as_slice(), "", Some("image/png")),
            (png_magic.as_slice(), "image/png", Some("image/png")),
            (png_magic.as_slice(), "text/plain", None),
            (b"plain text".as_slice(), "", None),
        ] {
            let mut input = PickedMediaInput {
                filename: "camera-file".into(),
                mime_type: mime.into(),
                bytes: bytes.to_vec(),
                dimensions: None,
                caption: String::new(),
            };
            let accepted = normalize_photo_mime(&mut input).map(|()| input.mime_type.as_str());
            assert_eq!(accepted, expected);
        }
    }

    #[test]
    fn replacing_a_native_attachment_keeps_its_identity_caption_and_undo() {
        use blocksuite_playground_doc::read::BlockContent;

        let mut page = PageDocSession::new("page", 71).unwrap();
        let original = BlockSpec::Attachment {
            name: "original.pdf".into(),
            size: 1024,
            mime_type: "application/pdf".into(),
            source_id: "original-blob".into(),
            caption: "Keep this caption".into(),
            embed: true,
        };
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block("attachment", original, Some("note"), None, 3)
            .unwrap();
        let before = page.read_page_snapshot().unwrap();
        let input = PickedMediaInput {
            filename: "replacement.txt".into(),
            mime_type: "text/plain".into(),
            bytes: b"Replacement".to_vec(),
            dimensions: None,
            caption: String::new(),
        };
        let record = prepare_ingested_blob(&input, 4).unwrap();
        let media = PreparedMedia {
            record,
            cache: Some(Arc::new(input.bytes)),
            caption: String::new(),
            replace: Some("attachment".into()),
        };
        let result = media.insert_block(&mut page, "unused-fresh-id").unwrap();
        assert_eq!(result.block_id, "attachment");
        let after = page.read_page_snapshot().unwrap();
        assert!(after.block("unused-fresh-id").is_none());
        assert!(matches!(
            &after.block("attachment").unwrap().content,
            BlockContent::Attachment { name, size, mime_type, source_id, caption, embed: false, .. }
            if name == "replacement.txt"
                && *size == 11
                && mime_type == "text/plain"
                && source_id == &media.record.key
                && caption == "Keep this caption"
        ));
        assert!(page.undo().unwrap().is_some());
        assert_eq!(page.read_page_snapshot().unwrap(), before);
    }

    #[test]
    fn rejected_native_media_keeps_document_and_shared_blob_without_a_new_upload() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
        let url = "https://app.affine.pro";
        let (store, session) = runtime.block_on(async {
            let store = SqliteWorkspaceStore::open_in_memory(state.active_workspace_id())
                .await
                .unwrap();
            let session = store
                .load_workspace_session(LOCAL_USER_ID, 71, HostKind::Native, "local", url, 10)
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "native-media-test",
            ))),
            url.into(),
            runtime.handle().clone(),
        );
        let mut bridge = MobileWorkspaceBridge::new(session);
        let (target, _) = bridge
            .create_and_open_document(&mut state, "Target", Some("target"), 20)
            .unwrap();
        let (other, _) = bridge
            .create_and_open_document(&mut state, "Other page", Some("other"), 21)
            .unwrap();
        let target = target.id.as_str().to_owned();
        let other = other.id.as_str().to_owned();
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        Application::with_platform(platform).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        shell
                            .connect_workspace(bridge, host, 30, |_| {}, cx)
                            .unwrap();
                        shell
                    })
                })
                .unwrap();
            window
                .update(cx, |shell, window, cx| {
                    for (switching, existing, size) in [
                        (true, false, 8 * 1024 * 1024),
                        (false, false, MAX_PICKED_MEDIA_BYTES),
                        (false, true, MAX_PICKED_MEDIA_BYTES),
                    ] {
                        let media = PickedMediaInput {
                            filename: "shared.txt".into(),
                            mime_type: "text/plain".into(),
                            bytes: vec![0x53; size],
                            dimensions: None,
                            caption: String::new(),
                        };
                        let key = prepare_ingested_blob(&media, 40).unwrap().key;
                        shell.state.open_document(&target, 40.0);
                        shell
                            .page_editor
                            .sync(&mut shell.state, &target, 390.0, window, cx)
                            .unwrap();
                        shell.native_media.source.set(2);
                        let request = shell.take_native_media_request();
                        assert_ne!(request, 0);

                        if switching {
                            shell.state.open_document(&other, 40.0);
                            shell
                                .page_editor
                                .sync(&mut shell.state, &other, 390.0, window, cx)
                                .unwrap();
                            shell.state.open_document(&target, 40.0);
                            assert!(
                                shell
                                    .page_editor
                                    .media_editor(&shell.state, &target, cx)
                                    .is_none()
                            );
                        } else {
                            let editor = shell
                                .page_editor
                                .media_editor(&shell.state, &target, cx)
                                .unwrap();
                            editor.update(cx, |editor, cx| {
                                editor.edit_document(cx, |doc| {
                                    let mut workspace =
                                        WorkspaceSession::new("without-root", 123).unwrap();
                                    workspace.create_page(target.clone(), "Target", 40).unwrap();
                                    doc.workspace = workspace;
                                })
                            });
                            assert!(
                                shell
                                    .page_editor
                                    .media_editor(&shell.state, &target, cx)
                                    .is_some()
                            );
                        }

                        if existing {
                            runtime.block_on(async {
                                store
                                    .storage()
                                    .set_blob(SetBlob {
                                        key: key.clone(),
                                        data: media.bytes.clone(),
                                        mime: "application/octet-stream".into(),
                                    })
                                    .await
                                    .unwrap();
                                store.mark_blob_uploaded("local", &key, 42).await.unwrap();
                            });
                        }
                        let before = shell.state.active_workspace().doc_crdt_updates().clone();
                        assert!(!shell.ingest_native_media(request, media.clone(), 50, cx));
                        assert_eq!(shell.state.active_workspace().doc_crdt_updates(), &before);
                        assert!(shell.state.active_workspace().local_blobs().is_empty());
                        runtime.block_on(async {
                            assert!(
                                store
                                    .pending_blob_uploads("local")
                                    .await
                                    .unwrap()
                                    .is_empty()
                            );
                            let blob = store.get_blob(&key).await.unwrap();
                            if existing {
                                let blob = blob.unwrap();
                                assert_eq!(blob.data, media.bytes);
                                assert_eq!(blob.mime, "application/octet-stream");
                                assert!(
                                    store
                                        .storage()
                                        .get_blob_uploaded_at("local", &key)
                                        .await
                                        .unwrap()
                                        .is_some()
                                );
                            } else {
                                assert!(blob.is_none());
                            }
                        });
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn contributed_media_pick_lifecycle_slot_arbitration_and_revocation() {
        use std::cell::RefCell;

        use ui::{IntoElement, Render, Styled, Window, div, px};

        use crate::{
            ContributedPresentation, ContributedSheet, MobileRoute, SheetHandle,
            WindowContributions,
        };

        struct PickerSheet;
        impl Render for PickerSheet {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().h(px(200.0))
            }
        }

        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde".to_vec();
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let platform_outer = platform.clone();
        let view_handle: Rc<RefCell<Option<SheetHandle>>> = Rc::default();
        let root_handle: Rc<RefCell<Option<SheetHandle>>> = Rc::default();
        let same_update_old: Rc<Cell<usize>> = Rc::default();
        let same_update_new: Rc<RefCell<Vec<Option<PickedMediaInput>>>> = Rc::default();
        let reauth_old_called: Rc<Cell<usize>> = Rc::default();
        let signout_old_called: Rc<Cell<usize>> = Rc::default();
        let view_handle_capture = view_handle.clone();
        let root_handle_capture = root_handle.clone();
        let same_update_old_in = same_update_old.clone();
        let same_update_new_in = same_update_new.clone();
        let reauth_old_in = reauth_old_called.clone();
        let signout_old_in = signout_old_called.clone();

        Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        shell.enable_native_media();
                        let view_handle_capture = view_handle_capture.clone();
                        let mut contrib = WindowContributions::for_test(&mut shell);
                        contrib.register_bottom_sheet(ContributedSheet {
                            id: "contrib.sample_picker_sheet",
                            title: "Sample Picker",
                            title_in: None,
                            takes_text: false,
                            presentation: ContributedPresentation::FullScreen,
                            visible: None,
                            build: Rc::new(move |_, handle, cx| {
                                *view_handle_capture.borrow_mut() = Some(handle.clone());
                                cx.new(|_| PickerSheet).into()
                            }),
                        });
                        *root_handle_capture.borrow_mut() = Some(contrib.sheets());
                        shell
                    })
                })
                .unwrap();

            let root_sheets = root_handle.borrow().clone().expect("root sheet handle");
            // Non-view SheetHandle from WindowContributions::sheets() is rejected.
            assert_eq!(
                root_sheets.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Unavailable)
            );

            // Open FullScreen sheet on Home (no writable Page open, no SQLite store mounted).
            window
                .update(cx, |shell, _, _| {
                    shell.state.route = MobileRoute::Home;
                })
                .unwrap();
            assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
            let active_handle = view_handle.borrow().clone().expect("active view handle");

            // 1. Accepted pick occupies the single slot immediately; second call returns Busy.
            let delivered: Rc<RefCell<Vec<Option<PickedMediaInput>>>> = Rc::default();
            let d1 = delivered.clone();
            assert_eq!(
                active_handle.request_media_pick(
                    MediaPickKind::Image,
                    move |picked, _| d1.borrow_mut().push(picked),
                    cx
                ),
                Ok(())
            );
            assert_eq!(
                active_handle.request_media_pick(MediaPickKind::File, |_, _| {}, cx),
                Err(PickStartError::Busy)
            );

            // Host takes request (low 2 bits == 1 for Image).
            let req1 = window
                .update(cx, |shell, _, _| {
                    let r = shell.take_native_media_request();
                    assert_eq!(r & 3, 1);
                    assert!(shell.is_contributed_media_request(r));
                    // Duplicate take while presented returns 0.
                    assert_eq!(shell.take_native_media_request(), 0);
                    r
                })
                .unwrap();

            // Duplicate / wrong request ID does not clear the active slot.
            window
                .update(cx, |shell, _, cx| {
                    assert!(!shell.ingest_native_media(
                        req1.wrapping_add(4),
                        PickedMediaInput {
                            filename: "wrong.png".into(),
                            mime_type: String::new(),
                            bytes: png_bytes.clone(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        10,
                        cx
                    ));
                    assert!(shell.is_contributed_media_request(req1));
                })
                .unwrap();

            // Valid PNG with empty MIME normalizes to image/png and delivers without touching docs.
            let accepted = window
                .update(cx, |shell, _, cx| {
                    let before_blobs = shell.state.active_workspace().local_blobs().len();
                    let ok = shell.ingest_native_media(
                        req1,
                        PickedMediaInput {
                            filename: "photo.png".into(),
                            mime_type: String::new(),
                            bytes: png_bytes.clone(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        20,
                        cx,
                    );
                    assert_eq!(
                        shell.state.active_workspace().local_blobs().len(),
                        before_blobs
                    );
                    ok
                })
                .unwrap();
            assert!(accepted);
            platform.run_until_parked();
            assert_eq!(delivered.borrow().len(), 1);
            {
                let items = delivered.borrow();
                let picked = items[0].as_ref().expect("picked image");
                assert_eq!(picked.mime_type, "image/png");
                assert_eq!(picked.bytes, png_bytes);
            }

            // 2. Cancel (empty bytes) invokes callback with None once and frees the slot.
            let d2 = delivered.clone();
            assert_eq!(
                active_handle.request_media_pick(
                    MediaPickKind::File,
                    move |picked, _| d2.borrow_mut().push(picked),
                    cx
                ),
                Ok(())
            );
            let req2 = window
                .update(cx, |shell, _, _| {
                    let r = shell.take_native_media_request();
                    assert_eq!(r & 3, 2);
                    r
                })
                .unwrap();
            window
                .update(cx, |shell, _, cx| {
                    assert!(shell.ingest_native_media(
                        req2,
                        PickedMediaInput {
                            filename: String::new(),
                            mime_type: String::new(),
                            bytes: Vec::new(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        30,
                        cx,
                    ));
                })
                .unwrap();
            platform.run_until_parked();
            assert_eq!(delivered.borrow().len(), 2);
            assert!(delivered.borrow()[1].is_none());

            // 3. Unpresented pick revoked by closing sheet frees the slot immediately.
            let dropped_flag = Rc::new(Cell::new(false));
            struct DropGuard(Rc<Cell<bool>>);
            impl Drop for DropGuard {
                fn drop(&mut self) {
                    self.0.set(true);
                }
            }
            let guard = DropGuard(dropped_flag.clone());
            assert_eq!(
                active_handle.request_media_pick(
                    MediaPickKind::Image,
                    move |_, _| {
                        let _ = &guard;
                    },
                    cx
                ),
                Ok(())
            );
            assert!(root_sheets.close_bottom_sheet(cx));
            assert!(
                dropped_flag.get(),
                "unpresented revoked pick must drop closure immediately"
            );
            let taken_after_close = window
                .update(cx, |shell, _, _| shell.take_native_media_request())
                .unwrap();
            assert_eq!(taken_after_close, 0);

            // 4. Presented pick revoked by closing & reopening the same sheet ID drops closure
            //    immediately, holds an ID-only placeholder until OS reply, and ignores late bytes.
            assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
            let handle_v2 = view_handle.borrow().clone().expect("v2 handle");
            assert_eq!(
                active_handle.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Unavailable),
                "stale handle from closed sheet instance must fail even after same ID reopens"
            );
            let v2_called = Rc::new(Cell::new(false));
            let v2_called_c = v2_called.clone();
            assert_eq!(
                handle_v2.request_media_pick(
                    MediaPickKind::Image,
                    move |_, _| v2_called_c.set(true),
                    cx
                ),
                Ok(())
            );
            let req3 = window
                .update(cx, |shell, _, _| shell.take_native_media_request())
                .unwrap();
            assert_ne!(req3, 0);

            // Reopen same sheet ID while OS picker is presented -> old owner revoked, slot held as orphan.
            assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
            let handle_v3 = view_handle.borrow().clone().expect("v3 handle");
            assert_eq!(
                handle_v3.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Busy),
                "presented orphan placeholder must block concurrent picker until OS reply arrives"
            );
            // Late OS reply clears orphan placeholder without invoking old callback.
            window
                .update(cx, |shell, _, cx| {
                    assert!(shell.is_contributed_media_request(req3));
                    assert!(!shell.ingest_native_media(
                        req3,
                        PickedMediaInput {
                            filename: "late.png".into(),
                            mime_type: "image/png".into(),
                            bytes: png_bytes.clone(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        40,
                        cx,
                    ));
                })
                .unwrap();
            platform.run_until_parked();
            assert!(!v2_called.get());
            // Slot is now free for v3! Requesting a pick must notify the shell so iOS
            // dirty-frame take wakes up.
            let notified = Rc::new(Cell::new(false));
            let notified_sink = notified.clone();
            let shell_entity = window.entity(cx).unwrap();
            let _notify_sub = cx.observe(&shell_entity, move |_, _| {
                notified_sink.set(true);
            });
            assert_eq!(
                handle_v3.request_media_pick(MediaPickKind::File, |_, _| {}, cx),
                Ok(())
            );
            platform.run_until_parked();
            assert!(
                notified.get(),
                "request_media_pick must notify the shell to wake the frame"
            );

            // 5. Workspace switch revokes a presented contributed pick, and HostSyncBridge
            //    routes contributed replies without requiring a mounted workspace store.
            let req4 = window
                .update(cx, |shell, _, _| shell.take_native_media_request())
                .unwrap();
            assert_ne!(req4, 0);
            window
                .update(cx, |shell, _, _| {
                    assert!(shell.state.workspace_store.len() >= 2);
                    shell.state.select_workspace(1, 0.0);
                    shell.reconcile_contributed_media();
                })
                .unwrap();
            // After workspace switch, the old sheet is closed (Unavailable) and the presented pick
            // is downgraded to PresentedOrphaned (blocking a newly opened sheet with Busy until OS reply).
            assert_eq!(
                handle_v3.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Unavailable),
                "handle from sheet closed by workspace switch must return Unavailable"
            );
            assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
            let handle_v4 = view_handle.borrow().clone().expect("v4 handle");
            assert_eq!(
                handle_v4.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Busy),
                "revoked presented pick must hold orphan placeholder until OS reply"
            );
            struct DummyRuntime;
            impl crate::host_sync_bridge::StoreRuntime for DummyRuntime {
                fn open_store(
                    &self,
                    _base_dir: &std::path::Path,
                    _peer: &str,
                    _space_id: &str,
                ) -> affine_client::ClientResult<SqliteWorkspaceStore> {
                    unreachable!("unmounted bridge must not open SQLite for contributed media")
                }

                fn sync_host(
                    &self,
                    _store: Arc<SqliteWorkspaceStore>,
                    _transport: Arc<Mutex<dyn affine_client::HostBridge + Send>>,
                    _url: String,
                ) -> SqliteSyncHost {
                    unreachable!("unmounted bridge must not open sync host for contributed media")
                }
            }
            let unmounted_dir = std::env::temp_dir().join(format!(
                "affine-mobile-unmounted-bridge-{}",
                std::process::id()
            ));
            let mut unmounted_bridge = crate::host_sync_bridge::HostSyncBridge::new(
                Box::new(DummyRuntime),
                &unmounted_dir,
            );
            window
                .update(cx, |shell, _, cx| {
                    assert!(shell.is_contributed_media_request(req4));
                    // Consumes the orphan through HostSyncBridge::ingest_media without a mounted store.
                    assert!(!unmounted_bridge.ingest_media(
                        shell,
                        req4,
                        PickedMediaInput {
                            filename: "orphan.bin".into(),
                            mime_type: "application/octet-stream".into(),
                            bytes: vec![1, 2, 3],
                            dimensions: None,
                            caption: String::new(),
                        },
                        50,
                        cx,
                    ));
                    assert!(!shell.is_contributed_media_request(req4));
                })
                .unwrap();

            // 6. Editor vs contributed bidirectional slot contention:
            //    When a PresentedEditor is active, contributed request_media_pick returns Busy;
            //    hiding the page downgrades PresentedEditor to PresentedOrphaned until OS reply.
            window
                .update(cx, |shell, _, _| {
                    shell.native_media.slot =
                        Some(NativeMediaSlot::PresentedEditor(EditorMediaRequest {
                            id: (99 << 2) | 1,
                            workspace: WorkspaceKey::of(shell.state.active_workspace()),
                            page: "missing-doc".into(),
                            editor_request_id: 0,
                        }));
                })
                .unwrap();
            assert_eq!(
                handle_v4.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                Err(PickStartError::Busy),
                "active PresentedEditor must block contributed pick with Busy"
            );
            window
                .update(cx, |shell, _, cx| {
                    shell.cancel_media_for_hidden_page();
                    // Still held as PresentedOrphaned until OS replies.
                    assert!(shell.is_contributed_media_request((99 << 2) | 1));
                    assert!(!shell.ingest_native_media(
                        (99 << 2) | 1,
                        PickedMediaInput {
                            filename: String::new(),
                            mime_type: String::new(),
                            bytes: Vec::new(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        60,
                        cx,
                    ));
                })
                .unwrap();
            let same_update_old_sink = same_update_old_in.clone();
            assert_eq!(
                handle_v4.request_media_pick(
                    MediaPickKind::File,
                    move |_, _| {
                        same_update_old_sink.set(same_update_old_sink.get() + 1);
                    },
                    cx,
                ),
                Ok(()),
                "slot must be free again once OS reply clears the orphaned editor request"
            );
            // 7. Same outer App update: ingest queues deferred delivery, then sheet closes and
            //    reopens with the SAME ID before deferred callbacks flush. Neither old nor new
            //    instance may receive the stale bytes.
            let req5 = window
                .update(cx, |shell, _, _| shell.take_native_media_request())
                .unwrap();
            assert_eq!(req5 & 3, 2);
            let same_update_new_sink = same_update_new_in.clone();
            let batch = cx.new(|_| ());
            batch.update(cx, |_, cx| {
                window
                    .update(cx, |shell, _, cx| {
                        assert!(shell.ingest_native_media(
                            req5,
                            PickedMediaInput {
                                filename: "stale.bin".into(),
                                mime_type: "application/octet-stream".into(),
                                bytes: vec![9, 8, 7],
                                dimensions: None,
                                caption: String::new(),
                            },
                            70,
                            cx,
                        ));
                        // Close the sheet in the SAME outer App update before deferred callbacks flush.
                        shell.state.close_sheet(71.0);
                        shell.sync_contributions(cx);
                    })
                    .unwrap();
                assert_eq!(
                    same_update_old_in.get(),
                    0,
                    "deferred delivery must not have flushed before same-update reopen"
                );
                assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
                let handle_v5 = view_handle.borrow().clone().expect("reopened handle v5");
                assert_eq!(
                    handle_v5.request_media_pick(
                        MediaPickKind::File,
                        move |picked, _| {
                            same_update_new_sink.borrow_mut().push(picked);
                        },
                        cx,
                    ),
                    Ok(())
                );
            });
            assert_eq!(
                same_update_old_in.get(),
                0,
                "old sheet instance must not receive deferred bytes after same-update close/reopen"
            );
            assert!(
                same_update_new_in.borrow().is_empty(),
                "reopened sheet instance must not receive previous instance's deferred bytes"
            );

            // 8. In-flight taken picker during same-account re-sign-in (epoch bump) and sign-out:
            //    old bytes must be discarded and the slot must become reusable after the OS reply.
            let req_clear = window
                .update(cx, |shell, _, _| shell.take_native_media_request())
                .unwrap();
            assert_ne!(req_clear, 0);
            window
                .update(cx, |shell, _, cx| {
                    let _ = shell.ingest_native_media(
                        req_clear,
                        PickedMediaInput {
                            filename: String::new(),
                            mime_type: String::new(),
                            bytes: Vec::new(),
                            dimensions: None,
                            caption: String::new(),
                        },
                        75,
                        cx,
                    );
                })
                .unwrap();
            assert_eq!(
                same_update_new_in.borrow().len(),
                1,
                "canceling the reopened sheet's own pick must deliver its own cancellation once"
            );
            assert!(
                same_update_new_in.borrow()[0].is_none(),
                "reopened sheet's own canceled pick must receive None, never stale bytes"
            );
            {
                use affine_client::AccountAccess;
                use affine_store::{AccountScope, CanonicalOrigin};

                let cloud_scope = AccountScope {
                    origin: CanonicalOrigin::parse("https://cloud.example.com").expect("origin"),
                    user_id: "user-media-epoch".into(),
                };
                window
                    .update(cx, |shell, _, _| {
                        let ws = shell.state.active_workspace_mut();
                        ws.summary.is_cloud = true;
                        ws.scope.server_endpoint = "https://cloud.example.com".into();
                        ws.scope.account_id = "user-media-epoch".into();
                        shell.state.cloud.accounts.insert(
                            cloud_scope.clone(),
                            crate::state::MobileAccountInfo {
                                scope: cloud_scope.clone(),
                                display_name: "Lin".into(),
                                email: "lin@example.com".into(),
                                server_id: "srv-cloud".into(),
                                plan_label: String::new(),
                                access: AccountAccess::Active,
                            },
                        );
                        shell
                            .state
                            .cloud
                            .account_session_epochs
                            .insert(cloud_scope.clone(), 1);
                        shell.reconcile_contributed_media();
                    })
                    .unwrap();
                assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
                let handle_epoch1 = view_handle.borrow().clone().expect("epoch 1 handle");
                let reauth_sink = reauth_old_in.clone();
                assert_eq!(
                    handle_epoch1.request_media_pick(
                        MediaPickKind::Image,
                        move |_, _| {
                            reauth_sink.set(reauth_sink.get() + 1);
                        },
                        cx,
                    ),
                    Ok(())
                );
                let req_epoch1 = window
                    .update(cx, |shell, _, _| shell.take_native_media_request())
                    .unwrap();
                assert_eq!(req_epoch1 & 3, 1);
                // Same-account re-sign-in bumps session epoch while OS picker is presented.
                window
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .cloud
                            .account_session_epochs
                            .insert(cloud_scope.clone(), 2);
                        shell.reconcile_contributed_media();
                    })
                    .unwrap();
                assert_eq!(
                    handle_epoch1.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                    Err(PickStartError::Busy),
                    "epoch-revoked presented pick must hold orphan placeholder until OS reply"
                );
                window
                    .update(cx, |shell, _, cx| {
                        assert!(shell.is_contributed_media_request(req_epoch1));
                        assert!(!shell.ingest_native_media(
                            req_epoch1,
                            PickedMediaInput {
                                filename: "stale-epoch.png".into(),
                                mime_type: "image/png".into(),
                                bytes: png_bytes.clone(),
                                dimensions: None,
                                caption: String::new(),
                            },
                            80,
                            cx,
                        ));
                    })
                    .unwrap();
                // Slot is reusable after OS reply clears the epoch-orphaned pick; now test sign-out.
                assert!(root_sheets.open_bottom_sheet("contrib.sample_picker_sheet", cx));
                let handle_epoch2 = view_handle.borrow().clone().expect("epoch 2 handle");
                let signout_sink = signout_old_in.clone();
                assert_eq!(
                    handle_epoch2.request_media_pick(
                        MediaPickKind::File,
                        move |_, _| {
                            signout_sink.set(signout_sink.get() + 1);
                        },
                        cx,
                    ),
                    Ok(())
                );
                let req_signout = window
                    .update(cx, |shell, _, _| shell.take_native_media_request())
                    .unwrap();
                assert_eq!(req_signout & 3, 2);
                window
                    .update(cx, |shell, _, _| {
                        shell.state.cloud.accounts.remove(&cloud_scope);
                        shell
                            .state
                            .cloud
                            .account_session_epochs
                            .remove(&cloud_scope);
                        shell.reconcile_contributed_media();
                    })
                    .unwrap();
                window
                    .update(cx, |shell, _, cx| {
                        assert!(shell.is_contributed_media_request(req_signout));
                        assert!(!shell.ingest_native_media(
                            req_signout,
                            PickedMediaInput {
                                filename: "stale-signout.bin".into(),
                                mime_type: "application/octet-stream".into(),
                                bytes: vec![4, 5, 6],
                                dimensions: None,
                                caption: String::new(),
                            },
                            90,
                            cx,
                        ));
                    })
                    .unwrap();
                // Signed-out cloud workspace cannot start a pick; after signing back in, the slot
                // is reusable because the OS reply cleared the sign-out orphan.
                assert_eq!(
                    handle_epoch2.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                    Err(PickStartError::Unavailable),
                    "signed-out cloud workspace must reject new media pick"
                );
                window
                    .update(cx, |shell, _, _| {
                        shell.state.cloud.accounts.insert(
                            cloud_scope.clone(),
                            crate::state::MobileAccountInfo {
                                scope: cloud_scope.clone(),
                                display_name: "Lin".into(),
                                email: "lin@example.com".into(),
                                server_id: "srv-cloud".into(),
                                plan_label: String::new(),
                                access: AccountAccess::Active,
                            },
                        );
                        shell
                            .state
                            .cloud
                            .account_session_epochs
                            .insert(cloud_scope.clone(), 3);
                    })
                    .unwrap();
                assert_eq!(
                    handle_epoch2.request_media_pick(MediaPickKind::Image, |_, _| {}, cx),
                    Ok(()),
                    "slot must be reusable after sign-out orphaned pick receives OS reply"
                );
            }
        });
        platform_outer.run_until_parked();
        assert_eq!(
            same_update_old.get(),
            0,
            "old sheet instance must not receive deferred bytes after close/reopen in same update"
        );
        assert_eq!(
            same_update_new.borrow().len(),
            1,
            "reopened sheet instance must only receive its own cancellation"
        );
        assert!(
            same_update_new.borrow()[0].is_none(),
            "reopened sheet instance must never receive previous instance's deferred bytes"
        );
        assert_eq!(
            reauth_old_called.get(),
            0,
            "epoch-changed in-flight pick must discard stale OS bytes"
        );
        assert_eq!(
            signout_old_called.get(),
            0,
            "signed-out in-flight pick must discard stale OS bytes"
        );
    }
}
