//! What an app root adds to the mobile shell: rows of the `DocActions` sheet. The four tabs of
//! the tab bar stay as they are. A public build adds none, so the shell is the same as without
//! this module.

use std::rc::Rc;

use affine_store::AccountScope;
use ui::{App, Context};
use ui_tokens::IconDef;

use crate::{
    MobileShellView,
    state::{DocAction, workspace_account_scope},
};

/// The start of every contributed ID, so that it never names a built-in element.
pub const CONTRIBUTED_ID_PREFIX: &str = "contrib.";

/// The document that a contributed action works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocScope {
    /// The signed-in account of a cloud workspace, or `None` for a local workspace.
    pub account: Option<AccountScope>,
    /// The server ID of a cloud workspace, or the ID of a local workspace.
    pub workspace_id: String,
    pub doc_id: String,
}

/// A row of the `DocActions` sheet of a page. It runs after the sheet closes.
#[derive(Clone)]
pub struct ContextAction {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`]. It is also the ID of the row in the accessibility
    /// tree.
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconDef,
    pub run: Rc<dyn Fn(&DocScope, &mut App)>,
}

/// The registration surface that [`ShellConfigure`] gets for the shell. It has no access to the
/// shell view.
pub struct WindowContributions<'a> {
    shell: &'a mut MobileShellView,
}

impl WindowContributions<'_> {
    /// Add a row to the `DocActions` sheet. An action with the same ID replaces it. An action
    /// whose ID does not start with [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_context_action(&mut self, action: ContextAction) {
        if !action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let row = DocAction::Contributed {
            id: action.id,
            label: action.label,
            icon: action.icon,
        };
        let shell = &mut *self.shell;
        shell.context_actions.retain(|known| known.id != action.id);
        shell.context_actions.push(action);
        let rows = &mut shell.state.context_actions;
        rows.retain(|known| known.a11y_id() != row.a11y_id());
        rows.push(row);
    }
}

/// Extra composition that an app root runs on the mobile shell after the host attaches its
/// platform services.
pub type ShellConfigure = fn(&mut WindowContributions<'_>);

impl MobileShellView {
    /// Run `configure` on this shell.
    pub fn configure(&mut self, configure: ShellConfigure) {
        configure(&mut WindowContributions { shell: self });
    }

    /// Close the sheet and run the contributed action `id` on the page `doc_id`.
    pub(crate) fn run_context_action(
        &mut self,
        id: &str,
        doc_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self.context_actions.iter().find(|action| action.id == id) else {
            return false;
        };
        let run = action.run.clone();
        let scope = DocScope {
            account: workspace_account_scope(self.state.active_workspace()),
            workspace_id: self.state.active_workspace_id().to_owned(),
            doc_id: doc_id.to_owned(),
        };
        let now = self.now_ms(cx);
        self.state.close_sheet(now);
        cx.defer(move |cx| run(&scope, cx));
        true
    }

    /// Accessibility activation of a contributed row of the `DocActions` sheet.
    pub(crate) fn perform_context_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.active_sheet != crate::MobileSheet::DocActions {
            return false;
        }
        let Some(doc_id) = self.state.page_doc_id().map(str::to_owned) else {
            return false;
        };
        let listed = self.state.doc_actions(&doc_id).iter().any(|action| {
            matches!(action, DocAction::Contributed { .. }) && action.a11y_id() == node_id
        });
        listed && self.run_context_action(node_id, &doc_id, cx)
    }
}
