//! Floating selection toolbar for Page-mode `affine:attachment` blocks, matching BlockSuite
//! `0.27.5` `blocks/attachment/src/configs/toolbar.ts`: `Rename` │ `Card view ▾` │ `Replace` │
//! `Download` │ `Caption` │ `⋮ More` (`Copy` … `Duplicate` │ `Reload` │ `Delete`).
//! Touch hosts dock the same bar at the bottom with `44 pt` targets.

use blocksuite_playground_doc::read::{BlockContent, BlockNode};
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    BlockCopyRow, BlockToolbarSubmenu, ChromeIcon, MENU_ICON_SIZE, MENU_ROW_HEIGHT,
    MeasuredOverlayRect, MenuActionVariant, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, TOOLBAR_CHROME_BORDER, TOOLBAR_CHROME_BTN,
    TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_GAP, TOOLBAR_CHROME_HEIGHT, TOOLBAR_CHROME_ICON,
    TOOLBAR_CHROME_OFFSET, TOOLBAR_CHROME_PX, TOOLBAR_MENU_MIN_W, TOOLBAR_SEP_SLOT, TriggerKey,
    append_toolbar_groups, block_copy_rows, chrome_icon, dismiss_submenu_outside,
    embed_toolbar::choice_row, emit, icon, intersect_flow_rect, measured_toolbar_dropdown_body,
    menu_horizontal_separator, menu_row_label_box, mount_measured_dropdown, place_popover,
    toolbar_chrome_container, toolbar_icon_button, toolbar_menu_icon, toolbar_menu_row,
};

/// Width of the `Card view ▾` / `Embed view ▾` dropdown trigger.
const VIEW_TRIGGER_W: f32 = 92.0;

/// Actions offered by the floating `overlay.attachment_toolbar` above a selected `affine:attachment`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentToolbarAction {
    Rename,
    Download,
    CardView,
    EmbedView,
    /// Open the PDF viewer (a canvas double click; the Page toolbar has no button for it).
    OpenViewer,
    Replace,
    Caption,
    Copy,
    CopyAsMarkdown,
    CopyLinkToBlock,
    Duplicate,
    Reload,
    Delete,
}

/// What the toolbar shows for one attachment block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AttachmentToolbarState {
    embed: bool,
    /// `Embed view` is enabled: a PDF with a blob that shows as a card. PDF is the only
    /// format with an embedded view here, so other files keep the item disabled.
    can_embed: bool,
    has_caption: bool,
    /// `Download` shows: the host can save the blob, and the block is no citation.
    download: bool,
    /// `Replace` shows: the host has a file picker.
    replace: bool,
}

fn resolve_attachment_toolbar_state(
    node: &BlockNode,
    can_download_blobs: bool,
    can_pick_files: bool,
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
    let is_pdf = blocksuite_playground_doc::read::is_pdf_attachment(name, mime_type);
    let is_audio = blocksuite_playground_doc::read::is_audio_attachment(name, mime_type);
    let can_embed_audio = is_audio && crate::block_flow::has_audio_playback_host();
    let is_citation = node.props.get("prop:style").and_then(|v| v.as_str()) == Some("citation");
    let has_footnote_identifier = node
        .props
        .get("prop:footnoteIdentifier")
        .is_some_and(|v| !v.is_null() && v.as_str() != Some("") && v.as_bool() != Some(false));
    let has_source = !source_id.is_empty();
    let download = !is_citation && !has_footnote_identifier && can_download_blobs && has_source;
    if page_readonly && !download {
        return None;
    }
    Some(AttachmentToolbarState {
        embed: *embed,
        can_embed: (is_pdf || can_embed_audio) && has_source && !*embed,
        has_caption: !caption.is_empty(),
        download,
        replace: can_pick_files,
    })
}

/// The top-level toolbar items in order. `CardView` stands for the view dropdown trigger.
fn primary_actions(state: AttachmentToolbarState, readonly: bool) -> Vec<AttachmentToolbarAction> {
    use AttachmentToolbarAction as A;
    if readonly {
        return state.download.then_some(A::Download).into_iter().collect();
    }
    let mut out = vec![A::Rename, A::CardView];
    if state.replace {
        out.push(A::Replace);
    }
    if state.download {
        out.push(A::Download);
    }
    out.push(A::Caption);
    out
}

