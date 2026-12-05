use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    rc::{Rc, Weak},
    sync::Arc,
};

use ui::{
    AnyElement, App, Context, Div, Entity, EntityId, FocusHandle, Focusable, FontWeight, Global,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, RenderOnce,
    StatefulInteractiveElement, Styled, WeakEntity, WeakFocusHandle, Window, div, px, svg,
};
use ui_tokens::FONT_SANS;

mod footer;

pub(crate) use footer::{TRASH_FOOTER_HEIGHT, render_trash_footer};

use super::{
    PaneLocation, button, display_time,
    scroll::{DocRowKey, RowStyle, doc_identity, virtual_scroll},
    selection_icon, vertical_scroll,
};
use crate::{
    DesktopPalette, TRASH_ICON_SVG,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    doc_store::{DesktopDocMeta, DesktopDocStore, DocViews},
    state::DesktopAppState,
    workbench::DesktopShellView,
};

pub(crate) fn render_trash_view(
    pane_idx: usize,
    _store: &DesktopDocStore,
    _scroll_y: f32,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(TrashView {
        pane_idx,
        palette,
        shell: cx.entity(),
    })
}

#[derive(Default)]
struct TrashSelection {
    /// The multi-select mode of the web trash. It stays on when `Clear` empties the selection.
    select_mode: bool,
    selected: BTreeSet<String>,
    visible_count: RefCell<Option<(Weak<Vec<DocRowKey>>, usize)>>,
    /// The documents that wait for the permanent delete confirmation.
    pending: Option<Vec<String>>,
    confirmation_focus: Option<ConfirmationFocus>,
    failed: bool,
}

#[derive(Default)]
struct TrashConfirmations(HashMap<EntityId, (PaneLocation, WeakEntity<TrashSelection>)>);

impl Global for TrashConfirmations {}

impl TrashConfirmations {
    fn owns(&self, shell: EntityId, selection: &Entity<TrashSelection>) -> bool {
        self.0
            .get(&shell)
            .is_some_and(|(_, owner)| owner == selection)
    }
}

pub(crate) fn capture_trash_confirm_key(
    shell: &mut DesktopShellView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    if !cx.has_global::<TrashConfirmations>() {
        return false;
    }
    let shell_id = cx.entity_id();
    cx.global_mut::<TrashConfirmations>()
        .0
        .retain(|_, (_, selection)| selection.upgrade().is_some());
    let Some((location, owner)) = cx.global::<TrashConfirmations>().0.get(&shell_id) else {
        return false;
    };
    let active = (location.pane_index(shell) == Some(shell.state.split.active_pane))
        .then(|| owner.upgrade())
        .flatten()
        .filter(|selection| selection.read(cx).pending.is_some());
    let Some(selection) = active else {
        cx.global_mut::<TrashConfirmations>().0.remove(&shell_id);
        return false;
    };
    let writable = !shell.state.store.is_readonly_sqlite();
    let buttons = selection
        .read(cx)
        .confirmation_focus
        .as_ref()
        .map(|focus| focus.buttons.clone());
    match buttons.map(|buttons| confirm_key(&buttons, writable, event, window, cx)) {
        Some(Some(ConfirmKey::Dismiss)) => {
            resolve_confirmation(shell, &selection, false, window, cx)
        }
        Some(Some(ConfirmKey::Confirm)) => {
            resolve_confirmation(shell, &selection, true, window, cx)
        }
        Some(None) => {}
        // The confirmation is still opening and has no buttons yet.
        None => {
            window.prevent_default();
            cx.stop_propagation();
        }
    }
    true
}

fn is_activation_key(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space" | " ")
        && !event.keystroke.modifiers.modified()
}

struct ConfirmationFocus {
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
    return_focus: Option<WeakFocusHandle>,
}

