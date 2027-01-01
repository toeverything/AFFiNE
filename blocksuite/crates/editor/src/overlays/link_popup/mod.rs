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

use std::{borrow::Cow, ops::Range};

use blocksuite_playground_doc::session::SelectionSnapshot;
use y_octo::{AHashMap, Any};

use crate::{
    block_flow::{FlowLayout, FlowRect, FlowTextLayout},
    i18n::{Key, Locale},
    rich_text::DecorationKind,
};

use super::embed_toolbar::choice_row;
use super::*;

/// Resolve the live world-space anchor rectangle for `target` from the current frame's `layout`.
///
/// When `anchor_utf16` is present for a wrapped link, selects the exact line-segment decoration
/// containing that UTF-16 offset so multi-line links follow reflow on window resize.
pub fn live_link_popup_anchor_world(
    layout: &FlowLayout,
    target: &LinkPopupTarget,
    anchor_utf16: Option<usize>,
) -> Option<FlowRect> {
    let block = layout.block(target.block_id())?;
    if let Some(text) = block.body.text.as_ref()
        && let FlowTextLayout::Rich(rich) = &text.layout
    {
        let to_world = |bounds: ui::Bounds<ui::Pixels>| {
            FlowRect::new(
                block.x + text.x + f32::from(bounds.origin.x),
                block.y + text.y + f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            )
        };
        match target {
            LinkPopupTarget::Link {
                start_utf16,
                end_utf16,
                url,
                ..
            } => {
                let mut first_match = None;
                let mut offset_match = None;
                let clamped_off = anchor_utf16.map(|off| {
                    let hi = end_utf16.saturating_sub(1).max(*start_utf16);
                    off.clamp(*start_utf16, hi)
                });
                for deco in rich.inline_decorations() {
                    let DecorationKind::Link(deco_url) = &deco.kind else {
                        continue;
                    };
                    if deco_url != url {
                        continue;
                    }
                    let deco_start = deco.source_utf16.start as usize;
                    let deco_end = deco.source_utf16.end as usize;
                    if deco_start >= *end_utf16 || *start_utf16 >= deco_end {
                        continue;
                    }
                    if first_match.is_none() {
                        first_match = Some(deco.bounds);
                    }
                    if let Some(off) = clamped_off
                        && deco_start <= off
                        && off < deco_end
                    {
                        offset_match = Some(deco.bounds);
                        break;
                    }
                }
                if let Some(bounds) = offset_match.or(first_match) {
                    return Some(to_world(bounds));
                }
            }
            LinkPopupTarget::Reference {
                utf16_offset,
                page_id,
                ..
            } => {
                let mut overlap_match = None;
                for deco in rich.inline_decorations() {
                    let DecorationKind::ReferenceChip(chip) = &deco.kind else {
                        continue;
                    };
                    if chip.page_id != *page_id {
                        continue;
                    }
                    let deco_start = deco.source_utf16.start as usize;
                    let deco_end = deco.source_utf16.end as usize;
                    if deco_start == *utf16_offset {
                        return Some(to_world(deco.bounds));
                    }
                    if overlap_match.is_none()
                        && deco_start <= *utf16_offset
                        && *utf16_offset < deco_end
                    {
                        overlap_match = Some(deco.bounds);
                    }
                }
                if let Some(bounds) = overlap_match {
                    return Some(to_world(bounds));
                }
            }
        }
    }
    let fallback_offset = match target {
        LinkPopupTarget::Link { start_utf16, .. } => anchor_utf16.unwrap_or(*start_utf16),
        LinkPopupTarget::Reference { utf16_offset, .. } => *utf16_offset,
    };
    caret_world_rect(layout, target.block_id(), fallback_offset)
}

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

    /// The UTF-16 range of the link or the reference in its block.
    pub fn utf16_range(&self) -> Range<usize> {
        match self {
            Self::Link {
                start_utf16,
                end_utf16,
                ..
            } => *start_utf16..*end_utf16,
            Self::Reference { utf16_offset, .. } => *utf16_offset..*utf16_offset + 1,
        }
    }

    pub fn move_to(&mut self, block: String, range: Range<usize>) {
        match self {
            Self::Link {
                block_id,
                start_utf16,
                end_utf16,
                ..
            } => (*block_id, *start_utf16, *end_utf16) = (block, range.start, range.end),
            Self::Reference {
                block_id,
                utf16_offset,
                ..
            } => (*block_id, *utf16_offset) = (block, range.start),
        }
    }

    pub(super) fn display_label_cow(&self, locale: Locale) -> Cow<'_, str> {
        match self {
            Self::Link { url, .. } => Cow::Owned(hostname_preview(url)),
            Self::Reference { title, .. } => {
                if title.is_empty() {
                    Cow::Borrowed(Key::EditorCommonUntitled.t(locale))
                } else {
                    Cow::Borrowed(title.as_str())
                }
            }
        }
    }

    pub fn display_label(&self, locale: Locale) -> String {
        self.display_label_cow(locale).into_owned()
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

/// An inline link or reference in the document. It stays the same one while the text around it
/// changes.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineAnchor {
    /// The first and the last character.
    pub characters: SelectionSnapshot,
    pub content: InlineContent,
}

