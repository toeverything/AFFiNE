//! Floating / bottom-docked Callout toolbar (`overlay.callout_toolbar`) and Emoji/Icon
//! picker (`overlay.callout_icon_picker`) aligned with BlockSuite `0.27.5` `callout/configs/toolbar.ts`.

mod data;
mod picker;

pub use data::CALLOUT_ICON_PRESETS;
pub use picker::{RecentIconKind, RecentIcons};

use blocksuite_playground_doc::{read::BlockContent, schema::callout_icon_value};
use ui::{
    AnyElement, Context, FontWeight, MouseButton, ScrollEvent, SharedString, div, prelude::*, px,
};

use y_octo::{Any, SessionValue};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::input_field::single_line_scroll_x;
use super::{
    BlockToolbarSubmenu, ChromeIcon, DocEdit, LinkBar, MeasuredOverlayRect, MenuActionVariant,
    OverlayEffects, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_BORDER,
    POPOVER_EDGE_MARGIN, Placement, SingleLineInputSpec, TOOLBAR_BUTTON, TOOLBAR_CHROME_BORDER,
    TOOLBAR_CHROME_BTN, TOOLBAR_CHROME_GAP, TOOLBAR_CHROME_HEIGHT, TOOLBAR_CHROME_ICON,
    TOOLBAR_CHROME_OFFSET, TOOLBAR_CHROME_PX, TOOLBAR_MENU_MIN_W, TOOLBAR_PADDING, TOOLBAR_RADIUS,
    TOOLBAR_SEP_SLOT, TriggerKey, append_toolbar_groups, chrome_border_color, chrome_icon,
    dismiss_submenu_outside, duotone_text_badge, emit_bar_scroll, emit_val, icon,
    intersect_flow_rect, measured_toolbar_dropdown_body, mount_measured_dropdown,
    overlay_panel_surface, paint_single_line_input_inner_sized, place, place_popover,
    toolbar_chrome_container, toolbar_icon_button, toolbar_menu_icon, toolbar_menu_row,
};

/// 9 semantic Callout background color options matching JS `0.27.5` `callout/configs/toolbar.ts:26-36`.
pub const CALLOUT_BG_COLORS: [(&str, &str); 9] = [
    ("default", "--affine-v2-block-callout-background-grey"),
    ("red", "--affine-v2-block-callout-background-red"),
    ("orange", "--affine-v2-block-callout-background-orange"),
    ("yellow", "--affine-v2-block-callout-background-yellow"),
    ("green", "--affine-v2-block-callout-background-green"),
    ("teal", "--affine-v2-block-callout-background-teal"),
    ("blue", "--affine-v2-block-callout-background-blue"),
    ("purple", "--affine-v2-block-callout-background-purple"),
    ("grey", "--affine-v2-block-callout-background-grey"),
];

/// The menu label of a background color of `CALLOUT_BG_COLORS`.
fn background_label(name: &str) -> Key {
    match name {
        "default" => Key::EditorCalloutToolbarBackgroundDefault,
        "red" => Key::EditorCalloutToolbarBackgroundRed,
        "orange" => Key::EditorCalloutToolbarBackgroundOrange,
        "yellow" => Key::EditorCalloutToolbarBackgroundYellow,
        "green" => Key::EditorCalloutToolbarBackgroundGreen,
        "teal" => Key::EditorCalloutToolbarBackgroundTeal,
        "blue" => Key::EditorCalloutToolbarBackgroundBlue,
        "purple" => Key::EditorCalloutToolbarBackgroundPurple,
        "grey" => Key::EditorCalloutToolbarBackgroundGrey,
        _ => Key::EditorCalloutToolbarBackgroundTitle,
    }
}

/// Actions offered by the Callout toolbar and icon picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalloutAction {
    ToggleIconPicker,
    SetIcon(String),
    SetGlyph {
        name: &'static str,
        color: Option<String>,
    },
    SetBackground(String),
    Delete,
}

impl Overlays {
    /// Open or toggle the Callout emoji/icon picker for `block_id`.
    pub fn toggle_callout_icon_picker(&mut self, block_id: String) -> bool {
        if self.callout_icon_picker_is_open_for(&block_id) {
            self.callout_icon_picker_block = None;
        } else {
            self.close_block_submenu();
            self.toolbar = None;
            self.callout_picker_open_seq = self.callout_picker_open_seq.wrapping_add(1);
            self.callout_icon_picker_block = Some(block_id);
        }
        true
    }