fn resolve_confirmation(
    shell: &mut DesktopShellView,
    selection: &Entity<TrashSelection>,
    confirm: bool,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if confirm && shell.state.store.is_readonly_sqlite() {
        return;
    }
    let return_focus = selection.update(cx, |selection, cx| {
        let focus = selection.confirmation_focus.take();
        if confirm {
            selection.confirm(&mut shell.state);
        } else {
            selection.dismiss();
        }
        cx.notify();
        focus.and_then(|focus| focus.return_focus)
    });
    let shell_id = cx.entity_id();
    cx.global_mut::<TrashConfirmations>().0.remove(&shell_id);
    let target = return_focus
        .filter(|_| !confirm)
        .and_then(|focus| focus.upgrade())
        .unwrap_or_else(|| shell.focus_handle(cx));
    window.focus(&target, cx);
    cx.notify();
}

impl TrashSelection {
    fn visible_count(&self, keys: &Rc<Vec<DocRowKey>>) -> usize {
        if self.selected.is_empty() {
            return 0;
        }
        if let Some((cached, count)) = self.visible_count.borrow().as_ref()
            && cached.ptr_eq(&Rc::downgrade(keys))
        {
            return *count;
        }
        let count = keys
            .iter()
            .filter(|key| self.selected.contains(&key.id))
            .count();
        self.visible_count
            .replace(Some((Rc::downgrade(keys), count)));
        count
    }

    fn leave_select_mode(&mut self) {
        self.select_mode = false;
        self.selected.clear();
        self.visible_count.get_mut().take();
    }

    fn dismiss(&mut self) {
        self.pending = None;
    }

    fn confirm(&mut self, state: &mut DesktopAppState) {
        let Some(ids) = self.pending.take() else {
            return;
        };
        self.failed = false;
        self.visible_count.get_mut().take();
        for id in ids {
            if state.permanently_delete_doc(&id) {
                self.selected.remove(&id);
            } else {
                self.failed = true;
            }
        }
        self.select_mode &= !self.selected.is_empty();
    }
}

struct TrashView {
    pane_idx: usize,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

enum ActionRows {
    One(String),
    Selected(Rc<Vec<DocRowKey>>),
}

impl ActionRows {
    fn ids(&self, selection: &TrashSelection) -> Vec<String> {
        match self {
            Self::One(id) => vec![id.clone()],
            Self::Selected(keys) => keys
                .iter()
                .filter(|key| selection.selected.contains(&key.id))
                .map(|key| key.id.clone())
                .collect(),
        }
    }
}

/// The row keys of the trash, shared while the document views stay the same.
#[derive(Default)]
struct TrashRowKeys(RefCell<Option<(Arc<DocViews>, Rc<Vec<DocRowKey>>)>>);

impl TrashRowKeys {
    fn resolve(&self, store: &DesktopDocStore) -> Rc<Vec<DocRowKey>> {
        let views = store.views();
        if let Some((cached, keys)) = self.0.borrow().as_ref()
            && Arc::ptr_eq(cached, &views)
        {
            return Rc::clone(keys);
        }
        let keys = Rc::new(
            views
                .trashed
                .iter()
                .filter_map(|id| store.get_doc(id))
                .map(|entry| DocRowKey::trash(&entry.meta))
                .collect::<Vec<_>>(),
        );
        *self.0.borrow_mut() = Some((views, Rc::clone(&keys)));
        keys
    }
}

#[derive(Clone)]
struct TrashControls {
    shell: Entity<DesktopShellView>,
    location: PaneLocation,
    selection: Entity<TrashSelection>,
}

impl TrashControls {
    /// Opens a trashed document as a read-only preview: `Cmd/Ctrl` in a new tab, `Shift` in a
    /// split when the window is wide enough, otherwise in this pane.
    fn open(&self, id: String) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |event, window, app| {
            let modifiers = event.modifiers();
            let split = modifiers.shift && window.viewport_size().width >= px(640.0);
            this.shell.update(app, |shell, cx| {
                let Some(pane_index) = this.location.pane_index(shell) else {
                    return;
                };
                shell.state.split.focus_pane(pane_index);
                if modifiers.platform || modifiers.control {
                    shell.state.open_header_doc_in_new_tab(&id);
                } else if split {
                    shell.state.open_doc_in_split(&id);
                } else {
                    shell.state.open_doc_in_active_pane(&id);
                }
                cx.notify();
            });
        }
    }

