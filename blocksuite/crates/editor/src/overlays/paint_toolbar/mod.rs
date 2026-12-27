//! Desktop floating `FormatToolbar` painting (`overlay.format_toolbar`) using the shared
//! `ToolbarChrome`, including `Turn into ▾`, `Align ▾`, score-ordered inline marks, vertical
//! labelled `Highlight ▾`, `Create Table`, `Create Linked Doc`, `⋮ More`, the dual-field LinkBar
//! that edits a link, and the new-link popover that replaces the toolbar.

mod dropdowns;
mod link_create;
mod link_fields;

use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::{AnyElement, Context, MouseButton, MouseDownEvent, Window, div, prelude::*, px};

use crate::{block_flow::FlowRect, i18n::Key, theme::Palette};

use super::*;
use dropdowns::{
    FORMAT_MORE_MENU_WIDTH, render_align_dropdown, render_highlight_dropdown, render_more_dropdown,
    render_turn_into_dropdown,
};
use link_fields::{render_toolbar_link_row, render_toolbar_text_row};

impl Overlays {
    pub fn set_comment_enabled(&mut self, enabled: bool) {
        self.comment_enabled = enabled;
    }

    /// Return the host's new-tab, split-view, and center-peek capabilities.
    pub fn open_doc_destinations(&self, scene: &OverlayScene<'_>) -> (bool, bool, bool) {
        super::link_popup::desktop_open_items_available(self, scene)
    }

    pub(super) fn render_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let standalone_link = self
            .toolbar
            .as_ref()
            .is_some_and(|t| t.link.is_some() && t.standalone_link_block_id.is_some());
        let suppress_buttons = self.keyboard_toolbar.visible
            || scene.suppress_floating_format_buttons
            || standalone_link;
        if self.callout_icon_picker_block.is_none()
            && self
                .toolbar
                .as_ref()
                .is_some_and(FormatToolbar::creating_link)
        {
            out.extend(self.render_link_create(scene, palette, now_ms, window, cx));
            return out;
        }
        let keyboard_bar_rect = self
            .keyboard_toolbar_layout(
                scene.window.0,
                scene.window.1,
                scene.topbar_height,
                scene.bottom_inset,
            )
            .map(|l| l.bar_rect);
        let mut host_actions = self.host_toolbar_actions().to_vec();
        let Some(toolbar) = self.toolbar.as_mut() else {
            return out;
        };
        toolbar.rect = None;
        toolbar.submenu_rect = None;
        if self.callout_icon_picker_block.is_some() || (suppress_buttons && toolbar.link.is_none())
        {
            return out;
        }
        let link_only = suppress_buttons && toolbar.link.is_some();
        let progress = toolbar.presence.progress(now_ms);
        if toolbar.presence.closing && progress <= 0.0 {
            return out;
        }
        let interactive = !toolbar.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        if !scene.anchor_visible(&toolbar.selection.anchor_world) {
            return out;
        }
        let anchor = scene.world_to_screen(&toolbar.selection.anchor_world);
        let viewport = scene.popover_viewport();
        let locale = scene.locale;
        let marks = toolbar.selection.marks.clone();
        let align = toolbar.selection.align;
        let current_turn_into_id = toolbar.selection.current_turn_into_id;
        let can_create_table = toolbar.selection.can_create_table;
        let active_submenu = if link_only { None } else { toolbar.submenu };
        let wide = viewport.w >= 460.0;
        let text_actions = toolbar.selection.kind != SelectionFormatKind::Blocks;
        let whole_blocks = matches!(
            toolbar.selection.kind,
            SelectionFormatKind::TextBlocks | SelectionFormatKind::Blocks
        );
        // A table cell selection offers the inline marks, the link, and highlight only.
        let cell_text = toolbar.selection.kind == SelectionFormatKind::TableCellText;
        // Only a single-block text selection carries its selected text.
        let multi_block_text = toolbar.selection.kind == SelectionFormatKind::Text
            && toolbar.selection.selected_text.is_none();
        let block_actions = whole_blocks || multi_block_text;
        let show_more =
            !scene.suppress_floating_format_buttons && !cell_text && (wide || block_actions);
        let show_convert = !cell_text && (wide || !text_actions);
        let compact_blocks = !wide && block_actions && text_actions;
        let comment_enabled =
            self.comment_enabled && !standalone_link && !cell_text && !whole_blocks;
        if !text_actions || cell_text {
            host_actions.clear();
        }

