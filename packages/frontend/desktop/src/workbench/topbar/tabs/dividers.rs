use ui::{
    BoxShadow, Context, CursorStyle, DispatchPhase, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Styled, canvas, div, px,
};
use ui_kit::LogicalStyled;
use ui_tokens::Rgba;

use super::{DesktopPalette, DesktopShellView, ResizeTarget};

const SPLIT_RESIZE_GROUPS: [&str; 2] = ["split-resize-0", "split-resize-1"];
pub(super) const RESIZE_HIT_WIDTH: f32 = 10.0;
const SPLIT_RESIZE_ID: u64 = 0x5350_4c49_5400_0000;
const RESIZE_LINE_WIDTH: f32 = 3.0;

#[derive(Clone, Copy)]
pub(in crate::workbench) struct ThreePaneDrag {
    index: usize,
    origin: f32,
    width: f32,
    offset: f32,
    direction: ui::Direction,
}

impl ThreePaneDrag {
    fn update(self, x: f32, shell: &mut DesktopShellView) {
        let ratio = if self.direction.is_rtl() {
            (self.origin - x + self.offset) / self.width
        } else {
            (x - self.origin - self.offset) / self.width
        };
        shell.state.split.move_three_pane_divider(self.index, ratio);
    }
}

fn split_divider(
    center: f32,
    top: f32,
    group: &'static str,
    primary: ui::Hsla,
    resizing: bool,
    direction: ui::Direction,
) -> ui::Div {
    let glow = BoxShadow::new(px(0.0), px(12.0), primary.opacity(0.15))
        .blur_radius(px(21.0))
        .spread_radius(px(4.0));
    let shadow = [glow].into_iter().collect();
    let line = div()
        .absolute()
        .top_0()
        .bottom(px(0.0))
        .left(px((RESIZE_HIT_WIDTH - RESIZE_LINE_WIDTH) / 2.0))
        .w(px(RESIZE_LINE_WIDTH))
        .rounded(px(RESIZE_LINE_WIDTH / 2.0));
    let line = if resizing {
        line.bg(primary).shadow(shadow)
    } else {
        line.group_hover(group, move |style| style.bg(primary).shadow(shadow))
    };
    div()
        .group(group)
        .absolute()
        .top(px(top))
        .bottom(px(0.0))
        .inset_s(px((center - RESIZE_HIT_WIDTH / 2.0).max(0.0)), direction)
        .w(px(RESIZE_HIT_WIDTH))
        .occlude()
        .cursor(CursorStyle::ResizeColumn)
        .child(line)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::workbench) fn render_split_dividers(
    shell: &DesktopShellView,
    vp_w: f32,
    x: f32,
    top: f32,
    width: f32,
    direction: ui::Direction,
    _palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Vec<ui::AnyElement> {
    let pane_count = shell.state.split.panes.len();
    if width <= 0.0 || !matches!(pane_count, 2 | 3) {
        return Vec::new();
    }
    let widths = shell.state.split.pane_fractions();
    let primary = crate::theme_color(
        crate::theme_tokens_for(shell.state.theme),
        "--affine-v2-button-primary",
        Rgba::new(30, 150, 235, 255),
    );
    if pane_count == 2 {
        let center = x + width * widths[0];
        let physical_center = if direction.is_rtl() {
            vp_w - center
        } else {
            center
        };
        let resizing = shell
            .resize
            .is_some_and(|drag| matches!(drag.target, ResizeTarget::Split(_)));
        return vec![
            split_divider(center, top, "split-resize", primary, resizing, direction)
                .id(SPLIT_RESIZE_ID)
                .snapshot(
                    ui::snap_id!("desktop.split.resize"),
                    Some(ui::snap_id!("desktop.shell.root")),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |shell, event: &ui::MouseDownEvent, window, cx| {
                        shell.start_resize(
                            ResizeTarget::Split(width),
                            physical_center,
                            event,
                            window,
                            cx,
                        );
                    }),
                )
                .into_any_element(),
        ];
    }
    let mut elements = Vec::new();
    for (index, ratio) in [widths[0], widths[0] + widths[1]].into_iter().enumerate() {
        let center = x + width * ratio;
        let physical_center = if direction.is_rtl() {
            vp_w - center
        } else {
            center
        };
        let origin = if direction.is_rtl() { vp_w - x } else { x };
        let resizing = shell
            .three_pane_drag
            .is_some_and(|drag| drag.index == index);
        elements.push(
            split_divider(
                center,
                top,
                SPLIT_RESIZE_GROUPS[index],
                primary,
                resizing,
                direction,
            )
            .id(SPLIT_RESIZE_ID + 1 + index as u64)
            .snapshot(
                ui::snap_id!("desktop.split.resize.{index}"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &ui::MouseDownEvent, _, cx| {
                    shell.three_pane_drag = Some(ThreePaneDrag {
                        index,
                        origin,
                        width,
                        offset: f32::from(event.position.x) - physical_center,
                        direction,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    if shell.three_pane_drag.is_some() {
        let on_move = cx.listener(|shell, event: &MouseMoveEvent, _, cx| {
            if let Some(drag) = shell.three_pane_drag {
                if event.pressed_button == Some(MouseButton::Left) {
                    drag.update(event.position.x.into(), shell);
                } else {
                    shell.three_pane_drag = None;
                }
                cx.stop_propagation();
                cx.notify();
            }
        });
        let on_up = cx.listener(|shell, event: &MouseUpEvent, _, cx| {
            if let Some(drag) = shell.three_pane_drag.take() {
                drag.update(event.position.x.into(), shell);
                cx.stop_propagation();
                cx.notify();
            }
        });
        elements.push(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor(CursorStyle::ResizeColumn)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, _| {
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture {
                                        on_move(event, window, cx);
                                    }
                                },
                            );
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture
                                        && event.button == MouseButton::Left
                                    {
                                        on_up(event, window, cx);
                                    }
                                },
                            );
                        },
                    )
                    .absolute(),
                )
                .into_any_element(),
        );
    }
    elements
}
