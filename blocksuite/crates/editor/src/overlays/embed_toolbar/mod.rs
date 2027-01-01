//! Floating selection toolbar for `affine:embed-linked-doc`, `affine:embed-synced-doc`,
//! external embed blocks (YouTube / Figma / GitHub / Loom / Web / Iframe / Html), and
//! Page-mode `affine:surface-ref` blocks (`surface_ref`), built on the shared `ToolbarChrome`.

mod card_edit;
mod choice_row;
pub(super) use choice_row::choice_row;
mod menus;
mod more_menu;

pub use card_edit::{CardAliasEdit, CardAliasField};
mod surface_ref;

use blocksuite_playground_doc::read::{BlockContent, ExternalEmbedKind};
use ui::{AnyElement, Context, div, prelude::*, px};

use crate::{i18n::Key, theme::Palette};

use super::{
    bookmark_toolbar::{CARD_STYLE_MENU_SIZE, card_style_options},
    link_popup::{
        OpenDocMenuConfig, OpenTarget, render_open_doc_dropdown, render_open_doc_single_button,
        render_open_doc_split_button,
    },
    *,
};

/// Actions offered by `overlay.embed_toolbar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbedToolbarAction {
    Open,
    ToggleOpenMenu,
    OpenViewMenu,
    OpenInNewTab,
    OpenInSplitView,
    OpenInCenterPeek,
    ConvertToInline,
    ConvertToCard,
    ConvertToEmbed,
    SetStyle(BookmarkCardStyle),
    Caption,
    /// Copy the card's link: the document URL of a linked or synced doc, else the embed URL.
    CopyLink,
    /// Edit the card title and description.
    Edit,
    Copy,
    CopyAsMarkdown,
    CopyLinkToBlock,
    /// Copy the `?mode=edgeless` link to the whiteboard element of an `affine:surface-ref`.
    CopyOriginalLink,
    Duplicate,
    Reload,
    Delete,
}

