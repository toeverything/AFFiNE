//! Native picker coverage for shared previews, receipt replay, and durable media.

#![cfg(not(target_family = "wasm"))]

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    EnableCloud, EnableCloudPhase, HostKind, MemoryHostBridge, PickedMediaInput, SqliteSyncHost,
    SqliteWorkspaceStore,
    enable_cloud::SourceBlob,
    remote::{
        AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, RemoteError, RemoteFuture,
    },
};
use affine_mobile::{
    MAX_PICKED_MEDIA_BYTES, MobileLocale, MobileShellView, MobileWorkspaceBridge,
    register_mobile_fonts, seed_showcase_state,
    state::{LocalWorkspaceCopySource, MobileDocBlock, StoredWorkspace},
};
use affine_store::{
    AccountScope, CanonicalOrigin, LOCAL_USER_ID, blob::compute_blob_key, sqlite::SetBlob,
};
use image::{ExtendedColorType, GenericImageView, codecs::bmp::BmpEncoder};
use playground::{
    editor_session::{DocPoint, DocumentSelection},
    overlays::{KeyboardToolbarAction, OverlayEvent},
};
use ui::{Application, Context, HeadlessPlatform, Window, WindowOptions, prelude::*};
use ui_tokens::ThemeMode;

const MIB: usize = 1024 * 1024;
const SPACE: &str = "ws-mobile-rust";
const SERVER: &str = "https://app.affine.pro";
const PEER: &str = "local";

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("affine-mobile-media-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    async fn open(&self) -> SqliteWorkspaceStore {
        SqliteWorkspaceStore::open(&self.0, "workspace", PEER, SPACE)
            .await
            .unwrap()
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sized_input(size: usize, color: Option<ExtendedColorType>) -> PickedMediaInput {
    let (filename, mime_type, bytes) = if let Some(color) = color {
        let width = 2048u32;
        let channels = usize::from(color.channel_count());
        let stride = width as usize * channels;
        let height = (size / stride - 1) as u32;
        let pixels = vec![0x9d; stride * height as usize];
        let mut bytes = Vec::with_capacity(size);
        BmpEncoder::new(&mut bytes)
            .encode(&pixels, width, height, color)
            .unwrap();
        // Use a BMP gap before the pixels to reach the exact input size.
        let offset = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
        let gap = size - bytes.len();
        bytes.resize(size, 0);
        bytes.copy_within(offset..size - gap, offset + gap);
        bytes[offset..offset + gap].fill(0);
        bytes[2..6].copy_from_slice(&(size as u32).to_le_bytes());
        bytes[10..14].copy_from_slice(&((offset + gap) as u32).to_le_bytes());
        ("preview.bmp", "image/bmp", bytes)
    } else {
        (
            "attachment.bin",
            "application/octet-stream",
            vec![0x8d; size],
        )
    };
    PickedMediaInput {
        filename: filename.into(),
        mime_type: mime_type.into(),
        bytes,
        dimensions: None,
        caption: "Picker caption".into(),
    }
}

fn request(
    shell: &mut MobileShellView,
    picker: KeyboardToolbarAction,
    win: &mut Window,
    cx: &mut Context<MobileShellView>,
) -> u32 {
    let editor = shell.page_editor().unwrap().clone();
    editor.update(cx, |pv, cx| {
        pv.select_document_range(
            DocumentSelection::caret(DocPoint::new("media-anchor", 0)),
            win,
            cx,
        );
        pv.dispatch_overlay(OverlayEvent::KeyboardToolbar(picker), win, cx);
    });
    let request = shell.take_native_media_request();
    assert_ne!(request, 0);
    request
}

fn media_count(shell: &MobileShellView, doc_id: &str) -> usize {
    shell
        .state
        .doc_by_id(doc_id)
        .unwrap()
        .blocks
        .iter()
        .filter(|b| {
            matches!(
                b,
                MobileDocBlock::Attachment { .. } | MobileDocBlock::Image { .. }
            )
        })
        .count()
}

struct MigrationTarget(SqliteWorkspaceStore);

impl BlobPort for MigrationTarget {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        Box::pin(async move {
            assert_eq!(self.0.space_id(), workspace_id);
            self.0
                .storage()
                .set_blob_for_peer(
                    PEER,
                    SetBlob {
                        key: key.to_owned(),
                        data: bytes,
                        mime: mime.to_owned(),
                    },
                )
                .await
                .map_err(|error| RemoteError::Protocol(error.to_string()))?;
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
                key: key.to_owned(),
                kind: BlobReceiptKind::Uploaded,
            })
        })
    }

    fn download<'a>(
        &'a mut self,
        _: &'a AuthorizedBlobSource,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        unreachable!("migration does not download blobs")
    }

    fn delete<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        unreachable!("migration does not delete blobs")
    }
}

