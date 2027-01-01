//! `EditCollection`: the dialog that edits the documents (`Docs` mode) and the filters
//! (`Rules` mode) of a collection.

mod pages_mode;
#[cfg(test)]
mod readonly_tests;
mod rules_mode;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use affine_client::domain::LocalCalendar;
use affine_i18n::Key;
use affine_store::workspace_db::{CollectionFilter, WorkspaceCollection};
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    AnyElement, App, Context, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_kit::VirtualList;
use ui_tokens::{FONT_SANS, ThemeMode};

use super::{
    LocalZone,
    filters::{self, FilterCx, FilterMenuState, FilterOwner},
    text_field::TextField,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette,
    doc_store::DesktopDocStore,
    motion::OverlayTransform,
    state::CollectionEditor,
    views_extra::{
        button, button_with_fill, display_time, max_width, selection_icon, vertical_scroll,
    },
    workbench::DesktopShellView,
};

/// The widest dialog (`maxWidth: 944` of `CollectionEditorDialog`).
const MAX_WIDTH: f32 = 944.0;
/// The height of one document row (`DocListItemComponent`).
const ROW_HEIGHT: f32 = 42.0;
/// The height of the bar above the content: 20 px padding around a 24 px line, and the
/// border.
const BAR_HEIGHT: f32 = 65.0;
/// The height of the bar below the content (`rulesBottom` and the `SelectorLayout` footer):
/// 20 px padding around a 28 px button, and the border.
const FOOTER_HEIGHT: f32 = 69.0;
/// The height of the row that holds the mode switch: `16px 16px 8px` padding around it.
const TAB_ROW_HEIGHT: f32 = 56.0;

impl DesktopDocStore {
    /// Count relative collection date filters from the local date `today`, and read document
    /// times in the local zone of the system, as the web client does.
    pub(crate) fn use_system_calendar(&mut self, today: &str) {
        let zone = LocalZone::system();
        self.set_calendar(today, LocalCalendar::new(move |ms| zone.offset_minutes(ms)));
    }
}

impl CollectionEditor {
    /// Add the document to the allow list, or remove it when the list has it.
    pub(crate) fn toggle_doc(&mut self, id: &str) {
        let list = &mut self.value.allow_list;
        match list.iter().position(|doc| doc == id) {
            Some(index) => {
                list.remove(index);
            }
            None => list.push(id.to_owned()),
        }
    }

    /// Return the filters and the allow list to the values that the dialog opened with.
    pub(crate) fn reset(&mut self) {
        self.value.filters = self.init.filters.clone();
        self.value.allow_list = self.init.allow_list.clone();
        self.resets += 1;
    }

    pub(crate) fn can_save(&self) -> bool {
        !self.value.name.trim().is_empty()
    }
}

/// View state of one opening of the dialog.
#[derive(Default)]
struct EditorView {
    list_scroll: f32,
    preview_scroll: f32,
    rules_match: Option<RulesMatch>,
    page_match: Option<PageMatch>,
    /// Counts the builds of the two document lists.
    builds: u64,
}

/// The revisions that the document lists of the dialog depend on.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ListRevision {
    workspace: usize,
    meta_rev: u64,
    properties: Option<(usize, bool, Option<u64>, Option<u64>)>,
}

impl ListRevision {
    fn of(store: &DesktopDocStore, need_properties: bool) -> Self {
        if need_properties {
            store.sync_property_tables();
        } else {
            store.views();
        }
        Self {
            workspace: store.active_workspace_idx,
            meta_rev: store.derived.meta_rev,
            properties: store.properties_cache_key(),
        }
    }
}

/// The documents that the filters of the draft match.
struct RulesMatch {
    revision: ListRevision,
    today: String,
    filters: Vec<CollectionFilter>,
    ids: Rc<[String]>,
}

/// The documents that the search of `Docs` mode finds.
struct PageMatch {
    revision: ListRevision,
    search: String,
    ids: Rc<[String]>,
}

