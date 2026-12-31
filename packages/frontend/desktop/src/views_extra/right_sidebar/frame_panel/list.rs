use std::{collections::BTreeSet, rc::Rc};

use blocksuite_editor::{
    edgeless::{PreparedEdgelessScene, PresentationFrame, parse_xywh},
    scroll::{ScrollAxis, wheel_delta},
};
use blocksuite_playground_doc::read::BlockContent;
use playground::PlaygroundView;
use ui::{
    App, ElementId, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use ui_kit::VirtualList;

use crate::{DesktopFlexExt, DesktopPalette, workbench::DesktopShellView};

use super::{
    FrameTitleInput, LIST_ID, PREVIEW_HEIGHT, PanelState, ROW_HEIGHT, ROW_STRIDE, ReorderList,
    SELECTED_BORDER, Target, frame_order_updates, frame_preview, max_width, write_frame_order,
};

pub(super) fn frame_list(
    state: &Entity<PanelState>,
    target: &Target,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement {
    let reorder = window.use_keyed_state(
        ElementId::NamedInteger(
            "inspector-frame-reorder".into(),
            ui::hash(&(&target.workspace, &target.doc, target.pane, target.tab)),
        ),
        app,
        |_, cx| ReorderList::new(cx),
    );
    let reorder = reorder.read(app);
    let data = state.read(app);
    let writable = target.writable_editor(shell.read(app), app).is_some();
    let editor = target.active_editor(shell.read(app), app);
    let selection = editor
        .as_ref()
        .map(|editor| editor.read(app).edgeless_selection());
    let measured_height = data.viewport_height;
    let viewport = measured_height.unwrap_or_else(|| f32::from(window.viewport_size().height));
    let list = VirtualList::fixed(data.frames.len(), ROW_STRIDE);
    let offset = ScrollAxis::new(data.scroll, list.total_height() - viewport).offset;
    let slice = list.window(viewport, offset, ROW_STRIDE);
    let mut rows = div()
        .w_full()
        .relative()
        .top(px(slice.leading_spacer - offset))
        .flex_shrink(0.0)
        .px(px(8.0))
        .flex()
        .flex_col();
    for index in slice.visible_range {
        let frame = &data.frames[index];
        let card = frame_card(
            frame,
            index,
            selection.is_some_and(|selection| selection.contains(&frame.id)),
            data.preview.clone(),
            palette,
            target.clone(),
            shell.clone(),
            writable.then_some(state),
            data.title
                .as_ref()
                .filter(|(id, _)| writable && id == &frame.id)
                .map(|(_, input)| input),
        );
        let mut row = div()
            .id(("frame-order", ui::hash(&frame.id)))
            .h(px(ROW_STRIDE))
            .flex_shrink(0.0)
            .child(card);
        if writable && data.title.is_none() {
            let (id, target, shell) = (frame.id.clone(), target.clone(), shell.clone());
            row = reorder.row(
                row,
                &frame.id,
                palette.accent,
                move |source, after, _, app| {
                    target.edit(
                        &shell,
                        app,
                        |snapshot| frame_order_updates(snapshot, source, &id, after),
                        write_frame_order,
                    );
                },
            );
        }
        rows = rows.child(row);
    }
    let measure_state = state.clone();
    let scroll_state = state.clone();
    let total_height = list.total_height();
    let (target, shell) = (target.clone(), shell.clone());
    reorder
        .container(div())
        .id(LIST_ID)
        .snapshot(
            ui::snap_id!("{LIST_ID}"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_scroll_range(
            ui::point(px(0.0), px(offset)),
            ui::point(px(0.0), px((total_height - viewport).max(0.0))),
        )
        .relative()
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        // A click outside the cards clears a frame selection.
        .on_click(move |_, window, app| {
            shell.update(app, |shell, cx| {
                let Some(editor) = target.active_editor(shell, cx) else {
                    return;
                };
                if selected_frames(editor.read(cx)).is_empty() {
                    return;
                }
                editor.update(cx, |editor, cx| {
                    editor.edgeless_commit_inline_edit(window, cx);
                    editor.edgeless_set_selection([], cx);
                });
            });
        })
        .on_scroll(move |event, _, app| {
            scroll_state.update(app, |data, cx| {
                let (_, dy) = wheel_delta(event, 0.0);
                let mut axis = ScrollAxis::new(
                    data.scroll,
                    total_height - data.viewport_height.unwrap_or(viewport),
                );
                if axis.apply(dy) {
                    data.scroll = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(rows)
        .child(
            canvas(
                move |bounds, window, _| {
                    let height = f32::from(bounds.size.height);
                    if measured_height != Some(height) {
                        window.on_next_frame(move |_, app| {
                            measure_state.update(app, |data, cx| {
                                data.viewport_height = Some(height);
                                data.scroll =
                                    ScrollAxis::new(data.scroll, total_height - height).offset;
                                cx.notify();
                            });
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
}

#[allow(clippy::too_many_arguments)]
fn frame_card(
    frame: &PresentationFrame,
    index: usize,
    selected: bool,
    preview: Option<Rc<PreparedEdgelessScene>>,
    palette: DesktopPalette,
    target: Target,
    shell: Entity<DesktopShellView>,
    state: Option<&Entity<PanelState>>,
    input: Option<&Entity<FrameTitleInput>>,
) -> impl IntoElement {
    let id = frame.id.clone();
    let key = ui::snap_id!("desktop.inspector.frame.item.{id}");
    let title = if frame.title.is_empty() {
        SharedString::new_static("Frame")
    } else {
        SharedString::new(&frame.title)
    };
    let title_element = if let Some(input) = input {
        input.clone().into_any_element()
    } else {
        let mut label = div()
            .min_w_0()
            .text_ellipsis()
            .id(("frame-title", ui::hash(&id)))
            .snapshot(
                ui::snap_id!("desktop.inspector.frame.title.{id}"),
                Some(ui::snap_id!("{LIST_ID}")),
            )
            .child(title.clone());
        if let Some(state) = state {
            let (target, shell, state) = (target.clone(), shell.clone(), state.clone());
            let (id, original) = (id.clone(), frame.title.clone());
            label = label.on_click(move |event, window, app| {
                if event.click_count() < 2 || target.writable_editor(shell.read(app), app).is_none()
                {
                    return;
                }
                app.stop_propagation();
                let (target, shell, id, original) =
                    (target.clone(), shell.clone(), id.clone(), original.clone());
                let active_id = id.clone();
                let panel = state.downgrade();
                let input = FrameTitleInput::open(
                    original.clone(),
                    palette,
                    window,
                    app,
                    move |value, app| {
                        let _ = panel.update(app, |state, cx| {
                            state.title = None;
                            cx.notify();
                        });
                        if let Some(value) = value.filter(|value| *value != original) {
                            target.edit(
                                &shell,
                                app,
                                |snapshot| {
                                    Ok(matches!(
                                        snapshot.block(&id).map(|node| &node.content),
                                        Some(BlockContent::Frame { .. })
                                    )
                                    .then_some(value))
                                },
                                |value, page| {
                                    page.set_block_title_text(&id, &value, 0)?;
                                    Ok(())
                                },
                            );
                        }
                    },
                );
                state.update(app, |state, cx| {
                    state.title = Some((active_id, input));
                    cx.notify();
                });
            });
        }
        label.into_any_element()
    };
    max_width(div(), px(284.0))
        .id(("frame-item", ui::hash(&id)))
        .snapshot(key, Some(ui::snap_id!("{LIST_ID}")))
        .snapshot_text(title.clone())
        .on_click(|_, _, app| app.stop_propagation())
        .w_full()
        .h(px(ROW_HEIGHT))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .h(px(20.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .child(
                    div()
                        .h(px(18.0))
                        .min_w(px(18.0))
                        .px(px(3.0))
                        .flex()
                        .flex_shrink(0.0)
                        .items_center()
                        .justify_center()
                        .rounded(px(2.0))
                        .bg(palette.text_primary)
                        .text_color(palette.bg_canvas)
                        .font_weight(FontWeight::MEDIUM)
                        .child((index + 1).to_string()),
                )
                .child(title_element),
        )
        .child(
            div()
                .id(("desktop.inspector.frame.preview", ui::hash(&id)))
                .tab_stop(true)
                .cursor_pointer()
                .h(px(PREVIEW_HEIGHT))
                .w_full()
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden()
                .rounded(px(8.0))
                .bg(palette.bg_surface)
                .border(px(if selected { 2.0 } else { 1.0 }))
                .border_color(if selected {
                    ui::rgb(SELECTED_BORDER).into()
                } else {
                    palette.border
                })
                .children(
                    frame
                        .bounds
                        .zip(preview)
                        .map(|(frame, scene)| frame_preview::thumbnail(frame, scene, palette)),
                )
                // A double click also opens the canvas on the frame.
                .on_click(move |event, window, app| {
                    app.stop_propagation();
                    let fit = event.click_count() >= 2;
                    shell.update(app, |shell, cx| {
                        let Some(editor) = target.active_editor(shell, cx) else {
                            return;
                        };
                        let view = editor.read(cx);
                        let Some(BlockContent::Frame { xywh, .. }) = view
                            .page_snapshot()
                            .and_then(|snapshot| snapshot.block(&id))
                            .map(|block| &block.content)
                        else {
                            return;
                        };
                        let bounds = parse_xywh(xywh).filter(|_| fit);
                        let selection = if fit {
                            BTreeSet::from([id.clone()])
                        } else {
                            click_selection(selected_frames(view), &id, event.modifiers().shift)
                        };
                        if fit {
                            Target::switch_mode(shell, &editor, cx);
                        }
                        editor.update(cx, |editor, cx| {
                            editor.edgeless_commit_inline_edit(window, cx);
                            editor.edgeless_set_selection(selection, cx);
                            if let Some(camera) = bounds.and_then(|frame| {
                                frame_preview::fit_frame(frame, editor.canvas_rect(window).1)
                            }) {
                                editor.set_edgeless_camera(
                                    camera.pan_x,
                                    camera.pan_y,
                                    camera.zoom,
                                    cx,
                                );
                            }
                        });
                    });
                }),
        )
}

/// The frames in the canvas selection of `editor`. The cards show this selection.
fn selected_frames(editor: &PlaygroundView) -> BTreeSet<String> {
    let Some(snapshot) = editor.page_snapshot() else {
        return BTreeSet::new();
    };
    editor
        .edgeless_selection()
        .iter()
        .filter(|id| {
            matches!(
                snapshot.block(id).map(|block| &block.content),
                Some(BlockContent::Frame { .. })
            )
        })
        .cloned()
        .collect()
}

/// The frame selection after a click on the card of `id`, as in Web `0.27.5`: a click on a
/// selected card removes its frame, a `Shift` click adds the frame, and a plain click selects
/// only the frame.
pub(super) fn click_selection(
    mut selection: BTreeSet<String>,
    id: &str,
    multiselect: bool,
) -> BTreeSet<String> {
    if !selection.remove(id) {
        if !multiselect {
            selection.clear();
        }
        selection.insert(id.to_owned());
    }
    selection
}
