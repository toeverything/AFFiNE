//! Gallery screenshots for `General -> Backup` in `1280×800` Light & Dark themes: empty state,
//! archived workspaces list, and permanent delete confirmation modal.

use std::{collections::BTreeMap, path::Path, rc::Rc};

use affine_desktop::{
    DesktopAppState, DesktopWorkspace, WorkspaceKind,
    doc_store::{ArchiveFuture, ArchivedWorkspace, RestoredWorkspace, WorkspaceArchivePort},
};
use anyhow::Result;
use ui_tokens::ThemeMode;

use super::{DesktopSession, capture, click_snap, start_session};

const GALLERY_DAY_MS: i64 = 86_400_000;
const GALLERY_BASE_MS: i64 = 1_796_688_000_000;

struct GalleryArchivePort {
    items: Vec<ArchivedWorkspace>,
}

impl WorkspaceArchivePort for GalleryArchivePort {
    fn list_archived_workspaces(&self) -> ArchiveFuture<'_, Vec<ArchivedWorkspace>> {
        let items = self.items.clone();
        Box::pin(async move { Ok(items) })
    }

    fn restore_archived_workspace<'a>(
        &'a self,
        archive_id: &'a str,
    ) -> ArchiveFuture<'a, RestoredWorkspace> {
        let archive_id = archive_id.to_owned();
        Box::pin(async move {
            Ok(RestoredWorkspace {
                workspace: DesktopWorkspace {
                    id: archive_id,
                    name: "Restored Workspace".to_owned(),
                    kind: WorkspaceKind::Local,
                },
                docs: BTreeMap::new(),
                blobs: BTreeMap::new(),
                restored_at_ms: GALLERY_BASE_MS,
            })
        })
    }

    fn delete_archived_workspace_permanently<'a>(&'a self, _: &'a str) -> ArchiveFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn demo_archives() -> Vec<ArchivedWorkspace> {
    vec![
        ArchivedWorkspace {
            archive_id: "arch-roadmap".into(),
            original_workspace_id: Some("ws-roadmap".into()),
            name: "Product Roadmap".into(),
            archived_at_ms: GALLERY_BASE_MS - 2 * GALLERY_DAY_MS,
            doc_count: 18,
            file_size_bytes: 4_820_000,
        },
        ArchivedWorkspace {
            archive_id: "arch-critique".into(),
            original_workspace_id: Some("ws-critique".into()),
            name: "Design Critique Archive".into(),
            archived_at_ms: GALLERY_BASE_MS - 7 * GALLERY_DAY_MS,
            doc_count: 9,
            file_size_bytes: 1_240_500,
        },
        ArchivedWorkspace {
            archive_id: "arch-notes".into(),
            original_workspace_id: Some("ws-notes".into()),
            name: "Q4 Engineering Notes".into(),
            archived_at_ms: GALLERY_BASE_MS - 19 * GALLERY_DAY_MS,
            doc_count: 34,
            file_size_bytes: 12_900_000,
        },
        ArchivedWorkspace {
            archive_id: "arch-scratch".into(),
            original_workspace_id: Some("ws-scratch".into()),
            name: "Scratchpad".into(),
            archived_at_ms: GALLERY_BASE_MS - 32 * GALLERY_DAY_MS,
            doc_count: 3,
            file_size_bytes: 64_512,
        },
    ]
}

fn open_backup_session(theme: ThemeMode, items: Vec<ArchivedWorkspace>) -> Result<DesktopSession> {
    let mut state = DesktopAppState::seed_showcase(theme, "2026-12-08");
    state.open_settings();
    let session = start_session(1280, 800, 1.0, state)?;
    let port: Rc<dyn WorkspaceArchivePort> = Rc::new(GalleryArchivePort { items });
    session.app.update(|cx| {
        session.window_handle.update(cx, |view, _, cx| {
            view.state.store.set_archive_port(port.clone());
            cx.notify();
        })
    })?;
    session.platform.run_until_parked();
    click_snap(&session, "desktop.settings.backup")?;
    session.platform.run_until_parked();
    Ok(session)
}

pub(super) fn capture_backup_gallery(
    out_dir: &Path,
    theme: ThemeMode,
    tag: &str,
    violations: &mut Vec<String>,
) -> Result<()> {
    let empty = open_backup_session(theme, Vec::new())?;
    capture(
        &empty,
        out_dir,
        &format!("settings-backup-empty-{tag}"),
        violations,
    )?;

    let list = open_backup_session(theme, demo_archives())?;
    capture(
        &list,
        out_dir,
        &format!("settings-backup-list-{tag}"),
        violations,
    )?;

    click_snap(&list, "desktop.settings.backup.item.0.more")?;
    click_snap(&list, "desktop.settings.backup.item.0.delete")?;
    list.platform.run_until_parked();
    capture(
        &list,
        out_dir,
        &format!("settings-backup-delete-confirm-{tag}"),
        violations,
    )?;
    Ok(())
}
