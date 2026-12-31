mod cache;
mod custom_rows;
mod database_backlinks;
mod focus;
mod input_line;
mod links;
mod menu_scroll;
mod page_header_date;
mod page_header_edit;
mod property_input;
mod row_layout;
mod row_order;
mod tag_input;
mod tag_list;
mod tag_picker;
mod visibility_menu;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_i18n::Key;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, Window, canvas, div, point, prelude::FluentBuilder as _, px,
};

use super::{button, created_at, resolve_tag_color, update_tag};
use crate::{
    DesktopPalette,
    doc_store::{DatabaseBacklink, DatabaseBacklinks},
    settings_modal::page_width_picker,
    split_view::PaneId,
    views_extra::normalize_timestamp,
    workbench::{
        DesktopShellView,
        page_header::{PropertyReorderList, doc_date_label},
    },
};
use focus::{PropertyFocusStop, mount_properties_focus};
use links::{CollapsibleSection, Section, backlinks_height};
pub(crate) use menu_scroll::PageHeaderMenuScroll;
pub(crate) use page_header_date::render_page_header_journal_calendar;
pub(crate) use page_header_edit::render_page_header_property_editor;
pub(crate) use property_input::PropertyValueField;
use row_layout::{CELL_PADDING, ROW_HEIGHT, icon_secondary, property, property_row, radio_value};
use tag_picker::{TagEdit, Tags, apply_tag_edit};

#[derive(Clone)]
pub(super) enum PropertiesLocation {
    Inspector,
    PageInformation(FocusHandle),
    /// The properties table below the page title, which shows only the database backlinks.
    PageHeader,
}

impl PropertiesLocation {
    fn is_inspector(&self) -> bool {
        matches!(self, Self::Inspector)
    }

    pub(super) fn parent_snapshot(&self) -> &'static str {
        match self {
            Self::Inspector => "desktop.inspector",
            Self::PageInformation(_) => "desktop.header.dialog",
            Self::PageHeader => "desktop.workbench",
        }
    }

    fn snapshot_prefix(&self) -> &'static str {
        match self {
            Self::Inspector => "desktop.inspector",
            Self::PageInformation(_) => "desktop.header.info",
            Self::PageHeader => "desktop.page_header",
        }
    }

    fn restore_focus(&self, window: &mut Window, app: &mut App) {
        if let Self::PageInformation(focus) = self {
            focus.focus(window, app);
        }
    }
}

pub(crate) fn render_doc_info_body(
    shell: Entity<DesktopShellView>,
    doc: String,
    workspace: String,
    focus: FocusHandle,
    accepts_input: bool,
    palette: DesktopPalette,
) -> impl IntoElement {
    ui::ViewElement::new(Properties::new(
        shell,
        doc,
        workspace,
        "desktop.header.info.details".into(),
        PropertiesLocation::PageInformation(focus),
        accepts_input,
        palette,
    ))
}

/// The linked rows prepared with the page slot, and their cache for expanded cells.
#[derive(Clone)]
pub(crate) struct PageHeaderBacklinks {
    pub(crate) rows: Rc<[DatabaseBacklink]>,
    pub(crate) cache: Rc<RefCell<DatabaseBacklinks>>,
}

/// `DocDatabaseBacklinkInfo` at the end of the page header table: the database rows of other
/// documents that link to `doc`, with the cells and controls of the properties sidebar. `pane` is
/// the pane and the tab that show the table.
pub(crate) fn render_page_header_database_backlinks(
    shell: Entity<DesktopShellView>,
    doc: String,
    workspace: String,
    pane: (PaneId, u64),
    palette: DesktopPalette,
    backlinks: PageHeaderBacklinks,
) -> impl IntoElement {
    let target = PropertyTarget {
        workspace: workspace.clone(),
        pane: Some(pane),
        doc: doc.clone(),
    };
    ui::ViewElement::new(PageHeaderDatabaseBacklinks {
        properties: Properties::new(
            shell,
            doc,
            workspace,
            "desktop.page_header.database".into(),
            PropertiesLocation::PageHeader,
            true,
            palette,
        ),
        target,
        backlinks,
    })
}

