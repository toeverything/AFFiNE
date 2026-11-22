//! Accessibility metadata and screen-space geometry for built-in `KeyboardToolbar` controls.
//!
//! Mirrors the exact strip and docked tool panel visibility rules of `render.rs` and `panels.rs`:
//! - Strip buttons publish only items fully inside the horizontal scroll viewport (`fully_visible`),
//!   plus the fixed leading `back` (on `TextStyle`) and fixed trailing `dismiss` buttons.
//! - Docked tool panels (`More`, `TurnInto`, `Highlight`) publish only tiles fully inside the
//!   vertical panel viewport (`fully_visible`).

use std::rc::Rc;

use blocksuite_playground_doc::read::PageSnapshot;

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
};

use super::{
    DocTargetTile, HighlightColor, KEYBOARD_TOOLBAR_BUTTON, KeyboardToolbarAction,
    KeyboardToolbarPanel, MarkState, Overlays, STRIP_GAP, STRIP_PADDING, TURN_INTO_PANEL_ITEMS,
    ToolbarItemSpec,
    config::{ToolPanelTile, more_tool_groups, panel_layout},
    document_group_frame_tiles,
};

/// One visible built-in button or docked tool panel tile of the mobile `KeyboardToolbar`.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyboardToolbarA11yItem {
    /// Stable suffix without prefix (`"more_panel"`, `"bold"`, `"dismiss"`, `"panel.basic.h1"`, ...).
    pub id: String,
    /// Localized accessible name.
    pub name: String,
    /// Action dispatched when activated.
    pub action: KeyboardToolbarAction,
    pub disabled: bool,
    pub selected: bool,
    /// Disclosure state for docked tool panel triggers (`More`, `Turn into`, `Highlight`).
    pub expanded: Option<bool>,
    /// Canvas-relative screen rectangle (`PlaygroundView` translates by `pane_origin()`).
    pub rect: FlowRect,
}

impl Overlays {
    /// Visible built-in strip buttons and docked tool panel tiles in reading order.
    pub fn keyboard_toolbar_a11y_items(
        &self,
        (width, height): (f32, f32),
        topbar: f32,
        bottom_inset: f32,
        locale: Locale,
        marks: &MarkState,
        snapshot: Option<&PageSnapshot>,
    ) -> Vec<KeyboardToolbarA11yItem> {
        let Some(layout) = self.keyboard_toolbar_layout(width, height, topbar, bottom_inset) else {
            return Vec::new();
        };
        let bar = layout.bar_rect;
        if bar.w <= 0.0 || bar.h <= 0.0 {
            return Vec::new();
        }
        let rtl = self.keyboard_toolbar.strip_rtl;
        let pad_x = STRIP_PADDING;
        let gap = STRIP_GAP;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let btn_y = bar.y + (bar.h - btn) * 0.5;
        let in_sub = self.keyboard_toolbar_shows_back();
        let mut out = Vec::new();

        if in_sub {
            let inline = 1.0 + pad_x;
            let x = bar.x + if rtl { bar.w - inline - btn } else { inline };
            out.push(KeyboardToolbarA11yItem {
                id: "back".to_string(),
                name: Key::EditorKeyboardToolbarBack.t(locale).to_string(),
                action: KeyboardToolbarAction::BackToMainToolbar,
                disabled: false,
                selected: false,
                expanded: None,
                rect: FlowRect::new(x, btn_y, btn, btn),
            });
        }

        let avail_w = self.keyboard_toolbar_strip_avail_w(bar.w);
        let max_scroll = self.keyboard_toolbar_max_strip_scroll(bar.w);
        let scroll_x = self.keyboard_toolbar.strip_scroll.clamp(0.0, max_scroll);
        let fixed_left =
            (usize::from(in_sub) + self.keyboard_toolbar_host_actions().len()) as f32 * (btn + gap);
        let strip_inline_start = 1.0 + pad_x + fixed_left;

        for (idx, item) in self.keyboard_toolbar_strip_items().enumerate() {
            let item_x = (idx as f32 * (btn + gap) - scroll_x).round();
            if !(item_x >= -0.5 && item_x + btn <= avail_w + 0.5) {
                continue;
            }
            let inline = strip_inline_start + item_x;
            let x = bar.x + if rtl { bar.w - inline - btn } else { inline };
            let action = item.action();
            let selected = self.is_item_active(item, marks);
            out.push(KeyboardToolbarA11yItem {
                id: item.id().to_string(),
                name: item.name().text(locale).to_string(),
                action,
                disabled: self.is_keyboard_toolbar_action_disabled(action),
                selected,
                expanded: matches!(item, ToolbarItemSpec::ToolPanel { .. }).then_some(selected),
                rect: FlowRect::new(x, btn_y, btn, btn),
            });
        }

        let dismiss_inline = 1.0 + pad_x;
        let dismiss_x = bar.x
            + if rtl {
                dismiss_inline
            } else {
                bar.w - dismiss_inline - btn
            };
        out.push(KeyboardToolbarA11yItem {
            id: "dismiss".to_string(),
            name: Key::EditorKeyboardToolbarDismiss.t(locale).to_string(),
            action: KeyboardToolbarAction::Dismiss,
            disabled: false,
            selected: false,
            expanded: None,
            rect: FlowRect::new(dismiss_x, btn_y, btn, btn),
        });

        if !self.keyboard_toolbar.marks_disabled
            && let (Some(panel), Some(panel_rect)) =
                (self.keyboard_toolbar.active_panel, layout.panel_rect)
        {
            self.collect_tool_panel_a11y(panel, panel_rect, locale, snapshot, &mut out);
        }

        out
    }

