//! The `select` and `multi-select` cells of a database backlink row and their option picker.

use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::database::TAG_COLOR_PALETTE;
use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn, DatabaseSelectOption},
    schema::DatabaseCellSpec,
};
use ui::{
    Anchor, App, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, anchored, deferred, div, point, px,
};
use ui_tokens::icons;

use super::{Panel, PropertyFocusStop, activate, icon, scroll_menu};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DatabaseBacklink, DatabaseCellEdit, select_option_rgb},
    widgets::menu_item::{apply_menu_row_hover, menu_row_icon},
};

const PICKER_DEFAULT_W: f32 = 220.0;
const PICKER_MIN_W: f32 = 120.0;
const PICKER_EDGE_MARGIN: f32 = 8.0;
const PICKER_SCROLL_INSET: f32 = 8.0;
const PAGE_INFO_CARD_MAX_W: f32 = 504.0;
const PAGE_INFO_CARD_EDGE_INSET: f32 = 32.0;

fn picker_horizontal_layout(in_dialog: bool, viewport_w: f32, anchor_left: f32) -> (f32, f32) {
    let half_vp = (viewport_w * 0.5).max(0.0);
    let edge = PICKER_EDGE_MARGIN.min(half_vp);
    let (min_left, max_right) = if in_dialog {
        let card_w = (viewport_w - PAGE_INFO_CARD_EDGE_INSET).clamp(0.0, PAGE_INFO_CARD_MAX_W);
        let min_l =
            ((viewport_w - card_w) * 0.5 + PICKER_EDGE_MARGIN).min((viewport_w - edge).max(0.0));
        let max_r = ((viewport_w + card_w) * 0.5 - PICKER_EDGE_MARGIN).max(min_l);
        (min_l, max_r)
    } else {
        (edge, (viewport_w - edge).max(edge))
    };
    let avail_w = (max_right - min_left).max(0.0);
    let menu_w = if avail_w >= PICKER_MIN_W {
        PICKER_DEFAULT_W.min(avail_w)
    } else {
        avail_w.max(1.0)
    };
    let max_left = (max_right - menu_w).max(min_left);
    let shift_x = anchor_left.clamp(min_left, max_left) - anchor_left;
    (menu_w.round(), shift_x.round())
}

