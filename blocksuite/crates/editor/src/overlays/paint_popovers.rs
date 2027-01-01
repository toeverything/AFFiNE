use ui::{AnyElement, Context, Window};

use crate::{block_flow::FlowRect, theme::Palette};

use super::*;

/// Side and alignment a popover prefers relative to its anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// Above the anchor, centered on it (`top`).
    Above,
    /// Above the anchor, aligned to its logical start edge (`top-start`: left in LTR, right in RTL).
    AboveStart,
    /// Above the anchor, aligned to its logical end edge (`top-end`: right in LTR, left in RTL).
    AboveEnd,
    /// Below the anchor, centered on it (`bottom`).
    Below,
    /// Below the anchor, aligned to its logical start edge (`bottom-start`: left in LTR, right in RTL).
    BelowStart,
    /// Below the anchor, aligned to its logical end edge (`bottom-end`: right in LTR, left in RTL).
    BelowEnd,
}

/// Side of the anchor a popover ended up on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverSide {
    Above,
    Below,
}

/// Result of [`place_popover`], on the pixel grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedPopover {
    pub rect: FlowRect,
    pub side: PopoverSide,
    /// Whether the popover left its preferred side.
    pub flipped: bool,
}

/// Place a popover of `popover_size` next to `anchor` inside `viewport`, all in screen
/// space, mirroring start/end horizontal alignment in RTL.
pub fn place_popover(
    anchor: FlowRect,
    popover_size: (f32, f32),
    viewport: FlowRect,
    preferred: Placement,
    direction: ui::Direction,
    gap: f32,
    edge_margin: f32,
) -> PlacedPopover {
    let (width, height) = popover_size;
    let top_limit = viewport.y + edge_margin;
    let bottom_limit = viewport.bottom() - edge_margin;
    let above_y = anchor.y - gap - height;
    let below_y = anchor.bottom() + gap;
    let fits_above = above_y >= top_limit;
    let fits_below = below_y + height <= bottom_limit;

    let preferred_side = match preferred {
        Placement::Above | Placement::AboveStart | Placement::AboveEnd => PopoverSide::Above,
        Placement::Below | Placement::BelowStart | Placement::BelowEnd => PopoverSide::Below,
    };
    let side = match (preferred_side, fits_above, fits_below) {
        (PopoverSide::Above, true, _) | (PopoverSide::Below, true, false) => PopoverSide::Above,
        (PopoverSide::Below, _, true) | (PopoverSide::Above, false, true) => PopoverSide::Below,
        (preferred_side, false, false) => {
            let room_above = anchor.y - viewport.y;
            let room_below = viewport.bottom() - anchor.bottom();
            if room_above > room_below {
                PopoverSide::Above
            } else if room_below > room_above {
                PopoverSide::Below
            } else {
                preferred_side
            }
        }
    };
    let y = match side {
        PopoverSide::Above => above_y,
        PopoverSide::Below => below_y,
    };
    let y = y.min(bottom_limit - height).max(top_limit);

    let x = match preferred {
        Placement::Above | Placement::Below => anchor.x + (anchor.w - width) / 2.0,
        Placement::AboveStart | Placement::BelowStart => {
            if direction.is_rtl() {
                anchor.right() - width
            } else {
                anchor.x
            }
        }
        Placement::AboveEnd | Placement::BelowEnd => {
            if direction.is_rtl() {
                anchor.x
            } else {
                anchor.right() - width
            }
        }
    };
    let left_limit = viewport.x + edge_margin;
    let x = x
        .min(viewport.right() - edge_margin - width)
        .max(left_limit);

    PlacedPopover {
        rect: FlowRect::new(x.round(), y.round(), width, height),
        side,
        flipped: side != preferred_side,
    }
}

