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
mod tag_list;
mod visibility_menu;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Context, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
    Window, canvas, div, prelude::FluentBuilder as _, px, svg,
};
use ui_kit::VirtualList;

use super::{button, created_at, resolve_tag_color, section_title, update_tag};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::page_width_picker,
    split_view::PaneId,
    views_extra::normalize_timestamp,
    workbench::{DesktopShellView, page_header::doc_date_label},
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
    fn is_inspector(&self) -> bool {
        matches!(self, Self::Inspector)
    }

    pub(super) fn parent_snapshot(&self) -> &'static str {
        ["desktop.header.dialog", "desktop.inspector"][usize::from(self.is_inspector())]
    }

    fn snapshot_prefix(&self) -> &'static str {
        ["desktop.header.info", "desktop.inspector"][usize::from(self.is_inspector())]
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

#[derive(Default)]
struct Tags {
    /// Search field of the open tag picker.
    input: Option<Entity<TagInput>>,
    error: bool,
    target: Option<PropertyTarget>,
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
    let Some(picker_entity) = picker.upgrade() else {
        return;
    };
    let success = picker_entity
        .read(cx)
        .target
        .as_ref()
        .is_some_and(|t| t.doc == doc && t.workspace == workspace && !t.is_readonly(shell))
        && match edit {
            TagEdit::Select(TagOption::Existing(tag)) => {
                let add = shell
                    .state
                    .store
                    .get_doc(doc)
                    .is_some_and(|e| !e.meta.tags.contains(&tag));
                update_tag(&mut shell.state, doc, &tag, add)
            }
            TagEdit::Remove(tag) => update_tag(&mut shell.state, doc, &tag, false),
            TagEdit::Select(TagOption::Create(name)) => {
                let store = &mut shell.state.store;
                store.create_tag(&name)
                    && store
                        .all_tags_with_counts()
                        .into_iter()
                        .find(|(id, _, _)| store.tag_label(id) == name)
                        .is_some_and(|(id, _, _)| update_tag(&mut shell.state, doc, &id, true))
            }
        };
    picker_entity.update(cx, |picker, cx| {
        picker.error = !success;
        cx.notify();
    });
    cx.notify();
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
        let Some(entry) = state_ref.state.store.get_doc(&self.doc) else {
            return div().flex_1().min_h_0().w_full().into_any_element();
        };
        let (meta, writable) = (&entry.meta, !target.is_readonly(state_ref));
        let created = created_at(&state_ref.state.store, &self.doc);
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
        let database_backlinks =
            self.database_backlinks(writable, &target, &mut stops, window, app);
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
                .snapshot(ui::snap_id!("{prefix}.value.{id}"), parent_snapshot)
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
            .any(|r| matches!(r, row_order::RenderedRow::Builtin(b) if b.id == "tags"));
        let state = picker.read(app);
        let input = state.input.as_ref().filter(|_| writable && tag_visible);
        if !outgoing.is_empty() {
            stops.push(scroll_read.outgoing.focus.clone());
        }
        if !backlinks.is_empty() {
            stops.push(scroll_read.backlinks.focus.clone());
        }
        let offset = scroll_read
            .viewport_height
            .get()
            .zip(scroll_read.non_backlinks_height.get())
            .map_or(raw_offset, |(vp, non_bl)| {
                raw_offset.min((non_bl + backlinks_height - vp).max(0.0))
            });
        let focused = stops.iter().find(|stop| stop.handle.is_focused(window));
        let prev = scroll_read
            .focused_stop
            .replace(focused.map(|s| s.handle.clone()));
        let offset = focused
            .filter(|stop| Some(&stop.handle) != prev.as_ref())
            .and_then(|stop| stop.bounds.get())
            .map_or(offset, |b| {
                let top = f32::from(b.origin.y) - scroll_read.content_y.get();
                scroll_read.offset_to_reveal(offset, top, b.size.height.into())
            });
        let mut properties = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(section_title("Workspace properties", palette));
        let mut tags = Some(tags);
        if input.is_none() {
            scroll_read.tag_list_top.set(None);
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
                "createdAt" => date(id, created),
                "updatedAt" => date(id, normalize_timestamp(meta.updated_at_ms)),
                "tags" => tags.take().unwrap_or_else(div),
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
                    div().min_w_0().child(page_width_picker(
                        &self.shell,
                        &self.doc,
                        &self.workspace,
                        (ids, parent_snapshot),
                        state_ref.state.effective_page_full_width(&self.doc),
                        writable,
                        palette,
                    ))
                }
                "docPrimaryMode" => div().child(
                    ["Page", "Edgeless"][usize::from(
                        meta.default_mode == affine_store::directory::DocMode::Edgeless,
                    )],
                ),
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
                    properties =
                        properties.child(self.tag_picker(input, &meta.tags, offset, &scroll, app));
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
        let backlinks_vp = scroll_read
            .viewport_height
            .get()
            .unwrap_or_else(|| f32::from(window.viewport_size().height).max(800.0));
        properties = properties
            .child(custom)
            .when(writable, |el| {
                guard_readonly(el, target.clone(), &self.shell)
            })
            .when(self.location.is_inspector(), |el| el.p(px(16.0)))
            .children(database_backlinks)
            .children(self.outgoing_section(outgoing, &scroll, window, app))
            .children(self.backlinks_section(
                &backlinks,
                offset,
                backlinks_vp,
                scroll_read.backlinks_top.get().unwrap_or(0.0),
                &scroll,
                window,
                app,
            ));
        mount_properties_focus(
            self.shell.entity_id(),
            !self.location.is_inspector(),
            &scroll,
            stops,
            app,
        );