    fn action(
        &self,
        action: impl Fn(&mut TrashSelection, &mut DesktopAppState) + 'static,
    ) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            this.shell.update(app, |shell, cx| {
                let Some(pane_index) = this.location.pane_index(shell) else {
                    return;
                };
                if shell.state.store.is_readonly_sqlite() {
                    return;
                }
                let pending = this.selection.update(cx, |selection, cx| {
                    action(selection, &mut shell.state);
                    selection.visible_count.get_mut().take();
                    if selection.pending.is_some() && selection.confirmation_focus.is_none() {
                        let focus = ConfirmationFocus {
                            buttons: ConfirmFocus::new(cx),
                            scroll: OverlayScroll::default(),
                            return_focus: window.focused(cx).map(|focus| focus.downgrade()),
                        };
                        window.focus(&focus.buttons.confirm, cx);
                        selection.confirmation_focus = Some(focus);
                    }
                    cx.notify();
                    selection.pending.is_some()
                });
                let shell_id = cx.entity_id();
                if pending {
                    shell.state.split.focus_pane(pane_index);
                    let confirmations = &mut cx.default_global::<TrashConfirmations>().0;
                    confirmations.retain(|_, (_, selection)| selection.upgrade().is_some());
                    confirmations.insert(
                        shell_id,
                        (this.location.clone(), this.selection.downgrade()),
                    );
                }
                cx.notify();
            });
        }
    }

    fn resolve(&self, confirm: bool) -> ConfirmAction {
        let this = self.clone();
        Rc::new(move |window, app| {
            this.shell.update(app, |shell, cx| {
                if this.location.pane_index(shell) == Some(shell.state.split.active_pane)
                    && cx
                        .global::<TrashConfirmations>()
                        .owns(cx.entity_id(), &this.selection)
                {
                    resolve_confirmation(shell, &this.selection, confirm, window, cx);
                }
            });
        })
    }
}

impl RenderOnce for TrashView {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Some(location) = PaneLocation::read(self.shell.read(app), self.pane_idx) else {
            return div().into_any_element();
        };
        let selection = window.use_keyed_state(location.key("desktop.trash.state"), app, |_, _| {
            TrashSelection::default()
        });
        let row_keys =
            window.use_keyed_state(location.key("desktop.trash.row_keys"), app, |_, _| {
                TrashRowKeys::default()
            });
        let focus = window
            .use_keyed_state(location.key("desktop.trash.focus"), app, |_, cx| {
                cx.focus_handle()
            })
            .read(app)
            .clone();
        let controls = TrashControls {
            shell: self.shell.clone(),
            location,
            selection,
        };
        let palette = self.palette;
        let shell = self.shell.read(app);
        let store = &shell.state.store;
        let keys = row_keys.read(app).resolve(store);
        let writable = !store.is_readonly_sqlite();
        let state = controls.selection.read(app);
        let selected_count = state.visible_count(&keys);
        let has_rows = !keys.is_empty();
        let all_selected = has_rows && keys.len() == selected_count;
        let select_mode = state.select_mode && writable && has_rows;
        let mut heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                svg()
                    .data(TRASH_ICON_SVG)
                    .size(px(20.0))
                    .text_color(palette.text_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Trash"),
            );

        // As on the web, `Select all` shows only in the multi-select mode.
        if select_mode {
            heading = heading.child(
                button(
                    "desktop.trash.select_all",
                    if all_selected { "Clear" } else { "Select all" },
                    palette,
                    writable,
                )
                .snapshot("desktop.trash.select_all", Some("desktop.trash.view"))
                .snapshot_text(if all_selected { "Clear" } else { "Select all" })
                .on_click({
                    let keys = Rc::clone(&keys);
                    let toggle = controls.action(move |selection, _| {
                        if selection.visible_count(&keys) == keys.len() {
                            selection.selected.clear();
                        } else {
                            selection.selected = keys.iter().map(|key| key.id.clone()).collect();
                        }
                    });
                    let select_bar = focus.clone();
                    // The multi-select bar keeps the focus so that `Escape` leaves the mode.
                    move |event, window, app| {
                        toggle(event, window, app);
                        window.focus(&select_bar, app);
                    }
                }),
            );
        }

