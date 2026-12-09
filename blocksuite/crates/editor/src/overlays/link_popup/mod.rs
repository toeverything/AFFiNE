//! Non-focus-stealing lightweight toolbar for inline hyperlinks (`affine-link-popover`)
//! and `@reference` chips (`reference-popup`) built on the shared `ToolbarChrome`.
//!
//! Positioned above the inline (`Placement::Above`, offset `10px`) with 500 ms enter / 250 ms
//! leave hover delay and safe bridge.

mod open_menu;
mod open_target;
mod render;

pub(super) use open_menu::{
    OpenDocMenuConfig, clear_embed_open_menu_if_not, clear_link_open_menu,
    desktop_open_items_available, desktop_open_menu_active, embed_open_menu_flag, is_same_open_doc,
    link_open_menu_flag, render_open_doc_dropdown, render_open_doc_single_button,
    render_open_doc_split_button, viewport_split_probe,
};
pub(super) use open_target::OpenTarget;

use std::borrow::Cow;

use crate::block_flow::FlowRect;

use super::*;

/// Desktop hover delay before opening the inline link / `@reference` floating capsule (ms).
pub const LINK_HOVER_DELAY_MS: f64 = HOVER_ENTER_DELAY_MS;

/// Compact domain + path preview for an inline URL (`https://www.affine.pro/docs/` -> `affine.pro/docs`).
pub fn domain_preview(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let without_www = without_scheme
        .strip_prefix("www.")
        .unwrap_or(without_scheme);
    let clean = without_www.trim_end_matches('/');
    if clean.is_empty() {
        trimmed.to_string()
    } else {
        clean.to_string()
    }
}

/// Target inspected by the lightweight link / reference capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkPopupTarget {
    Link {
        block_id: String,
        start_utf16: usize,
        end_utf16: usize,
        url: String,
    },
    Reference {
        block_id: String,
        utf16_offset: usize,
        page_id: String,
        title: String,
        /// False when inside `affine:table` or `affine:database`.
        can_convert: bool,
        /// False when self-referencing, targeting a node, or inside `edgeless-text` / `embed-synced-doc`.
        can_embed: bool,
    },
}

impl LinkPopupTarget {
    pub fn block_id(&self) -> &str {
        match self {
            Self::Link { block_id, .. } | Self::Reference { block_id, .. } => block_id,
        }
    }

    pub(super) fn display_label_cow(&self) -> Cow<'_, str> {
        match self {
            Self::Link { url, .. } => Cow::Owned(hostname_preview(url)),
            Self::Reference { title, .. } => {
                if title.is_empty() {
                    Cow::Borrowed("Untitled")
                } else {
                    Cow::Borrowed(title.as_str())
                }
            }
        }
    }

    pub fn display_label(&self) -> String {
        self.display_label_cow().into_owned()
    }
}

/// Action triggered from the link / reference lightweight capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPopupAction {
    Open,
    ToggleOpenMenu,
    SwitchToViewMenu,
    OpenInNewTab,
    OpenInSplitView,
    OpenInCenterPeek,
    Edit,
    EditAlias,
    Copy,
    ConvertToCard,
    ConvertToEmbed,
    Unlink,
}

/// Open state of the non-focus-stealing link / reference capsule.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPopupState {
    pub target: LinkPopupTarget,
    pub anchor_world: FlowRect,
    /// True when opened by desktop hover (dismisses after 250 ms leave delay outside bridge).
    pub from_hover: bool,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
    pub submenu_rect: Option<FlowRect>,
}

impl Overlays {
    /// Active (non-closing) link / reference popup capsule.
    pub fn link_popup(&self) -> Option<&LinkPopupState> {
        self.link_popup
            .as_ref()
            .filter(|popup| !popup.presence.closing)
    }

    /// Open or update the lightweight link / reference capsule without stealing focus.
    pub fn open_link_popup(
        &mut self,
        target: LinkPopupTarget,
        anchor_world: FlowRect,
        from_hover: bool,
        now_ms: f64,
    ) {
        if let Some(existing) = self.link_popup.as_mut()
            && existing.target == target
            && !existing.presence.closing
        {
            existing.anchor_world = anchor_world;
            if !from_hover {
                existing.from_hover = false;
            }
            return;
        }
        let presence = match self.link_popup.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        if matches!(
            self.block_submenu,
            Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
        ) {
            self.block_submenu = None;
        }
        clear_link_open_menu(self);
        open_menu::clear_link_target_mode(self);
        self.link_popup = Some(LinkPopupState {
            target,
            anchor_world,
            from_hover,
            presence,
            rect: None,
            submenu_rect: None,
        });
    }

