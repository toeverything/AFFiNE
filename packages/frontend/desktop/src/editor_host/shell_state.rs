use blocksuite_playground_doc::awareness::AwarenessPayload;
use playground::{PlaygroundTheme, PlaygroundView};

use crate::{doc_store::DesktopDocStore, split_view::PaneId};

use super::{DesktopEditorHost, MountedEditor};

type Presence = [(u64, AwarenessPayload)];

#[derive(Default)]
pub(super) struct EditorShellState {
    has_content: bool,
    presence: Option<Box<Presence>>,
}

impl EditorShellState {
    pub(super) fn sync(&mut self, view: &PlaygroundView) -> bool {
        let has_content = view
            .page_snapshot()
            .is_some_and(|page| !DesktopDocStore::is_snapshot_empty(page));
        let content_changed = self.has_content != has_content;
        self.has_content = has_content;

        let presence = view.embedded_presence();
        let presence_changed = match (self.presence.as_deref(), presence) {
            (Some(previous), Some(next)) => {
                previous.len() != next.len()
                    || previous
                        .iter()
                        .zip(next)
                        .any(|((id, peer), (next_id, next_peer))| {
                            id != next_id
                                || peer.user.name != next_peer.user.name
                                || peer.color != next_peer.color
                        })
            }
            (None, None) => false,
            _ => true,
        };
        if presence_changed {
            // The shell shows names and colors. The editor keeps the remote selections.
            self.presence = presence.map(|peers| {
                peers
                    .iter()
                    .map(|(id, peer)| (*id, AwarenessPayload::new(&peer.user.name, &peer.color)))
                    .collect()
            });
        }
        content_changed || presence_changed
    }
}

impl DesktopEditorHost {
    fn mounted_pane_for(&self, pane: PaneId, workspace: &str, doc: &str) -> Option<&MountedEditor> {
        self.pane_editors
            .get(&pane)
            .filter(|mounted| mounted.workspace_id == workspace && mounted.doc_id == doc)
    }

    pub(crate) fn pane_has_content(&self, pane: PaneId, workspace: &str, doc: &str) -> bool {
        self.mounted_pane_for(pane, workspace, doc)
            .is_some_and(|mounted| mounted.shell_state.has_content)
    }

    pub(crate) fn pane_presence(
        &self,
        pane: PaneId,
        workspace: &str,
        doc: &str,
        theme: PlaygroundTheme,
    ) -> (PlaygroundTheme, Option<&Presence>) {
        self.mounted_pane_for(pane, workspace, doc)
            .map_or((theme, None), |mounted| {
                (
                    mounted.host_input.theme,
                    mounted.shell_state.presence.as_deref(),
                )
            })
    }
}