        // Compute exact content width for grouped ToolbarChrome layout.
        let btn = TOOLBAR_CHROME_BTN;
        let menu_btn_w = match (wide, compact_blocks) {
            (true, _) => btn + 12.0,
            (_, true) => btn + 6.0,
            _ => btn + 8.0,
        };
        let inner_gap = if wide {
            4.0
        } else if compact_blocks {
            1.0
        } else {
            2.0
        };
        let group_gap = if wide {
            TOOLBAR_CHROME_GAP
        } else if compact_blocks {
            1.0
        } else {
            4.0
        };
        let chrome_px = if wide { TOOLBAR_CHROME_PX } else { 4.0_f32 };
        let sep_w = TOOLBAR_SEP_SLOT;

        let inline_count = if wide && !cell_text { 7usize } else { 6usize };
        let mut group_count = 0usize;
        let mut items_total = 0.0_f32;
        let mut add_group = |w: f32| {
            group_count += 1;
            items_total += w;
        };
        if !host_actions.is_empty() {
            let count = host_actions.len();
            let host_w: f32 = host_actions
                .iter()
                .map(|action| action.toolbar_button_width(btn, TOOLBAR_CHROME_ICON, 12.0))
                .sum();
            add_group(host_w + (count - 1) as f32 * inner_gap);
        }
        if text_actions {
            if !cell_text {
                add_group(menu_btn_w);
                add_group(menu_btn_w);
            }
            add_group(inline_count as f32 * btn + (inline_count - 1) as f32 * inner_gap);
            add_group(menu_btn_w);
        }
        if show_convert {
            let conv_count = if can_create_table { 2usize } else { 1usize };
            add_group(conv_count as f32 * btn + (conv_count - 1) as f32 * inner_gap);
        }
        if comment_enabled {
            add_group(btn);
        }
        if show_more {
            add_group(btn);
        }
        let seps = group_count.saturating_sub(1);
        let child_slots = group_count + seps;
        let raw_inner_w =
            items_total + seps as f32 * sep_w + child_slots.saturating_sub(1) as f32 * group_gap;
        let border_px = TOOLBAR_CHROME_BORDER.ceil();
        let chrome_x = 2.0 * (chrome_px + border_px);
        let max_w = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let width = (raw_inner_w + chrome_x).min(max_w).round();
        let inner_width = (width - chrome_x).max(160.0);

