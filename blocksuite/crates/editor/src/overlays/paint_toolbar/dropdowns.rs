//! Dropdown submenus for desktop `FormatToolbar` (`Turn into`, `Align`, `Highlight`, `More`)
//! built on the shared `ToolbarChrome` panel and row primitives.

use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::{AnyElement, Context, FontWeight, ScrollEvent, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

pub(super) fn render_turn_into_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    scene: &OverlayScene<'_>,
    current_id: Option<&'static str>,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let viewport = scene.popover_viewport();
    let items: Vec<_> = FORMAT_TURN_INTO_IDS
        .into_iter()
        .filter(|id| !scene.selection_inside_callout || *id != "callout")
        .map(slash_item_const)
        .collect();
    let width = TOOLBAR_MENU_MIN_W.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0));
    let height = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + items.len() as f32 * TOOLBAR_MENU_ROW_H)
        .min((viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(TOOLBAR_MENU_ROW_H + 16.0))
        .round();
    let placed = place_popover(
        toolbar_rect,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let mut panel = toolbar_dropdown_panel(
        "format-turn-into-menu",
        placed.rect,
        progress,
        interactive,
        ui::snap_id!("overlay.format_toolbar.turn_into_menu"),
        ui::snap_id!("overlay.format_toolbar"),
        palette,
    );
    for item in items {
        let selected = current_id == Some(item.id);
        let row = toolbar_menu_row(
            format!("fmt-turn-{}", item.id),
            ui::snap_id!("overlay.format_toolbar.turn_into.{}", item.id),
            ui::snap_id!("overlay.format_toolbar.turn_into_menu"),
            item.title.t(scene.locale),
            icon(item.icon, TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
            selected,
            MenuActionVariant::Normal,
            // `editor-menu-action[data-selected]` takes no pointer events.
            interactive && !selected,
            OverlayEvent::FormatTurnInto(item.command),
            palette,
            cx,
        );
        panel = panel.child(row);
    }
    Some((placed.rect, panel.into_any_element()))
}

pub(super) fn render_align_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    viewport: FlowRect,
    locale: Locale,
    current_align: Option<BlockAlign>,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let items = [
        ("align_left", BlockAlign::Left, FormatAction::AlignLeft),
        (
            "align_center",
            BlockAlign::Center,
            FormatAction::AlignCenter,
        ),
        ("align_right", BlockAlign::Right, FormatAction::AlignRight),
    ];
    let width = TOOLBAR_MENU_MIN_W.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0));
    let height = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + items.len() as f32 * TOOLBAR_MENU_ROW_H)
        .round();
    let placed = place_popover(
        toolbar_rect,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let mut panel = toolbar_dropdown_panel(
        "format-align-menu",
        placed.rect,
        progress,
        interactive,
        ui::snap_id!("overlay.format_toolbar.align_menu"),
        ui::snap_id!("overlay.format_toolbar"),
        palette,
    );
    for (id, align, action) in items {
        let selected = current_align == Some(align);
        let row = toolbar_menu_row(
            format!("fmt-{id}"),
            ui::snap_id!("overlay.format_toolbar.{id}"),
            ui::snap_id!("overlay.format_toolbar.align_menu"),
            action.label(locale),
            text_align_icon(align, palette.icon).into_any_element(),
            selected,
            MenuActionVariant::Normal,
            interactive,
            OverlayEvent::Format(action),
            palette,
            cx,
        );
        panel = panel.child(row);
    }
    Some((placed.rect, panel.into_any_element()))
}

