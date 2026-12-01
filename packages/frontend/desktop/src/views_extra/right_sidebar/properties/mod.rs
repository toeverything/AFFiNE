mod cache;
mod custom_rows;
mod database_backlinks;
mod focus;
mod input_line;
mod links;
mod menu_scroll;
mod property_input;
mod row_order;
mod tag_input;
mod visibility_menu;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Context, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window, canvas, div, px, svg,
};
use ui_kit::VirtualList;

use super::{
    button, created_at, display_time, resolve_tag_color, section_title, tag_chip, update_tag,
};
use crate::{
    DesktopFlexExt, DesktopPalette, settings_modal::page_width_picker, state::DesktopAppState,
    workbench::DesktopShellView,
};
use focus::{PropertyFocusStop, mount_properties_focus};
use links::{LinkSection, backlinks_height};
use tag_input::{TAG_ROW_GAP, TAG_ROW_HEIGHT, TAG_ROW_STRIDE, TagInput, TagOption, tag_options};

#[derive(Clone)]
pub(super) enum PropertiesLocation {
    Inspector,
    PageInformation(FocusHandle),
}

impl PropertiesLocation {
    pub(super) fn parent_snapshot(&self) -> &'static str {
        match self {
            Self::Inspector => "desktop.inspector",
            Self::PageInformation(_) => "desktop.header.dialog",
        }
    }

    fn snapshot_prefix(&self) -> &'static str {
        match self {
            Self::Inspector => "desktop.inspector",
            Self::PageInformation(_) => "desktop.header.info",
        }
    }

    fn tag_list_snapshot(&self) -> &'static str {
        match self {
            Self::Inspector => "desktop.inspector.tag.list",
            Self::PageInformation(_) => "desktop.header.info.tag.list",
        }
    }

    fn page_width_snapshots(&self) -> [&'static str; 2] {
        match self {
            Self::Inspector => [
                "desktop.inspector.page_width.standard",
                "desktop.inspector.page_width.full",
            ],
            Self::PageInformation(_) => [
                "desktop.header.info.page_width.standard",
                "desktop.header.info.page_width.full",
            ],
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
    palette: DesktopPalette,
) -> impl IntoElement {
    ui::ViewElement::new(Properties::new(
        shell,
        doc,
        workspace,
        "desktop.header.info.details".into(),
        PropertiesLocation::PageInformation(focus),
        palette,
    ))
}

pub(super) struct Properties {
    shell: Entity<DesktopShellView>,
    doc: String,
    workspace: String,
    scroll_key: ElementId,
    location: PropertiesLocation,
    palette: DesktopPalette,
}

impl Properties {
    pub(super) fn new(
        shell: Entity<DesktopShellView>,
        doc: String,
        workspace: String,
        scroll_key: ElementId,
        location: PropertiesLocation,
        palette: DesktopPalette,
    ) -> Self {
        Self {
            shell,
            doc,
            workspace,
            scroll_key,
            location,
            palette,
        }
    }
}

#[derive(Default)]
struct Tags {
    /// Search field of the open tag picker.
    input: Option<Entity<TagInput>>,
    error: bool,
}

enum TagEdit {
    Select(TagOption),
    Remove(String),
}

fn apply_tag_edit(
    shell: &mut DesktopShellView,
    picker: &WeakEntity<Tags>,
    doc: &str,
    workspace: &str,
    edit: TagEdit,
    cx: &mut Context<DesktopShellView>,
) {
    if shell.state.store.active_workspace().id != workspace {
        return;
    }
    let success = match edit {
        TagEdit::Select(TagOption::Existing(tag)) => {
            let add = shell
                .state
                .store
                .get_doc(doc)
                .is_some_and(|entry| !entry.meta.tags.contains(&tag));
            update_tag(&mut shell.state, doc, &tag, add)
        }
        TagEdit::Select(TagOption::Create(name)) => create_doc_tag(&mut shell.state, doc, &name),
        TagEdit::Remove(tag) => update_tag(&mut shell.state, doc, &tag, false),
    };
    if let Some(picker) = picker.upgrade() {
        picker.update(cx, |picker, cx| {
            picker.error = !success;
            cx.notify();
        });
    }
    cx.notify();
}

fn create_doc_tag(state: &mut DesktopAppState, doc: &str, name: &str) -> bool {
    let store = &mut state.store;
    if store.is_readonly_sqlite()
        || store.get_doc(doc).is_none_or(|entry| entry.meta.trashed)
        || !store.create_tag(name)
    {
        return false;
    }
    let created = store
        .all_tags_with_counts()
        .into_iter()
        .map(|(id, _, _)| id)
        .find(|id| store.tag_label(id) == name);
    created.is_some_and(|id| update_tag(state, doc, &id, true))
}

pub(super) struct PropertiesScrollState {
    pub(super) offset: f32,
    focused_stop: Cell<Option<FocusHandle>>,
    cache: Rc<RefCell<cache::PanelCache>>,
    content_y: Rc<Cell<f32>>,
    add_tag: PropertyFocusStop,
    outgoing: LinkSection,
    backlinks: LinkSection,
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
            outgoing: LinkSection::new(app),
            backlinks: LinkSection::new(app),
            viewport_height: Rc::default(),
            max_offset: Rc::default(),
            tag_list_top: Rc::default(),
            backlinks_top: Rc::default(),
            non_backlinks_height: Rc::default(),
        }
    }

    pub(super) fn reveal_tag_row(&mut self, row_top_in_list: f32, row_height: f32) -> bool {
        let Some(top) = self.tag_list_top.get() else {
            return false;
        };
        let target = self.offset_to_reveal(self.offset, top + row_top_in_list, row_height);
        if (self.offset - target).abs() <= 0.01 {
            return false;
        }
        self.offset = target;
        true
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
        let picker = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("properties-tags"),
                ui::hash(&(&self.workspace, &self.doc, parent_snapshot)),
            ),
            app,
            |_, _| Tags::default(),
        );
        let scroll = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::new_static("properties-scroll"),
                ui::hash(&(&self.workspace, &self.doc, parent_snapshot)),
            ),
            app,
            |_, cx| PropertiesScrollState::new(cx),
        );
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
        let store = &state_ref.state.store;
        let Some(entry) = store.get_doc(&self.doc) else {
            return div().flex_1().min_h_0().w_full().into_any_element();
        };
        let meta = &entry.meta;
        let writable = !store.is_readonly_sqlite() && !meta.trashed;
        let created = created_at(store, &self.doc);
        let builtins = row_order::builtins(
            &custom_rows,
            !meta.tags.is_empty(),
            created.is_some(),
            meta.page_width.is_some(),
            meta.journal_date.is_some(),
        );
        let tag_stop = writable.then(|| {
            picker
                .read(app)
                .input
                .as_ref()
                .map_or(&scroll.read(app).add_tag, |input| &input.read(app).focus)
                .clone()
        });
        let (ordered, custom, mut stops) =
            self.custom_rows(&custom_rows, writable, &builtins, tag_stop, window, app);
        let database_backlinks = self.database_backlinks(writable, &mut stops, window, app);
        let state_ref = self.shell.read(app);
        let theme = state_ref.state.theme;
        let store = &state_ref.state.store;
        let Some(entry) = store.get_doc(&self.doc) else {
            return div().flex_1().min_h_0().w_full().into_any_element();
        };
        let meta = &entry.meta;
        let mut tags = div().flex().flex_wrap().items_center().gap(px(4.0));
        let focused_tag = picker
            .read(app)
            .input
            .as_ref()
            .and_then(|input| input.read(app).focused_tag(window));
        for (index, tag) in meta.tags.iter().enumerate() {
            let label = store.tag_label(tag);
            let focused = focused_tag == Some(index);
            let chip = tag_chip(&label, resolve_tag_color(tag, store, theme), palette)
                .snapshot(ui::snap_id!("{prefix}.tag.attached.{tag}"), parent_snapshot)
                .snapshot_focused(focused);
            let chip = if focused {
                chip.bg(palette.accent_soft)
            } else {
                chip
            };
            tags = tags.child(if writable {
                let shell = self.shell.clone();
                let picker = picker.downgrade();
                let (doc, workspace, tag) = (self.doc.clone(), self.workspace.clone(), tag.clone());
                chip.child(
                    button(
                        ElementId::NamedInteger(
                            SharedString::new_static("inspector-tag-remove"),
                            ui::hash(&tag),
                        ),
                        "×",
                        palette,
                        true,
                    )
                    .min_h(px(24.0))
                    .px(px(4.0))
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            apply_tag_edit(
                                shell,
                                &picker,
                                &doc,
                                &workspace,
                                TagEdit::Remove(tag.clone()),
                                cx,
                            );
                        });
                    }),
                )
            } else {
                chip
            });
        }
        let scroll_read = scroll.read(app);
        if writable {
            tags = tags.child(self.add_tag_button(&picker, &scroll, window, app));
        }
        if meta.tags.is_empty() && !writable {
            tags = tags.child(div().text_color(palette.text_muted).child("Empty"));
        }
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
        let measured_viewport = scroll_read.viewport_height.get();
        let measured_backlinks_top = scroll_read.backlinks_top.get();
        let measured_non_backlinks = scroll_read.non_backlinks_height.get();
        let viewport_cell = Rc::clone(&scroll_read.viewport_height);
        let max_offset_cell = Rc::clone(&scroll_read.max_offset);
        let tag_list_top_cell = Rc::clone(&scroll_read.tag_list_top);
        let non_backlinks_cell = Rc::clone(&scroll_read.non_backlinks_height);
        let content_y = Rc::clone(&scroll_read.content_y);

        let state = picker.read(app);
        let tag_visible = ordered.iter().any(
            |row| matches!(row, row_order::RenderedRow::Builtin(builtin) if builtin.id == "tags"),
        );
        let input = state.input.as_ref().filter(|_| writable && tag_visible);
        if !outgoing.is_empty() {
            stops.push(scroll_read.outgoing.focus.clone());
        }
        if !backlinks.is_empty() {
            stops.push(scroll_read.backlinks.focus.clone());
        }
        let offset = match (measured_viewport, measured_non_backlinks) {
            (Some(vp), Some(non_bl)) => raw_offset.min((non_bl + backlinks_height - vp).max(0.0)),
            _ => raw_offset,
        };
        let focused = stops.iter().find(|stop| stop.handle.is_focused(window));
        let previous = scroll_read
            .focused_stop
            .replace(focused.map(|stop| stop.handle.clone()));
        let offset = focused
            .filter(|stop| Some(&stop.handle) != previous.as_ref())
            .map_or(offset, |stop| {
                stop.bounds.get().map_or(offset, |bounds| {
                    scroll_read.offset_to_reveal(
                        offset,
                        f32::from(bounds.origin.y) - content_y.get(),
                        bounds.size.height.into(),
                    )
                })
            });
        let viewport_height = measured_viewport
            .unwrap_or_else(|| f32::from(window.viewport_size().height).max(800.0));
        let backlinks_top = measured_backlinks_top.unwrap_or(0.0);

        let mut properties = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(section_title("Workspace properties", palette));
        let mut tags = Some(tags);
        if input.is_none() {
            tag_list_top_cell.set(None);
        }
        for row in ordered {
            let builtin = match row {
                row_order::RenderedRow::Custom(row) => {
                    properties = properties.child(row);
                    continue;
                }
                row_order::RenderedRow::Builtin(builtin) => builtin,
            };
            let id = builtin.id;
            let value = match id {
                "createdAt" => div().child(display_time(created)),
                "updatedAt" => div().child(display_time(Some(meta.updated_at_ms))),
                "tags" => tags.take().unwrap_or_else(div),
                "pageWidth" => div().min_w_0().child(page_width_picker(
                    &self.shell,
                    &self.doc,
                    &self.workspace,
                    (self.location.page_width_snapshots(), parent_snapshot),
                    state_ref.state.effective_page_full_width(&self.doc),
                    writable,
                    palette,
                )),
                "docPrimaryMode" => div().child(match meta.default_mode {
                    affine_store::directory::DocMode::Page => "Page",
                    affine_store::directory::DocMode::Edgeless => "Edgeless",
                }),
                "journal" => {
                    div().child(meta.journal_date.clone().unwrap_or_else(|| "Empty".into()))
                }
                _ => continue,
            };
            properties = properties.child(
                property(custom_rows::builtin_icon(id), builtin.label, value, palette)
                    .snapshot(ui::snap_id!("{prefix}.builtin.{id}"), parent_snapshot),
            );
            if id == "tags" {
                if let Some(input) = input {
                    properties = properties.child(self.tag_picker(
                        input,
                        &meta.tags,
                        offset,
                        &viewport_cell,
                        &tag_list_top_cell,
                        app,
                    ));
                }
                if state.error {
                    properties = properties.child(
                        div()
                            .text_color(palette.danger)
                            .child("Could not update tags."),
                    );
                }
            }
        }
        properties = properties.child(custom);
        if matches!(self.location, PropertiesLocation::Inspector) {
            properties = properties.p(px(16.0));
        }

        properties = properties
            .children(database_backlinks)
            .children(self.outgoing_section(outgoing, &scroll, window, app))
            .children(self.backlinks_section(
                &backlinks,
                offset,
                viewport_height,
                backlinks_top,
                &scroll,
                window,
                app,
            ));

        let dialog = matches!(self.location, PropertiesLocation::PageInformation(_));
        mount_properties_focus(self.shell.entity_id(), dialog, &scroll, stops, app);

        let measured_limit = Rc::new(Cell::new(0.0_f32));
        let wheel_scroll = scroll.clone();
        let wheel_limit = Rc::clone(&measured_limit);
        let scroll_for_limit = scroll.clone();
        let measure = canvas(
            move |bounds, window, app| {
                let visible_height: f32 = window.content_mask().bounds.size.height.into();
                let content_height: f32 = bounds.size.height.into();
                non_backlinks_cell.set(Some((content_height - backlinks_height).max(0.0)));
                viewport_cell.set(Some(visible_height));
                let limit = (content_height - visible_height).max(0.0);
                measured_limit.set(limit);
                max_offset_cell.set(Some(limit));
                content_y.set(bounds.origin.y.into());
                let target = offset.min(limit);
                if raw_offset != target {
                    window.defer(app, move |_, app| {
                        scroll_for_limit.update(app, |state, cx| {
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
        .inset_0();

        div()
            .id(self.scroll_key)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .on_scroll(move |event, _, app| {
                wheel_scroll.update(app, |state, cx| {
                    let (_, dy) = wheel_delta(event, 0.0);
                    let mut axis = ScrollAxis::new(state.offset, wheel_limit.get());
                    if axis.apply(dy) {
                        state.offset = axis.offset;
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .relative()
                    .top(px(-offset))
                    .flex_shrink(0.0)
                    .w_full()
                    .child(properties)
                    .child(measure),
            )
            .into_any_element()
    }
}

impl Properties {
    #[allow(clippy::too_many_arguments)]
    fn tag_picker(
        &self,
        input: &Entity<TagInput>,
        attached: &[String],
        outer_offset: f32,
        viewport_cell: &Rc<Cell<Option<f32>>>,
        tag_list_top_cell: &Rc<Cell<Option<f32>>>,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let store = &shell.state.store;
        let theme = shell.state.theme;
        let field = input.read(app);
        let options = tag_options(store, field.query());
        let highlighted = field.effective_highlighted(options.len());
        let prefix = self.location.snapshot_prefix();
        let list_snapshot = self.location.tag_list_snapshot();
        let count = options.len();
        let (offset, height) = field.list_viewport(count);
        let slice = VirtualList::fixed(count, TAG_ROW_STRIDE).window(height, offset, 0.0);
        let mut rows = div()
            .relative()
            .top(px(slice.leading_spacer - offset))
            .flex()
            .flex_col()
            .gap(px(TAG_ROW_GAP));
        for (index, option) in options
            .into_iter()
            .enumerate()
            .take(slice.visible_range.end)
            .skip(slice.visible_range.start)
        {
            let mut row = div()
                .id(ElementId::NamedInteger(
                    SharedString::new_static("inspector-tag-option"),
                    ui::hash(&option),
                ))
                .flex()
                .items_center()
                .gap(px(5.0))
                .h(px(TAG_ROW_HEIGHT))
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer();
            if highlighted == Some(index) {
                row = row.bg(palette.hover_color);
            }
            let row_top = index as f32 * TAG_ROW_STRIDE - offset;
            if row_top >= 0.0 && row_top + TAG_ROW_HEIGHT <= height {
                let id = match &option {
                    TagOption::Create(_) => ui::snap_id!("{prefix}.tag.create"),
                    TagOption::Existing(tag) => ui::snap_id!("{prefix}.tag.option.{tag}"),
                };
                row = row
                    .snapshot(id, Some(list_snapshot))
                    .snapshot_focused(highlighted == Some(index));
            }
            row = match &option {
                TagOption::Create(name) => row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Create \"{name}\"")),
                ),
                TagOption::Existing(tag) => row
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_shrink(0.0)
                            .rounded(px(3.0))
                            .bg(ui::rgb(resolve_tag_color(tag, store, theme) & 0x00ff_ffff)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(store.tag_label(tag)),
                    )
                    .children(attached.contains(tag).then(|| {
                        svg()
                            .data(ui_tokens::icons::DONE.svg.as_bytes())
                            .size(px(16.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_primary)
                    })),
            };
            let highlight_input = input.clone();
            let select_input = input.clone();
            rows = rows.child(
                row.on_mouse_move(move |_, _, app| {
                    highlight_input.update(app, |input, cx| input.highlight(index, cx));
                })
                .on_click(move |_, window, app| {
                    select_input.update(app, |input, cx| {
                        input.select(option.clone(), window, cx);
                        input.focus(window, cx);
                    });
                }),
            );
        }
        let list = if count == 0 {
            tag_list_top_cell.set(None);
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_color(palette.text_muted)
                .child("No matching workspace tags")
                .into_any_element()
        } else {
            let field = input.clone();
            let viewport_cell = Rc::clone(viewport_cell);
            let tag_list_top_cell = Rc::clone(tag_list_top_cell);
            let measure_list = canvas(
                move |bounds, window, _| {
                    let mask = window.content_mask().bounds;
                    let actual_top =
                        f32::from(bounds.origin.y) - f32::from(mask.origin.y) + outer_offset;
                    let actual_viewport = f32::from(mask.size.height);
                    tag_list_top_cell.set(Some(actual_top));
                    viewport_cell.set(Some(actual_viewport));
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0();
            div()
                .relative()
                .w_full()
                .child(
                    div()
                        .id(list_snapshot)
                        .snapshot(list_snapshot, Some(self.location.parent_snapshot()))
                        .h(px(height))
                        .overflow_hidden()
                        .on_scroll(move |event, _, app| {
                            field.update(app, |field, cx| field.scroll_list(event, count, cx));
                        })
                        .child(rows),
                )
                .child(measure_list)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .child(input.clone())
            .child(list)
    }
}

/// Name column width, row gap, and cell padding of Web `property.css.ts`.
const NAME_WIDTH: f32 = 160.0;
const ROW_GAP: f32 = 4.0;
const CELL_PADDING: f32 = 4.0;
const ROW_HEIGHT: f32 = 30.0;

/// Keep property names aligned in a shared column. Let oversized values wrap below it.
fn property_row(name: Div, value: Div) -> Div {
    let mut name = name.w(px(NAME_WIDTH)).flex_shrink(0.0).min_w_0();
    name.style().max_size.width = Some(ui::relative(0.43).into());
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(ROW_GAP))
        .min_h(px(ROW_HEIGHT))
        .w_full()
        .text_size(px(13.0))
        .line_height(px(22.0))
        .child(name.overflow_hidden())
        .child(value.flex_1())
}

pub(super) fn icon_secondary(palette: DesktopPalette) -> ui::Hsla {
    let mode = if palette.bg_canvas.l < 0.5 {
        ui_tokens::ThemeMode::Dark
    } else {
        ui_tokens::ThemeMode::Light
    };
    let tokens = crate::theme_tokens_for(mode);
    crate::theme_color(tokens, "--affine-v2-icon-secondary", tokens.text_secondary)
}

fn property(
    glyph: ui_tokens::icons::IconDef,
    label: &str,
    value: Div,
    palette: DesktopPalette,
) -> Div {
    property_row(
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .text_color(palette.text_muted)
            .child(custom_rows::icon(glyph, icon_secondary(palette)))
            .child(div().flex_1().min_w_0().truncate().child(label.to_owned())),
        value.p(px(CELL_PADDING)).text_color(palette.text_primary),
    )
}