impl Overlays {
    /// Build the popovers in editor pane coordinates: the formatting
    /// toolbar, slash menu, `@` linked-doc menu, link/reference popup, equation/bookmark
    /// prompts, block action menu, and mobile keyboard toolbar. Call after [`Overlays::page_layer`]
    /// in the same frame.
    pub fn popovers<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        let toolbar_els = self.render_toolbar(scene, palette, now_ms, window, cx);
        let toolbar_shown = !toolbar_els.is_empty();
        elements.extend(toolbar_els);
        elements.extend(self.render_touch_code_toolbar(scene, palette, cx));
        let image_els = self.render_image_toolbar(scene, palette, cx);
        let image_shown = !image_els.is_empty();
        elements.extend(image_els);
        let attachment_els = self.render_attachment_toolbar(scene, palette, cx);
        let attachment_shown = !attachment_els.is_empty();
        elements.extend(attachment_els);
        elements.extend(self.render_audio_rate_menu(scene, palette, cx));
        let bookmark_els = self.render_bookmark_toolbar(scene, palette, cx);
        let bookmark_shown = !bookmark_els.is_empty();
        elements.extend(bookmark_els);
        let embed_els = self.render_embed_toolbar(scene, palette, cx);
        let embed_shown = !embed_els.is_empty();
        elements.extend(embed_els);
        let callout_els = self.render_callout_toolbar(scene, palette, cx);
        let callout_shown = !callout_els.is_empty();
        elements.extend(callout_els);
        elements.extend(self.render_code_lang_picker(scene, palette, now_ms, window, cx));
        elements.extend(self.render_code_more_menu(scene, palette, now_ms, window, cx));
        elements.extend(self.render_slash(scene, palette, now_ms, cx));
        elements.extend(self.render_linked_doc(scene, palette, now_ms, cx));
        elements.extend(self.render_linked_doc_date_picker(scene, palette, now_ms, cx));
        let link_popup_els = self.render_link_popup(scene, palette, now_ms, cx);
        let link_popup_shown = !link_popup_els.is_empty();
        elements.extend(link_popup_els);
        elements.extend(self.render_equation(scene, palette, now_ms, window, cx));
        elements.extend(self.render_bookmark(scene, palette, now_ms, window, cx));
        elements.extend(self.render_keyboard_toolbar(scene, palette, cx));
        let is_desktop =
            !scene.is_touch && scene.form_factor == crate::block_flow::FormFactor::Desktop;
        let active_toolbar_rects = [
            self.open_toolbar()
                .filter(|tb| {
                    toolbar_shown
                        && tb.submenu.is_none()
                        && !(self.keyboard_toolbar.visible
                            || scene.suppress_floating_format_buttons
                            || (tb.link.is_some() && tb.standalone_link_block_id.is_some()))
                })
                .and_then(|tb| tb.rect),
            image_shown.then_some(self.image_toolbar_rect).flatten(),
            attachment_shown
                .then_some(self.attachment_toolbar_rect)
                .flatten(),
            bookmark_shown
                .then_some(self.bookmark_toolbar_rect)
                .flatten(),
            embed_shown.then_some(self.embed_toolbar_rect).flatten(),
            callout_shown.then_some(self.callout_toolbar_rect).flatten(),
            link_popup_shown
                .then(|| self.link_popup().and_then(|popup| popup.rect))
                .flatten(),
        ];
        let code_toolbar_rect = self.desktop_code_toolbar_screen_rect(scene);
        let keep_tooltip = is_desktop
            && !self.toolbar_tooltips_suppressed()
            && self.hovered_tooltip.as_ref().is_some_and(|tip| {
                let (cx, cy) = tip.center();
                code_toolbar_rect.is_some_and(|rect| {
                    rect.contains(cx, cy) || (cy >= rect.y - 4.0 && cy <= rect.bottom() + 4.0)
                }) || self.active_note_code_toolbars.iter().any(|(_, rect)| {
                    rect.contains(cx, cy)
                        || (cx >= rect.x - 4.0
                            && cx <= rect.right() + 4.0
                            && cy >= rect.y - 4.0
                            && cy <= rect.bottom() + 4.0)
                }) || active_toolbar_rects
                    .into_iter()
                    .flatten()
                    .any(|rect| rect.contains(cx, cy))
            });
        if !keep_tooltip {
            self.hovered_tooltip = None;
        }
        if let Some(tip) = self.hovered_tooltip.as_ref() {
            elements.push(render_toolbar_tooltip(
                tip,
                scene.popover_viewport(),
                palette,
            ));
        }
        self.trigger_bounds.clear();
        elements
    }

    /// Render the fullscreen `affine:image` Lightbox above all popovers when open.
    pub fn render_lightbox<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        images: &std::collections::HashMap<String, crate::block_flow::ImageSlot>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        self.render_image_lightbox(scene, images, palette, now_ms, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_below_centers_on_anchor_and_clamps_to_viewport() {
        let viewport = FlowRect::new(0.0, 0.0, 1280.0, 800.0);
        let wide_anchor = FlowRect::new(260.0, 120.0, 760.0, 48.0);
        let placed = place_popover(
            wide_anchor,
            (268.0, 72.0),
            viewport,
            Placement::Below,
            ui::Direction::Ltr,
            8.0,
            8.0,
        );
        assert_eq!(placed.side, PopoverSide::Below);
        assert!(!placed.flipped);
        let anchor_cx = wide_anchor.x + wide_anchor.w / 2.0;
        let pop_cx = placed.rect.x + placed.rect.w / 2.0;
        assert!((pop_cx - anchor_cx).abs() <= 1.0, "{pop_cx} vs {anchor_cx}");

        let left_anchor = FlowRect::new(4.0, 120.0, 60.0, 48.0);
        let clamped_left = place_popover(
            left_anchor,
            (268.0, 72.0),
            viewport,
            Placement::Below,
            ui::Direction::Ltr,
            8.0,
            8.0,
        );
        assert_eq!(clamped_left.rect.x, 8.0);

        let right_anchor = FlowRect::new(1210.0, 120.0, 60.0, 48.0);
        let clamped_right = place_popover(
            right_anchor,
            (268.0, 72.0),
            viewport,
            Placement::Below,
            ui::Direction::Ltr,
            8.0,
            8.0,
        );
        assert_eq!(clamped_right.rect.x, 1280.0 - 8.0 - 268.0);
    }

    #[test]
    fn place_popover_mirrors_start_and_end_in_rtl_and_clamps() {
        let viewport = FlowRect::new(0.0, 48.0, 1280.0, 752.0);
        let anchor = FlowRect::new(500.0, 300.0, 60.0, 30.0);
        let size = (200.0, 80.0);
        let gap = 8.0;
        let margin = 12.0;

        let cases = [
            (
                Placement::Above,
                ui::Direction::Ltr,
                430.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::Above,
                ui::Direction::Rtl,
                430.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::AboveStart,
                ui::Direction::Ltr,
                500.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::AboveStart,
                ui::Direction::Rtl,
                360.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::AboveEnd,
                ui::Direction::Ltr,
                360.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::AboveEnd,
                ui::Direction::Rtl,
                500.0,
                212.0,
                PopoverSide::Above,
            ),
            (
                Placement::Below,
                ui::Direction::Ltr,
                430.0,
                338.0,
                PopoverSide::Below,
            ),
            (
                Placement::Below,
                ui::Direction::Rtl,
                430.0,
                338.0,
                PopoverSide::Below,
            ),
            (
                Placement::BelowStart,
                ui::Direction::Ltr,
                500.0,
                338.0,
                PopoverSide::Below,
            ),
            (
                Placement::BelowStart,
                ui::Direction::Rtl,
                360.0,
                338.0,
                PopoverSide::Below,
            ),
            (
                Placement::BelowEnd,
                ui::Direction::Ltr,
                360.0,
                338.0,
                PopoverSide::Below,
            ),
            (
                Placement::BelowEnd,
                ui::Direction::Rtl,
                500.0,
                338.0,
                PopoverSide::Below,
            ),
        ];
        for (placement, dir, expected_x, expected_y, expected_side) in cases {
            let placed = place_popover(anchor, size, viewport, placement, dir, gap, margin);
            assert_eq!(placed.side, expected_side, "{placement:?} {dir:?}");
            assert!(!placed.flipped, "{placement:?} {dir:?}");
            assert_eq!(
                placed.rect,
                FlowRect::new(expected_x, expected_y, size.0, size.1),
                "{placement:?} {dir:?}"
            );
        }

        // Clamping near viewport edges and vertical flip preserve RTL logical alignment.
        let clamp_cases = [
            // Near left edge in RTL: anchor.right() - 200 = 80 - 200 = -120 -> clamped to margin 12.
            (
                FlowRect::new(20.0, 300.0, 60.0, 30.0),
                Placement::BelowStart,
                ui::Direction::Rtl,
                12.0,
                PopoverSide::Below,
                false,
            ),
            // Near right edge in RTL: BelowEnd aligns to anchor.x = 1200 -> clamped to 1280 - 12 - 200 = 1068.
            (
                FlowRect::new(1200.0, 300.0, 60.0, 30.0),
                Placement::BelowEnd,
                ui::Direction::Rtl,
                1068.0,
                PopoverSide::Below,
                false,
            ),
            // Vertical flip near bottom in RTL preserves right-aligned start edge.
            (
                FlowRect::new(500.0, 760.0, 60.0, 30.0),
                Placement::BelowStart,
                ui::Direction::Rtl,
                360.0,
                PopoverSide::Above,
                true,
            ),
        ];
        for (a, placement, dir, expected_x, expected_side, expected_flipped) in clamp_cases {
            let placed = place_popover(a, size, viewport, placement, dir, gap, margin);
            assert_eq!(placed.rect.x, expected_x, "{placement:?} {dir:?} {a:?}");
            assert_eq!(placed.side, expected_side, "{placement:?} {dir:?} {a:?}");
            assert_eq!(
                placed.flipped, expected_flipped,
                "{placement:?} {dir:?} {a:?}"
            );
        }
    }
}
