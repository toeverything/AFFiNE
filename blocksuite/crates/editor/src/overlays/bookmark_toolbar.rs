//! Floating / bottom-docked selection toolbar for `affine:bookmark` blocks
//! (`overlay.bookmark_toolbar`): `Open`, `Copy link`, `Edit`, view switcher (`Inline` / active
//! `Card` / conditional `Embed`), Page-mode card style (`Horizontal` / `List`), `Caption`, and
//! the `Copy` / `Copy as Markdown` / `Copy link to block` / `Duplicate` / `Delete` menu, aligned
//! with BlockSuite `0.27.5` `bookmark/configs/toolbar.ts` and the AFFiNE linkable card actions.

use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};
use ui_kit::polychrome_svg::{schedule_dropped_polychrome_svgs, svg_render_image_at_scale};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    BlockCopyRow, BlockToolbarSubmenu, ChromeIcon, MENU_ICON_SIZE, MENU_PADDING,
    MeasuredOverlayRect, MenuActionVariant, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, TOOLBAR_CHROME_BORDER, TOOLBAR_CHROME_BTN,
    TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_GAP, TOOLBAR_CHROME_HEIGHT, TOOLBAR_CHROME_ICON,
    TOOLBAR_CHROME_OFFSET, TOOLBAR_CHROME_PX, TOOLBAR_MENU_MIN_W, TOOLBAR_SEP_SLOT, TriggerKey,
    append_toolbar_groups, block_copy_rows, chrome_icon, chrome_link_color,
    dismiss_submenu_outside, embed_toolbar::choice_row, embed_view_kind_for_url, emit_val,
    hostname_preview, icon, intersect_flow_rect, measured_toolbar_dropdown_body,
    menu_horizontal_separator, mount_measured_dropdown, place_popover, toolbar_chrome_container,
    toolbar_icon_button, toolbar_menu_icon, toolbar_menu_row,
};

/// Card visual style for `affine:bookmark` (`prop:style`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookmarkCardStyle {
    Horizontal,
    List,
    Vertical,
    Cube,
}

impl BookmarkCardStyle {
    pub const ALL: [Self; 4] = [Self::Horizontal, Self::List, Self::Vertical, Self::Cube];
    pub const PAGE_STYLES: [Self; 2] = [Self::Horizontal, Self::List];

    pub const fn wire_value(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::List => "list",
            Self::Vertical => "vertical",
            Self::Cube => "cube",
        }
    }

    pub const fn label(self) -> Key {
        match self {
            Self::Horizontal => Key::EditorBookmarkToolbarStyleWide,
            Self::List => Key::EditorBookmarkToolbarStyleCompact,
            Self::Vertical => Key::EditorBookmarkToolbarStyleVertical,
            Self::Cube => Key::EditorBookmarkToolbarStyleCube,
        }
    }

    pub fn from_wire(raw: Option<&str>) -> Self {
        match raw.unwrap_or("horizontal") {
            "list" => Self::List,
            "vertical" => Self::Vertical,
            "cube" => Self::Cube,
            _ => Self::Horizontal,
        }
    }

    /// Toggle between Page-mode bookmark styles (`horizontal` <-> `list`, matching JS
    /// `bookmark/configs/toolbar.ts:248-255` which filters out Edgeless-only `vertical`/`cube`).
    pub const fn next_in_page(self) -> Self {
        match self {
            Self::Horizontal => Self::List,
            Self::List | Self::Vertical | Self::Cube => Self::Horizontal,
        }
    }
}

/// Actions offered by `overlay.bookmark_toolbar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookmarkToolbarAction {
    Open,
    /// Copy the bookmark URL.
    CopyLink,
    /// Edit the bookmark URL.
    Edit,
    /// Edit the card title and description.
    EditDescription,
    /// Copy the bookmark URL from the touch toolbar.
    Copy,
    CopyBlock,
    CopyAsMarkdown,
    CopyLinkToBlock,
    ConvertToInline,
    ConvertToEmbed,
    SetStyle(BookmarkCardStyle),
    Caption,
    Reload,
    Duplicate,
    Delete,
}

