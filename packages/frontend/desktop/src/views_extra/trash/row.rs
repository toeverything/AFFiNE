use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, Div, FocusHandle, InteractiveElement, IntoElement, ParentElement, Pixels,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{TrashControls, TrashSelection, action_button};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::DesktopDocMeta,
    open_mode::{OpenMode, is_middle_click, link_open_mode},
    peek_view::tooltip_bubble,
    views_extra::{
        button, display_time,
        docs_explorer::rows::doc_icon,
        max_width,
        scroll::{TRASH_ROW_HEIGHT, doc_identity},
        selection_icon,
    },
    workbench::{DesktopShellView, page_header::doc_icon::doc_icon_or_svg},
};

pub(super) fn trash_row(
    doc: &DesktopDocMeta,
    created_at_ms: Option<i64>,
    shell: &DesktopShellView,
    state: &TrashSelection,
    (palette, writable, width): (DesktopPalette, bool, Pixels),
    controls: &TrashControls,
    select_bar: &FocusHandle,
) -> AnyElement {
    let identity = doc_identity(&doc.id);
    // Leave room for the title, updated date, and actions in a narrow pane.
    let compact = width < px(480.0);
    let theme = shell.state.theme;
    let store = &shell.state.store;
    let views = store.views();
    let locale = shell.state.locale();
    let toggle = writable.then(|| {
        let id = doc.id.clone();
        let toggle = Rc::new(controls.action(move |selection, _| {
            selection.select_mode = true;
            if !selection.selected.remove(&id) {
                selection.selected.insert(id.clone());
            }
            None
        }));
        let select_bar = select_bar.clone();
        move |event: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            toggle(event, window, app);
            window.focus(&select_bar, app);
        }
    });
    let checked = state.selected.contains(&doc.id);
    let select = button(("DesktopTrashSelect", identity), "", palette, writable)
        .snapshot(
            ui::snap_id!("desktop.trash.select.{}", doc.id),
            Some(ui::snap_id!("desktop.trash.view")),
        )
        .child(selection_icon(checked, palette));
    let select = match toggle.clone() {
        Some(toggle) => select.on_click(toggle),
        None => select,
    };
    let title_text = if doc.title.trim().is_empty() {
        Key::ShellWorkbenchUntitled.t(locale).to_owned()
    } else {
        doc.title.clone()
    };
    let custom_icon = store.doc_icon(&doc.id);
    let title = div()
        .id(("DesktopTrashOpen", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.open.{}", doc.id),
            Some(ui::snap_id!("desktop.trash.view")),
        )
        .snapshot_text(title_text.clone())
        .flex()
        .items_center()
        .flex_grow(1.0)
        .flex_basis(px(72.0))
        .min_w(px(24.0))
        .h(px(28.0))
        .overflow_hidden()
        .gap(px(8.0))
        .cursor_pointer()
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.trash.icon.{}", doc.id),
                    Some(ui::snap_id!("desktop.trash.view")),
                )
                .flex_shrink(0.0)
                .child(doc_icon_or_svg(
                    custom_icon.as_ref(),
                    doc_icon(doc, &shell.state.today_date),
                    18.0,
                    16.0,
                    palette.text_secondary,
                    theme,
                )),
        )
        .child(div().min_w_0().truncate().child(title_text));
    let title = match toggle.clone().filter(|_| state.select_mode) {
        Some(toggle) => title.on_click(toggle),
        None => {
            let doc_id = doc.id.clone();
            let open_controls = controls.clone();
            let shift_toggle = toggle;
            let aux_id = doc.id.clone();
            let aux_controls = controls.clone();
            let mut title = title.on_click(move |event, window, app| {
                if event.modifiers().shift
                    && let Some(toggle) = &shift_toggle
                {
                    toggle(event, window, app);
                } else {
                    open_controls.open_doc(&doc_id, link_open_mode(event, window), app);
                }
            });
            title.interactivity().on_aux_click(move |event, _, app| {
                if is_middle_click(event) {
                    app.stop_propagation();
                    aux_controls.open_doc(&aux_id, OpenMode::NewTab, app);
                }
            });
            title
        }
    };
    let defined_tags = (!compact && !doc.tags.is_empty())
        .then(|| views.defined_doc_tags(&doc.tags))
        .filter(|tags| !tags.is_empty());
    let tags = defined_tags.map(|defined_tags| {
        let tokens = crate::theme_tokens_for(theme);
        max_width(div(), ui::relative(0.35))
            .snapshot(
                ui::snap_id!("desktop.trash.tags.{}", doc.id),
                Some(ui::snap_id!("desktop.trash.view")),
            )
            .flex()
            .min_w_0()
            .overflow_hidden()
            .gap(px(4.0))
            .children(defined_tags.into_iter().map(|tag| {
                let color = ui::rgb(tag.color(tokens));
                max_width(div(), ui::relative(1.0))
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .gap(px(5.0))
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(palette.bg_pill)
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_shrink(0.0)
                            .rounded(px(3.0))
                            .bg(color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(tag.definition.name.clone()),
                    )
            }))
    });

    let date = |snapshot, ms| {
        let label = display_time(ms);
        div()
            .snapshot(snapshot, Some(ui::snap_id!("desktop.trash.view")))
            .snapshot_text(label.clone())
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child(label)
    };
    let restore = quick_action(
        ("DesktopTrashRestore", identity),
        ui::snap_id!("desktop.trash.restore.{}", doc.id),
        Key::ShellWorkbenchRestore.t(locale),
        (icons::RESET.svg.as_bytes(), false),
        (palette, theme, writable),
    );
    let delete = quick_action(
        ("DesktopTrashDelete", identity),
        ui::snap_id!("desktop.trash.delete.{}", doc.id),
        Key::ShellWorkbenchDeletePermanently.t(locale),
        (icons::DELETE_PERMANENTLY.svg.as_bytes(), true),
        (palette, theme, writable),
    );
    let (restore, delete) = if writable {
        let id = doc.id.clone();
        let restore = action_button(
            restore,
            palette,
            controls.restore(move |_| vec![id.clone()], true),
        );
        let id = doc.id.clone();
        let delete = action_button(delete, palette, controls.delete(move |_| vec![id.clone()]));
        (restore, delete)
    } else {
        (restore, delete)
    };
    div()
        .id(("DesktopTrashRow", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.row.{}", doc.id),
            Some(ui::snap_id!("desktop.workbench")),
        )
        .flex()
        .items_center()
        .min_w_0()
        .h(px(TRASH_ROW_HEIGHT))
        .overflow_hidden()
        .gap(px(if compact { 4.0 } else { 8.0 }))
        .rounded(px(6.0))
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(select)
        .child(title)
        .children(tags)
        .children((!compact).then(|| {
            date(
                ui::snap_id!("desktop.trash.created.{}", doc.id),
                created_at_ms,
            )
            .min_w_0()
            .truncate()
        }))
        .child(
            date(
                ui::snap_id!("desktop.trash.updated.{}", doc.id),
                Some(doc.updated_at_ms),
            )
            .flex_shrink(0.0),
        )
        .child(restore)
        .child(delete)
        .into_any_element()
}

