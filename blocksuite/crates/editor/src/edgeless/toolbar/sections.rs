//! Quick-tools row and skeuomorphic senior-tools row for the `0.27.5` `64px` Edgeless toolbar.

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{AnyElement, Context, Entity, MouseButton, Window, canvas, div, prelude::*, px};
use ui_tokens::icons;

use super::layout::{
    NAV_GAP, QUICK_TOOL_MORE_SIZE, QUICK_TOOL_SIZE, SENIOR_TOOL_COUNT, SENIOR_TOOL_NAV_SIZE,
    TOOLBAR_HEIGHT, ToolbarLayout,
};
use super::{
    ChromeHoverTarget, EdgelessChromeMotionState, EdgelessTool, EdgelessToolbarHost, IconPaint,
    Palette, PlaygroundTheme, ShapePickerVisualState, ShapePreset, active_pill_opacity,
    bind_chrome_button, creation_panel, pen_swatch_color, senior_art,
};

#[allow(clippy::too_many_arguments)]
fn quick_tool_button<V: EdgelessToolbarHost>(
    el_id: &'static str,
    snap_suffix: &'static str,
    icon_name: &'static str,
    has_arrow_up: bool,
    active: bool,
    target: ChromeHoverTarget,
    motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    theme: PlaygroundTheme,
    on_press: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let m_down = motion.clone();
    let icon_color = if active { palette.brand } else { palette.icon };
    let arrow_color = palette.text_secondary;
    let mut btn = div()
        .id(el_id)
        .relative()
        .flex_none()
        .w(px(QUICK_TOOL_SIZE))
        .h(px(QUICK_TOOL_SIZE))
        .rounded(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar.{snap_suffix}"),
            Some(ui::snap_id!("chrome.edgeless_toolbar")),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                on_press(this, window, cx);
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                },
            )
            .size(px(24.0)),
        );
    if has_arrow_up {
        btn = btn.child(
            div()
                .absolute()
                .top(px(2.0))
                .right(px(2.0))
                .size(px(10.0))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            IconPaint::from_def(&icons::ARROW_UP_SMALL).paint(
                                bounds,
                                arrow_color,
                                window,
                                cx,
                            );
                        },
                    )
                    .size_full(),
                ),
        );
    }
    if active {
        btn = btn.bg(palette.brand.opacity(active_pill_opacity(theme)));
    }
    bind_chrome_button(btn, target, motion, cx, active, palette, theme).into_any_element()
}

