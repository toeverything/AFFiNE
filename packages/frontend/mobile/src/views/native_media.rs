//! A picker result applies only to the page and workspace that requested it.

use std::{cell::Cell, rc::Rc};

use affine_client::PickedMediaInput;
use ui::Context;

use crate::{MobileSheet, MobileShellView, host_sync_bridge::WorkspaceKey};

pub const MAX_PICKED_MEDIA_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct NativeMedia {
    enabled: bool,
    source: Rc<Cell<u8>>,
    next_id: u32,
    pending: Option<(u32, WorkspaceKey, String)>,
    editor: Option<ui::WeakEntity<playground::PlaygroundView>>,
}

impl MobileShellView {
    pub fn enable_native_media(&mut self) {
        self.native_media.enabled = true;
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
        if key.account.as_ref().is_some_and(|scope| {
            self.state.cloud.effective_access(scope) != affine_client::AccountAccess::Active
        }) {
            return None;
        }
        Some((key, doc))
    }

    pub(super) fn cancel_media_for_hidden_page(&mut self) {
        if self
            .native_media
            .pending
            .as_ref()
            .is_some_and(|(_, key, id)| {
                self.media_page().as_ref() != Some(&(key.clone(), id.as_str()))
            })
        {
            self.native_media.pending = None;
        }
    }

    pub(super) fn bind_native_media(&mut self, cx: &mut Context<Self>) {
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
        self.native_media.pending = None;
        self.native_media.editor = Some(editor.downgrade());
        let source = self.native_media.source.clone();
        editor.update(cx, |editor, _| {
            let images = source.clone();
            editor.set_image_picker(Some(Rc::new(move || images.set(1))));
            editor.set_attachment_picker(Some(Rc::new(move || source.set(2))));
        });
    }

    /// Lower two bits carry the picker kind. The other bits carry the request ID.
    pub fn take_native_media_request(&mut self) -> u32 {
        let source = self.native_media.source.take();
        if source == 0 || self.native_media.pending.is_some() {
            return 0;
        }
        let Some((key, doc)) = self.media_page() else {
            return 0;
        };
        let doc = doc.to_owned();
        let id = self.native_media.next_id.wrapping_add(1) & 0x3fff_ffff;
        self.native_media.next_id = id;
        self.native_media.pending = Some((id, key, doc));
        (id << 2) | u32::from(source)
    }

    /// Store a content-addressed blob before publishing its document reference.
    pub fn ingest_native_media(
        &mut self,
        request: u32,
        input: PickedMediaInput,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.native_media.pending.as_ref().map(|(id, _, _)| *id) != Some(request >> 2) {
            return false;
        }
        let Some((id, key, doc)) = self.native_media.pending.take() else {
            return false;
        };
        if self.media_page() != Some((key, doc.as_str()))
            || input.bytes.is_empty()
            || input.bytes.len() > MAX_PICKED_MEDIA_BYTES
        {
            return false;
        }
        if self
            .page_editor
            .media_editor(&self.state, &doc, cx)
            .is_none()
        {
            return false;
        }
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return false;
        };
        let Ok(replica) = blocksuite_playground_doc::try_random_client_id() else {
            return false;
        };
        let Ok(record) = affine_client::prepare_ingested_blob(&input, now_ms) else {
            return false;
        };
        // Hold the bridge until the editor accepts the block or the bridge discards the blob.
        let mut bridge = shared.lock().unwrap_or_else(|error| error.into_inner());
        let Ok(created) =
            bridge.persist_picked_blob(&connection.host, &record, input.bytes.clone())
        else {
            return false;
        };
        let block_id = format!("media-native-{replica}-{id}");
        if self
            .page_editor
            .ingest_media(&mut self.state, &input, &block_id, now_ms, cx)
            .is_some()
        {
            bridge.keep_picked_blob(record.key);
            return true;
        }
        if created {
            bridge.discard_picked_blob(&connection.host, record.key, now_ms);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{
        HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore, prepare_ingested_blob,
    };
    use affine_store::{LOCAL_USER_ID, sqlite::SetBlob};
    use blocksuite_playground_doc::session::WorkspaceSession;
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{MobileLocale, MobileWorkspaceBridge, seed_showcase_state};

    #[test]
    fn rejected_native_media_keeps_document_and_shared_blob_without_a_new_upload() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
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
                    let media = PickedMediaInput {
                        filename: "shared.txt".into(),
                        mime_type: "text/plain".into(),
                        bytes: b"Shared media".to_vec(),
                        dimensions: None,
                        caption: String::new(),
                    };
                    let key = prepare_ingested_blob(&media, 40).unwrap().key;
                    for (switching, existing) in [(true, false), (false, false), (false, true)] {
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
                                store.mark_blob_uploaded("peer", &key, 42).await.unwrap();
                            });
                        }
                        let before = shell.state.active_workspace().doc_crdt_updates().clone();
                        assert!(!shell.ingest_native_media(request, media.clone(), 50, cx));
                        assert_eq!(shell.state.active_workspace().doc_crdt_updates(), &before);
                        assert!(shell.state.active_workspace().local_blobs().is_empty());
                        runtime.block_on(async {
                            assert!(store.pending_blob_uploads("peer").await.unwrap().is_empty());
                            let blob = store.get_blob(&key).await.unwrap();
                            if existing {
                                let blob = blob.unwrap();
                                assert_eq!(blob.data, media.bytes);
                                assert_eq!(blob.mime, "application/octet-stream");
                                assert!(
                                    store
                                        .storage()
                                        .get_blob_uploaded_at("peer", &key)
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
}
