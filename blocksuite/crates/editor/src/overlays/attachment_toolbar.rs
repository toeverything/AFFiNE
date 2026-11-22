//! Floating selection toolbar for Page-mode `affine:attachment` blocks,
//! matching BlockSuite `0.27.5` `blocks/attachment/src/configs/toolbar.ts`.

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};

use super::{
    BlockCopyRow, BlockToolbarSubmenu, ChromeIcon, MenuActionVariant, OverlayEvent, OverlayHost,
    OverlayScene, Overlays, POPOVER_BORDER, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement,
    TOOLBAR_BUTTON, TOOLBAR_CHROME_BORDER, TOOLBAR_GAP, TOOLBAR_MENU_ICON, TOOLBAR_MENU_MIN_W,
    TOOLBAR_MENU_PADDING, TOOLBAR_MENU_ROW_H, TOOLBAR_PADDING, TOOLBAR_RADIUS,
    TOOLBAR_SEPARATOR_MARGIN, block_copy_rows, chrome_icon, dismiss_submenu_outside, emit, icon,
    menu_horizontal_separator, place, place_popover, toolbar_dropdown_panel, toolbar_menu_row,
};

/// Actions offered by the floating `overlay.attachment_toolbar` above a selected `affine:attachment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentToolbarAction {
    Rename,
    Download,
    CardView,
    EmbedView,
    OpenViewer,
    Caption,
    Copy,
    CopyAsMarkdown,
    CopyLinkToBlock,
    Duplicate,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AttachmentToolbarState {
    is_pdf: bool,
    embed: bool,
    has_source: bool,
    has_caption: bool,
    download: bool,
}

fn resolve_attachment_toolbar_state(
    node: &BlockNode,
    can_download_blobs: bool,
    page_readonly: bool,
) -> Option<AttachmentToolbarState> {
    let BlockContent::Attachment {
        name,
        mime_type,
        source_id,
        caption,
        embed,
        ..
    } = &node.content
    else {
        return None;
    };
    let is_pdf = mime_type.eq_ignore_ascii_case("application/pdf")
        || name.to_ascii_lowercase().ends_with(".pdf");
    let is_citation = node.props.get("prop:style").and_then(|v| v.as_str()) == Some("citation");
    let has_footnote_identifier = node
        .props
        .get("prop:footnoteIdentifier")
        .is_some_and(|v| !v.is_null() && v.as_str() != Some("") && v.as_bool() != Some(false));
    let has_source = !source_id.is_empty();
    let download =
        !is_pdf && !is_citation && !has_footnote_identifier && can_download_blobs && has_source;
    if page_readonly && !(download || is_pdf && has_source) {
        return None;
    }
    Some(AttachmentToolbarState {
        is_pdf,
        embed: *embed,
        has_source,
        has_caption: !caption.is_empty(),
        download,
    })
}

