//! Desktop hover-only code block toolbar (`AffineCodeToolbarWidget`), `⋮` More menu,
//! and touch bottom-docked code block context toolbar.

mod more_menu;
mod touch;

use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, Context, FontWeight, Hsla, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::{
        CODE_PADDING, CodePreviewKind, FlowBlock, FlowRect, FormFactor, PAGE_SURFACE_ID,
        PageViewport,
    },
    i18n::Key,
    theme::Palette,
};

use super::{
    COPY_BUTTON_SIZE, EaseOut, MeasuredOverlayRect, OverlayEvent, OverlayHost, OverlayScene,
    Overlays, POPOVER_BORDER, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, Presence,
    TOOLBAR_CHROME_RADIUS, TOOLBAR_PADDING, TOOLBAR_RADIUS, ToolbarTooltip, TriggerKey,
    display_code_language, effective_min_width, emit_bar_scroll, icon, measured_popover, place,
    place_popover, place_touch_docked_toolbar, rect_intersects,
};

use more_menu::CodeToolbarTarget;

/// Delay before the code toolbar begins fading out after the pointer leaves the code block.
pub const CODE_TOOLBAR_LEAVE_DELAY_MS: f64 = 250.0;
/// Opacity fade duration for the code toolbar (`100 ms`).
pub const CODE_TOOLBAR_FADE_MS: f64 = 100.0;
/// Minimum width of the code block `⋮` More menu popover, matching BlockSuite `0.27.5`
/// `data-size="large"` (`176 px` content + `8 px` padding on each side).
pub const CODE_MORE_MENU_MIN_WIDTH: f32 = 192.0;

const CODE_ICON_BTN: f32 = COPY_BUTTON_SIZE;
const CODE_TOOLBAR_H: f32 = 28.0;

/// World-space rectangle of the desktop code block's top-right `⋮` More trigger button.
pub(super) fn desktop_code_more_trigger_world(block_rect: FlowRect) -> FlowRect {
    let (_, pad_x) = CODE_PADDING;
    let bar_w = (block_rect.w - 2.0 * pad_x).max(40.0);
    let bar_x = block_rect.x + pad_x;
    let bar_y = block_rect.y + 4.0;
    FlowRect::new(
        bar_x + bar_w - CODE_ICON_BTN,
        bar_y + (CODE_TOOLBAR_H - CODE_ICON_BTN) * 0.5,
        CODE_ICON_BTN,
        CODE_ICON_BTN,
    )
}

/// Hover & fade state of the desktop code block toolbar.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeToolbarHover {
    pub block_id: String,
    pub fade: EaseOut,
    pub leave_at_ms: Option<f64>,
    pub closing: bool,
}

impl CodeToolbarHover {
    fn opening(block_id: String, now_ms: f64) -> Self {
        Self {
            block_id,
            fade: EaseOut::with_duration(0.0, 1.0, now_ms, CODE_TOOLBAR_FADE_MS),
            leave_at_ms: None,
            closing: false,
        }
    }

    pub(super) fn alpha(&self, now_ms: f64) -> f32 {
        self.fade.value_at(now_ms) as f32
    }

    pub(super) fn in_flight(&self, now_ms: f64) -> bool {
        !self.fade.is_finished(now_ms) || self.leave_at_ms.is_some() || self.closing
    }

    pub(super) fn gone(&self, now_ms: f64) -> bool {
        self.closing && self.fade.is_finished(now_ms)
    }
}

/// Action dispatched from the code block `⋮` More menu or touch docked toolbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeMoreActionKind {
    Wrap,
    LineNumber,
    CopyMarkdown { generation: u64, doc_id: String },
    CopyLink { generation: u64, doc_id: String },
    Duplicate,
    Delete,
}

/// Open state of the code block `⋮` More menu popover (`overlay.code_more_menu`).
///
/// Persists only block identity, open sequence, transition presence, and a frame-scoped
/// measured bounds cell populated by `MeasuredPopover::prepaint`. Screen coordinates are
/// never persisted across frames.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeMoreMenuState {
    pub open_seq: u64,
    pub block_id: String,
    pub presence: Presence,
    measured_state: Rc<Cell<MeasuredOverlayRect>>,
}

impl CodeMoreMenuState {
    /// Pane-local bounds measured during the current frame's `prepaint`, if rendered.
    pub fn measured_rect(&self) -> Option<FlowRect> {
        self.measured_state.get().rect()
    }