/// The `Highlight` dropdown below its `button`, scrolled by `scroll` when the viewport is too
/// short for all of its rows.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_highlight_dropdown<V: OverlayHost>(
    button: FlowRect,
    viewport: FlowRect,
    locale: Locale,
    marks: &MarkState,
    scroll: &mut f32,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let heading_h = 22.0_f32;
    let width = 200.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0));
    let total_rows = HighlightColor::ALL.len() * 2;
    let raw_h = 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + 2.0 * heading_h
        + total_rows as f32 * TOOLBAR_MENU_ROW_H
        + 9.0;
    // The taller side of the button bounds the menu, so it never covers the toolbar.
    let room_below = viewport.bottom() - POPOVER_EDGE_MARGIN - button.bottom() - 4.0;
    let room_above = button.y - 4.0 - viewport.y - POPOVER_EDGE_MARGIN;
    let max_h = room_below.max(room_above).max(3.0 * TOOLBAR_MENU_ROW_H);
    let height = raw_h.min(max_h).floor();
    let placed = place_popover(
        button,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let max_scroll = (raw_h - placed.rect.h).max(0.0).ceil();
    *scroll = scroll.clamp(0.0, max_scroll);
    let mut panel = toolbar_dropdown_panel(
        "format-highlight-menu",
        placed.rect,
        progress,
        interactive,
        ui::snap_id!("overlay.format_toolbar.highlight_menu"),
        ui::snap_id!("overlay.format_toolbar"),
        palette,
    );
    if interactive && max_scroll > 0.0 {
        let visible_h = placed.rect.h;
        panel = panel.on_scroll(emit(cx, move |event: &ScrollEvent| {
            OverlayEvent::HighlightMenuScroll(crate::scroll::wheel_delta(event, visible_h).1)
        }));
    }
    let thumb = highlight_scroll_thumb(placed.rect, raw_h, *scroll);
    let mut content = div().flex_none().flex().flex_col().mt(px(-*scroll));
    let border = chrome_border_color(palette);
    for (section_idx, (section_id, heading, is_bg)) in [
        ("color", Key::EditorCommonColor, false),
        ("background", Key::EditorCommonBackground, true),
    ]
    .into_iter()
    .enumerate()
    {
        if section_idx > 0 {
            content = content.child(menu_horizontal_separator(palette));
        }
        content = content.child(
            div()
                .flex_none()
                .h(px(heading_h))
                .px(px(8.0))
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child(heading.t(locale)),
        );
        for color in HighlightColor::ALL {
            let selected = if is_bg {
                marks.background.as_deref() == color.bg_css_var()
            } else {
                marks.color.as_deref() == color.fg_css_var()
            };
            let fg = if is_bg {
                palette.text_primary
            } else {
                color
                    .fg_css_var()
                    .and_then(|v| palette.theme.css_color(v))
                    .unwrap_or(palette.text_primary)
            };
            let bg = if is_bg {
                color.bg_css_var().and_then(|v| palette.theme.css_color(v))
            } else {
                None
            };
            let label = match (color, is_bg) {
                (HighlightColor::Default, false) => Key::EditorCommonDefaultColor.t(locale),
                (HighlightColor::Default, true) => Key::EditorCommonDefaultBackground.t(locale),
                _ => color.label().t(locale),
            };
            let ev = if is_bg {
                OverlayEvent::FormatBgColor(color)
            } else {
                OverlayEvent::FormatTextColor(color)
            };
            let row = toolbar_menu_row(
                format!("fmt-hl-{section_id}-{}", color.id()),
                ui::snap_id!(
                    "overlay.format_toolbar.highlight.{section_id}.{}",
                    color.id()
                ),
                ui::snap_id!("overlay.format_toolbar.highlight_menu"),
                label,
                duotone_text_badge(fg, bg, border),
                selected,
                MenuActionVariant::Normal,
                interactive,
                ev,
                palette,
                cx,
            );
            content = content.child(row);
        }
    }
    let mut panel = panel.child(content);
    if let Some((thumb_top, thumb_h)) = thumb {
        panel = panel.child(
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_top))
                .w(px(3.0))
                .h(px(thumb_h))
                .rounded(px(1.5))
                .bg(palette.text_secondary.opacity(0.35)),
        );
    }
    Some((placed.rect, panel.into_any_element()))
}

fn highlight_scroll_thumb(rect: FlowRect, raw_h: f32, scroll: f32) -> Option<(f32, f32)> {
    let max_scroll = (raw_h - rect.h).max(0.0).ceil();
    if max_scroll <= 0.0 {
        return None;
    }
    let inset = TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER;
    let track_h = (rect.h - 2.0 * inset).max(16.0);
    let content_h = (raw_h - 2.0 * inset).max(track_h);
    let thumb_h = (track_h * track_h / content_h)
        .max(24.0)
        .min(track_h)
        .round();
    let ratio = (scroll / max_scroll).clamp(0.0, 1.0);
    let thumb_top = (inset + (track_h - thumb_h) * ratio).round();
    Some((thumb_top, thumb_h))
}

pub(super) const FORMAT_MORE_MENU_WIDTH: f32 = 192.0;

