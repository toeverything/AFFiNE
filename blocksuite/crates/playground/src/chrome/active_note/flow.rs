//! Active Note `BlockFlow` cache and window-offset mapping.

use blocksuite_editor::{
    block_flow::{FlowInput, FlowKind},
    edgeless::NOTE_CARD_PADDING,
};
use ui::Window;

use crate::PlaygroundView;

/// Inputs of the last Page-flow pass over the edited Note's blocks, so the pass runs again only
/// when one of them changes.
#[derive(Default)]
pub(crate) struct ActiveNoteFlowCache {
    key: Option<ActiveNoteFlowKey>,
    /// Number of passes run, for tests.
    pub(crate) passes: u64,
}

impl ActiveNoteFlowCache {
    /// Forget the last pass, after a Page pass replaced the shared flow's caches.
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
    }
}

#[derive(PartialEq)]
struct ActiveNoteFlowKey {
    editing_id: String,
    snapshot_rev: u64,
    database_rev: u64,
    env_rev: u64,
    images_rev: u64,
    inner_width_bits: u32,
    theme: crate::PlaygroundTheme,
    direction: ui::Direction,
}

impl PlaygroundView {
    /// Window position of this view's top-left corner: the Active Note camera transform maps
    /// into the window, and overlays and popovers place themselves relative to this view.
    pub(crate) fn view_window_offset(&self) -> (f32, f32) {
        let origin = self.canvas_origin();
        (
            f32::from(origin.x),
            f32::from(origin.y) - self.topbar_height(),
        )
    }

    /// Lay the edited Note's blocks out with the Page `BlockFlow` when the Note holds a
    /// database, so the database hit, anchor, and active-cell caches the `database_authoring`
    /// dispatchers read describe that Note. Runs again only when the Note, the document, the
    /// database view state, the width, the theme, or the direction changed.
    pub(crate) fn sync_active_note_flow(&mut self, editing_id: &str, window: &Window) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let has_database = self
            .edgeless
            .cached_block_layout(editing_id, true)
            .is_some_and(|l| l.blocks.iter().any(|b| b.body.kind == FlowKind::Database));
        let (Some(note_node), Some(info), true) = (
            snapshot.block(editing_id),
            self.edgeless
                .authoring
                .painted_items
                .iter()
                .find(|i| i.id == editing_id),
            has_database,
        ) else {
            self.active_note_flow.key = None;
            return;
        };
        let inner_width = (info.rect.w / info.scale - 2.0 * NOTE_CARD_PADDING).max(60.0);
        let key = ActiveNoteFlowKey {
            editing_id: editing_id.to_string(),
            snapshot_rev: self.page().map_or(0, |p| p.revision()),
            database_rev: self.flow.database_state.revision(),
            env_rev: self.env_rev,
            images_rev: self.images.rev(),
            inner_width_bits: inner_width.to_bits(),
            theme: self.theme,
            direction: window.layout_direction(),
        };
        if self.active_note_flow.key.as_ref() == Some(&key) {
            return;
        }
        let offset_at = self.utc_offset_resolver();
        let doc_dir: &dyn crate::directory::WorkspaceDocDirectory = self
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&self.default_doc_directory);
        let flow_input = FlowInput {
            typography: self.edgeless.note_typography(),
            snapshot: &snapshot,
            width: inner_width,
            theme: self.theme,
            page_titles: &self.page_titles,
            images: &self.images,
            pdf_previews: Some(&self.pdf_previews),
            doc_directory: Some(doc_dir),
            equation_draft: None,
            env_rev: self.env_rev,
            direction: key.direction,
            locale: self.locale,
            form_factor: self.form_factor,
            default_code_line_numbers: self.default_code_line_numbers,
            utc_offset_minutes: 0,
            utc_offset_at: Some(&offset_at),
        };
        if snapshot
            .root
            .as_ref()
            .and_then(Self::page_note_with_header)
            .is_some_and(|note| note.id == editing_id)
        {
            self.flow
                .layout_page_note(&note_node.children, &flow_input, window);
        } else {
            self.flow
                .layout_nodes(&note_node.children, &flow_input, window);
        }
        // The pass replaced the Page bodies and hit caches, so the Page lays out again.
        self.layout = None;
        self.images.discard_dirty_tracking();
        self.active_note_flow.key = Some(key);
        self.active_note_flow.passes += 1;
    }
}