        let escape = {
            let selection = controls.selection.clone();
            move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
                if event.keystroke.key != "escape" {
                    return;
                }
                let left = selection.update(app, |selection, cx| {
                    let left = selection.pending.is_none() && selection.select_mode;
                    if left {
                        selection.leave_select_mode();
                        cx.notify();
                    }
                    left
                });
                if left {
                    window.prevent_default();
                    app.stop_propagation();
                }
            }
        };
        let mut root = div()
            .id("desktop.trash.view")
            .snapshot("desktop.trash.view", Some("desktop.workbench"))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .px(px(24.0))
            .pt(px(16.0))
            .gap(px(12.0))
            .font_family(FONT_SANS)
            .text_color(palette.text_primary)
            .child(heading);
        if select_mode {
            root = root.child(
                div()
                    .track_focus(&focus)
                    .on_key_down(escape)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(format!("{selected_count} selected"))
                    .child(restore_button(
                        "desktop.trash.restore_selected",
                        ui::snap_id!("desktop.trash.restore_selected"),
                        ActionRows::Selected(Rc::clone(&keys)),
                        palette,
                        selected_count != 0,
                        &controls,
                    ))
                    .child(delete_button(
                        "desktop.trash.delete_selected",
                        ui::snap_id!("desktop.trash.delete_selected"),
                        ActionRows::Selected(Rc::clone(&keys)),
                        palette,
                        selected_count != 0,
                        &controls,
                    ))
                    .child(
                        button("desktop.trash.select_done", "Done", palette, writable)
                            .snapshot("desktop.trash.select_done", Some("desktop.trash.view"))
                            .on_click(controls.action(|selection, _| {
                                selection.leave_select_mode();
                            })),
                    ),
            );
        }
        if state.failed {
            root = root.child(
                div()
                    .text_color(palette.danger)
                    .child("Some documents could not be deleted."),
            );
        }

        let pending = state.pending.is_some();
        let scroll_key = controls.location.key("desktop.trash.scroll");
        root = if has_rows {
            let render_controls = controls.clone();
            let select_bar = focus.clone();
            root.child(virtual_scroll(
                scroll_key,
                controls.location.key("desktop.trash.rows"),
                keys,
                RowStyle::Trash,
                move |key, app| {
                    let store = &render_controls.shell.read(app).state.store;
                    let selection = render_controls.selection.read(app);
                    store.get_doc(&key.id).map_or_else(
                        || div().into_any_element(),
                        |doc| {
                            trash_row(
                                &doc.meta,
                                selection,
                                (palette, writable),
                                &render_controls,
                                &select_bar,
                            )
                        },
                    )
                },
            ))
        } else {
            root.child(vertical_scroll(
                scroll_key,
                div()
                    .py(px(64.0))
                    .flex()
                    .justify_center()
                    .text_color(palette.text_muted)
                    .child("Trash is empty."),
            ))
        };
        if pending
            && self.pane_idx == shell.state.split.active_pane
            && app.has_global::<TrashConfirmations>()
            && app
                .global::<TrashConfirmations>()
                .owns(self.shell.entity_id(), &controls.selection)
        {
            root = root.child(confirmation(window, app, &controls, palette));
        }
        root.into_any_element()
    }
}