    fn collect_tool_panel_a11y(
        &self,
        panel: KeyboardToolbarPanel,
        rect: FlowRect,
        locale: Locale,
        snapshot: Option<&PageSnapshot>,
        out: &mut Vec<KeyboardToolbarA11yItem>,
    ) {
        let (inner_w, list_h) =
            panel_layout::list_size(rect.w, rect.h, self.keyboard_toolbar.safe_bottom);
        let tile_w = panel_layout::tile_width(inner_w);
        let origin_x = rect.x + 1.0 + panel_layout::PAD_LEFT;
        let origin_y = rect.y + 1.0 + panel_layout::PAD_TOP;
        let scroll = self.keyboard_toolbar.panel_scroll.max(0.0);
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        let mut cursor_y = 0.0;

        let mut push_group =
            |group_id: &'static str, tiles: &mut dyn Iterator<Item = ToolPanelTile<'_>>| {
                if cursor_y > 0.0 {
                    cursor_y += panel_layout::GROUP_GAP;
                }
                let rows_top =
                    cursor_y - scroll + panel_layout::HEADER_HEIGHT + panel_layout::HEADER_GAP;
                let mut count = 0;
                for (index, tile) in tiles.enumerate() {
                    count = index + 1;
                    let (x, y) = panel_layout::item_offset(index, tile_w);
                    let top = rows_top + y;
                    if top < 0.0 || top + panel_layout::ITEM_HEIGHT > list_h {
                        continue;
                    }
                    out.push(KeyboardToolbarA11yItem {
                        id: format!("panel.{group_id}.{}", tile.id),
                        name: tile.name.to_string(),
                        action: tile.action,
                        disabled: self.is_keyboard_toolbar_action_disabled(tile.action),
                        selected: false,
                        expanded: None,
                        rect: FlowRect::new(
                            origin_x + x,
                            origin_y + top,
                            tile_w,
                            panel_layout::ITEM_HEIGHT,
                        ),
                    });
                }
                cursor_y += panel_layout::group_height(count);
            };

        match panel {
            KeyboardToolbarPanel::More => {
                let targets = self.cached_or_computed_doc_targets(snapshot, locale);
                for (group, mut tiles) in more_tool_groups(
                    &targets,
                    can_pick_images,
                    self.keyboard_toolbar.capabilities.can_pick_attachments,
                    self.database_readonly,
                    locale,
                ) {
                    push_group(group.id, &mut tiles);
                }
            }
            KeyboardToolbarPanel::TurnInto => {
                let mut tiles = TURN_INTO_PANEL_ITEMS
                    .iter()
                    .filter(|i| i.is_visible_for(can_pick_images))
                    .map(|item| ToolPanelTile::of(item, locale));
                push_group("turn_into", &mut tiles);
            }
            KeyboardToolbarPanel::Highlight => {
                let groups: [(_, fn(HighlightColor) -> KeyboardToolbarAction); 2] = [
                    ("color", KeyboardToolbarAction::SetTextColor),
                    ("background", KeyboardToolbarAction::SetBgColor),
                ];
                for (group_id, action) in groups {
                    let icon = if group_id == "color" {
                        "TextColorIcon"
                    } else {
                        "TextBackgroundDuotoneIcon"
                    };
                    let mut tiles = HighlightColor::ALL.into_iter().map(|color| ToolPanelTile {
                        id: color.id(),
                        name: color.label().t(locale).into(),
                        icon,
                        action: action(color),
                    });
                    push_group(group_id, &mut tiles);
                }
            }
        }
    }

