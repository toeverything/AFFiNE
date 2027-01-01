//! Inline label editor overlay painting and RichParagraph layout for Edgeless.

use ui::{
    AnyElement, Bounds, MouseButton, Pixels, Point, canvas, div, point, prelude::*, px, size,
};
use ui_tokens::TYPOGRAPHY;
use y_octo::{Any, TextDeltaOp};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{
        FormatAction, HighlightColor, MarkState, Placement, TOOLBAR_CHROME_BTN,
        TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_HEIGHT, TOOLBAR_CHROME_ICON,
        TOOLBAR_CHROME_OFFSET, TOOLBAR_CHROME_PX, chrome_border_color, duotone_text_badge,
        place_popover, toolbar_chrome_container, toolbar_dropdown_panel,
    },
    rich_text::{CaretPosition, RichParagraph, RichParagraphStyle, WrapAffinity},
    theme::{FONT_SANS, IconPaint, Palette, PlaygroundTheme},
};

use super::{EDGELESS_VIEWPORT_ID, EdgelessCamera, EdgelessLabelEditor};

struct LabelSnapshotText<'a>(&'a EdgelessLabelEditor);

impl From<LabelSnapshotText<'_>> for ui::SharedString {
    fn from(text: LabelSnapshotText<'_>) -> Self {
        text.0.display_text().into()
    }
}

