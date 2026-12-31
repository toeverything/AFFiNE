use std::{fs, future::Future, path::PathBuf, rc::Rc, task::Poll};

use affine_client::block_search::sidecar_path;
use affine_desktop::{LocalDocStore as _, doc_store::WorkspaceArchivePort as _};
use affine_store::{
    directory::DocMode,
    sqlite::{SqliteDocStorage, millis_to_naive_utc},
};
use blocksuite_playground_doc::{read::BlockContent, try_random_client_id};
use futures::{channel::oneshot, executor::block_on};
use sqlx::{Connection as _, SqliteConnection};
use ui::{AppContext as _, Application, HeadlessPlatform};
use ui_tokens::ThemeMode;

use super::{
    DesktopWorkspaceArchive, archive_root,
    disk::{
        ARCHIVE_DB_FILE, ARCHIVE_META_FILE, ArchiveMeta, RESTORE_INTENT_FILE, RestoreIntent,
        other_archive_references_original_id, remove_sqlite_and_sidecars,
    },
    recovery::recover_interrupted_restores,
    restore::prepare_restore_on_disk,
};
use crate::{local_host::workspace_path, search::local_db, session_pool::WorkspaceSessionPool};

#[cfg(test)]
mod cases {
    use super::*;

    const NOW_MS: i64 = 1_764_400_000_000;