fn trash_row(
    doc: &DesktopDocMeta,
    state: &TrashSelection,
    (palette, writable): (DesktopPalette, bool),
    controls: &TrashControls,
    select_bar: &FocusHandle,
) -> AnyElement {
    let identity = doc_identity(&doc.id);
    let checked = state.selected.contains(&doc.id);
    let toggle = writable.then(|| {
        let id = doc.id.clone();
        let toggle = Rc::new(controls.action(move |selection, _| {
            selection.select_mode = true;
            if !selection.selected.remove(&id) {
                selection.selected.insert(id.clone());
            }
        }));
        let select_bar = select_bar.clone();
        // The multi-select bar takes the focus so that `Escape` can leave the mode.
        move |event: &ui::ClickEvent, window: &mut Window, app: &mut App| {
            toggle(event, window, app);
            window.focus(&select_bar, app);
        }
    });
    let select = button(("DesktopTrashSelect", identity), "", palette, writable)
        .snapshot(
            ui::snap_id!("desktop.trash.select.{}", doc.id),
            Some("desktop.trash.view"),
        )
        .child(selection_icon(checked, palette));
    let select = match toggle.clone() {
        Some(toggle) => select.on_click(toggle),
        None => select,
    };
    // As on the web, a click on the title in the select mode toggles the document, even
    // when `Clear` emptied the selection.
    let title_text = if doc.title.trim().is_empty() {
        "Untitled".to_owned()
    } else {
        doc.title.clone()
    };
    let title = div()
        .id(("DesktopTrashOpen", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.open.{}", doc.id),
            Some("desktop.trash.view"),
        )
        .snapshot_text(title_text.clone())
        .flex_1()
        .min_w(px(100.0))
        .truncate()
        .cursor_pointer()
        .child(title_text);
    let title = match toggle.filter(|_| state.select_mode) {
        Some(toggle) => title.on_click(toggle),
        None => title.on_click(controls.open(doc.id.clone())),
    };
    div()
        .id(("DesktopTrashRow", identity))
        .snapshot(
            ui::snap_id!("desktop.trash.row.{}", doc.id),
            Some("desktop.workbench"),
        )
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .hover(move |style| style.bg(palette.hover_overlay))
        .child(select)
        .child(title)
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .child(display_time(Some(doc.updated_at_ms))),
        )
        .child(restore_button(
            "restore",
            ui::snap_id!("desktop.trash.restore.{}", doc.id),
            ActionRows::One(doc.id.clone()),
            palette,
            writable,
            controls,
        ))
        .child(delete_button(
            "delete",
            ui::snap_id!("desktop.trash.delete.{}", doc.id),
            ActionRows::One(doc.id.clone()),
            palette,
            writable,
            controls,
        ))
        .into_any_element()
}

fn restore_button(
    id: &'static str,
    snapshot: ui::SnapshotId,
    rows: ActionRows,
    palette: DesktopPalette,
    enabled: bool,
    controls: &TrashControls,
) -> ui::Stateful<Div> {
    // `Clear` keeps the select mode with no documents, and then the bar actions do nothing.
    let button =
        button(id, "Restore", palette, enabled).snapshot(snapshot, Some("desktop.trash.view"));
    if !enabled {
        return button;
    }
    button.on_click(controls.action(move |selection, state| {
        for id in rows.ids(selection) {
            if state.restore_doc(&id) {
                selection.selected.remove(&id);
            }
        }
        selection.select_mode &= !selection.selected.is_empty();
    }))
}

fn delete_button(
    id: &'static str,
    snapshot: ui::SnapshotId,
    rows: ActionRows,
    palette: DesktopPalette,
    enabled: bool,
    controls: &TrashControls,
) -> ui::Stateful<Div> {
    let button = button(id, "Delete permanently", palette, enabled)
        .snapshot(snapshot, Some("desktop.trash.view"));
    if !enabled {
        return button;
    }
    let button = button.text_color(palette.danger);
    confirmation_trigger(
        button,
        palette,
        controls.action(move |selection, _| {
            let ids = rows.ids(selection);
            if !ids.is_empty() {
                selection.pending = Some(ids);
            }
        }),
    )
}

fn confirmation_trigger(
    button: ui::Stateful<Div>,
    palette: DesktopPalette,
    action: impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static,
) -> ui::Stateful<Div> {
    let action = Rc::new(action);
    let on_click = action.clone();
    button
        .tab_index(0)
        .focus_visible(move |style| style.bg(palette.hover_color))
        .on_click(move |event, window, app| on_click(event, window, app))
        .on_key_down(move |event, window, app| {
            if is_activation_key(event) {
                window.prevent_default();
                app.stop_propagation();
                if !event.is_held {
                    action(&ui::ClickEvent::default(), window, app);
                }
            }
        })
}