/// Build the left `quick-tools` section (`Default[Select↔Hand]`, `Frame`, `Connector`, `Link`,
/// optional host-contributed region tools, plus conditional `More` overflow button).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_quick_row<V: EdgelessToolbarHost>(
    tool: EdgelessTool,
    last_default_tool: EdgelessTool,
    quick_more_open: bool,
    frame_menu_open: bool,
    defaults: &super::EdgelessDefaults,
    region_tools: &[super::EdgelessRegionToolSpec],
    layout: &ToolbarLayout,
    motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> ui::Div {
    let mut quick_tools = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(layout.quick_gap));

    let default_shown = if matches!(tool, EdgelessTool::Select | EdgelessTool::Hand) {
        tool
    } else {
        last_default_tool
    };
    let default_icon = if default_shown == EdgelessTool::Hand {
        icons::HAND.name
    } else {
        icons::SELECT.name
    };
    let default_active = matches!(tool, EdgelessTool::Select | EdgelessTool::Hand);
    let default_target = ChromeHoverTarget::Tool(if default_shown == EdgelessTool::Hand {
        1
    } else {
        0
    });
    let m_default = motion.clone();
    quick_tools = quick_tools.child(quick_tool_button(
        "edgeless-tool-select",
        "select",
        default_icon,
        true,
        default_active,
        default_target,
        motion,
        palette,
        theme,
        move |this, window, cx| {
            m_default.update(cx, |s, _| {
                s.chrome.close_transient_menus();
            });
            let next = match this.edgeless_active_tool() {
                EdgelessTool::Select => EdgelessTool::Hand,
                EdgelessTool::Hand => EdgelessTool::Select,
                _ => m_default.read(cx).chrome.last_default_tool,
            };
            this.edgeless_select_tool(next, window, cx);
        },
        cx,
    ));

    if layout.visible_quick >= 2 {
        let m_frame = motion.clone();
        quick_tools = quick_tools.child(quick_tool_button(
            "edgeless-tool-frame",
            "frame",
            icons::FRAME.name,
            true,
            tool == EdgelessTool::Frame || frame_menu_open,
            ChromeHoverTarget::Tool(8),
            motion,
            palette,
            theme,
            move |this, window, cx| {
                let already_frame = this.edgeless_active_tool() == EdgelessTool::Frame;
                if already_frame {
                    m_frame.update(cx, |s, cx| {
                        s.chrome.toggle_frame_menu();
                        cx.notify();
                    });
                } else {
                    this.edgeless_select_tool(EdgelessTool::Frame, window, cx);
                    m_frame.update(cx, |s, cx| {
                        if !s.chrome.frame_menu_open {
                            s.chrome.toggle_frame_menu();
                            cx.notify();
                        }
                    });
                }
            },
            cx,
        ));
    }

    if layout.visible_quick >= 3 {
        let m_conn = motion.clone();
        quick_tools = quick_tools.child(quick_tool_button(
            "edgeless-tool-connector",
            "connector",
            creation_panel::connector_mode_icon(defaults.connector.mode),
            true,
            tool == EdgelessTool::Connector,
            ChromeHoverTarget::Tool(4),
            motion,
            palette,
            theme,
            move |this, window, cx| {
                m_conn.update(cx, |s, _| {
                    s.chrome.close_transient_menus();
                });
                this.edgeless_select_tool(EdgelessTool::Connector, window, cx);
            },
            cx,
        ));
    }

    if layout.visible_quick >= 4 {
        let m_link = motion.clone();
        quick_tools = quick_tools.child(quick_tool_button(
            "edgeless-tool-link",
            "link",
            icons::LINK.name,
            false,
            tool == EdgelessTool::Link,
            ChromeHoverTarget::Tool(10),
            motion,
            palette,
            theme,
            move |this, window, cx| {
                m_link.update(cx, |s, _| {
                    s.chrome.close_transient_menus();
                });
                this.edgeless_select_tool(EdgelessTool::Link, window, cx);
            },
            cx,
        ));
    }

    let visible_extra = layout
        .visible_quick
        .saturating_sub(super::layout::QUICK_TOOL_COUNT)
        .min(region_tools.len());
    for (idx, spec) in region_tools[..visible_extra].iter().enumerate() {
        let tool_id = spec.id;
        let icon_key = spec.icon_key;
        let icon_svg = spec.icon_svg;
        let active = tool == EdgelessTool::CustomRegion(tool_id);
        let icon_color = if active { palette.brand } else { palette.icon };
        let target = ChromeHoverTarget::RegionTool(tool_id);
        let m_down = motion.clone();
        let m_press = motion.clone();
        let mut btn = div()
            .id(("edgeless-region-tool", idx))
            .relative()
            .flex_none()
            .w(px(QUICK_TOOL_SIZE))
            .h(px(QUICK_TOOL_SIZE))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.region_tool.{tool_id}"),
                Some(ui::snap_id!("chrome.edgeless_toolbar")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    m_down.update(cx, |s, cx| s.on_mouse_down(target, cx));
                    m_press.update(cx, |s, _| {
                        s.chrome.close_transient_menus();
                    });
                    let next = if this.edgeless_active_tool() == EdgelessTool::CustomRegion(tool_id)
                    {
                        EdgelessTool::Select
                    } else {
                        EdgelessTool::CustomRegion(tool_id)
                    };
                    this.edgeless_select_tool(next, window, cx);
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::inline_svg(icon_key, icon_svg)
                            .paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(24.0)),
            );
        if active {
            btn = btn.bg(palette.brand.opacity(active_pill_opacity(theme)));
        }
        quick_tools = quick_tools.child(
            bind_chrome_button(btn, target, motion, cx, active, palette, theme).into_any_element(),
        );
    }

    let mut quick_row = div().flex_none().flex().items_center().child(quick_tools);

    if layout.shows_more_button() {
        let m_more = motion.clone();
        let m_down = motion.clone();
        let icon_color = if quick_more_open {
            palette.brand
        } else {
            palette.icon
        };
        let mut more_btn = div()
            .id("edgeless-tool-quick-more")
            .flex_none()
            .w(px(QUICK_TOOL_MORE_SIZE))
            .h(px(QUICK_TOOL_MORE_SIZE))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.quick_more"),
                Some(ui::snap_id!("chrome.edgeless_toolbar")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    m_down.update(cx, |s, cx| {
                        s.on_mouse_down(ChromeHoverTarget::QuickMore, cx);
                    });
                    m_more.update(cx, |s, cx| {
                        s.chrome.toggle_quick_more();
                        cx.notify();
                    });
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::from_def(&icons::MORE_HORIZONTAL)
                            .paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(16.0)),
            );
        if quick_more_open {
            more_btn = more_btn.bg(palette.brand.opacity(active_pill_opacity(theme)));
        }
        let more_btn = bind_chrome_button(
            more_btn,
            ChromeHoverTarget::QuickMore,
            motion,
            cx,
            quick_more_open,
            palette,
            theme,
        );
        quick_row = quick_row
            .child(div().flex_none().w(px(layout.divider_space.min(NAV_GAP))))
            .child(more_btn);
    }

    quick_row
}