async fn copy_attachment(
    shell: &MobileShellView,
    store: &SqliteWorkspaceStore,
    folder: &TestDirectory,
    key: &str,
) {
    let blob = store.get_blob(key).await.unwrap().unwrap();
    let stored = StoredWorkspace {
        blobs: [(
            key.to_owned(),
            SourceBlob {
                mime: blob.mime,
                bytes: blob.data,
            },
        )]
        .into(),
        ..Default::default()
    };
    let workspace = shell.state.active_workspace();
    let mut source = LocalWorkspaceCopySource::from_workspace(workspace);
    assert!(source.blobs.is_empty());
    source.refresh_from_workspace(workspace, Some(&stored));
    assert!(source.missing_blob_refs().is_empty());

    let scope = AccountScope {
        origin: CanonicalOrigin::parse(SERVER).unwrap(),
        user_id: "media-test".into(),
    };
    let mut snapshot = EnableCloud::new(scope, SPACE, "Media").snapshot();
    snapshot.phase = EnableCloudPhase::CatchingUp;
    snapshot.remote_workspace_id = Some("media-cloud".into());
    let mut migration = EnableCloud::resume(snapshot, &source).unwrap();
    let mut target = MigrationTarget(
        SqliteWorkspaceStore::open(&folder.0, "workspace", PEER, "media-cloud")
            .await
            .unwrap(),
    );
    assert_eq!(
        migration
            .upload_blobs(&mut source, &mut target)
            .await
            .unwrap(),
        1
    );
    let pending = target.0.pending_blob_uploads(PEER).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].key, key);
    target.0.mark_blob_uploaded(PEER, key, 56).await.unwrap();
    assert_eq!(
        migration
            .upload_blobs(&mut source, &mut target)
            .await
            .unwrap(),
        0
    );
    assert!(
        target
            .0
            .pending_blob_uploads(PEER)
            .await
            .unwrap()
            .is_empty()
    );
    target.0.close().await;
}

