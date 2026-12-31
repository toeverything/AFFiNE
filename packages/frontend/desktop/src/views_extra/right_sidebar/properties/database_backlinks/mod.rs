//! Database rows of other documents that link to the document, as `0.27.5`
//! `DocDatabaseBacklinkInfo` shows them in the inspector and in Page information.

mod link;
mod options;

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use affine_i18n::Key;
use blocksuite_editor::{
    block_flow::civil_from_days,
    database::{column_icon_name, parse_date_input_ms},
};
use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn},
    schema::DatabaseCellSpec,
};
use ui::{
    App, Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use ui_tokens::icons::{self, IconDef};

use super::{
    Properties, PropertiesLocation, PropertyFocusStop, PropertyTarget, button,
    custom_rows::{activate, icon},
    icon_secondary,
    menu_scroll::scroll_menu,
    property_input::{Commit, PropertyInput},
};
use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    doc_store::{DatabaseBacklink, DatabaseCellEdit},
    views_extra::journals::LocalZone,
};

const DAY_MS: i64 = 86_400_000;
/// Width, height, and padding of the name column of `0.27.5` `PropertyName`.
const NAME_WIDTH: f32 = 160.0;
const NAME_HEIGHT: f32 = 30.0;
const NAME_PADDING: f32 = 4.0;

#[derive(Default)]
struct Sections {
    /// Keys of the expanded rows. Rows start collapsed, as in `0.27.5`.
    open: BTreeSet<String>,
    /// The row key and column of the open option picker.
    picker: Option<(String, String)>,
    /// The option whose name, color and delete controls the picker shows.
    option_menu: Option<String>,
    /// Bumped after an option is created, which starts the picker search field empty again.
    query_epoch: u32,
    /// The link cell in edit mode, and whether its field has had focus since.
    editing: Option<(String, bool)>,
}

struct Panel<'a> {
    properties: &'a Properties,
    target: &'a PropertyTarget,
    sections: Entity<Sections>,
    writable: bool,
    stops: &'a mut Vec<PropertyFocusStop>,
    /// The local zone that `date` cells read and write calendar days in, as `dayjs` does.
    zone: Rc<LocalZone>,
    window: &'a mut Window,
    app: &'a mut App,
}

impl Properties {
    /// The database backlink sections, or `None` when no database row links to the document.
    /// The rows and the cells of the expanded rows come from a cache that keeps them until
    /// their sources change.
    pub(super) fn database_backlinks(
        &self,
        writable: bool,
        target: &PropertyTarget,
        stops: &mut Vec<PropertyFocusStop>,
        prepared: Option<super::PageHeaderBacklinks>,
        window: &mut Window,
        app: &mut App,
    ) -> Option<Div> {
        let (prepared, cache) = match prepared {
            Some(prepared) => (Some(prepared.rows), prepared.cache),
            None => (
                None,
                window
                    .use_keyed_state(self.database_key(target, "rows"), app, |_, _| {
                        Rc::new(RefCell::new(Default::default()))
                    })
                    .read(app)
                    .clone(),
            ),
        };
        let sections =
            window.use_keyed_state(self.database_key(target, "sections"), app, |_, _| {
                Sections::default()
            });
        let (rows, settled, mut cells) = {
            let store = &self.shell.read(app).state.store;
            let mut cache = cache.borrow_mut();
            let (rows, settled) = match prepared {
                Some(rows) => (rows, true),
                None => store.database_backlink_rows(&self.doc, &mut cache),
            };
            let open = &sections.read(app).open;
            let cells: Vec<_> = rows
                .iter()
                .filter(|row| open.contains(&row.key))
                .map(|row| store.database_backlink_cells(&mut cache, row))
                .collect();
            (rows, settled, cells.into_iter())
        };
        if !settled {
            // Another thread holds the template flags: read them again on the next frame.
            window.request_animation_frame();
        }
        if rows.is_empty() {
            return None;
        }
        let zone = window
            .use_keyed_state(self.database_key(target, "zone"), app, |_, _| {
                Rc::new(LocalZone::system())
            })
            .read(app)
            .clone();
        let mut panel = Panel {
            properties: self,
            target,
            sections,
            writable,
            stops,
            zone,
            window,
            app,
        };
        let mut root = div().flex().flex_col().w_full();
        for row in rows.iter() {
            let open = panel.sections.read(panel.app).open.contains(&row.key);
            let row_cells = if open { cells.next() } else { None };
            root = root.child(panel.section(row, row_cells.as_deref())).child(
                div()
                    .my(px(8.0))
                    .h(px(1.0))
                    .w_full()
                    .bg(self.palette.border),
            );
        }
        Some(root)
    }

