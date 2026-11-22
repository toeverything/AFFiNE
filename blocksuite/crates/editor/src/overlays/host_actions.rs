//! Actions that a host adds to the formatting toolbar and the Slash menu. The overlays only
//! show them and report a click as [`OverlayEffects::host_action`]; the host decides what an
//! action does.

use ui::prelude::*;

use super::{slash::surface_ref_key, *};

/// One action that a host adds to an editor surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    /// Show `label` beside the icon on toolbar buttons.
    pub show_label: bool,
    /// Tint the toolbar button icon and label with the theme brand color.
    pub accent: bool,
    /// Inline monochrome SVG document rendered instead of `icon` when present.
    pub icon_svg: Option<&'static str>,
}

impl HostAction {
    /// The key of the action in [`SlashCommand::Host`].
    pub fn key(&self) -> u64 {
        surface_ref_key(self.id)
    }

    /// Resolve the icon paint, preferring a non-empty inline SVG over the named token icon.
    pub(crate) fn icon_paint(&self) -> crate::theme::IconPaint {
        match self.icon_svg {
            Some(svg) if !svg.is_empty() => crate::theme::IconPaint::inline_svg(self.id, svg),
            _ => crate::theme::IconPaint::named(self.icon),
        }
    }

    /// Whether toolbar buttons for this action render a text label beside the icon.
    pub(crate) fn shows_label(&self) -> bool {
        self.show_label && !self.label.is_empty()
    }

    /// Compute the horizontal slot width for this action on a toolbar.
    ///
    /// Returns `icon_btn_w` unchanged when `show_label` is false or `label` is empty.
    pub(crate) fn toolbar_button_width(
        &self,
        icon_btn_w: f32,
        icon_size: f32,
        font_size: f32,
    ) -> f32 {
        if !self.shows_label() {
            return icon_btn_w;
        }
        const PAD_X: f32 = 6.0;
        const GAP: f32 = 4.0;
        let label_w = (self.label.chars().count() as f32 * font_size * 0.62).ceil();
        (2.0 * PAD_X + icon_size + GAP + label_w).max(icon_btn_w)
    }

    /// Render the toolbar button inner content (icon only, or icon + label) with accent tinting.
    pub(crate) fn render_toolbar_content(
        &self,
        icon_size: f32,
        font_size: f32,
        palette: &crate::theme::Palette,
    ) -> ui::AnyElement {
        let icon_color = if self.accent {
            palette.brand
        } else {
            palette.icon
        };
        let paint = self.icon_paint();
        let glyph = ui::canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                paint.paint(bounds, icon_color, window, cx);
            },
        )
        .flex_none()
        .w(ui::px(icon_size))
        .h(ui::px(icon_size));
        if !self.shows_label() {
            return glyph.into_any_element();
        }
        let label_color = if self.accent {
            palette.brand
        } else {
            palette.text_primary
        };
        ui::div()
            .min_w(ui::px(0.0))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .gap(ui::px(4.0))
            .px(ui::px(6.0))
            .child(glyph)
            .child(
                ui::div()
                    .min_w(ui::px(0.0))
                    .truncate()
                    .text_size(ui::px(font_size))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(label_color)
                    .whitespace_nowrap()
                    .child(self.label),
            )
            .into_any_element()
    }

    pub(super) fn matches(&self, needle: &str, fuzzy: impl Fn(&str, &str) -> bool) -> bool {
        fuzzy(self.label, needle) || self.keywords.iter().any(|word| fuzzy(word, needle))
    }
}