#[test]
fn native_picker_bounds_replay_shared_previews_migration_and_cold_sqlite() {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    let folder = TestDirectory::new();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let store = Arc::new(runtime.block_on(folder.open()));
    let session = runtime
        .block_on(store.load_workspace_session(
            LOCAL_USER_ID,
            71,
            HostKind::Native,
            PEER,
            SERVER,
            1,
        ))
        .unwrap();
    let host = SqliteSyncHost::new(
        Arc::clone(&store),
        Arc::new(Mutex::new(MemoryHostBridge::new(
            HostKind::Native,
            "media-test",
        ))),
        SERVER.into(),
        runtime.handle().clone(),
    );
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01");
    let (doc, _) = bridge
        .create_and_open_document(&mut state, "Media", Some("media"), 20)
        .unwrap();
    let doc = doc.id.as_str().to_owned();
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let window_out = Rc::new(Cell::new(None));
    let output = Rc::clone(&window_out);
    let doc_to_open = doc.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell.enable_native_media();
                    shell
                        .connect_workspace(bridge, host, 30, |_| {}, cx)
                        .unwrap();
                    shell.state.open_document(&doc_to_open, 31.0);
                    shell
                })
            })
            .unwrap();
        output.set(Some(window));
    });
    let window = window_out.take().unwrap();
    platform.windows()[0].request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        window
            .update(cx, |shell, _, cx| {
                shell.page_editor().unwrap().clone().update(cx, |pv, cx| {
                    pv.edit_document(cx, |ds| {
                        let page = ds.workspace.page_mut(&doc).unwrap();
                        let snapshot = page.read_page_snapshot().unwrap();
                        let note = snapshot
                            .root
                            .unwrap()
                            .children
                            .iter()
                            .find(|node| node.is_page_visible_note())
                            .unwrap()
                            .id
                            .clone();
                        page.add_block(
                            "media-anchor",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Media".into(),
                            },
                            Some(&note),
                            None,
                            32,
                        )
                        .unwrap();
                    });
                });
            })
            .unwrap();
    });
    platform.run_until_parked();

    app.update(|cx| {
        window
            .update(cx, |shell, win, cx| {
                let initial = shell.state.active_workspace().doc_crdt_updates().clone();
                for size in [0, MAX_PICKED_MEDIA_BYTES + 1] {
                    let token = request(shell, KeyboardToolbarAction::Attachment, win, cx);
                    assert!(!shell.ingest_native_media(token, sized_input(size, None), 50, cx));
                    assert!(!shell.ingest_native_media(token, sized_input(1, None), 51, cx));
                }
                let expired = request(shell, KeyboardToolbarAction::Attachment, win, cx);
                shell.state.toggle_page_readonly();
                assert!(!shell.ingest_native_media(expired, sized_input(1, None), 52, cx));
                shell.state.toggle_page_readonly();
                assert_eq!(shell.state.active_workspace().doc_crdt_updates(), &initial);
                assert!(shell.state.active_workspace().local_blobs().is_empty());
                assert!(
                    runtime
                        .block_on(store.storage().list_blobs())
                        .unwrap()
                        .is_empty()
                );

                let cases = [
                    (8 * MIB, None),
                    (32 * MIB, None),
                    (8 * MIB, Some(ExtendedColorType::Rgb8)),
                    (32 * MIB, Some(ExtendedColorType::Rgba8)),
                ];
                for (index, (size, color)) in cases.into_iter().enumerate() {
                    let input = sized_input(size, color);
                    let key = compute_blob_key(&input.bytes);
                    let picker = if color.is_some() {
                        KeyboardToolbarAction::Image
                    } else {
                        KeyboardToolbarAction::Attachment
                    };
                    let token = request(shell, picker, win, cx);
                    assert!(!shell.ingest_native_media(token ^ 3, sized_input(1, None), 54, cx));
                    let input_ptr = input.bytes.as_ptr();
                    assert!(shell.ingest_native_media(token, input, 55, cx));
                    assert!(!shell.ingest_native_media(token, sized_input(1, None), 56, cx));
                    assert_eq!(media_count(shell, &doc), index * 2 + 1);

                    let workspace = shell.state.active_workspace();
                    if let Some(color) = color {
                        let kept = workspace.local_blobs().get(&key).unwrap();
                        assert_eq!(kept.bytes.as_ptr(), input_ptr);
                        let view = shell.page_editor().unwrap().read(cx);
                        let cached = view.document().blobs.get(&key).unwrap();
                        assert!(Arc::ptr_eq(&kept.bytes, cached));
                        let decoded = image::load_from_memory(cached).unwrap();
                        let height =
                            (size / (2048 * usize::from(color.channel_count())) - 1) as u32;
                        assert_eq!(decoded.dimensions(), (2048, height));
                        assert_eq!(
                            decoded.color().has_alpha(),
                            color == ExtendedColorType::Rgba8
                        );
                    } else {
                        assert!(!workspace.local_blobs().contains_key(&key));
                    }
                    if index == 0 {
                        runtime.block_on(copy_attachment(shell, &store, &folder, &key));
                    }
                    runtime.block_on(async {
                        let pending = store.pending_blob_uploads(PEER).await.unwrap();
                        assert_eq!(pending.len(), 1);
                        assert_eq!(pending[0].key, key);
                        assert_eq!(pending[0].size, size);
                        store.mark_blob_uploaded(PEER, &key, 57).await.unwrap();
                    });

                    let token = request(shell, picker, win, cx);
                    assert!(shell.ingest_native_media(token, sized_input(size, color), 58, cx));
                    assert_eq!(media_count(shell, &doc), (index + 1) * 2);
                    runtime.block_on(async {
                        assert!(store.pending_blob_uploads(PEER).await.unwrap().is_empty());
                        assert_eq!(
                            store
                                .storage()
                                .get_blob_uploaded_at(PEER, &key)
                                .await
                                .unwrap(),
                            Some(affine_store::sqlite::millis_to_naive_utc(57)),
                        );
                    });
                }
                let input = sized_input(8 * MIB, None);
                let key = compute_blob_key(&input.bytes);
                runtime
                    .block_on(store.storage().delete_blob(&key, false, 59))
                    .unwrap();
                let token = request(shell, KeyboardToolbarAction::Attachment, win, cx);
                assert!(shell.ingest_native_media(token, input, 60, cx));
                runtime.block_on(async {
                    let pending = store.pending_blob_uploads(PEER).await.unwrap();
                    assert_eq!(pending.len(), 1);
                    assert_eq!(pending[0].key, key);
                    assert_eq!(
                        store
                            .storage()
                            .get_blob_uploaded_at(PEER, &key)
                            .await
                            .unwrap(),
                        None
                    );
                    store.mark_blob_uploaded(PEER, &key, 61).await.unwrap();
                });
                shell.flush_connected_workspace(62).unwrap();
                shell.disconnect_workspace(63).unwrap();
                runtime.block_on(store.close());
                let cold = runtime.block_on(folder.open());
                for (size, color) in cases {
                    let input = sized_input(size, color);
                    let key = compute_blob_key(&input.bytes);
                    let saved = runtime.block_on(cold.get_blob(&key)).unwrap().unwrap();
                    assert_eq!(saved.data, input.bytes);
                    assert_eq!(saved.mime, input.mime_type);
                    assert_eq!(compute_blob_key(&saved.data), key);
                    assert_eq!(saved.key, key);
                }
                assert_eq!(
                    runtime.block_on(cold.storage().list_blobs()).unwrap().len(),
                    cases.len()
                );
                assert!(
                    runtime
                        .block_on(cold.pending_blob_uploads(PEER))
                        .unwrap()
                        .is_empty()
                );
                runtime.block_on(cold.close());
            })
            .unwrap();
    });
}