/// Build the screen-space inline label editor overlay element when a label editor is active.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_inline_label_editor_overlay(
    editor: &EdgelessLabelEditor,
    camera: EdgelessCamera,
    vp_origin: Point<Pixels>,
    viewport_width: f32,
    viewport_height: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    window: &ui::Window,
) -> Option<AnyElement> {
    let in_place = editor.target.rotates_in_place();
    let eff_rotate = editor.effective_rotate_deg();
    let (box_x, box_y, box_w, box_h, layout_x, layout_y, layout_w, layout_h) =
        super::label_editor_screen_box(
            editor,
            camera,
            vp_origin,
            viewport_width,
            viewport_height,
            theme,
            window,
        );
    if box_w <= 0.0 || box_h <= 0.0 {
        sync_link_focus(editor, false, window);
        return None;
    }

    let (sel, reversed) = editor.shown_selection();
    let selection_color = palette.brand.opacity(0.22);
    let caret_color = palette.brand;
    let bg = palette.panel;
    let border = palette.brand;
    let zoom = camera.zoom;
    let layout = std::rc::Rc::new(layout_label_editor_paragraph(
        editor, layout_w, zoom, theme, window,
    ));
    let paint_layout = layout.clone();
    let (text_x, text_y) = layout.as_ref().as_ref().map_or((0.0, 0.0), |laid| {
        label_editor_text_origin(editor, layout_h, f32::from(laid.size().height), zoom)
    });
    let pad_x = editor
        .shape_style
        .as_ref()
        .map_or(0.0, |st| st.padding[1] * zoom);
    let mask_bleed = if matches!(editor.target, super::LabelTarget::SurfaceText { .. }) {
        2.0
    } else {
        0.0
    };

    let is_frame_title = matches!(editor.target, super::LabelTarget::FrameTitle { .. });
    let text_canvas = canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if let Some(laid_out) = paint_layout.as_ref() {
                let mut selections = Vec::new();
                if sel.start != sel.end {
                    selections.push((sel.start as u64..sel.end as u64, selection_color));
                }
                let focus = if reversed { sel.start } else { sel.end };
                let carets = [(
                    CaretPosition {
                        utf16_offset: focus as u64,
                        affinity: WrapAffinity::Upstream,
                    },
                    caret_color,
                )];
                let (shape_x, shape_y) = if is_frame_title {
                    (f32::from(bounds.origin.x), f32::from(bounds.origin.y))
                } else {
                    (
                        f32::from(bounds.origin.x) + layout_x - box_x,
                        f32::from(bounds.origin.y) + layout_y - box_y,
                    )
                };
                let origin_pt = point(px(shape_x + text_x), px(shape_y + text_y));
                if in_place {
                    let inner_w = (layout_w - 2.0 * pad_x).max(0.0);
                    if inner_w > 0.0 && layout_h > 0.0 {
                        let cx_win = shape_x + layout_w * 0.5;
                        let cy_win = shape_y + layout_h * 0.5;
                        let rot = if eff_rotate.abs() > 1e-4 {
                            ui::TransformationMatrix::unit()
                                .translate(point(
                                    ui::ScaledPixels(cx_win),
                                    ui::ScaledPixels(cy_win),
                                ))
                                .rotate(ui::radians(eff_rotate.to_radians()))
                                .translate(point(
                                    ui::ScaledPixels(-cx_win),
                                    ui::ScaledPixels(-cy_win),
                                ))
                        } else {
                            ui::TransformationMatrix::unit()
                        };
                        let mask = Bounds::new(
                            point(px(shape_x + pad_x - mask_bleed), px(shape_y - mask_bleed)),
                            size(
                                px(inner_w + 2.0 * mask_bleed),
                                px(layout_h + 2.0 * mask_bleed),
                            ),
                        );
                        window.with_paint_transformation(rot, |window| {
                            window.with_local_paint_mask(
                                ui::ContentMask { bounds: mask },
                                |window| {
                                    laid_out.paint_at(
                                        origin_pt,
                                        &selections,
                                        &carets,
                                        None,
                                        window,
                                        cx,
                                    );
                                },
                            );
                        });
                    }
                } else {
                    laid_out.paint_at(origin_pt, &selections, &carets, None, window, cx);
                }
            }
        },
    )
    .size_full();

    let mut el = div()
        .absolute()
        .left(px(box_x))
        .top(px(box_y))
        .w(px(box_w))
        .h(px(box_h));
    if is_frame_title {
        // `.frame-title-editor`: keep the full pill geometry on the child so partial viewport
        // clipping by `edgeless.viewport` (`overflow_hidden`) cuts the real pill edge cleanly
        // without clipping its 2 px focus ring inside the viewport.
        let pill = div()
            .absolute()
            .left(px(layout_x - box_x))
            .top(px(layout_y - box_y))
            .w(px(layout_w))
            .h(px(layout_h))
            .overflow_hidden()
            .rounded(px(4.0))
            .bg(editor.frame_title_colors.map_or(bg, |(pill_bg, _)| pill_bg))
            .border_1()
            .border_color(border)
            .shadow(
                vec![
                    ui::BoxShadow::new(px(0.0), px(0.0), border.opacity(0.3))
                        .spread_radius(px(2.0)),
                ]
                .into(),
            )
            .child(text_canvas);
        el = el.child(pill);
    } else {
        el = el.overflow_hidden();
        if !in_place {
            el = el.rounded(px(4.0)).bg(bg).border_2().border_color(border);
        }
        el = el.child(text_canvas);
    }
    let el = el
        .when_some(
            editor.link_field().zip(editor.toolbar.as_ref()),
            |el, (field, toolbar)| {
                let field_id = field.entity_id();
                let sync = toolbar.sync_link_focus.clone();
                el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    sync(Some(field_id), window, cx);
                })
            },
        )
        .snapshot(
            ui::snap_id!("edgeless.inline_edit"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        )
        .snapshot_text(LabelSnapshotText(editor));
    let toolbar = editor
        .toolbar
        .as_ref()
        .filter(|_| !editor.composing() && !sel.is_empty())
        .and_then(|toolbar| {
            let viewport = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
            let laid = layout.as_ref().as_ref()?;
            let label = Bounds::new(
                point(px(layout_x), px(layout_y)),
                size(px(layout_w), px(layout_h)),
            );
            let pivot = label.center();
            let mut anchor = None;
            for rect in laid.selection_rects(sel.start as u64, sel.end as u64) {
                for (x, y) in [
                    (rect.left(), rect.top()),
                    (rect.right(), rect.top()),
                    (rect.left(), rect.bottom()),
                    (rect.right(), rect.bottom()),
                ] {
                    let (x, y) = super::rotate_point_around(
                        f32::from(label.origin.x + x) + text_x,
                        f32::from(label.origin.y + y) + text_y,
                        pivot.x.into(),
                        pivot.y.into(),
                        eff_rotate,
                    );
                    let pt = Bounds::new(point(px(x), px(y)), size(px(0.0), px(0.0)));
                    anchor = Some(anchor.map_or(pt, |acc: Bounds<Pixels>| acc.union(&pt)));
                }
            }
            let anchor = anchor?.intersect(&Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(viewport_width), px(viewport_height)),
            ));
            if (anchor.size.width <= px(0.0) || anchor.size.height <= px(0.0))
                && editor.link_field().is_none()
            {
                return None;
            }
            let anchor = FlowRect::new(
                anchor.origin.x.into(),
                anchor.origin.y.into(),
                anchor.size.width.into(),
                anchor.size.height.into(),
            );
            Some(format_toolbar(
                editor, toolbar, sel, anchor, viewport, palette, locale,
            ))
        });
    sync_link_focus(editor, toolbar.is_some(), window);
    Some(
        div()
            .absolute()
            .inset_0()
            .child(el)
            .children(toolbar)
            .into_any_element(),
    )
}

