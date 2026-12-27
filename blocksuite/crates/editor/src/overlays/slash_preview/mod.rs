//! Desktop Slash menu item tooltip (`overlay.slash_menu.preview`), after `0.27.5`
//! `slash-menu-popover.ts` `affine-tooltip` with `slashItemToolTipStyle`.
//!
//! The tooltip opens beside the active row after the row is hovered or selected for 800 ms,
//! only for the items that have a BlockSuite tooltip. It shows the item's 170 px wide figure
//! (68, 89, or 106 px tall, drawn from the `0.27.5` `tooltips*.ts` SVG figures) above a caption. `tip-position="right"` centers it on the row, 6 px past the row's end edge (the
//! menu sets `.offset=${22}`, but the tooltip reads `offsetY`, so its 6 px default applies),
//! and `flip` moves it to the start side when the end side has no room.

use ui::{AnyElement, canvas, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{POPOVER_EDGE_MARGIN, SlashEntry, place};

mod figure;
mod figures_media;
mod figures_text;
mod svg_path;

use figure::{FIGURE_W, Figure, paint_figure};
use figures_media as media;
use figures_text as texts;

/// Delay in milliseconds before the Slash item tooltip appears.
pub const SLASH_PREVIEW_DELAY_MS: f64 = 800.0;

/// `.affine-tooltip { padding: 4px 4px 2px 4px; gap: 3px }`.
const PAD_TOP: f32 = 4.0;
const PAD_SIDE: f32 = 4.0;
const PAD_BOTTOM: f32 = 2.0;
const GAP: f32 = 3.0;
/// `.tooltip-caption`: `--affine-font-xs` with `--affine-line-height` (`calc(1em + 12px)`).
const CAPTION_LINE: f32 = 24.0;
/// The `affine-tooltip` `offsetY` default along the placement axis.
const OFFSET: f32 = 6.0;
/// `flip({ padding: AUTO_FLIP_PADDING })`.
const FLIP_PADDING: f32 = 12.0;
/// `.tooltip-caption` color: `--textColor-textSecondaryColor` fallback `#8e8d91`.
const CAPTION_COLOR: u32 = 0x8e8d91;

pub(super) const TOOLTIP_W: f32 = FIGURE_W + 2.0 * PAD_SIDE;

/// The tooltip box height around a figure of `figure_height`.
const fn tooltip_height(figure_height: f32) -> f32 {
    PAD_TOP + figure_height + GAP + CAPTION_LINE + PAD_BOTTOM
}

/// The tooltip caption in `locale` and the figure of `entry`, or `None` for items that have no
/// BlockSuite tooltip (toggle list, alignment, calendar view, and the `Other Headings` submenu).
fn tooltip(entry: &SlashEntry, locale: Locale) -> Option<(&'static str, &'static Figure)> {
    let item = match entry {
        SlashEntry::Item(item) => item,
        SlashEntry::Submenu { .. } | SlashEntry::Host(_) => return None,
        SlashEntry::SurfaceRef(_) => {
            return Some((Key::EditorSlashPreviewEdgeless.t(locale), &media::EDGELESS));
        }
    };
    let (caption, figure): (Key, &'static Figure) = match item.id {
        "pdf" => return Some(("PDF", &media::PDF)),
        "embed_figma" => return Some(("Figma", &media::FIGMA)),
        "embed_loom" => return Some(("loom", &media::LOOM)),
        "text" => (Key::EditorSlashPreviewText, &texts::TEXT),
        "h1" => (Key::EditorSlashPreviewHeading1, &texts::HEADING_1),
        "h2" => (Key::EditorSlashPreviewHeading2, &texts::HEADING_2),
        "h3" => (Key::EditorSlashPreviewHeading3, &texts::HEADING_3),
        "h4" => (Key::EditorSlashPreviewHeading4, &texts::HEADING_4),
        "h5" => (Key::EditorSlashPreviewHeading5, &texts::HEADING_5),
        "h6" => (Key::EditorSlashPreviewHeading6, &texts::HEADING_6),
        "code" => (Key::EditorSlashPreviewCodeBlock, &texts::CODE_BLOCK),
        "quote" => (Key::EditorSlashPreviewQuote, &texts::QUOTE),
        "divider" => (Key::EditorSlashPreviewDivider, &texts::DIVIDER),
        "inline_equation" => (
            Key::EditorSlashPreviewInlineEquation,
            &texts::INLINE_EQUATION,
        ),
        "callout" => (Key::EditorSlashPreviewCallout, &texts::CALLOUT),
        "bulleted" => (Key::EditorSlashPreviewBulletedList, &texts::BULLETED_LIST),
        "numbered" => (Key::EditorSlashPreviewNumberedList, &texts::NUMBERED_LIST),
        "todo" => (Key::EditorSlashPreviewToDoList, &texts::TODO),
        "style_bold" => (Key::EditorSlashPreviewBoldText, &texts::BOLD_TEXT),
        "style_italic" => (Key::EditorCommonItalic, &texts::ITALIC_TEXT),
        "style_underline" => (Key::EditorCommonUnderline, &texts::UNDERLINE_TEXT),
        "style_strike" => (Key::EditorCommonStrikethrough, &texts::STRIKETHROUGH),
        "new_doc" => (Key::EditorSlashPreviewNewDoc, &texts::NEW_DOC),
        "linked_doc" => (Key::EditorSlashPreviewLinkDoc, &texts::LINK_DOC),
        "table" => (Key::EditorSlashPreviewTable, &media::TABLE),
        "image" => (Key::EditorSlashPreviewPhoto, &media::PHOTO),
        "link" => (Key::EditorCommonLink, &texts::LINK),
        "attachment" => (Key::EditorSlashPreviewAttachment, &media::ATTACHMENT),
        "embed_iframe" => (Key::EditorSlashPreviewEmbed, &media::EMBED_IFRAME),
        "embed_youtube" => (Key::EditorSlashPreviewYoutubeVideo, &media::YOUTUBE_VIDEO),
        "embed_github" => (Key::EditorSlashPreviewGithubRepo, &media::GITHUB_REPO),
        "equation" => (Key::EditorSlashPreviewEquation, &texts::EQUATION),
        "edgeless_frame" => (Key::EditorSlashPreviewFrame, &media::FRAME),
        "edgeless_mindmap" => (Key::EditorSlashPreviewEdgeless, &media::MIND_MAP),
        "date_today" => (Key::EditorCommonToday, &texts::TODAY),
        "date_tomorrow" => (Key::EditorCommonTomorrow, &texts::TOMORROW),
        "date_yesterday" => (Key::EditorCommonYesterday, &texts::YESTERDAY),
        "date_now" => (Key::EditorSlashPreviewNow, &texts::NOW),
        "database" => (Key::EditorSlashPreviewTableView, &media::TABLE_VIEW),
        "database_kanban" => (Key::EditorSlashPreviewKanbanView, &media::KANBAN_VIEW),
        "action_move_up" => (Key::EditorSlashPreviewMoveUp, &texts::MOVE_UP),
        "action_move_down" => (Key::EditorSlashPreviewMoveDown, &texts::MOVE_DOWN),
        "action_copy" | "action_duplicate" => {
            (Key::EditorSlashPreviewCopyOrDuplicate, &texts::COPY)
        }
        "action_delete" => (Key::EditorCommonDelete, &texts::DELETE),
        _ => return None,
    };
    Some((caption.t(locale), figure))
}

/// Place the tooltip of `entry` beside its screen-space `row`: centered on the row, `OFFSET`
/// past its end edge, or past its start edge when the end side lacks `FLIP_PADDING` of room.
///
/// Returns `None` when `entry` has no tooltip or neither side has room.
pub(super) fn render_slash_preview_card(
    entry: &SlashEntry,
    row: FlowRect,
    viewport: FlowRect,
    locale: Locale,
    palette: &Palette,
    progress: f32,
) -> Option<(AnyElement, FlowRect)> {
    let (caption, figure) = tooltip(entry, locale)?;
    let height = tooltip_height(figure.height);
    let end_x = row.right() + OFFSET;
    let start_x = row.x - OFFSET - TOOLTIP_W;
    let x = if end_x + TOOLTIP_W <= viewport.right() - FLIP_PADDING {
        end_x
    } else if start_x >= viewport.x + FLIP_PADDING {
        start_x
    } else {
        return None;
    }
    .round();
    let y = (row.y + (row.h - height) / 2.0)
        .min(viewport.bottom() - POPOVER_EDGE_MARGIN - height)
        .max(viewport.y + POPOVER_EDGE_MARGIN)
        .round();
    let rect = FlowRect::new(x, y, TOOLTIP_W, height);
    let background = palette
        .theme
        .css_var("--affine-v2-tooltips-background")
        .unwrap_or(palette.text_primary);
    let figure_palette = *palette;
    let card = place(rect)
        .id("slash-preview-card")
        .flex()
        .flex_col()
        .gap(px(GAP))
        .pt(px(PAD_TOP))
        .px(px(PAD_SIDE))
        .pb(px(PAD_BOTTOM))
        .rounded(px(4.0))
        .bg(background)
        .opacity(progress)
        .snapshot(
            ui::snap_id!("overlay.slash_menu.preview"),
            Some(ui::snap_id!("root.canvas")),
        )
        .snapshot_text(caption)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    paint_figure(figure, bounds, &figure_palette, window, cx);
                },
            )
            .flex_none()
            .w(px(FIGURE_W))
            .h(px(figure.height)),
        )
        .child(
            div()
                .pl(px(4.0))
                .h(px(CAPTION_LINE))
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .line_height(px(CAPTION_LINE))
                .text_color(if palette.theme == crate::theme::PlaygroundTheme::Dark {
                    palette.text_secondary
                } else {
                    ui::rgb(CAPTION_COLOR).into()
                })
                .child(caption),
        )
        .into_any_element();
    Some((card, rect))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        overlays::{SLASH_ITEMS, SlashSurfaceRef},
        theme::PlaygroundTheme,
    };
    use figure::Mark;
    use svg_path::svg_path_is_complete;

    #[test]
    fn slash_tooltip_figures_captions_and_placement_match_blocksuite() {
        let frame_ref = SlashEntry::SurfaceRef(SlashSurfaceRef {
            row_id: "frame_f".into(),
            title: "Frame: Plan".into(),
            icon: "FrameIcon",
            reference: "f".into(),
            ref_flavour: "affine:frame",
        });
        let item = |id: &str| SlashEntry::Item(SLASH_ITEMS.iter().find(|i| i.id == id).unwrap());
        // The figure heights and captions of `0.27.5` `tooltips*.ts`.
        for (entry, caption, height) in [
            (item("text"), Some("Text"), 68.0),
            (item("h1"), Some("Heading #1"), 68.0),
            (item("action_duplicate"), Some("Copy / Duplicate"), 68.0),
            (item("date_today"), Some("Today"), 68.0),
            (item("edgeless_frame"), Some("Frame"), 89.0),
            (item("edgeless_mindmap"), Some("Edgeless"), 106.0),
            (frame_ref.clone(), Some("Edgeless"), 106.0),
            (item("database"), Some("Table View"), 106.0),
            (item("align_center"), None, 0.0),
            (item("database_calendar"), None, 0.0),
        ] {
            let found =
                tooltip(&entry, Locale::En).map(|(caption, figure)| (caption, figure.height));
            assert_eq!(found, caption.map(|c| (c, height)), "{}", entry.id());
        }
        let figures: Vec<&Figure> = SLASH_ITEMS
            .iter()
            .filter_map(|item| tooltip(&SlashEntry::Item(item), Locale::En))
            .map(|(_, figure)| figure)
            .collect();
        assert_eq!(figures.len(), SLASH_ITEMS.len() - 4);
        for figure in figures.into_iter().chain([&media::EDGELESS]) {
            for mark in figure.marks {
                if let Mark::Path { d, .. } = mark {
                    assert!(svg_path_is_complete(d), "{d}");
                }
            }
        }

        let palette = PlaygroundTheme::Light.palette();
        // A 106 px figure makes a 139 px box. Positioned from the menu popup's outer bounds
        // (`SLASH_MENU_WIDTH = 280.0`): 6 px gap past the right edge, flipping 6 px past the
        // left edge when the right side lacks 12 px of viewport room, or None when neither fits.
        for (menu_x, viewport_w, expected) in [
            (104.0, 1280.0, Some(390.0)),
            (900.0, 1280.0, Some(716.0)),
            (104.0, 480.0, None),
        ] {
            let menu_rect = FlowRect::new(menu_x, 200.0, crate::overlays::SLASH_MENU_WIDTH, 44.0);
            let viewport = FlowRect::new(0.0, 0.0, viewport_w, 800.0);
            let placed = render_slash_preview_card(
                &frame_ref,
                menu_rect,
                viewport,
                Locale::En,
                &palette,
                1.0,
            )
            .map(|(_, rect)| rect);
            assert_eq!(
                placed.map(|r| (r.x, r.y, r.w, r.h)),
                expected.map(|x: f32| (x, 153.0, TOOLTIP_W, 139.0)),
                "{menu_x} in {viewport_w}"
            );
            if let Some(card) = placed {
                assert!(card.right() <= viewport.right() - FLIP_PADDING);
                assert!(card.x >= viewport.x + FLIP_PADDING);
                if card.x > menu_rect.x {
                    assert!(
                        card.x >= menu_rect.right(),
                        "preview left {} must not intrude menu right {}",
                        card.x,
                        menu_rect.right()
                    );
                } else {
                    assert!(
                        card.right() <= menu_rect.x,
                        "flipped preview right {} must not intrude menu left {}",
                        card.right(),
                        menu_rect.x
                    );
                }
            }
        }
        assert_eq!(TOOLTIP_W, 178.0);
    }
}
