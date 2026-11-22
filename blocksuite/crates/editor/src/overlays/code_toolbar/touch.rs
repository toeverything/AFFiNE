//! Bottom-docked `>= 44 × 44 pt` horizontally scrollable context toolbar for focused
//! `affine:code` blocks on touch viewports (Phone, Tablet, or touch host).

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, ScrollEvent, div, prelude::*, px,
};

use crate::{
    block_flow::{CodePreviewKind, FlowRect, FormFactor, resolve_code_line_number_default},
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    CodeMoreActionKind, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_BORDER,
    POPOVER_EDGE_MARGIN, TOOLBAR_PADDING, TOOLBAR_RADIUS, display_code_language, emit, icon, place,
    place_touch_docked_toolbar,
};

use super::CodeToolbarTarget;

type TouchItem<'a> = (f32, Box<dyn FnOnce(bool) -> AnyElement + 'a>);

impl Overlays {
    /// Vertical height reserved at the bottom of the viewport by the docked touch code
    /// toolbar and its outer margin, matching [`Self::render_touch_code_toolbar`].
    pub fn touch_code_toolbar_reserved_height(
        &self,
        is_touch_or_mobile: bool,
        has_focused_code: bool,
    ) -> f32 {
        if is_touch_or_mobile && has_focused_code && self.code_lang_picker().is_none() {
            (44.0 + 2.0 * TOOLBAR_PADDING + 2.0 * POPOVER_BORDER).round() + POPOVER_EDGE_MARGIN
        } else {
            0.0
        }
    }

    /// Render the bottom-docked `>= 44 × 44 pt` code block context bar on touch viewports
    /// when a code block holds the caret or whole-block selection.
    pub(crate) fn render_touch_code_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        self.code_toolbar_rect = None;
        self.touch_code_more_anchor = None;
        let touch =
            scene.is_touch || matches!(scene.form_factor, FormFactor::Phone | FormFactor::Tablet);
        if !touch || self.code_lang_picker().is_some() {
            return None;
        }
        let block_id = scene.focused_code_block?;
        let flow_block = scene.layout.block(block_id)?;
        let block_world = flow_block.rect();
        if !scene.anchor_visible(&block_world) {
            return None;
        }
        let node = scene.snapshot.block(block_id)?;
        let (code_lang, code_wrap, code_line_number, code_collapsed) = match &node.content {
            BlockContent::Code { language, wrap, .. } => (
                language.as_str(),
                *wrap,
                node.props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| {
                        resolve_code_line_number_default(
                            scene.default_code_line_numbers,
                            scene.form_factor,
                        )
                    }),
                node.props
                    .get("prop:collapsed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            ),
            _ => return None,
        };
        let preview_kind = CodePreviewKind::from_language(code_lang)
            .filter(|k| crate::block_flow::code_preview_supported(*k));
        let in_preview = flow_block.body.text.is_none();
        let copied = self.copied_block() == Some(block_id);

        let btn = 44.0_f32;
        let vp = scene.popover_viewport();
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let compact = max_w < 400.0;
        let gap = if compact { 0.0 } else { 2.0 };
        let sep_slot = if compact { 6.0 } else { 9.0 };
        let chrome = 2.0 * (TOOLBAR_PADDING + POPOVER_BORDER);
        let pinned_right_w = btn
            + gap
            + if scene.page_readonly {
                0.0
            } else {
                sep_slot + btn + 2.0 * gap
            };
        let hover_bg = palette.hover;
        let brand_bg = palette.brand.opacity(0.14);
        let danger = palette.error;
        let snap_prefix = flow_block.snapshot_id();
        let target = CodeToolbarTarget::new(self, scene, block_id);

        let make_icon_item = |suffix: &'static str,
                              active: bool,
                              label: &'static str,
                              ev: OverlayEvent,
                              glyph: AnyElement,
                              cx: &mut Context<V>|
         -> TouchItem<'_> {
            let click_handler = target.on_click(cx, ev);
            (
                btn,
                Box::new(move |fully_visible| {
                    if !fully_visible {
                        return div().into_any_element();
                    }
                    let face = div()
                        .id("face")
                        .size_full()
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(active, |d| d.bg(brand_bg))
                        .hover(move |s| s.bg(hover_bg))
                        .child(glyph);
                    div()
                        .id(suffix)
                        .flex_none()
                        .w(px(btn))
                        .h(px(btn))
                        .when(suffix == "more", |d| d.p(px(4.0)))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .snapshot(
                            ui::snap_id!("{snap_prefix}.{suffix}"),
                            Some(ui::snap_id!("root.canvas")),
                        )
                        .snapshot_focused(active)
                        .snapshot_text(label)
                        .child(face)
                        .into_any_element()
                }),
            )
        };