    pub fn callout_icon_picker_is_open_for(&self, block_id: &str) -> bool {
        self.callout_icon_picker_block.as_deref() == Some(block_id)
    }

    /// Check that the picker is still open for the same block and scope.
    pub fn callout_picker_is_current(&self, scope: (u64, u64), block_id: &str) -> bool {
        scope == (self.reset_generation, self.callout_picker_open_seq)
            && self.callout_icon_picker_is_open_for(block_id)
    }

    /// Close the Callout emoji/icon picker if open.
    pub fn close_callout_icon_picker(&mut self) -> bool {
        self.callout_icon_picker_block.take().is_some()
    }

    pub(super) fn handle_callout_action(
        &mut self,
        block_id: &str,
        action: &CalloutAction,
        effects: &mut OverlayEffects,
    ) {
        match action {
            CalloutAction::ToggleIconPicker => {
                effects.redraw = self.toggle_callout_icon_picker(block_id.to_string());
            }
            CalloutAction::SetIcon(_) | CalloutAction::SetGlyph { .. } => {
                let value = match action {
                    CalloutAction::SetIcon(emoji) => callout_icon_value(emoji),
                    CalloutAction::SetGlyph { name, color } => {
                        let Some(name) = name.strip_suffix("Icon") else {
                            return;
                        };
                        SessionValue::Map(
                            [
                                ("type", "affine-icon"),
                                ("name", name),
                                (
                                    "color",
                                    color
                                        .as_deref()
                                        .unwrap_or("var(--affine-v2-block-callout-icon-blue)"),
                                ),
                            ]
                            .map(|(key, value)| {
                                (
                                    key.to_owned(),
                                    SessionValue::Any(Any::String(value.to_owned())),
                                )
                            })
                            .to_vec(),
                        )
                    }
                    _ => return,
                };
                self.callout_icon_picker_block = None;
                effects.edits.push(DocEdit::SetCalloutIcon {
                    block_id: block_id.to_string(),
                    value,
                });
                effects.redraw = true;
            }
            CalloutAction::SetBackground(bg) => {
                let wire = if bg.eq_ignore_ascii_case("default") {
                    "grey".to_string()
                } else {
                    bg.clone()
                };
                effects.edits.push(DocEdit::SetProp {
                    block_id: block_id.to_string(),
                    key: "prop:backgroundColorName",
                    value: y_octo::Any::String(wire),
                });
                effects.redraw = true;
            }
            CalloutAction::Delete => {
                self.callout_icon_picker_block = None;
            }
        }
    }