impl Overlays {
    pub(super) fn render_attachment_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.attachment_toolbar_rect = None;
        self.attachment_submenu_rect = None;
        self.render_attachment_toolbar_parts(scene, palette, cx)
            .unwrap_or_default()
    }

    fn render_attachment_toolbar_parts<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<Vec<AnyElement>> {
        let block_id = scene.selected_attachment_block?;
        if self
            .bookmark_prompt()
            .is_some_and(|p| p.block_id == block_id)
        {
            return None;
        }
        let flow_block = scene.layout.block(block_id)?;
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            return None;
        }
        let AttachmentToolbarState {
            is_pdf,
            embed,
            has_source,
            has_caption,
            download,
        } = resolve_attachment_toolbar_state(
            scene.snapshot.block(block_id)?,
            scene.can_download_blobs,
            scene.page_readonly,
        )?;

        let vp = scene.popover_viewport();
        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        // A desktop bar keeps the block clipboard actions and `Delete` in its `More` menu.
        let more_open = !touch
            && matches!(
                &self.block_submenu,
                Some(BlockToolbarSubmenu::AttachmentMore(id)) if id == block_id
            );
        let compact_labels = touch || vp.w < 420.0;
        let btn_size = if touch { 44.0_f32 } else { TOOLBAR_BUTTON };
        let gap = if touch { 2.0_f32 } else { TOOLBAR_GAP };
        let card_pill_w = if touch {
            45.0_f32
        } else if vp.w < 420.0 {
            52.0_f32
        } else {
            74.0_f32
        };
        let embed_pill_w = if touch {
            50.0_f32
        } else if vp.w < 420.0 {
            58.0_f32
        } else {
            74.0_f32
        };
        let peek_pill_w = if touch {
            50.0_f32
        } else if vp.w < 420.0 {
            48.0_f32
        } else {
            58.0_f32
        };
        let sep_margin = if vp.w < 420.0 {
            4.0_f32
        } else {
            TOOLBAR_SEPARATOR_MARGIN
        };

        let mut inner_w = 0.0_f32;
        if scene.page_readonly {
            inner_w += if download { btn_size } else { peek_pill_w };
        } else {
            if is_pdf {
                inner_w += card_pill_w + gap + embed_pill_w;
                if has_source {
                    if touch {
                        inner_w += gap + peek_pill_w;
                    } else {
                        inner_w += 2.0 * gap + 2.0 * sep_margin + 1.0 + peek_pill_w;
                    }
                }
                if touch {
                    inner_w += gap;
                } else {
                    inner_w += 2.0 * gap + 2.0 * sep_margin + 1.0;
                }
            }
            inner_w += if touch {
                4.0 * btn_size + 3.0 * gap
            } else {
                2.0 * btn_size + gap
            };
            if !is_pdf {
                inner_w += btn_size + gap;
            }
            if download {
                inner_w += btn_size + gap;
            }
        }

        let width = inner_w + 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);
        let height = btn_size + 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);

        let rect = if touch {
            super::helpers::place_touch_docked_toolbar(vp, width, height)
        } else {
            let anchor_screen = scene.world_to_screen(&block_world);
            let mut placed = place_popover(
                anchor_screen,
                (width, height),
                vp,
                Placement::Above,
                POPOVER_GAP,
                POPOVER_EDGE_MARGIN,
            );
            let vp_min_x = vp.x + POPOVER_EDGE_MARGIN;
            let vp_max_x = (vp.right() - POPOVER_EDGE_MARGIN - width).max(vp_min_x);
            placed.rect.x = placed.rect.x.clamp(vp_min_x, vp_max_x);
            placed.rect
        };
        self.attachment_toolbar_rect = Some(rect);

        let hover_bg = palette.hover;
        let sep = || {
            div()
                .flex_none()
                .mx(px(sep_margin))
                .w(px(1.0))
                .h(px(16.0))
                .bg(palette.divider)
        };

        let make_pill = |id_suffix: &'static str,
                         label: &'static str,
                         pill_w: f32,
                         active: bool,
                         disabled: bool,
                         action: AttachmentToolbarAction,
                         cx: &mut Context<V>| {
            let ev = OverlayEvent::AttachmentToolbarAction {
                block_id: block_id.to_string(),
                action,
            };
            let text_color = if active {
                palette.brand
            } else if disabled {
                palette.text_secondary.opacity(0.45)
            } else {
                palette.text_primary
            };
            let mut btn = div()
                .id(SharedString::from(format!("att-tb-{id_suffix}")))
                .flex_none()
                .w(px(pill_w))
                .h(px(btn_size))
                .rounded(px(if touch { 8.0 } else { 4.0 }))
                .flex()
                .items_center()
                .justify_center()
                .font_family(FONT_SANS)
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(text_color)
                .bg(if active {
                    palette.brand.opacity(0.14)
                } else {
                    ui::transparent_black()
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot(
                    format_args!("overlay.attachment_toolbar.{id_suffix}"),
                    Some("overlay.attachment_toolbar"),
                )
                .snapshot_text(label)
                .snapshot_focused(active);
            if !disabled {
                btn = btn
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            }
            btn.child(label).into_any_element()
        };

        let make_icon_btn = |id_suffix: &'static str,
                             active: bool,
                             action: AttachmentToolbarAction,
                             glyph: AnyElement,
                             cx: &mut Context<V>| {
            let ev = OverlayEvent::AttachmentToolbarAction {
                block_id: block_id.to_string(),
                action,
            };
            div()
                .id(SharedString::from(format!("att-tb-{id_suffix}")))
                .flex_none()
                .w(px(btn_size))
                .h(px(btn_size))
                .rounded(px(if touch { 8.0 } else { 4.0 }))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if active {
                    palette.brand.opacity(0.14)
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                .snapshot(
                    format_args!("overlay.attachment_toolbar.{id_suffix}"),
                    Some("overlay.attachment_toolbar"),
                )
                .snapshot_focused(active)
                .child(glyph)
                .into_any_element()
        };

        let mut row = div().flex().items_center().gap(px(gap));
        if download {
            row = row.child(make_icon_btn(
                "download",
                false,
                AttachmentToolbarAction::Download,
                chrome_icon(ChromeIcon::Download, 16.0, palette.icon),
                cx,
            ));
        }
        if scene.page_readonly && is_pdf {
            row = row.child(make_pill(
                "open_viewer",
                "Peek \u{2197}",
                peek_pill_w,
                false,
                false,
                AttachmentToolbarAction::OpenViewer,
                cx,
            ));
        } else if !scene.page_readonly {
            if !is_pdf {
                row = row.child(make_icon_btn(
                    "rename",
                    false,
                    AttachmentToolbarAction::Rename,
                    chrome_icon(ChromeIcon::Edit, 16.0, palette.icon),
                    cx,
                ));
            }
            if is_pdf {
                row = row.child(make_pill(
                    "card_view",
                    if compact_labels { "Card" } else { "Card view" },
                    card_pill_w,
                    !embed,
                    !embed,
                    AttachmentToolbarAction::CardView,
                    cx,
                ));
                row = row.child(make_pill(
                    "embed_view",
                    if compact_labels {
                        "Embed"
                    } else {
                        "Embed view"
                    },
                    embed_pill_w,
                    embed,
                    embed || !has_source,
                    AttachmentToolbarAction::EmbedView,
                    cx,
                ));
                if has_source {
                    if !touch {
                        row = row.child(sep());
                    }
                    row = row.child(make_pill(
                        "open_viewer",
                        "Peek \u{2197}",
                        peek_pill_w,
                        false,
                        false,
                        AttachmentToolbarAction::OpenViewer,
                        cx,
                    ));
                }
                if !touch {
                    row = row.child(sep());
                }
            }

            let icon_sz = if touch { 18.0 } else { 16.0 };
            row = row.child(make_icon_btn(
                "caption",
                has_caption,
                AttachmentToolbarAction::Caption,
                icon(
                    "AddTextIcon",
                    icon_sz,
                    if has_caption {
                        palette.brand
                    } else {
                        palette.icon
                    },
                )
                .into_any_element(),
                cx,
            ));
            if touch {
                row = row.child(make_icon_btn(
                    "copy",
                    false,
                    AttachmentToolbarAction::Copy,
                    icon("CopyIcon", icon_sz, palette.icon).into_any_element(),
                    cx,
                ));
                row = row.child(make_icon_btn(
                    "duplicate",
                    false,
                    AttachmentToolbarAction::Duplicate,
                    icon("DuplicateIcon", icon_sz, palette.icon).into_any_element(),
                    cx,
                ));
                let danger = palette
                    .theme
                    .css_var("--affine-error-color")
                    .unwrap_or(palette.icon);
                row = row.child(make_icon_btn(
                    "delete",
                    false,
                    AttachmentToolbarAction::Delete,
                    icon("DeleteIcon", icon_sz, danger).into_any_element(),
                    cx,
                ));
            } else {
                let toggle = OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::AttachmentMore(
                    block_id.to_string(),
                ));
                let ink = if more_open {
                    palette.brand
                } else {
                    palette.icon
                };
                row = row.child(
                    div()
                        .id("att-tb-more")
                        .flex_none()
                        .w(px(btn_size))
                        .h(px(btn_size))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(more_open, |el| el.bg(palette.brand.opacity(0.14)))
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit(cx, move |_: &ClickEvent| toggle.clone()))
                        .snapshot(
                            "overlay.attachment_toolbar.more",
                            Some("overlay.attachment_toolbar"),
                        )
                        .snapshot_focused(more_open)
                        .child(chrome_icon(ChromeIcon::MoreVertical, 16.0, ink)),
                );
            }
        }

        let root = place(rect)
            .id("attachment-toolbar")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
            .p(px(TOOLBAR_PADDING))
            .rounded(px(if touch { 14.0 } else { TOOLBAR_RADIUS }))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .flex()
            .items_center()
            .snapshot("overlay.attachment_toolbar", Some("root.canvas"))
            .child(row);
        let mut out = vec![root.into_any_element()];
        if more_open && !scene.page_readonly {
            out.push(self.render_attachment_more_menu(scene, rect, block_id, palette, cx));
        }
        Some(out)
    }

    /// The desktop `More` menu under the toolbar at `rect`: the block clipboard rows, then
    /// `Delete`, as BlockSuite `0.27.5` `attachment/configs/toolbar.ts` places them.
    fn render_attachment_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        rect: FlowRect,
        block_id: &str,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let rows = block_copy_rows(scene);
        let menu_h = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
            + (rows.len() + 1) as f32 * TOOLBAR_MENU_ROW_H
            + 9.0)
            .round();
        let placed = place_popover(
            FlowRect::new(
                rect.right() - TOOLBAR_MENU_MIN_W,
                rect.y,
                TOOLBAR_MENU_MIN_W,
                rect.h,
            ),
            (TOOLBAR_MENU_MIN_W, menu_h),
            scene.popover_viewport(),
            Placement::BelowStart,
            4.0,
            POPOVER_EDGE_MARGIN,
        );
        self.attachment_submenu_rect = Some(placed.rect);
        let event = |action| OverlayEvent::AttachmentToolbarAction {
            block_id: block_id.to_string(),
            action,
        };
        let mut panel = toolbar_dropdown_panel(
            "attachment-more-menu",
            placed.rect,
            1.0,
            true,
            ui::snap_id!("overlay.attachment_toolbar.more_menu"),
            "overlay.attachment_toolbar",
            palette,
        );
        for row in rows {
            let (suffix, label, icon_name) = row.label();
            let action = match row {
                BlockCopyRow::Copy => AttachmentToolbarAction::Copy,
                BlockCopyRow::CopyAsMarkdown => AttachmentToolbarAction::CopyAsMarkdown,
                BlockCopyRow::CopyLinkToBlock => AttachmentToolbarAction::CopyLinkToBlock,
                BlockCopyRow::Duplicate => AttachmentToolbarAction::Duplicate,
            };
            panel = panel.child(toolbar_menu_row(
                format!("att-more-{suffix}"),
                ui::snap_id!("overlay.attachment_toolbar.more.{suffix}"),
                "overlay.attachment_toolbar.more_menu",
                label,
                icon(icon_name, TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
                false,
                MenuActionVariant::Normal,
                true,
                event(action),
                palette,
                cx,
            ));
        }
        panel = panel.child(menu_horizontal_separator(palette));
        panel = panel.child(toolbar_menu_row(
            "att-more-delete",
            ui::snap_id!("overlay.attachment_toolbar.more.delete"),
            "overlay.attachment_toolbar.more_menu",
            "Delete",
            icon("DeleteIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
            false,
            MenuActionVariant::Destructive,
            true,
            event(AttachmentToolbarAction::Delete),
            palette,
            cx,
        ));
        dismiss_submenu_outside(panel, rect, cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{BlockContent, BlockNode};
    use serde_json::json;

    use super::{
        AttachmentToolbarAction, AttachmentToolbarState, resolve_attachment_toolbar_state,
    };

    fn attachment_node(
        name: &str,
        mime_type: &str,
        source_id: &str,
        props: Vec<(&str, serde_json::Value)>,
    ) -> BlockNode {
        BlockNode {
            id: "att-1".to_string(),
            flavour: "affine:attachment".to_string(),
            version: Some(1),
            content: BlockContent::Attachment {
                name: name.to_string(),
                size: 1024,
                mime_type: mime_type.to_string(),
                source_id: source_id.to_string(),
                caption: String::new(),
                embed: false,
            },
            props: props
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect::<BTreeMap<_, _>>(),
            children: Vec::new(),
        }
    }

    fn expected_actions(
        state: AttachmentToolbarState,
        page_readonly: bool,
    ) -> Vec<AttachmentToolbarAction> {
        let mut actions = Vec::new();
        if state.download {
            actions.push(AttachmentToolbarAction::Download);
        }
        if page_readonly && state.is_pdf {
            actions.push(AttachmentToolbarAction::OpenViewer);
        } else if !page_readonly {
            if !state.is_pdf {
                actions.push(AttachmentToolbarAction::Rename);
            } else {
                actions.push(AttachmentToolbarAction::CardView);
                actions.push(AttachmentToolbarAction::EmbedView);
                if state.has_source {
                    actions.push(AttachmentToolbarAction::OpenViewer);
                }
            }
            actions.push(AttachmentToolbarAction::Caption);
            actions.push(AttachmentToolbarAction::Copy);
            actions.push(AttachmentToolbarAction::Duplicate);
            actions.push(AttachmentToolbarAction::Delete);
        }
        actions
    }

    #[test]
    fn attachment_toolbar_icons_resolve_non_empty_svgs() {
        for name in ["AddTextIcon", "CopyIcon", "DuplicateIcon", "DeleteIcon"] {
            let def = ui_tokens::icon_by_name(name)
                .unwrap_or_else(|| panic!("attachment toolbar icon `{name}` missing in ui_tokens"));
            assert!(
                def.svg.contains("<svg"),
                "attachment toolbar icon `{name}` must resolve to a non-empty SVG"
            );
        }
    }

    #[test]
    fn attachment_toolbar_download_and_actions_match_block_metadata() {
        let cases = [
            (
                "regular file with source",
                attachment_node("notes.zip", "application/zip", "blob-1", vec![]),
                true,
                false,
                Some(vec![
                    AttachmentToolbarAction::Download,
                    AttachmentToolbarAction::Rename,
                    AttachmentToolbarAction::Caption,
                    AttachmentToolbarAction::Copy,
                    AttachmentToolbarAction::Duplicate,
                    AttachmentToolbarAction::Delete,
                ]),
            ),
            (
                "citation style hides download",
                attachment_node(
                    "paper.pdf.bib",
                    "text/plain",
                    "blob-2",
                    vec![("prop:style", json!("citation"))],
                ),
                true,
                false,
                Some(vec![
                    AttachmentToolbarAction::Rename,
                    AttachmentToolbarAction::Caption,
                    AttachmentToolbarAction::Copy,
                    AttachmentToolbarAction::Duplicate,
                    AttachmentToolbarAction::Delete,
                ]),
            ),
            (
                "footnoteIdentifier hides download",
                attachment_node(
                    "ref.txt",
                    "text/plain",
                    "blob-3",
                    vec![("prop:footnoteIdentifier", json!("1"))],
                ),
                true,
                false,
                Some(vec![
                    AttachmentToolbarAction::Rename,
                    AttachmentToolbarAction::Caption,
                    AttachmentToolbarAction::Copy,
                    AttachmentToolbarAction::Duplicate,
                    AttachmentToolbarAction::Delete,
                ]),
            ),
            (
                "null or empty footnoteIdentifier keeps download",
                attachment_node(
                    "archive.tar.gz",
                    "application/gzip",
                    "blob-4",
                    vec![
                        ("prop:style", json!("horizontalThin")),
                        ("prop:footnoteIdentifier", json!(null)),
                    ],
                ),
                true,
                false,
                Some(vec![
                    AttachmentToolbarAction::Download,
                    AttachmentToolbarAction::Rename,
                    AttachmentToolbarAction::Caption,
                    AttachmentToolbarAction::Copy,
                    AttachmentToolbarAction::Duplicate,
                    AttachmentToolbarAction::Delete,
                ]),
            ),
            (
                "pdf shows card/embed/peek without download",
                attachment_node("spec.pdf", "application/pdf", "blob-pdf", vec![]),
                true,
                false,
                Some(vec![
                    AttachmentToolbarAction::CardView,
                    AttachmentToolbarAction::EmbedView,
                    AttachmentToolbarAction::OpenViewer,
                    AttachmentToolbarAction::Caption,
                    AttachmentToolbarAction::Copy,
                    AttachmentToolbarAction::Duplicate,
                    AttachmentToolbarAction::Delete,
                ]),
            ),
            (
                "readonly citation hides toolbar completely",
                attachment_node(
                    "cite.txt",
                    "text/plain",
                    "blob-5",
                    vec![("prop:style", json!("citation"))],
                ),
                true,
                true,
                None,
            ),
            (
                "readonly regular file keeps download only",
                attachment_node("doc.txt", "text/plain", "blob-6", vec![]),
                true,
                true,
                Some(vec![AttachmentToolbarAction::Download]),
            ),
        ];

        for (label, node, can_download_blobs, page_readonly, want) in cases {
            let got = resolve_attachment_toolbar_state(&node, can_download_blobs, page_readonly)
                .map(|s| expected_actions(s, page_readonly));
            assert_eq!(got, want, "case `{label}`");
        }
    }
}