impl Overlays {
    pub(super) fn render_bookmark_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.bookmark_toolbar_rect = None;
        let close_if_bookmark = |overlays: &mut Overlays| {
            if matches!(
                overlays.block_submenu,
                Some(
                    BlockToolbarSubmenu::BookmarkView(_)
                        | BlockToolbarSubmenu::BookmarkStyle(_)
                        | BlockToolbarSubmenu::BookmarkMore(_)
                )
            ) {
                overlays.close_block_submenu();
            }
        };
        if scene.page_readonly {
            close_if_bookmark(self);
            return Vec::new();
        }
        let Some(block_id) = scene.selected_bookmark_block else {
            close_if_bookmark(self);
            return Vec::new();
        };
        if self
            .bookmark_prompt()
            .is_some_and(|p| p.block_id == block_id)
        {
            close_if_bookmark(self);
            return Vec::new();
        }
        let Some(flow_block) = scene.layout.block(block_id) else {
            close_if_bookmark(self);
            return Vec::new();
        };
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            close_if_bookmark(self);
            return Vec::new();
        }
        let Some(node) = scene.snapshot.block(block_id) else {
            close_if_bookmark(self);
            return Vec::new();
        };
        let url = match &node.content {
            BlockContent::Bookmark { url, .. } => url.as_str(),
            _ => {
                close_if_bookmark(self);
                return Vec::new();
            }
        };
        let can_embed = embed_view_kind_for_url(url).is_some();
        let current_style =
            BookmarkCardStyle::from_wire(node.props.get("prop:style").and_then(|v| v.as_str()));
        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let vp = scene.popover_viewport();
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let link_group_w = 2.0 * TOOLBAR_CHROME_BTN + TOOLBAR_CHROME_GAP;
        let link_group_slot = link_group_w + TOOLBAR_SEP_SLOT + 2.0 * TOOLBAR_CHROME_GAP;
        let desktop_raw = link_group_slot + if can_embed { 430.0_f32 } else { 382.0_f32 };
        let hover_bg = palette.hover;

        if touch || max_w < desktop_raw {
            close_if_bookmark(self);
            return self.render_bookmark_touch_bar(
                scene,
                palette,
                block_id,
                can_embed,
                current_style,
                touch,
                block_world,
                cx,
            );
        }

        // Desktop `ToolbarChrome`:
        // [hostname preview] │ Copy link, Edit │ Card view ▾ │ Card style │ Caption │ ⋮ More
        let block_id_owned = block_id.to_string();
        let host = hostname_preview(url);
        let btn = TOOLBAR_CHROME_BTN;
        let group_gap = TOOLBAR_CHROME_GAP;
        let sep_w = TOOLBAR_SEP_SLOT;
        let preview_w = (host.chars().count() as f32 * 6.8 + 16.0).clamp(60.0, 140.0);
        let view_w = 88.0_f32;
        let style_w = btn;

        if matches!(
            &self.block_submenu,
            Some(
                BlockToolbarSubmenu::BookmarkView(id)
                    | BlockToolbarSubmenu::BookmarkStyle(id)
                    | BlockToolbarSubmenu::BookmarkMore(id)
            ) if id == block_id
        ) {
            self.dismiss_hidden_block_submenu();
        }
        let view_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::BookmarkView(id)) if id == block_id
        );
        let style_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::BookmarkStyle(id)) if id == block_id
        );
        let more_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::BookmarkMore(id)) if id == block_id
        );
        let group_widths = [preview_w, link_group_w, view_w, style_w, btn, btn];
        let inner_w = group_widths.iter().sum::<f32>() + 5.0 * sep_w + 10.0 * group_gap;
        let width = (inner_w + 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER))
            .min(max_w)
            .round();
        let height = (TOOLBAR_CHROME_HEIGHT + 2.0 * TOOLBAR_CHROME_BORDER).round();
        let rect = place_popover(
            scene.world_to_screen(&block_world),
            (width, height),
            vp,
            Placement::AboveStart,
            scene.direction,
            TOOLBAR_CHROME_OFFSET,
            POPOVER_EDGE_MARGIN,
        )
        .rect;
        self.bookmark_toolbar_rect = Some(rect);
        let bar_clip = intersect_flow_rect(rect, vp);

        let mut cursor_x = rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;
        let btn_y = rect.y + (TOOLBAR_CHROME_HEIGHT - btn) * 0.5;
        let open_ev = OverlayEvent::BookmarkToolbarAction {
            block_id: block_id_owned.clone(),
            action: BookmarkToolbarAction::Open,
        };
        let preview_chip = div()
            .id("bm-tb-open")
            .flex_none()
            .w(px(preview_w))
            .h(px(btn))
            .px(px(6.0))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .overflow_hidden()
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .text_color(chrome_link_color(palette))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, open_ev))
            .snapshot(
                ui::snap_id!("overlay.bookmark_toolbar.open"),
                Some(ui::snap_id!("overlay.bookmark_toolbar")),
            )
            .snapshot_text(&host)
            .child(host)
            .into_any_element();
        cursor_x += preview_w + group_gap + sep_w + group_gap;

        let mut link_group = Vec::with_capacity(2);
        for (id, snap, label, glyph, action) in [
            (
                "bm-tb-copy-link",
                ui::snap_id!("overlay.bookmark_toolbar.copy_link"),
                Key::EditorCommonCopyLink.t(scene.locale),
                icon("CopyIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                BookmarkToolbarAction::CopyLink,
            ),
            (
                "bm-tb-edit",
                ui::snap_id!("overlay.bookmark_toolbar.edit"),
                Key::EditorCommonEditDescription.t(scene.locale),
                chrome_icon(ChromeIcon::Edit, TOOLBAR_CHROME_ICON, palette.icon),
                BookmarkToolbarAction::EditDescription,
            ),
        ] {
            link_group.push(toolbar_icon_button(
                id,
                snap,
                ui::snap_id!("overlay.bookmark_toolbar"),
                label,
                FlowRect::new(cursor_x, btn_y, btn, btn),
                false,
                true,
                glyph,
                OverlayEvent::BookmarkToolbarAction {
                    block_id: block_id_owned.clone(),
                    action,
                },
                palette,
                cx,
            ));
            cursor_x += btn + group_gap;
        }
        cursor_x += sep_w + group_gap;

        let view_ink = if view_open {
            palette.brand
        } else {
            palette.text_primary
        };
        let toggle_view = OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkView(
            block_id_owned.clone(),
        ));
        let view_btn = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("bookmark", "bm-tb-card"),
            scene.pane_origin,
            bar_clip,
            div()
                .id("bm-tb-card")
                .flex_none()
                .w(px(view_w))
                .h(px(btn))
                .px(px(6.0))
                .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(view_ink)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit_val(cx, toggle_view))
                .snapshot(
                    ui::snap_id!("overlay.bookmark_toolbar.card"),
                    Some(ui::snap_id!("overlay.bookmark_toolbar")),
                )
                .snapshot_focused(view_open)
                .snapshot_text(Key::EditorCommonCardView.t(scene.locale))
                .child(Key::EditorCommonCardView.t(scene.locale))
                .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, view_ink))
                .into_any_element(),
        );
        cursor_x += view_w + group_gap + sep_w + group_gap;

        let style_button = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("bookmark", "bm-tb-style"),
            scene.pane_origin,
            bar_clip,
            toolbar_icon_button(
                "bm-tb-style",
                ui::snap_id!("overlay.bookmark_toolbar.style"),
                ui::snap_id!("overlay.bookmark_toolbar"),
                Key::EditorCommonCardStyle.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                style_open,
                true,
                icon(
                    ui_tokens::icons::PALETTE.name,
                    TOOLBAR_CHROME_ICON,
                    palette.icon,
                )
                .into_any_element(),
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkStyle(
                    block_id_owned.clone(),
                )),
                palette,
                cx,
            ),
        );
        cursor_x += style_w + group_gap + sep_w + group_gap;

        let cap_btn = toolbar_icon_button(
            "bm-tb-caption",
            ui::snap_id!("overlay.bookmark_toolbar.caption"),
            ui::snap_id!("overlay.bookmark_toolbar"),
            Key::EditorCommonCaption.t(scene.locale),
            FlowRect::new(cursor_x, btn_y, btn, btn),
            false,
            true,
            chrome_icon(ChromeIcon::Caption, TOOLBAR_CHROME_ICON, palette.icon),
            OverlayEvent::BookmarkToolbarAction {
                block_id: block_id_owned.clone(),
                action: BookmarkToolbarAction::Caption,
            },
            palette,
            cx,
        );
        cursor_x += btn + group_gap + sep_w + group_gap;

        let more_ink = if more_open {
            palette.brand
        } else {
            palette.icon
        };
        let more_btn = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("bookmark", "bm-tb-more"),
            scene.pane_origin,
            bar_clip,
            toolbar_icon_button(
                "bm-tb-more",
                ui::snap_id!("overlay.bookmark_toolbar.more"),
                ui::snap_id!("overlay.bookmark_toolbar"),
                Key::EditorCommonMore.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                more_open,
                true,
                chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkMore(
                    block_id_owned.clone(),
                )),
                palette,
                cx,
            ),
        );

        let root = append_toolbar_groups(
            toolbar_chrome_container(
                "bookmark-toolbar",
                rect,
                1.0,
                true,
                ui::snap_id!("overlay.bookmark_toolbar"),
                palette,
            ),
            vec![
                vec![preview_chip],
                link_group,
                vec![view_btn],
                vec![style_button],
                vec![cap_btn],
                vec![more_btn],
            ],
            palette,
        );
        let mut out = vec![root.into_any_element()];

        if view_open {
            let Some(trigger) = self
                .trigger_bounds
                .take(&TriggerKey::ToolbarButton("bookmark", "bm-tb-card"))
            else {
                self.close_block_submenu();
                return out;
            };
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            let mut rows = vec![
                (
                    "inline",
                    Key::EditorCommonInlineView.t(scene.locale),
                    false,
                    Some(BookmarkToolbarAction::ConvertToInline),
                ),
                (
                    "card",
                    Key::EditorCommonCardView.t(scene.locale),
                    true,
                    None,
                ),
            ];
            if can_embed {
                rows.push((
                    "embed",
                    Key::EditorCommonEmbedView.t(scene.locale),
                    false,
                    Some(BookmarkToolbarAction::ConvertToEmbed),
                ));
            }
            let mut panel = measured_toolbar_dropdown_body(
                "bm-view-menu",
                TOOLBAR_MENU_MIN_W,
                vp,
                1.0,
                true,
                ui::snap_id!("overlay.bookmark_toolbar.view_menu"),
                ui::snap_id!("overlay.bookmark_toolbar"),
                palette,
            );
            for (suffix, label, selected, act) in rows {
                let ev = match act {
                    Some(action) => OverlayEvent::BookmarkToolbarAction {
                        block_id: block_id_owned.clone(),
                        action,
                    },
                    None => OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::BookmarkView(
                        block_id_owned.clone(),
                    )),
                };
                panel = panel.child(choice_row(
                    format!("bm-view-{suffix}"),
                    ui::snap_id!("overlay.bookmark_toolbar.view.{suffix}"),
                    ui::snap_id!("overlay.bookmark_toolbar.view_menu"),
                    label,
                    selected,
                    ev,
                    palette,
                    cx,
                ));
            }
            out.push(mount_measured_dropdown(
                dismiss_submenu_outside(panel, rect, cx),
                trigger,
                TOOLBAR_MENU_MIN_W,
                vp,
                scene.direction,
                true,
                std::rc::Rc::clone(&self.block_submenu_measure),
            ));
        } else if style_open {
            let Some(trigger) = self
                .trigger_bounds
                .take(&TriggerKey::ToolbarButton("bookmark", "bm-tb-style"))
            else {
                self.close_block_submenu();
                return out;
            };
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            let panel = measured_toolbar_dropdown_body(
                "bm-style-menu",
                CARD_STYLE_MENU_SIZE.0,
                vp,
                1.0,
                true,
                ui::snap_id!("overlay.bookmark_toolbar.style_menu"),
                ui::snap_id!("overlay.bookmark_toolbar"),
                palette,
            )
            .child(card_style_options(
                ui::snap_id!("overlay.bookmark_toolbar.style_menu"),
                [
                    ui::snap_id!("overlay.bookmark_toolbar.style.horizontal"),
                    ui::snap_id!("overlay.bookmark_toolbar.style.list"),
                ],
                current_style,
                scene.locale,
                |style| OverlayEvent::BookmarkToolbarAction {
                    block_id: block_id_owned.clone(),
                    action: BookmarkToolbarAction::SetStyle(style),
                },
                palette,
                cx,
            ));
            out.push(mount_measured_dropdown(
                dismiss_submenu_outside(panel, rect, cx),
                trigger,
                CARD_STYLE_MENU_SIZE.0,
                vp,
                scene.direction,
                true,
                std::rc::Rc::clone(&self.block_submenu_measure),
            ));
        } else if more_open {
            let Some(trigger) = self
                .trigger_bounds
                .take(&TriggerKey::ToolbarButton("bookmark", "bm-tb-more"))
            else {
                self.close_block_submenu();
                return out;
            };
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            let rows = block_copy_rows(scene);
            let mut panel = measured_toolbar_dropdown_body(
                "bm-more-menu",
                TOOLBAR_MENU_MIN_W,
                vp,
                1.0,
                true,
                ui::snap_id!("overlay.bookmark_toolbar.more_menu"),
                ui::snap_id!("overlay.bookmark_toolbar"),
                palette,
            );
            for row in rows {
                let (suffix, label, icon_name) = row.label(scene.locale);
                let action = match row {
                    BlockCopyRow::Copy => BookmarkToolbarAction::CopyBlock,
                    BlockCopyRow::CopyAsMarkdown => BookmarkToolbarAction::CopyAsMarkdown,
                    BlockCopyRow::CopyLinkToBlock => BookmarkToolbarAction::CopyLinkToBlock,
                    BlockCopyRow::Duplicate => BookmarkToolbarAction::Duplicate,
                };
                panel = panel.child(toolbar_menu_row(
                    format!("bm-more-{suffix}"),
                    ui::snap_id!("overlay.bookmark_toolbar.{suffix}"),
                    ui::snap_id!("overlay.bookmark_toolbar.more_menu"),
                    label,
                    icon(icon_name, MENU_ICON_SIZE, palette.icon).into_any_element(),
                    false,
                    MenuActionVariant::Normal,
                    true,
                    OverlayEvent::BookmarkToolbarAction {
                        block_id: block_id_owned.clone(),
                        action,
                    },
                    palette,
                    cx,
                ));
            }
            if !url.trim().is_empty() {
                panel = panel
                    .child(menu_horizontal_separator(palette))
                    .child(toolbar_menu_row(
                        "bm-more-reload",
                        ui::snap_id!("overlay.bookmark_toolbar.reload"),
                        ui::snap_id!("overlay.bookmark_toolbar.more_menu"),
                        Key::EditorCommonReload.t(scene.locale),
                        toolbar_menu_icon(
                            &ui_tokens::icons::RESET,
                            MenuActionVariant::Normal,
                            palette,
                        ),
                        false,
                        MenuActionVariant::Normal,
                        true,
                        OverlayEvent::BookmarkToolbarAction {
                            block_id: block_id_owned.clone(),
                            action: BookmarkToolbarAction::Reload,
                        },
                        palette,
                        cx,
                    ));
            }
            panel = panel.child(menu_horizontal_separator(palette));
            panel = panel.child(toolbar_menu_row(
                "bm-more-delete",
                ui::snap_id!("overlay.bookmark_toolbar.delete"),
                ui::snap_id!("overlay.bookmark_toolbar.more_menu"),
                Key::EditorCommonDelete.t(scene.locale),
                toolbar_menu_icon(
                    &ui_tokens::icons::DELETE,
                    MenuActionVariant::Destructive,
                    palette,
                ),
                false,
                MenuActionVariant::Destructive,
                true,
                OverlayEvent::BookmarkToolbarAction {
                    block_id: block_id_owned,
                    action: BookmarkToolbarAction::Delete,
                },
                palette,
                cx,
            ));
            out.push(mount_measured_dropdown(
                dismiss_submenu_outside(panel, rect, cx),
                trigger,
                TOOLBAR_MENU_MIN_W,
                vp,
                scene.direction,
                true,
                std::rc::Rc::clone(&self.block_submenu_measure),
            ));
        }
        out
    }
}

