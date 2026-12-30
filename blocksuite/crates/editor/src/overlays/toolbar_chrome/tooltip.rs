//! Upward-anchored, viewport-clamped hover tooltip primitive for bottom-docked controls.

use std::{cell::Cell, rc::Rc};

use ui::{
    Anchor, Bounds, FontWeight, InteractiveElement, ParentElement, Styled, anchored, canvas, div,
    point, px,
};

use crate::theme::Palette;

use super::toolbar_tooltip_colors;

/// Gap between a bottom-docked control's top edge and its upward-anchored hover tooltip bubble.
pub const ANCHORED_TOOLTIP_GAP: f32 = 6.0;

/// Attach a viewport-clamped hover tooltip anchored above `el` (`>= 4px` gap, zero overlap),
/// with an optional keyboard shortcut badge matching `affine-tooltip-content-with-shortcut`.
pub fn anchored_tooltip_above<E>(
    el: E,
    label: &'static str,
    shortcut: Option<&'static str>,
    palette: &Palette,
    snapshot: ui::SnapshotId,
    parent: Option<ui::SnapshotId>,
) -> E
where
    E: InteractiveElement + ParentElement + Styled,
{
    let anchor = Rc::new(Cell::new(Bounds::default()));
    let anchor_capture = anchor.clone();
    let (bg, fg) = toolbar_tooltip_colors(palette);
    let shadows = palette.theme.shadows("--affine-shadow-1");
    let mut el = el.relative().child(
        canvas(
            move |bounds, _, _| anchor_capture.set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    el.interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            let mut bubble = if let Some(key) = shortcut {
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .bg(bg)
                    .text_color(fg)
                    .font_family(ui_tokens::FONT_SANS)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .whitespace_nowrap()
                    .child(label)
                    .child(
                        div()
                            .h(px(16.0))
                            .min_w(px(16.0))
                            .px(px(3.0))
                            .rounded(px(4.0))
                            .bg(fg.opacity(0.2))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(fg)
                            .child(key),
                    )
            } else {
                ui_kit::tooltip_bubble(label, bg, fg)
                    .font_family(ui_tokens::FONT_SANS)
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
            };
            if !shadows.is_empty() {
                bubble = bubble.shadow(shadows.clone().into());
            }
            let snap_text = match shortcut {
                Some(key) => format!("{label} {key}"),
                None => label.to_string(),
            };
            anchored()
                .anchor(Anchor::BottomCenter)
                .attach(anchor.get(), Anchor::TopCenter)
                .offset(point(px(0.0), px(-ANCHORED_TOOLTIP_GAP)))
                .child(
                    bubble
                        .snapshot(snapshot.clone(), parent.clone())
                        .snapshot_text(snap_text),
                )
        }));
    el
}