const TRASH_DELETE_GROUP: &str = "trash-delete";

fn quick_action(
    id: impl Into<ui::ElementId>,
    snapshot: ui::SnapshotId,
    label: &'static str,
    (icon, destructive): (&'static [u8], bool),
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
) -> Stateful<Div> {
    let icon_color = if writable {
        palette.text_secondary
    } else {
        palette.text_muted
    };
    let mut glyph = svg().data(icon).size(px(20.0)).text_color(icon_color);
    if writable && destructive {
        glyph = glyph.group_hover(TRASH_DELETE_GROUP, move |style| {
            style.text_color(palette.danger)
        });
    }
    let mut button = div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.trash.view")))
        .flex()
        .flex_shrink(0.0)
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .child(glyph);
    if writable {
        let hover_bg = if destructive {
            palette.danger_soft
        } else {
            palette.hover_color
        };
        if destructive {
            button = button.group(TRASH_DELETE_GROUP);
        }
        button = button
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg));
    }
    button
        .interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            tooltip_bubble(label, theme)
        }));
    button
}

#[cfg(test)]
mod tests {
    use affine_store::directory::DocMode;
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
        px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopRoute, DesktopShellView, register_desktop_fonts};

    #[test]
    fn trash_row_hides_undefined_tag_ids_and_keeps_definition_order() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        let doc = state
            .store
            .create_doc("Trashed Tagged", DocMode::Page, None, 2_000_000_000_000);
        state.store.docs.get_mut(&doc).unwrap().meta.tags =
            vec!["architecture".into(), "ZMUt3P1UEZ".into(), "rust".into()];
        assert!(state.store.trash_doc(&doc, 2_000_000_000_100));
        state.navigate_active_pane(DesktopRoute::Trash);

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        platform
            .windows()
            .into_iter()
            .next()
            .unwrap()
            .request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let tags_bounds = elements[&format!("desktop.trash.tags.{doc}")].bounds;
                    assert!(tags_bounds.width > 0.0);
                    assert!(
                        !elements
                            .values()
                            .any(|el| el.text.as_deref() == Some("ZMUt3P1UEZ"))
                    );
                    let frame = window.render_to_image().unwrap();
                    let rust_x = (tags_bounds.x as u32..tags_bounds.right() as u32)
                        .find(|&x| {
                            (tags_bounds.y as u32..tags_bounds.bottom() as u32)
                                .any(|y| frame.get_pixel(x, y).0[..3] == [0x1e, 0x96, 0xeb])
                        })
                        .expect("rust dot in trash row");
                    let arch_x = (tags_bounds.x as u32..tags_bounds.right() as u32)
                        .find(|&x| {
                            (tags_bounds.y as u32..tags_bounds.bottom() as u32)
                                .any(|y| frame.get_pixel(x, y).0[..3] == [0x7c, 0x5c, 0xfa])
                        })
                        .expect("architecture dot in trash row");
                    assert!(
                        rust_x < arch_x,
                        "rust ({rust_x}) must precede arch ({arch_x})"
                    );
                })
                .unwrap();
        });
    }
}