impl Overlays {
    pub(super) fn render_attachment_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.attachment_toolbar_rect = None;
        match self.render_attachment_toolbar_parts(scene, palette, cx) {
            Some(out) => out,
            None => {
                if matches!(
                    self.block_submenu,
                    Some(
                        BlockToolbarSubmenu::AttachmentView(_)
                            | BlockToolbarSubmenu::AttachmentMore(_)
                    )
                ) {
                    self.close_block_submenu();
                }
                Vec::new()
            }
        }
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
        let block_world = scene.layout.block(block_id)?.rect();
        if !scene.anchor_visible(&block_world) {
            return None;
        }
        let state = resolve_attachment_toolbar_state(
            scene.snapshot.block(block_id)?,
            scene.can_download_blobs,
            self.keyboard_toolbar.capabilities.can_pick_attachments,
            scene.page_readonly,
        )?;
        let readonly = scene.page_readonly;
        let actions = primary_actions(state, readonly);

        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let vp = scene.popover_viewport();
        let btn = if touch { 44.0 } else { TOOLBAR_CHROME_BTN };
        let group_gap = if touch || vp.w < 460.0 {
            2.0
        } else {
            TOOLBAR_CHROME_GAP
        };
        let sep_w = TOOLBAR_SEP_SLOT;
        if matches!(
            &self.block_submenu,
            Some(
                BlockToolbarSubmenu::AttachmentView(id) | BlockToolbarSubmenu::AttachmentMore(id)
            ) if id == block_id
        ) {
            self.dismiss_hidden_block_submenu();
        }
        let is_open = |submenu: fn(String) -> BlockToolbarSubmenu| {
            self.block_submenu.as_ref() == Some(&submenu(block_id.to_string()))
        };
        let view_open = !readonly && is_open(BlockToolbarSubmenu::AttachmentView);
        let more_open = !readonly && is_open(BlockToolbarSubmenu::AttachmentMore);

        let item_w = |action| match action {
            AttachmentToolbarAction::CardView => VIEW_TRIGGER_W,
            _ => btn,
        };
        let pinned = if readonly {
            0.0
        } else {
            btn + sep_w + 2.0 * group_gap
        };
        let groups = actions.len();
        let strip_w = actions.iter().map(|a| item_w(*a)).sum::<f32>()
            + groups.saturating_sub(1) as f32 * (sep_w + 2.0 * group_gap);
        let chrome_x = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let width = (strip_w + pinned + chrome_x).min(max_w).round();
        let height = btn.max(TOOLBAR_CHROME_HEIGHT) + 2.0 * TOOLBAR_CHROME_BORDER;
        let rect = if touch {
            super::helpers::place_touch_docked_toolbar(vp, width, height)
        } else {
            place_popover(
                scene.world_to_screen(&block_world),
                (width, height),
                vp,
                Placement::AboveStart,
                scene.direction,
                TOOLBAR_CHROME_OFFSET,
                POPOVER_EDGE_MARGIN,
            )
            .rect
        };
        self.attachment_toolbar_rect = Some(rect);

        let strip_vis_w = (width - chrome_x - pinned).max(1.0);
        let strip_vis_h = height - 2.0 * TOOLBAR_CHROME_BORDER;
        let bar_clip = intersect_flow_rect(rect, vp);

        let event = |action| OverlayEvent::AttachmentToolbarAction {
            block_id: block_id.to_string(),
            action,
        };
        let mut cursor_x = rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;
        let btn_y = rect.y + (height - btn) * 0.5;
        let mut strip_groups = Vec::with_capacity(groups);
        for action in actions {
            let anchor = FlowRect::new(cursor_x, btn_y, item_w(action), btn);
            cursor_x += anchor.w + sep_w + 2.0 * group_gap;
            let glyph = |kind| chrome_icon(kind, TOOLBAR_CHROME_ICON, palette.icon);
            let (id, snap, label, content) = match action {
                AttachmentToolbarAction::CardView => {
                    strip_groups.push(vec![self.render_attachment_view_trigger(
                        block_id,
                        state.embed,
                        view_open,
                        btn,
                        scene.locale,
                        scene.pane_origin,
                        bar_clip,
                        palette,
                        cx,
                    )]);
                    continue;
                }
                AttachmentToolbarAction::Rename => (
                    "att-tb-rename",
                    ui::snap_id!("overlay.attachment_toolbar.rename"),
                    Key::EditorCommonRename.t(scene.locale),
                    glyph(ChromeIcon::Edit),
                ),
                AttachmentToolbarAction::Replace => (
                    "att-tb-replace",
                    ui::snap_id!("overlay.attachment_toolbar.replace"),
                    Key::EditorAttachmentToolbarReplace.t(scene.locale),
                    icon(
                        ui_tokens::icons::REPLACE.name,
                        TOOLBAR_CHROME_ICON,
                        palette.icon,
                    )
                    .into_any_element(),
                ),
                AttachmentToolbarAction::Download => (
                    "att-tb-download",
                    ui::snap_id!("overlay.attachment_toolbar.download"),
                    Key::EditorCommonDownload.t(scene.locale),
                    glyph(ChromeIcon::Download),
                ),
                _ => (
                    "att-tb-caption",
                    ui::snap_id!("overlay.attachment_toolbar.caption"),
                    Key::EditorCommonCaption.t(scene.locale),
                    glyph(ChromeIcon::Caption),
                ),
            };
            strip_groups.push(vec![toolbar_icon_button(
                id,
                snap,
                ui::snap_id!("overlay.attachment_toolbar"),
                label,
                anchor,
                false,
                true,
                content,
                event(action),
                palette,
                cx,
            )]);
        }