const CARD_STYLE_SIDE: f32 = 76.0;
pub(super) const CARD_STYLE_MENU_SIZE: (f32, f32) = (
    2.0 * CARD_STYLE_SIDE + 2.0 * MENU_PADDING + 2.0 * TOOLBAR_CHROME_BORDER,
    CARD_STYLE_SIDE + 2.0 * MENU_PADDING + 2.0 * TOOLBAR_CHROME_BORDER,
);

impl BookmarkCardStyle {
    pub(crate) const THUMBNAIL_SIDE: f32 = CARD_STYLE_SIDE;

    pub(crate) const fn thumbnail_label(self) -> Key {
        match self {
            Self::Horizontal => Key::EditorBookmarkToolbarStyleLargeHorizontal,
            Self::List => Key::EditorBookmarkToolbarStyleSmallHorizontal,
            Self::Vertical => Key::EditorBookmarkToolbarStyleLargeVertical,
            Self::Cube => Key::EditorBookmarkToolbarStyleSmallVertical,
        }
    }

    pub(crate) fn thumbnail_button<V: 'static>(
        self,
        id: &'static str,
        selected: bool,
        palette: &Palette,
        _cx: &Context<V>,
    ) -> ui::Stateful<ui::Div> {
        use crate::theme::PlaygroundTheme;
        use ui_tokens::icons;

        let (light, dark, width, height) = match self {
            Self::Horizontal => (
                icons::EMBED_CARD_LIGHT_HORIZONTAL,
                icons::EMBED_CARD_DARK_HORIZONTAL,
                70.0,
                32.0,
            ),
            Self::List => (
                icons::EMBED_CARD_LIGHT_LIST,
                icons::EMBED_CARD_DARK_LIST,
                70.0,
                14.0,
            ),
            Self::Vertical => (
                icons::EMBED_CARD_LIGHT_VERTICAL,
                icons::EMBED_CARD_DARK_VERTICAL,
                60.0,
                66.0,
            ),
            Self::Cube => (
                icons::EMBED_CARD_LIGHT_CUBE,
                icons::EMBED_CARD_DARK_CUBE,
                38.0,
                30.0,
            ),
        };
        let svg = if palette.theme == PlaygroundTheme::Dark {
            dark
        } else {
            light
        };
        let hover = palette.hover;
        div()
            .id(id)
            .flex_none()
            .size(px(CARD_STYLE_SIDE))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(selected, |el| el.border_1().border_color(palette.brand))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(ui::ViewElement::new(BookmarkThumbnail {
                svg,
                width,
                height,
                fallback_border: palette.border,
                fallback_bg: hover,
            }))
    }
}