impl EditorView {
    /// The documents that `filters` match, built again only when the filters, the local
    /// date, the metadata, or the custom property tables change.
    fn rules_match(
        &mut self,
        store: &DesktopDocStore,
        record: &WorkspaceCollection,
        today: &str,
    ) -> Rc<[String]> {
        let need_properties = record
            .filters
            .iter()
            .any(|filter| filter.kind == "property");
        let revision = ListRevision::of(store, need_properties);
        if let Some(cached) = &self.rules_match
            && cached.revision == revision
            && cached.today == today
            && cached.filters == record.filters
        {
            return Rc::clone(&cached.ids);
        }
        let ids: Rc<[String]> = store.filtered_doc_ids(record).into();
        self.builds += 1;
        self.rules_match = Some(RulesMatch {
            revision,
            today: today.to_owned(),
            filters: record.filters.clone(),
            ids: Rc::clone(&ids),
        });
        ids
    }

    /// The documents of `Docs` mode for `search`, built again only when the search or the
    /// metadata changes.
    fn page_match(&mut self, store: &DesktopDocStore, search: &str) -> Rc<[String]> {
        let revision = ListRevision::of(store, false);
        if let Some(cached) = &self.page_match
            && cached.revision == revision
            && cached.search == search
        {
            return Rc::clone(&cached.ids);
        }
        let ids: Rc<[String]> = pages_mode::page_doc_ids(store, search).into();
        self.builds += 1;
        self.page_match = Some(PageMatch {
            revision,
            search: search.to_owned(),
            ids: Rc::clone(&ids),
        });
        ids
    }
}

/// Everything that the parts of the dialog read and change.
#[derive(Clone)]
struct EditorCx {
    shell: Entity<DesktopShellView>,
    view: Entity<EditorView>,
    /// The filter bar of `Rules` mode, whose menus take the keys of the dialog.
    filters: FilterCx,
    session: i64,
    palette: DesktopPalette,
    theme: ThemeMode,
    locale: Locale,
    today_date: String,
    writable: bool,
}

impl EditorCx {
    fn key(&self, name: &str, slot: u64) -> ElementId {
        ElementId::NamedInteger(SharedString::from(format!("{name}.{}", self.session)), slot)
    }

    fn edit(&self, app: &mut App, change: impl FnOnce(&mut CollectionEditor)) {
        self.shell.update(app, |shell, cx| {
            if let Some(editor) = shell.state.collection_editor.as_mut() {
                change(editor);
                cx.notify();
            }
        });
    }

    fn close_menu(&self, app: &mut App) {
        self.filters.set_menu(app, None);
    }

    fn cancel(&self, app: &mut App) {
        self.close_menu(app);
        self.shell.update(app, |shell, cx| {
            shell.state.collection_editor = None;
            cx.notify();
        });
    }

    fn save(&self, app: &mut App) {
        self.close_menu(app);
        self.shell.update(app, |shell, cx| {
            if shell.is_workspace_readonly() {
                shell.state.collection_editor = None;
                cx.notify();
                return;
            }
            shell.sync_editors(cx);
            if shell.state.save_collection_editor_outcome()
                == crate::state::CollectionSaveOutcome::Saved
            {
                shell.flush_persistence();
            }
            cx.notify();
        });
    }