        let strip = self.scroll_toolbar(
            "attachment",
            (strip_vis_w, strip_vis_h),
            strip_w,
            scene.direction.is_rtl(),
            append_toolbar_groups(
                div().flex().items_center().gap(px(group_gap)),
                strip_groups,
                palette,
            ),
            cx,
        );
        let mut bar = toolbar_chrome_container(
            "attachment-toolbar",
            rect,
            1.0,
            true,
            ui::snap_id!("overlay.attachment_toolbar"),
            palette,
        )
        .gap(px(group_gap))
        .child(strip);
        if !readonly {
            let more_ink = if more_open {
                palette.brand
            } else {
                palette.icon
            };
            bar = bar
                .child(super::toolbar_separator(palette))
                .child(self.trigger_bounds.probe(
                    TriggerKey::ToolbarButton("attachment", "att-tb-more"),
                    scene.pane_origin,
                    bar_clip,
                    toolbar_icon_button(
                        "att-tb-more",
                        ui::snap_id!("overlay.attachment_toolbar.more"),
                        ui::snap_id!("overlay.attachment_toolbar"),
                        Key::EditorCommonMore.t(scene.locale),
                        FlowRect::new(rect.right() - pinned, btn_y, btn, btn),
                        more_open,
                        true,
                        chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                        OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::AttachmentMore(
                            block_id.to_string(),
                        )),
                        palette,
                        cx,
                    ),
                ));
        }
        let mut out = vec![bar.into_any_element()];
        if view_open {
            if let Some(el) =
                self.render_attachment_view_menu(scene, rect, block_id, state, palette, cx)
            {
                out.push(el);
            }
        } else if more_open
            && let Some(el) = self.render_attachment_more_menu(scene, rect, block_id, palette, cx)
        {
            out.push(el);
        }
        Some(out)
    }

    /// The `Card view ▾` / `Embed view ▾` trigger (`affine-view-dropdown-menu`).
    #[allow(clippy::too_many_arguments)]
    fn render_attachment_view_trigger<V: OverlayHost>(
        &mut self,
        block_id: &str,
        embed: bool,
        open: bool,
        btn: f32,
        locale: Locale,
        pane_origin: ui::Point<ui::Pixels>,
        clip_pane: Option<FlowRect>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let label = if embed {
            Key::EditorCommonEmbedView
        } else {
            Key::EditorCommonCardView
        }
        .t(locale);
        let ink = if open {
            palette.brand
        } else {
            palette.text_primary
        };
        let hover = palette.hover;
        let toggle =
            OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::AttachmentView(block_id.into()));
        let trigger = div()
            .id("att-tb-view")
            .flex_none()
            .w(px(VIEW_TRIGGER_W))
            .h(px(btn))
            .px(px(6.0))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |_: &ClickEvent| toggle.clone()))
            .snapshot(
                ui::snap_id!("overlay.attachment_toolbar.view"),
                Some(ui::snap_id!("overlay.attachment_toolbar")),
            )
            .snapshot_focused(open)
            .snapshot_text(label)
            .child(label)
            .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, ink))
            .into_any_element();
        self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("attachment", "att-tb-view"),
            pane_origin,
            clip_pane,
            trigger,
        )
    }

    /// The view dropdown: `Card view` and `Embed view`, the current one selected. A row that
    /// cannot run (the current view, or `Embed view` for a file without an embedded view)
    /// is disabled, as `attachmentViewDropdownMenu` disables it.
    #[allow(clippy::too_many_arguments)]
    fn render_attachment_view_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        rect: FlowRect,
        block_id: &str,
        state: AttachmentToolbarState,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("attachment", "att-tb-view"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
        let vp = scene.popover_viewport();
        let rows = [
            (
                "card",
                Key::EditorCommonCardView.t(scene.locale),
                !state.embed,
                state.embed,
                AttachmentToolbarAction::CardView,
            ),
            (
                "embed",
                Key::EditorCommonEmbedView.t(scene.locale),
                state.embed,
                state.can_embed,
                AttachmentToolbarAction::EmbedView,
            ),
        ];
        let mut panel = measured_toolbar_dropdown_body(
            "attachment-view-menu",
            TOOLBAR_MENU_MIN_W,
            vp,
            1.0,
            true,
            ui::snap_id!("overlay.attachment_toolbar.view_menu"),
            ui::snap_id!("overlay.attachment_toolbar"),
            palette,
        );
        let disabled_ink = palette
            .theme
            .css_var("--affine-text-disable-color")
            .unwrap_or(palette.placeholder);
        for (suffix, label, selected, enabled, action) in rows {
            let snap = ui::snap_id!("overlay.attachment_toolbar.view.{suffix}");
            let row = if enabled {
                choice_row(
                    format!("att-view-{suffix}"),
                    snap,
                    ui::snap_id!("overlay.attachment_toolbar.view_menu"),
                    label,
                    selected,
                    OverlayEvent::AttachmentToolbarAction {
                        block_id: block_id.to_string(),
                        action,
                    },
                    palette,
                    cx,
                )
            } else {
                // `editor-menu-action[disabled]`: dimmed, no hover and no click.
                div()
                    .id(SharedString::from(format!("att-view-{suffix}")))
                    .flex_none()
                    .h(px(MENU_ROW_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(TYPOGRAPHY.font_sm_px))
                    .whitespace_nowrap()
                    .text_color(disabled_ink)
                    .when(selected, |el| el.bg(palette.hover))
                    .snapshot(
                        snap,
                        Some(ui::snap_id!("overlay.attachment_toolbar.view_menu")),
                    )
                    .snapshot_focused(selected)
                    .snapshot_text(label)
                    .child(menu_row_label_box(label))
                    .into_any_element()
            };
            panel = panel.child(row);
        }
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, rect, cx),
            trigger,
            TOOLBAR_MENU_MIN_W,
            vp,
            scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }

    /// The `More` menu: the block clipboard rows, `Reload`, then `Delete`, each group split
    /// by a separator as BlockSuite `0.27.5` `attachment/configs/toolbar.ts` places them.
    fn render_attachment_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        rect: FlowRect,
        block_id: &str,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("attachment", "att-tb-more"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
        let vp = scene.popover_viewport();
        let rows = block_copy_rows(scene);
        let event = |action| OverlayEvent::AttachmentToolbarAction {
            block_id: block_id.to_string(),
            action,
        };
        let mut panel = measured_toolbar_dropdown_body(
            "attachment-more-menu",
            TOOLBAR_MENU_MIN_W,
            vp,
            1.0,
            true,
            ui::snap_id!("overlay.attachment_toolbar.more_menu"),
            ui::snap_id!("overlay.attachment_toolbar"),
            palette,
        );
        for row in rows {
            let (suffix, label, icon_name) = row.label(scene.locale);
            let action = match row {
                BlockCopyRow::Copy => AttachmentToolbarAction::Copy,
                BlockCopyRow::CopyAsMarkdown => AttachmentToolbarAction::CopyAsMarkdown,
                BlockCopyRow::CopyLinkToBlock => AttachmentToolbarAction::CopyLinkToBlock,
                BlockCopyRow::Duplicate => AttachmentToolbarAction::Duplicate,
            };
            panel = panel.child(toolbar_menu_row(
                format!("att-more-{suffix}"),
                ui::snap_id!("overlay.attachment_toolbar.more.{suffix}"),
                ui::snap_id!("overlay.attachment_toolbar.more_menu"),
                label,
                icon(icon_name, MENU_ICON_SIZE, palette.icon).into_any_element(),
                false,
                MenuActionVariant::Normal,
                true,
                event(action),
                palette,
                cx,
            ));
        }
        for (suffix, label, icon_def, variant, action) in [
            (
                "reload",
                Key::EditorCommonReload.t(scene.locale),
                &ui_tokens::icons::RESET,
                MenuActionVariant::Normal,
                AttachmentToolbarAction::Reload,
            ),
            (
                "delete",
                Key::EditorCommonDelete.t(scene.locale),
                &ui_tokens::icons::DELETE,
                MenuActionVariant::Destructive,
                AttachmentToolbarAction::Delete,
            ),
        ] {
            if action == AttachmentToolbarAction::Reload && !scene.can_reload_attachment {
                continue;
            }
            panel = panel
                .child(menu_horizontal_separator(palette))
                .child(toolbar_menu_row(
                    format!("att-more-{suffix}"),
                    ui::snap_id!("overlay.attachment_toolbar.more.{suffix}"),
                    ui::snap_id!("overlay.attachment_toolbar.more_menu"),
                    label,
                    toolbar_menu_icon(icon_def, variant, palette),
                    false,
                    variant,
                    true,
                    event(action),
                    palette,
                    cx,
                ));
        }
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, rect, cx),
            trigger,
            TOOLBAR_MENU_MIN_W,
            vp,
            scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{BlockContent, BlockNode};
    use serde_json::json;

    use super::{AttachmentToolbarAction as A, primary_actions, resolve_attachment_toolbar_state};

    fn attachment_node(
        name: &str,
        mime_type: &str,
        source_id: &str,
        embed: bool,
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
                embed,
            },
            props: props
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect::<BTreeMap<_, _>>(),
            children: Vec::new(),
        }
    }

    #[test]
    fn attachment_toolbar_menu_icons_resolve_non_empty_svgs() {
        for def in [&ui_tokens::icons::RESET, &ui_tokens::icons::DELETE] {
            let resolved = ui_tokens::icon_by_name(def.name).map(|d| d.svg);
            assert!(
                resolved.is_some_and(|svg| svg.contains("<svg")),
                "{}",
                def.name
            );
        }
    }

    #[test]
    fn attachment_toolbar_items_and_view_menu_match_block_metadata() {
        // (case, node, can download, can pick files, readonly, primary items, embed enabled)
        let cases = [
            (
                "regular file",
                attachment_node("notes.zip", "application/zip", "blob-1", false, vec![]),
                true,
                true,
                false,
                Some(vec![
                    A::Rename,
                    A::CardView,
                    A::Replace,
                    A::Download,
                    A::Caption,
                ]),
                false,
            ),
            (
                "pdf card keeps rename and download and enables embed view",
                attachment_node("spec.pdf", "application/pdf", "blob-pdf", false, vec![]),
                true,
                true,
                false,
                Some(vec![
                    A::Rename,
                    A::CardView,
                    A::Replace,
                    A::Download,
                    A::Caption,
                ]),
                true,
            ),
            (
                "embedded pdf disables embed view",
                attachment_node("spec.pdf", "application/pdf", "blob-pdf", true, vec![]),
                true,
                true,
                false,
                Some(vec![
                    A::Rename,
                    A::CardView,
                    A::Replace,
                    A::Download,
                    A::Caption,
                ]),
                false,
            ),
            (
                "pdf without blob cannot embed or download",
                attachment_node("spec.pdf", "application/pdf", "", false, vec![]),
                true,
                true,
                false,
                Some(vec![A::Rename, A::CardView, A::Replace, A::Caption]),
                false,
            ),
            (
                "host without file picker hides replace",
                attachment_node("a.txt", "text/plain", "blob-2", false, vec![]),
                false,
                false,
                false,
                Some(vec![A::Rename, A::CardView, A::Caption]),
                false,
            ),
            (
                "citation hides download",
                attachment_node(
                    "paper.bib",
                    "text/plain",
                    "blob-3",
                    false,
                    vec![("prop:style", json!("citation"))],
                ),
                true,
                true,
                false,
                Some(vec![A::Rename, A::CardView, A::Replace, A::Caption]),
                false,
            ),
            (
                "footnote identifier hides download, null keeps it",
                attachment_node(
                    "ref.txt",
                    "text/plain",
                    "blob-4",
                    false,
                    vec![("prop:footnoteIdentifier", json!("1"))],
                ),
                true,
                true,
                false,
                Some(vec![A::Rename, A::CardView, A::Replace, A::Caption]),
                false,
            ),
            (
                "readonly keeps download only",
                attachment_node("doc.pdf", "application/pdf", "blob-5", true, vec![]),
                true,
                true,
                true,
                Some(vec![A::Download]),
                false,
            ),
            (
                "readonly citation shows no toolbar",
                attachment_node(
                    "cite.txt",
                    "text/plain",
                    "blob-6",
                    false,
                    vec![("prop:style", json!("citation"))],
                ),
                true,
                true,
                true,
                None,
                false,
            ),
        ];
        for (label, node, can_download, can_pick, readonly, want, embed_enabled) in cases {
            let state = resolve_attachment_toolbar_state(&node, can_download, can_pick, readonly);
            assert_eq!(
                state.map(|s| primary_actions(s, readonly)),
                want,
                "case `{label}`"
            );
            assert_eq!(
                state.is_some_and(|s| s.can_embed),
                embed_enabled,
                "case `{label}`"
            );
        }
    }
}
