use std::sync::{Arc, Mutex};

use affine_client::auth::AccountAccess;
use affine_store::{AccountScope, CanonicalOrigin};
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
            let before = shell.state.store.visible_docs().len();
            let zip = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../templates/edgeless-snapshot/Brainstorming/Flowchart.zip"),
            )?;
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
                ]
            };
            for (format, file) in inputs() {
                let error = shell
                    .install_import(format, file, TIME, None)
                    .expect_err("unbound cloud import");
                assert!(error.to_string().contains("connected cloud workspace"));
            }

            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://example.com")?,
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
    })
}