/// A date value in the page header opens the calendar of the properties sidebar.
pub(crate) fn render_page_header_date_value(
    shell: Entity<DesktopShellView>,
    doc: String,
    workspace: String,
    pane: (PaneId, u64),
    palette: DesktopPalette,
    (id, value): (String, String),
    commit: property_input::Commit,
) -> impl IntoElement {
    let target = PropertyTarget {
        workspace: workspace.clone(),
        pane: Some(pane),
        doc: doc.clone(),
    };
    ui::ViewElement::new(page_header_date::DateValue {
        properties: Properties::new(
            shell,
            doc,
            workspace,
            "desktop.page_header.date".into(),
            PropertiesLocation::PageHeader,
            true,
            palette,
        ),
        target,
        id,
        value,
        commit,
    })
}

struct PageHeaderDatabaseBacklinks {
    properties: Properties,
    target: PropertyTarget,
    backlinks: PageHeaderBacklinks,
}

impl RenderOnce for PageHeaderDatabaseBacklinks {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let writable = !self.target.is_readonly(self.properties.shell.read(app));
        let mut stops = Vec::new();
        let rows = self.properties.database_backlinks(
            writable,
            &self.target,
            &mut stops,
            Some(self.backlinks),
            window,
            app,
        );
        div().w_full().children(rows.map(|rows| {
            if writable {
                guard_readonly(rows, self.target.clone(), &self.properties.shell)
            } else {
                rows
            }
        }))
    }
}

pub(super) struct Properties {
    shell: Entity<DesktopShellView>,
    doc: String,
    workspace: String,
    scroll_key: ElementId,
    location: PropertiesLocation,
    accepts_input: bool,
    palette: DesktopPalette,
}