    fn cached_or_computed_doc_targets(
        &self,
        snapshot: Option<&PageSnapshot>,
        locale: Locale,
    ) -> Rc<[DocTargetTile]> {
        let Some(snapshot) = snapshot else {
            return Rc::from([]);
        };
        let snapshot_rev = self.keyboard_toolbar.capabilities.snapshot_rev;
        if let Some(cache) = &self.keyboard_toolbar.doc_targets
            && cache.snapshot_rev == snapshot_rev
            && cache.doc_id == snapshot.doc_id
            && cache.locale == locale
        {
            return cache.tiles.clone();
        }
        document_group_frame_tiles(snapshot, locale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlays::KeyboardToolbarCapabilities;

    fn visible_overlays() -> Overlays {
        let mut overlays = Overlays::default();
        overlays.set_keyboard_toolbar_visible(true);
        overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
            can_undo: true,
            can_redo: false,
            can_indent: true,
            can_dedent: false,
            can_pick_images: true,
            can_pick_attachments: true,
            has_body_selection: true,
            has_non_collapsed_selection: false,
            title_focused: false,
            snapshot_rev: 1,
        });
        overlays
    }

    #[test]
    fn strip_a11y_items_reflect_horizontal_scroll_disabled_selected_and_rtl() {
        let mut overlays = visible_overlays();
        let marks = MarkState::default();

        // At scroll = 0 on 390px width, 7 strip buttons fit fully (avail_w = 325, stride = 46),
        // so `bullet` (idx 6, x = 276..320) is visible while `numbered` (idx 7, x = 322..366) is
        // clipped and excluded, and `dismiss` stays fixed.
        let items = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            290.0,
            Locale::En,
            &marks,
            None,
        );
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "more_panel",
                "text_style",
                "image",
                "undo",
                "redo",
                "indent",
                "bullet",
                "dismiss",
            ]
        );
        assert!(!items.iter().find(|i| i.id == "undo").unwrap().disabled);
        assert!(items.iter().find(|i| i.id == "redo").unwrap().disabled);
        assert_eq!(
            items
                .iter()
                .find(|i| i.id == "more_panel")
                .unwrap()
                .expanded,
            Some(false)
        );
        // `more_panel` sits at x=5, `dismiss` at x=341 (390 - 5 - 44).
        assert_eq!(items[0].rect.x, 5.0);
        assert_eq!(items.last().unwrap().rect.x, 341.0);

        // Scroll horizontally to reveal trailing items and hide leading ones.
        overlays.keyboard_toolbar.strip_scroll = 322.0;
        let scrolled = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            290.0,
            Locale::En,
            &marks,
            None,
        );
        let scrolled_ids: Vec<&str> = scrolled.iter().map(|i| i.id.as_str()).collect();
        assert!(!scrolled_ids.contains(&"more_panel"));
        assert!(scrolled_ids.contains(&"delete"));
        assert_eq!(scrolled_ids.last(), Some(&"dismiss"));

        // RTL mirrors `more_panel` to the right edge and `dismiss` to the left edge.
        overlays.keyboard_toolbar.strip_scroll = 0.0;
        overlays.keyboard_toolbar.strip_rtl = true;
        let rtl = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            290.0,
            Locale::Ar,
            &marks,
            None,
        );
        assert_eq!(rtl[0].id, "more_panel");
        assert_eq!(rtl[0].rect.x, 341.0);
        assert_eq!(rtl.last().unwrap().id, "dismiss");
        assert_eq!(rtl.last().unwrap().rect.x, 5.0);
    }

    #[test]
    fn text_subtoolbar_and_docked_panels_publish_expected_states_and_tiles() {
        let mut overlays = visible_overlays();
        overlays.open_keyboard_text_subtoolbar();
        let marks = MarkState {
            bold: true,
            italic: false,
            code: true,
            ..Default::default()
        };
        let sub = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            290.0,
            Locale::En,
            &marks,
            None,
        );
        assert_eq!(sub[0].id, "back");
        assert!(sub.iter().find(|i| i.id == "bold").unwrap().selected);
        assert!(!sub.iter().find(|i| i.id == "italic").unwrap().selected);
        assert!(sub.iter().find(|i| i.id == "inline_code").unwrap().selected);

        // Opening Highlight panel marks `highlight` selected + expanded and publishes swatches.
        overlays.toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::Highlight);
        let with_panel = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            0.0,
            Locale::En,
            &marks,
            None,
        );
        // Scroll to the end of Aa strip to verify `highlight` state.
        overlays.keyboard_toolbar.strip_scroll = 999.0;
        let scrolled_sub = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            0.0,
            Locale::En,
            &marks,
            None,
        );
        let hl = scrolled_sub.iter().find(|i| i.id == "highlight").unwrap();
        assert!(hl.selected);
        assert_eq!(hl.expanded, Some(true));
        assert!(with_panel.iter().any(|i| i.id == "panel.color.default"));
        assert!(with_panel.iter().any(|i| i.id == "panel.color.red"));
    }

    #[test]
    fn empty_body_selection_disables_body_selection_actions_in_a11y_and_panels() {
        let mut overlays = visible_overlays();
        overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
            can_undo: true,
            can_redo: false,
            can_indent: true,
            can_dedent: false,
            can_pick_images: true,
            can_pick_attachments: true,
            has_body_selection: false,
            has_non_collapsed_selection: false,
            title_focused: false,
            snapshot_rev: 1,
        });
        overlays.toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::More);
        let marks = MarkState::default();
        let items = overlays.keyboard_toolbar_a11y_items(
            (390.0, 844.0),
            52.0,
            0.0,
            Locale::En,
            &marks,
            None,
        );
        // Strip actions that require a body selection must publish as disabled so the a11y tree
        // and activation gate never diverge.
        assert!(items.iter().find(|i| i.id == "bullet").unwrap().disabled);
        assert!(items.iter().find(|i| i.id == "image").unwrap().disabled);
        assert!(
            items
                .iter()
                .find(|i| i.id == "panel.basic.h1")
                .unwrap()
                .disabled
        );
        assert!(
            items
                .iter()
                .find(|i| i.id == "more_panel")
                .unwrap()
                .disabled
        );
        // Non-body actions remain enabled.
        assert!(!items.iter().find(|i| i.id == "undo").unwrap().disabled);
        assert!(!items.iter().find(|i| i.id == "dismiss").unwrap().disabled);
    }

    #[test]
    fn a11y_visible_controls_match_strip_and_panel_render_rules() {
        let mut overlays = visible_overlays();
        let marks = MarkState::default();
        let window = (390.0, 844.0);
        let cases: [(&str, Option<KeyboardToolbarPanel>, bool, f32); 5] = [
            ("main scroll=0", None, false, 0.0),
            ("main scrolled", None, false, 322.0),
            ("Aa sub-toolbar", None, true, 0.0),
            (
                "More docked panel",
                Some(KeyboardToolbarPanel::More),
                false,
                0.0,
            ),
            (
                "TurnInto docked panel",
                Some(KeyboardToolbarPanel::TurnInto),
                true,
                0.0,
            ),
        ];
        for (label, panel, in_sub, scroll_x) in cases {
            overlays.close_keyboard_toolbar_panel();
            overlays.keyboard_toolbar.level = if in_sub {
                crate::overlays::KeyboardToolbarLevel::TextStyle
            } else {
                crate::overlays::KeyboardToolbarLevel::Main
            };
            overlays.keyboard_toolbar.strip_scroll = scroll_x;
            if let Some(p) = panel {
                overlays.toggle_keyboard_toolbar_panel(p);
            }
            let bottom = if panel.is_some() { 0.0 } else { 290.0 };
            let layout = overlays
                .keyboard_toolbar_layout(window.0, window.1, 52.0, bottom)
                .expect("layout");
            let items = overlays.keyboard_toolbar_a11y_items(
                window,
                52.0,
                bottom,
                Locale::En,
                &marks,
                None,
            );

            // Compute expected visible strip IDs using the exact `render.rs` viewport math.
            let avail_w = overlays.keyboard_toolbar_strip_avail_w(layout.bar_rect.w);
            let max_scroll = overlays.keyboard_toolbar_max_strip_scroll(layout.bar_rect.w);
            let clamped = scroll_x.clamp(0.0, max_scroll);
            let mut expected_strip = Vec::new();
            if in_sub {
                expected_strip.push("back");
            }
            for (idx, item) in overlays.keyboard_toolbar_strip_items().enumerate() {
                let x = (idx as f32 * (KEYBOARD_TOOLBAR_BUTTON + STRIP_GAP) - clamped).round();
                if x >= -0.5 && x + KEYBOARD_TOOLBAR_BUTTON <= avail_w + 0.5 {
                    expected_strip.push(item.id());
                }
            }
            expected_strip.push("dismiss");

            let actual_strip: Vec<&str> = items
                .iter()
                .filter(|i| !i.id.starts_with("panel."))
                .map(|i| i.id.as_str())
                .collect();
            assert_eq!(actual_strip, expected_strip, "{label}: strip parity");

            // Every strip item must sit inside `bar_rect` and every panel tile inside `panel_rect`.
            for item in &items {
                assert!(
                    item.rect.w > 0.0 && item.rect.h > 0.0,
                    "{label}: {}",
                    item.id
                );
                if item.id.starts_with("panel.") {
                    let pr = layout.panel_rect.expect("panel rect");
                    assert!(
                        item.rect.x >= pr.x && item.rect.x + item.rect.w <= pr.x + pr.w + 0.5,
                        "{label}: panel tile x out of bounds: {:?}",
                        item
                    );
                    assert!(
                        item.rect.y >= pr.y && item.rect.y + item.rect.h <= pr.y + pr.h + 0.5,
                        "{label}: panel tile y out of bounds: {:?}",
                        item
                    );
                } else {
                    let br = layout.bar_rect;
                    assert!(
                        item.rect.x >= br.x && item.rect.x + item.rect.w <= br.x + br.w + 0.5,
                        "{label}: strip btn x out of bounds: {:?}",
                        item
                    );
                    assert!(
                        item.rect.y >= br.y && item.rect.y + item.rect.h <= br.y + br.h + 0.5,
                        "{label}: strip btn y out of bounds: {:?}",
                        item
                    );
                }
            }
        }
    }
}