    /// A one-line field whose edits `change` writes to the collection editor. `index` tells
    /// apart the snapshots of the fields of one `name`. A new `slot` makes a new field that
    /// shows `text`.
    #[allow(clippy::too_many_arguments)]
    fn field(
        &self,
        (name, index, slot): (&'static str, Option<usize>, u64),
        placeholder: &'static str,
        text: &str,
        size: f32,
        window: &mut Window,
        app: &mut App,
        change: impl Fn(&mut CollectionEditor, &str) + 'static,
    ) -> Entity<TextField> {
        let (shell, editor) = (self.shell.clone(), self.clone());
        window.use_keyed_state(self.key(name, slot), app, move |_, cx| {
            TextField::new(
                cx.focus_handle(),
                shell,
                (
                    index.map_or_else(|| name.into(), |index| format!("{name}.{index}").into()),
                    ui::snap_id!("desktop.collection_editor"),
                ),
                placeholder,
                text.to_owned(),
                move |text, app| editor.edit(app, |value| change(value, text)),
            )
            .plain(size)
        })
    }
}

impl DesktopShellView {
    /// Render the open collection editor over the whole window.
    pub(crate) fn render_collection_editor(
        &self,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor = self.state.collection_editor.as_ref()?;
        let palette = crate::palette_for(self.state.theme);
        let view = window.use_keyed_state(
            ElementId::NamedInteger(
                "desktop.collection_editor.view".into(),
                editor.session as u64,
            ),
            cx,
            |_, _| EditorView::default(),
        );
        let menu = window.use_keyed_state(
            ElementId::NamedInteger(
                "desktop.collection_editor.filter_menu".into(),
                editor.session as u64,
            ),
            cx,
            |_, _| FilterMenuState::default(),
        );
        let theme = self.state.theme;
        let locale = self.state.locale();
        let people = self.filter_members(menu.entity_id());
        let ecx = EditorCx {
            shell: cx.entity(),
            view,
            filters: FilterCx {
                shell: cx.entity(),
                owner: FilterOwner::CollectionEditor,
                menu,
                focus: focus.clone(),
                session: editor.session,
                root: "desktop.collection_editor",
                palette,
                theme,
                locale,
                people,
            },
            session: editor.session,
            palette,
            theme,
            locale,
            today_date: self.state.today_date.clone(),
            writable: !self.is_workspace_readonly(),
        };
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 64.0).clamp(0.0, MAX_WIDTH);
        let height = f32::from(viewport.height) * 0.8;
        let store = &self.state.store;
        let (body, menu) = if editor.rules {
            let filtered = if editor.value.filters.is_empty() {
                Rc::from([])
            } else {
                let today = &self.state.today_date;
                ecx.view
                    .update(cx, |view, _| view.rules_match(store, &editor.value, today))
            };
            rules_mode::render(editor, store, &filtered, &ecx, (width, height), window, cx)
        } else {
            let ids = ecx
                .view
                .update(cx, |view, _| view.page_match(store, &editor.search));
            (
                pages_mode::render(editor, store, &ids, &ecx, height, window, cx),
                None,
            )
        };
        let keys = {
            let ecx = ecx.clone();
            // Other keys go on to the text input of the focused field. The workbench ignores
            // keys while the dialog is open. As the persistent web modal, `Escape` closes only
            // an open menu: only `Cancel` and `Save` close the dialog.
            move |event: &ui::KeyDownEvent, window: &mut Window, app: &mut App| {
                let key = event.keystroke.key.as_str();
                if !filters::handle_key(&ecx.filters, key, window, app) && key != "escape" {
                    return;
                }
                window.prevent_default();
                app.stop_propagation();
            }
        };
        let card = div()
            .id("desktop.collection_editor")
            .snapshot(
                ui::snap_id!("desktop.collection_editor"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .occlude()
            .relative()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .rounded(px(12.0))
            .bg(palette.bg_canvas)
            .shadow(crate::theme_shadow(
                self.state.theme,
                "--affine-popover-shadow",
            ))
            .child(body)
            .children(menu);
        let mask = div()
            .id("desktop.collection_editor.backdrop")
            .snapshot(
                ui::snap_id!("desktop.collection_editor.backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .inset_0()
            .occlude()
            .bg(palette.scrim)
            .into_any_element();
        let (mask_style, card_style) = crate::motion::modal_enter_styles(
            "desktop.collection_editor",
            ui_kit::motion::MODAL_FADE_SCALE,
            window,
            cx,
        );
        let layer = div()
            .id("desktop.collection_editor.layer")
            .track_focus(focus)
            .on_key_down(keys)
            .w(viewport.width)
            .h(viewport.height)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .font_family(FONT_SANS)
            .text_color(palette.text_primary)
            .child(mask_style.wrap(mask, OverlayTransform::MASK_FADE))
            .child(card_style.wrap(card.into_any_element(), OverlayTransform::MODAL_FADE_SCALE));
        Some(
            ui::deferred(
                ui::anchored().position(ui::point(px(0.0), px(0.0))).child(
                    ui_kit::dismiss_layer("desktop.collection_editor.dismiss", layer, |_, _| {})
                        .blocking(true)
                        .persistent(true)
                        .restore_focus(false),
                ),
            )
            .priority(1)
            .into_any_element(),
        )
    }
}

/// `RadioGroup` of `Docs` and `Rules`.
fn mode_switch(rules: bool, ecx: &EditorCx) -> impl IntoElement {
    let palette = ecx.palette;
    let item = |(id, snapshot): (&'static str, ui::SnapshotId),
                label: &'static str,
                active: bool,
                to_rules: bool| {
        let ecx = ecx.clone();
        div()
            .id(id)
            .snapshot(snapshot, Some(ui::snap_id!("desktop.collection_editor")))
            .when(active, |item| item.snapshot_focused(true))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_size(px(14.0))
            .cursor_pointer()
            .when(active, |item| {
                item.bg(palette.bg_elevated)
                    .font_weight(FontWeight::MEDIUM)
                    .shadow(crate::theme_shadow(ecx.theme, "--affine-shadow-1"))
            })
            .when(!active, |item| item.text_color(palette.text_secondary))
            .child(label)
            .on_click(move |_, _, app| {
                ecx.close_menu(app);
                ecx.edit(app, |editor| editor.rules = to_rules);
            })
    };
    div()
        .flex()
        .flex_shrink(0.0)
        .min_w(px(158.0))
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(8.0))
        .bg(palette.bg_pill)
        .child(item(
            (
                "desktop.collection_editor.mode.pages",
                ui::snap_id!("desktop.collection_editor.mode.pages"),
            ),
            Key::ShellWorkbenchPages.t(ecx.locale),
            !rules,
            false,
        ))
        .child(item(
            (
                "desktop.collection_editor.mode.rules",
                ui::snap_id!("desktop.collection_editor.mode.rules"),
            ),
            Key::ShellWorkbenchRules.t(ecx.locale),
            rules,
            true,
        ))
}

/// `Cancel` and `Save`. `Save` is off while the workspace is read-only or the name is blank.
fn action_buttons(editor: &CollectionEditor, ecx: &EditorCx) -> impl IntoElement {
    let palette = ecx.palette;
    let can_save = ecx.writable && editor.can_save();
    let cancel = ecx.clone();
    let save = ecx.clone();
    div()
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .gap(px(20.0))
        .child(
            button(
                "desktop.collection_editor.cancel",
                Key::ShellWorkbenchCancel.t(ecx.locale),
                palette,
                true,
            )
            .snapshot(
                ui::snap_id!("desktop.collection_editor.cancel"),
                Some(ui::snap_id!("desktop.collection_editor")),
            )
            .min_w(px(80.0))
            .border_1()
            .border_color(palette.border)
            .on_click(move |_, _, app| cancel.cancel(app)),
        )
        .child(
            button_with_fill(
                "desktop.collection_editor.save",
                Key::ShellWorkbenchSave.t(ecx.locale),
                palette,
                can_save,
                Some(palette.accent),
            )
            .snapshot(
                ui::snap_id!("desktop.collection_editor.save"),
                Some(ui::snap_id!("desktop.collection_editor")),
            )
            .min_w(px(80.0))
            .when(can_save, |button| {
                button.on_click(move |_, _, app| save.save(app))
            }),
        )
}

/// One document row: the check box in `Docs` mode, the mode icon, the title, and the time
/// of the last change.
fn doc_row(
    doc: &crate::doc_store::DesktopDocMeta,
    custom_icon: Option<&crate::doc_store::ExplorerIconData>,
    checked: Option<bool>,
    ecx: &EditorCx,
) -> ui::Stateful<ui::Div> {
    let palette = ecx.palette;
    let theme = ecx.theme;
    let icon = super::rows::doc_icon(doc, &ecx.today_date);
    let title = super::rows::doc_title(doc, Key::ShellWorkbenchUntitled.t(ecx.locale));
    let icon_el = crate::workbench::page_header::doc_icon::doc_icon_or_svg(
        custom_icon,
        icon,
        18.0,
        16.0,
        palette.text_secondary,
        theme,
    );
    div()
        .id(ElementId::NamedInteger(
            "desktop.collection_editor.row".into(),
            ui::hash(&doc.id),
        ))
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(px(ROW_HEIGHT))
        .px(px(16.0))
        .rounded(px(4.0))
        .hover(move |style| style.bg(palette.hover_color))
        .children(checked.map(|checked| selection_icon(checked, palette)))
        .child(icon_el)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .child(display_time(doc.updated_date_ms)),
        )
}

/// The rows of `list` in `height` pixels. Only the rows in view mount.
fn virtual_rows(
    id: (&'static str, ui::SnapshotId),
    list: VirtualList,
    height: f32,
    (view, preview): (&Entity<EditorView>, bool),
    app: &App,
    row: impl FnMut(usize) -> AnyElement,
) -> ui::Stateful<ui::Div> {
    virtual_rows_with_leading(id, list, 0.0, height, (view, preview), app, row)
}

fn virtual_rows_with_leading(
    (id, snapshot): (&'static str, ui::SnapshotId),
    list: VirtualList,
    leading_height: f32,
    height: f32,
    (view, preview): (&Entity<EditorView>, bool),
    app: &App,
    mut row: impl FnMut(usize) -> AnyElement,
) -> ui::Stateful<ui::Div> {
    let max_scroll = (leading_height + list.total_height() - height).max(0.0);
    let stored = if preview {
        view.read(app).preview_scroll
    } else {
        view.read(app).list_scroll
    };
    let offset = ScrollAxis::new(stored, max_scroll).offset;
    let (visible_range, leading_spacer) = row_window(&list, leading_height, height, offset);
    let mut rows = div()
        .relative()
        .top(px(leading_spacer - offset))
        .flex()
        .flex_col()
        .w_full();
    for index in visible_range {
        rows = rows.child(row(index));
    }
    let view = view.clone();
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.collection_editor")))
        .h(px(height))
        .w_full()
        .overflow_hidden()
        .on_scroll(move |event, _, app| {
            view.update(app, |view, cx| {
                let (_, dy) = wheel_delta(event, 0.0);
                let scroll = if preview {
                    &mut view.preview_scroll
                } else {
                    &mut view.list_scroll
                };
                let mut axis = ScrollAxis::new(*scroll, max_scroll);
                if axis.apply(dy) {
                    *scroll = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(rows)
}

fn row_window(
    list: &VirtualList,
    leading_height: f32,
    height: f32,
    offset: f32,
) -> (std::ops::Range<usize>, f32) {
    let overscan = 6.0 * ROW_HEIGHT;
    if leading_height == 0.0 {
        let slice = list.window(height, offset, overscan);
        return (slice.visible_range, slice.leading_spacer);
    }
    if height <= 0.0 {
        return (0..0, 0.0);
    }

    // The empty preview has one tall row before its fixed-height rows.
    let first_offset = offset - overscan - leading_height;
    let end_offset = offset + height + overscan - leading_height;
    let end = 1 + ((end_offset / ROW_HEIGHT).ceil() as usize).min(list.len());
    if first_offset < 0.0 {
        return (0..end, 0.0);
    }
    let start = ((first_offset / ROW_HEIGHT).floor() as usize).min(list.len());
    (start + 1..end, leading_height + start as f32 * ROW_HEIGHT)
}

/// The centered empty state with a title and a tip.
fn empty_state(
    snapshot: ui::SnapshotId,
    title: &'static str,
    tip: Option<String>,
    palette: DesktopPalette,
) -> impl IntoElement {
    div()
        .snapshot(snapshot, Some(ui::snap_id!("desktop.collection_editor")))
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(18.0))
        .py(px(48.0))
        .px(px(16.0))
        .child(
            div()
                .text_size(px(20.0))
                .line_height(px(28.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .children(tip.map(|tip| {
            max_width(div(), px(389.0))
                .text_size(px(15.0))
                .line_height(px(24.0))
                .text_color(palette.text_secondary)
                .text_align(ui::TextAlign::Center)
                .child(tip)
        }))
}