    pub(super) fn shields_point(&self, x: f32, y: f32) -> bool {
        self.measured_state.get().shields_point(x, y)
    }

    pub(super) fn is_hidden(&self) -> bool {
        self.measured_state.get().is_hidden()
    }

    pub(super) fn measured_state_cell(&self) -> Rc<Cell<MeasuredOverlayRect>> {
        Rc::clone(&self.measured_state)
    }

    pub(super) fn reset_measured_pending(&self) {
        self.measured_state.set(MeasuredOverlayRect::Pending);
    }

    pub(super) fn clear_measured_hidden(&self) {
        self.measured_state.set(MeasuredOverlayRect::Hidden);
    }
}

impl Overlays {
    /// Active code block `⋮` More menu state, if open (not closing or clipped-hidden).
    pub fn code_more_menu(&self) -> Option<&CodeMoreMenuState> {
        self.code_more_menu
            .as_ref()
            .filter(|m| !m.presence.closing && !m.is_hidden())
    }

    /// Dismiss the code block `⋮` More menu with a fade-out transition.
    pub fn close_code_more_menu(&mut self, now_ms: f64) -> bool {
        match self.code_more_menu.as_mut().filter(|m| !m.presence.closing) {
            Some(menu) => {
                menu.clear_measured_hidden();
                menu.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Toggle the code block `⋮` More menu for `block_id`.
    ///
    /// The menu derives its live trigger anchor every frame from the current layout,
    /// Active Note toolbar prepaint probe, or clipped touch toolbar button.
    pub(super) fn toggle_code_more_menu(&mut self, block_id: String, now_ms: f64) {
        if self
            .code_more_menu()
            .is_some_and(|m| m.block_id == block_id)
        {
            self.close_code_more_menu(now_ms);
            return;
        }
        self.close_code_lang_picker(now_ms);
        self.close_context_menu(now_ms);
        self.hovered_tooltip = None;
        if self.code_toolbar_rect.is_some() {
            // The docked menu occupies the same area as a context toast.
            self.context_toast = None;
        }
        let presence = match self.code_more_menu.take() {
            Some(prev) => {
                prev.clear_measured_hidden();
                prev.presence.reopened(now_ms)
            }
            None => Presence::opening(now_ms),
        };
        self.code_menu_open_seq = self.code_menu_open_seq.wrapping_add(1);
        self.code_more_menu = Some(CodeMoreMenuState {
            open_seq: self.code_menu_open_seq,
            block_id,
            presence,
            measured_state: Rc::new(Cell::new(MeasuredOverlayRect::Pending)),
        });
    }

    /// Reconcile the desktop code toolbar's hover, 250 ms leave delay, and 100 ms opacity fade.
    pub(super) fn sync_code_toolbar_hover(&mut self, scene: &OverlayScene<'_>, now_ms: f64) {
        if scene.is_touch || scene.form_factor != FormFactor::Desktop {
            self.code_toolbar_hover = None;
            return;
        }
        let suppressed = scene.selection.is_some()
            || scene.selected_image_block.is_some()
            || scene.selected_bookmark_block.is_some()
            || scene.selected_callout_block.is_some()
            || scene.selected_latex_block.is_some();

        let pinned_block = self
            .code_lang_picker()
            .map(|p| p.block_id.as_str())
            .or_else(|| self.code_more_menu().map(|m| m.block_id.as_str()))
            .or(scene.selected_code_block)
            .or_else(|| self.copied_block());

        let hovered_code = (!suppressed)
            .then(|| self.hovered.as_deref())
            .flatten()
            .filter(|id| {
                scene
                    .layout
                    .block(id)
                    .is_some_and(|b| matches!(b.body.kind, crate::block_flow::FlowKind::Code))
            });

        let active_target = pinned_block.or(hovered_code).map(str::to_string);

        if let Some(target_id) = active_target {
            match self.code_toolbar_hover.as_mut() {
                Some(state) if state.block_id == target_id => {
                    state.leave_at_ms = None;
                    if state.closing {
                        let cur = state.fade.value_at(now_ms);
                        state.fade = EaseOut::with_duration(cur, 1.0, now_ms, CODE_TOOLBAR_FADE_MS);
                        state.closing = false;
                    }
                }
                _ => {
                    self.code_toolbar_hover = Some(CodeToolbarHover::opening(target_id, now_ms));
                }
            }
            return;
        }

        if let Some(state) = self.code_toolbar_hover.as_mut() {
            if suppressed {
                if !state.closing {
                    let cur = state.fade.value_at(now_ms);
                    state.fade = EaseOut::with_duration(cur, 0.0, now_ms, CODE_TOOLBAR_FADE_MS);
                    state.closing = true;
                    state.leave_at_ms = None;
                }
            } else if !state.closing {
                let leave_start = *state.leave_at_ms.get_or_insert(now_ms);
                if now_ms >= leave_start + CODE_TOOLBAR_LEAVE_DELAY_MS {
                    let cur = state.fade.value_at(now_ms);
                    let fade_start = leave_start + CODE_TOOLBAR_LEAVE_DELAY_MS;
                    state.fade = EaseOut::with_duration(cur, 0.0, fade_start, CODE_TOOLBAR_FADE_MS);
                    state.closing = true;
                    state.leave_at_ms = None;
                }
            }
            if state.gone(now_ms) || scene.layout.block(&state.block_id).is_none() {
                self.code_toolbar_hover = None;
            }
        }
    }

    /// Screen-space rectangle of the active desktop code toolbar, used to validate
    /// [`Self::hovered_tooltip`] persistence across frames.
    pub(super) fn desktop_code_toolbar_screen_rect(
        &self,
        scene: &OverlayScene<'_>,
    ) -> Option<FlowRect> {
        if scene.is_touch || scene.form_factor != FormFactor::Desktop {
            return None;
        }
        let hover_state = self.code_toolbar_hover.as_ref().filter(|s| !s.closing)?;
        let rect = scene.layout.block(&hover_state.block_id)?.rect();
        let (_, pad_x) = CODE_PADDING;
        let bar_rect = FlowRect::new(
            rect.x + pad_x,
            rect.y + 4.0,
            (rect.w - 2.0 * pad_x).max(40.0),
            CODE_TOOLBAR_H,
        );
        if !scene.anchor_visible(&bar_rect) {
            return None;
        }
        Some(scene.world_to_screen(&bar_rect))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_code_toolbar<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        hover_filled: Hsla,
        now_ms: f64,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        if scene.is_touch || scene.form_factor != FormFactor::Desktop {
            return;
        }
        let Some(hover_state) = self
            .code_toolbar_hover
            .as_ref()
            .filter(|s| s.block_id == block.block_id)
        else {
            return;
        };
        let alpha = hover_state.alpha(now_ms);
        if hover_state.closing && alpha <= 0.0 {
            return;
        }
        let interactive = !hover_state.closing;
        let alpha = if interactive { alpha.max(0.01) } else { alpha };

        let copied = self.copied_block() == Some(block.block_id.as_str());
        let (code_lang, code_collapsed) = scene
            .snapshot
            .block(&block.block_id)
            .and_then(|n| match &n.content {
                BlockContent::Code { language, .. } => Some((
                    language.as_str(),
                    n.props
                        .get("prop:collapsed")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )),
                _ => None,
            })
            .unwrap_or(("", false));

        let preview_kind = CodePreviewKind::from_language(code_lang)
            .filter(|k| crate::block_flow::code_preview_supported(*k));
        let in_preview = block.body.text.is_none();

        let (_, pad_x) = CODE_PADDING;
        let bar_rect = FlowRect::new(
            rect.x + pad_x,
            rect.y + 4.0,
            (rect.w - 2.0 * pad_x).max(40.0),
            CODE_TOOLBAR_H,
        );
        if !viewport.intersects(&bar_rect) {
            return;
        }
        let bar_visible = viewport.fully_visible(&bar_rect);

        let btn_bg = palette
            .theme
            .css_var("--affine-v2-button-secondary")
            .unwrap_or(palette.panel);
        let shadow_1 = palette.theme.shadows("--affine-shadow-1");
        let hover_overlay = palette.hover;

        let target = CodeToolbarTarget::new(self, scene, &block.block_id);

        // Left group: language-list-button + optional [Code | Preview] segmented switcher.
        let lang_display = display_code_language(code_lang);
        let lang_ev = OverlayEvent::OpenCodeLangPicker(block.block_id.clone());
        let mut lang_btn = div()
            .id("language")
            .flex_none()
            .h(px(CODE_TOOLBAR_H))
            .px(px(4.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_primary)
            .child(lang_display.clone());
        if !scene.page_readonly {
            // `lang-button.ts`: `icon-button` text in `text-primary`, chevron in `icon/primary`.
            let chevron = palette
                .theme
                .css_var("--affine-v2-icon-primary")
                .unwrap_or(palette.icon);
            lang_btn = lang_btn.child(icon("ArrowDownSmallIcon", 16.0, chevron));
            if interactive {
                lang_btn = lang_btn
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_overlay))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(target.on_click(cx, lang_ev));
            }
        }
        if bar_visible {
            lang_btn = lang_btn
                .snapshot(
                    ui::snap_id!("{}.language", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_text(lang_display);
        }

        let mut left_group = div().flex().items_center().gap(px(6.0)).child(lang_btn);

        if preview_kind.is_some() {
            let seg_bg = palette
                .theme
                .css_var("--affine-v2-layer-background-secondary")
                .unwrap_or(palette.background_secondary);
            let seg_btn = palette
                .theme
                .css_var("--affine-v2-segment-button")
                .unwrap_or(palette.panel);
            let seg_shadow = palette.theme.shadows("--affine-button-shadow");
            let make_seg =
                |label: &'static str, suffix: &'static str, active: bool, cx: &mut Context<V>| {
                    let ev = OverlayEvent::ToggleCodePreview(block.block_id.clone());
                    let mut el = div()
                        .id(suffix)
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(if active {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .when(active, |d| d.bg(seg_btn).shadow(seg_shadow.clone().into()))
                        .child(label);
                    if interactive && !active {
                        el = el
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_overlay))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(target.on_click(cx, ev));
                    }
                    if bar_visible {
                        el = el
                            .snapshot(
                                ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                            )
                            .snapshot_focused(active)
                            .snapshot_text(label);
                    }
                    el
                };
            let seg = div()
                .flex_none()
                .h(px(24.0))
                .p(px(2.0))
                .rounded(px(4.0))
                .bg(seg_bg)
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(make_seg(
                    Key::EditorCodeToolbarCode.t(scene.locale),
                    "preview_code",
                    !in_preview,
                    cx,
                ))
                .child(make_seg(
                    Key::EditorCommonPreview.t(scene.locale),
                    "preview",
                    in_preview,
                    cx,
                ));
            left_group = left_group.child(seg);
        }

        // Right group: borderless 28x28 icon-only buttons (`button/secondary` + `--affine-shadow-1`).
        let mut right_group = div().flex().items_center().gap(px(4.0));
        let pane_origin = scene.pane_origin;
        let attach_tooltip =
            |btn: ui::Stateful<ui::Div>, label: &'static str, cx: &mut Context<V>| {
                let measured = Rc::new(Cell::new(None::<FlowRect>));
                let capture = Rc::clone(&measured);
                btn.relative()
                    .child(
                        ui::canvas(
                            move |bounds, _, _| {
                                capture.set(Some(FlowRect::new(
                                    f32::from(bounds.origin.x) - f32::from(pane_origin.x),
                                    f32::from(bounds.origin.y) - f32::from(pane_origin.y),
                                    f32::from(bounds.size.width),
                                    f32::from(bounds.size.height),
                                )));
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .on_mouse_move(
                        cx.listener(move |view, _: &ui::MouseMoveEvent, window, cx| {
                            if let Some(anchor_screen) = measured.get() {
                                view.dispatch_overlay(
                                    OverlayEvent::SetToolbarTooltip(Some(ToolbarTooltip {
                                        label,
                                        anchor_screen,
                                    })),
                                    window,
                                    cx,
                                );
                            }
                        }),
                    )
            };

        // 0. Optional leading host action buttons (only on writable pages).
        if !scene.page_readonly {
            let host_actions = self.host_code_toolbar_actions();
            for (index, action) in host_actions.iter().enumerate() {
                let mut btn = div()
                    .id(action.id)
                    .flex_none()
                    .h(px(CODE_ICON_BTN))
                    .when(!action.shows_label(), |d| d.w(px(CODE_ICON_BTN)))
                    .rounded(px(4.0))
                    .bg(btn_bg)
                    .shadow(shadow_1.clone().into())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(action.render_toolbar_content(16.0, 12.0, palette));
                if interactive {
                    btn = btn
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_filled))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(target.on_click(
                            cx,
                            OverlayEvent::CodeToolbarHostAction {
                                block_id: block.block_id.clone(),
                                index,
                            },
                        ));
                    if !action.shows_label() {
                        btn = attach_tooltip(btn, action.label, cx);
                    }
                }
                if bar_visible {
                    btn = btn
                        .snapshot(
                            ui::snap_id!("{}.toolbar.{}", block.snapshot_id(), action.id),
                            Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                        )
                        .snapshot_text(action.label);
                }
                right_group = right_group.child(btn);
            }
        }

        // 1. Copy (28x28 in-place DoneIcon swap + toast)
        let copy_ev = OverlayEvent::CopyCode(block.block_id.clone());
        let copy_label = if copied {
            Key::EditorCommonCopied
        } else {
            Key::EditorCodeToolbarCopyCode
        }
        .t(scene.locale);
        let copy_glyph = if copied {
            icon("DoneIcon", 16.0, palette.brand)
        } else {
            icon("CopyIcon", 16.0, palette.icon)
        };
        let mut copy_btn = div()
            .id("copy")
            .flex_none()
            .w(px(CODE_ICON_BTN))
            .h(px(CODE_ICON_BTN))
            .rounded(px(4.0))
            .bg(btn_bg)
            .shadow(shadow_1.clone().into())
            .flex()
            .items_center()
            .justify_center()
            .child(copy_glyph);
        if interactive {
            copy_btn = attach_tooltip(
                copy_btn
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_filled))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(target.on_click(cx, copy_ev)),
                copy_label,
                cx,
            );
        }
        if bar_visible {
            copy_btn = copy_btn
                .snapshot(
                    ui::snap_id!("{}.copy", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                )
                .snapshot_focused(copied)
                .snapshot_text(copy_label);
        }
        right_group = right_group.child(copy_btn);

        let make_icon_btn = |suffix: &'static str,
                             icon_name: &'static str,
                             label: &'static str,
                             show_tooltip: bool,
                             focused: bool,
                             ev: OverlayEvent,
                             cx: &mut Context<V>| {
            let mut el = div()
                .id(suffix)
                .flex_none()
                .w(px(CODE_ICON_BTN))
                .h(px(CODE_ICON_BTN))
                .rounded(px(4.0))
                .bg(btn_bg)
                .shadow(shadow_1.clone().into())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(icon_name, 16.0, palette.icon));
            if interactive {
                el = el
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_filled))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(target.on_click(cx, ev));
                if show_tooltip {
                    el = attach_tooltip(el, label, cx);
                }
            }
            if bar_visible {
                el = el
                    .snapshot(
                        ui::snap_id!("{}.{suffix}", block.snapshot_id()),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    )
                    .snapshot_focused(focused)
                    .snapshot_text(label);
            }
            el
        };

        // 2. Collapse / Expand (28x28, always shown when !readonly)
        if !scene.page_readonly {
            let (fold_icon, fold_label) = fold_button_spec(code_collapsed);
            right_group = right_group.child(make_icon_btn(
                "collapse",
                fold_icon,
                fold_label.t(scene.locale),
                true,
                code_collapsed,
                OverlayEvent::ToggleCodeCollapsed(block.block_id.clone()),
                cx,
            ));

            // 3. Caption (28x28, CaptionIcon, no brand active tint)
            right_group = right_group.child(make_icon_btn(
                "caption_btn",
                "CaptionIcon",
                Key::EditorCommonCaption.t(scene.locale),
                true,
                false,
                OverlayEvent::EditCaption {
                    block_id: block.block_id.clone(),
                },
                cx,
            ));
        }

        // 4. More ⋮ (28x28, MoreVerticalIcon; `.showTooltip=${!this._moreMenuOpen}`)
        let more_open = self
            .code_more_menu()
            .is_some_and(|m| m.block_id == block.block_id);
        right_group = right_group.child(make_icon_btn(
            "more",
            "MoreVerticalIcon",
            Key::EditorCommonMore.t(scene.locale),
            !more_open,
            more_open,
            OverlayEvent::ToggleCodeMoreMenu(block.block_id.clone()),
            cx,
        ));

        let mut bar = place(viewport.to_local(&bar_rect))
            .id(target.element_id("code-toolbar"))
            .flex()
            .items_center()
            .gap(px(4.0))
            .opacity(alpha)
            .child(left_group)
            .child(div().flex_1())
            .child(right_group);
        if bar_visible {
            bar = bar.snapshot(
                ui::snap_id!("{}.toolbar", block.snapshot_id()),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            );
        }
        elements.push(bar.into_any_element());
    }
}

