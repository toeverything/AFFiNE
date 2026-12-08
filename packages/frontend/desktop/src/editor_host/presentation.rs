//! Window stage for an Edgeless presentation.

use playground::{PlaygroundMode, PlaygroundView};
use ui::{Context, Entity, Window};

use super::DesktopEditorHost;
use crate::{
    split_view::{DocViewMode, PaneId},
    workbench::{DesktopAppState, DesktopShellView},
};

pub(super) struct Stage {
    pane: PaneId,
    tab: u64,
    editor: Entity<PlaygroundView>,
}

impl DesktopEditorHost {
    pub(crate) fn presentation_stage(
        &mut self,
        state: &DesktopAppState,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        window.set_image_antialiasing(state.editor_settings.image_antialiasing);
        let pane = state.split.active();
        let tab = pane.active_tab();
        let eligible = self.pane_editors.get(&pane.id).filter(|mounted| {
            mounted.workspace_id == state.store.active_workspace().id
                && tab.mode == DocViewMode::Edgeless
                && tab.route.doc_id() == Some(mounted.doc_id.as_str())
                && state.is_openable_doc(&mounted.doc_id)
        });
        let active = eligible.map(|mounted| &mounted.entity);
        if let Some(stage) = self.stage.take()
            && (stage.pane != pane.id || stage.tab != tab.id || active != Some(&stage.editor))
            && stage.editor.read(cx).is_presentation_fullscreen()
        {
            stage.editor.update(cx, |editor, cx| {
                if editor.mode() == PlaygroundMode::Edgeless {
                    editor.toggle_presentation(window, cx);
                }
                editor.set_presentation_fullscreen(false, cx);
            });
        }
        let editor = active?.clone();
        if !editor.read(cx).is_presentation_fullscreen() {
            return None;
        }
        self.stage = Some(Stage {
            pane: pane.id,
            tab: tab.id,
            editor: editor.clone(),
        });
        self.rendered_panes_this_frame.push(pane.id);
        let viewport = window.viewport_size();
        editor.update(cx, |editor, _| {
            editor.set_embedded_bounds(viewport.width.into(), viewport.height.into());
        });
        Some(editor)
    }
}