        let mut items: Vec<TouchItem<'_>> = Vec::new();

        // 0. Optional leading host action buttons (only on writable pages).
        if !scene.page_readonly {
            let max_host_w = (max_w - chrome - pinned_right_w - 8.0).clamp(btn, 140.0);
            let host_actions = self.host_code_toolbar_actions().to_vec();
            for (index, action) in host_actions.into_iter().enumerate() {
                let item_w = action
                    .toolbar_button_width(btn, 16.0, TYPOGRAPHY.font_xs_px)
                    .clamp(btn, max_host_w);
                let content = action.render_toolbar_content(16.0, TYPOGRAPHY.font_xs_px, palette);
                let click_handler = target.on_click(
                    cx,
                    OverlayEvent::CodeToolbarHostAction {
                        block_id: block_id.to_string(),
                        index,
                    },
                );
                items.push((
                    item_w,
                    Box::new(move |fully_visible| {
                        if !fully_visible {
                            return div().into_any_element();
                        }
                        let face = div()
                            .id("face")
                            .size_full()
                            .overflow_hidden()
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(move |s| s.bg(hover_bg))
                            .child(content);
                        div()
                            .id(action.id)
                            .flex_none()
                            .w(px(item_w))
                            .h(px(btn))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(click_handler)
                            .snapshot(
                                ui::snap_id!("{snap_prefix}.toolbar.{}", action.id),
                                Some(ui::snap_id!("root.canvas")),
                            )
                            .snapshot_text(action.label)
                            .child(face)
                            .into_any_element()
                    }),
                ));
            }
        }

