//! Actions that a host adds to the formatting toolbar and the Slash menu. The overlays only
//! show them and report a click as [`OverlayEffects::host_action`]; the host decides what an
//! action does.

use super::{slash::surface_ref_key, *};

/// One action that a host adds to an editor surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostAction {
    /// Unique among the actions of the host and unlike every built-in ID. The last segment of
    /// the snapshot ID of its toolbar button (`overlay.format_toolbar.<id>`) and Slash row
    /// (`overlay.slash_menu.item.<id>`).
    pub id: &'static str,
    pub label: &'static str,
    /// The Slash row subtitle.
    pub description: &'static str,
    /// The Slash group of the row. Host rows come before the built-in groups.
    pub group: &'static str,
    /// Name of the generated icon in `ui-tokens`.
    pub icon: &'static str,
    /// Lowercase Slash search words, besides the label.
    pub keywords: &'static [&'static str],
}

impl HostAction {
    /// The key of the action in [`SlashCommand::Host`].
    pub fn key(&self) -> u64 {
        surface_ref_key(self.id)
    }

    pub(super) fn matches(&self, needle: &str, fuzzy: impl Fn(&str, &str) -> bool) -> bool {
        fuzzy(self.label, needle) || self.keywords.iter().any(|word| fuzzy(word, needle))
    }
}

/// The editor surface that started a host action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostActionSurface {
    FormatToolbar,
    SlashMenu,
    /// `Space` in an empty paragraph.
    EmptyParagraph,
    /// Leading buttons on the Edgeless element selection toolbar.
    EdgelessSelection,
    /// Leading buttons on the desktop `affine:code` hover toolbar.
    CodeBlockToolbar,
    /// Leading buttons on the `affine:image` toolbar (`overlay.image_toolbar`).
    ImageBlockToolbar,
}

/// A host action that the user started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostActionRequest {
    pub id: &'static str,
    pub surface: HostActionSurface,
    /// The block targeted by a block-toolbar action, when known.
    pub block_id: Option<String>,
}

impl Overlays {
    /// Set host actions for the formatting toolbar, Slash menu, desktop `affine:code` hover
    /// toolbar, and `affine:image` toolbar.
    pub fn set_host_actions(
        &mut self,
        format_toolbar: Vec<HostAction>,
        slash_menu: Vec<HostAction>,
        code_block_toolbar: Vec<HostAction>,
        image_block_toolbar: Vec<HostAction>,
    ) {
        self.host_toolbar_actions = format_toolbar;
        self.host_slash_actions = slash_menu;
        self.host_code_toolbar_actions = code_block_toolbar;
        self.host_image_toolbar_actions = image_block_toolbar;
    }

    pub(super) fn host_toolbar_actions(&self) -> &[HostAction] {
        &self.host_toolbar_actions
    }

    pub(super) fn host_slash_actions(&self) -> &[HostAction] {
        &self.host_slash_actions
    }

    pub(super) fn host_code_toolbar_actions(&self) -> &[HostAction] {
        &self.host_code_toolbar_actions
    }

    pub(super) fn host_image_toolbar_actions(&self) -> &[HostAction] {
        &self.host_image_toolbar_actions
    }

    /// Report the toolbar action `index` and close the toolbar dropdowns.
    pub(super) fn run_toolbar_host_action(&mut self, index: usize, effects: &mut OverlayEffects) {
        let Some(action) = self.host_toolbar_actions.get(index).copied() else {
            return;
        };
        let Some(toolbar) = self.open_toolbar_mut() else {
            return;
        };
        toolbar.submenu = None;
        toolbar.submenu_rect = None;
        effects.host_action = Some(HostActionRequest {
            id: action.id,
            surface: HostActionSurface::FormatToolbar,
            block_id: None,
        });
        effects.redraw = true;
    }

    /// Report the code-block toolbar host action `index` for `block_id`.
    pub(super) fn run_code_toolbar_host_action(
        &mut self,
        block_id: String,
        index: usize,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some(action) = self.host_code_toolbar_actions.get(index).copied() else {
            return;
        };
        self.close_code_more_menu(now_ms);
        self.close_code_lang_picker(now_ms);
        effects.host_action = Some(HostActionRequest {
            id: action.id,
            surface: HostActionSurface::CodeBlockToolbar,
            block_id: Some(block_id),
        });
        effects.redraw = true;
    }

    /// Report the image-block toolbar host action `index` for `block_id`.
    pub(super) fn run_image_toolbar_host_action(
        &mut self,
        block_id: String,
        index: usize,
        effects: &mut OverlayEffects,
    ) {
        let Some(action) = self.host_image_toolbar_actions.get(index).copied() else {
            return;
        };
        self.block_submenu = None;
        self.image_submenu_rect = None;
        effects.host_action = Some(HostActionRequest {
            id: action.id,
            surface: HostActionSurface::ImageBlockToolbar,
            block_id: Some(block_id),
        });
        effects.redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_slash_rows_lead_the_menu_and_match_their_label_and_keywords() {
        let action = HostAction {
            id: "contrib.summon",
            label: "Summon",
            description: "Summon a panel.",
            group: "Host",
            icon: "TextIcon",
            keywords: &["conjure"],
        };
        let context = SlashContext {
            host_actions: vec![action],
            ..SlashContext::default()
        };
        // The query, then whether the host row shows and whether it leads the menu.
        let cases = [
            ("", true, true),
            ("summ", true, true),
            ("conjure", true, true),
            ("heading", false, false),
        ];
        for (query, shown, first) in cases {
            let entries = slash_entries_in_context(query, true, true, true, context.clone());
            let host = |entry: &SlashEntry| matches!(entry, SlashEntry::Host(_));
            assert_eq!(entries.iter().any(host), shown, "{query}");
            assert_eq!(entries.first().is_some_and(host), first, "{query}");
        }
        let entries = slash_entries_in_context("", true, true, true, context);
        assert_eq!(entries[0].command(), Some(SlashCommand::Host(action.key())));
        assert_eq!(
            (entries[0].id(), entries[0].group()),
            ("contrib.summon", "Host")
        );
    }
}
