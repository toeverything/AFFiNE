//! Chrome button hover/press binding, viewport probe, and anchored hover tooltip element
//! for the Edgeless creation toolbar and zoom controls.

use std::borrow::Cow;

use ui::{
    AnyElement, App, Bounds, Element, ElementId, Entity, FontWeight, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, MouseButton, Pixels, SharedString, TextRun, Window,
    canvas, div, prelude::*, px,
};

use super::motion::EdgelessChromeMotionState;
use super::presets::{ChromeHoverTarget, TooltipOwner};
use super::{
    FONT_SANS, FlowRect, Palette, Placement, PlaygroundTheme, TOOLTIP_OFFSET, place_popover,
};
use crate::i18n::Locale;

/// Consistent pressed wash for toolbar, subpanel, and zoom bar buttons.
pub(crate) fn pressed_button_bg(
    palette: &Palette,
    theme: PlaygroundTheme,
    selected: bool,
) -> ui::Hsla {
    if selected {
        palette.brand.opacity(if theme == PlaygroundTheme::Dark {
            0.28
        } else {
            0.22
        })
    } else if theme == PlaygroundTheme::Dark {
        ui::hsla(0.0, 0.0, 1.0, 0.14)
    } else {
        ui::hsla(0.0, 0.0, 0.0, 0.10)
    }
}

/// Bind button anchor probing, 500/250ms hover tracking, and pressed-state feedback onto a button.
pub(crate) fn bind_chrome_button(
    btn: ui::Stateful<ui::Div>,
    target: ChromeHoverTarget,
    motion: &Entity<EdgelessChromeMotionState>,
    cx: &App,
    selected: bool,
    palette: &Palette,
    theme: PlaygroundTheme,
) -> ui::Stateful<ui::Div> {
    let btn = if motion.read(cx).pressed_target() == Some(target) {
        btn.bg(pressed_button_bg(palette, theme, selected))
    } else {
        btn.hover(|s| s.bg(palette.hover))
    };
    let m_anchor = motion.clone();
    let m_hover = motion.clone();
    let m_up = motion.clone();
    let m_up_out = motion.clone();
    let mut btn = btn
        .child(
            canvas(
                move |bounds, _, cx| {
                    m_anchor.update(cx, |s, _| s.record_anchor_bounds(target, bounds));
                },
                |_, _, _, _| (),
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            m_up.update(cx, |s, cx| s.clear_pressed(target, cx));
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            m_up_out.update(cx, |s, cx| s.clear_pressed(target, cx));
        });
    btn.interactivity().on_hover(move |&hovered, _, cx| {
        m_hover.update(cx, |s, cx| s.handle_hover(target, hovered, cx));
    });
    btn
}