    pub(super) fn render_callout_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.callout_toolbar_rect = None;
        self.callout_icon_picker_rect = None;
        let close_if_callout = |overlays: &mut Overlays| {
            if matches!(
                overlays.block_submenu,
                Some(BlockToolbarSubmenu::CalloutColor(_) | BlockToolbarSubmenu::CalloutMore(_))
            ) {
                overlays.close_block_submenu();
            }
        };
        if scene.page_readonly
            || self.callout_icon_picker_block.as_deref().is_some_and(|id| {
                !matches!(
                    scene.snapshot.block(id).map(|node| &node.content),
                    Some(BlockContent::Callout { .. })
                )
            })
        {
            self.close_callout_icon_picker();
            close_if_callout(self);
            return Vec::new();
        }
        let Some(block_id) = self
            .callout_icon_picker_block
            .as_deref()
            .or(scene.selected_callout_block)
        else {
            close_if_callout(self);
            return Vec::new();
        };
        let block_id_owned = block_id.to_string();
        let Some(flow_block) = scene.layout.block(block_id) else {
            close_if_callout(self);
            return Vec::new();
        };
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            close_if_callout(self);
            return Vec::new();
        }
        let Some((current_icon, raw_bg)) =
            scene
                .snapshot
                .block(block_id)
                .and_then(|n| match &n.content {
                    BlockContent::Callout {
                        icon,
                        background_color,
                        ..
                    } => Some((
                        icon.trim().to_string(),
                        background_color
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or("")
                            .to_ascii_lowercase(),
                    )),
                    _ => None,
                })
        else {
            close_if_callout(self);
            return Vec::new();
        };

        let touch = scene.is_touch || scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let btn_h = if touch { 44.0 } else { TOOLBAR_BUTTON };
        let btn_w = if touch { 44.0 } else { TOOLBAR_BUTTON };
        let vp = scene.popover_viewport();
        let pad = TOOLBAR_PADDING;
        let chrome = 2.0 * (pad + POPOVER_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let hover_bg = palette.hover;
        let danger = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(palette.icon);
        let picker_open = self.callout_icon_picker_is_open_for(&block_id_owned);

        let icon_btn_ev = OverlayEvent::CalloutAction {
            block_id: block_id_owned.clone(),
            action: CalloutAction::ToggleIconPicker,
        };
        let icon_snap_label = if current_icon.is_empty() {
            Key::EditorCalloutToolbarAddIcon.t(scene.locale)
        } else {
            current_icon.as_str()
        };
        let mut icon_btn = div()
            .id("callout-tb-icon")
            .flex_none()
            .w(px(btn_w))
            .h(px(btn_h))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(picker_open, |el| el.bg(palette.brand.opacity(0.14)))
            .hover(move |s| s.bg(hover_bg))
            .text_size(px(15.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, icon_btn_ev))
            .snapshot(
                ui::snap_id!("overlay.callout_toolbar.icon"),
                Some(ui::snap_id!("overlay.callout_toolbar")),
            )
            .snapshot_focused(picker_open)
            .snapshot_text(icon_snap_label);
        icon_btn = if current_icon.is_empty() {
            icon_btn.child(chrome_icon(ChromeIcon::Smile, 16.0, palette.icon))
        } else if let Some(glyph) = ui_tokens::icons::icon_by_name(&format!("{current_icon}Icon")) {
            icon_btn.child(icon(glyph.name, 16.0, palette.icon))
        } else {
            icon_btn.child(current_icon.clone())
        };

        let del_ev = OverlayEvent::CalloutAction {
            block_id: block_id_owned.clone(),
            action: CalloutAction::Delete,
        };
        let del_btn = div()
            .id("callout-tb-delete")
            .flex_none()
            .w(px(btn_w))
            .h(px(btn_h))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, del_ev))
            .snapshot(
                ui::snap_id!("overlay.callout_toolbar.delete"),
                Some(ui::snap_id!("overlay.callout_toolbar")),
            )
            .child(icon("DeleteIcon", 16.0, danger));

        let mut out = Vec::new();
        let rect = if touch {
            close_if_callout(self);
            let hit_box = 44.0_f32;
            let dot = 24.0_f32;
            let gap = 2.0_f32;
            let sep_slot = 9.0_f32;
            let content_w = 9.0 * hit_box + 8.0 * gap;
            let pinned_w = 2.0 * (btn_w + sep_slot) + 4.0 * gap;
            let width = (content_w + pinned_w + chrome).min(max_w).round();
            let height = (btn_h + chrome).round();
            let avail_w = (width - chrome - pinned_w).max(hit_box);
            let max_scroll = (content_w - avail_w).max(0.0).ceil();
            let scroll_key = format!("co:{block_id_owned}");
            let scroll_x = self.sync_touch_bar_scroll(&scroll_key, max_scroll);

            let rect = super::helpers::place_touch_docked_toolbar(vp, width, height);
            self.callout_toolbar_rect = Some(rect);

            let mut swatch_items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)> = Vec::new();
            for (name, css_var) in CALLOUT_BG_COLORS {
                let selected = if name == "default" {
                    raw_bg.is_empty() || raw_bg == "default"
                } else {
                    raw_bg == name
                };
                let fill = palette
                    .theme
                    .css_var(css_var)
                    .unwrap_or(palette.background_secondary);
                let border_col = if selected {
                    palette.brand
                } else {
                    palette.border
                };
                let ev = OverlayEvent::CalloutAction {
                    block_id: block_id_owned.clone(),
                    action: CalloutAction::SetBackground(name.to_string()),
                };
                let click_handler = emit_val(cx, ev);
                swatch_items.push((
                    hit_box,
                    Box::new(move |fully_visible| {
                        let mut el = div()
                            .id(SharedString::from(format!("callout-bg-{name}")))
                            .w(px(hit_box))
                            .h(px(hit_box))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(click_handler)
                            .child(
                                div()
                                    .w(px(dot))
                                    .h(px(dot))
                                    .rounded(px(dot * 0.5))
                                    .bg(fill)
                                    .border_1()
                                    .border_color(border_col),
                            );
                        if fully_visible {
                            el = el
                                .snapshot(
                                    ui::snap_id!("overlay.callout_toolbar.bg.{name}"),
                                    Some(ui::snap_id!("overlay.callout_toolbar")),
                                )
                                .snapshot_focused(selected)
                                .snapshot_text(name);
                        }
                        el.into_any_element()
                    }),
                ));
            }
            let strip = Self::build_touch_scroll_strip(
                avail_w,
                btn_h,
                gap,
                scroll_x,
                palette,
                swatch_items,
            );
            let bar = place(rect)
                .id("callout-toolbar")
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(emit_bar_scroll(cx, |event: &ScrollEvent| {
                    OverlayEvent::TouchContextBarScroll(crate::scroll::strip_delta(event))
                }))
                .p(px(pad))
                .rounded(px(TOOLBAR_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
                .flex()
                .items_center()
                .gap(px(gap))
                .snapshot(
                    ui::snap_id!("overlay.callout_toolbar"),
                    Some(ui::snap_id!("root.canvas")),
                )
                .child(icon_btn)
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                )
                .child(strip)
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
                )
                .child(del_btn);
            out.push(bar.into_any_element());
            rect
        } else {
            // Desktop toolbar for background, icon, and more actions.
            if matches!(
                &self.block_submenu,
                Some(
                    BlockToolbarSubmenu::CalloutColor(id) | BlockToolbarSubmenu::CalloutMore(id)
                ) if id == &block_id_owned
            ) {
                self.dismiss_hidden_block_submenu();
            }
            let btn = TOOLBAR_CHROME_BTN;
            let menu_btn_w = btn + 12.0;
            let group_gap = TOOLBAR_CHROME_GAP;
            let sep_w = TOOLBAR_SEP_SLOT;
            let color_open = matches!(
                &self.block_submenu,
                Some(BlockToolbarSubmenu::CalloutColor(id)) if id == &block_id_owned
            );
            let more_open = matches!(
                &self.block_submenu,
                Some(BlockToolbarSubmenu::CalloutMore(id)) if id == &block_id_owned
            );

            let group_widths = [menu_btn_w, menu_btn_w, btn];
            let seps = group_widths.len() - 1;
            let items_total: f32 = group_widths.iter().sum();
            let slots = group_widths.len() + seps;
            let inner_w = items_total + seps as f32 * sep_w + (slots - 1) as f32 * group_gap;
            let chrome_x = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER);
            let width = (inner_w + chrome_x).min(max_w).round();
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
            self.callout_toolbar_rect = Some(rect);
            let bar_clip = intersect_flow_rect(rect, vp);

            let mut cursor_x = rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;
            let btn_y = rect.y + (TOOLBAR_CHROME_HEIGHT - btn) * 0.5;

            let dropdown_icon = |symbol, active| {
                let ink = if active { palette.brand } else { palette.icon };
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.0))
                    .child(chrome_icon(symbol, TOOLBAR_CHROME_ICON, ink))
                    .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, ink))
                    .into_any_element()
            };
            let color_btn = self.trigger_bounds.probe(
                TriggerKey::ToolbarButton("callout", "callout-tb-color"),
                scene.pane_origin,
                bar_clip,
                toolbar_icon_button(
                    "callout-tb-color",
                    ui::snap_id!("overlay.callout_toolbar.color"),
                    ui::snap_id!("overlay.callout_toolbar"),
                    Key::EditorCalloutToolbarBackgroundColor.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, menu_btn_w, btn),
                    color_open,
                    true,
                    dropdown_icon(ChromeIcon::Palette, color_open),
                    OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::CalloutColor(
                        block_id_owned.clone(),
                    )),
                    palette,
                    cx,
                ),
            );
            cursor_x += menu_btn_w + group_gap + sep_w + group_gap;

            let emoji_btn = toolbar_icon_button(
                "callout-tb-icon",
                ui::snap_id!("overlay.callout_toolbar.icon"),
                ui::snap_id!("overlay.callout_toolbar"),
                Key::EditorCalloutToolbarChangeIcon.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, menu_btn_w, btn),
                picker_open,
                true,
                dropdown_icon(ChromeIcon::Smile, picker_open),
                OverlayEvent::CalloutAction {
                    block_id: block_id_owned.clone(),
                    action: CalloutAction::ToggleIconPicker,
                },
                palette,
                cx,
            );
            cursor_x += menu_btn_w + group_gap + sep_w + group_gap;

            let more_ink = if more_open {
                palette.brand
            } else {
                palette.icon
            };
            let more_btn = self.trigger_bounds.probe(
                TriggerKey::ToolbarButton("callout", "callout-tb-more"),
                scene.pane_origin,
                bar_clip,
                toolbar_icon_button(
                    "callout-tb-more",
                    ui::snap_id!("overlay.callout_toolbar.more"),
                    ui::snap_id!("overlay.callout_toolbar"),
                    Key::EditorCommonMore.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    more_open,
                    true,
                    chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                    OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::CalloutMore(
                        block_id_owned.clone(),
                    )),
                    palette,
                    cx,
                ),
            );

            let bar = append_toolbar_groups(
                toolbar_chrome_container(
                    "callout-toolbar",
                    rect,
                    1.0,
                    true,
                    ui::snap_id!("overlay.callout_toolbar"),
                    palette,
                ),
                vec![vec![color_btn], vec![emoji_btn], vec![more_btn]],
                palette,
            );
            out.push(bar.into_any_element());

            if color_open {
                if let Some(trigger) = self
                    .trigger_bounds
                    .take(&TriggerKey::ToolbarButton("callout", "callout-tb-color"))
                {
                    self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
                    let heading_h = 22.0_f32;
                    let mut panel = measured_toolbar_dropdown_body(
                        "callout-color-menu",
                        TOOLBAR_MENU_MIN_W,
                        vp,
                        1.0,
                        true,
                        ui::snap_id!("overlay.callout_toolbar.color_menu"),
                        ui::snap_id!("overlay.callout_toolbar"),
                        palette,
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(heading_h))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(Key::EditorCalloutToolbarBackgroundTitle.t(scene.locale)),
                    );
                    let border = chrome_border_color(palette);
                    for (name, css_var) in CALLOUT_BG_COLORS {
                        let selected = if name == "default" {
                            raw_bg.is_empty() || raw_bg == "default"
                        } else {
                            raw_bg == name
                        };
                        let fill = palette.theme.css_var(css_var);
                        let label = background_label(name).t(scene.locale);
                        panel = panel.child(toolbar_menu_row(
                            format!("callout-bg-{name}"),
                            ui::snap_id!("overlay.callout_toolbar.bg.{name}"),
                            ui::snap_id!("overlay.callout_toolbar.color_menu"),
                            label,
                            duotone_text_badge(palette.text_primary, fill, border),
                            selected,
                            MenuActionVariant::Normal,
                            true,
                            OverlayEvent::CalloutAction {
                                block_id: block_id_owned.clone(),
                                action: CalloutAction::SetBackground(name.to_string()),
                            },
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
                } else {
                    self.close_block_submenu();
                }
            } else if more_open {
                if let Some(trigger) = self
                    .trigger_bounds
                    .take(&TriggerKey::ToolbarButton("callout", "callout-tb-more"))
                {
                    self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
                    let panel = measured_toolbar_dropdown_body(
                        "callout-more-menu",
                        TOOLBAR_MENU_MIN_W,
                        vp,
                        1.0,
                        true,
                        ui::snap_id!("overlay.callout_toolbar.more_menu"),
                        ui::snap_id!("overlay.callout_toolbar"),
                        palette,
                    )
                    .child(toolbar_menu_row(
                        "callout-tb-delete",
                        ui::snap_id!("overlay.callout_toolbar.delete"),
                        ui::snap_id!("overlay.callout_toolbar.more_menu"),
                        Key::EditorCommonDelete.t(scene.locale),
                        toolbar_menu_icon(
                            &ui_tokens::icons::DELETE,
                            MenuActionVariant::Destructive,
                            palette,
                        ),
                        false,
                        MenuActionVariant::Destructive,
                        true,
                        OverlayEvent::CalloutAction {
                            block_id: block_id_owned.clone(),
                            action: CalloutAction::Delete,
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
                } else {
                    self.close_block_submenu();
                }
            }
            rect
        };

        if picker_open {
            let panel = picker::PickerPanel::new(
                rect,
                block_world,
                block_id_owned,
                current_icon,
                (self.reset_generation, self.callout_picker_open_seq),
                scene,
                *palette,
                cx,
            );
            self.callout_icon_picker_rect = Some(panel.rect);
            out.push(panel.into_any_element());
        }
        out
    }
}
