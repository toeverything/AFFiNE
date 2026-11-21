//! Canvas context toolbar controls and style sub-menu for spatial media & embed blocks
//! (`Image`, `Attachment`, `Bookmark`, `EmbedLinkedDoc`, `EmbedSyncedDoc`, `ExternalEmbed`)
//! selected on the Edgeless canvas.

use blocksuite_playground_doc::read::{BlockContent, BlockNode, ExternalEmbedKind};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, Window, div,
    prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, embed_card_size},
    edgeless::EMBED_SYNCED_HEADER_HEIGHT,
    i18n::{Key, Locale},
    overlays::{
        BookmarkCardStyle, Placement, TOOLBAR_CHROME_BORDER, TOOLBAR_MENU_PADDING,
        hostname_preview, place_popover,
    },
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    SurfaceBlockKind, SurfaceBlockToolbarSummary, prop_f32,
    render::ToolbarRow,
    widgets::{
        BTN_SIZE, attach_tooltip, fit_text_btn_width, icon_action_btn, isolate_floating_chrome,
        text_action_btn, toolbar_chrome_tokens,
    },
};

/// Geometry of cards that offer Scale in the Edgeless toolbar.
#[derive(Clone, Copy)]
pub enum CanvasCardScale {
    Style { width: f32, height: f32 },
    Stored(f64),
}

impl CanvasCardScale {
    pub fn for_block(node: &BlockNode) -> Option<Self> {
        use ExternalEmbedKind::{Figma, Github, Iframe, Loom, Youtube};

        let default_style = match &node.content {
            BlockContent::Bookmark { .. } | BlockContent::EmbedLinkedDoc { .. } => "horizontal",
            BlockContent::ExternalEmbed { kind: Github, .. } => "horizontal",
            BlockContent::ExternalEmbed { kind: Figma, .. } => "figma",
            BlockContent::ExternalEmbed {
                kind: Loom | Youtube,
                ..
            } => "video",
            BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::ExternalEmbed { kind: Iframe, .. } => {
                let scale = node
                    .props
                    .get("prop:scale")
                    .map_or(Some(1.0), serde_json::Value::as_f64)?;
                let render_scale = scale as f32;
                let size = if matches!(node.content, BlockContent::EmbedSyncedDoc { .. }) {
                    EMBED_SYNCED_HEADER_HEIGHT * render_scale
                } else {
                    render_scale
                };
                return (size > 0.0 && size.is_finite()).then_some(Self::Stored(scale));
            }
            _ => return None,
        };
        let style = node
            .props
            .get("prop:style")
            .and_then(|v| v.as_str())
            .unwrap_or(default_style);
        let (width, height) = if style == "citation" {
            (752.0, 52.0)
        } else {
            embed_card_size(style)?
        };
        Some(Self::Style { width, height })
    }

    pub fn stored_render_scale(self) -> Option<f32> {
        match self {
            Self::Stored(scale) => Some(scale as f32),
            Self::Style { .. } => None,
        }
    }

    fn percent(self, node: &BlockNode) -> Option<i32> {
        let scale = match self {
            Self::Style { height, .. } => {
                let [_, _, _, h] =
                    serde_json::from_str::<[f64; 4]>(node.props.get("prop:xywh")?.as_str()?)
                        .ok()?;
                h / f64::from(height)
            }
            Self::Stored(scale) => scale,
        };
        Some((100.0 * scale).round() as i32)
    }
}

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
    let scale_percent = CanvasCardScale::for_block(node).and_then(|scale| scale.percent(node));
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
        scale_percent,
        rotate_deg,
    })
}