    fn database_key(&self, target: &PropertyTarget, id: impl std::hash::Hash) -> ElementId {
        ElementId::NamedInteger(
            SharedString::new_static("database-backlink"),
            ui::hash(&(target, self.location.snapshot_prefix(), id)),
        )
    }
}

impl Panel<'_> {
    fn locale(&self) -> ui_i18n::Locale {
        self.properties.shell.read(self.app).state.locale()
    }

    /// One collapsible row section, with `cells` when the row is expanded.
    fn section(
        &mut self,
        row: &DatabaseBacklink,
        cells: Option<&[(DatabaseColumn, DatabaseCellValue)]>,
    ) -> Div {
        let key = &row.key;
        let open = cells.is_some();
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let parent = Some(ui::snap_id!(
            "{}",
            self.properties.location.parent_snapshot()
        ));
        let stop = self.focus_stop((key, "header"));
        let focused = stop.handle.is_focused(self.window);
        let name = if row.database_name.is_empty() {
            Key::DocHistoryUnnamed.t(self.locale()).to_owned()
        } else {
            row.database_name.clone()
        };
        let label = Key::DesktopMenuProperties.t(self.locale());
        let sections = self.sections.clone();
        let toggle_key = key.clone();
        let toggle = Rc::new(move |app: &mut App| {
            sections.update(app, |state, cx| {
                if !state.open.remove(&toggle_key) {
                    state.open.insert(toggle_key.clone());
                }
                state.picker = None;
                cx.notify();
            });
        });
        let tab_stop = self.properties.accepts_input;
        let click = toggle.clone();
        let trigger = div()
            .id(&stop.handle)
            .snapshot(ui::snap_id!("{prefix}.database.{key}"), parent)
            .snapshot_text(format!("{name} {label}"))
            .snapshot_focused(focused)
            .track_focus(&stop.set_tab_stop(tab_stop))
            .tab_stop(tab_stop)
            .relative()
            .flex()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_w_0()
            .items_center()
            .gap(px(6.0))
            .rounded(px(4.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(ui::transparent_black())
            .cursor_pointer()
            .focus_visible(move |style| style.border_color(palette.text_primary))
            .child(icon(icons::DATABASE_TABLE_VIEW, palette.text_primary))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(14.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(if open {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .child(div().min_w(px(40.0)).truncate().child(name))
                    .child(div().flex_shrink(0.0).child(label)),
            )
            .child(
                icon(
                    if open {
                        icons::TOGGLE_DOWN
                    } else {
                        icons::TOGGLE_RIGHT
                    },
                    if open {
                        palette.text_primary
                    } else {
                        icon_secondary(palette)
                    },
                )
                .size(px(20.0)),
            )
            .child(stop.measure())
            .on_click(move |_, _, app| click(app))
            .on_key_down(move |event, window, app| {
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "enter" | "space") && !key.modifiers.modified() {
                    toggle(app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            });
        let header = div()
            .flex()
            .items_center()
            .gap(px(20.0))
            .p(px(4.0))
            .min_h(px(30.0))
            .child(trigger)
            .child(self.doc_reference(row));
        let mut section = div().flex().flex_col().gap(px(8.0)).child(header);
        if let Some(cells) = cells {
            let prev_writable = self.writable;
            self.writable = prev_writable
                && is_host_doc_writable(
                    self.properties.shell.read(self.app),
                    &self.target.workspace,
                    &row.doc_id,
                );
            let mut list = div().flex().flex_col().gap(px(4.0)).px(px(2.0));
            for (column, value) in cells {
                list = list.child(self.cell(row, column, value));
            }
            self.writable = prev_writable;
            section = section.child(list);
        }
        section
    }

    /// The parent document link at the end of the header, which opens the database block, as
    /// `0.27.5` `AffinePageReference` does. It is a tab stop of its own, and `Enter` or `Space`
    /// opens it like a click.
    fn doc_reference(&mut self, row: &DatabaseBacklink) -> Stateful<Div> {
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let key = &row.key;
        let stop = self.focus_stop((key, "ref"));
        let focused = stop.handle.is_focused(self.window);
        let title = if row.doc_title.is_empty() {
            Key::DocPageHeaderUntitled.t(self.locale()).to_owned()
        } else {
            row.doc_title.clone()
        };
        let shell = self.properties.shell.clone();
        let workspace = self.properties.workspace.clone();
        let in_dialog = matches!(
            self.properties.location,
            PropertiesLocation::PageInformation(_)
        );
        let (doc, database) = (row.doc_id.clone(), row.database_id.clone());
        let open = Rc::new(
            move |modifiers: ui::Modifiers, window: &mut Window, app: &mut App| {
                shell.update(app, |shell, cx| {
                    if shell.state.store.active_workspace().id != workspace {
                        return;
                    }
                    shell.navigate_from_doc_info(
                        in_dialog,
                        modifiers.shift,
                        window,
                        cx,
                        |shell, cx| {
                            shell.open_doc_block(&doc, &database, modifiers, cx);
                        },
                    );
                });
            },
        );
        let tab_stop = self.properties.accepts_input;
        let click = open.clone();
        let mut reference = div()
            .id(&stop.handle)
            .snapshot(
                ui::snap_id!("{prefix}.database.{key}.ref"),
                Some(ui::snap_id!(
                    "{}",
                    self.properties.location.parent_snapshot()
                )),
            )
            .snapshot_text(title.clone())
            .snapshot_focused(focused)
            .track_focus(&stop.set_tab_stop(tab_stop))
            .tab_stop(tab_stop)
            .relative()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .flex_shrink(4.0)
            .rounded(px(4.0))
            .border(px(PropertyFocusStop::BORDER_WIDTH))
            .border_color(ui::transparent_black())
            .focus_visible(move |style| style.border_color(palette.text_primary))
            .text_size(px(14.0))
            .text_color(palette.text_muted)
            .cursor_pointer()
            .child(icon(icons::PAGE, palette.text_muted))
            .child(div().min_w_0().truncate().child(title))
            .child(stop.measure())
            .on_click(move |event, window, app| click(event.modifiers(), window, app))
            .on_key_down(move |event, window, app| {
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "enter" | "space") {
                    open(key.modifiers, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
            });
        // `0.27.5` `docRefLink` keeps the link within half of the header. It gives up its width
        // before the database name does.
        reference.style().max_size.width = Some(ui::relative(0.5).into());
        reference
    }

    fn cell(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        value: &DatabaseCellValue,
    ) -> Div {
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let key = format!("{}.cell.{}", row.key, column.id);
        let glyph = icons::icon_by_name(column_icon_name(&column.column_type))
            .copied()
            .unwrap_or(icons::SQUARE);
        // `0.27.5` `PropertyName`: a fixed 160 px column with its icon and name.
        let name = div()
            .snapshot(
                ui::snap_id!("{prefix}.database.{key}.name"),
                Some(ui::snap_id!(
                    "{}",
                    self.properties.location.parent_snapshot()
                )),
            )
            .flex()
            .items_center()
            .gap(px(6.0))
            .w(px(NAME_WIDTH))
            .min_h(px(NAME_HEIGHT))
            .p(px(NAME_PADDING))
            .flex_shrink(0.0)
            .overflow_hidden()
            .text_color(palette.text_muted)
            .child(icon(glyph, icon_secondary(palette)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(column.name.clone()),
            );
        div()
            .snapshot(
                ui::snap_id!("{prefix}.database.{key}"),
                Some(ui::snap_id!(
                    "{}",
                    self.properties.location.parent_snapshot()
                )),
            )
            .flex()
            .items_start()
            .min_h(px(NAME_HEIGHT))
            .w_full()
            .text_size(px(13.0))
            .child(name)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(palette.text_primary)
                    .child(self.value(row, column, value, &key)),
            )
    }

    fn value(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        value: &DatabaseCellValue,
        key: &str,
    ) -> ui::AnyElement {
        let palette = self.properties.palette;
        match column.column_type.as_str() {
            "checkbox" => {
                let checked = value.as_bool().unwrap_or(false);
                let checkbox = if checked {
                    icon(icons::CHECKBOX_CHECKED_SOLID, palette.accent)
                } else {
                    icon(icons::CHECKBOX_UNCHECKED, palette.text_muted)
                };
                if !self.writable {
                    return div()
                        .flex()
                        .items_center()
                        .min_h(px(30.0))
                        .child(checkbox)
                        .into_any_element();
                }
                let save = self.commit(row, &column.id, |value| {
                    Some(DatabaseCellEdit::Value(DatabaseCellSpec::Bool(
                        value == "true",
                    )))
                });
                let (control, stop) = self.control(&format!("{key}.value"), None);
                activate(control.child(checkbox), stop, move |_, app| {
                    save((!checked).to_string(), app);
                })
                .into_any_element()
            }
            "progress" => self.progress(row, column, value, key),
            "select" | "multi-select" => self.options(row, column, value, key),
            "link" => self.link(row, column, value, key),
            "date" => {
                let zone = self.zone.clone();
                let text = value
                    .as_i64()
                    .map(|ms| format_date(ms, &zone))
                    .unwrap_or_default();
                if !self.writable {
                    return plain_value(text, Key::DocPageHeaderEmpty.t(self.locale()), palette);
                }
                let save = self.commit(row, &column.id, move |text| parse_date(&text, &zone));
                self.input(&format!("{key}.value"), &text, "YYYY-MM-DD", save, false)
                    .into_any_element()
            }
            kind => {
                let (text, hint, multiline, edit): (
                    _,
                    _,
                    _,
                    fn(String) -> Option<DatabaseCellEdit>,
                ) = match kind {
                    "number" => (
                        value.as_f64().map(format_number).unwrap_or_default(),
                        Key::DocPageHeaderEmpty.t(self.locale()),
                        false,
                        parse_number,
                    ),
                    _ => (
                        value.as_str().unwrap_or_default().to_owned(),
                        Key::DocPageHeaderEmpty.t(self.locale()),
                        true,
                        |text| Some(DatabaseCellEdit::RichText(text)),
                    ),
                };
                if !self.writable {
                    return plain_value(text, Key::DocPageHeaderEmpty.t(self.locale()), palette);
                }
                let save = self.commit(row, &column.id, edit);
                self.input(&format!("{key}.value"), &text, hint, save, multiline)
                    .into_any_element()
            }
        }
    }

    fn progress(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        value: &DatabaseCellValue,
        key: &str,
    ) -> ui::AnyElement {
        let palette = self.properties.palette;
        let percent = value.as_i64().unwrap_or(0).clamp(0, 100);
        let bounds = Rc::new(std::cell::Cell::new(None));
        let measure = {
            let bounds = bounds.clone();
            canvas(move |frame, _, _| bounds.set(Some(frame)), |_, (), _, _| {})
                .absolute()
                .inset_0()
        };
        let track = div()
            .relative()
            .flex_1()
            .h(px(10.0))
            .rounded(px(5.0))
            .bg(palette.bg_pill)
            .child(
                div()
                    .h_full()
                    .w(ui::relative(percent as f32 / 100.0))
                    .rounded(px(5.0))
                    .bg(palette.accent),
            )
            .child(measure);
        let mut bar = div()
            .id(self
                .properties
                .database_key(self.target, &format!("{key}.progress")))
            .snapshot(
                ui::snap_id!(
                    "{}.database.{key}.progress",
                    self.properties.location.snapshot_prefix()
                ),
                Some(ui::snap_id!(
                    "{}",
                    self.properties.location.parent_snapshot()
                )),
            )
            .snapshot_text(format!("{percent}%"))
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(30.0))
            .px(px(6.0))
            .child(track)
            .child(
                div()
                    .w(px(36.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary)
                    .child(format!("{percent}%")),
            );
        if self.writable {
            let save = self.commit(row, &column.id, |text| {
                text.parse::<i64>()
                    .ok()
                    .map(|value| DatabaseCellEdit::Value(DatabaseCellSpec::Integer(value)))
            });
            bar = bar.cursor_pointer().on_click(move |event, _, app| {
                let Some(frame) = bounds.get() else {
                    return;
                };
                let width = f32::from(frame.size.width);
                if width <= 0.0 {
                    return;
                }
                let x = f32::from(event.position().x - frame.origin.x);
                let next = ((x / width) * 100.0).round().clamp(0.0, 100.0) as i64;
                if next != percent {
                    save(next.to_string(), app);
                }
            });
        }
        bar.into_any_element()
    }

    /// A writer that applies one edit to the row's cell in its document.
    fn write(
        &self,
        row: &DatabaseBacklink,
        column: &str,
    ) -> impl Fn(DatabaseCellEdit, &mut App) -> bool + use<> {
        let shell = self.properties.shell.clone();
        let target = self.target.clone();
        let (row, column) = (row.clone(), column.to_owned());
        move |edit, app| {
            shell.update(app, |shell, cx| {
                if target.is_readonly(shell)
                    || !is_host_doc_writable(shell, &target.workspace, &row.doc_id)
                {
                    return false;
                }
                shell.sync_editors(cx);
                let now = shell.state.logical_clock_ms;
                if !shell
                    .state
                    .store
                    .edit_database_backlink_cell(&row, &column, edit, now)
                {
                    return false;
                }
                shell.sync_editors(cx);
                shell.flush_persistence();
                cx.notify();
                true
            })
        }
    }

    fn commit(
        &self,
        row: &DatabaseBacklink,
        column: &str,
        parse: impl Fn(String) -> Option<DatabaseCellEdit> + 'static,
    ) -> Commit {
        let write = self.write(row, column);
        Rc::new(move |text: String, app: &mut App| parse(text).is_some_and(|edit| write(edit, app)))
    }

    fn input(
        &mut self,
        id: &str,
        text: &str,
        hint: &'static str,
        commit: Commit,
        multiline: bool,
    ) -> Entity<PropertyInput> {
        let snapshot = ui::snap_id!(
            "{}.database.{id}",
            self.properties.location.snapshot_prefix()
        );
        let palette = self.properties.palette;
        let field = self.window.use_keyed_state(
            self.properties.database_key(self.target, id),
            self.app,
            |_, cx| {
                PropertyInput::new(
                    text.to_owned(),
                    hint,
                    snapshot,
                    palette,
                    Some(commit),
                    multiline,
                    cx,
                )
            },
        );
        field.update(self.app, |field, _| field.sync_source(text, self.window));
        self.stops.push(field.read(self.app).focus_stop());
        field
    }

    fn focus_stop(&mut self, id: impl std::hash::Hash) -> PropertyFocusStop {
        let stop = self
            .window
            .use_keyed_state(
                self.properties.database_key(self.target, id),
                self.app,
                |_, cx| PropertyFocusStop::new(cx),
            )
            .read(self.app)
            .clone();
        self.stops.push(stop.clone());
        stop
    }

    fn control(&mut self, id: &str, glyph: Option<IconDef>) -> (Stateful<Div>, PropertyFocusStop) {
        let stop = self.focus_stop(id);
        let focused = stop.handle.is_focused(self.window);
        let tab_stop = self.properties.accepts_input;
        let palette = self.properties.palette;
        let snapshot = ui::snap_id!(
            "{}.database.{id}",
            self.properties.location.snapshot_prefix()
        );
        let mut control = button(
            self.properties.database_key(self.target, id),
            "",
            palette,
            true,
        )
        .snapshot(snapshot, None)
        .snapshot_focused(focused)
        .track_focus(&stop.set_tab_stop(tab_stop))
        .tab_stop(tab_stop)
        .relative()
        .border_1()
        .border_color(if focused {
            palette.accent
        } else {
            ui::transparent_black()
        })
        .gap(px(6.0))
        .child(stop.measure())
        .children(glyph.map(|glyph| icon(glyph, palette.text_muted)));
        control.style().justify_content = Some(ui::JustifyContent::FlexStart);
        (control, stop)
    }
}

fn is_host_doc_writable(shell: &DesktopShellView, workspace: &str, host_doc_id: &str) -> bool {
    if shell.state.store.active_workspace().id != workspace || !shell.can_edit_doc(host_doc_id) {
        return false;
    }
    !shell
        .locked_panes
        .iter()
        .any(|(ws, pane_id, tab_id, doc_id)| {
            ws == workspace
                && doc_id == host_doc_id
                && shell
                    .state
                    .split
                    .panes
                    .iter()
                    .any(|p| p.id == *pane_id && p.tabs.iter().any(|t| t.id == *tab_id))
        })
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

/// `Number(text)` of `0.27.5` `NumberCell`: blank text is zero, other text that is no
/// number writes nothing.
fn parse_number(text: String) -> Option<DatabaseCellEdit> {
    let trimmed = text.trim();
    let value = if trimmed.is_empty() {
        0.0
    } else {
        trimmed
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())?
    };
    Some(DatabaseCellEdit::Value(DatabaseCellSpec::Number(value)))
}

/// The local calendar day of a `date` cell value, as `dayjs(value).format('YYYY-MM-DD')`.
fn format_date(ms: i64, zone: &LocalZone) -> String {
    let local = ms + i64::from(zone.offset_minutes(ms)) * 60_000;
    let (year, month, day) = civil_from_days(local.div_euclid(DAY_MS));
    format!("{year:04}-{month:02}-{day:02}")
}

/// A `YYYY-MM-DD` day as the Unix milliseconds of its local midnight, or a cleared cell for
/// blank text. Dates that do not exist, such as `2026-02-31`, write nothing.
fn parse_date(text: &str, zone: &LocalZone) -> Option<DatabaseCellEdit> {
    if text.trim().is_empty() {
        return Some(DatabaseCellEdit::Value(DatabaseCellSpec::Null));
    }
    parse_date_input_ms(text, &|ms| zone.offset_minutes(ms))
        .map(|ms| DatabaseCellEdit::Value(DatabaseCellSpec::Integer(ms)))
}

/// A read-only cell value, or the muted `empty` text.
fn plain_value(text: String, empty_text: &'static str, palette: DesktopPalette) -> ui::AnyElement {
    let empty = text.is_empty();
    div()
        .min_h(px(30.0))
        .py(px(4.0))
        .line_height(px(22.0))
        .text_color(if empty {
            palette.text_muted
        } else {
            palette.text_primary
        })
        .child(if empty { empty_text.to_owned() } else { text })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_text_parsers_follow_number_cells_and_local_date_cells() {
        let number = |value: f64| Some(DatabaseCellEdit::Value(DatabaseCellSpec::Number(value)));
        for (text, expected) in [
            ("", number(0.0)),
            (" 12.5 ", number(12.5)),
            ("-3", number(-3.0)),
            ("abc", None),
            ("inf", None),
        ] {
            assert_eq!(parse_number(text.into()), expected, "{text:?}");
        }
        for (value, text) in [(3.0, "3"), (0.25, "0.25"), (-12.0, "-12")] {
            assert_eq!(format_number(value), text);
        }
        // 2026-12-04 00:00 UTC.
        const UTC_MIDNIGHT: i64 = 1_796_342_400_000;
        let ms = |value: i64| Some(DatabaseCellEdit::Value(DatabaseCellSpec::Integer(value)));
        for (tz, local_midnight, utc_midnight_day) in [
            ("UTC", UTC_MIDNIGHT, "2026-12-04"),
            ("JST-9", UTC_MIDNIGHT - 9 * 3_600_000, "2026-12-04"),
            (
                "PST8PDT,M3.2.0,M11.1.0",
                UTC_MIDNIGHT + 8 * 3_600_000,
                "2026-12-03",
            ),
        ] {
            let zone = LocalZone::from_tz(Some(tz));
            assert_eq!(parse_date("2026-12-04", &zone), ms(local_midnight), "{tz}");
            assert_eq!(format_date(local_midnight, &zone), "2026-12-04", "{tz}");
            assert_eq!(
                format_date(local_midnight + DAY_MS - 1, &zone),
                "2026-12-04",
                "{tz}"
            );
            assert_eq!(format_date(UTC_MIDNIGHT, &zone), utc_midnight_day, "{tz}");
            for text in ["2026-02-31", "2026-13-01", "tomorrow"] {
                assert_eq!(parse_date(text, &zone), None, "{tz}: {text}");
            }
            assert_eq!(
                parse_date(" ", &zone),
                Some(DatabaseCellEdit::Value(DatabaseCellSpec::Null))
            );
        }
    }
}
