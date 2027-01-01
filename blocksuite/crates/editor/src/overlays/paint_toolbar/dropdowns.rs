//! Dropdown submenus for desktop `FormatToolbar` (`Turn into`, `Align`, `Highlight`, `More`)
//! built on the shared `ToolbarChrome` panel and row primitives.

use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::{AnyElement, Context, Div, FontWeight, ScrollEvent, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

const DROPDOWN_GAP: f32 = 4.0;
const HIGHLIGHT_HEADING_HEIGHT: f32 = 22.0;

fn highlight_dropdown_raw_height() -> f32 {
    let total_rows = HighlightColor::ALL.len() * 2;
    2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + 2.0 * HIGHLIGHT_HEADING_HEIGHT
        + total_rows as f32 * MENU_ROW_HEIGHT
}

/// Place a dropdown on the taller side of `anchor` without vertically overlapping `anchor` when
/// either side can hold at least one menu row, returning the placed popover and max scroll.
fn place_dropdown(
    anchor: FlowRect,
    width: f32,
    raw_height: f32,
    viewport: FlowRect,
    direction: ui::Direction,
) -> (PlacedPopover, f32) {
    let edge = POPOVER_EDGE_MARGIN + DROPDOWN_GAP;
    let room_below = viewport.bottom() - anchor.bottom() - edge;
    let room_above = anchor.y - viewport.y - edge;
    let viewport_height = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
    let min_row_height =
        (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER) + MENU_ROW_HEIGHT).min(raw_height);
    let max_side = room_below.max(room_above).max(min_row_height);
    let height = raw_height.min(max_side).min(viewport_height).floor();
    let preferred = if room_above >= room_below {
        Placement::AboveStart
    } else {
        Placement::BelowStart
    };
    let placed = place_popover(
        anchor,
        (width, height),
        viewport,
        preferred,
        direction,
        DROPDOWN_GAP,
        POPOVER_EDGE_MARGIN,
    );
    let max_scroll = (raw_height - placed.rect.h).max(0.0).ceil();
    (placed, max_scroll)
}

struct ScrollableDropdownShell<'a> {
    id: &'static str,
    snap_id: ui::SnapshotId,
    placed: PlacedPopover,
    raw_height: f32,
    max_scroll: f32,
    progress: f32,
    interactive: bool,
    palette: &'a Palette,
}

