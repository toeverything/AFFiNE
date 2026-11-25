//! Restricted shell navigation handle for mobile contributions.

use std::{cell::RefCell, rc::Rc};

use ui::{App, WeakEntity};

use super::LiveEditorState;
use crate::{MobileSheet, MobileShellView};

/// Restricted navigation handle targeting the mobile shell.
///
/// Operations safely no-op (returning `false`) while the shell is rendering, while a blocking
/// confirmation sheet is open, or when the target document does not exist in the active
/// workspace.
#[derive(Clone)]
pub struct ShellNavigation {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
}

impl ShellNavigation {
    pub(super) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
    ) -> Self {
        Self { shell, live }
    }

    fn ready(&self) -> Option<ui::Entity<MobileShellView>> {
        if self.live.borrow().rendering.get() {
            return None;
        }
        self.shell.upgrade()
    }

    /// Open `doc_id` in the active workspace, closing any open contributed bottom sheet.
    /// Returns `false` with no side effects while rendering, while a built-in confirmation sheet
    /// is open, or when `doc_id` is not in the active workspace.
    pub fn open_doc(&self, doc_id: &str, cx: &mut App) -> bool {
        if doc_id.is_empty() {
            return false;
        }
        let Some(entity) = self.ready() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            if matches!(
                shell.state.active_sheet,
                MobileSheet::ConfirmDeleteDoc
                    | MobileSheet::ConfirmTrashDoc
                    | MobileSheet::ConfirmSignOut
                    | MobileSheet::EnableCloud
            ) {
                return false;
            }
            if shell.state.doc_by_id(doc_id).is_none() {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            if shell.state.active_sheet == MobileSheet::Contributed {
                shell.state.close_sheet(now_ms);
            }
            shell.state.open_document(doc_id, now_ms);
            cx.notify();
            true
        })
    }
}