impl Properties {
    pub(super) fn new(
        shell: Entity<DesktopShellView>,
        doc: String,
        workspace: String,
        scroll_key: ElementId,
        location: PropertiesLocation,
        accepts_input: bool,
        palette: DesktopPalette,
    ) -> Self {
        Self {
            shell,
            doc,
            workspace,
            scroll_key,
            location,
            accepts_input,
            palette,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct PropertyTarget {
    workspace: String,
    pane: Option<(PaneId, u64)>,
    doc: String,
}

impl PropertyTarget {
    fn capture(
        shell: &DesktopShellView,
        workspace: &str,
        doc: &str,
        location: &PropertiesLocation,
    ) -> Self {
        let is_peek = matches!(
            location,
            PropertiesLocation::PageInformation(focus) if focus == &shell.peek_focus.info_focus
        );
        let pane = (shell.state.store.active_workspace().id == workspace && !is_peek)
            .then(|| shell.state.split.active())
            .filter(|pane| pane.active_route().doc_id() == Some(doc))
            .map(|pane| (pane.id, pane.active_tab().id));
        Self {
            workspace: workspace.to_owned(),
            pane,
            doc: doc.to_owned(),
        }
    }

    pub(super) fn is_readonly(&self, shell: &DesktopShellView) -> bool {
        shell.state.store.active_workspace().id != self.workspace
            || self.pane.map_or_else(
                || !shell.can_edit_doc(&self.doc),
                |(pane, tab)| {
                    !shell.state.split.panes.iter().any(|p| {
                        p.id == pane
                            && p.active_tab().id == tab
                            && p.active_route().doc_id() == Some(self.doc.as_str())
                    }) || shell.is_pane_readonly(pane, tab, &self.doc)
                },
            )
    }
}

fn guard_readonly(el: Div, target: PropertyTarget, shell: &Entity<DesktopShellView>) -> Div {
    let g = Rc::new((target, shell.clone()));
    let (g1, g2) = (g.clone(), g.clone());
    el.capture_any_mouse_down(move |_, _, app| {
        if g1.0.is_readonly(g1.1.read(app)) {
            app.stop_propagation();
        }
    })
    .capture_any_mouse_up(move |_, _, app| {
        if g2.0.is_readonly(g2.1.read(app)) {
            app.stop_propagation();
        }
    })
    .capture_key_down(move |_, w, app| {
        if g.0.is_readonly(g.1.read(app)) {
            w.prevent_default();
            app.stop_propagation();
        }
    })
}

fn keyed_id(prefix: &'static str, key: impl std::hash::Hash) -> ElementId {
    ElementId::NamedInteger(SharedString::new_static(prefix), ui::hash(&key))
}

pub(super) struct PropertiesScrollState {
    pub(super) offset: f32,
    focused_stop: Cell<Option<FocusHandle>>,
    cache: Rc<RefCell<cache::PanelCache>>,
    content_y: Rc<Cell<f32>>,
    add_tag: PropertyFocusStop,
    reorder: PropertyReorderList,
    properties: CollapsibleSection,
    outgoing: CollapsibleSection,
    backlinks: CollapsibleSection,
    pub(super) viewport_height: Rc<Cell<Option<f32>>>,
    pub(super) max_offset: Rc<Cell<Option<f32>>>,
    pub(super) tag_list_top: Rc<Cell<Option<f32>>>,
    pub(super) backlinks_top: Rc<Cell<Option<f32>>>,
    pub(super) non_backlinks_height: Rc<Cell<Option<f32>>>,
}

impl PropertiesScrollState {
    fn new(app: &App) -> Self {
        Self {
            offset: 0.0,
            focused_stop: Cell::default(),
            cache: Rc::default(),
            content_y: Rc::default(),
            add_tag: PropertyFocusStop::new(app),
            reorder: PropertyReorderList::new(app),
            properties: CollapsibleSection::new(app),
            outgoing: CollapsibleSection::new(app),
            backlinks: CollapsibleSection::new(app),
            viewport_height: Rc::default(),
            max_offset: Rc::default(),
            tag_list_top: Rc::default(),
            backlinks_top: Rc::default(),
            non_backlinks_height: Rc::default(),
        }
    }

    pub(super) fn reveal_tag_row(&mut self, row_top_in_list: f32, row_height: f32) -> bool {
        self.tag_list_top.get().is_some_and(|top| {
            let target = self.offset_to_reveal(self.offset, top + row_top_in_list, row_height);
            let moved = (self.offset - target).abs() > 0.01;
            if moved {
                self.offset = target;
            }
            moved
        })
    }

    fn offset_to_reveal(&self, offset: f32, top: f32, height: f32) -> f32 {
        let Some(viewport) = self.viewport_height.get().filter(|height| *height > 0.0) else {
            return offset;
        };
        let target = offset.max(top + height - viewport).min(top).max(0.0);
        self.max_offset
            .get()
            .map_or(target, |limit| target.min(limit))
    }
}

impl RenderOnce for Properties {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let parent_snapshot = Some(self.location.parent_snapshot());
        let prefix = self.location.snapshot_prefix();
        let target = PropertyTarget::capture(
            self.shell.read(app),
            &self.workspace,
            &self.doc,
            &self.location,
        );
        let state_key = (&self.workspace, target.pane, &self.doc, parent_snapshot);
        let picker =
            window.use_keyed_state(keyed_id("properties-tags", state_key), app, |_, _| Tags {
                target: Some(target.clone()),
                ..Tags::default()
            });
        let scroll =
            window.use_keyed_state(keyed_id("properties-scroll", state_key), app, |_, cx| {
                PropertiesScrollState::new(cx)
            });
        let palette = self.palette;
        let cache = Rc::clone(&scroll.read(app).cache);
        let (custom_rows, backlinks, settled) = self.shell.update(app, |shell, _| {
            cache
                .borrow_mut()
                .resolve(&mut shell.state.store, &self.doc)
        });
        if !settled {
            window.request_animation_frame();
        }
        let state_ref = self.shell.read(app);
        if state_ref.state.store.get_doc(&self.doc).is_none() {
            return div().flex_1().min_h_0().w_full().into_any_element();
        }
        let writable = !target.is_readonly(state_ref);
        let created = created_at(&state_ref.state.store, &self.doc);
        let locale = state_ref.state.locale();
        let builtins = row_order::metadata_rows(
            &custom_rows,
            &state_ref.state.store,
            &self.doc,
            created.is_some(),
            locale,
        );
        let tag_stop = writable.then(|| {
            picker
                .read(app)
                .input
                .as_ref()
                .map_or(&scroll.read(app).add_tag, |i| &i.read(app).focus)
                .clone()
        });
        let (ordered, custom, mut stops) = self.custom_rows(
            &custom_rows,
            writable,
            &target,
            &builtins,
            tag_stop,
            window,
            app,
        );
        let collapsed = scroll.read(app).properties.collapsed;
        if collapsed {
            stops.clear();
        }
        stops.insert(0, scroll.read(app).properties.focus.clone());
        let database_backlinks =
            self.database_backlinks(writable, &target, &mut stops, None, window, app);
        let state_ref = self.shell.read(app);
        let store = &state_ref.state.store;
        let Some(entry) = store.get_doc(&self.doc) else {
            return div().into_any_element();
        };
        let meta = &entry.meta;
        let tags = self.tag_list(&picker, &scroll, writable, window, app);
        let date = |id: &str, ms| {
            let label = doc_date_label(state_ref, ms);
            div()
                .snapshot(
                    ui::snap_id!("{prefix}.value.{id}"),
                    parent_snapshot.map(|p| ui::snap_id!("{p}")),
                )
                .snapshot_text(label.clone())
                .child(label)
        };
        let scroll_read = scroll.read(app);
        let outgoing: Vec<_> = meta
            .outgoing_refs
            .iter()
            .filter_map(|id| store.get_doc(id).map(|entry| &entry.meta))
            .filter(|doc| !doc.trashed)
            .collect();
        let backlinks_height = if scroll_read.backlinks.collapsed {
            0.0
        } else {
            backlinks_height(backlinks.len())
        };
        let raw_offset = scroll_read.offset;
        let tag_visible = ordered
            .iter()
            .any(|r| matches!(r, row_order::RenderedRow::Metadata(b, _) if b.kind == "tags"));
        let state = picker.read(app);
        let input = state.input.as_ref().filter(|_| writable && tag_visible);
        if !backlinks.is_empty() {
            stops.push(scroll_read.backlinks.focus.clone());
        }
        if !outgoing.is_empty() {
            stops.push(scroll_read.outgoing.focus.clone());
        }
        let offset = scroll_read
            .viewport_height
            .get()
            .zip(scroll_read.non_backlinks_height.get())
            .map_or(raw_offset, |(vp, non_bl)| {
                raw_offset.min((non_bl + backlinks_height - vp).max(0.0))
            });
        let offset = if self.accepts_input {
            let focused = stops.iter().find(|stop| stop.handle.is_focused(window));
            let prev = scroll_read
                .focused_stop
                .replace(focused.map(|s| s.handle.clone()));
            focused
                .filter(|stop| Some(&stop.handle) != prev.as_ref())
                .and_then(|stop| stop.bounds.get())
                .map_or(offset, |b| {
                    let top = f32::from(b.origin.y) - scroll_read.content_y.get();
                    scroll_read.offset_to_reveal(offset, top, b.size.height.into())
                })
        } else {
            offset
        };
        // Before the first measure, the content can scroll by its whole unknown height.
        let max_offset = scroll_read.max_offset.get().unwrap_or(f32::MAX);
        let mut properties =
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .child(self.section_header(
                    Section::Properties,
                    Key::DocPageHeaderWorkspaceProperties.t(locale),
                    &scroll,
                    window,
                    app,
                ));
        let mut tags = Some(tags);
        if input.is_none() {
            scroll_read.tag_list_top.set(None);
        }
        let reorder = scroll_read.reorder.clone();
        let direction = window.layout_direction();
        let wrap_reorder = |row_el: ui::AnyElement, row_id: &str, row_label: &str| {
            if !writable {
                return row_el;
            }
            let row_key =
                self.custom_key(&target, custom_rows::ControlKey::Field(row_id, "reorder"));
            reorder
                .row(
                    div().id(row_key).w_full().child(row_el),
                    row_id,
                    SharedString::from(row_label.to_owned()),
                    palette.accent,
                    direction,
                    ui::snap_id!("{prefix}.drop_indicator"),
                )
                .into_any_element()
        };
        let mut rows_list = div().flex().flex_col().gap(px(10.0)).w_full();
        for row in ordered {
            let (builtin, editable_name) = match row {
                row_order::RenderedRow::Custom(id, label, row) => {
                    rows_list = rows_list.child(wrap_reorder(row, id, label));
                    continue;
                }
                row_order::RenderedRow::Metadata(builtin, editable_name) => {
                    (builtin, editable_name)
                }
            };
            let id = builtin.id;
            let value = match builtin.kind {
                "createdAt" => date(id, created),
                "updatedAt" => date(id, meta.updated_date_ms.and_then(normalize_timestamp)),
                "tags" => tags.take().unwrap_or_else(div),
                "createdBy" => {
                    let label = store.doc_author_label(&self.doc, locale);
                    let mut value = div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .snapshot(
                            ui::snap_id!("{prefix}.value.{id}"),
                            parent_snapshot.map(|p| ui::snap_id!("{p}")),
                        )
                        .snapshot_text(
                            label
                                .unwrap_or(Key::DocPageHeaderNoRecord.t(locale))
                                .to_owned(),
                        );
                    if let Some(label) = label {
                        value = value
                            .child(custom_rows::icon(
                                ui_tokens::icons::MEMBER,
                                icon_secondary(palette),
                            ))
                            .child(label.to_owned());
                    } else {
                        value = value
                            .text_color(palette.text_muted)
                            .child(Key::DocPageHeaderNoRecord.t(locale));
                    }
                    value
                }
                "pageWidth" => {
                    let ids = if self.location.is_inspector() {
                        [
                            "desktop.inspector.page_width.standard",
                            "desktop.inspector.page_width.full",
                        ]
                    } else {
                        [
                            "desktop.header.info.page_width.standard",
                            "desktop.header.info.page_width.full",
                        ]
                    };
                    radio_value(page_width_picker(
                        &self.shell,
                        &self.doc,
                        &self.workspace,
                        (ids, parent_snapshot.map(|p| ui::snap_id!("{p}"))),
                        state_ref.state.effective_page_full_width(&self.doc),
                        writable,
                        locale,
                    ))
                }
                _ => continue,
            };
            let prop = if let Some(name) = editable_name {
                property_row(
                    *name,
                    value.p(px(CELL_PADDING)).text_color(palette.text_primary),
                )
            } else {
                property(
                    custom_rows::property_type_icon(builtin.kind),
                    builtin.label,
                    value,
                    palette,
                )
            }
            .snapshot(
                ui::snap_id!("{prefix}.builtin.{id}"),
                parent_snapshot.map(|p| ui::snap_id!("{p}")),
            )
            .into_any_element();
            rows_list = rows_list.child(wrap_reorder(prop, id, builtin.label));
            if builtin.kind == "tags" {
                if let Some(input) = input {
                    rows_list =
                        rows_list.child(self.tag_picker(input, &meta.tags, offset, &scroll, app));
                }
                if state.error {
                    rows_list = rows_list.child(
                        div()
                            .text_color(palette.danger)
                            .child(Key::ShellSurfaceTagError.t(locale)),
                    );
                }
            }
        }
        let rows_list = if writable {
            let shell = self.shell.clone();
            let target = target.clone();
            reorder.container(rows_list, move |source, target_id, after, app| {
                shell.update(app, |shell, cx| {
                    if !target.is_readonly(shell)
                        && shell.state.store.reorder_workspace_property(
                            &target.doc,
                            source,
                            target_id,
                            after,
                        )
                    {
                        shell.flush_persistence();
                        cx.notify();
                    }
                });
            })
        } else {
            rows_list
        };
        let backlinks_vp = scroll_read
            .viewport_height
            .get()
            .unwrap_or_else(|| f32::from(window.viewport_size().height).max(800.0));
        properties = properties
            .when(!collapsed, |el| el.child(rows_list).child(custom))
            .when(writable, |el| {
                guard_readonly(el, target.clone(), &self.shell)
            })
            .when(!self.accepts_input, |el| {
                el.capture_any_mouse_down(|_, _, app| app.stop_propagation())
                    .capture_any_mouse_up(|_, _, app| app.stop_propagation())
                    .capture_key_down(|_, w, app| {
                        w.prevent_default();
                        app.stop_propagation();
                    })
            })
            .when(self.location.is_inspector(), |el| el.p(px(16.0)))
            .children(database_backlinks)
            .children(self.backlinks_section(
                &backlinks,
                offset,
                backlinks_vp,
                scroll_read.backlinks_top.get().unwrap_or(0.0),
                &scroll,
                window,
                app,
            ))
            .children(self.outgoing_section(outgoing, &scroll, window, app));
        let _ = scroll_read.add_tag.set_tab_stop(self.accepts_input);
        for stop in &stops {
            let _ = stop.set_tab_stop(self.accepts_input);
        }
        if self.accepts_input {
            mount_properties_focus(
                self.shell.entity_id(),
                !self.location.is_inspector(),
                &scroll,
                stops,
                app,
            );
        }

        let measure = self.accepts_input.then(|| {
            let measure_scroll = scroll.clone();
            canvas(
                move |bounds, window, app| {
                    let visible_height: f32 = window.content_mask().bounds.size.height.into();
                    let content_height: f32 = bounds.size.height.into();
                    let limit = (content_height - visible_height).max(0.0);
                    let s = measure_scroll.read(app);
                    s.non_backlinks_height
                        .set(Some((content_height - backlinks_height).max(0.0)));
                    s.viewport_height.set(Some(visible_height));
                    let moved = s.max_offset.replace(Some(limit)) != Some(limit);
                    s.content_y.set(bounds.origin.y.into());
                    let target = offset.min(limit);
                    if raw_offset != target || moved {
                        let s = measure_scroll.clone();
                        window.defer(app, move |_, app| {
                            s.update(app, |state, cx| {
                                if state.offset == raw_offset {
                                    state.offset = target;
                                    cx.notify();
                                }
                            });
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
        });

        div()
            .id(self.scroll_key)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .when(self.accepts_input, move |el| {
                let wheel_scroll = scroll.clone();
                el.snapshot_scroll_range(point(px(0.0), px(offset)), point(px(0.0), px(max_offset)))
                    .on_scroll(move |event, _, app| {
                        wheel_scroll.update(app, |state, cx| {
                            let (_, dy) = wheel_delta(event, 0.0);
                            let mut axis = ScrollAxis::new(
                                state.offset,
                                state.max_offset.get().unwrap_or(0.0),
                            );
                            if axis.apply(dy) {
                                state.offset = axis.offset;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    })
            })
            .child(
                div()
                    .relative()
                    .top(px(-offset))
                    .flex_shrink(0.0)
                    .w_full()
                    .child(properties)
                    .children(measure),
            )
            .into_any_element()
    }
}