impl Panel<'_> {
    pub(super) fn options(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        value: &DatabaseCellValue,
        key: &str,
    ) -> ui::AnyElement {
        let palette = self.properties.palette;
        let shell = self.properties.shell.read(self.app);
        let theme = shell.state.theme;
        let locale = shell.state.locale();
        let options = column.select_options();
        let selected = value.as_string_list();
        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .min_h(px(30.0))
            .px(px(6.0));
        let mut any = false;
        for option in options
            .iter()
            .filter(|option| selected.contains(&option.id))
        {
            any = true;
            chips = chips.child(option_chip(
                &option.value,
                select_option_rgb(&option.color, theme),
                palette,
            ));
        }
        if !any {
            chips = chips.child(
                div()
                    .text_color(palette.text_muted)
                    .child(Key::DocPageHeaderEmpty.t(locale)),
            );
        }
        if !self.writable {
            return chips.into_any_element();
        }
        let row_key = row.key.clone();
        let open = self.sections.read(self.app).picker.as_ref()
            == Some(&(row_key.clone(), column.id.clone()));
        let stop = self.focus_stop(&format!("{key}.value"));
        let focused = stop.handle.is_focused(self.window);
        let sections = self.sections.clone();
        let picker_key = (row_key, column.id.clone());
        let toggle = Rc::new(move |app: &mut App| {
            sections.update(app, |state, cx| {
                state.picker = if state.picker.as_ref() == Some(&picker_key) {
                    None
                } else {
                    Some(picker_key.clone())
                };
                cx.notify();
            });
        });
        let click = toggle.clone();
        let close = self.sections.clone();
        let tab_stop = self.properties.accepts_input;
        let trigger = chips
            .id(&stop.handle)
            .snapshot(
                ui::snap_id!(
                    "{}.database.{key}.value",
                    self.properties.location.snapshot_prefix()
                ),
                Some(ui::snap_id!(
                    "{}",
                    self.properties.location.parent_snapshot()
                )),
            )
            .snapshot_focused(focused)
            .track_focus(&stop.set_tab_stop(tab_stop))
            .tab_stop(tab_stop)
            .relative()
            .rounded(px(4.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(if focused {
                palette.accent
            } else {
                ui::transparent_black()
            })
            .cursor_pointer()
            .hover(move |style| style.bg(palette.hover_overlay))
            .child(stop.measure())
            .on_click(move |_, _, app| click(app))
            .on_key_down(move |event, window, app| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    toggle(app);
                } else if open && event.keystroke.key == "escape" {
                    // An open picker takes `Escape` before the dialog around it.
                    close.update(app, |state, cx| {
                        state.picker = None;
                        cx.notify();
                    });
                } else {
                    return;
                }
                window.prevent_default();
                app.stop_propagation();
            });
        let mut cell = div().relative().child(trigger);
        if let Some(bounds) = open.then(|| stop.bounds.get()).flatten() {
            cell = cell.child(self.picker(row, column, &options, &selected, key, bounds, stop));
        }
        cell.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn picker(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        options: &[DatabaseSelectOption],
        selected: &[String],
        key: &str,
        bounds: ui::Bounds<ui::Pixels>,
        anchor: PropertyFocusStop,
    ) -> impl IntoElement + use<> {
        let palette = self.properties.palette;
        let shell = self.properties.shell.read(self.app);
        let theme = shell.state.theme;
        let locale = shell.state.locale();
        let multiple = column.column_type == "multi-select";
        let prefix = self.properties.location.snapshot_prefix();
        let (menu_w, shift_x) = picker_horizontal_layout(
            prefix == "desktop.header.info",
            f32::from(self.window.viewport_size().width),
            f32::from(bounds.origin.x),
        );
        let scroll_w = (menu_w - PICKER_SCROLL_INSET).max(80.0);
        let mut menu = div()
            .w(px(menu_w))
            .occlude()
            .snapshot(ui::snap_id!("{prefix}.database.{key}.picker"), None)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .text_size(px(13.0))
            .text_color(palette.text_primary);
        let first_stop = self.stops.len();
        let epoch = self.sections.read(self.app).query_epoch;
        let search = self.input(
            &format!("{key}.search.{epoch}"),
            "",
            Key::DocPropertiesTypeHere.t(locale),
            Rc::new(|_, _| false),
            false,
        );
        let query = search.read(self.app).text().trim().to_owned();
        let search_stop = search.read(self.app).focus_stop();
        menu = menu.child(search);
        let mut choices = Vec::new();
        let mut list = div().flex().flex_col().gap(px(2.0));
        let needle = query.to_lowercase();
        let shown: Vec<_> = options
            .iter()
            .filter(|option| option.value.to_lowercase().contains(&needle))
            .collect();
        if !query.is_empty()
            && !options
                .iter()
                .any(|option| option.value.to_lowercase() == needle)
        {
            let save = self.write(row, &column.id);
            let sections = self.sections.clone();
            let (control, stop) = self.control(&format!("{key}.create"), Some(icons::PLUS));
            let control = control
                .child(
                    div()
                        .text_color(palette.text_muted)
                        .child(Key::ShellWorkbenchCreate.t(locale)),
                )
                .child(option_chip(
                    &query,
                    select_option_rgb(
                        TAG_COLOR_PALETTE[options.len() % TAG_COLOR_PALETTE.len()],
                        theme,
                    ),
                    palette,
                ));
            let value = query.clone();
            choices.push((stop.clone(), None));
            list = list.child(activate(control, stop, move |_, app| {
                if save(DatabaseCellEdit::CreateOption(value.clone()), app) {
                    sections.update(app, |state, cx| {
                        state.query_epoch += 1;
                        cx.notify();
                    });
                }
            }));
        } else if shown.is_empty() {
            list = list.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_color(palette.text_muted)
                    .child(Key::ShellWorkbenchNoResults.t(locale)),
            );
        }
        let option_menu = self.sections.read(self.app).option_menu.clone();
        for option in shown {
            let checked = selected.contains(&option.id);
            let edit = if multiple {
                DatabaseCellEdit::ToggleOption(option.id.clone())
            } else {
                DatabaseCellEdit::Value(if checked {
                    DatabaseCellSpec::Null
                } else {
                    DatabaseCellSpec::Text(option.id.clone())
                })
            };
            let save = self.write(row, &column.id);
            let sections = self.sections.clone();
            let (control, stop) = self.control(&format!("{key}.option.{}", option.id), None);
            let control = control
                .child(option_chip(
                    &option.value,
                    select_option_rgb(&option.color, theme),
                    palette,
                ))
                .child(div().flex_1())
                .children(checked.then(|| icon(icons::DONE, palette.accent)));
            let (more, more_stop) = {
                let sections = self.sections.clone();
                let id = option.id.clone();
                let (control, stop) = self.control(
                    &format!("{key}.option.{}.more", option.id),
                    Some(icons::MORE_HORIZONTAL),
                );
                let button = activate(control.px(px(4.0)), stop.clone(), move |_, app| {
                    sections.update(app, |state, cx| {
                        state.option_menu = if state.option_menu.as_deref() == Some(&id) {
                            None
                        } else {
                            Some(id.clone())
                        };
                        cx.notify();
                    });
                });
                (button, stop)
            };
            choices.push((stop.clone(), Some(more_stop)));
            let anchor = anchor.clone();
            let pick = activate(control.flex_1().min_w_0(), stop, move |window, app| {
                save(edit.clone(), app);
                if !multiple {
                    sections.update(app, |state, cx| {
                        state.picker = None;
                        cx.notify();
                    });
                    anchor.handle.focus(window, app);
                }
            });
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(pick)
                    .child(more),
            );
            if option_menu.as_deref() == Some(option.id.as_str()) {
                list = list.child(self.option_editor(row, column, option, key));
            }
        }
        // `0.27.5` `TagsInlineEditor` scrolls its options in a viewport up to 200 px tall
        // under the fixed search field.
        let rows = self.stops[first_stop + 1..].to_vec();
        // The properties panel keeps the trigger in view. The picker scrolls its own rows.
        for stop in &mut self.stops[first_stop..] {
            stop.bounds = anchor.bounds.clone();
        }
        menu = menu.child(scroll_menu(
            self.properties
                .database_key(self.target, &format!("{key}.options")),
            list,
            rows,
            (px(scroll_w), px(200.0)),
            self.window,
            self.app,
        ));
        let sections = self.sections.clone();
        let escape = self.sections.clone();
        let anchor_bounds = anchor.bounds.clone();
        deferred(
            anchored()
                .attach(bounds, Anchor::BottomLeft)
                .offset(point(px(shift_x), px(4.0)))
                .child(
                    menu.on_mouse_down_out(move |event, _, app| {
                        if !anchor_bounds
                            .get()
                            .is_some_and(|bounds| bounds.contains(&event.position))
                        {
                            sections.update(app, |state, cx| {
                                state.picker = None;
                                cx.notify();
                            });
                        }
                    })
                    .capture_key_down(move |event, window, app| {
                        let down = match event.keystroke.key.as_str() {
                            "down" => true,
                            "up" => false,
                            _ => return,
                        };
                        let current = choices.iter().position(|(row, more)| {
                            row.handle.is_focused(window)
                                || more
                                    .as_ref()
                                    .is_some_and(|stop| stop.handle.is_focused(window))
                        });
                        let next = match current {
                            Some(index) if down => choices.get(index + 1).or(choices.first()),
                            Some(index) => index
                                .checked_sub(1)
                                .and_then(|index| choices.get(index))
                                .or(choices.last()),
                            None if search_stop.handle.is_focused(window) && down => {
                                choices.first()
                            }
                            None if search_stop.handle.is_focused(window) => choices.last(),
                            None => return,
                        };
                        if let Some((row, _)) = next {
                            row.handle.focus(window, app);
                            window.prevent_default();
                            app.stop_propagation();
                        }
                    })
                    .on_key_down(move |event, window, app| {
                        if event.keystroke.key == "escape" {
                            escape.update(app, |state, cx| {
                                state.picker = None;
                                cx.notify();
                            });
                            anchor.handle.focus(window, app);
                            window.prevent_default();
                            app.stop_propagation();
                        }
                    }),
                ),
        )
        .priority(2)
    }

    /// Rename, recolor or delete one option, as the option menu of `0.27.5` `TagsInlineEditor`.
    fn option_editor(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        option: &DatabaseSelectOption,
        key: &str,
    ) -> Div {
        let palette = self.properties.palette;
        let theme = self.properties.shell.read(self.app).state.theme;
        let base = format!("{key}.option.{}", option.id);
        let rename = {
            let write = self.write(row, &column.id);
            let (id, color) = (option.id.clone(), option.color.clone());
            Rc::new(move |value: String, app: &mut App| {
                let value = value.trim().to_owned();
                !value.is_empty()
                    && write(
                        DatabaseCellEdit::UpdateOption {
                            id: id.clone(),
                            value,
                            color: color.clone(),
                        },
                        app,
                    )
            })
        };
        let name = self.input(
            &format!("{base}.name"),
            &option.value,
            Key::DocPageHeaderUntitled.t(self.locale()),
            rename,
            false,
        );
        let mut swatches = div().flex().flex_wrap().gap(px(2.0));
        for color in TAG_COLOR_PALETTE {
            let write = self.write(row, &column.id);
            let (id, value) = (option.id.clone(), option.value.clone());
            let name = color
                .trim_start_matches("var(--affine-tag-")
                .trim_end_matches(')');
            let (control, stop) = self.control(&format!("{base}.color.{name}"), None);
            let selected = option.color == color;
            let control = control.px(px(4.0)).child(
                div()
                    .size(px(16.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if selected {
                        palette.text_primary
                    } else {
                        ui::transparent_black()
                    })
                    .bg(ui::rgb(select_option_rgb(color, theme) & 0x00ff_ffff)),
            );
            swatches = swatches.child(activate(control, stop, move |_, app| {
                write(
                    DatabaseCellEdit::UpdateOption {
                        id: id.clone(),
                        value: value.clone(),
                        color: color.to_owned(),
                    },
                    app,
                );
            }));
        }
        let delete = {
            let write = self.write(row, &column.id);
            let sections = self.sections.clone();
            let id = option.id.clone();
            let delete_id = format!("{base}.delete");
            let stop = self.focus_stop(&delete_id);
            let focused = stop.handle.is_focused(self.window);
            let snapshot = ui::snap_id!(
                "{}.database.{delete_id}",
                self.properties.location.snapshot_prefix()
            );
            let group = ui::SharedString::from(format!("database-option-delete.{base}"));
            let delete_label =
                Key::ShellWorkbenchDelete.t(self.properties.shell.read(self.app).state.locale());
            let tab_stop = self.properties.accepts_input;
            let control = apply_menu_row_hover(
                div()
                    .id(self.properties.database_key(self.target, &delete_id))
                    .snapshot(snapshot, None)
                    .snapshot_focused(focused)
                    .track_focus(&stop.set_tab_stop(tab_stop))
                    .tab_stop(tab_stop)
                    .relative()
                    .flex()
                    .flex_shrink(0.0)
                    .items_center()
                    .gap(px(6.0))
                    .min_h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if focused {
                        palette.accent
                    } else {
                        ui::transparent_black()
                    })
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .cursor_pointer(),
                group.clone(),
                true,
                true,
                palette,
            )
            .child(stop.measure())
            .child(menu_row_icon(
                icons::DELETE.svg.as_bytes(),
                16.0,
                palette.text_muted,
                group,
                true,
                palette,
            ))
            .child(div().child(delete_label));
            activate(control, stop, move |_, app| {
                if write(DatabaseCellEdit::DeleteOption(id.clone()), app) {
                    sections.update(app, |state, cx| {
                        state.option_menu = None;
                        cx.notify();
                    });
                }
            })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(6.0))
            .bg(palette.bg_hover)
            .child(name)
            .child(swatches)
            .child(delete)
    }
}

