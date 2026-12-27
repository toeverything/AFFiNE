//! Shell links that need no mounted workspace, the workspace that a link names, and the
//! selection helpers of the bridge.

use affine_client::remote::{InviteToken, PublicDocAddress};
use affine_store::CanonicalOrigin;
use ui::Context;

use super::{DeepLink, HostSyncBridge, WorkspaceKey};
use crate::{MobileShellView, state::MobileAppState};

impl MobileShellView {
    /// Whether the open sheet (or an input-capturing contributed overlay) has a text field, or
    /// the `Search` query can take input.
    pub fn has_text_field(&mut self) -> bool {
        self.state.active_text_field().is_some() || self.contributed_sheet_takes_text()
    }
}

impl HostSyncBridge {
    /// Whether a workspace link names a workspace that the host can select now.
    pub fn lists_workspace_link(&self, shell: &MobileShellView, link: &DeepLink) -> bool {
        let DeepLink::Workspace {
            origin,
            workspace_id,
            ..
        } = link
        else {
            return false;
        };
        linked_workspace(&shell.state, origin.as_ref(), workspace_id).is_some_and(|idx| {
            if shell.state.workspace_store[idx].summary.is_cloud {
                !shell.native_accounts_restoring()
            } else {
                !self.local_catalog_pending
            }
        })
    }
}

/// Open a link that needs no mounted workspace: a published document in the anonymous reader,
/// or an invitation. An invitation waits in its sheet until an account of its server signs in,
/// and then the shell previews it. A `/workspace/` link of a server reads the published page;
/// an `affine://workspace/` link opens nothing here.
pub fn open_reader_link(
    shell: &mut MobileShellView,
    link: DeepLink,
    cx: &mut Context<MobileShellView>,
) -> bool {
    let official = CanonicalOrigin::parse(shell.state.cloud.official_cloud_url()).ok();
    let (origin, workspace_id, doc_id) = match link {
        DeepLink::Workspace { origin: None, .. } => return false,
        DeepLink::Workspace {
            origin: Some(origin),
            workspace_id,
            doc_id,
            ..
        } => (origin, workspace_id, doc_id),
        // The reader shows the view that the publication of the page sets.
        DeepLink::Share {
            origin,
            workspace_id,
            doc_id,
            ..
        } => {
            let Some(origin) = origin.or(official) else {
                return false;
            };
            (origin, workspace_id, doc_id)
        }
        DeepLink::Invite { origin, token } => {
            let Some(origin) = origin.or(official) else {
                return false;
            };
            shell.open_invite(origin, InviteToken::new(token), cx);
            return true;
        }
    };
    shell.open_public_doc(
        PublicDocAddress {
            origin,
            workspace_id,
            doc_id,
        },
        cx,
    );
    true
}

/// The listed workspace that a link names: for an `affine://` link a local workspace or one of
/// the active account on the official server, for an `https` link one of the active account on
/// that server.
pub(super) fn linked_workspace(
    state: &MobileAppState,
    origin: Option<&CanonicalOrigin>,
    workspace_id: &str,
) -> Option<usize> {
    let active = state.cloud.active_account.as_ref();
    let official = CanonicalOrigin::parse(state.cloud.official_cloud_url()).ok();
    let server = origin.or(official.as_ref());
    state.workspace_store.iter().position(|ws| {
        let key = WorkspaceKey::of(ws);
        key.space_id == workspace_id
            && match (origin, key.account.as_ref()) {
                (None, None) => true,
                (_, Some(scope)) => Some(scope) == active && Some(&scope.origin) == server,
                (Some(_), None) => false,
            }
    })
}

/// Select the listed workspace `key` in the shell.
pub(super) fn select_key(shell: &mut MobileShellView, key: &WorkspaceKey) {
    if let Some(idx) = shell
        .state
        .workspace_store
        .iter()
        .position(|ws| &WorkspaceKey::of(ws) == key)
        && shell.state.active_workspace_idx != idx
    {
        shell.state.select_workspace(idx, shell.state.last_now_ms);
    }
}

/// Drop the cached pages of the workspace `key`: its store holds them.
pub(super) fn evict_pages(state: &mut MobileAppState, key: &WorkspaceKey) {
    let Some(ws) = state
        .workspace_store
        .iter_mut()
        .find(|ws| &WorkspaceKey::of(ws) == key)
    else {
        return;
    };
    let cached: Vec<String> = ws.doc_crdt_updates().keys().cloned().collect();
    for doc_id in cached {
        ws.remove_doc_crdt_update(&doc_id);
    }
}
