//! Canvas context toolbar controls and style sub-menu for spatial media & embed blocks
//! (`Image`, `Attachment`, `Bookmark`, `EmbedLinkedDoc`, `EmbedSyncedDoc`, `ExternalEmbed`)
//! selected on the Edgeless canvas.

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    overlays::{Placement, place_popover},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    SurfaceBlockKind, SurfaceBlockToolbarSummary, prop_f32,
    render::ToolbarRow,
    widgets::{
        BTN_SIZE, icon_action_btn, isolate_floating_chrome, text_action_btn, toolbar_chrome_tokens,
    },
};

/// Build a `SurfaceBlockToolbarSummary` from a single selected canvas media/embed `BlockNode`.
pub(super) fn summarize_surface_block(
    node: &BlockNode,
    can_download_blob: &dyn Fn(&str) -> bool,
) -> Option<SurfaceBlockToolbarSummary> {
    let caption = node
        .props
        .get("prop:caption")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let card_style = node
        .props
        .get("prop:style")
        .and_then(|v| v.as_str())
        .unwrap_or("horizontal")
        .to_string();
    let is_embed_view = match &node.content {
        BlockContent::Attachment { .. } => node
            .props
            .get("prop:embed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        BlockContent::EmbedSyncedDoc { .. } | BlockContent::ExternalEmbed { .. } => true,
        _ => false,
    };
    let can_toggle_view = match &node.content {
        BlockContent::Attachment { .. }
        | BlockContent::EmbedLinkedDoc { .. }
        | BlockContent::EmbedSyncedDoc { .. }
        | BlockContent::ExternalEmbed { .. } => true,
        BlockContent::Bookmark { url, .. } => {
            crate::overlays::embed_view_kind_for_url(url).is_some()
        }
        _ => false,
    };
    let can_download = match &node.content {
        BlockContent::Image { source_id, .. } | BlockContent::Attachment { source_id, .. } => {
            !source_id.is_empty() && can_download_blob(source_id)
        }
        _ => false,
    };
    let scale = prop_f32(node, "prop:scale", 1.0).clamp(0.25, 4.0);
    let rotate_deg = prop_f32(node, "prop:rotate", 0.0);
    let (kind, url, title) = match &node.content {
        BlockContent::Image { .. } => (
            SurfaceBlockKind::Image,
            None,
            node.props
                .get("prop:sourceId")
                .and_then(|v| v.as_str())
                .unwrap_or("Image")
                .to_string(),
        ),
        BlockContent::Attachment { name, .. } => (SurfaceBlockKind::Attachment, None, name.clone()),
        BlockContent::Bookmark { url, title, .. } => (
            SurfaceBlockKind::Bookmark,
            Some(url.clone()),
            title.clone().unwrap_or_else(|| url.clone()),
        ),
        BlockContent::EmbedLinkedDoc { page_id, .. } => (
            SurfaceBlockKind::EmbedLinkedDoc,
            Some(page_id.clone()),
            page_id.clone(),
        ),
        BlockContent::EmbedSyncedDoc { page_id, .. } => (
            SurfaceBlockKind::EmbedSyncedDoc,
            Some(page_id.clone()),
            page_id.clone(),
        ),
        BlockContent::ExternalEmbed { url, title, .. } => (
            SurfaceBlockKind::ExternalEmbed,
            Some(url.clone()),
            title.clone().unwrap_or_else(|| url.clone()),
        ),
        _ => return None,
    };
    Some(SurfaceBlockToolbarSummary {
        block_id: node.id.clone(),
        kind,
        url,
        title,
        caption,
        card_style,
        is_embed_view,
        can_toggle_view,
        can_download,
        scale,
        rotate_deg,
    })
}

/// Append dedicated media/embed controls to the Edgeless element toolbar, recording trigger rects
/// for any dropdowns (`MediaStyle`, `MediaScale`).
pub(super) fn append_media_toolbar_items<V: EdgelessElementToolbarHost>(
    row: &mut ToolbarRow,
    sb: &SurfaceBlockToolbarSummary,
    open_sub: Option<ElementSubMenu>,
    show_tooltips: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) {
    match sb.kind {
        SurfaceBlockKind::Image => {
            row.push(
                56.0,
                text_action_btn(
                    "el-tb-media-caption",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_caption"),
                    "Caption",
                    56.0,
                    !sb.caption.is_empty(),
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCaption,
                    cx,
                ),
            );

            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-media-rotate",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_rotate"),
                    "Rotate 90°",
                    "RedoIcon",
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaRotateCw,
                    cx,
                ),
            );

            let pct = (sb.scale * 100.0).round() as i32;
            row.submenu(
                ElementSubMenu::MediaScale,
                54.0,
                text_action_btn(
                    "el-tb-media-scale",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_scale"),
                    format!("{pct}%"),
                    54.0,
                    open_sub == Some(ElementSubMenu::MediaScale),
                    true,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaScale),
                    cx,
                ),
            );

            if sb.can_download {
                row.push(
                    BTN_SIZE,
                    icon_action_btn(
                        "el-tb-media-download",
                        ui::snap_id!("chrome.edgeless_element_toolbar.media_download"),
                        "Download",
                        "AttachmentIcon",
                        false,
                        show_tooltips,
                        palette,
                        EdgelessElementAction::MediaDownload,
                        cx,
                    ),
                );
            }
        }
        SurfaceBlockKind::Attachment => {
            let view_label = if sb.is_embed_view { "Embed" } else { "Card" };
            row.push(
                68.0,
                text_action_btn(
                    "el-tb-media-view",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_view"),
                    view_label,
                    68.0,
                    sb.is_embed_view,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaToggleView,
                    cx,
                ),
            );

            row.submenu(
                ElementSubMenu::MediaStyle,
                62.0,
                text_action_btn(
                    "el-tb-media-style",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_style"),
                    "Style",
                    62.0,
                    open_sub == Some(ElementSubMenu::MediaStyle),
                    true,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaStyle),
                    cx,
                ),
            );

            row.push(
                56.0,
                text_action_btn(
                    "el-tb-media-caption",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_caption"),
                    "Caption",
                    56.0,
                    !sb.caption.is_empty(),
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCaption,
                    cx,
                ),
            );

            if sb.can_download {
                row.push(
                    BTN_SIZE,
                    icon_action_btn(
                        "el-tb-media-download",
                        ui::snap_id!("chrome.edgeless_element_toolbar.media_download"),
                        "Download",
                        "AttachmentIcon",
                        false,
                        show_tooltips,
                        palette,
                        EdgelessElementAction::MediaDownload,
                        cx,
                    ),
                );
            }
        }
        SurfaceBlockKind::Bookmark => {
            row.push(
                64.0,
                text_action_btn(
                    "el-tb-media-open",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_open"),
                    "Open",
                    64.0,
                    false,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaOpenLink,
                    cx,
                ),
            );

            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-media-copy-link",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_copy_link"),
                    "Copy link",
                    "LinkIcon",
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCopyLink,
                    cx,
                ),
            );

            if sb.can_toggle_view {
                let view_label = if sb.is_embed_view { "Embed" } else { "Card" };
                row.push(
                    68.0,
                    text_action_btn(
                        "el-tb-media-view",
                        ui::snap_id!("chrome.edgeless_element_toolbar.media_view"),
                        view_label,
                        68.0,
                        sb.is_embed_view,
                        false,
                        show_tooltips,
                        palette,
                        EdgelessElementAction::MediaToggleView,
                        cx,
                    ),
                );
            }

            row.submenu(
                ElementSubMenu::MediaStyle,
                62.0,
                text_action_btn(
                    "el-tb-media-style",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_style"),
                    "Style",
                    62.0,
                    open_sub == Some(ElementSubMenu::MediaStyle),
                    true,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaStyle),
                    cx,
                ),
            );

            row.push(
                56.0,
                text_action_btn(
                    "el-tb-media-caption",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_caption"),
                    "Caption",
                    56.0,
                    !sb.caption.is_empty(),
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCaption,
                    cx,
                ),
            );
        }
        SurfaceBlockKind::EmbedLinkedDoc
        | SurfaceBlockKind::EmbedSyncedDoc
        | SurfaceBlockKind::ExternalEmbed => {
            row.push(
                58.0,
                text_action_btn(
                    "el-tb-media-open",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_open"),
                    "Open",
                    58.0,
                    false,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaOpenLink,
                    cx,
                ),
            );

            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-media-copy-link",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_copy_link"),
                    "Copy link",
                    "LinkIcon",
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCopyLink,
                    cx,
                ),
            );

            let view_label = if sb.is_embed_view { "Embed" } else { "Card" };
            row.push(
                68.0,
                text_action_btn(
                    "el-tb-media-view",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_view"),
                    view_label,
                    68.0,
                    sb.is_embed_view,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaToggleView,
                    cx,
                ),
            );

            row.push(
                56.0,
                text_action_btn(
                    "el-tb-media-caption",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_caption"),
                    "Caption",
                    56.0,
                    !sb.caption.is_empty(),
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaCaption,
                    cx,
                ),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_media_style_menu<V: EdgelessElementToolbarHost>(
    sb: &SurfaceBlockToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let styles: &[(&str, &str)] = match sb.kind {
        SurfaceBlockKind::Attachment => &[("horizontal", "Horizontal"), ("cube", "Vertical")],
        _ => &[
            ("horizontal", "Horizontal"),
            ("list", "List"),
            ("vertical", "Vertical"),
            ("cube", "Cube"),
        ],
    };
    const ROW_H: f32 = 28.0;
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    const SUB_W: f32 = 124.0;
    let sub_h =
        styles.len() as f32 * ROW_H + styles.len().saturating_sub(1) as f32 * GAP + 2.0 * PAD + 2.0;
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let placed = place_popover(
        trigger_rect,
        (SUB_W, sub_h),
        vp_rect,
        Placement::BelowStart,
        8.0,
        10.0,
    );
    let hover_bg = palette.hover;
    let brand = palette.brand;

    let mut sub = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(SUB_W))
            .p(px(PAD))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .flex_col()
            .gap(px(GAP)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

    for &(key, label) in styles {
        let active = sb.card_style.eq_ignore_ascii_case(key);
        let fg = if active { brand } else { palette.text_primary };
        let key_str = key.to_string();
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-mstyle-{key}")))
                .w_full()
                .h(px(ROW_H))
                .px(px(10.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_element_action(
                        EdgelessElementAction::MediaSetCardStyle(key_str.clone()),
                        window,
                        cx,
                    );
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.sub.style_{key}"),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(label)
                .child(div().flex_1().child(label))
                .child(if active { "\u{2713}" } else { "" }),
        );
    }

    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed.rect)
}
