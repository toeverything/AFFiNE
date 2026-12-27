//! Embedded editor accessibility focus and activation helpers for `MobileShellView`.

use ui::{Context, Window};

use crate::{
    a11y::{DATABASE_PREFIX, DatabaseViewport, KEYBOARD_TOOLBAR_PREFIX, database_action},
    state::{DocMode, MobileSheet},
    views::{MobileShellView, page_immersive},
};

impl MobileShellView {
    pub(super) fn focus_editor_a11y_control(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc_id) = self.state.page_doc_id() else {
            return false;
        };
        let allowed = if node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            crate::a11y::keyboard_toolbar_a11y_enabled(&self.state, doc_id)
        } else {
            self.state.active_sheet == MobileSheet::None
                && self.state.page_view_mode(doc_id) == DocMode::Page
        };
        if !allowed
            || self
                .page_editor()
                .is_none_or(|editor| editor.read(cx).active_page_id() != Some(doc_id))
            || !self.published_a11y_tree.nodes.contains_key(node_id)
        {
            return false;
        }
        self.state.focused_a11y_id = Some(node_id.to_owned());
        cx.notify();
        true
    }

    /// Activate a painted editor control, or return `None` for a control owned by the host.
    pub fn activate_editor_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if node_id.starts_with(DATABASE_PREFIX) {
            return Some(
                self.activate_database_a11y_control(node_id, window, cx)
                    .unwrap_or(false),
            );
        }
        if node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            return Some(
                self.activate_keyboard_toolbar_a11y_control(node_id, window, cx)
                    .unwrap_or(false),
            );
        }
        None
    }

    fn activate_keyboard_toolbar_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let doc_id = self.state.page_doc_id()?;
        let node = self.published_a11y_tree.node(node_id)?;
        if !crate::a11y::keyboard_toolbar_a11y_enabled(&self.state, doc_id)
            || node.state.disabled
            || node.state.hidden
        {
            return Some(false);
        }
        let suffix = node_id.strip_prefix(KEYBOARD_TOOLBAR_PREFIX)?;
        let editor = self.page_editor()?.clone();
        if editor.read(cx).active_page_id() != Some(doc_id) {
            return Some(false);
        }
        let handled = editor.update(cx, |view, cx| {
            view.activate_keyboard_toolbar_a11y(suffix, window, cx)
        });
        if handled {
            cx.notify();
        }
        Some(handled)
    }

    fn activate_database_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        use playground::database::DatabaseHitKind;

        let doc_id = self.state.page_doc_id()?;
        let node = self.published_a11y_tree.node(node_id)?;
        if self.state.active_sheet != MobileSheet::None
            || self.state.page_view_mode(doc_id) != DocMode::Page
            || node.state.disabled
            || node.state.hidden
        {
            return Some(false);
        }
        let editor = self.page_editor()?.clone();
        let painted =
            page_immersive::painted_page(Some(&editor), doc_id, &self.a11y_bounds, window, cx)?;
        let (block_id, action) =
            database_action(node_id, painted.editor_id, painted.editor.page_generation())?;
        if matches!(
            action,
            DatabaseHitKind::AddRow | DatabaseHitKind::CalendarNewRow { .. }
        ) && self.state.page_readonly(doc_id)
        {
            return Some(false);
        }
        let (layout, origin) = painted.layout_and_origin()?;
        let block = layout.block(block_id)?;
        let data = painted.editor.database_accessibility(block_id)?;
        let viewport = DatabaseViewport::new(
            painted.editor,
            block,
            origin,
            painted.clip_rect(),
            window.scale_factor(),
        );
        if !viewport.action_visible(data, &action) {
            return Some(false);
        }
        Some(editor.update(cx, |view, cx| {
            view.activate_database_accessibility(block_id, &action, window, cx)
        }))
    }
}