pub(super) fn render_more_dropdown<V: OverlayHost>(
    anchor: FlowRect,
    viewport: FlowRect,
    locale: Locale,
    can_copy_block_link: bool,
    compact_selection: Option<&SelectionFormat>,
    scroll: &mut f32,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let width = FORMAT_MORE_MENU_WIDTH.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0));
    let creation_actions = [
        compact_selection
            .filter(|selection| selection.can_create_table)
            .map(|_| FormatAction::CreateTable),
        compact_selection.map(|_| FormatAction::CreateLinkedDoc),
    ];
    let row_count =
        4 + usize::from(can_copy_block_link) + creation_actions.iter().flatten().count();
    let raw_height = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + row_count as f32 * TOOLBAR_MENU_ROW_H
        + 9.0)
        .round();
    let height = if compact_selection.is_some() {
        let edge = POPOVER_EDGE_MARGIN + 4.0;
        let above = anchor.y - viewport.y - edge;
        let below = viewport.bottom() - anchor.bottom() - edge;
        let viewport_height = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        raw_height
            .min(above.max(below).max(2.0 * TOOLBAR_MENU_ROW_H))
            .min(viewport_height)
            .floor()
    } else {
        raw_height
    };
    let placed = place_popover(
        anchor,
        (width, height),
        viewport,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    let mut panel = toolbar_dropdown_panel(
        "format-more-menu",
        placed.rect,
        progress,
        interactive,
        ui::snap_id!("overlay.format_toolbar.more_menu"),
        ui::snap_id!("overlay.format_toolbar"),
        palette,
    );
    let max_scroll = (raw_height - placed.rect.h).max(0.0);
    *scroll = scroll.clamp(0.0, max_scroll);
    if interactive && max_scroll > 0.0 {
        let visible_height = placed.rect.h;
        panel = panel.on_scroll(emit(cx, move |event: &ScrollEvent| {
            OverlayEvent::FormatMoreMenuScroll(crate::scroll::wheel_delta(event, visible_height).1)
        }));
    }
    let mut content = div().flex_none().flex().flex_col().mt(px(-*scroll));
    for action in creation_actions.into_iter().flatten() {
        let glyph = if action == FormatAction::CreateTable {
            chrome_icon(ChromeIcon::DatabaseTable, TOOLBAR_MENU_ICON, palette.icon)
        } else {
            icon("LinkedPageIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element()
        };
        content = content.child(toolbar_menu_row(
            format!("fmt-more-{}", action.id()),
            ui::snap_id!("overlay.format_toolbar.more.{}", action.id()),
            ui::snap_id!("overlay.format_toolbar.more_menu"),
            action.label(locale),
            glyph,
            false,
            MenuActionVariant::Normal,
            interactive,
            OverlayEvent::Format(action),
            palette,
            cx,
        ));
    }
    for (id, label, icon_name, action) in [
        (
            "copy",
            Key::EditorCommonCopy,
            "CopyIcon",
            FormatMoreAction::Copy,
        ),
        (
            "copy_markdown",
            Key::EditorCommonCopyAsMarkdown,
            ui_tokens::icons::EXPORT_TO_MARKDOWN.name,
            FormatMoreAction::CopyMarkdown,
        ),
        (
            "copy_link",
            Key::EditorCommonCopyLinkToBlock,
            "LinkIcon",
            FormatMoreAction::CopyLink,
        ),
        (
            "duplicate",
            Key::EditorCommonDuplicate,
            "DuplicateIcon",
            FormatMoreAction::Duplicate,
        ),
    ] {
        if action == FormatMoreAction::CopyLink && !can_copy_block_link {
            continue;
        }
        content = content.child(toolbar_menu_row(
            format!("fmt-more-{id}"),
            ui::snap_id!("overlay.format_toolbar.more.{id}"),
            ui::snap_id!("overlay.format_toolbar.more_menu"),
            label.t(locale),
            icon(icon_name, TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
            false,
            MenuActionVariant::Normal,
            interactive,
            OverlayEvent::FormatMore(action),
            palette,
            cx,
        ));
    }
    content = content.child(menu_horizontal_separator(palette));
    content = content.child(toolbar_menu_row(
        "fmt-more-delete",
        ui::snap_id!("overlay.format_toolbar.more.delete"),
        ui::snap_id!("overlay.format_toolbar.more_menu"),
        Key::EditorCommonDelete.t(locale),
        icon("DeleteIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
        false,
        MenuActionVariant::Destructive,
        interactive,
        OverlayEvent::FormatMore(FormatMoreAction::Delete),
        palette,
        cx,
    ));
    Some((placed.rect, panel.child(content).into_any_element()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_scroll_thumb_renders_only_when_scrollable_and_stays_within_panel() {
        let rect = FlowRect::new(100.0, 200.0, 200.0, 320.0);
        assert_eq!(highlight_scroll_thumb(rect, 300.0, 0.0), None);
        assert_eq!(highlight_scroll_thumb(rect, 320.0, 0.0), None);

        let raw_h = 600.0;
        let max_scroll = raw_h - rect.h;
        let inset = TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER;
        let (top_start, h_start) = highlight_scroll_thumb(rect, raw_h, 0.0).expect("thumb at top");
        let (top_mid, h_mid) =
            highlight_scroll_thumb(rect, raw_h, max_scroll * 0.5).expect("thumb at mid");
        let (top_end, h_end) =
            highlight_scroll_thumb(rect, raw_h, max_scroll).expect("thumb at bottom");

        assert_eq!(h_start, h_mid);
        assert_eq!(h_mid, h_end);
        assert!(h_start >= 24.0);
        assert!(top_start >= inset);
        assert!(top_mid > top_start && top_end > top_mid);
        assert!(
            top_end + h_end <= rect.h - inset + 1.0,
            "thumb bottom {} exceeds panel inner bottom {}",
            top_end + h_end,
            rect.h - inset
        );
    }
}