/// Append dedicated media/embed controls to the Edgeless element toolbar, recording trigger rects
/// for the view and style dropdowns.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_media_toolbar_items<V: EdgelessElementToolbarHost>(
    row: &mut ToolbarRow,
    sb: &SurfaceBlockToolbarSummary,
    can_pick_attachments: bool,
    open_sub: Option<ElementSubMenu>,
    show_tooltips: bool,
    palette: &Palette,
    locale: Locale,
    window: &Window,
    cx: &mut Context<V>,
) {
    use ui_tokens::icons;

    if matches!(
        sb.kind,
        SurfaceBlockKind::Bookmark
            | SurfaceBlockKind::ExternalEmbed
            | SurfaceBlockKind::EmbedLinkedDoc
            | SurfaceBlockKind::EmbedSyncedDoc
    ) {
        let domain = sb
            .url
            .as_deref()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
            .map(hostname_preview);
        if let Some(domain) = domain {
            let width = fit_text_btn_width(
                window,
                &domain,
                &EdgelessElementAction::MediaOpenLink,
                false,
                64.0,
            )
            .min(132.0);
            row.push(
                width,
                text_action_btn(
                    "el-tb-media-open",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_open"),
                    domain,
                    width,
                    false,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaOpenLink,
                    cx,
                ),
            );
        } else {
            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-media-open",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_open"),
                    Key::EditorCommonOpen.t(locale),
                    icons::EXPAND_FULL.name,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaOpenLink,
                    cx,
                ),
            );
        }

        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-media-copy-link",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_copy_link"),
                Key::EditorCommonCopyLink.t(locale),
                icons::COPY.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::MediaCopyLink,
                cx,
            ),
        );
        if matches!(
            sb.kind,
            SurfaceBlockKind::EmbedLinkedDoc | SurfaceBlockKind::Bookmark
        ) {
            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-media-edit-description",
                    ui::snap_id!("chrome.edgeless_element_toolbar.media_edit_description"),
                    Key::EditorCommonEditDescription.t(locale),
                    icons::EDIT.name,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::MediaEditDescription,
                    cx,
                ),
            );
        }
    }

    if sb.can_toggle_view {
        let view_label = if sb.is_embed_view {
            Key::EditorCommonEmbedView.t(locale)
        } else {
            Key::EditorCommonCardView.t(locale)
        };
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaView);
        let width = fit_text_btn_width(window, &view_label, &action, true, 94.0);
        row.submenu(
            ElementSubMenu::MediaView,
            width,
            text_action_btn(
                "el-tb-media-view",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_view"),
                view_label,
                width,
                open_sub == Some(ElementSubMenu::MediaView),
                true,
                show_tooltips,
                palette,
                action,
                cx,
            ),
        );
    }

    if matches!(
        sb.kind,
        SurfaceBlockKind::Attachment
            | SurfaceBlockKind::Bookmark
            | SurfaceBlockKind::EmbedLinkedDoc
    ) {
        row.submenu(
            ElementSubMenu::MediaStyle,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-media-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_style"),
                Key::EditorCommonCardStyle.t(locale),
                icons::PALETTE.name,
                open_sub == Some(ElementSubMenu::MediaStyle),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaStyle),
                cx,
            ),
        );
    }

    let attachment = sb.kind == SurfaceBlockKind::Attachment;
    if attachment && can_pick_attachments {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-media-replace",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_replace"),
                Key::EditorAttachmentToolbarReplace.t(locale),
                icons::REPLACE.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::MediaReplace,
                cx,
            ),
        );
    }

    let caption = |cx: &mut Context<V>| {
        icon_action_btn(
            "el-tb-media-caption",
            ui::snap_id!("chrome.edgeless_element_toolbar.media_caption"),
            Key::EditorCommonCaption.t(locale),
            icons::CAPTION.name,
            !sb.caption.is_empty(),
            show_tooltips,
            palette,
            EdgelessElementAction::MediaCaption,
            cx,
        )
    };
    if !attachment {
        row.push(BTN_SIZE, caption(cx));
    }
    if sb.can_download {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-media-download",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_download"),
                Key::EditorCommonDownload.t(locale),
                icons::DOWNLOAD.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::MediaDownload,
                cx,
            ),
        );
    }
    if attachment {
        row.push(BTN_SIZE, caption(cx));
    }
    if let Some(percent) = sb.scale_percent {
        let label = format!("{percent}%");
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaScale);
        let width = fit_text_btn_width(window, &label, &action, true, 73.0);
        row.submenu(
            ElementSubMenu::MediaScale,
            width,
            text_action_btn(
                "el-tb-media-scale",
                ui::snap_id!("chrome.edgeless_element_toolbar.media_scale"),
                label,
                width,
                open_sub == Some(ElementSubMenu::MediaScale),
                true,
                show_tooltips,
                palette,
                action,
                cx,
            ),
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_media_menu<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    sb: &SurfaceBlockToolbarSummary,
    trigger_rect: FlowRect,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    if menu == ElementSubMenu::MediaStyle {
        return build_card_style_menu(
            sb,
            trigger_rect,
            (viewport_width, viewport_height),
            palette,
            theme,
            locale,
            cx,
        );
    }
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let rows: Vec<_> = [
        ("card", Key::EditorCommonCardView.t(locale), false),
        ("embed", Key::EditorCommonEmbedView.t(locale), true),
    ]
    .into_iter()
    .filter(|&(_, _, embed)| !embed || sb.can_toggle_view)
    .map(|(key, label, embed)| {
        let active = embed == sb.is_embed_view;
        let action = if active {
            EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MediaView)
        } else {
            EdgelessElementAction::MediaToggleView
        };
        (key, label, active, action)
    })
    .collect();
    const ROW_H: f32 = 28.0;
    const GAP: f32 = 2.0;
    const PAD: f32 = 4.0;
    const SUB_W: f32 = 170.0;
    let sub_h =
        rows.len() as f32 * ROW_H + rows.len().saturating_sub(1) as f32 * GAP + 2.0 * PAD + 2.0;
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

    for (key, label, active, action) in rows {
        let fg = if active { brand } else { palette.text_primary };
        sub = sub.child(
            div()
                .id(SharedString::from(format!("el-tb-media-view-{key}")))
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
                    this.edgeless_element_action(action.clone(), window, cx);
                }))
                .snapshot(
                    format_args!("chrome.edgeless_element_toolbar.sub.view_{key}"),
                    Some("chrome.edgeless_element_toolbar.sub_menu"),
                )
                .snapshot_text(label)
                .child(div().flex_1().child(label))
                .children(active.then(|| super::widgets::menu_check(fg))),
        );
    }

    if !shadows.is_empty() {
        sub = sub.shadow(shadows.into());
    }
    (sub.into_any_element(), placed.rect)
}

