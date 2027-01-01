//! The new-link popover: the `create` template of BlockSuite `LinkPopup`
//! (`link-popup.ts` and its `styles.ts`). One link input and a `DoneIcon` confirm button
//! sit below the selection while the formatting buttons hide.

use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window, div,
    prelude::*, px,
};

use crate::{block_flow::FlowRect, i18n::Key, theme::Palette};

use super::link_fields::{LinkFieldStyle, render_link_field};
use super::*;

/// `.affine-link-popover-input`: `min-width: 280px; height: 30px; padding: 4px 10px`.
const INPUT_WIDTH: f32 = 280.0;
const INPUT_HEIGHT: f32 = 30.0;
const INPUT_PADDING_X: f32 = 10.0;
const INPUT_RADIUS: f32 = 4.0;
/// `.affine-link-popover.create`: `padding: 8px; gap: 12px`.
const BODY_PADDING: f32 = 8.0;
const BODY_GAP: f32 = 12.0;
/// `panelBaseStyle`: `padding: 0 6px; border: 0.5px`.
const PANEL_PADDING_X: f32 = 6.0;
const PANEL_BORDER: f32 = 0.5;
/// `editor-icon-button` with `iconSize: 24px` and its default 2px padding.
const CONFIRM_ICON: f32 = 24.0;
const CONFIRM_SIZE: f32 = CONFIRM_ICON + 4.0;
const CONFIRM_RADIUS: f32 = 4.0;
/// `offset(10)` and `shift({ padding: 6 })` of the popover position.
const POPOVER_OFFSET: f32 = 10.0;
const POPOVER_SHIFT_PADDING: f32 = 6.0;
/// `affine-popover-fade-in` starts `3px` above its place and comes down.
const FADE_RISE: f32 = 3.0;

pub(super) const LINK_CREATE_WIDTH: f32 =
    2.0 * (PANEL_BORDER + PANEL_PADDING_X + BODY_PADDING) + INPUT_WIDTH + BODY_GAP + CONFIRM_SIZE;
pub(super) const LINK_CREATE_HEIGHT: f32 = 2.0 * (PANEL_BORDER + BODY_PADDING) + INPUT_HEIGHT;

impl Overlays {
    /// Paint the new-link popover of the open toolbar. A closing toolbar paints nothing:
    /// the popover goes at once, as BlockSuite removes it on abort.
    pub(super) fn render_link_create<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let toolbar = self.toolbar.as_mut()?;
        if toolbar.presence.closing || !scene.anchor_visible(&toolbar.selection.anchor_world) {
            return None;
        }
        let fade = toolbar
            .link_create_fade
            .map_or(1.0, |fade| fade.value_at(now_ms) as f32);
        let anchor = scene.world_to_screen(&toolbar.selection.anchor_world);
        let viewport = scene.popover_viewport();
        // A window narrower than the popover takes the difference from the input, so the
        // popover keeps the shift padding on both sides.
        let width = LINK_CREATE_WIDTH
            .min(viewport.w - 2.0 * POPOVER_SHIFT_PADDING)
            .max(LINK_CREATE_WIDTH - INPUT_WIDTH);
        let input_width = INPUT_WIDTH - (LINK_CREATE_WIDTH - width);
        let placed = place_popover(
            anchor,
            (width, LINK_CREATE_HEIGHT),
            viewport,
            Placement::Below,
            scene.direction,
            POPOVER_OFFSET,
            POPOVER_SHIFT_PADDING,
        );
        let mut rect = placed.rect;
        rect.y -= FADE_RISE * (1.0 - fade);
        toolbar.rect = Some(rect);
        toolbar.submenu_rect = None;
        let inset = PANEL_BORDER + PANEL_PADDING_X + BODY_PADDING;
        let link = toolbar.link.as_mut()?;
        // The layout puts the input on the pixel grid; the input method bounds follow it.
        link.bounds = Some(FlowRect::new(
            (rect.x + inset).round(),
            (rect.y + PANEL_BORDER + BODY_PADDING).round(),
            input_width,
            INPUT_HEIGHT,
        ));
        let link = &*link;
        let shown: SharedString = link.text().into();
        let valid = normalize_link_url(&shown).is_some();
        let locale = scene.locale;
        let field = render_link_field(
            link,
            shown,
            LinkEditField::Url,
            input_width,
            LinkFieldStyle {
                height: INPUT_HEIGHT,
                padding_x: INPUT_PADDING_X,
                font_px: crate::theme::TYPOGRAPHY.font_sm_px,
                radius: INPUT_RADIUS,
                // `--affine-white-10` over the panel, made opaque: CSS draws the focus
                // shadow only outside the box, and an opaque fill hides it inside.
                background: chrome_panel_bg(palette).blend(css(
                    palette,
                    "--affine-white-10",
                    palette.background,
                )),
                border: palette.border,
                focus_border: css(palette, "--affine-blue-700", palette.brand),
                focus_shadow: palette.theme.shadows("--affine-active-shadow"),
            },
            true,
            true,
            locale,
            palette,
            window,
            cx,
        );
        let ink = if valid {
            css(palette, "--affine-primary-color", palette.brand)
        } else {
            css(
                palette,
                "--affine-text-disable-color",
                palette.text_secondary,
            )
        };
        let hover = palette.hover;
        let mut confirm = div()
            .id("link_apply")
            .flex_none()
            .w(px(CONFIRM_SIZE))
            .h(px(CONFIRM_SIZE))
            .rounded(px(CONFIRM_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .snapshot(
                ui::snap_id!("overlay.format_toolbar.link_apply"),
                Some(ui::snap_id!("overlay.format_toolbar")),
            )
            .snapshot_focused(valid)
            .snapshot_text(Key::EditorCommonApply.t(locale))
            .child(icon("DoneIcon", CONFIRM_ICON, ink));
        if valid {
            confirm = confirm
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::LinkApply));
        }
        // `.overlay-mask`: transparent over the window. A press of either button on it
        // closes the popover and clears the selection, and reaches nothing under it.
        let mask = place(FlowRect::new(0.0, 0.0, scene.window.0, scene.window.1))
            .id("link-create-mask")
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                emit_val::<V, MouseDownEvent>(cx, OverlayEvent::DismissLinkCreate),
            )
            .on_mouse_down(
                MouseButton::Right,
                emit_val::<V, MouseDownEvent>(cx, OverlayEvent::DismissLinkCreate),
            );
        let popover = place(rect)
            .id("link-create-popover")
            .px(px(PANEL_PADDING_X))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(chrome_panel_bg(palette))
            .border(px(PANEL_BORDER))
            .border_color(chrome_border_color(palette))
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(fade)
            .snapshot(
                ui::snap_id!("overlay.format_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(true)
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(BODY_GAP))
                    .p(px(BODY_PADDING))
                    .child(field)
                    .child(confirm),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .child(mask)
                .child(popover)
                .into_any_element(),
        )
    }
}

fn css(palette: &Palette, name: &str, fallback: ui::Hsla) -> ui::Hsla {
    palette.theme.css_var(name).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::{LINK_CREATE_HEIGHT, LINK_CREATE_WIDTH};

    #[test]
    fn link_create_popover_matches_the_blocksuite_create_template_box() {
        // 0.5 + 6 + 8 + 280 + 12 + 28 + 8 + 6 + 0.5 by 0.5 + 8 + 30 + 8 + 0.5.
        assert_eq!((LINK_CREATE_WIDTH, LINK_CREATE_HEIGHT), (349.0, 47.0));
    }
}
