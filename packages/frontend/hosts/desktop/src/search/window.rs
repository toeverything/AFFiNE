//! The block search source of one window.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use affine_desktop::{DesktopShellView, quick_search::BlockSearch};
use affine_store::sqlite::resolve_workspace_db_path;
use ui::Context;

use crate::session_pool::WorkspaceSessionPool;

/// The database of the local workspace `id` under `data_dir`.
pub(crate) fn local_db(data_dir: &Path, id: &str) -> Option<PathBuf> {
    resolve_workspace_db_path(data_dir, "workspace", "local", id).ok()
}

struct WindowSearch {
    pool: Weak<WorkspaceSessionPool>,
    window: u64,
    /// The workspace that the source of the shell searches.
    shown: RefCell<Option<String>>,
}

impl WindowSearch {
    /// Give the shell a new source when it shows another workspace or account, so the answer
    /// to an earlier search is dropped, and release the index of the workspace that it left.
    fn follow(&self, shell: &mut DesktopShellView) {
        let active = &shell.state().store.active_workspace().id;
        if self.shown.borrow().as_ref() == Some(active) {
            return;
        }
        let active = active.clone();
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        pool.release_block_search(self.window);
        self.shown.replace(Some(active.clone()));
        let (pool, window) = (self.pool.clone(), self.window);
        let source: BlockSearch = Rc::new(move |workspace, query| {
            let hits = (workspace == active)
                .then(|| pool.upgrade())
                .flatten()
                .and_then(|pool| pool.search_blocks(workspace, window, query));
            Box::pin(async move {
                match hits {
                    Some(hits) => hits.await.unwrap_or_else(|_| Ok(Vec::new())),
                    None => Ok(Vec::new()),
                }
            })
        });
        shell
            .state_mut()
            .quick_search
            .set_block_search_source(Some(source));
    }
}

/// Give the shell of window `window` its block search. Nothing is read before the first
/// search.
pub(crate) fn attach(
    pool: &Rc<WorkspaceSessionPool>,
    window: u64,
    shell: &mut DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) {
    let search = WindowSearch {
        pool: Rc::downgrade(pool),
        window,
        shown: RefCell::default(),
    };
    search.follow(shell);
    let entity = cx.entity();
    cx.observe(&entity, move |shell, _, _| search.follow(shell))
        .detach();
}