/// Build the right skeuomorphic `senior-tools` section (`Note`, `Pen+Eraser`, `Shape`, `Mindmap`)
/// with optional narrow-viewport `prev`/`next` pagination arrows.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_senior_row<V: EdgelessToolbarHost>(
    tool: EdgelessTool,
    scroll_senior_index: usize,
    shape_picker_state: Option<ShapePickerVisualState>,
    brush_style: (&str, f64),
    defaults: &super::EdgelessDefaults,
    layout: &ToolbarLayout,
    motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    theme: PlaygroundTheme,
    cx: &mut Context<V>,
) -> ui::Div {
    let mut senior_row = div()
        .flex_none()
        .h(px(TOOLBAR_HEIGHT))
        .flex()
        .items_center();
    let max_senior_index = SENIOR_TOOL_COUNT.saturating_sub(layout.visible_senior);

    if layout.show_senior_nav {
        let can_prev = scroll_senior_index > 0;
        let icon_color = if can_prev {
            palette.icon
        } else {
            palette.placeholder
        };
        let m_prev = motion.clone();
        let step = layout.visible_senior;
        let mut prev_btn = div()
            .id("edgeless-senior-prev")
            .flex_none()
            .w(px(SENIOR_TOOL_NAV_SIZE))
            .h(px(SENIOR_TOOL_NAV_SIZE))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .when(can_prev, |el| el.cursor_pointer())
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.senior_prev"),
                Some(ui::snap_id!("chrome.edgeless_toolbar")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    if can_prev {
                        m_prev.update(cx, |s, cx| {
                            s.on_mouse_down(ChromeHoverTarget::SeniorPrev, cx);
                            if s.chrome.scroll_senior_prev(step) {
                                cx.notify();
                            }
                        });
                    }
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::from_def(&icons::ARROW_LEFT_SMALL)
                            .paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(16.0)),
            );
        if can_prev {
            prev_btn = bind_chrome_button(
                prev_btn,
                ChromeHoverTarget::SeniorPrev,
                motion,
                cx,
                false,
                palette,
                theme,
            );
        }
        senior_row = senior_row
            .child(prev_btn)
            .child(div().flex_none().w(px(layout.divider_space.min(NAV_GAP))));
    }

    let note_bg = theme
        .resolve_color_value(&defaults.note.background.to_color_value())
        .unwrap_or_else(|| {
            if theme == PlaygroundTheme::Dark {
                ui::rgb(0x2c2c2e).into()
            } else {
                ui::rgb(0xffffff).into()
            }
        });
    let is_hl = tool == EdgelessTool::Highlighter;
    let pen_color = theme
        .resolve_color_value(&pen_swatch_color(brush_style.0, is_hl).to_color_value())
        .unwrap_or(palette.text_primary);
    let active_shape = shape_picker_state
        .map(|s| s.active_shape)
        .unwrap_or(match tool {
            EdgelessTool::Shape(p) => p,
            _ => ShapePreset::Rect,
        });
    let active_mindmap = match tool {
        EdgelessTool::Mindmap(s) => s,
        _ => MindmapStyle::One,
    };

    let hovered_tool = motion.read(cx).chrome.hovered_tool;
    let end_idx = (scroll_senior_index + layout.visible_senior).min(SENIOR_TOOL_COUNT);
    for slot_idx in scroll_senior_index..end_idx {
        let slot_w = layout.senior_slot_width;
        let slot_el: AnyElement = match slot_idx {
            0 => {
                let active = tool == EdgelessTool::Note;
                let lifted = active || hovered_tool == Some(ChromeHoverTarget::Tool(2));
                let m_down = motion.clone();
                let btn = div()
                    .id("edgeless-tool-note")
                    .flex_none()
                    .w(px(slot_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .overflow_hidden()
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.note"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            m_down.update(cx, |s, cx| {
                                s.chrome.close_transient_menus();
                                s.on_mouse_down(ChromeHoverTarget::Tool(2), cx);
                            });
                            this.edgeless_select_tool(EdgelessTool::Note, window, cx);
                        }),
                    )
                    .child(senior_art::note_senior_art(
                        note_bg, lifted, *palette, theme,
                    ));
                bind_chrome_button(
                    btn,
                    ChromeHoverTarget::Tool(2),
                    motion,
                    cx,
                    active,
                    palette,
                    theme,
                )
                .into_any_element()
            }
            1 => {
                let pen_w = (slot_w * (35.0 / 84.0)).round().max(22.0);
                let eraser_w = (slot_w - pen_w).max(24.0);
                let pen_active = matches!(tool, EdgelessTool::Brush | EdgelessTool::Highlighter);
                let pen_lifted = pen_active || hovered_tool == Some(ChromeHoverTarget::Tool(5));
                let eraser_active = tool == EdgelessTool::Eraser;
                let eraser_lifted =
                    eraser_active || hovered_tool == Some(ChromeHoverTarget::Tool(6));
                let m_pen = motion.clone();
                let m_eraser = motion.clone();
                let pen_btn = div()
                    .id("edgeless-tool-brush")
                    .flex_none()
                    .w(px(pen_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .overflow_hidden()
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.brush"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            m_pen.update(cx, |s, cx| {
                                s.chrome.close_transient_menus();
                                s.on_mouse_down(ChromeHoverTarget::Tool(5), cx);
                            });
                            let chosen = if this.edgeless_active_tool() == EdgelessTool::Highlighter
                            {
                                EdgelessTool::Highlighter
                            } else {
                                EdgelessTool::Brush
                            };
                            this.edgeless_select_tool(chosen, window, cx);
                        }),
                    )
                    .child(senior_art::pen_senior_art(
                        is_hl, pen_color, pen_lifted, theme,
                    ));
                let pen_btn = bind_chrome_button(
                    pen_btn,
                    ChromeHoverTarget::Tool(5),
                    motion,
                    cx,
                    pen_active,
                    palette,
                    theme,
                );
                let eraser_btn = div()
                    .id("edgeless-tool-eraser")
                    .flex_none()
                    .w(px(eraser_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .overflow_hidden()
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.eraser"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            m_eraser.update(cx, |s, cx| {
                                s.chrome.close_transient_menus();
                                s.on_mouse_down(ChromeHoverTarget::Tool(6), cx);
                            });
                            this.edgeless_select_tool(EdgelessTool::Eraser, window, cx);
                        }),
                    )
                    .child(senior_art::eraser_senior_art(eraser_lifted, theme));
                let eraser_btn = bind_chrome_button(
                    eraser_btn,
                    ChromeHoverTarget::Tool(6),
                    motion,
                    cx,
                    eraser_active,
                    palette,
                    theme,
                );
                div()
                    .flex_none()
                    .w(px(slot_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .flex()
                    .items_center()
                    .child(pen_btn)
                    .child(eraser_btn)
                    .into_any_element()
            }
            2 => {
                let active = tool.is_shape();
                let lifted = active || hovered_tool == Some(ChromeHoverTarget::Tool(3));
                let m_down = motion.clone();
                let btn = div()
                    .id("edgeless-tool-shape")
                    .flex_none()
                    .w(px(slot_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .overflow_hidden()
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.shape"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            m_down.update(cx, |s, cx| {
                                s.chrome.close_transient_menus();
                                s.on_mouse_down(ChromeHoverTarget::Tool(3), cx);
                            });
                            if this.edgeless_active_tool().is_shape() {
                                this.edgeless_toggle_shape_picker(window, cx);
                            } else {
                                let shape = this.edgeless_active_shape_type();
                                this.edgeless_select_tool(EdgelessTool::Shape(shape), window, cx);
                            }
                        }),
                    )
                    .child(senior_art::shape_senior_art(
                        active_shape,
                        lifted,
                        *palette,
                        theme,
                    ));
                bind_chrome_button(
                    btn,
                    ChromeHoverTarget::Tool(3),
                    motion,
                    cx,
                    active,
                    palette,
                    theme,
                )
                .into_any_element()
            }
            _ => {
                let active = matches!(tool, EdgelessTool::Mindmap(_) | EdgelessTool::Text);
                let lifted = active || hovered_tool == Some(ChromeHoverTarget::Tool(9));
                let m_down = motion.clone();
                let btn = div()
                    .id("edgeless-tool-mindmap")
                    .flex_none()
                    .w(px(slot_w))
                    .h(px(TOOLBAR_HEIGHT))
                    .overflow_hidden()
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.mindmap"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar")),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            m_down.update(cx, |s, cx| {
                                s.chrome.close_transient_menus();
                                s.on_mouse_down(ChromeHoverTarget::Tool(9), cx);
                            });
                            let chosen = match this.edgeless_active_tool() {
                                EdgelessTool::Mindmap(_) => EdgelessTool::Select,
                                _ => EdgelessTool::Mindmap(this.edgeless_mindmap_style()),
                            };
                            this.edgeless_select_tool(chosen, window, cx);
                        }),
                    )
                    .child(senior_art::mindmap_senior_art(
                        active_mindmap,
                        lifted,
                        *palette,
                        theme,
                    ));
                bind_chrome_button(
                    btn,
                    ChromeHoverTarget::Tool(9),
                    motion,
                    cx,
                    active,
                    palette,
                    theme,
                )
                .into_any_element()
            }
        };
        senior_row = senior_row.child(slot_el);
    }

    if layout.show_senior_nav {
        let can_next = scroll_senior_index < max_senior_index;
        let icon_color = if can_next {
            palette.icon
        } else {
            palette.placeholder
        };
        let m_next = motion.clone();
        let step = layout.visible_senior;
        let mut next_btn = div()
            .id("edgeless-senior-next")
            .flex_none()
            .w(px(SENIOR_TOOL_NAV_SIZE))
            .h(px(SENIOR_TOOL_NAV_SIZE))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .when(can_next, |el| el.cursor_pointer())
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.senior_next"),
                Some(ui::snap_id!("chrome.edgeless_toolbar")),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    if can_next {
                        m_next.update(cx, |s, cx| {
                            s.on_mouse_down(ChromeHoverTarget::SeniorNext, cx);
                            if s.chrome.scroll_senior_next(step, max_senior_index) {
                                cx.notify();
                            }
                        });
                    }
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        IconPaint::from_def(&icons::ARROW_RIGHT_SMALL)
                            .paint(bounds, icon_color, window, cx);
                    },
                )
                .size(px(16.0)),
            );
        if can_next {
            next_btn = bind_chrome_button(
                next_btn,
                ChromeHoverTarget::SeniorNext,
                motion,
                cx,
                false,
                palette,
                theme,
            );
        }
        senior_row = senior_row
            .child(div().flex_none().w(px(layout.divider_space.min(NAV_GAP))))
            .child(next_btn);
    }

    senior_row
}