        let has_text_row = toolbar.link.is_some() && toolbar.link_text.is_some();
        let link_rows = if toolbar.link.is_some() {
            if has_text_row { 2.0 } else { 1.0 }
        } else {
            0.0
        };
        let height = if link_only {
            link_rows * TOOLBAR_BUTTON + 2.0 * (TOOLBAR_PADDING + border_px)
        } else if link_rows > 0.0 {
            TOOLBAR_CHROME_HEIGHT + link_rows * TOOLBAR_BUTTON + 2.0 * border_px + 6.0
        } else {
            (TOOLBAR_CHROME_HEIGHT + 2.0 * TOOLBAR_CHROME_BORDER).round()
        };

        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::Above,
            TOOLBAR_CHROME_OFFSET,
            POPOVER_EDGE_MARGIN,
        );
        toolbar.rect = Some(placed.rect);

        let has_existing_link = toolbar.link_expected_prev_url.is_some();
        let remove_span = if has_existing_link {
            LINK_REMOVE_WIDTH + LINK_GAP
        } else {
            0.0
        };
        let field_width = (inner_width - LINK_APPLY_WIDTH - remove_span - LINK_GAP).max(100.0);
        let inset_x = border_px + chrome_px;
        let base_row_y = if link_only {
            border_px + TOOLBAR_PADDING
        } else {
            border_px + TOOLBAR_CHROME_HEIGHT
        };
        if let Some(text_bar) = toolbar.link_text.as_mut() {
            text_bar.bounds = Some(FlowRect::new(
                placed.rect.x + inset_x,
                placed.rect.y + base_row_y,
                inner_width,
                TOOLBAR_BUTTON,
            ));
        }
        if let Some(link) = toolbar.link.as_mut() {
            let url_y = if has_text_row {
                base_row_y + TOOLBAR_BUTTON
            } else {
                base_row_y
            };
            link.bounds = Some(FlowRect::new(
                placed.rect.x + inset_x,
                placed.rect.y + url_y,
                field_width,
                TOOLBAR_BUTTON,
            ));
        }

        let mut root = place(placed.rect)
            .child(
                self.toolbar_bounds
                    .measure("format", active_submenu.is_some()),
            )
            .id("format-toolbar")
            .flex()
            .flex_col()
            .px(px(chrome_px))
            .when(link_only, |el| el.py(px(TOOLBAR_PADDING)))
            .when(!link_only && link_rows > 0.0, |el| el.pb(px(6.0)))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(chrome_panel_bg(palette))
            .border(px(TOOLBAR_CHROME_BORDER))
            .border_color(chrome_border_color(palette))
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.format_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive);
        if interactive {
            root = root
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if toolbar.link.is_some() {
                root = root.on_mouse_down_out(cx.listener(
                    move |view, ev: &MouseDownEvent, window, cx| {
                        let on_keyboard_bar = keyboard_bar_rect.is_some_and(|bar| {
                            OverlayScene::rect_to_window(bar, view.overlay_pane_origin())
                                .contains(f32::from(ev.position.x), f32::from(ev.position.y))
                        });
                        if !on_keyboard_bar {
                            view.dispatch_overlay(OverlayEvent::CloseLinkField, window, cx);
                        }
                    },
                ));
            }
        }

        if !link_only {
            let hover = palette.hover;
            let active_fg_swatch = marks
                .color
                .as_deref()
                .and_then(|v| palette.theme.css_color(v));
            let active_bg_swatch = marks
                .background
                .as_deref()
                .and_then(|v| palette.theme.css_color(v));

            let mut cursor_x = placed.rect.x + inset_x;
            let btn_y = placed.rect.y + (TOOLBAR_CHROME_HEIGHT - btn) * 0.5;
            let mut make_menu_btn = |action: FormatAction,
                                     active: bool,
                                     x: f32,
                                     leading: AnyElement,
                                     cx: &mut Context<V>|
             -> AnyElement {
                let ink = if active { palette.brand } else { palette.icon };
                let tip = ToolbarTooltip {
                    label: action.label(locale),
                    anchor_screen: FlowRect::new(x, btn_y, menu_btn_w, btn),
                };
                let mut el = div()
                    .id(action.id())
                    .relative()
                    .child(self.toolbar_bounds.measure(action.id(), active))
                    .flex_none()
                    .w(px(menu_btn_w))
                    .h(px(btn))
                    .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(1.0))
                    .snapshot(
                        ui::snap_id!("overlay.format_toolbar.{}", action.id()),
                        Some(ui::snap_id!("overlay.format_toolbar")),
                    )
                    .snapshot_focused(active)
                    .snapshot_text(action.label(locale))
                    .child(leading)
                    .child(chrome_icon(
                        ChromeIcon::ChevronDown,
                        if compact_blocks { 8.0 } else { 12.0 },
                        ink,
                    ));
                if interactive {
                    el = el
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_mouse_move(emit_val(cx, OverlayEvent::SetToolbarTooltip(Some(tip))))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit_val(cx, OverlayEvent::Format(action)));
                }
                el.into_any_element()
            };

            let mut groups = Vec::new();
            if !host_actions.is_empty() {
                let mut g_host = Vec::with_capacity(host_actions.len());
                for (index, action) in host_actions.iter().enumerate() {
                    let btn_w = action.toolbar_button_width(btn, TOOLBAR_CHROME_ICON, 12.0);
                    g_host.push(toolbar_icon_button(
                        action.id,
                        ui::snap_id!("overlay.format_toolbar.{}", action.id),
                        ui::snap_id!("overlay.format_toolbar"),
                        action.label,
                        FlowRect::new(cursor_x, btn_y, btn_w, btn),
                        false,
                        interactive,
                        action.render_toolbar_content(TOOLBAR_CHROME_ICON, 12.0, palette),
                        OverlayEvent::HostAction(index),
                        palette,
                        cx,
                    ));
                    cursor_x += btn_w + inner_gap;
                }
                cursor_x += group_gap + sep_w + group_gap - inner_gap;
                groups.push(g_host);
            }
            if text_actions {
                if !cell_text {
                    let turn_active = active_submenu == Some(ToolbarSubmenu::TurnInto);
                    let turn_ink = if turn_active {
                        palette.brand
                    } else {
                        palette.icon
                    };
                    let turn_icon_name = current_turn_into_id
                        .and_then(slash_item_by_id)
                        .map_or("TextIcon", |item| item.icon);
                    let g_turn = vec![make_menu_btn(
                        FormatAction::TurnInto,
                        turn_active,
                        cursor_x,
                        icon(turn_icon_name, TOOLBAR_CHROME_ICON, turn_ink).into_any_element(),
                        cx,
                    )];
                    cursor_x += menu_btn_w + group_gap + sep_w + group_gap;

                    let align_active = active_submenu == Some(ToolbarSubmenu::Align);
                    let align_ink = if align_active {
                        palette.brand
                    } else {
                        palette.icon
                    };
                    let g_align = vec![make_menu_btn(
                        FormatAction::Align,
                        align_active,
                        cursor_x,
                        text_align_icon(align.unwrap_or(BlockAlign::Left), align_ink)
                            .into_any_element(),
                        cx,
                    )];
                    cursor_x += menu_btn_w + group_gap + sep_w + group_gap;
                    groups.extend([g_turn, g_align]);
                }

                let inline_actions: &[FormatAction] = if wide && !cell_text {
                    &[
                        FormatAction::Bold,
                        FormatAction::Italic,
                        FormatAction::Underline,
                        FormatAction::InlineEquation,
                        FormatAction::Strike,
                        FormatAction::Code,
                        FormatAction::Link,
                    ]
                } else {
                    &[
                        FormatAction::Bold,
                        FormatAction::Italic,
                        FormatAction::Underline,
                        FormatAction::Strike,
                        FormatAction::Code,
                        FormatAction::Link,
                    ]
                };
                let mut inline_row = div().flex_none().flex().items_center().gap(px(inner_gap));
                for (i, &action) in inline_actions.iter().enumerate() {
                    let bx = cursor_x + i as f32 * (btn + inner_gap);
                    let active = match action {
                        FormatAction::Link => marks.link.is_some() || toolbar.link.is_some(),
                        _ => action.mark_key().is_some_and(|k| marks.has(k)),
                    };
                    let ink = if active { palette.brand } else { palette.icon };
                    let glyph = match action {
                        FormatAction::InlineEquation => {
                            icon(ui_tokens::icons::TEX.name, TOOLBAR_CHROME_ICON, ink)
                                .into_any_element()
                        }
                        _ => icon(
                            action.icon().unwrap_or("BoldIcon"),
                            TOOLBAR_CHROME_ICON,
                            ink,
                        )
                        .into_any_element(),
                    };
                    inline_row = inline_row.child(toolbar_icon_button(
                        action.id(),
                        ui::snap_id!("overlay.format_toolbar.{}", action.id()),
                        ui::snap_id!("overlay.format_toolbar"),
                        action.label(locale),
                        FlowRect::new(bx, btn_y, btn, btn),
                        active,
                        interactive,
                        glyph,
                        OverlayEvent::Format(action),
                        palette,
                        cx,
                    ));
                }
                cursor_x += inline_count as f32 * btn
                    + inline_count.saturating_sub(1) as f32 * inner_gap
                    + group_gap
                    + sep_w
                    + group_gap;

                let hl_active = active_submenu == Some(ToolbarSubmenu::Highlight)
                    || marks.color.is_some()
                    || marks.background.is_some();
                let hl_ink = if hl_active {
                    palette.brand
                } else {
                    palette.icon
                };
                let hl_badge = duotone_text_badge(
                    active_fg_swatch.unwrap_or(hl_ink),
                    active_bg_swatch,
                    chrome_border_color(palette),
                );
                let g_highlight = vec![make_menu_btn(
                    FormatAction::Highlight,
                    hl_active,
                    cursor_x,
                    hl_badge,
                    cx,
                )];
                cursor_x += menu_btn_w + group_gap + sep_w + group_gap;

                groups.extend([vec![inline_row.into_any_element()], g_highlight]);
            }

            if show_convert {
                let mut g_conv = Vec::new();
                if can_create_table {
                    g_conv.push(toolbar_icon_button(
                        FormatAction::CreateTable.id(),
                        ui::snap_id!("overlay.format_toolbar.create_table"),
                        ui::snap_id!("overlay.format_toolbar"),
                        FormatAction::CreateTable.label(locale),
                        FlowRect::new(cursor_x, btn_y, btn, btn),
                        false,
                        interactive,
                        chrome_icon(ChromeIcon::DatabaseTable, TOOLBAR_CHROME_ICON, palette.icon),
                        OverlayEvent::Format(FormatAction::CreateTable),
                        palette,
                        cx,
                    ));
                    cursor_x += btn + inner_gap;
                }
                g_conv.push(toolbar_icon_button(
                    FormatAction::CreateLinkedDoc.id(),
                    ui::snap_id!("overlay.format_toolbar.create_linked_doc"),
                    ui::snap_id!("overlay.format_toolbar"),
                    FormatAction::CreateLinkedDoc.label(locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    false,
                    interactive,
                    icon("LinkedPageIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                    OverlayEvent::Format(FormatAction::CreateLinkedDoc),
                    palette,
                    cx,
                ));
                cursor_x += btn + group_gap + sep_w + group_gap;
                groups.push(g_conv);
            }

            if comment_enabled {
                groups.push(vec![toolbar_icon_button(
                    "comment",
                    ui::snap_id!("overlay.format_toolbar.comment"),
                    ui::snap_id!("overlay.format_toolbar"),
                    Key::EditorFormatToolbarComment.t(locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    false,
                    interactive,
                    icon("CommentIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                    OverlayEvent::CreateComment,
                    palette,
                    cx,
                )]);
                cursor_x += btn + group_gap + sep_w + group_gap;
            }

            if show_more {
                let more_active = active_submenu == Some(ToolbarSubmenu::More);
                let more_ink = if more_active {
                    palette.brand
                } else {
                    palette.icon
                };
                groups.push(vec![self.toolbar_bounds.button(
                    "more",
                    more_active,
                    toolbar_icon_button(
                        FormatAction::More.id(),
                        ui::snap_id!("overlay.format_toolbar.more"),
                        ui::snap_id!("overlay.format_toolbar"),
                        FormatAction::More.label(locale),
                        FlowRect::new(cursor_x, btn_y, btn, btn),
                        more_active,
                        interactive,
                        chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                        OverlayEvent::Format(FormatAction::More),
                        palette,
                        cx,
                    ),
                )]);
            }

            let row = append_toolbar_groups(
                div()
                    .flex_none()
                    .h(px(TOOLBAR_CHROME_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(group_gap)),
                groups,
                palette,
            );
            root = root.child(row);
        }

        let active_field = toolbar.active_link_field;
        if let Some(link_text) = &toolbar.link_text
            && toolbar.link.is_some()
        {
            root = root.child(render_toolbar_text_row(
                link_text,
                inner_width,
                0.0,
                TOOLBAR_CHROME_BTN_RADIUS,
                interactive,
                active_field == LinkEditField::Text,
                locale,
                palette,
                window,
                cx,
            ));
        }
        if let Some(link) = &toolbar.link {
            root = root.child(render_toolbar_link_row(
                link,
                inner_width,
                0.0,
                field_width,
                TOOLBAR_CHROME_BTN_RADIUS,
                interactive,
                active_field == LinkEditField::Url,
                has_existing_link,
                locale,
                palette,
                window,
                cx,
            ));
        }
        out.push(root.into_any_element());

        if active_submenu != Some(ToolbarSubmenu::Highlight) {
            self.highlight_menu_scroll = 0.0;
        }
        if active_submenu != Some(ToolbarSubmenu::More) {
            self.format_more_menu_scroll = 0.0;
        }
        if !matches!(
            active_submenu,
            Some(ToolbarSubmenu::TurnInto | ToolbarSubmenu::Align)
        ) {
            toolbar.submenu_scroll = 0.0;
        }
        if let Some(submenu) = active_submenu {
            let dropdown_anchor = |button: &'static str, width: f32| {
                let mut anchor = self.toolbar_bounds.anchor(
                    "format",
                    button,
                    placed.rect,
                    width,
                    scene.direction,
                );
                anchor.y = placed.rect.y;
                anchor.h = placed.rect.h;
                anchor
            };
            let sub_el = match submenu {
                ToolbarSubmenu::TurnInto => render_turn_into_dropdown(
                    dropdown_anchor(
                        "turn_into",
                        TOOLBAR_MENU_MIN_W.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0)),
                    ),
                    scene,
                    current_turn_into_id,
                    &mut toolbar.submenu_scroll,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
                ToolbarSubmenu::Align => render_align_dropdown(
                    dropdown_anchor(
                        "align",
                        TOOLBAR_MENU_MIN_W.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0)),
                    ),
                    viewport,
                    locale,
                    align,
                    &mut toolbar.submenu_scroll,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
                ToolbarSubmenu::Highlight => render_highlight_dropdown(
                    dropdown_anchor(
                        "highlight",
                        200.0_f32.min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0)),
                    ),
                    viewport,
                    locale,
                    &marks,
                    &mut self.highlight_menu_scroll,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
                ToolbarSubmenu::More => render_more_dropdown(
                    dropdown_anchor(
                        "more",
                        FORMAT_MORE_MENU_WIDTH
                            .min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(140.0)),
                    ),
                    viewport,
                    locale,
                    scene.screen_transform.is_none(),
                    (!show_convert && block_actions).then_some(&toolbar.selection),
                    &mut self.format_more_menu_scroll,
                    progress,
                    interactive,
                    palette,
                    cx,
                ),
            };
            if let Some((sub_rect, el)) = sub_el {
                toolbar.submenu_rect = Some(sub_rect);
                out.push(el);
            }
        }
        out
    }
}
