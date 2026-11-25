use affine_client::{
    Scope, auth::AccountAccess, doc_sync::SyncWake, space_sync::AwarenessWorkspace,
};
use playground::PlaygroundView;
use ui::Context;

use crate::state::MobileAppState;

#[derive(Default)]
pub(crate) struct PageAwareness {
    pub(crate) workspace: Option<(Scope, AwarenessWorkspace, SyncWake)>,
    pub(crate) doc_id: Option<String>,
}

impl PageAwareness {
    pub(crate) fn sync(
        &mut self,
        state: &MobileAppState,
        doc_id: &str,
        view: &mut PlaygroundView,
        cx: &mut Context<PlaygroundView>,
    ) {
        let scope = &state.active_workspace().scope;
        let Some((_, workspace, wake)) = self.workspace.as_ref().filter(|(bound, workspace, _)| {
            bound == scope
                && state.cloud.effective_access(workspace.account()) == AccountAccess::Active
                && !state
                    .cloud
                    .is_workspace_sealed(workspace.account(), &scope.workspace_id)
        }) else {
            view.clear_embedded_awareness(cx);
            self.doc_id = None;
            return;
        };
        let name = state
            .cloud
            .accounts
            .get(workspace.account())
            .map_or("", |info| info.display_name.as_str());
        if self.doc_id.as_deref() == Some(doc_id) {
            view.set_embedded_awareness_name(name, cx);
            return;
        }
        view.clear_embedded_awareness(cx);
        self.doc_id = None;
        if let Ok(editor) = workspace.attach(doc_id, wake.clone()) {
            let (client_id, publish, receive) = editor.into_io();
            view.set_embedded_awareness(doc_id, name, client_id, publish, receive, cx);
            self.doc_id = Some(doc_id.to_owned());
        }
    }
}