struct BookmarkThumbnail {
    svg: &'static str,
    width: f32,
    height: f32,
    fallback_border: ui::Hsla,
    fallback_bg: ui::Hsla,
}

impl ui::RenderOnce for BookmarkThumbnail {
    fn render(self, window: &mut ui::Window, _: &mut ui::App) -> impl IntoElement {
        let image = svg_render_image_at_scale(self.svg, 2.0);
        schedule_dropped_polychrome_svgs(window);
        match image {
            Some(image) => ui::img(image)
                .w(px(self.width))
                .h(px(self.height))
                .into_any_element(),
            // The cache refuses an image when the images in use fill its budget.
            None => div()
                .w(px(self.width))
                .h(px(self.height))
                .rounded(px(4.0))
                .border_1()
                .border_color(self.fallback_border)
                .bg(self.fallback_bg)
                .into_any_element(),
        }
    }
}

pub(super) fn card_style_options<V: OverlayHost>(
    parent: ui::SnapshotId,
    snapshots: [ui::SnapshotId; 2],
    current_style: BookmarkCardStyle,
    locale: Locale,
    action: impl Fn(BookmarkCardStyle) -> OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let mut row = div().flex().flex_none();
    for (style, snapshot) in BookmarkCardStyle::PAGE_STYLES.into_iter().zip(snapshots) {
        let event = action(style);
        // `ui::SnapshotId` is `Copy` in plain lib builds, but `!Copy` under `test`/`harness`.
        #[allow(clippy::clone_on_copy)]
        let parent_snap = parent.clone();
        row = row.child(
            style
                .thumbnail_button(style.wire_value(), current_style == style, palette, cx)
                .on_click(emit_val(cx, event))
                .snapshot(snapshot, Some(parent_snap))
                .snapshot_focused(current_style == style)
                .snapshot_text(style.thumbnail_label().t(locale)),
        );
    }
    row
}