        // 1. Language picker trigger (writable only)
        if !scene.page_readonly {
            let lang_display = display_code_language(code_lang);
            // Leave room for every icon button on a 390 pt dock.
            let lang_w = if compact {
                (max_w - chrome - pinned_right_w - 5.0 * btn).clamp(50.0, 80.0)
            } else {
                80.0
            };
            let lang_padding = if compact { 3.0 } else { 6.0 };
            let chevron_size = if compact { 12.0 } else { 16.0 };
            let lang_ev = OverlayEvent::OpenCodeLangPicker(block_id.to_string());
            let click_handler = target.on_click(cx, lang_ev);
            let text_col = palette.text_primary;
            let chevron = icon("ArrowDownSmallIcon", chevron_size, palette.icon);
            items.push((
                lang_w,
                Box::new(move |fully_visible| {
                    if !fully_visible {
                        return div().into_any_element();
                    }
                    div()
                        .id("lang")
                        .w(px(lang_w))
                        .h(px(btn))
                        .px(px(lang_padding))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(2.0))
                        .overflow_hidden()
                        .cursor_pointer()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_col)
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .child(div().min_w(px(0.0)).truncate().child(lang_display.clone()))
                        .child(div().flex_none().child(chevron))
                        .snapshot(
                            ui::snap_id!("{snap_prefix}.language"),
                            Some(ui::snap_id!("root.canvas")),
                        )
                        .snapshot_text(lang_display)
                        .into_any_element()
                }),
            ));
        }

        // 2. [Code | Preview] toggle (only for supported preview languages)
        if preview_kind.is_some() {
            let preview_w = 64.0_f32;
            let preview_label = if in_preview {
                Key::EditorCodeToolbarCode
            } else {
                Key::EditorCommonPreview
            }
            .t(scene.locale);
            let preview_ev = OverlayEvent::ToggleCodePreview(block_id.to_string());
            let click_handler = target.on_click(cx, preview_ev);
            let text_col = if in_preview {
                palette.brand
            } else {
                palette.text_primary
            };
            items.push((
                preview_w,
                Box::new(move |fully_visible| {
                    if !fully_visible {
                        return div().into_any_element();
                    }
                    div()
                        .id("preview")
                        .w(px(preview_w))
                        .h(px(btn))
                        .px(px(6.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_col)
                        .when(in_preview, |d| d.bg(brand_bg))
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .child(preview_label)
                        .snapshot(
                            ui::snap_id!("{snap_prefix}.preview"),
                            Some(ui::snap_id!("root.canvas")),
                        )
                        .snapshot_focused(in_preview)
                        .snapshot_text(preview_label)
                        .into_any_element()
                }),
            ));
        }

        // 3. Copy (always available)
        let copy_glyph = if copied {
            icon("DoneIcon", 16.0, palette.brand).into_any_element()
        } else {
            icon("CopyIcon", 16.0, palette.icon).into_any_element()
        };
        items.push(make_icon_item(
            "copy",
            copied,
            if copied {
                Key::EditorCommonCopied
            } else {
                Key::EditorCommonCopy
            }
            .t(scene.locale),
            OverlayEvent::CopyCode(block_id.to_string()),
            copy_glyph,
            cx,
        ));

        // 4..7. Writable actions: Caption, Wrap, Line number, Collapse
        if !scene.page_readonly {
            items.push(make_icon_item(
                "caption_btn",
                false,
                Key::EditorCommonCaption.t(scene.locale),
                OverlayEvent::EditCaption {
                    block_id: block_id.to_string(),
                },
                icon("CaptionIcon", 16.0, palette.icon).into_any_element(),
                cx,
            ));
            let wrap_icon = if code_wrap {
                "CancelWrapIcon"
            } else {
                "WrapIcon"
            };
            let wrap_color = if code_wrap {
                palette.brand
            } else {
                palette.icon
            };
            items.push(make_icon_item(
                "wrap",
                code_wrap,
                Key::EditorCodeToolbarWrap.t(scene.locale),
                OverlayEvent::ToggleCodeWrap(block_id.to_string()),
                icon(wrap_icon, 16.0, wrap_color).into_any_element(),
                cx,
            ));
            let ln_color = if code_line_number {
                palette.brand
            } else {
                palette.icon
            };
            items.push(make_icon_item(
                "line_number",
                code_line_number,
                Key::EditorCodeToolbarLineNumber.t(scene.locale),
                OverlayEvent::ToggleCodeLineNumber(block_id.to_string()),
                icon(ui_tokens::icons::NUMBERED_LIST.name, 16.0, ln_color).into_any_element(),
                cx,
            ));
            let (fold_icon, fold_label) = super::fold_button_spec(code_collapsed);
            let fold_color = if code_collapsed {
                palette.brand
            } else {
                palette.icon
            };
            items.push(make_icon_item(
                "collapse",
                code_collapsed,
                fold_label.t(scene.locale),
                OverlayEvent::ToggleCodeCollapsed(block_id.to_string()),
                icon(fold_icon, 16.0, fold_color).into_any_element(),
                cx,
            ));
        }

        let mut content_w = 0.0_f32;
        for (i, (w, _)) in items.iter().enumerate() {
            if i > 0 {
                content_w += gap;
            }
            content_w += *w;
        }
        let width = (content_w + pinned_right_w + chrome).min(max_w).round();
        let height = (btn + chrome).round();
        let avail_w = (width - chrome - pinned_right_w).max(btn);
        let max_scroll = (content_w - avail_w).max(0.0).ceil();
        let scroll_key = format!("code:{block_id}");
        let scroll_x = self.sync_touch_bar_scroll(&scroll_key, max_scroll);

        let rect = place_touch_docked_toolbar(vp, width, height);
        self.code_toolbar_rect = Some(rect);

        let strip = Self::build_touch_scroll_strip(avail_w, btn, gap, scroll_x, palette, items);
        let mut root = place(rect)
            .id(target.element_id("code-touch-toolbar"))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
            .on_scroll(emit(cx, |event: &ScrollEvent| {
                let d = event.delta.pixel_delta(px(20.0));
                let dx = f32::from(d.x);
                OverlayEvent::TouchContextBarScroll(if dx != 0.0 { dx } else { f32::from(d.y) })
            }))
            .p(px(TOOLBAR_PADDING))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .flex()
            .items_center()
            .gap(px(gap))
            .snapshot(
                ui::snap_id!("{snap_prefix}.toolbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .child(strip);

        if !scene.page_readonly {
            let del_ev = OverlayEvent::CodeMoreAction {
                block_id: block_id.to_string(),
                action: CodeMoreActionKind::Delete,
            };
            let del_btn = div()
                .id("delete")
                .flex_none()
                .w(px(btn))
                .h(px(btn))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(target.on_click(cx, del_ev))
                .snapshot(
                    ui::snap_id!("{snap_prefix}.delete"),
                    Some(ui::snap_id!("root.canvas")),
                )
                .snapshot_text(Key::EditorCommonDelete.t(scene.locale))
                .child(icon("DeleteIcon", 16.0, danger));
            root = root
                .child(
                    div()
                        .flex_none()
                        .w(px(sep_slot))
                        .h(px(btn))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(1.0)).h(px(20.0)).bg(palette.divider)),
                )
                .child(del_btn);
        }

        let raw_more_anchor = FlowRect::new(
            rect.right() - TOOLBAR_PADDING - POPOVER_BORDER - btn,
            rect.y + TOOLBAR_PADDING + POPOVER_BORDER,
            btn,
            btn,
        );
        let clip_x0 = (rect.x + TOOLBAR_PADDING + POPOVER_BORDER).max(vp.x);
        let clip_y0 = (rect.y + TOOLBAR_PADDING + POPOVER_BORDER).max(vp.y);
        let clip_x1 = (rect.right() - TOOLBAR_PADDING - POPOVER_BORDER).min(vp.right());
        let clip_y1 = (rect.bottom() - TOOLBAR_PADDING - POPOVER_BORDER).min(vp.bottom());
        let ix0 = raw_more_anchor.x.max(clip_x0);
        let iy0 = raw_more_anchor.y.max(clip_y0);
        let ix1 = raw_more_anchor.right().min(clip_x1);
        let iy1 = raw_more_anchor.bottom().min(clip_y1);
        let clipped_more_anchor =
            (ix1 > ix0 && iy1 > iy0).then(|| FlowRect::new(ix0, iy0, ix1 - ix0, iy1 - iy0));
        self.touch_code_more_anchor =
            clipped_more_anchor.map(|anchor| (block_id.to_owned(), anchor));

        let more_open = self
            .code_more_menu()
            .is_some_and(|menu| menu.block_id == block_id);
        let (_, more) = make_icon_item(
            "more",
            more_open,
            Key::EditorCommonMore.t(scene.locale),
            OverlayEvent::ToggleCodeMoreMenu(block_id.to_owned()),
            icon("MoreVerticalIcon", 16.0, palette.icon).into_any_element(),
            cx,
        );
        Some(
            root.child(more(clipped_more_anchor.is_some()))
                .into_any_element(),
        )
    }
}
