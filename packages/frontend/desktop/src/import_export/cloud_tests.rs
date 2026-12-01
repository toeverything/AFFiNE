use std::sync::{Arc, Mutex};

use affine_client::auth::AccountAccess;
use affine_client::blob_ingest::BlobUploadState;
use affine_store::{AccountScope, CanonicalOrigin, blob::compute_blob_key};
use anyhow::{Context as _, Result};
use ui::{AppContext as _, Application, HeadlessPlatform};
use ui_tokens::ThemeMode;

use super::{
    ImportFormat, SourceFile,
    tests::{TIME, TODAY, file},
};
use crate::{
    DesktopAppState, DesktopShellView, StoredWorkspaces, WorkspaceKind,
    doc_store::{PendingUpdates, SessionWriter},
};

#[test]
fn cloud_import_checks_the_active_binding_and_write_fence_before_decoding() -> Result<()> {
    open_cloud_shell(|shell, session, editor_updates, workspace| {
        let before = shell.state.store.visible_docs().len();
        let zip = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../templates/edgeless-snapshot/Brainstorming/Flowchart.zip"),
        )?;
        let notion = super::bundle_tests::notion_export()?;
        let inputs = || {
            [
                (ImportFormat::Markdown, file("test.md", "# Title")),
                (ImportFormat::Html, file("test.html", "<h1>Title</h1>")),
                (
                    ImportFormat::Snapshot,
                    SourceFile {
                        name: "test.bs.zip".into(),
                        bytes: zip.clone(),
                    },
                ),
                (
                    ImportFormat::Snapshot,
                    SourceFile {
                        name: "notion.zip".into(),
                        bytes: notion.clone(),
                    },
                ),
            ]
        };
        for (format, file) in inputs() {
            let error = shell
                .install_import(format, file, TIME, None)
                .expect_err("unbound cloud import");
            assert!(error.to_string().contains("connected cloud workspace"));
        }

        let (scope, remote_id) = mount(shell, session, &editor_updates, workspace);
        shell
            .cloud
            .set_workspace_write_fenced(scope, remote_id, true);
        for (format, file) in inputs() {
            let error = shell
                .install_import(format, file, TIME, None)
                .expect_err("fenced import");
            assert_eq!(error.to_string(), "This cloud workspace is read-only.");
        }
        let malformed = file("broken.bs.zip", "invalid");
        let error = shell
            .install_import(ImportFormat::Snapshot, malformed, TIME, None)
            .expect_err("fenced malformed import");
        assert_eq!(error.to_string(), "This cloud workspace is read-only.");
        assert_eq!(shell.state.store.visible_docs().len(), before);
        assert!(
            session
                .lock()
                .expect("Lock workspace")
                .drain_persist_updates()
                .is_empty()
        );
        Ok(())
    })
}

fn mount(
    shell: &mut DesktopShellView,
    session: &Arc<Mutex<affine_client::WorkspaceSession>>,
    editor_updates: &PendingUpdates,
    workspace: String,
) -> (AccountScope, String) {
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
        user_id: "user".into(),
    };
    let remote_id = "remote-workspace".to_owned();
    shell.cloud.active_scope = Some(scope.clone());
    shell
        .cloud
        .access
        .insert(scope.clone(), AccountAccess::Active);
    shell
        .cloud
        .mounted_keys
        .insert((scope.clone(), remote_id.clone()), workspace.clone());
    shell.cloud.binding = Some(crate::cloud::CloudBinding {
        scope: scope.clone(),
        remote_id: remote_id.clone(),
        shell_id: workspace,
        session: session.clone(),
        editor_updates: editor_updates.clone(),
        doc_id: None,
        collaborators: Vec::new(),
        #[cfg(target_arch = "wasm32")]
        web_root_revision: None,
        #[cfg(target_arch = "wasm32")]
        web_doc_revisions: Default::default(),
    });
    (scope, remote_id)
}

fn open_cloud_shell(
    test: impl FnOnce(
        &mut DesktopShellView,
        &Arc<Mutex<affine_client::WorkspaceSession>>,
        PendingUpdates,
        String,
    ) -> Result<()>,
) -> Result<()> {
    let (mut state, mut sessions) =
        DesktopAppState::open_local(&StoredWorkspaces::new(), ThemeMode::Light, TODAY, TIME)?;
    let workspace = state.store.active_workspace().id.clone();
    let index = sessions
        .iter()
        .position(|(id, _)| id == &workspace)
        .context("Open workspace")?;
    let (_, mut session) = sessions.swap_remove(index);
    let _ = session.drain_persist_updates();
    let session = Arc::new(Mutex::new(session));
    let editor_updates = PendingUpdates::default();
    state.store.bind_writer(SessionWriter::new(
        &workspace,
        session.clone(),
        editor_updates.clone(),
        TIME,
    ));
    state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
    let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
    app.update(|cx| {
        let view = cx.new(|cx| DesktopShellView::new(state, cx));
        view.update(cx, |shell, _| {
            test(shell, &session, editor_updates, workspace)
        })
    })
}