fn sync_link_focus(editor: &EdgelessLabelEditor, visible: bool, window: &ui::Window) {
    let hidden_field = (!visible)
        .then(|| editor.link_field().map(ui::AnyView::entity_id))
        .flatten();
    if (editor.restore_editor_focus || hidden_field.is_some())
        && let Some(toolbar) = &editor.toolbar
    {
        let sync = toolbar.sync_link_focus.clone();
        window.on_next_frame(move |window, cx| sync(hidden_field, window, cx));
    }
}

fn format_toolbar(
    editor: &EdgelessLabelEditor,
    toolbar: &super::label_editor::LabelToolbar,
    sel: std::ops::Range<usize>,
    anchor: FlowRect,
    viewport: FlowRect,
    palette: &Palette,
    locale: Locale,
) -> AnyElement {
    const ID: &str = "edgeless.label_format";
    const GAP: f32 = 4.0;
    let marks = MarkState::from_delta_range(&editor.delta, sel.start, sel.end);
    let actions = [
        (FormatAction::Bold, "BoldIcon", marks.bold),
        (FormatAction::Italic, "ItalicIcon", marks.italic),
        (FormatAction::Underline, "UnderLineIcon", marks.underline),
        (FormatAction::Strike, "StrikeThroughIcon", marks.strike),
        (FormatAction::Code, "CodeIcon", marks.code),
        (FormatAction::Link, "LinkIcon", marks.link.is_some()),
        (FormatAction::Highlight, "", marks.background.is_some()),
    ];
    let button_size = if toolbar.touch {
        44.0
    } else {
        TOOLBAR_CHROME_BTN
    };
    let max_width = (viewport.w - 16.0).max(1.0);
    let padding = 2.0 * TOOLBAR_CHROME_PX + 1.0 + (actions.len() - 1) as f32 * GAP;
    let button_size = button_size.min(((max_width - padding) / actions.len() as f32).max(1.0));
    let width = if editor.has_link_field() {
        max_width.min(320.0)
    } else {
        padding + actions.len() as f32 * button_size
    };
    let height = if toolbar.touch {
        46.0
    } else {
        TOOLBAR_CHROME_HEIGHT
    };
    let rect = place_popover(
        anchor,
        (width, height),
        viewport,
        Placement::Above,
        ui::Direction::Ltr,
        TOOLBAR_CHROME_OFFSET,
        8.0,
    )
    .rect;
    let mut row = toolbar_chrome_container(
        "edgeless-label-format",
        rect,
        1.0,
        true,
        ui::snap_id!("{}", ID),
        palette,
    )
    .gap(px(GAP));
    if let Some(field) = editor.link_field() {
        return row.child(field.clone()).into_any_element();
    }
    for (action, name, active) in actions {
        let icon = IconPaint::named(name);
        let color = if active {
            palette.brand
        } else {
            palette.text_primary
        };
        let hover = palette.hover;
        let toolbar = toolbar.clone();
        let glyph = if action == FormatAction::Highlight {
            duotone_text_badge(
                color,
                marks
                    .background
                    .as_deref()
                    .and_then(|token| palette.theme.css_color(token)),
                chrome_border_color(palette),
            )
        } else {
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| icon.paint(bounds, color, window, cx),
            )
            .w(px(TOOLBAR_CHROME_ICON))
            .h(px(TOOLBAR_CHROME_ICON))
            .into_any_element()
        };
        row = row.child(
            div()
                .id(action.id())
                .flex_none()
                .size(px(button_size))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .snapshot(
                    ui::snap_id!("{ID}.{}", action.id()),
                    Some(ui::snap_id!("{ID}")),
                )
                .snapshot_focused(active)
                .snapshot_text(action.label(locale))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    toolbar.run(action, window, cx);
                    cx.stop_propagation();
                })
                .child(glyph),
        );
    }
    if !editor.highlight_menu_open() {
        return row.into_any_element();
    }
    let menu_width = max_width.min(260.0);
    let menu_height = if toolbar.touch { 104.0 } else { 80.0 };
    let menu_rect = place_popover(
        rect,
        (menu_width, menu_height),
        viewport,
        Placement::BelowStart,
        ui::Direction::Ltr,
        4.0,
        8.0,
    )
    .rect;
    let mut menu = toolbar_dropdown_panel(
        "edgeless-label-highlight",
        menu_rect,
        1.0,
        true,
        ui::snap_id!("edgeless.label_format.highlight_menu"),
        ui::snap_id!("{ID}"),
        palette,
    )
    .child(
        div()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .child(Key::EditorEdgelessLabelFormatBackground.t(locale)),
    );
    for colors in HighlightColor::ALL.chunks(5) {
        let mut swatches = div().flex().gap(px(3.0));
        for &color in colors {
            let token = color.bg_css_var();
            let active = marks.background.as_deref() == token;
            let fill = token
                .and_then(|token| palette.theme.css_color(token))
                .unwrap_or(palette.panel);
            let toolbar = toolbar.clone();
            let ink = palette.text_primary;
            let border = if active {
                palette.brand
            } else {
                chrome_border_color(palette)
            };
            swatches = swatches.child(
                div()
                    .id(color.id())
                    .size(px(if toolbar.touch { 40.0 } else { 25.0 }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .bg(fill)
                    .border_1()
                    .border_color(border)
                    .text_color(ink)
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .cursor_pointer()
                    .snapshot(
                        ui::snap_id!("{ID}.highlight_menu.background.{}", color.id()),
                        Some(ui::snap_id!("edgeless.label_format.highlight_menu")),
                    )
                    .snapshot_text(color.label().t(locale))
                    .snapshot_focused(active)
                    .on_click(move |_, window, cx| {
                        toolbar.highlight(color, window, cx);
                        cx.stop_propagation();
                    })
                    .child("A"),
            );
        }
        menu = menu.child(swatches);
    }
    div()
        .absolute()
        .inset_0()
        .child(row)
        .child(menu)
        .into_any_element()
}

/// Local `(x, y)` origin for the laid-out text inside an open [`EdgelessLabelEditor`] box.
pub fn label_editor_text_origin(
    editor: &EdgelessLabelEditor,
    box_height: f32,
    text_height: f32,
    zoom: f32,
) -> (f32, f32) {
    if let Some(st) = &editor.shape_style {
        let py = st.padding[0] * zoom;
        let pad_x = st.padding[1] * zoom;
        let top = match st.vertical_align {
            blocksuite_playground_doc::read::VerticalAlign::Top => py,
            blocksuite_playground_doc::read::VerticalAlign::Center => {
                ((box_height - text_height) * 0.5).max(py)
            }
            blocksuite_playground_doc::read::VerticalAlign::Bottom => box_height - py - text_height,
        };
        (pad_x, top)
    } else if matches!(editor.target, super::LabelTarget::FrameTitle { .. }) {
        (4.0, (box_height - text_height) * 0.5)
    } else {
        (6.0, 6.0)
    }
}

/// Lay out an open [`EdgelessLabelEditor`]'s display text (including IME underline marks)
/// for both overlay painting and inside-label pointer hit-testing.
pub fn layout_label_editor_paragraph(
    editor: &EdgelessLabelEditor,
    width: f32,
    zoom: f32,
    theme: PlaygroundTheme,
    window: &ui::Window,
) -> Option<crate::rich_text::LaidOutRichParagraph> {
    let pad_x = editor
        .shape_style
        .as_ref()
        .map_or(6.0, |st| st.padding[1] * zoom);
    let wrap_w = match (&editor.shape_style, &editor.target) {
        (_, super::LabelTarget::FrameTitle { .. }) => 1e6,
        (Some(_), _) => (width - 2.0 * pad_x).max(zoom.max(0.25)),
        (None, _) => (width - 2.0 * pad_x).max(20.0),
    };
    let mut delta = editor.display_delta();
    if let Some(st) = &editor.shape_style
        && matches!(st.font_style.as_str(), "italic" | "oblique")
    {
        for op in &mut delta {
            if let TextDeltaOp::Insert { format, .. } = op {
                format
                    .get_or_insert_with(Default::default)
                    .entry("italic".into())
                    .or_insert(Any::True);
            }
        }
    }
    let style = if let Some(st) = &editor.shape_style {
        let color_str = match &st.color {
            blocksuite_playground_doc::read::ColorValue::Single(v) => v.as_str(),
            blocksuite_playground_doc::read::ColorValue::Themed { light, dark } => {
                if theme == PlaygroundTheme::Light {
                    light.as_str()
                } else {
                    dark.as_str()
                }
            }
        };
        let text_color = theme
            .css_color(color_str)
            .unwrap_or_else(|| theme.palette().text_primary);
        let font_family: ui::SharedString = if st.font_family.is_empty() {
            FONT_SANS.into()
        } else {
            st.font_family
                .trim_start_matches("blocksuite:surface:")
                .to_string()
                .into()
        };
        let font_size = (st.font_size * zoom).max(0.5);
        let base_weight = ui::FontWeight(st.font_weight);
        let ts = window.text_system();
        let mut face = ui::font(font_family.clone());
        face.weight = base_weight;
        face.fallbacks = Some(crate::default_font_fallbacks());
        let font_id = ts.resolve_font(&face);
        let font_px = px(font_size);
        let ascent = f32::from(ts.ascent(font_id, font_px));
        let descent = f32::from(ts.descent(font_id, font_px)).abs();
        RichParagraphStyle {
            font_family,
            font_size,
            base_weight,
            line_height: (ascent + descent).max(0.5),
            baseline_offset: Some(ascent),
            text_color,
            align: match st.text_align {
                blocksuite_playground_doc::read::TextAlign::Left => ui::TextAlign::Left,
                blocksuite_playground_doc::read::TextAlign::Center => ui::TextAlign::Center,
                blocksuite_playground_doc::read::TextAlign::Right => ui::TextAlign::Right,
            },
            gfx_per_delta_rtl: true,
            ..RichParagraphStyle::from_theme(theme.mode())
        }
    } else {
        let is_frame_title = matches!(editor.target, super::LabelTarget::FrameTitle { .. });
        RichParagraphStyle {
            font_family: FONT_SANS.into(),
            font_size: 14.0,
            base_weight: if is_frame_title {
                ui::FontWeight(500.0)
            } else {
                ui::FontWeight::NORMAL
            },
            line_height: 20.0,
            text_color: editor
                .frame_title_colors
                .map_or(theme.palette().text_primary, |(_, text)| text),
            gfx_per_delta_rtl: !is_frame_title,
            ..RichParagraphStyle::from_theme(theme.mode())
        }
    };
    let para = RichParagraph::from_delta(delta).ok()?;
    Some(para.layout(window.text_system(), &style, wrap_w))
}

#[cfg(test)]
mod tests {
    use y_octo::{TextAttributes, TextInsert};

    use super::*;

    #[test]
    fn label_marks_intersect_across_utf16_runs() {
        let mut full = TextAttributes::new();
        for key in ["bold", "italic", "underline", "strike", "code"] {
            full.insert(key.into(), Any::True);
        }
        for (key, value) in [
            ("link", "https://example.com"),
            ("color", "red"),
            ("background", "blue"),
        ] {
            full.insert(key.into(), Any::String(value.into()));
        }
        let mut mixed = full.clone();
        mixed.insert("italic".into(), Any::False);
        mixed.insert("code".into(), Any::Null);
        mixed.insert("link".into(), Any::String(String::new()));
        mixed.insert("color".into(), Any::String("green".into()));
        let delta = [
            TextDeltaOp::Insert {
                insert: TextInsert::Text("A😀".into()),
                format: Some(full.clone()),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(String::new()),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![]),
                format: Some(full),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("B".into()),
                format: Some(mixed),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" C".into()),
                format: None,
            },
        ];
        let all = MarkState {
            bold: true,
            italic: true,
            underline: true,
            strike: true,
            code: true,
            link: Some("https://example.com".into()),
            color: Some("red".into()),
            background: Some("blue".into()),
        };
        let common = MarkState {
            bold: true,
            underline: true,
            strike: true,
            background: Some("blue".into()),
            ..MarkState::default()
        };
        let mixed = MarkState {
            color: Some("green".into()),
            ..common.clone()
        };
        let clear = MarkState::default();
        for (range, expected) in [
            (0..0, &clear),
            (1..3, &all),
            (3..4, &all),
            (0..4, &all),
            (4..5, &mixed),
            (2..5, &common),
            (0..7, &clear),
            (5..7, &clear),
            (7..8, &clear),
        ] {
            assert_eq!(
                MarkState::from_delta_range(&delta, range.start, range.end),
                *expected,
                "{range:?}"
            );
        }
    }
}