impl Overlays {
    pub(super) fn render_embed_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.embed_toolbar_rect = None;
        let close_if_embed = |overlays: &mut Overlays| {
            if matches!(
                overlays.block_submenu,
                Some(
                    BlockToolbarSubmenu::EmbedView(_)
                        | BlockToolbarSubmenu::EmbedStyle(_)
                        | BlockToolbarSubmenu::EmbedMore(_)
                )
            ) {
                overlays.close_block_submenu();
            }
        };
        if scene.page_readonly {
            close_if_embed(self);
            return Vec::new();
        }
        // A desktop hover over a Page surface reference shows its toolbar without a selection.
        let hovered = (scene.screen_transform.is_none())
            .then(|| self.surface_ref_hover.active_target().cloned())
            .flatten();
        let Some(block_id) = scene.selected_embed_block.map(str::to_owned).or(hovered) else {
            close_if_embed(self);
            return Vec::new();
        };
        let block_id = block_id.as_str();
        if self
            .bookmark_prompt()
            .is_some_and(|p| p.block_id == block_id)
        {
            close_if_embed(self);
            return Vec::new();
        }
        let Some(flow_block) = scene.layout.block(block_id) else {
            close_if_embed(self);
            return Vec::new();
        };
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            close_if_embed(self);
            return Vec::new();
        }
        let Some(node) = scene.snapshot.block(block_id) else {
            close_if_embed(self);
            return Vec::new();
        };
        if let BlockContent::SurfaceRef {
            reference, caption, ..
        } = &node.content
        {
            return self.render_surface_ref_toolbar(
                scene,
                block_id,
                block_world,
                reference,
                !caption.is_empty(),
                palette,
                cx,
            );
        }

        let (kind_tag, preview_label, target_page_id, has_caption, has_style) = match &node.content
        {
            BlockContent::EmbedLinkedDoc {
                page_id, caption, ..
            } => {
                let title = if !flow_block.body.plain.is_empty() {
                    flow_block.body.plain.to_string()
                } else {
                    node.props
                        .get("prop:title")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(Key::EditorCommonUntitled.t(scene.locale))
                        .to_string()
                };
                (
                    "linked",
                    title,
                    Some(page_id.as_str()),
                    !caption.is_empty(),
                    true,
                )
            }
            BlockContent::EmbedSyncedDoc { page_id, caption } => (
                "synced",
                String::new(),
                Some(page_id.as_str()),
                !caption.is_empty(),
                false,
            ),
            BlockContent::ExternalEmbed {
                kind, url, caption, ..
            } => (
                "external",
                if *kind == ExternalEmbedKind::Iframe {
                    String::new()
                } else {
                    hostname_preview(url)
                },
                None,
                !caption.is_empty(),
                false,
            ),
            _ => {
                close_if_embed(self);
                return Vec::new();
            }
        };
        // AFFiNE linkable card actions: `Copy link` and `Edit` on linked docs and on card
        // embeds, `Copy link` alone on synced docs, `Copy original link` on an iframe.
        let copy_link = Key::EditorCommonCopyLink.t(scene.locale);
        let copy_original = Key::EditorCommonCopyOriginalLink.t(scene.locale);
        let (copy_link_label, has_edit) = match &node.content {
            BlockContent::EmbedLinkedDoc { .. } => (Some(copy_link), true),
            BlockContent::EmbedSyncedDoc { .. } => (Some(copy_link), false),
            BlockContent::ExternalEmbed { kind, url, .. } => match kind {
                ExternalEmbedKind::Youtube
                | ExternalEmbedKind::Figma
                | ExternalEmbedKind::Github
                | ExternalEmbedKind::Loom => (Some(copy_link), true),
                ExternalEmbedKind::Iframe if !url.is_empty() => (Some(copy_original), false),
                _ => (None, false),
            },
            _ => (None, false),
        };
        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let (copy_link_label, has_edit) = if touch {
            (None, false)
        } else {
            (copy_link_label, has_edit)
        };
        let link_count = usize::from(copy_link_label.is_some()) + usize::from(has_edit);
        let target_mode = node
            .props
            .get("prop:params")
            .and_then(|v| v.get("mode"))
            .and_then(|v| v.as_str());

        let current_style =
            BookmarkCardStyle::from_wire(node.props.get("prop:style").and_then(|v| v.as_str()));
        let vp = scene.popover_viewport();
        let btn = if touch { 44.0 } else { TOOLBAR_CHROME_BTN };
        let group_gap = if touch || vp.w < 460.0 {
            2.0
        } else {
            TOOLBAR_CHROME_GAP
        };
        let sep_w = TOOLBAR_SEP_SLOT;

        let is_iframe_open = matches!(
            &node.content,
            BlockContent::ExternalEmbed {
                kind: ExternalEmbedKind::Iframe,
                url,
                ..
            } if !url.trim().is_empty()
        );
        let desktop_open_menu = super::link_popup::desktop_open_menu_active(self, scene);
        let hide_open = (kind_tag == "external" && !is_iframe_open)
            || (kind_tag == "synced" && scene.screen_transform.is_some());
        let raw_view_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedView(id)) if id == block_id
        );
        let open_menu_open = !hide_open
            && !is_iframe_open
            && desktop_open_menu
            && raw_view_open
            && super::link_popup::embed_open_menu_flag(self, block_id);
        if !raw_view_open || hide_open || !desktop_open_menu {
            super::link_popup::clear_embed_open_menu_if_not(self, None);
        }
        if !open_menu_open
            && matches!(
                &self.block_submenu,
                Some(
                    BlockToolbarSubmenu::EmbedView(id)
                        | BlockToolbarSubmenu::EmbedStyle(id)
                        | BlockToolbarSubmenu::EmbedMore(id)
                ) if id == block_id
            )
        {
            self.dismiss_hidden_block_submenu();
        }
        let view_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedView(id)) if id == block_id
        ) && !open_menu_open;
        let style_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedStyle(id)) if id == block_id
        );
        let more_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedMore(id)) if id == block_id
        );

        let view_label = if kind_tag == "linked" {
            Key::EditorCommonCardView
        } else {
            Key::EditorCommonEmbedView
        }
        .t(scene.locale);
        let preview_w = if preview_label.is_empty() {
            0.0
        } else {
            (preview_label.chars().count() as f32 * 6.8 + 16.0).clamp(60.0, 140.0)
        };
        let open_w = if hide_open {
            0.0
        } else if is_iframe_open {
            btn
        } else if desktop_open_menu {
            OpenTarget::Doc.split_width()
        } else {
            OpenTarget::Doc.button_width()
        };
        let view_w = 88.0_f32;
        let style_w = if has_style { btn } else { 0.0 };

        let mut group_count = 0usize;
        let mut items_total = 0.0_f32;
        let mut add_group = |w: f32| {
            group_count += 1;
            items_total += w;
        };
        if open_w > 0.0 {
            add_group(open_w);
        }
        if preview_w > 0.0 {
            add_group(preview_w);
        }
        if link_count > 0 {
            add_group(link_count as f32 * btn + (link_count - 1) as f32 * group_gap);
        }
        add_group(view_w);
        if style_w > 0.0 {
            add_group(style_w);
        }
        add_group(btn); // caption
        add_group(btn); // more

        let seps = group_count.saturating_sub(1);
        let slots = group_count + seps;
        let inner_w =
            items_total + seps as f32 * sep_w + slots.saturating_sub(1) as f32 * group_gap;
        let chrome_x = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let width = (inner_w + chrome_x).min(max_w).round();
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
        self.embed_toolbar_rect = Some(rect);
        let pinned = btn + sep_w + 2.0 * group_gap;
        let strip_vis_w = (width - chrome_x - pinned).max(1.0);
        let strip_vis_h = height - 2.0 * TOOLBAR_CHROME_BORDER;
        let bar_clip = intersect_flow_rect(rect, vp);
        let (_, allow_split, _) = super::link_popup::desktop_open_items_available(self, scene);
        let split_probe =
            open_menu_open.then(|| super::link_popup::viewport_split_probe(self, allow_split));
        let open_btn_measure = (open_w > 0.0 && !is_iframe_open && desktop_open_menu)
            .then(|| self.toolbar_bounds.measure("embed-tb-open", open_menu_open));
        let embed_same_doc = target_page_id.is_some_and(|page_id| {
            super::link_popup::is_same_open_doc(scene, page_id, target_mode)
        });
        let btn_y = rect.y + (height - btn) * 0.5;
        let menu_ctx = menus::EmbedToolbarMenuCtx {
            scene,
            block_id,
            rect,
            vp,
            bar_clip,
            btn,
            btn_y,
            group_gap,
            sep_w,
            palette,
        };
        let open_dropdown_built = if open_menu_open && target_page_id.is_some() {
            Some(self.render_embed_open_dropdown(&menu_ctx, embed_same_doc, cx))
        } else {
            None
        };

        let mut groups: Vec<Vec<AnyElement>> = Vec::new();
        let mut cursor_x = rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;

        if open_w > 0.0 {
            let el = if is_iframe_open {
                toolbar_icon_button(
                    "embed-tb-open",
                    ui::snap_id!("overlay.embed_toolbar.open"),
                    ui::snap_id!("overlay.embed_toolbar"),
                    Key::EditorEmbedToolbarOriginal.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    false,
                    true,
                    chrome_icon(ChromeIcon::OpenInNew, TOOLBAR_CHROME_ICON, palette.icon),
                    OverlayEvent::EmbedToolbarAction {
                        block_id: block_id.to_string(),
                        action: EmbedToolbarAction::Open,
                    },
                    palette,
                    cx,
                )
            } else {
                Self::render_embed_open_button(
                    &menu_ctx,
                    embed_same_doc,
                    open_menu_open,
                    open_btn_measure,
                    cx,
                )
            };
            groups.push(vec![el]);
            cursor_x += open_w + group_gap + sep_w + group_gap;
        }

        if preview_w > 0.0 {
            let el = Self::render_embed_preview_button(
                &menu_ctx,
                kind_tag,
                preview_label,
                preview_w,
                cx,
            );
            groups.push(vec![el]);
            cursor_x += preview_w + group_gap + sep_w + group_gap;
        }

        if link_count > 0 {
            let link_group = Self::render_embed_link_group(
                &menu_ctx,
                copy_link_label,
                has_edit,
                link_count,
                &mut cursor_x,
                cx,
            );
            groups.push(link_group);
            cursor_x += sep_w + group_gap;
        }

        let more = self.render_embed_trailing_controls(
            &menu_ctx,
            &mut groups,
            menus::EmbedTrailingControls {
                open_menu_open,
                view_open,
                style_open,
                more_open,
                has_style,
                has_caption,
                view_label,
                view_w,
                style_w,
            },
            &mut cursor_x,
            cx,
        );

        let strip = self.scroll_toolbar(
            "embed",
            (strip_vis_w, strip_vis_h),
            inner_w - pinned,
            scene.direction.is_rtl(),
            append_toolbar_groups(
                div().flex().items_center().gap(px(group_gap)),
                groups,
                palette,
            ),
            cx,
        );
        let bar = toolbar_chrome_container(
            "embed-toolbar",
            rect,
            1.0,
            true,
            ui::snap_id!("overlay.embed_toolbar"),
            palette,
        )
        .child(self.toolbar_bounds.measure("embed", open_menu_open))
        .when_some(split_probe, |el, probe| el.child(probe))
        .gap(px(group_gap))
        .child(strip)
        .child(super::toolbar_separator(palette))
        .child(more);
        let mut out = vec![bar.into_any_element()];

        if let Some((menu_rect, panel)) = open_dropdown_built {
            self.block_submenu_measure
                .set(MeasuredOverlayRect::Visible(menu_rect));
            out.push(panel);
        } else if view_open {
            if let Some(el) = self.render_embed_view_menu(&menu_ctx, &node.content, kind_tag, cx) {
                out.push(el);
            }
        } else if style_open {
            if let Some(el) = self.render_embed_style_menu(&menu_ctx, current_style, cx) {
                out.push(el);
            }
        } else if more_open
            && let Some(el) = self.render_embed_more_menu(scene, rect, block_id, palette, cx)
        {
            out.push(el);
        }

        out
    }
}