        let (wheel_scroll, measure_scroll) = (scroll.clone(), scroll.clone());
        let measure = canvas(
            move |bounds, window, app| {
                let visible_height: f32 = window.content_mask().bounds.size.height.into();
                let content_height: f32 = bounds.size.height.into();
                let limit = (content_height - visible_height).max(0.0);
                let s = measure_scroll.read(app);
                s.non_backlinks_height
                    .set(Some((content_height - backlinks_height).max(0.0)));
                s.viewport_height.set(Some(visible_height));
                s.max_offset.set(Some(limit));
                s.content_y.set(bounds.origin.y.into());
                let target = offset.min(limit);
                if raw_offset != target {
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
                    let mut axis =
                        ScrollAxis::new(state.offset, state.max_offset.get().unwrap_or(0.0));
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
    fn tag_picker(
        &self,
        input: &Entity<TagInput>,
        attached: &[String],
        outer_offset: f32,
        scroll: &Entity<PropertiesScrollState>,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let shell = self.shell.read(app);
        let (store, theme) = (&shell.state.store, shell.state.theme);
        let field = input.read(app);
        let options = tag_options(store, field.query());
        let highlighted = field.effective_highlighted(options.len());
        let prefix = self.location.snapshot_prefix();
        let list_snapshot = ["desktop.header.info.tag.list", "desktop.inspector.tag.list"]
            [usize::from(self.location.is_inspector())];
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
            let row_top = index as f32 * TAG_ROW_STRIDE - offset;
            let visible = row_top >= 0.0 && row_top + TAG_ROW_HEIGHT <= height;
            let row = div()
                .id(keyed_id("inspector-tag-option", &option))
                .flex()
                .items_center()
                .gap(px(5.0))
                .h(px(TAG_ROW_HEIGHT))
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .when(highlighted == Some(index), |row| {
                    row.bg(palette.hover_color)
                });
            let (snap_id, inner) = match &option {
                TagOption::Create(name) => (
                    ui::snap_id!("{prefix}.tag.create"),
                    row.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("Create \"{name}\"")),
                    ),
                ),
                TagOption::Existing(tag) => (
                    ui::snap_id!("{prefix}.tag.option.{tag}"),
                    row.child(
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
                ),
            };
            let row = if visible {
                inner
                    .snapshot(snap_id, Some(list_snapshot))
                    .snapshot_focused(highlighted == Some(index))
            } else {
                inner
            };
            let (hi, sel) = (input.clone(), input.clone());
            rows = rows.child(
                row.on_mouse_move(move |_, _, a| hi.update(a, |i, cx| i.highlight(index, cx)))
                    .on_click(move |_, w, app| {
                        sel.update(app, |i, cx| {
                            i.select(option.clone(), w, cx);
                            i.focus(w, cx);
                        });
                    }),
            );
        }
        let list_body = if count == 0 {
            scroll.read(app).tag_list_top.set(None);
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_color(palette.text_muted)
                .child("No matching workspace tags")
                .into_any_element()
        } else {
            let (field, list_scroll) = (input.clone(), scroll.clone());
            let measure_list = canvas(
                move |bounds, window, app| {
                    let mask = window.content_mask().bounds;
                    let s = list_scroll.read(app);
                    s.tag_list_top.set(Some(
                        f32::from(bounds.origin.y) - f32::from(mask.origin.y) + outer_offset,
                    ));
                    s.viewport_height.set(Some(f32::from(mask.size.height)));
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
                            field.update(app, |f, cx| f.scroll_list(event, count, cx))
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
            .child(list_body)
    }
}

const CELL_PADDING: f32 = 4.0;
const ROW_HEIGHT: f32 = 30.0;

/// Keep property names aligned in a shared column. Let oversized values wrap below it.
fn property_row(name: Div, value: Div) -> Div {
    let mut name = name.w(px(160.0)).flex_shrink(0.0).min_w_0();
    name.style().max_size.width = Some(ui::relative(0.43).into());
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(4.0))
        .min_h(px(ROW_HEIGHT))
        .w_full()
        .text_size(px(13.0))
        .line_height(px(22.0))
        .child(name.overflow_hidden())
        .child(value.flex_1())
}

pub(super) fn icon_secondary(palette: DesktopPalette) -> ui::Hsla {
    let tokens = crate::theme_tokens_for(
        [ui_tokens::ThemeMode::Dark, ui_tokens::ThemeMode::Light]
            [usize::from(palette.bg_canvas.l >= 0.5)],
    );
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