fn confirmation(
    window: &mut Window,
    app: &mut App,
    controls: &TrashControls,
    palette: DesktopPalette,
) -> AnyElement {
    let shell = controls.shell.read(app);
    let writable = !shell.state.store.is_readonly_sqlite();
    let theme = shell.state.theme;
    let buttons = controls
        .selection
        .read(app)
        .confirmation_focus
        .as_ref()
        .map(|focus| focus.buttons.clone());
    if let Some(buttons) = buttons {
        buttons.settle(writable, window, app);
    }
    let language = &controls.shell.read(app).state.display_language;
    let state = controls.selection.read(app);
    let (Some(ids), Some(focus)) = (&state.pending, &state.confirmation_focus) else {
        return div().into_any_element();
    };
    let count = ids.len();
    let description = if count == 1 {
        "This document will be permanently deleted. This action cannot be undone.".to_string()
    } else {
        format!(
            "These {count} documents will be permanently deleted. This action cannot be undone."
        )
    };
    let dismiss = controls.resolve(false);
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.trash.confirm",
            close: "desktop.trash.confirm.close",
            cancel: "desktop.trash.confirm.cancel",
            confirm: "desktop.trash.confirm.delete",
            close_icon: ui::snap_id!("desktop.trash.confirm.close.icon"),
            title: ui::snap_id!("desktop.trash.confirm.title"),
            body: ui::snap_id!("desktop.trash.confirm.body"),
            description: ui::snap_id!("desktop.trash.confirm.description"),
        },
        title: "Delete permanently?".into(),
        description: description.into(),
        confirm_label: "Delete permanently",
        language: language,
        writable,
        focus: &focus.buttons,
        scroll: &focus.scroll,
        entity: controls.shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: controls.resolve(true),
    }
    .render(Some(window));
    float_confirm(
        div().id("desktop.trash.confirm.layer"),
        "desktop.trash.confirm.backdrop",
        card,
        (palette, viewport),
        &dismiss,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permanent_delete_removes_only_confirmed_documents() {
        for confirm in [false, true] {
            let mut state =
                DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
            let id = state.store.trashed_docs()[0].id.clone();
            let active_id = state.store.visible_docs()[0].id.clone();
            let mut selection = TrashSelection {
                pending: Some(vec![id.clone()]),
                ..TrashSelection::default()
            };
            let before = state
                .store
                .directory
                .db()
                .root()
                .encode_update_v1()
                .unwrap();
            assert!(state.store.get_doc(&id).is_some());

            if confirm {
                selection.confirm(&mut state);
            } else {
                selection.dismiss();
            }

            let after = state
                .store
                .directory
                .db()
                .root()
                .encode_update_v1()
                .unwrap();
            assert_eq!(before == after, !confirm);
            assert_eq!(state.store.get_doc(&id).is_none(), confirm);
            assert!(state.store.get_doc(&active_id).is_some());
            assert!(selection.pending.is_none());
        }
    }

    #[test]
    fn row_restore_button_restores_the_targeted_document() {
        use ui::AppContext as _;

        let mut state = DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
        let id = state.store.trashed_docs()[0].id.clone();
        state.navigate_active_pane(crate::split_view::DesktopRoute::Trash);

        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                ui::WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                        ui::point(px(0.0), px(0.0)),
                        ui::size(px(1280.0), px(800.0)),
                    ))),
                    ..ui::WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .expect("desktop window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        window.request_frame();

        let center = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    assert!(elements.contains_key(&format!("desktop.trash.row.{id}")));
                    assert!(elements.contains_key(&format!("desktop.trash.delete.{id}")));
                    let b = elements[&format!("desktop.trash.restore.{id}")].bounds;
                    ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                })
                .unwrap()
        });
        window.simulate_click(center);
        window.request_frame();

        app.update(|cx| {
            handle
                .update(cx, |shell, window, _| {
                    assert!(!shell.state.store.get_doc(&id).unwrap().meta.trashed);
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key(&format!("desktop.trash.restore.{id}"))
                    );
                })
                .unwrap();
        });
    }
}