/// What the characters of an [`InlineAnchor`] must still hold.
#[derive(Clone, Debug, PartialEq)]
pub enum InlineContent {
    Link { url: String },
    Reference(AHashMap<String, Any>),
}

/// Open state of the non-focus-stealing link / reference capsule.
///
/// Stores the target with its place in the last painted text and its document anchor. An
/// optional UTF-16 offset picks the line segment of a wrapped link.
/// Screen and world rectangles are derived live every frame from the current layout.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPopupState {
    pub target: LinkPopupTarget,
    /// The target in the document. An action without it changes no text.
    pub anchor: Option<InlineAnchor>,
    /// Optional UTF-16 offset within `target` picking the active line segment on wrapped links.
    pub anchor_utf16: Option<usize>,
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

    pub fn link_popup_mut(&mut self) -> Option<&mut LinkPopupState> {
        self.link_popup
            .as_mut()
            .filter(|popup| !popup.presence.closing)
    }

    /// Open or update the lightweight link / reference capsule without stealing focus.
    pub fn open_link_popup(
        &mut self,
        target: LinkPopupTarget,
        anchor: Option<InlineAnchor>,
        anchor_utf16: Option<usize>,
        from_hover: bool,
        now_ms: f64,
    ) {
        if let Some(existing) = self.link_popup.as_mut()
            && existing.target == target
            && !existing.presence.closing
        {
            existing.anchor = anchor;
            existing.anchor_utf16 = anchor_utf16;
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
            anchor,
            anchor_utf16,
            from_hover,
            presence,
            rect: None,
            submenu_rect: None,
        });
    }

    /// Dismiss the lightweight link / reference capsule immediately without fade-out.
    pub(super) fn dismiss_link_popup_immediately(&mut self) {
        if matches!(
            self.block_submenu,
            Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
        ) {
            self.block_submenu = None;
        }
        clear_link_open_menu(self);
        open_menu::clear_link_target_mode(self);
        self.link_popup = None;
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
        anchor_world: FlowRect,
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
            scene.world_to_screen(&anchor_world),
            (width, height),
            viewport,
            Placement::Above,
            scene.direction,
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
    ) -> Option<FlowRect> {
        let anchor_world =
            live_link_popup_anchor_world(scene.layout, &popup.target, popup.anchor_utf16)?;
        let show_open_split = matches!(popup.target, LinkPopupTarget::Reference { .. })
            && desktop_open_menu_active(overlays, scene);
        Some(
            Self::link_popup_layout(
                show_open_split,
                popup,
                anchor_world,
                scene,
                Self::link_popup_label_width(&popup.target.display_label_cow(scene.locale)),
            )
            .0,
        )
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
        let Some(anchor_world) =
            live_link_popup_anchor_world(scene.layout, &popup.target, popup.anchor_utf16)
        else {
            return false;
        };
        if !scene.anchor_visible(&anchor_world) {
            return false;
        }
        let Some(rect) = popup
            .rect
            .or_else(|| Self::compute_link_popup_rect(self, popup, scene))
        else {
            return false;
        };
        let anchor = scene.world_to_screen(&anchor_world);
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
        let Some(anchor_world) =
            live_link_popup_anchor_world(scene.layout, &popup.target, popup.anchor_utf16)
        else {
            return false;
        };
        if !scene.anchor_visible(&anchor_world) {
            return false;
        }
        let Some(rect) = popup
            .rect
            .or_else(|| Self::compute_link_popup_rect(self, popup, scene))
        else {
            return false;
        };
        let anchor = scene.world_to_screen(&anchor_world);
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
            let expected = target.display_label(Locale::En);
            let cow = target.display_label_cow(Locale::En);
            assert_eq!(cow.as_ref(), expected);
            assert_eq!(matches!(cow, Cow::Borrowed(_)), expect_borrowed);
        }
    }
}
