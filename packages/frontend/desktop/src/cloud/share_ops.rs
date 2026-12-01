//! Cloud document publication (`DocPublicationPort`) orchestration with strict permission gates.

use affine_client::remote::{PublicDocAddress, PublicDocViewMode};
use ui::Context;

use crate::DesktopShellView;

impl DesktopShellView {
    pub fn load_doc_share_state(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        let Some((scope, workspace_id, _, _)) = self.active_cloud_workspace() else {
            return;
        };
        let next_workspace = Some((scope.clone(), workspace_id.clone()));
        let target_changed = self.collab.share.workspace != next_workspace
            || self.collab.share.doc_id.as_deref() != Some(doc_id);
        if self.collab.share.is_busy() || self.collab_runtime.publication.is_none() {
            if target_changed {
                self.collab.share.generation = self.collab.share.generation.wrapping_add(1);
                self.collab.share.workspace = next_workspace;
                self.collab.share.doc_id = Some(doc_id.to_owned());
                self.collab.share.state = None;
                self.collab.share.error = None;
                self.collab.share.copied_public = false;
                self.collab.pending_share_doc = Some(doc_id.to_owned());
                cx.notify();
            }
            return;
        }
        let Some(mut port) = self.collab_runtime.publication.take() else {
            return;
        };
        self.collab.pending_share_doc = None;
        self.collab.share.generation = self.collab.share.generation.wrapping_add(1);
        let generation = self.collab.share.generation;
        if target_changed {
            self.collab.share.state = None;
        }
        self.collab.share.workspace = next_workspace;
        self.collab.share.doc_id = Some(doc_id.to_owned());
        self.collab.share.busy = true;
        self.collab.share.error = None;
        self.collab.share.copied_public = false;
        let doc_id = doc_id.to_owned();
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port
                .get_doc_share_state(&scope, &workspace_id, &doc_id)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.publication = Some(port);
                this.collab.share.busy = false;
                if let Some(next_doc) = this.collab.pending_share_doc.take() {
                    this.load_doc_share_state(&next_doc, cx);
                    return;
                }
                if this.collab.share.generation != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(state) => {
                        this.collab.share.state = Some(state);
                        this.collab.share.error = None;
                    }
                    Err(error) => {
                        this.collab.share.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggle `Publish to web` for the currently inspected cloud document.
    /// Enforces `can_toggle` (`!busy && if public { can_unpublish } else { can_publish }`).
    /// Unauthorized calls perform zero RPC requests.
    pub fn toggle_doc_publication(&mut self, cx: &mut Context<Self>) -> bool {
        self.toggle_doc_publication_in_mode(None, cx)
    }

    pub(crate) fn toggle_doc_publication_in_mode(
        &mut self,
        mode: Option<PublicDocViewMode>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.collab.share.can_toggle() {
            return false;
        }
        let Some((scope, workspace_id)) = self.collab.share.workspace.clone() else {
            return false;
        };
        let Some(doc_id) = self.collab.share.doc_id.clone() else {
            return false;
        };
        let Some(current) = self.collab.share.state.clone() else {
            return false;
        };
        let Some(mut port) = self.collab_runtime.publication.take() else {
            return false;
        };
        let generation = self.collab.share.generation;
        self.collab.share.busy = true;
        self.collab.share.error = None;
        self.collab.share.copied_public = false;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = if current.public {
                port.revoke_public_doc(&scope, &workspace_id, &doc_id).await
            } else {
                port.publish_doc(&scope, &workspace_id, &doc_id, mode.unwrap_or(current.mode))
                    .await
            };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.publication = Some(port);
                this.collab.share.busy = false;
                if let Some(next_doc) = this.collab.pending_share_doc.take() {
                    this.load_doc_share_state(&next_doc, cx);
                    return;
                }
                if this.collab.share.generation != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(next) => {
                        this.collab.share.state = Some(next);
                        this.collab.share.error = None;
                    }
                    Err(error) => {
                        this.collab.share.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Change the published view mode (`Page` or `Edgeless`).
    /// Strictly gated by `can_publish` (never `can_unpublish`) and `!busy`.
    /// Unauthorized calls perform zero RPC requests.
    pub fn set_doc_publication_mode(
        &mut self,
        mode: PublicDocViewMode,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.collab.share.can_change_mode() {
            return false;
        }
        if self
            .collab
            .share
            .state
            .as_ref()
            .is_some_and(|s| s.mode == mode)
        {
            return false;
        }
        let Some((scope, workspace_id)) = self.collab.share.workspace.clone() else {
            return false;
        };
        let Some(doc_id) = self.collab.share.doc_id.clone() else {
            return false;
        };
        let Some(mut port) = self.collab_runtime.publication.take() else {
            return false;
        };
        let generation = self.collab.share.generation;
        self.collab.share.busy = true;
        self.collab.share.error = None;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port.publish_doc(&scope, &workspace_id, &doc_id, mode).await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.publication = Some(port);
                this.collab.share.busy = false;
                if let Some(next_doc) = this.collab.pending_share_doc.take() {
                    this.load_doc_share_state(&next_doc, cx);
                    return;
                }
                if this.collab.share.generation != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(next) => {
                        this.collab.share.state = Some(next);
                        this.collab.share.error = None;
                    }
                    Err(error) => {
                        this.collab.share.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    pub fn current_public_doc_address(&self) -> Option<PublicDocAddress> {
        let (scope, workspace_id) = self.collab.share.workspace.as_ref()?;
        let doc_id = self.collab.share.doc_id.as_ref()?;
        let state = self.collab.share.state.as_ref()?;
        if !state.public || state.doc_id != *doc_id {
            return None;
        }
        Some(PublicDocAddress {
            origin: scope.origin.clone(),
            workspace_id: workspace_id.clone(),
            doc_id: doc_id.clone(),
        })
    }
}