fn build_card_style_menu<V: EdgelessElementToolbarHost>(
    sb: &SurfaceBlockToolbarSummary,
    trigger_rect: FlowRect,
    viewport: (f32, f32),
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    use BookmarkCardStyle::{Cube, List};

    let attachment = sb.kind == SurfaceBlockKind::Attachment;
    let styles: &[BookmarkCardStyle] = if attachment {
        &[List, Cube]
    } else {
        &BookmarkCardStyle::ALL
    };
    let inset = TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER;
    let side = BookmarkCardStyle::THUMBNAIL_SIDE;
    let width = (styles.len() as f32 * side + 2.0 * inset).min((viewport.0 - 16.0).max(1.0));
    let placed = place_popover(
        trigger_rect,
        (width, side + 2.0 * inset),
        FlowRect::new(0.0, 0.0, viewport.0, viewport.1),
        Placement::BelowStart,
        8.0,
        10.0,
    );
    let (panel_bg, border, shadows) = toolbar_chrome_tokens(palette, theme);
    let mut panel = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(width))
            .p(px(TOOLBAR_MENU_PADDING))
            .rounded(px(8.0))
            .bg(panel_bg)
            .border(px(TOOLBAR_CHROME_BORDER))
            .border_color(border)
            .flex(),
    )
    .id("el-tb-card-style-menu")
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );

    panel.style().overflow.x = Some(ui::Overflow::Scroll);

    for &style in styles {
        let (key, label) = match (attachment, style) {
            (true, List) => (
                "horizontalThin",
                Key::EditorElementToolbarCardStyleHorizontal.t(locale),
            ),
            (true, Cube) => (
                "cubeThick",
                Key::EditorElementToolbarCardStyleVertical.t(locale),
            ),
            _ => (style.wire_value(), style.thumbnail_label().t(locale)),
        };
        let selected = sb.card_style == key
            || (attachment
                && matches!(
                    (style, sb.card_style.as_str()),
                    (List, "horizontal") | (Cube, "cube")
                ));
        let button = style
            .thumbnail_button(key, selected, palette, cx)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(
                    EdgelessElementAction::MediaSetCardStyle(key.to_owned()),
                    window,
                    cx,
                );
            }))
            .snapshot(
                format_args!("chrome.edgeless_element_toolbar.sub.style_{key}"),
                Some("chrome.edgeless_element_toolbar.sub_menu"),
            )
            .snapshot_focused(selected)
            .snapshot_text(label);
        panel = panel.child(attach_tooltip(button, label, palette));
    }
    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    (panel.into_any_element(), placed.rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn external_card_scale_uses_style_or_stored_scale_by_flavour() {
        use ExternalEmbedKind::*;

        for (kind, style, height, expected) in [
            (Youtube, None, 544.0, Some(100)),
            (Loom, None, 816.0, Some(150)),
            (Figma, None, 272.0, Some(50)),
            (Github, Some("cube"), 142.5, Some(125)),
            (Iframe, None, 544.0, Some(75)),
            (Html, Some("html"), 544.0, None),
            (Web, None, 544.0, None),
        ] {
            let mut node = BlockNode {
                id: "embed".into(),
                flavour: kind.flavour().into(),
                version: None,
                content: BlockContent::ExternalEmbed {
                    kind,
                    url: "https://example.com".into(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                props: [
                    ("prop:xywh".into(), json!(format!("[0,0,752,{height}]"))),
                    ("prop:scale".into(), json!(0.75)),
                ]
                .into(),
                children: Vec::new(),
            };
            if let Some(style) = style {
                node.props.insert("prop:style".into(), json!(style));
            }
            assert_eq!(
                summarize_surface_block(&node, &|_| false)
                    .unwrap()
                    .scale_percent,
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn stored_card_scale_requires_renderable_geometry_for_each_flavour() {
        let mut node = BlockNode {
            id: "synced".into(),
            flavour: "affine:embed-synced-doc".into(),
            version: None,
            content: BlockContent::EmbedSyncedDoc {
                page_id: "linked-page".into(),
                caption: String::new(),
            },
            props: Default::default(),
            children: Vec::new(),
        };
        for (scale, percent) in [
            (None, Some(100)),
            (Some(json!(0.75)), Some(75)),
            (Some(json!(0)), None),
            (Some(json!(-0.05)), None),
            (Some(json!(1e38)), None),
            (Some(json!(1e300)), None),
            (Some(json!(1e-310)), None),
            (Some(serde_json::Value::Null), None),
        ] {
            node.props.clear();
            if let Some(value) = scale {
                node.props.insert("prop:scale".into(), value);
            }
            assert_eq!(
                summarize_surface_block(&node, &|_| false)
                    .unwrap()
                    .scale_percent,
                percent,
                "{:?}",
                node.props,
            );
        }
        node.content = BlockContent::ExternalEmbed {
            kind: ExternalEmbedKind::Iframe,
            url: "https://example.com".into(),
            title: None,
            description: None,
            html: None,
            caption: String::new(),
        };
        node.props.insert("prop:scale".into(), json!(1e38));
        assert_eq!(
            CanvasCardScale::for_block(&node).and_then(CanvasCardScale::stored_render_scale),
            Some(1e38_f32),
        );
    }
}