/// A `select` option as the `0.27.5` inline tag draws it: the option color fills the chip.
fn option_chip(label: &str, rgb: u32, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(ui::rgb(rgb & 0x00ff_ffff))
        .text_size(px(12.0))
        .text_color(palette.text_primary)
        .child(div().truncate().child(label.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use blocksuite_playground_doc::schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    };
    use serde_json::json;
    use ui::{point, px};
    use ui_tokens::ThemeMode;
    use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

    use crate::{DesktopAppState, DocInspectorTab, editor_host::tests::open_test_shell};

    fn state_with_select_backlink(theme: ThemeMode) -> DesktopAppState {
        let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
        let options = json!({
            "options": [
                {"id": "opt-todo", "value": "Todo", "color": "var(--affine-tag-blue)"},
                {"id": "opt-done", "value": "In Progress Verification Label", "color": "var(--affine-tag-green)"}
            ]
        });
        let entry = state.store.docs.get_mut("doc-arch").unwrap();
        let note = entry.note_id.clone();
        let mut reference = AHashMap::default();
        reference.insert("type".to_owned(), Any::String("LinkedPage".into()));
        reference.insert("pageId".to_owned(), Any::String("doc-sync".into()));
        let format = BTreeMap::from([("reference".to_owned(), Any::Object(Box::new(reference)))]);
        entry
            .try_session_mut()
            .unwrap()
            .structural_edit(100, move |page| {
                page.add_block(
                    "db-picker-test",
                    BlockSpec::Database(DatabaseSpec {
                        title: "Roadmap".into(),
                        columns: vec![
                            DatabaseColumnSpec {
                                id: "col-title".into(),
                                column_type: "title".into(),
                                name: "Title".into(),
                                data: json!({}),
                            },
                            DatabaseColumnSpec {
                                id: "col-status".into(),
                                column_type: "select".into(),
                                name: "Status".into(),
                                data: options.clone(),
                            },
                        ],
                        views: vec![DatabaseViewSpec {
                            id: "v-table".into(),
                            name: "Table".into(),
                            mode: "table".into(),
                            raw: json!({"columns": []}),
                        }],
                        cells: BTreeMap::from([(
                            "row-sync".into(),
                            BTreeMap::from([(
                                "col-status".into(),
                                DatabaseCellSpec::Text("opt-todo".into()),
                            )]),
                        )]),
                    }),
                    Some(&note),
                    None,
                    101,
                )?;
                page.add_block(
                    "row-sync",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some("db-picker-test"),
                    None,
                    102,
                )?;
                page.inner_mut().text_apply_delta(
                    &TypeTarget::Path(TypePath::root("blocks").key("row-sync").key("prop:text")),
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(format),
                    }],
                )?;
                Ok(())
            })
            .unwrap();
        {
            let snap = entry
                .try_session()
                .unwrap()
                .read_page_snapshot_arc()
                .unwrap();
            entry.set_snapshot(snap);
        }
        entry.revision = entry.try_session_mut().unwrap().revision();
        state.store.index_doc_links("doc-arch");
        state.open_doc_in_active_pane("doc-sync");
        state.inspector_tab = Some(DocInspectorTab::Info);
        state
    }

    fn save_evidence(
        app: &ui::ApplicationHandle,
        handle: ui::WindowHandle<crate::DesktopShellView>,
        name: &str,
    ) {
        let Some(dir) = std::env::var_os("DATABASE_BACKLINK_EVIDENCE_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.render_to_image().unwrap())
                .expect("desktop view")
        });
        image.save(dir.join(name)).unwrap();
    }

    #[test]
    fn option_picker_fits_within_viewport_margin_and_shows_accent_done_and_more_controls() {
        let key = "doc-arch/db-picker-test/row-sync";
        for (theme, theme_tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            for (in_dialog, vp_w, vp_h, tag) in [
                (false, 1280_u32, 800_u32, "inspector-320"),
                (false, 280, 800, "narrow-280"),
                (false, 248, 800, "narrow-248"),
                (true, 640, 400, "pageinfo-640"),
            ] {
                let mut state = state_with_select_backlink(theme);
                if in_dialog {
                    state.inspector_tab = None;
                }
                let (_, app, handle, window) = open_test_shell(state, vp_w, vp_h);
                window.request_frame();

                let click_id = |id: &str| {
                    let bounds = app.update(|cx| {
                        handle
                            .update(cx, |_, win, _| {
                                win.frame_snapshot()
                                    .elements
                                    .get(id)
                                    .unwrap_or_else(|| panic!("{theme_tag} {tag}: missing {id}"))
                                    .bounds
                            })
                            .expect("view")
                    });
                    window.simulate_click(point(
                        px(bounds.x + bounds.width * 0.5),
                        px(bounds.y + bounds.height * 0.5),
                    ));
                    window.request_frame();
                };

                let prefix = if in_dialog {
                    click_id("desktop.topbar.more");
                    click_id("desktop.header.menu.doc_info");
                    "desktop.header.info"
                } else {
                    "desktop.inspector"
                };
                // The collapsed properties keep the database rows in the short window.
                click_id(&format!("{prefix}.properties.section"));
                click_id(&format!("{prefix}.database.{key}"));
                if in_dialog {
                    let card = app.update(|cx| {
                        handle
                            .update(cx, |_, win, _| {
                                win.frame_snapshot().elements["desktop.header.dialog"].bounds
                            })
                            .expect("view")
                    });
                    window.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                        position: point(
                            px(card.x + card.width * 0.5),
                            px(card.y + card.height * 0.5),
                        ),
                        delta: ui::ScrollDelta::Pixels(point(px(0.0), px(-240.0))),
                        modifiers: ui::Modifiers::default(),
                        touch_phase: ui::TouchPhase::Moved,
                        source: ui::ScrollSource::Pointer,
                    }));
                    window.request_frame();
                }
                click_id(&format!("{prefix}.database.{key}.cell.col-status.value"));
                window.request_frame();

                let snap = app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| win.frame_snapshot().clone())
                        .expect("view")
                });
                let get_bounds = |suffix: &str| {
                    let id = format!("{prefix}.database.{key}.cell.col-status.{suffix}");
                    snap.elements
                        .get(&id)
                        .unwrap_or_else(|| {
                            let keys: Vec<_> = snap
                                .elements
                                .keys()
                                .filter(|k| k.contains("col-status") || k.contains("picker"))
                                .collect();
                            panic!("{theme_tag} {tag}: missing {id}; matching keys={keys:?}")
                        })
                        .bounds
                };
                let picker = get_bounds("picker");
                let pick = get_bounds("option.opt-todo");
                let more = get_bounds("option.opt-todo.more");

                assert!(
                    picker.x >= 8.0 - 0.5 && picker.x + picker.width <= vp_w as f32 - 8.0 + 0.5,
                    "{theme_tag} {tag}: picker={picker:?} must keep 8px viewport margin"
                );
                if in_dialog {
                    let card = snap.elements["desktop.header.dialog"].bounds;
                    assert!(
                        picker.x + picker.width <= card.x + card.width - 8.0 + 0.5,
                        "{theme_tag} {tag}: picker={picker:?} overflowed dialog card={card:?}"
                    );
                }
                assert!(
                    more.x >= pick.x + pick.width - 0.5
                        && more.x + more.width <= picker.x + picker.width + 0.5,
                    "{theme_tag} {tag}: option controls pick={pick:?} more={more:?} clipped outside picker={picker:?}"
                );

                if tag == "inspector-320" {
                    let image = app.update(|cx| {
                        handle
                            .update(cx, |_, win, _| {
                                win.render_to_image().expect("option picker")
                            })
                            .expect("view")
                    });
                    let palette = crate::palette_for(theme);
                    let rgb = |color: ui::Hsla| {
                        let color: ui::Rgba = color.into();
                        [color.r, color.g, color.b].map(|c| c * 255.0)
                    };
                    let background = rgb(palette.bg_elevated);
                    let accent = rgb(palette.accent);
                    let delta = std::array::from_fn::<_, 3, _>(|c| accent[c] - background[c]);
                    let length2 = delta.iter().map(|v| v * v).sum::<f32>();
                    let right = (pick.x + pick.width) as u32;
                    let has_accent = (pick.y as u32..(pick.y + pick.height) as u32).any(|y| {
                        (right.saturating_sub(24)..right).any(|x| {
                            let pixel = image.get_pixel(x, y);
                            let offset = std::array::from_fn::<_, 3, _>(|c| {
                                f32::from(pixel[c]) - background[c]
                            });
                            // The thin check can cover only part of a pixel.
                            let coverage =
                                (0..3).map(|c| offset[c] * delta[c]).sum::<f32>() / length2;
                            (0.25..=1.05).contains(&coverage)
                                && (0..3).all(|c| (offset[c] - coverage * delta[c]).abs() <= 12.0)
                        })
                    });
                    assert!(
                        has_accent,
                        "{theme_tag}: selected option check uses the accent"
                    );
                }
                if matches!(tag, "inspector-320" | "pageinfo-640") {
                    save_evidence(&app, handle, &format!("after-picker-{tag}-{theme_tag}.png"));
                }
            }
        }
    }

    #[test]
    fn option_delete_menu_item_turns_danger_only_on_hover() {
        use ui::{MouseMoveEvent, PlatformInput};

        let key = "doc-arch/db-picker-test/row-sync";
        let is_red_ink = |px: &image::Rgba<u8>| {
            px[0] > px[1].saturating_add(25) && px[0] > px[2].saturating_add(25)
        };
        let hsla_rgb = |color: ui::Hsla| {
            let rgba: ui::Rgba = color.into();
            [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
            ]
        };
        let near_rgb = |px: &image::Rgba<u8>, target: [u8; 3]| {
            px[0].abs_diff(target[0]) <= 2
                && px[1].abs_diff(target[1]) <= 2
                && px[2].abs_diff(target[2]) <= 2
        };

        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = crate::palette_for(theme);
            let danger_soft_rgb = hsla_rgb(palette.danger_soft);
            let state = state_with_select_backlink(theme);
            let (_, app, handle, window) = open_test_shell(state, 1280, 800);
            window.request_frame();

            let click_id = |id: &str| {
                let bounds = app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| win.frame_snapshot().elements[id].bounds)
                        .expect("view")
                });
                window.simulate_click(point(
                    px(bounds.x + bounds.width * 0.5),
                    px(bounds.y + bounds.height * 0.5),
                ));
                window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(0.0), px(0.0)),
                    ..Default::default()
                }));
                window.request_frame();
            };

            click_id(&format!("desktop.inspector.database.{key}"));
            click_id(&format!(
                "desktop.inspector.database.{key}.cell.col-status.value"
            ));
            click_id(&format!(
                "desktop.inspector.database.{key}.cell.col-status.option.opt-todo.more"
            ));
            let delete_id =
                format!("desktop.inspector.database.{key}.cell.col-status.option.opt-todo.delete");

            let inspect = || {
                app.update(|cx| {
                    handle
                        .update(cx, |_, win, _| {
                            let bounds = win.frame_snapshot().elements[&delete_id].bounds;
                            let scene = win.rendered_scene();
                            let inside = |x: f32, y: f32| {
                                x >= bounds.x
                                    && x <= bounds.right()
                                    && y >= bounds.y
                                    && y <= bounds.bottom()
                            };
                            let icon_color = scene
                                .monochrome_sprites
                                .iter()
                                .rev()
                                .find(|sprite| {
                                    let c = sprite.bounds.center();
                                    (sprite.bounds.size.width.0 - 16.0).abs() <= 0.5
                                        && inside(c.x.0, c.y.0)
                                })
                                .expect("delete icon")
                                .color;
                            let has_soft_quad = scene.quads.iter().any(|quad| {
                                let c = quad.bounds.center();
                                inside(c.x.0, c.y.0)
                                    && quad.background == palette.danger_soft.into()
                            });
                            let image = win.render_to_image().expect("option editor frame");
                            (bounds, icon_color, has_soft_quad, image)
                        })
                        .expect("view")
                })
            };

            let (bounds, rest_icon, rest_soft_quad, rest_img) = inspect();
            assert_eq!(rest_icon, palette.text_muted, "{theme:?} rest icon");
            assert!(!rest_soft_quad, "{theme:?} rest soft quad");
            let (x0, y0, x1, y1) = (
                bounds.x.ceil() as u32 + 1,
                bounds.y.ceil() as u32 + 1,
                bounds.right().floor() as u32 - 1,
                bounds.bottom().floor() as u32 - 1,
            );
            let rest_red = (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter(|&(x, y)| is_red_ink(rest_img.get_pixel(x, y)))
                .count();
            assert_eq!(rest_red, 0, "{theme:?} resting delete must have 0 red");

            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(
                    px(bounds.x + bounds.width * 0.5),
                    px(bounds.y + bounds.height * 0.5),
                ),
                ..Default::default()
            }));
            window.request_frame();

            let (_, hover_icon, hover_soft_quad, hover_img) = inspect();
            assert_eq!(hover_icon, palette.danger, "{theme:?} hover icon");
            assert!(hover_soft_quad, "{theme:?} hover soft quad");
            let icon_split_x = (bounds.x + 26.0).round() as u32;
            let (mut icon_red, mut label_red, mut soft_bg) = (0usize, 0usize, 0usize);
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = hover_img.get_pixel(x, y);
                    if near_rgb(pixel, danger_soft_rgb) {
                        soft_bg += 1;
                    }
                    if is_red_ink(pixel) {
                        if x < icon_split_x {
                            icon_red += 1;
                        } else {
                            label_red += 1;
                        }
                    }
                }
            }
            assert!(soft_bg > 50, "{theme:?} hover danger_soft fill");
            assert!(icon_red > 5, "{theme:?} hover red icon");
            assert!(label_red > 5, "{theme:?} hover red label");
        }
    }
}