pub(super) fn fold_button_spec(collapsed: bool) -> (&'static str, Key) {
    if collapsed {
        (
            ui_tokens::icons::TOGGLE_RIGHT.name,
            Key::EditorCodeToolbarExpand,
        )
    } else {
        (
            ui_tokens::icons::COLLAPSE.name,
            Key::EditorCodeToolbarCollapse,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_button_spec_matches_blocksuite_code_toolbar_icons_and_labels() {
        assert_eq!(
            fold_button_spec(false),
            (
                ui_tokens::icons::COLLAPSE.name,
                Key::EditorCodeToolbarCollapse
            )
        );
        assert_eq!(
            fold_button_spec(true),
            (
                ui_tokens::icons::TOGGLE_RIGHT.name,
                Key::EditorCodeToolbarExpand
            )
        );
    }

    #[test]
    fn selected_code_block_overrides_active_copied_block_and_falls_back_on_deselect() {
        use std::collections::BTreeSet;
        use std::rc::Rc;

        use blocksuite_playground_doc::read::PageSnapshot;

        use crate::block_flow::{BlockBody, FlowBlock, FlowLayout, FlowStats, page_geometry};
        use crate::overlays::{OverlayScene, Overlays};

        let snapshot = PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: None,
            detached: vec![],
            lookup: Default::default(),
        };
        let make_block = |id: &str, y: f32| FlowBlock {
            block_id: id.into(),
            is_title_block: false,
            x: 80.0,
            y,
            has_gutter_chevron: false,
            args: Default::default(),
            body: Rc::new(BlockBody::test_paragraph(320.0, 60.0)),
        };
        let layout = Rc::new(FlowLayout {
            blocks: vec![make_block("code-a", 100.0), make_block("code-b", 200.0)],
            width: 400.0,
            height: 800.0,
            direction: ui::Direction::Ltr,
            stats: FlowStats::default(),
            lookup: Default::default(),
        });
        let collapsed = BTreeSet::new();
        let make_scene = |selected_code_block: Option<&'static str>| OverlayScene {
            snapshot: &snapshot,
            surface_ref_owner: None,
            layout: &layout,
            geometry: page_geometry(1280.0),
            window: (1280.0, 800.0),
            pane_origin: ui::Point::default(),
            bottom_inset: 0.0,
            bottom_toolbar_inset: 0.0,
            scroll_y: 0.0,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            is_touch: false,
            focused_code_block: None,
            selected_code_block,
            selected_image_block: None,
            can_download_blobs: false,
            can_reload_attachment: false,
            selected_attachment_block: None,
            audio_ui: None,
            selected_bookmark_block: None,
            selected_embed_block: None,
            selected_callout_block: None,
            selected_latex_block: None,
            selection: None,
            selection_inside_callout: false,
            screen_transform: None,
            suppress_floating_format_buttons: false,
            page_readonly: false,
            local_collapsed: &collapsed,
            topbar_height: 0.0,
        };

        let mut overlays = Overlays::new();
        overlays.copied = Some(("code-a".into(), 1));

        // With no block selection during the 1.5s copy window, the toolbar targets code-a.
        overlays.sync_code_toolbar_hover(&make_scene(None), 100.0);
        assert_eq!(
            overlays
                .code_toolbar_hover
                .as_ref()
                .map(|s| s.block_id.as_str()),
            Some("code-a")
        );

        // Selecting code-b during the active copy window switches the toolbar to code-b at once.
        overlays.sync_code_toolbar_hover(&make_scene(Some("code-b")), 200.0);
        assert_eq!(
            overlays
                .code_toolbar_hover
                .as_ref()
                .map(|s| s.block_id.as_str()),
            Some("code-b")
        );

        // Clearing selection during the copy window falls back to code-a.
        overlays.sync_code_toolbar_hover(&make_scene(None), 300.0);
        assert_eq!(
            overlays
                .code_toolbar_hover
                .as_ref()
                .map(|s| s.block_id.as_str()),
            Some("code-a")
        );

        // Once the copy window expires, the toolbar runs the leave delay and fade out.
        assert!(overlays.copied_expired(1));
        overlays.sync_code_toolbar_hover(&make_scene(None), 1600.0);
        assert!(
            overlays
                .code_toolbar_hover
                .as_ref()
                .is_some_and(|s| s.leave_at_ms == Some(1600.0) && !s.closing)
        );
        overlays.sync_code_toolbar_hover(&make_scene(None), 1600.0 + CODE_TOOLBAR_LEAVE_DELAY_MS);
        assert!(
            overlays
                .code_toolbar_hover
                .as_ref()
                .is_some_and(|s| s.closing)
        );
        overlays.sync_code_toolbar_hover(
            &make_scene(None),
            1600.0 + CODE_TOOLBAR_LEAVE_DELAY_MS + CODE_TOOLBAR_FADE_MS,
        );
        assert!(overlays.code_toolbar_hover.is_none());
    }
}