/// The editor surface that started a host action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostActionSurface {
    FormatToolbar,
    /// Leading buttons on the keyboard toolbar.
    KeyboardToolbar,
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
    /// Set host actions for the editor overlays.
    pub fn set_host_actions(
        &mut self,
        format_toolbar: Vec<HostAction>,
        slash_menu: Vec<HostAction>,
        code_block_toolbar: Vec<HostAction>,
        image_block_toolbar: Vec<HostAction>,
        keyboard_toolbar: Vec<HostAction>,
    ) {
        self.host_toolbar_actions = format_toolbar;
        self.host_slash_actions = slash_menu;
        self.host_code_toolbar_actions = code_block_toolbar;
        self.host_image_toolbar_actions = image_block_toolbar;
        self.host_keyboard_toolbar_actions = keyboard_toolbar;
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
        self.close_block_submenu();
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
            ..HostAction::default()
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

    #[test]
    fn keyboard_toolbar_host_action_runs_on_both_levels_and_closes_panel() {
        let mut overlays = Overlays::default();
        let action = HostAction {
            id: "contrib.inspect",
            ..HostAction::default()
        };
        overlays.host_keyboard_toolbar_actions = vec![action];
        let activate = |overlays: &mut Overlays| {
            overlays.handle(
                OverlayEvent::KeyboardToolbarHostAction(action.id),
                None,
                0.0,
            )
        };
        assert!(activate(&mut overlays).host_action.is_none());
        overlays.set_keyboard_toolbar_visible(true);
        for level in [KeyboardToolbarLevel::Main, KeyboardToolbarLevel::TextStyle] {
            if level == KeyboardToolbarLevel::TextStyle {
                overlays.open_keyboard_text_subtoolbar();
            }
            assert_eq!(overlays.keyboard_toolbar_level(), level);
            overlays.toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::More);
            assert_eq!(
                overlays.keyboard_toolbar_active_panel(),
                Some(KeyboardToolbarPanel::More)
            );
            let effects = activate(&mut overlays);
            assert!(effects.redraw);
            assert_eq!(
                effects.host_action,
                Some(HostActionRequest {
                    id: action.id,
                    surface: HostActionSurface::KeyboardToolbar,
                    block_id: None,
                })
            );
            assert_eq!(overlays.keyboard_toolbar_active_panel(), None);
            assert_eq!(overlays.keyboard_toolbar_level(), level);
        }
    }

    #[test]
    fn host_action_style_defaults_inline_svg_and_label_width() {
        let default_action = HostAction {
            id: "contrib.plain",
            label: "Plain",
            icon: "TextIcon",
            ..HostAction::default()
        };
        assert!(!default_action.show_label);
        assert!(!default_action.accent);
        assert!(default_action.icon_svg.is_none());
        assert!(!default_action.shows_label());
        assert_eq!(default_action.toolbar_button_width(24.0, 20.0, 12.0), 24.0);
        assert_eq!(
            default_action.icon_paint().svg_str(),
            crate::theme::IconPaint::named("TextIcon").svg_str()
        );

        let inline_svg = "<svg viewBox=\"0 0 16 16\"><circle cx=\"8\" cy=\"8\" r=\"6\"/></svg>";
        let styled = HostAction {
            id: "contrib.styled",
            label: "Inspect",
            icon: "TextIcon",
            show_label: true,
            accent: true,
            icon_svg: Some(inline_svg),
            ..HostAction::default()
        };
        assert!(styled.shows_label());
        assert!(styled.toolbar_button_width(24.0, 20.0, 12.0) > 24.0);
        assert_eq!(styled.icon_paint().svg_str(), inline_svg);

        // Empty inline SVG falls back to the named token icon; empty label keeps icon width.
        let empty_svg = HostAction {
            id: "contrib.fallback",
            label: "",
            icon: "TextIcon",
            show_label: true,
            icon_svg: Some(""),
            ..HostAction::default()
        };
        assert!(!empty_svg.shows_label());
        assert_eq!(empty_svg.toolbar_button_width(24.0, 16.0, 12.0), 24.0);
        assert_eq!(
            empty_svg.icon_paint().svg_str(),
            crate::theme::IconPaint::named("TextIcon").svg_str()
        );
    }
}