fn finish_scrollable_dropdown<V: OverlayHost>(
    shell: ScrollableDropdownShell<'_>,
    scroll: &mut f32,
    make_scroll_event: impl Fn(f32) -> OverlayEvent + 'static,
    content: Div,
    cx: &mut Context<V>,
) -> (FlowRect, AnyElement) {
    *scroll = scroll.clamp(0.0, shell.max_scroll);
    let mut panel = toolbar_dropdown_panel(
        shell.id,
        shell.placed.rect,
        shell.progress,
        shell.interactive,
        shell.snap_id,
        ui::snap_id!("overlay.format_toolbar"),
        shell.palette,
    );
    if shell.interactive {
        if shell.max_scroll > 0.0 {
            let visible_h = shell.placed.rect.h;
            panel = panel.on_scroll(cx.listener(
                move |view: &mut V, event: &ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    view.dispatch_overlay(
                        make_scroll_event(crate::scroll::wheel_delta(event, visible_h).1),
                        window,
                        cx,
                    );
                },
            ));
        } else {
            panel = panel.on_scroll(|_, _, cx| cx.stop_propagation());
        }
    }
    let mut panel = panel.child(content.mt(px(-*scroll)));
    if let Some((thumb_top, thumb_h)) =
        dropdown_scroll_thumb(shell.placed.rect, shell.raw_height, *scroll)
    {
        panel = panel.child(
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_top))
                .w(px(3.0))
                .h(px(thumb_h))
                .rounded(px(1.5))
                .bg(shell.palette.text_secondary.opacity(0.35)),
        );
    }
    (shell.placed.rect, panel.into_any_element())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_turn_into_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    scene: &OverlayScene<'_>,
    current_id: Option<&'static str>,
    scroll: &mut f32,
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
    let raw_height = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + items.len() as f32 * MENU_ROW_HEIGHT)
        .round();
    let (placed, max_scroll) =
        place_dropdown(toolbar_rect, width, raw_height, viewport, scene.direction);
    let mut content = div().flex_none().flex().flex_col();
    for item in items {
        let selected = current_id == Some(item.id);
        let row = toolbar_menu_row(
            format!("fmt-turn-{}", item.id),
            ui::snap_id!("overlay.format_toolbar.turn_into.{}", item.id),
            ui::snap_id!("overlay.format_toolbar.turn_into_menu"),
            item.title.t(scene.locale),
            icon(item.icon, MENU_ICON_SIZE, palette.icon).into_any_element(),
            selected,
            MenuActionVariant::Normal,
            // `editor-menu-action[data-selected]` takes no pointer events.
            interactive && !selected,
            OverlayEvent::FormatTurnInto(item.command),
            palette,
            cx,
        );
        content = content.child(row);
    }
    Some(finish_scrollable_dropdown(
        ScrollableDropdownShell {
            id: "format-turn-into-menu",
            snap_id: ui::snap_id!("overlay.format_toolbar.turn_into_menu"),
            placed,
            raw_height,
            max_scroll,
            progress,
            interactive,
            palette,
        },
        scroll,
        OverlayEvent::FormatSubmenuScroll,
        content,
        cx,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_align_dropdown<V: OverlayHost>(
    toolbar_rect: FlowRect,
    viewport: FlowRect,
    direction: ui::Direction,
    locale: Locale,
    current_align: Option<BlockAlign>,
    scroll: &mut f32,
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
    let raw_height = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
        + items.len() as f32 * MENU_ROW_HEIGHT)
        .round();
    let (placed, max_scroll) = place_dropdown(toolbar_rect, width, raw_height, viewport, direction);
    let mut content = div().flex_none().flex().flex_col();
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
        content = content.child(row);
    }
    Some(finish_scrollable_dropdown(
        ScrollableDropdownShell {
            id: "format-align-menu",
            snap_id: ui::snap_id!("overlay.format_toolbar.align_menu"),
            placed,
            raw_height,
            max_scroll,
            progress,
            interactive,
            palette,
        },
        scroll,
        OverlayEvent::FormatSubmenuScroll,
        content,
        cx,
    ))
}

/// The `Highlight` dropdown below its `button`, scrolled by `scroll` when the viewport is too
/// short for all of its rows.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_highlight_dropdown<V: OverlayHost>(
    button: FlowRect,
    viewport: FlowRect,
    direction: ui::Direction,
    locale: Locale,
    marks: &MarkState,
    scroll: &mut f32,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> Option<(FlowRect, AnyElement)> {
    let heading_h = HIGHLIGHT_HEADING_HEIGHT;
    let width = 200.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0));
    let raw_h = highlight_dropdown_raw_height();
    let (placed, max_scroll) = place_dropdown(button, width, raw_h, viewport, direction);
    let mut content = div().flex_none().flex().flex_col();
    let border = chrome_border_color(palette);
    for (section_id, heading, is_bg) in [
        ("color", Key::EditorCommonColor, false),
        ("background", Key::EditorCommonBackground, true),
    ] {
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
    Some(finish_scrollable_dropdown(
        ScrollableDropdownShell {
            id: "format-highlight-menu",
            snap_id: ui::snap_id!("overlay.format_toolbar.highlight_menu"),
            placed,
            raw_height: raw_h,
            max_scroll,
            progress,
            interactive,
            palette,
        },
        scroll,
        OverlayEvent::HighlightMenuScroll,
        content,
        cx,
    ))
}