    /// Dismiss the lightweight link / reference capsule.
    pub fn close_link_popup(&mut self, now_ms: f64) -> bool {
        if matches!(
            self.block_submenu,
            Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
        ) {
            self.block_submenu = None;
        }
        clear_link_open_menu(self);
        open_menu::clear_link_target_mode(self);
        match self
            .link_popup
            .as_mut()
            .filter(|popup| !popup.presence.closing)
        {
            Some(popup) => {
                popup.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn link_popup_label_width(label_text: &str) -> f32 {
        (label_text.chars().count() as f32 * 6.8 + 16.0).clamp(60.0, 140.0)
    }

    pub(super) fn link_popup_layout(
        show_open_split: bool,
        popup: &LinkPopupState,
        scene: &OverlayScene<'_>,
        desired_label: f32,
    ) -> (FlowRect, f32, f32) {
        let viewport = scene.popover_viewport();
        let show_view = !scene.form_factor.is_touch_form_factor()
            && match &popup.target {
                LinkPopupTarget::Link { .. } => true,
                LinkPopupTarget::Reference { can_convert, .. } => *can_convert,
            };
        let open_menu_w = if show_open_split {
            OpenTarget::Doc.split_width()
        } else {
            0.0
        };
        let (actions, separators) = if scene.page_readonly {
            (
                TOOLBAR_CHROME_BTN + open_menu_w,
                1 + usize::from(show_open_split),
            )
        } else {
            (
                3.0 * TOOLBAR_CHROME_BTN + 4.0 + open_menu_w + if show_view { 92.0 } else { 0.0 },
                2 + usize::from(show_open_split) + usize::from(show_view),
            )
        };
        let fixed = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER)
            + actions
            + separators as f32 * (2.0 * TOOLBAR_CHROME_GAP + TOOLBAR_SEP_SLOT);
        let available = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let label = desired_label.min((available - fixed).max(TOOLBAR_CHROME_BTN));
        let width = (fixed + label).ceil().min(available);
        let height = TOOLBAR_CHROME_HEIGHT + 2.0 * TOOLBAR_CHROME_BORDER;
        let rect = place_popover(
            scene.world_to_screen(&popup.anchor_world),
            (width, height),
            viewport,
            Placement::Above,
            TOOLBAR_CHROME_OFFSET,
            POPOVER_EDGE_MARGIN,
        )
        .rect;
        (
            rect,
            label,
            fixed + label - 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER),
        )
    }

    pub(super) fn compute_link_popup_rect(
        overlays: &Overlays,
        popup: &LinkPopupState,
        scene: &OverlayScene<'_>,
    ) -> FlowRect {
        let show_open_split = matches!(popup.target, LinkPopupTarget::Reference { .. })
            && desktop_open_menu_active(overlays, scene);
        Self::link_popup_layout(
            show_open_split,
            popup,
            scene,
            Self::link_popup_label_width(&popup.target.display_label_cow()),
        )
        .0
    }

    /// True if `(x, y)` is inside the open link popup rect, its open submenu, or the safe
    /// hover bridge connecting it to its anchor rect.
    pub fn retain_or_reopen_link_popup_on_hover(
        &mut self,
        scene: &OverlayScene<'_>,
        x: f32,
        y: f32,
        now_ms: f64,
    ) -> bool {
        let Some(popup) = self.link_popup.as_ref() else {
            return false;
        };
        if popup.presence.gone(now_ms) {
            return false;
        }
        let rect = popup
            .rect
            .unwrap_or_else(|| Self::compute_link_popup_rect(self, popup, scene));
        let anchor = scene.world_to_screen(&popup.anchor_world);
        let in_sub = popup.submenu_rect.is_some_and(|r| r.contains(x, y));
        if !in_sub && !safe_bridge_contains(rect, anchor, x, y) {
            return false;
        }
        let Some(popup) = self.link_popup.as_mut() else {
            return false;
        };
        if popup.presence.closing {
            popup.presence = popup.presence.reopened(now_ms);
        }
        true
    }

    /// True if `(x, y)` is inside the open link popup rect or its safe hover bridge.
    pub fn link_popup_contains_hover(&self, scene: &OverlayScene<'_>, x: f32, y: f32) -> bool {
        let Some(popup) = self.link_popup() else {
            return false;
        };
        let rect = popup
            .rect
            .unwrap_or_else(|| Self::compute_link_popup_rect(self, popup, scene));
        let anchor = scene.world_to_screen(&popup.anchor_world);
        popup.submenu_rect.is_some_and(|r| r.contains(x, y))
            || safe_bridge_contains(rect, anchor, x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_label_cow_matches_display_label_and_borrows_reference() {
        let cases = [
            (
                LinkPopupTarget::Link {
                    block_id: "b1".into(),
                    start_utf16: 0,
                    end_utf16: 4,
                    url: "https://www.affine.pro/docs/".into(),
                },
                false,
            ),
            (
                LinkPopupTarget::Link {
                    block_id: "b2".into(),
                    start_utf16: 1,
                    end_utf16: 8,
                    url: "http://example.com".into(),
                },
                false,
            ),
            (
                LinkPopupTarget::Reference {
                    block_id: "b3".into(),
                    utf16_offset: 0,
                    page_id: "p1".into(),
                    title: "Design Spec".into(),
                    can_convert: true,
                    can_embed: true,
                },
                true,
            ),
            (
                LinkPopupTarget::Reference {
                    block_id: "b4".into(),
                    utf16_offset: 2,
                    page_id: "p2".into(),
                    title: String::new(),
                    can_convert: false,
                    can_embed: false,
                },
                true,
            ),
        ];

        for (target, expect_borrowed) in cases {
            let expected = target.display_label();
            let cow = target.display_label_cow();
            assert_eq!(cow.as_ref(), expected);
            assert_eq!(matches!(cow, Cow::Borrowed(_)), expect_borrowed);
        }
    }
}