/// Viewport probe (`canvas` at `inset_0`) that records container origin and drives RAF while motion runs.
pub(super) fn chrome_viewport_probe(motion: &Entity<EdgelessChromeMotionState>) -> ui::Canvas<()> {
    let m = motion.clone();
    canvas(
        move |bounds, window, cx| {
            let need_raf = m.update(cx, |s, cx| {
                s.record_viewport_bounds(bounds);
                let now_ms = s.peek_now_ms(cx.background_executor().now());
                s.any_in_flight(now_ms)
            });
            if need_raf {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| (),
    )
    .absolute()
    .inset_0()
}

/// Render a high-contrast dark tooltip + optional shortcut badge anchored above a chrome button.
pub(super) fn chrome_tooltip_element(
    motion: Entity<EdgelessChromeMotionState>,
    owner: TooltipOwner,
    palette: Palette,
    theme: PlaygroundTheme,
    viewport_width: f32,
    fallback_anchor: FlowRect,
    locale: Locale,
) -> AnyElement {
    ChromeTooltipElement {
        motion,
        owner,
        palette,
        theme,
        viewport_width,
        fallback_anchor,
        locale,
        inner: None,
    }
    .into_any_element()
}

struct ChromeTooltipElement {
    motion: Entity<EdgelessChromeMotionState>,
    owner: TooltipOwner,
    palette: Palette,
    theme: PlaygroundTheme,
    viewport_width: f32,
    fallback_anchor: FlowRect,
    locale: Locale,
    inner: Option<AnyElement>,
}

impl Element for ChromeTooltipElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let now_instant = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let (active, viewport_bounds, anchor_opt) = {
            let st = self.motion.read(cx);
            let now_ms = st.peek_now_ms(now_instant);
            let os = cx.platform_info().os;
            let active = st.active_tooltip_for(self.owner, now_ms, reduce_motion, os, self.locale);
            let anchor = active.as_ref().and_then(|(t, _, _, _)| st.anchor_rect(*t));
            (active, st.viewport_bounds(), anchor)
        };

        let mut element = if let Some((_, label, shortcut, opacity)) = active {
            let fg = self
                .theme
                .css_var("--affine-v2-tooltips-foreground")
                .unwrap_or_else(|| ui::hsla(0.0, 0.0, 1.0, 1.0));
            let bg = self
                .theme
                .css_var("--affine-v2-tooltips-background")
                .unwrap_or(self.palette.text_primary);
            let badge_bg = self
                .theme
                .css_var("--affine-v2-tooltips-secondaryBackground")
                .unwrap_or_else(|| ui::hsla(0.0, 0.0, 1.0, 0.17));
            let border_col = if self.theme == PlaygroundTheme::Dark {
                ui::hsla(0.0, 0.0, 1.0, 0.12)
            } else {
                ui::hsla(0.0, 0.0, 1.0, 0.08)
            };

            let label: SharedString = match label {
                Cow::Borrowed(value) => SharedString::new_static(value),
                Cow::Owned(value) => value.into(),
            };
            let mut font = ui::font(FONT_SANS);
            font.weight = FontWeight::MEDIUM;
            font.fallbacks = Some(crate::default_font_fallbacks());
            let text_system = window.text_system();
            let measure = |text: &SharedString, font_size| {
                text_system
                    .layout_line(
                        text,
                        font_size,
                        &[TextRun {
                            len: text.len(),
                            font: font.clone(),
                            color: fg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                    )
                    .width
                    .ceil()
            };
            let label_w = measure(&label, px(12.0));
            let key_box_w = shortcut.map_or(px(0.0), |key| {
                (measure(&SharedString::new_static(key), px(11.0)) + px(10.0)).max(px(18.0))
            });
            let gap = if shortcut.is_some() { px(6.0) } else { px(0.0) };
            let tip_h = 24.0_f32;
            let tip_w = f32::from(px(20.0) + label_w + gap + key_box_w);

            let vp_size = window.viewport_size();
            let vp_rect = viewport_bounds.map_or_else(
                || {
                    FlowRect::new(
                        0.0,
                        0.0,
                        self.viewport_width.max(320.0),
                        f32::from(vp_size.height),
                    )
                },
                |vb| FlowRect::new(0.0, 0.0, vb.w.round(), vb.h.round()),
            );
            let local_anchor = match (viewport_bounds, anchor_opt) {
                (Some(vb), Some(b)) => FlowRect::new(
                    (b.x - vb.x).round(),
                    (b.y - vb.y).round(),
                    b.w.round(),
                    b.h.round(),
                ),
                _ => self.fallback_anchor,
            };
            let placed = place_popover(
                local_anchor,
                (tip_w, tip_h),
                vp_rect,
                Placement::Above,
                ui::Direction::Ltr,
                TOOLTIP_OFFSET,
                8.0,
            );
            let (id, snap_id, snap_parent) = match self.owner {
                TooltipOwner::Toolbar => (
                    "chrome-tooltip-toolbar",
                    ui::snap_id!("chrome.edgeless_toolbar.tooltip"),
                    ui::snap_id!("chrome.edgeless_toolbar"),
                ),
                TooltipOwner::Zoom => (
                    "chrome-tooltip-zoom",
                    ui::snap_id!("chrome.edgeless_zoom.tooltip"),
                    ui::snap_id!("chrome.edgeless_zoom"),
                ),
            };
            let shadows = self.theme.shadows("--affine-popover-shadow");

            let mut tip = div()
                .id(id)
                .absolute()
                .left(px(placed.rect.x.round()))
                .top(px(placed.rect.y.round()))
                .w(px(tip_w))
                .h(px(tip_h))
                .px(px(8.0))
                .rounded(px(4.0))
                .bg(bg)
                .border_1()
                .border_color(border_col)
                .opacity(opacity)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .font_family(FONT_SANS)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .snapshot(snap_id, Some(snap_parent))
                .child(label.clone());

            if let Some(key) = shortcut {
                tip = tip.snapshot_text(format_args!("{label} {key}")).child(
                    div()
                        .px(px(4.0))
                        .h(px(16.0))
                        .rounded(px(3.0))
                        .bg(badge_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(key),
                );
            } else {
                tip = tip.snapshot_text(label);
            }
            if !shadows.is_empty() {
                tip = tip.shadow(shadows.into());
            }
            tip.into_any_element()
        } else {
            div().into_any_element()
        };

        let layout_id = element.request_layout(window, cx);
        self.inner = Some(element);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(el) = &mut self.inner {
            el.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(el) = &mut self.inner {
            el.paint(window, cx);
        }
    }
}