fn dropdown_scroll_thumb(rect: FlowRect, raw_h: f32, scroll: f32) -> Option<(f32, f32)> {
    let max_scroll = (raw_h - rect.h).max(0.0).ceil();
    if max_scroll <= 0.0 {
        return None;
    }
    let inset = MENU_PADDING + TOOLBAR_CHROME_BORDER;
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

#[allow(clippy::too_many_arguments)]
pub(super) fn render_more_dropdown<V: OverlayHost>(
    anchor: FlowRect,
    viewport: FlowRect,
    direction: ui::Direction,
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
    let raw_height =
        (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER) + row_count as f32 * MENU_ROW_HEIGHT + 9.0)
            .round();
    let (placed, max_scroll) = place_dropdown(anchor, width, raw_height, viewport, direction);
    let mut content = div().flex_none().flex().flex_col();
    for action in creation_actions.into_iter().flatten() {
        let glyph = if action == FormatAction::CreateTable {
            chrome_icon(ChromeIcon::DatabaseTable, MENU_ICON_SIZE, palette.icon)
        } else {
            icon("LinkedPageIcon", MENU_ICON_SIZE, palette.icon).into_any_element()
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
            icon(icon_name, MENU_ICON_SIZE, palette.icon).into_any_element(),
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
        toolbar_menu_icon(
            &ui_tokens::icons::DELETE,
            MenuActionVariant::Destructive,
            palette,
        ),
        false,
        MenuActionVariant::Destructive,
        interactive,
        OverlayEvent::FormatMore(FormatMoreAction::Delete),
        palette,
        cx,
    ));
    Some(finish_scrollable_dropdown(
        ScrollableDropdownShell {
            id: "format-more-menu",
            snap_id: ui::snap_id!("overlay.format_toolbar.more_menu"),
            placed,
            raw_height,
            max_scroll,
            progress,
            interactive,
            palette,
        },
        scroll,
        OverlayEvent::FormatMoreMenuScroll,
        content,
        cx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_scroll_thumb_renders_only_when_scrollable_and_stays_within_panel() {
        let rect = FlowRect::new(100.0, 200.0, 200.0, 320.0);
        assert_eq!(dropdown_scroll_thumb(rect, 300.0, 0.0), None);
        assert_eq!(dropdown_scroll_thumb(rect, 320.0, 0.0), None);

        let raw_h = 600.0;
        let max_scroll = raw_h - rect.h;
        let inset = MENU_PADDING + TOOLBAR_CHROME_BORDER;
        let (top_start, h_start) = dropdown_scroll_thumb(rect, raw_h, 0.0).expect("thumb at top");
        let (top_mid, h_mid) =
            dropdown_scroll_thumb(rect, raw_h, max_scroll * 0.5).expect("thumb at mid");
        let (top_end, h_end) =
            dropdown_scroll_thumb(rect, raw_h, max_scroll).expect("thumb at bottom");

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

    #[test]
    fn place_dropdown_keeps_turn_into_and_align_clear_of_toolbar_across_viewports() {
        let turn_into_raw_h = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
            + FORMAT_TURN_INTO_IDS.len() as f32 * MENU_ROW_HEIGHT)
            .round();
        let align_raw_h =
            (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER) + 3.0 * MENU_ROW_HEIGHT).round();

        let cases = [
            // (label, viewport, toolbar_rect, raw_h, expect_side, expect_scrollable)
            (
                "800x600 top toolbar turn_into",
                FlowRect::new(0.0, 48.0, 800.0, 552.0),
                FlowRect::new(80.0, 196.0, 44.0, 36.0),
                turn_into_raw_h,
                PopoverSide::Below,
                true,
            ),
            (
                "800x600 bottom toolbar turn_into",
                FlowRect::new(0.0, 48.0, 800.0, 552.0),
                FlowRect::new(80.0, 520.0, 44.0, 36.0),
                turn_into_raw_h,
                PopoverSide::Above,
                false,
            ),
            (
                "800x600 lower-mid toolbar turn_into flips above and scrolls",
                FlowRect::new(0.0, 48.0, 800.0, 552.0),
                FlowRect::new(80.0, 400.0, 44.0, 36.0),
                turn_into_raw_h,
                PopoverSide::Above,
                true,
            ),
            (
                "1280x800 regular viewport turn_into fits without scroll",
                FlowRect::new(0.0, 48.0, 1280.0, 752.0),
                FlowRect::new(120.0, 200.0, 44.0, 36.0),
                turn_into_raw_h,
                PopoverSide::Below,
                false,
            ),
            (
                "both sides fit, room_above > room_below picks above",
                FlowRect::new(0.0, 53.0, 1280.0, 1027.0),
                FlowRect::new(120.0, 560.0, 44.0, 24.0),
                turn_into_raw_h,
                PopoverSide::Above,
                false,
            ),
            (
                "both sides fit, room_below > room_above picks below",
                FlowRect::new(0.0, 53.0, 1280.0, 1027.0),
                FlowRect::new(120.0, 540.0, 44.0, 24.0),
                turn_into_raw_h,
                PopoverSide::Below,
                false,
            ),
            (
                "narrow 420x600 two-row toolbar clears entire bar with outer gap",
                FlowRect::new(0.0, 48.0, 420.0, 552.0),
                FlowRect::new(8.0, 180.0, 404.0, 72.0),
                turn_into_raw_h,
                PopoverSide::Below,
                true,
            ),
            (
                "ultra-short viewport align clears toolbar and scrolls (equal room prefers above)",
                FlowRect::new(0.0, 48.0, 800.0, 160.0),
                FlowRect::new(120.0, 110.0, 44.0, 36.0),
                align_raw_h,
                PopoverSide::Above,
                true,
            ),
        ];

        for (label, viewport, anchor, raw_h, expected_side, expect_scrollable) in cases {
            let (placed, max_scroll) = place_dropdown(
                anchor,
                TOOLBAR_MENU_MIN_W,
                raw_h,
                viewport,
                ui::Direction::Ltr,
            );
            assert_eq!(placed.side, expected_side, "{label}: side");
            assert_eq!(
                max_scroll > 0.0,
                expect_scrollable,
                "{label}: scrollable={expect_scrollable} (max_scroll={max_scroll})"
            );
            let vertically_disjoint =
                placed.rect.y >= anchor.bottom() || placed.rect.bottom() <= anchor.y;
            assert!(
                vertically_disjoint,
                "{label}: dropdown {:?} overlaps toolbar anchor {:?}",
                placed.rect, anchor
            );
            assert!(
                placed.rect.y >= viewport.y + POPOVER_EDGE_MARGIN - 1.0
                    && placed.rect.bottom() <= viewport.bottom() - POPOVER_EDGE_MARGIN + 1.0,
                "{label}: dropdown {:?} outside viewport {:?}",
                placed.rect,
                viewport
            );
        }
    }

    #[test]
    fn highlight_dropdown_omits_separator_height_and_matches_v0275_labels() {
        let expected_h = 2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
            + 2.0 * HIGHLIGHT_HEADING_HEIGHT
            + (HighlightColor::ALL.len() * 2) as f32 * MENU_ROW_HEIGHT;
        assert_eq!(highlight_dropdown_raw_height(), expected_h);

        let locale = Locale::En;
        assert_eq!(Key::EditorCommonDefaultColor.t(locale), "Default Color");
        assert_eq!(
            Key::EditorCommonDefaultBackground.t(locale),
            "Default Background"
        );
        assert_eq!(
            Key::EditorElementToolbarMoreCopyAsImage.t(locale),
            "Copy as Image"
        );
        assert_eq!(
            Key::EditorElementToolbarMoreCopyLinkToElement.t(locale),
            "Copy link to block"
        );
        assert_eq!(
            Key::EditorKeyboardToolbarInlineEq.t(locale),
            "Inline equation"
        );
    }
}