#[test]
fn cloud_zip_import_queues_media_uploads_in_the_document_write() -> Result<()> {
    open_cloud_shell(|shell, session, editor_updates, workspace| {
        mount(shell, session, &editor_updates, workspace);
        let before = shell.state.store.visible_docs().len();
        let input = SourceFile {
            name: "notion.zip".into(),
            bytes: super::bundle_tests::notion_export()?,
        };
        let first = shell.install_import(ImportFormat::Snapshot, input, TIME, None)?;
        assert_eq!(shell.state.store.visible_docs().len(), before + 3);
        assert!(shell.state.store.get_doc(&first).is_some());
        let session = session
            .lock()
            .map_err(|_| anyhow::anyhow!("Cannot lock the session."))?;
        for color in [[200, 30, 30], [30, 200, 30]] {
            let key = compute_blob_key(&super::bundle_tests::png(color)?);
            let record = session.blob_record(&key).context("Queued blob")?;
            assert_eq!(
                (record.upload_state, record.mime_type.as_str()),
                (BlobUploadState::Queued, "image/png")
            );
        }
        assert!(session.is_doc_loaded(&first));
        Ok(())
    })
}

#[test]
fn cloud_zip_import_media_survives_a_sqlite_checkpoint_and_reopen() -> Result<()> {
    use affine_client::{HostKind, SqliteWorkspaceStore};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let dir = std::env::temp_dir().join(format!("affine-cloud-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let chart = super::bundle_tests::png([38, 61, 111])?;
    let key = compute_blob_key(&chart);
    let zip = super::mini_zip::write(vec![
        (
            "Note.md".into(),
            b"# Note\n\n![Picture](assets/pic.png)\n".to_vec(),
        ),
        ("assets/pic.png".into(), chart.clone()),
    ])?;
    let mut opened = None;
    open_cloud_shell(|shell, session, editor_updates, workspace| {
        let (scope, remote_id) = mount(shell, session, &editor_updates, workspace.clone());
        let input = || SourceFile {
            name: "Notes.zip".into(),
            bytes: zip.clone(),
        };
        shell
            .cloud
            .set_workspace_write_fenced(scope.clone(), remote_id.clone(), true);
        let error = shell
            .install_import(ImportFormat::Snapshot, input(), TIME, None)
            .expect_err("fenced import");
        assert_eq!(error.to_string(), "This cloud workspace is read-only.");
        shell
            .cloud
            .set_workspace_write_fenced(scope, remote_id, false);
        let id = shell.install_import(ImportFormat::Snapshot, input(), TIME + 1, None)?;
        let store = runtime.block_on(SqliteWorkspaceStore::open(
            &dir,
            "workspace",
            "local",
            &workspace,
        ))?;
        let mut session = session.lock().expect("Lock workspace");
        runtime.block_on(store.flush_session_mutations(&mut session, Some("peer"), TIME + 2))?;
        runtime.block_on(store.checkpoint())?;
        runtime.block_on(store.close());
        opened = Some((workspace, id));
        Ok(())
    })?;
    let (workspace, id) = opened.context("Imported document")?;
    let store = runtime.block_on(SqliteWorkspaceStore::open(
        &dir,
        "workspace",
        "local",
        &workspace,
    ))?;
    let mut cold = runtime.block_on(store.load_workspace_session(
        "user",
        102,
        HostKind::Native,
        "",
        "",
        TIME + 10,
    ))?;
    runtime.block_on(store.open_or_hydrate_document(&mut cold, &id, TIME + 11))?;
    let snapshot = cold.doc_snapshot(&id).context("Reopened page")?;
    assert!(snapshot.root.iter().flat_map(|block| block.walk()).any(|block| {
        matches!(&block.content, blocksuite_playground_doc::read::BlockContent::Image { source_id, .. } if source_id == &key)
    }));
    let stored = runtime.block_on(store.get_blob(&key))?;
    let pending = runtime.block_on(store.pending_blob_uploads("peer"))?;
    runtime.block_on(store.close());
    std::fs::remove_dir_all(&dir)?;
    assert_eq!(stored.map(|blob| blob.data), Some(chart));
    assert_eq!(
        pending
            .iter()
            .map(|row| row.key.as_str())
            .collect::<Vec<_>>(),
        [key.as_str()]
    );
    Ok(())
}