    fn fresh_dir(name: &str) -> PathBuf {
        let nonce = try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "affine-host-backup-{name}-{}-{nonce:x}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn archive_and_delete_active(
        pool: &Rc<WorkspaceSessionPool>,
        app: &ui::ApplicationHandle,
        shell: &ui::Entity<affine_desktop::DesktopShellView>,
    ) -> String {
        let (ws_id, snapshot, port) = app.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell
                    .start_async_local_workspace_delete(cx)
                    .expect("archive port")
                    .expect("snapshot export")
            })
        });
        block_on(port.archive_local_workspace(snapshot)).unwrap();
        app.update(|cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.finish_delete_workspace_by_id(&ws_id, cx));
            });
        });
        pool.save().unwrap();
        ws_id
    }

    #[test]
    fn archive_restore_permanent_delete_and_traversal_guards_end_to_end() {
        let dir = fresh_dir("e2e");
        let outside = dir.join("outside-secret");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), b"must stay").unwrap();
        let data_dir = dir.join("native");

        let now = Rc::new(std::cell::Cell::new(NOW_MS));
        let clock_now = Rc::clone(&now);
        let pool =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(move || clock_now.get())).unwrap();
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let boot = pool.boot_showcase(None, ThemeMode::Light).unwrap();
        let shell = app.update(|cx| cx.new(|cx| boot.mount(cx).0));
        app.update(|cx| pool.deliver(cx));

        app.update(|cx| {
            shell.update(cx, |shell, _| {
                assert!(shell.state.store.archive_port().is_some());
                assert!(shell.state.store.rename_workspace("Archived Alpha"));
                assert!(shell.state.store.workspaces.len() >= 2);
            });
        });
        let doc_id = create_doc_with_text(
            &app,
            &shell,
            "Preserved archive paragraph",
            Some("Alpha Doc"),
        );
        let deleted_id = archive_and_delete_active(&pool, &app, &shell);

        let port = pool.archive_port();
        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].original_workspace_id.as_deref(),
            Some(deleted_id.as_str())
        );
        assert_eq!(listed[0].name, "Archived Alpha");
        assert!(listed[0].doc_count >= 1);
        assert!(listed[0].file_size_bytes > 0);
        let first_archive_id = listed[0].archive_id.clone();

        // Create a second archived workspace at a newer timestamp to check descending sort order.
        now.set(NOW_MS + 10_000);
        app.update(|cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.state.store.rename_workspace("Archived Beta"));
                shell.sync_editors(cx);
            })
        });
        let second_deleted_id = archive_and_delete_active(&pool, &app, &shell);

        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "Archived Beta");
        assert_eq!(listed[1].name, "Archived Alpha");
        assert!(listed[0].archived_at_ms >= listed[1].archived_at_ms);

        // Restore the first archive: gets conflict-free ID, updates LocalIndex, cleans archive dir.
        let restored = block_on(port.restore_archived_workspace(&first_archive_id)).unwrap();
        assert_ne!(restored.workspace.id, deleted_id);
        assert_eq!(restored.workspace.name, "Archived Alpha");
        assert!(pool.store.allows(&restored.workspace.id));
        assert!(!pool.store.is_deleted(&restored.workspace.id));
        assert!(!archive_root(&data_dir).join(&first_archive_id).exists());

        // Deliver registry update into live shell and switch to restored workspace.
        app.update(|cx| pool.deliver(cx));
        assert_shell_restored_doc(
            &app,
            &shell,
            &restored.workspace.id,
            &doc_id,
            "Alpha Doc",
            "Preserved archive paragraph",
        );

        let restored_id = restored.workspace.id.clone();
        pool.close().unwrap();
        drop(shell);
        drop(pool);

        // Cold reopen verifies restored workspace survives restart with full content.
        let reopened_pool =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 20_000)).unwrap();
        let reopened_boot = reopened_pool.boot(None, ThemeMode::Light).unwrap();
        let reopened_docs = reopened_pool.store.read_workspace(&restored_id).unwrap();
        assert!(reopened_docs.contains_key(&restored_id));
        assert!(reopened_docs.contains_key(&doc_id));
        drop(reopened_boot);

        // Place .memidx sidecars inside the remaining archive dir and beside the tombstoned db.
        let remaining = block_on(reopened_pool.archive_port().list_archived_workspaces()).unwrap();
        assert_eq!(remaining.len(), 1);
        let beta_archive_id = remaining[0].archive_id.clone();
        let beta_dir = archive_root(&data_dir).join(&beta_archive_id);
        let beta_sidecar = sidecar_path(&beta_dir.join(ARCHIVE_DB_FILE));
        let beta_sidecar_tmp = beta_dir.join("storage.memidx.tmp");
        fs::write(&beta_sidecar, b"sidecar").unwrap();
        fs::write(&beta_sidecar_tmp, b"tmp").unwrap();

        let orig_beta_db = local_db(&data_dir, &second_deleted_id).unwrap();
        let orig_beta_sidecar = sidecar_path(&orig_beta_db);
        fs::write(&orig_beta_sidecar, b"orig-sidecar").unwrap();

        // Path traversal attacks must be rejected without touching outside files.
        for bad_id in [
            "",
            ".",
            "..",
            "../outside-secret",
            "..\\outside-secret",
            "/etc/passwd",
            "a/b",
            ".hidden",
            "foo\0bar",
        ] {
            assert!(
                block_on(
                    reopened_pool
                        .archive_port()
                        .delete_archived_workspace_permanently(bad_id)
                )
                .is_err(),
                "expected rejection for {bad_id:?}"
            );
            assert!(
                block_on(
                    reopened_pool
                        .archive_port()
                        .restore_archived_workspace(bad_id)
                )
                .is_err(),
                "expected restore rejection for {bad_id:?}"
            );
        }
        assert!(outside.join("keep.txt").is_file());

        // Symlink inside archive_root must also be rejected.
        #[cfg(unix)]
        {
            let link_path = archive_root(&data_dir).join("evil-link");
            std::os::unix::fs::symlink(&outside, &link_path).unwrap();
            assert!(
                block_on(
                    reopened_pool
                        .archive_port()
                        .delete_archived_workspace_permanently("evil-link")
                )
                .is_err()
            );
            assert!(outside.join("keep.txt").is_file());
            fs::remove_file(&link_path).unwrap();
        }

        // Permanent delete removes archive directory, sidecar files, and tombstoned leftover.
        block_on(
            reopened_pool
                .archive_port()
                .delete_archived_workspace_permanently(&beta_archive_id),
        )
        .unwrap();
        assert!(!beta_dir.exists());
        assert!(!beta_sidecar.exists());
        assert!(!beta_sidecar_tmp.exists());
        assert!(!orig_beta_db.exists());
        assert!(!orig_beta_sidecar.exists());
        assert!(
            block_on(reopened_pool.archive_port().list_archived_workspaces())
                .unwrap()
                .is_empty()
        );

        reopened_pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_cancelled_receiver_cleans_up_target_db_without_orphan() {
        let (dir, _data_dir, pool, app, shell) = open_pool_shell("cancel");

        app.update(|cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.state.store.rename_workspace("Cancel Recovery"));
                shell.sync_editors(cx);
            })
        });
        archive_and_delete_active(&pool, &app, &shell);

        let archive = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let listed = block_on(archive.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let archive_id = listed[0].archive_id.clone();

        let (prep_tx, mut prep_rx) = oneshot::channel();
        let (go_tx, go_rx) = oneshot::channel();
        archive.test_hooks.borrow_mut().pause_after_prepare = Some((prep_tx, go_rx));

        let target_path = {
            let mut restore_fut = archive.restore_archived_workspace(&archive_id);
            let picked = poll_until_signal(&mut restore_fut, &mut prep_rx);
            assert!(picked.exists());
            drop(restore_fut);
            picked
        };
        let _ = go_tx.send(());
        for _ in 0..1_000 {
            if !target_path.exists() {
                break;
            }
            let _ = block_on(archive.list_archived_workspaces());
            std::thread::yield_now();
        }
        assert!(
            !target_path.exists(),
            "orphan database must be cleaned up on receiver drop: {}",
            target_path.display()
        );
        assert!(pool.in_flight_archives.borrow().is_empty());
        assert_eq!(
            block_on(archive.list_archived_workspaces()).unwrap().len(),
            1
        );

        let restored = block_on(archive.restore_archived_workspace(&archive_id)).unwrap();
        assert_eq!(restored.workspace.name, "Cancel Recovery");
        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_archive_cleanup_failure_does_not_leave_restorable_entry_or_ignore_error() {
        let (dir, _data_dir, pool, app, shell) = open_pool_shell("cleanup-err");

        archive_and_delete_active(&pool, &app, &shell);

        let archive = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let listed = block_on(archive.list_archived_workspaces()).unwrap();
        let archive_id = listed[0].archive_id.clone();

        archive.test_hooks.borrow_mut().fail_staged_cleanup = true;
        let Err(err) = block_on(archive.restore_archived_workspace(&archive_id)) else {
            panic!("cleanup failure must be propagated");
        };
        assert!(
            format!("{err:#}").contains("injected staged archive cleanup failure"),
            "{err:#}"
        );
        assert!(
            block_on(archive.list_archived_workspaces())
                .unwrap()
                .is_empty(),
            "failed post-commit cleanup must not leave a re-restorable archive entry"
        );
        assert!(block_on(archive.restore_archived_workspace(&archive_id)).is_err());

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_restore_and_delete_same_archive_are_rejected() {
        let (dir, _data_dir, pool, app, shell) = open_pool_shell("mutex");

        archive_and_delete_active(&pool, &app, &shell);

        let archive_a = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let port_b = pool.archive_port();
        let listed = block_on(archive_a.list_archived_workspaces()).unwrap();
        let archive_id = listed[0].archive_id.clone();

        let (prep_tx, mut prep_rx) = oneshot::channel();
        let (go_tx, go_rx) = oneshot::channel();
        archive_a.test_hooks.borrow_mut().pause_after_prepare = Some((prep_tx, go_rx));

        let mut fut_a = archive_a.restore_archived_workspace(&archive_id);
        let _ = poll_until_signal(&mut fut_a, &mut prep_rx);

        assert!(block_on(port_b.restore_archived_workspace(&archive_id)).is_err());
        assert!(block_on(port_b.delete_archived_workspace_permanently(&archive_id)).is_err());

        let _ = go_tx.send(());
        let restored = block_on(fut_a).unwrap();
        assert!(pool.store.allows(&restored.workspace.id));
        assert!(pool.in_flight_archives.borrow().is_empty());

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_window_restore_syncs_after_draining_prior_delete_and_allows_reading_doc() {
        let (dir, _data_dir, pool, app, shell_a) = open_pool_shell("two-window");
        let boot_b = pool.boot(None, ThemeMode::Light).unwrap();
        let shell_b = app.update(|cx| cx.new(|cx| boot_b.mount(cx).0));
        app.update(|cx| pool.deliver(cx));

        app.update(|cx| {
            shell_a.update(cx, |s, _| {
                assert!(s.state.store.rename_workspace("Shared Backup"))
            })
        });
        let doc_id = create_doc_with_text(
            &app,
            &shell_a,
            "Two-window restored content",
            Some("Shared Doc"),
        );
        let deleted_id = archive_and_delete_active(&pool, &app, &shell_a);

        // Drain the deletion event first so window B drops `deleted_id` before window A restores.
        app.update(|cx| pool.deliver(cx));
        app.update(|cx| {
            shell_b.read_with(cx, |shell, _| {
                assert!(
                    !shell
                        .state
                        .store
                        .workspaces
                        .iter()
                        .any(|w| w.id == deleted_id)
                );
            });
        });

        let port_a = pool.archive_port();
        let listed = block_on(port_a.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let restored = block_on(port_a.restore_archived_workspace(&listed[0].archive_id)).unwrap();
        app.update(|cx| {
            shell_a.update(cx, |shell, cx| {
                shell
                    .append_local_workspace(
                        restored.workspace.clone(),
                        &restored.docs,
                        &restored.blobs,
                        restored.restored_at_ms,
                        cx,
                    )
                    .unwrap();
            });
            pool.deliver(cx);
        });
        assert_shell_restored_doc(
            &app,
            &shell_b,
            &restored.workspace.id,
            &doc_id,
            "Shared Doc",
            "Two-window restored content",
        );

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fallback_original_id_protection_prevents_removing_shared_db_without_meta() {
        let dir = fresh_dir("fallback-meta");
        let root = archive_root(&dir);
        let sibling_without_meta = root.join("ws-shared-1700000000");
        fs::create_dir_all(&sibling_without_meta).unwrap();
        assert!(block_on(other_archive_references_original_id(
            &root,
            "ws-shared"
        )));
        assert!(!block_on(other_archive_references_original_id(
            &root, "ws-other"
        )));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn setup_interrupted_restore(
        dir_name: &str,
        ws_name: &str,
        register: bool,
    ) -> (PathBuf, PathBuf, String, String, PathBuf, PathBuf) {
        let (dir, data_dir, pool, app, shell) = open_pool_shell(dir_name);
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace(ws_name));
                s.sync_editors(cx);
            });
        });
        archive_and_delete_active(&pool, &app, &shell);
        let listed = block_on(pool.archive_port().list_archived_workspaces()).unwrap();
        let archive_id = listed[0].archive_id.clone();
        let prepared = pool
            .store
            .runtime_handle()
            .block_on(prepare_restore_on_disk(
                data_dir.clone(),
                archive_id.clone(),
                pool.store.known_workspaces(),
                pool.store.quarantined_workspaces(),
                NOW_MS,
            ))
            .unwrap();
        let new_id = prepared.new_id.clone();
        let target_path = prepared.target_path.clone();
        let staged_dir = prepared.staged_archive_dir.clone();
        assert!(target_path.exists() && staged_dir.exists());
        assert!(!archive_root(&data_dir).join(&archive_id).exists());
        if register {
            pool.store.register_import(&new_id, &prepared.name).unwrap();
        }
        // Simulate hard process exit before post-prepare cleanup.
        std::mem::forget(prepared);
        pool.close().unwrap();
        drop(shell);
        drop(pool);
        (dir, data_dir, archive_id, new_id, target_path, staged_dir)
    }

    #[test]
    fn restore_interrupted_before_register_recovers_on_reopen_without_duplicate() {
        let (dir, data_dir, archive_id, orphan_id, target_path, staged_dir) =
            setup_interrupted_restore("crash-before-reg", "Crash Before Reg", false);

        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        let recovered = block_on(reopened.archive_port().list_archived_workspaces()).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].archive_id, archive_id);
        assert_eq!(recovered[0].name, "Crash Before Reg");
        assert!(!staged_dir.exists() && !target_path.exists());
        assert!(!reopened.store.allows(&orphan_id));

        let restored = block_on(
            reopened
                .archive_port()
                .restore_archived_workspace(&archive_id),
        )
        .unwrap();
        assert_eq!(restored.workspace.name, "Crash Before Reg");
        assert!(
            block_on(reopened.archive_port().list_archived_workspaces())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            reopened
                .store
                .known_workspaces()
                .iter()
                .filter(|id| *id == &restored.workspace.id)
                .count(),
            1
        );

        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_interrupted_after_register_cleans_staged_on_reopen_without_duplicate() {
        let (dir, data_dir, _archive_id, restored_id, _target_path, staged_dir) =
            setup_interrupted_restore("crash-after-reg", "Crash After Reg", true);

        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        assert!(reopened.store.allows(&restored_id));
        assert!(workspace_path(&data_dir, &restored_id).unwrap().is_file());
        let listed_after = block_on(reopened.archive_port().list_archived_workspaces()).unwrap();
        assert!(listed_after.is_empty());
        assert!(!staged_dir.exists());

        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    fn assert_shell_restored_doc(
        app: &ui::ApplicationHandle,
        shell: &ui::Entity<affine_desktop::DesktopShellView>,
        ws_id: &str,
        doc_id: &str,
        title: &str,
        paragraph: &str,
    ) {
        app.update(|cx| {
        shell.update(cx, |shell, _| {
            let idx = shell.state.store.workspaces.iter().position(|w| w.id == ws_id).unwrap();
            shell.state.switch_workspace(idx);
            shell.state.store.ensure_doc_hydrated(doc_id).unwrap();
            let entry = shell.state.store.get_doc(doc_id).unwrap();
            assert_eq!(entry.meta.title, title);
            let root = entry.snapshot().root.as_ref().unwrap();
            assert!(root.walk().any(|n| matches!(&n.content, BlockContent::Paragraph { text, .. } if text.plain == paragraph)));
        });
    });
    }

    fn poll_until_signal<F, T>(fut: &mut std::pin::Pin<Box<F>>, rx: &mut oneshot::Receiver<T>) -> T
    where
        F: Future + ?Sized,
    {
        block_on(futures::future::poll_fn(|cx| {
            let _ = fut.as_mut().poll(cx);
            std::pin::Pin::new(&mut *rx).poll(cx)
        }))
        .unwrap()
    }

    fn open_pool_shell(
        name: &str,
    ) -> (
        PathBuf,
        PathBuf,
        Rc<WorkspaceSessionPool>,
        ui::ApplicationHandle,
        ui::Entity<affine_desktop::DesktopShellView>,
    ) {
        let dir = fresh_dir(name);
        let data_dir = dir.join("native");
        let pool = WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS)).unwrap();
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let boot = pool.boot_showcase(None, ThemeMode::Light).unwrap();
        let shell = app.update(|cx| cx.new(|cx| boot.mount(cx).0));
        app.update(|cx| pool.deliver(cx));
        (dir, data_dir, pool, app, shell)
    }

    fn create_doc_with_text(
        app: &ui::ApplicationHandle,
        shell: &ui::Entity<affine_desktop::DesktopShellView>,
        text: &str,
        title: Option<&str>,
    ) -> String {
        app.update(|cx| {
            shell.update(cx, |shell, cx| {
                let doc_id = shell.state.create_new_doc(DocMode::Page);
                let t = shell.state.logical_clock_ms;
                shell
                    .state
                    .store
                    .append_paragraph(&doc_id, text, t)
                    .unwrap();
                if let Some(title) = title {
                    assert!(shell.state.store.rename_doc(&doc_id, title, t + 1));
                }
                shell.sync_editors(cx);
                doc_id
            })
        })
    }

    #[test]
    fn concurrent_list_during_active_restore_does_not_rollback_in_flight_restore() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("concurrent-list-restore");
        app.update(|cx| {
            shell.update(cx, |s, _| {
                assert!(s.state.store.rename_workspace("Concurrent Restore"))
            })
        });
        let doc_id = create_doc_with_text(&app, &shell, "Preserved during concurrent list", None);
        archive_and_delete_active(&pool, &app, &shell);

        let archive_a = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let archive_b = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let listed = block_on(archive_a.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let archive_id = listed[0].archive_id.clone();

        let (list_ready_tx, mut list_ready_rx) = oneshot::channel();
        let (list_go_tx, list_go_rx) = oneshot::channel();
        archive_a.test_hooks.borrow_mut().pause_list_before_scan =
            Some((list_ready_tx, list_go_rx));
        let mut list_fut = archive_a.list_archived_workspaces();
        poll_until_signal(&mut list_fut, &mut list_ready_rx);

        let (prep_tx, mut prep_rx) = oneshot::channel();
        let (restore_go_tx, restore_go_rx) = oneshot::channel();
        archive_b.test_hooks.borrow_mut().pause_after_prepare = Some((prep_tx, restore_go_rx));
        let mut restore_fut = archive_b.restore_archived_workspace(&archive_id);
        let target_path = poll_until_signal(&mut restore_fut, &mut prep_rx);
        let staged_dir = fs::read_dir(archive_root(&data_dir))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with(".restoring-"))
            .expect("staged .restoring-* directory")
            .path();

        let _ = list_go_tx.send(());
        assert!(block_on(list_fut).unwrap().is_empty());
        assert!(target_path.exists() && staged_dir.exists());
        assert!(!archive_root(&data_dir).join(&archive_id).exists());

        let _ = restore_go_tx.send(());
        let restored = block_on(restore_fut).unwrap();
        assert_eq!(restored.workspace.name, "Concurrent Restore");
        assert!(pool.store.allows(&restored.workspace.id) && restored.docs.contains_key(&doc_id));
        assert!(target_path.exists() && !staged_dir.exists());
        assert!(
            block_on(archive_a.list_archived_workspaces())
                .unwrap()
                .is_empty()
        );

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_local_workspace_does_not_block_ui_or_checkpoint_unrelated_workspace() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("nonblocking-target-flush");
        let (ws_a, ws_b) = app.update(|cx| {
            shell.read_with(cx, |s, _| {
                assert!(s.state.store.workspaces.len() >= 2);
                (
                    s.state.store.workspaces[0].id.clone(),
                    s.state.store.workspaces[1].id.clone(),
                )
            })
        });
        // Flush unrelated workspace B to disk via WindowStore while keeping `shell` bound to workspace A.
        let (_, b_win_store) = pool.window_store();
        let page = |id: &str| {
            blocksuite_playground_doc::session::PageDocSession::new(id, 13)
                .and_then(|doc| doc.encode_update_v1())
                .unwrap()
        };
        b_win_store.push_update(&ws_b, "b-before", page("b-before"));
        pool.save().unwrap();

        // Hold a SQLite read transaction on B and add WAL + queued in-memory edits so checkpointing B would fail.
        let b_url = format!(
            "sqlite://{}",
            workspace_path(&data_dir, &ws_b).unwrap().display()
        );
        let mut b_reader = pool.store.runtime_handle().block_on(async {
            let mut conn = SqliteConnection::connect(&b_url).await.unwrap();
            sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
            sqlx::query("SELECT count(*) FROM sqlite_schema")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            conn
        });
        pool.store
            .write_doc(None, &ws_b, "b-wal", Some(page("b-wal")));
        pool.store.with_deferred_io(|| {
            b_win_store.push_update(&ws_b, "b-pending", page("b-pending"));
        });

        app.update(|cx| {
            shell.update(cx, |s, _| {
                assert!(s.state.store.rename_workspace("Target A"));
            })
        });
        let doc_a = create_doc_with_text(
            &app,
            &shell,
            "Unflushed A paragraph",
            Some("Unflushed A Doc"),
        );
        pool.store.with_deferred_io(|| {
            b_win_store
                .put_blob(&ws_a, "unflushed-blob", b"unflushed-blob-bytes")
                .unwrap();
        });

        // Park the 1-thread SQLite runtime to prove `archive_local_workspace` + its first poll never block UI.
        let (rt_tx, rt_rx) = std::sync::mpsc::channel::<()>();
        pool.store.runtime_handle().spawn(async move {
            let _ = rt_rx.recv();
        });
        let (target_id, snapshot, port) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        assert_eq!(target_id, ws_a);
        let mut archive_fut = port.archive_local_workspace(snapshot);
        assert!(
            block_on(futures::future::poll_fn(|cx| Poll::Ready(
                archive_fut.as_mut().poll(cx)
            )))
            .is_pending()
        );

        let _ = rt_tx.send(());
        block_on(archive_fut).unwrap();
        let b_live_docs = pool.store.read_workspace(&ws_b).unwrap();
        assert!(b_live_docs.contains_key("b-before") && b_live_docs.contains_key("b-pending"));
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.finish_delete_workspace_by_id(&ws_a, cx))
            })
        });

        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].original_workspace_id.as_deref(),
            Some(ws_a.as_str())
        );
        let restored = block_on(port.restore_archived_workspace(&listed[0].archive_id)).unwrap();
        assert_eq!(
            restored.blobs.get("unflushed-blob").map(|b| b.as_slice()),
            Some(b"unflushed-blob-bytes".as_slice())
        );
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.append_local_workspace(
                    restored.workspace.clone(),
                    &restored.docs,
                    &restored.blobs,
                    restored.restored_at_ms,
                    cx,
                )
                .unwrap();
            });
        });
        assert_shell_restored_doc(
            &app,
            &shell,
            &restored.workspace.id,
            &doc_a,
            "Unflushed A Doc",
            "Unflushed A paragraph",
        );

        pool.store.runtime_handle().block_on(async {
            sqlx::query("COMMIT").execute(&mut b_reader).await.unwrap();
            b_reader.close().await.unwrap();
        });
        pool.close().unwrap();
        drop(shell);
        drop(pool);
        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        let b_docs = reopened.store.read_workspace(&ws_b).unwrap();
        assert!(
            b_docs.contains_key("b-before")
                && b_docs.contains_key("b-wal")
                && b_docs.contains_key("b-pending")
        );
        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_registered_with_missing_target_db_rolls_back_archive_on_reopen() {
        let (dir, data_dir, archive_id, orphan_id, target_path, staged_dir) =
            setup_interrupted_restore("f2-missing-db", "Missing Target DB", true);
        remove_sqlite_and_sidecars(&target_path);
        assert!(!target_path.exists() && staged_dir.exists());

        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        let recovered = block_on(reopened.archive_port().list_archived_workspaces()).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].archive_id, archive_id);
        assert_eq!(recovered[0].name, "Missing Target DB");
        assert!(!staged_dir.exists());
        assert!(archive_root(&data_dir).join(&archive_id).is_dir());

        let restored = block_on(
            reopened
                .archive_port()
                .restore_archived_workspace(&archive_id),
        )
        .unwrap();
        assert_eq!(restored.workspace.name, "Missing Target DB");
        assert_ne!(restored.workspace.id, orphan_id);
        assert!(
            workspace_path(&data_dir, &restored.workspace.id)
                .unwrap()
                .is_file()
        );

        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_cleans_tombstoned_original_db_only_when_unreferenced_by_other_archives() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("f3-orig-db-cleanup");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Single Ref WS"));
                s.sync_editors(cx);
            })
        });
        let ws_x = archive_and_delete_active(&pool, &app, &shell);
        let orig_db_x = local_db(&data_dir, &ws_x).unwrap();
        let orig_sidecar_x = sidecar_path(&orig_db_x);
        let orig_tmp_x = orig_db_x.with_extension("memidx.tmp");
        assert!(orig_db_x.is_file());
        fs::write(&orig_sidecar_x, b"sidecar-x").unwrap();
        fs::write(&orig_tmp_x, b"tmp-x").unwrap();

        let port = pool.archive_port();
        let listed_x = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed_x.len(), 1);
        let restored_x =
            block_on(port.restore_archived_workspace(&listed_x[0].archive_id)).unwrap();
        assert!(pool.store.allows(&restored_x.workspace.id));
        assert!(!orig_db_x.exists() && !orig_sidecar_x.exists() && !orig_tmp_x.exists());

        // Now test preserving the tombstoned original DB while another archive still references it.
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Shared Ref WS"));
                s.sync_editors(cx);
            })
        });
        let ws_y = archive_and_delete_active(&pool, &app, &shell);
        let orig_db_y = local_db(&data_dir, &ws_y).unwrap();
        let orig_sidecar_y = sidecar_path(&orig_db_y);
        fs::write(&orig_sidecar_y, b"sidecar-y").unwrap();

        let sibling_dir = archive_root(&data_dir).join("ws-y-sibling");
        fs::create_dir_all(&sibling_dir).unwrap();
        fs::write(sibling_dir.join(ARCHIVE_DB_FILE), b"placeholder").unwrap();
        let sibling_meta = ArchiveMeta {
            original_workspace_id: ws_y.clone(),
            name: "Sibling Copy".to_owned(),
            archived_at_ms: NOW_MS + 1,
            doc_count: 0,
        };
        fs::write(
            sibling_dir.join(ARCHIVE_META_FILE),
            serde_json::to_vec(&sibling_meta).unwrap(),
        )
        .unwrap();

        let listed_y = block_on(port.list_archived_workspaces()).unwrap();
        let y_archive_id = listed_y
            .iter()
            .find(|item| item.archive_id != "ws-y-sibling")
            .unwrap()
            .archive_id
            .clone();
        block_on(port.restore_archived_workspace(&y_archive_id)).unwrap();
        assert!(
            orig_db_y.is_file() && orig_sidecar_y.is_file(),
            "must keep original DB while sibling archive references it"
        );

        block_on(port.delete_archived_workspace_permanently("ws-y-sibling")).unwrap();
        assert!(!orig_db_y.exists() && !orig_sidecar_y.exists());

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_recovery_cleans_staging_temp_dbs_and_corrupt_restoring_orphans() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("f5-crash-orphans");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Keep Valid Archive"));
                s.sync_editors(cx);
            })
        });
        archive_and_delete_active(&pool, &app, &shell);
        let valid_id = block_on(pool.archive_port().list_archived_workspaces()).unwrap()[0]
            .archive_id
            .clone();
        pool.close().unwrap();
        drop(shell);
        drop(pool);

        let root = archive_root(&data_dir);
        let staging = root.join(".staging-orphan");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join(ARCHIVE_DB_FILE), b"partial").unwrap();
        fs::write(staging.join("storage.memidx"), b"idx").unwrap();

        let missing_intent_no_db = root.join(".restoring-missing-intent-no-db");
        fs::create_dir_all(&missing_intent_no_db).unwrap();
        fs::write(missing_intent_no_db.join("scratch.txt"), b"partial").unwrap();

        let bad_intent = root.join(".restoring-bad-intent");
        fs::create_dir_all(&bad_intent).unwrap();
        fs::write(bad_intent.join(RESTORE_INTENT_FILE), b"{not-json").unwrap();

        let preserved_restoring = root.join(".restoring-missing-intent-with-db");
        fs::create_dir_all(&preserved_restoring).unwrap();
        fs::copy(
            root.join(&valid_id).join(ARCHIVE_DB_FILE),
            preserved_restoring.join(ARCHIVE_DB_FILE),
        )
        .unwrap();
        fs::copy(
            root.join(&valid_id).join(ARCHIVE_META_FILE),
            preserved_restoring.join(ARCHIVE_META_FILE),
        )
        .unwrap();

        let temp_base = workspace_path(&data_dir, "ws-orphan")
            .unwrap()
            .with_extension("db.restore-deadbeef");
        let temp_wal = PathBuf::from(format!("{}-wal", temp_base.display()));
        let temp_shm = PathBuf::from(format!("{}-shm", temp_base.display()));
        let temp_memidx = sidecar_path(&temp_base);
        for path in [&temp_base, &temp_wal, &temp_shm, &temp_memidx] {
            fs::write(path, b"orphan").unwrap();
        }

        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        let listed = block_on(reopened.archive_port().list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|item| item.archive_id == valid_id));
        assert!(
            !staging.exists()
                && !missing_intent_no_db.exists()
                && !bad_intent.exists()
                && !preserved_restoring.exists()
        );
        for item in &listed {
            let restored = block_on(
                reopened
                    .archive_port()
                    .restore_archived_workspace(&item.archive_id),
            )
            .unwrap();
            assert!(!restored.docs.is_empty());
        }
        for path in [&temp_base, &temp_wal, &temp_shm, &temp_memidx] {
            assert!(
                !path.exists(),
                "orphan temp file left behind: {}",
                path.display()
            );
        }

        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_archive_preserves_queued_blobs_and_updates_for_retry_and_restore() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("r2-fail-retains-queue");
        let (ws_a, doc_a) = {
            let doc_a =
                create_doc_with_text(&app, &shell, "Base doc content", Some("Base Doc Title"));
            let ws_a = app.update(|cx| {
                shell.update(cx, |s, cx| {
                    assert!(s.state.store.rename_workspace("Retry Workspace"));
                    s.sync_editors(cx);
                    s.state.store.workspaces[0].id.clone()
                })
            });
            (ws_a, doc_a)
        };
        pool.save().unwrap();

        let page = |id: &str| {
            blocksuite_playground_doc::session::PageDocSession::new(id, 13)
                .and_then(|doc| doc.encode_update_v1())
                .unwrap()
        };
        let queued_doc_bytes = page("queued-doc");
        let (_, win_store) = pool.window_store();
        pool.store.with_deferred_io(|| {
            win_store
                .put_blob(&ws_a, "unflushed-blob-1", b"blob-one-bytes")
                .unwrap();
            win_store
                .put_blob(&ws_a, "unflushed-blob-2", b"blob-two-bytes")
                .unwrap();
            win_store.push_update(&ws_a, "queued-doc", queued_doc_bytes.clone());
            let (_, snap1) = pool.store.snapshot_workspace_for_archive(&ws_a).unwrap();
            let (_, snap2) = pool.store.snapshot_workspace_for_archive(&ws_a).unwrap();
            assert_eq!(snap1.len(), 3);
            assert_eq!(snap2.len(), 3);
        });

        let archive_port = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        archive_port.test_hooks.borrow_mut().fail_archive_stage = true;
        let (target_id, snapshot, _) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        assert_eq!(target_id, ws_a);
        assert!(block_on(archive_port.archive_local_workspace(snapshot)).is_err());
        assert!(
            block_on(archive_port.list_archived_workspaces())
                .unwrap()
                .is_empty()
        );

        let live_blobs = pool.store.blobs(&ws_a);
        assert_eq!(
            live_blobs.get("unflushed-blob-1").map(|b| b.as_slice()),
            Some(b"blob-one-bytes".as_slice())
        );
        assert_eq!(
            live_blobs.get("unflushed-blob-2").map(|b| b.as_slice()),
            Some(b"blob-two-bytes".as_slice())
        );
        assert_eq!(
            pool.store.read_workspace(&ws_a).unwrap().get("queued-doc"),
            Some(&vec![queued_doc_bytes.clone()])
        );

        // Retry with empty snapshot docs + queued Delete before trailing Update, plus open read TX.
        archive_port.test_hooks.borrow_mut().fail_archive_stage = false;
        let ws_url = format!(
            "sqlite://{}",
            workspace_path(&data_dir, &ws_a).unwrap().display()
        );
        let mut reader = pool.store.runtime_handle().block_on(async {
            let mut conn = SqliteConnection::connect(&ws_url).await.unwrap();
            sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
            sqlx::query("SELECT count(*) FROM sqlite_schema")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            conn
        });
        let (_, mut retry_snapshot, _) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        retry_snapshot.docs.clear();
        pool.store.with_deferred_io(|| {
            win_store.push_update(&ws_a, "doomed-doc", page("doomed-v1"));
            win_store.delete_doc(&ws_a, "doomed-doc");
            win_store.push_update(&ws_a, "doomed-doc", page("doomed-after-delete"));
            win_store.push_update(&ws_a, "queued-trailing", page("queued-trailing"));
            block_on(archive_port.archive_local_workspace(retry_snapshot)).unwrap();
        });
        pool.store.runtime_handle().block_on(async {
            sqlx::query("COMMIT").execute(&mut reader).await.unwrap();
            reader.close().await.unwrap();
        });

        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.finish_delete_workspace_by_id(&ws_a, cx))
            });
        });
        let listed = block_on(archive_port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let restored =
            block_on(archive_port.restore_archived_workspace(&listed[0].archive_id)).unwrap();
        assert_eq!(
            restored.blobs.get("unflushed-blob-1").map(|b| b.as_slice()),
            Some(b"blob-one-bytes".as_slice())
        );
        assert_eq!(
            restored.blobs.get("unflushed-blob-2").map(|b| b.as_slice()),
            Some(b"blob-two-bytes".as_slice())
        );
        assert!(restored.docs.contains_key("queued-doc"));
        assert!(restored.docs.contains_key("queued-trailing"));
        assert!(!restored.docs.contains_key("doomed-doc"));
        assert!(restored.docs.contains_key(&doc_a));

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_recovery_two_pass_scan_preserves_restoring_when_target_archive_id_occupied() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("r2-occupied-two-pass");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Original Archive"));
                s.sync_editors(cx);
            })
        });
        archive_and_delete_active(&pool, &app, &shell);
        let occupied_id = block_on(pool.archive_port().list_archived_workspaces()).unwrap()[0]
            .archive_id
            .clone();
        pool.close().unwrap();
        drop(shell);
        drop(pool);

        let root = archive_root(&data_dir);
        let occupied_restoring = root.join(".restoring-occupied");
        fs::create_dir_all(&occupied_restoring).unwrap();
        fs::copy(
            root.join(&occupied_id).join(ARCHIVE_DB_FILE),
            occupied_restoring.join(ARCHIVE_DB_FILE),
        )
        .unwrap();
        fs::copy(
            root.join(&occupied_id).join(ARCHIVE_META_FILE),
            occupied_restoring.join(ARCHIVE_META_FILE),
        )
        .unwrap();
        let intent = RestoreIntent {
            archive_id: occupied_id.clone(),
            target_workspace_id: "ws-unregistered-target".to_owned(),
        };
        fs::write(
            occupied_restoring.join(RESTORE_INTENT_FILE),
            serde_json::to_vec(&intent).unwrap(),
        )
        .unwrap();

        let known = std::collections::BTreeSet::new();
        recover_interrupted_restores(&root, &data_dir, &known).unwrap();
        recover_interrupted_restores(&root, &data_dir, &known).unwrap();

        let reopened =
            WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS + 10_000)).unwrap();
        let listed = block_on(reopened.archive_port().list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|item| item.archive_id == occupied_id));
        assert!(!occupied_restoring.exists());
        for item in &listed {
            assert!(
                !root
                    .join(&item.archive_id)
                    .join(RESTORE_INTENT_FILE)
                    .exists()
            );
            let restored = block_on(
                reopened
                    .archive_port()
                    .restore_archived_workspace(&item.archive_id),
            )
            .unwrap();
            assert!(!restored.docs.is_empty());
        }

        reopened.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn first_archive_concurrent_with_first_list_does_not_delete_staging_dir() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("r2-concurrent-list-archive");
        let root = archive_root(&data_dir);
        let stale_staging = root.join(".staging-stale-crash");
        fs::create_dir_all(&stale_staging).unwrap();
        fs::write(stale_staging.join(ARCHIVE_DB_FILE), b"stale").unwrap();

        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Concurrent Archive"));
                s.sync_editors(cx);
            })
        });

        let archive_port = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let (paused_tx, paused_rx) = oneshot::channel();
        let (resume_tx, resume_rx) = oneshot::channel();
        archive_port.test_hooks.borrow_mut().pause_list_before_scan = Some((paused_tx, resume_rx));

        let mut list_fut = archive_port.list_archived_workspaces();
        assert!(
            block_on(futures::future::poll_fn(|cx| Poll::Ready(
                list_fut.as_mut().poll(cx)
            )))
            .is_pending()
        );
        block_on(paused_rx).unwrap();

        let (ws_id, snapshot, _) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        block_on(archive_port.archive_local_workspace(snapshot)).unwrap();
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.finish_delete_workspace_by_id(&ws_id, cx))
            });
        });

        let _ = resume_tx.send(());
        let listed = block_on(list_fut).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].original_workspace_id.as_deref(),
            Some(ws_id.as_str())
        );
        assert!(!stale_staging.exists());

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn summary_without_meta_reads_root_only_and_backfills_meta_without_loading_blobs() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("summary-root-only");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Root Only Archive"));
                s.sync_editors(cx);
            })
        });
        let doc_one = create_doc_with_text(&app, &shell, "First archived page", Some("Doc One"));
        let doc_two = create_doc_with_text(&app, &shell, "Second archived page", Some("Doc Two"));
        let ws_id = app
            .update(|cx| shell.read_with(cx, |s, _| s.state.store.active_workspace().id.clone()));
        let (_, win_store) = pool.window_store();
        let big_blob = vec![0xABu8; 1024 * 1024];
        win_store.put_blob(&ws_id, "big-blob", &big_blob).unwrap();
        let archived_id = archive_and_delete_active(&pool, &app, &shell);

        let port = pool.archive_port();
        let initial = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(initial.len(), 1);
        assert_eq!(
            initial[0].original_workspace_id.as_deref(),
            Some(archived_id.as_str())
        );
        let expected_count = initial[0].doc_count;
        assert!(expected_count >= 2);
        let archive_dir = archive_root(&data_dir).join(&initial[0].archive_id);
        let meta_path = archive_dir.join(ARCHIVE_META_FILE);
        assert!(meta_path.is_file());
        fs::remove_file(&meta_path).unwrap();
        assert!(!meta_path.exists());

        // Add a second meta-less archive with an invalid blob mime (`X'ff'`) and corrupt
        // non-root page bytes (`X'deadbeef'`) so any full-blob or full-doc scan would fail.
        let legacy_dir = archive_root(&data_dir).join("legacy-no-meta");
        fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_db = legacy_dir.join(ARCHIVE_DB_FILE);
        fs::copy(archive_dir.join(ARCHIVE_DB_FILE), &legacy_db).unwrap();
        let legacy_url = format!("sqlite://{}", legacy_db.display());
        pool.store.runtime_handle().block_on(async {
            let mut conn = SqliteConnection::connect(&legacy_url).await.unwrap();
            sqlx::query(
                "INSERT INTO blobs (key, data, mime, size) VALUES ('bad-mime-blob', randomblob(1048576), X'ff', 1048576)",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query("UPDATE snapshots SET data = X'deadbeef' WHERE doc_id = ?")
                .bind(&doc_one)
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("UPDATE snapshots SET data = X'deadbeef' WHERE doc_id = ?")
                .bind(&doc_two)
                .execute(&mut conn)
                .await
                .unwrap();
            conn.close().await.unwrap();
        });

        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 2);
        for item in &listed {
            assert_eq!(item.name, "Root Only Archive");
            assert_eq!(item.doc_count, expected_count);
            assert!(item.file_size_bytes >= 1_048_576);
        }
        assert!(meta_path.is_file());
        assert!(legacy_dir.join(ARCHIVE_META_FILE).is_file());

        let backfilled: ArchiveMeta =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert_eq!(backfilled.original_workspace_id, archived_id);
        assert_eq!(backfilled.name, "Root Only Archive");
        assert_eq!(backfilled.doc_count, expected_count);

        // Corrupt storage.db contents after backfill: subsequent list hits archive-meta.json.
        fs::write(archive_dir.join(ARCHIVE_DB_FILE), vec![0u8; 64]).unwrap();
        let cached = block_on(port.list_archived_workspaces()).unwrap();
        let first_cached = cached
            .iter()
            .find(|item| item.archive_id == initial[0].archive_id)
            .unwrap();
        assert_eq!(first_cached.name, "Root Only Archive");
        assert_eq!(first_cached.doc_count, expected_count);

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_via_vacuum_into_preserves_original_doc_timestamps_and_merges_pending_writes() {
        const HIST_TS_MS: i64 = 1_705_322_096_000;
        let hist_ts = millis_to_naive_utc(HIST_TS_MS);

        let (dir, data_dir, pool, app, shell) = open_pool_shell("vacuum-timestamps");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Vacuum Archive WS"));
                s.sync_editors(cx);
            })
        });
        let doc_hist = create_doc_with_text(&app, &shell, "Historical paragraph", Some("Hist Doc"));
        let doc_update =
            create_doc_with_text(&app, &shell, "Before pending edit", Some("Update Doc"));
        let doc_delete = create_doc_with_text(&app, &shell, "To be deleted", Some("Delete Doc"));
        let ws_id = app
            .update(|cx| shell.read_with(cx, |s, _| s.state.store.active_workspace().id.clone()));
        let committed_blob = vec![0x3Cu8; 256 * 1024];
        let (_, win_store) = pool.window_store();
        win_store
            .put_blob(&ws_id, "committed-blob", &committed_blob)
            .unwrap();
        pool.save().unwrap();

        let source_db = workspace_path(&data_dir, &ws_id).unwrap();
        let source_url = format!("sqlite://{}", source_db.display());
        pool.close().unwrap();
        drop(shell);
        drop(pool);

        // Compact `doc_hist` into `snapshots` and stamp historical timestamps on disk.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let storage = SqliteDocStorage::new(source_db.to_string_lossy().into_owned());
            assert!(storage.get_doc(&doc_hist).await.unwrap().is_some());
            storage.checkpoint().await.unwrap();
            storage.close().await;

            let mut conn = SqliteConnection::connect(&source_url).await.unwrap();
            let snap_res = sqlx::query("UPDATE snapshots SET updated_at = ? WHERE doc_id = ?")
                .bind(hist_ts)
                .bind(&doc_hist)
                .execute(&mut conn)
                .await
                .unwrap();
            assert_eq!(snap_res.rows_affected(), 1);
            let clock_res = sqlx::query("UPDATE clocks SET timestamp = ? WHERE doc_id = ?")
                .bind(hist_ts)
                .bind(&doc_hist)
                .execute(&mut conn)
                .await
                .unwrap();
            assert_eq!(clock_res.rows_affected(), 1);
            conn.close().await.unwrap();
        });
        drop(rt);

        let pool = WorkspaceSessionPool::open(&data_dir, &[], Rc::new(|| NOW_MS)).unwrap();
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let boot = pool.boot_showcase(None, ThemeMode::Light).unwrap();
        let shell = app.update(|cx| cx.new(|cx| boot.mount(cx).0));
        app.update(|cx| pool.deliver(cx));
        app.update(|cx| {
            shell.update(cx, |s, _| {
                let idx = s
                    .state
                    .store
                    .workspaces
                    .iter()
                    .position(|w| w.id == ws_id)
                    .unwrap();
                s.state.switch_workspace(idx);
            })
        });

        let (_, win_store) = pool.window_store();
        let queued_blob = vec![0x7Eu8; 256 * 1024];
        let port = pool.archive_port();

        pool.store.with_deferred_io(|| {
            app.update(|cx| {
                shell.update(cx, |s, cx| {
                    s.state
                        .store
                        .append_paragraph(&doc_update, "Queued pending edit", NOW_MS + 500)
                        .unwrap();
                    s.sync_editors(cx);
                })
            });
            win_store.delete_doc(&ws_id, &doc_delete);
            win_store
                .put_blob(&ws_id, "queued-blob", &queued_blob)
                .unwrap();
            let (target_id, snapshot, _) = app.update(|cx| {
                shell.update(cx, |s, cx| {
                    s.start_async_local_workspace_delete(cx).unwrap().unwrap()
                })
            });
            assert_eq!(target_id, ws_id);
            block_on(port.archive_local_workspace(snapshot)).unwrap();

            // Verify source DB was not modified or populated with queued writes during archive.
            pool.store.runtime_handle().block_on(async {
                let ro = SqliteDocStorage::open_read_only(source_db.to_string_lossy());
                assert!(ro.get_blob("queued-blob").await.unwrap().is_none());
                assert!(ro.get_doc_readonly(&doc_delete).await.unwrap().is_some());
                assert_eq!(
                    ro.get_doc_snapshot(&doc_hist)
                        .await
                        .unwrap()
                        .unwrap()
                        .timestamp,
                    hist_ts
                );
                ro.close().await;
            });
        });

        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.finish_delete_workspace_by_id(&ws_id, cx));
            })
        });
        pool.save().unwrap();

        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let archive_id = listed[0].archive_id.clone();
        let archived_db = archive_root(&data_dir)
            .join(&archive_id)
            .join(ARCHIVE_DB_FILE);

        pool.store.runtime_handle().block_on(async {
            let arch =
                SqliteDocStorage::open_backup_immutable(archived_db.to_string_lossy()).unwrap();
            assert_eq!(
                arch.get_doc_snapshot(&doc_hist)
                    .await
                    .unwrap()
                    .unwrap()
                    .timestamp,
                hist_ts
            );
            assert_eq!(
                arch.get_doc_clock(&doc_hist)
                    .await
                    .unwrap()
                    .unwrap()
                    .timestamp,
                hist_ts
            );
            assert!(arch.get_doc_readonly(&doc_delete).await.unwrap().is_none());
            assert_eq!(
                arch.get_blob("committed-blob").await.unwrap().unwrap().data,
                committed_blob
            );
            assert_eq!(
                arch.get_blob("queued-blob").await.unwrap().unwrap().data,
                queued_blob
            );
            arch.close().await;
        });

        let restored = block_on(port.restore_archived_workspace(&archive_id)).unwrap();
        assert!(!restored.docs.contains_key(&doc_delete));
        assert_eq!(
            restored.blobs.get("committed-blob").map(|b| b.as_slice()),
            Some(committed_blob.as_slice())
        );
        assert_eq!(
            restored.blobs.get("queued-blob").map(|b| b.as_slice()),
            Some(queued_blob.as_slice())
        );

        let restored_db = workspace_path(&data_dir, &restored.workspace.id).unwrap();
        pool.store.runtime_handle().block_on(async {
            let ro = SqliteDocStorage::open_read_only(restored_db.to_string_lossy());
            assert_eq!(
                ro.get_doc_snapshot(&doc_hist)
                    .await
                    .unwrap()
                    .unwrap()
                    .timestamp,
                hist_ts
            );
            assert_eq!(
                ro.get_doc_clock(&doc_hist)
                    .await
                    .unwrap()
                    .unwrap()
                    .timestamp,
                hist_ts
            );
            assert!(ro.get_doc_readonly(&doc_delete).await.unwrap().is_none());
            assert_eq!(
                ro.get_blob("committed-blob").await.unwrap().unwrap().data,
                committed_blob
            );
            assert_eq!(
                ro.get_blob("queued-blob").await.unwrap().unwrap().data,
                queued_blob
            );
            ro.close().await;
        });

        app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.append_local_workspace(
                    restored.workspace.clone(),
                    &restored.docs,
                    &restored.blobs,
                    restored.restored_at_ms,
                    cx,
                )
                .unwrap();
            })
        });
        assert_shell_restored_doc(
            &app,
            &shell,
            &restored.workspace.id,
            &doc_hist,
            "Hist Doc",
            "Historical paragraph",
        );
        assert_shell_restored_doc(
            &app,
            &shell,
            &restored.workspace.id,
            &doc_update,
            "Update Doc",
            "Queued pending edit",
        );

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_write_pause_prevents_torn_snapshot_without_blocking_other_workspaces() {
        let (dir, data_dir, pool, app, shell) = open_pool_shell("write-pause-t0");
        let (ws_a, ws_b) = app.update(|cx| {
            shell.read_with(cx, |s, _| {
                assert!(s.state.store.workspaces.len() >= 2);
                (
                    s.state.store.workspaces[0].id.clone(),
                    s.state.store.workspaces[1].id.clone(),
                )
            })
        });
        let page_with_text = |id: &str, text: &str| {
            let mut doc = blocksuite_playground_doc::session::PageDocSession::new(id, 13).unwrap();
            doc.add_block(
                "root",
                blocksuite_playground_doc::schema::BlockSpec::Page {
                    title: id.to_owned(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            doc.add_block(
                "note",
                blocksuite_playground_doc::schema::BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            doc.add_block(
                "para",
                blocksuite_playground_doc::schema::BlockSpec::Paragraph {
                    paragraph_type: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: text.into(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            doc.encode_update_v1().unwrap()
        };
        let doc_base = create_doc_with_text(&app, &shell, "Base text", Some("Base Doc"));
        pool.save().unwrap();

        let a_old_bytes = page_with_text("doc-a-t0", "a-old");
        let a_new_bytes = page_with_text("doc-a-t0", "a-new");
        let b_new_bytes = page_with_text("doc-b-new", "b-new");
        let other_bytes = page_with_text("other-ws-doc", "other-ws");
        let (_, win_store) = pool.window_store();

        let archive_port = DesktopWorkspaceArchive::new(Rc::downgrade(&pool));
        let (ready_tx, mut ready_rx) = oneshot::channel();
        let (go_tx, go_rx) = oneshot::channel();
        archive_port.test_hooks.borrow_mut().pause_before_vacuum = Some((ready_tx, go_rx));

        let archive_fut = pool.store.with_deferred_io(|| {
            win_store.push_update(&ws_a, "doc-a-t0", a_old_bytes.clone());
            win_store.put_blob(&ws_a, "blob-a", b"blob-a-old").unwrap();
            let (_, snapshot, _) = app.update(|cx| {
                shell.update(cx, |s, cx| {
                    s.start_async_local_workspace_delete(cx).unwrap().unwrap()
                })
            });
            let mut fut = archive_port.archive_local_workspace(snapshot);
            let _ = poll_until_signal(&mut fut, &mut ready_rx);
            fut
        });

        // `with_deferred_io` has exited (`defer_io == false`), while `pause_guard` holds `ws_a` at T0.
        assert!(pool.store.is_write_paused(&ws_a));
        assert!(!pool.store.is_write_paused(&ws_b));
        win_store.push_update(&ws_a, "doc-a-t0", a_new_bytes.clone());
        win_store.push_update(&ws_a, "doc-b-new", b_new_bytes.clone());
        win_store.put_blob(&ws_a, "blob-a", b"blob-a-new").unwrap();
        pool.store.put_blob(&ws_a, "blob-b", b"blob-b-new").unwrap();
        assert!(pool.store.delete_blob(&ws_a, "blob-a").is_err());

        // Non-target workspace `ws_b` still drains to disk immediately.
        win_store.push_update(&ws_b, "other-ws-doc", other_bytes);
        pool.store.drain();

        let ws_a_db = workspace_path(&data_dir, &ws_a).unwrap();
        let ws_b_db = workspace_path(&data_dir, &ws_b).unwrap();
        pool.store.runtime_handle().block_on(async {
            let ro_b = SqliteDocStorage::open_read_only(ws_b_db.to_string_lossy());
            assert!(
                ro_b.get_doc_readonly("other-ws-doc")
                    .await
                    .unwrap()
                    .is_some()
            );
            ro_b.close().await;

            let ro_a = SqliteDocStorage::open_read_only(ws_a_db.to_string_lossy());
            assert!(ro_a.get_doc_readonly("doc-a-t0").await.unwrap().is_none());
            assert!(ro_a.get_doc_readonly("doc-b-new").await.unwrap().is_none());
            assert!(ro_a.get_blob("blob-a").await.unwrap().is_none());
            assert!(ro_a.get_blob("blob-b").await.unwrap().is_none());
            ro_a.close().await;
        });

        // Finish archiving and confirm ws_a resumes draining queued post-T0 writes.
        let _ = go_tx.send(());
        block_on(archive_fut).unwrap();
        assert!(!pool.store.is_write_paused(&ws_a));

        pool.store.runtime_handle().block_on(async {
            let ro_a = SqliteDocStorage::open_read_only(ws_a_db.to_string_lossy());
            assert!(ro_a.get_doc_readonly("doc-b-new").await.unwrap().is_some());
            assert_eq!(
                ro_a.get_blob("blob-b").await.unwrap().unwrap().data,
                b"blob-b-new"
            );
            ro_a.close().await;
        });

        // Verify the archived snapshot matches T0 atomically without `{a=old, b=new}` tearing.
        let listed = block_on(archive_port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let archived_db = archive_root(&data_dir)
            .join(&listed[0].archive_id)
            .join(ARCHIVE_DB_FILE);
        pool.store.runtime_handle().block_on(async {
            let arch =
                SqliteDocStorage::open_backup_immutable(archived_db.to_string_lossy()).unwrap();
            assert!(arch.get_doc_readonly(&doc_base).await.unwrap().is_some());
            assert_eq!(
                arch.get_doc_readonly("doc-a-t0")
                    .await
                    .unwrap()
                    .unwrap()
                    .bin,
                a_old_bytes
            );
            assert!(arch.get_doc_readonly("doc-b-new").await.unwrap().is_none());
            assert_eq!(
                arch.get_blob("blob-a").await.unwrap().unwrap().data,
                b"blob-a-old"
            );
            assert!(arch.get_blob("blob-b").await.unwrap().is_none());
            arch.close().await;
        });

        // Also verify failed archive releases the pause guard so queued writes still flush.
        let (fail_tx, mut fail_rx) = oneshot::channel();
        let (fail_go_tx, fail_go_rx) = oneshot::channel();
        archive_port.test_hooks.borrow_mut().fail_archive_stage = true;
        archive_port.test_hooks.borrow_mut().pause_before_vacuum = Some((fail_tx, fail_go_rx));
        let (_, retry_snapshot, _) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        let mut fail_fut = archive_port.archive_local_workspace(retry_snapshot);
        poll_until_signal(&mut fail_fut, &mut fail_rx);
        assert!(pool.store.is_write_paused(&ws_a));
        win_store
            .put_blob(&ws_a, "post-fail-blob", b"after-fail")
            .unwrap();
        let _ = fail_go_tx.send(());
        assert!(block_on(fail_fut).is_err());
        assert!(!pool.store.is_write_paused(&ws_a));
        pool.store.runtime_handle().block_on(async {
            let ro_a = SqliteDocStorage::open_read_only(ws_a_db.to_string_lossy());
            assert_eq!(
                ro_a.get_blob("post-fail-blob").await.unwrap().unwrap().data,
                b"after-fail"
            );
            ro_a.close().await;
        });

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_local_workspace_persists_unsaved_editor_edits_without_explicit_save() {
        let (dir, _data_dir, pool, app, shell) = open_pool_shell("unsaved-edit-archive");
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.state.store.rename_workspace("Unsaved Edit WS"));
                s.sync_editors(cx);
            })
        });
        let doc_id =
            create_doc_with_text(&app, &shell, "Initial saved paragraph", Some("Live Doc"));
        pool.save().unwrap();

        // Edit the document in the window without calling `pool.save()` before archiving.
        let (ws_id, snapshot, port) = app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.state
                    .store
                    .append_paragraph(&doc_id, "Unsaved live edit", NOW_MS + 200)
                    .unwrap();
                s.sync_editors(cx);
                s.start_async_local_workspace_delete(cx).unwrap().unwrap()
            })
        });
        block_on(port.archive_local_workspace(snapshot)).unwrap();
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                assert!(s.finish_delete_workspace_by_id(&ws_id, cx));
            })
        });

        let listed = block_on(port.list_archived_workspaces()).unwrap();
        assert_eq!(listed.len(), 1);
        let restored = block_on(port.restore_archived_workspace(&listed[0].archive_id)).unwrap();
        app.update(|cx| {
            shell.update(cx, |s, cx| {
                s.append_local_workspace(
                    restored.workspace.clone(),
                    &restored.docs,
                    &restored.blobs,
                    restored.restored_at_ms,
                    cx,
                )
                .unwrap();
            })
        });
        assert_shell_restored_doc(
            &app,
            &shell,
            &restored.workspace.id,
            &doc_id,
            "Live Doc",
            "Unsaved live edit",
        );

        pool.close().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
